#!/bin/sh
# Builds "Symaira Media Server.app" and its DMG (M3 phase 7, ADR 0008): Release build of the
# SymmediaServer target, embedded `symmedia`, LGPL ffmpeg and ffprobe, license texts, Developer ID
# signature with hardened runtime, DMG; with --notarize also notarization and stapling.
#
#     sh scripts/package-server-macos.sh [--notarize]
#
# Before: `dev-external cargo build --release -p symmedia` and
# `dev-external sh scripts/build-ffmpeg-macos.sh`. --notarize needs NOTARY_API_KEY (the .p8,
# raw or base64), NOTARY_API_KEY_ID and NOTARY_API_ISSUER_ID in the environment, for example
# through `symvault run --env ...`. Output: Symaira_Dev/builds/symaira-media/server-macos/.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
builds=${BUILDS:-$(cd "$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir)/../../.." && pwd)/builds/symaira-media}
out=$builds/server-macos
symmedia=${SYMMEDIA_BIN:-$builds/target/release/symmedia}
# The RAR helper (#51, D94) is built with it and runs in the App Sandbox.
unrar=$(dirname "$symmedia")/symmedia-unrar
ffmpeg_dir=${FFMPEG_DIR:-$builds/ffmpeg-macos}
identity=${SIGN_IDENTITY:-"Developer ID Application: Daniel Justus (M4744F3TAA)"}
dev=${DEV_EXTERNAL:-$HOME/.local/bin/dev-external}
notarize=no
[ "${1:-}" = "--notarize" ] && notarize=yes

for f in "$symmedia" "$unrar" "$ffmpeg_dir/bin/ffmpeg" "$ffmpeg_dir/bin/ffprobe"; do
    [ -x "$f" ] || { echo "missing $f (see the header of this script)" >&2; exit 1; }
done
# "Watch Now" reads a running download over HTTP on this machine.
for tool in ffmpeg ffprobe; do
    "$ffmpeg_dir/bin/$tool" -hide_banner -protocols | grep -q '^ *http$' || { echo "$tool without HTTP, run scripts/build-ffmpeg-macos.sh" >&2; exit 1; }
done
# D40: never ship a GPL ffmpeg.
if "$ffmpeg_dir/bin/ffmpeg" -hide_banner -buildconf | grep -q -- '--enable-gpl'; then echo "GPL ffmpeg refused (D40)" >&2; exit 1; fi

version=$(sed -n 's/^ *MARKETING_VERSION: "\(.*\)"/\1/p' "$repo/apple/project.yml")
rm -rf "$out/stage" "$out/derived-release"
mkdir -p "$out/stage"

(cd "$repo/apple" && xcodegen generate --quiet)
(cd "$repo" && "$dev" xcodebuild -project apple/SymairaMedia.xcodeproj -scheme SymmediaServer -configuration Release \
    -derivedDataPath "$out/derived-release" -clonedSourcePackagesDirPath "$builds/apple/SourcePackages" \
    CODE_SIGNING_ALLOWED=NO -quiet build)
app="$out/stage/Symaira Media Server.app"
ditto "$out/derived-release/Build/Products/Release/Symaira Media Server.app" "$app"

helpers="$app/Contents/Helpers"
licenses="$app/Contents/Resources/licenses"
mkdir -p "$helpers" "$licenses/ffmpeg"
cp "$symmedia" "$unrar" "$ffmpeg_dir/bin/ffmpeg" "$ffmpeg_dir/bin/ffprobe" "$helpers/"
cp "$repo/LICENSE" "$repo/NOTICE" "$licenses/"
cp -R "$repo/licenses/." "$licenses/"
cp "$ffmpeg_dir/licenses/"* "$ffmpeg_dir/BUILDINFO.txt" "$licenses/ffmpeg/"

# Inside out: helpers, then the app (TN2206). Hardened runtime and secure timestamp for notarization.
for tool in symmedia ffmpeg ffprobe; do
    codesign --force --sign "$identity" --timestamp --options runtime \
        --identifier "com.symaira.media.server.$tool" "$helpers/$tool"
done
# App Sandbox without any file access: the server hands it the volumes as descriptors.
codesign --force --sign "$identity" --timestamp --options runtime \
    --identifier com.symaira.media.server.unrar \
    --entitlements "$repo/apple/App/SymmediaServer/unrar.entitlements" "$helpers/symmedia-unrar"
codesign --force --sign "$identity" --timestamp --options runtime "$app"
codesign --verify --deep --strict --verbose=2 "$app"

notary() { # file
    key=$(mktemp "${TMPDIR:-/tmp}/notary.XXXXXX")
    trap 'rm -f "$key"' EXIT
    if printf '%s' "$NOTARY_API_KEY" | base64 --decode 2>/dev/null | grep -q -- '-----BEGIN'; then
        printf '%s' "$NOTARY_API_KEY" | base64 --decode > "$key"
    else
        printf '%s' "$NOTARY_API_KEY" > "$key"
    fi
    result=$(xcrun notarytool submit "$1" -k "$key" -d "$NOTARY_API_KEY_ID" -i "$NOTARY_API_ISSUER_ID" --wait --output-format json) || {
        rm -f "$key"; echo "notarytool submit failed" >&2; exit 1; }
    status=$(printf '%s' "$result" | python3 -I -c 'import json,sys; print(json.load(sys.stdin).get("status"))')
    id=$(printf '%s' "$result" | python3 -I -c 'import json,sys; print(json.load(sys.stdin).get("id"))')
    echo "notarization of $(basename "$1"): $status ($id)"
    if [ "$status" != "Accepted" ]; then
        xcrun notarytool log "$id" -k "$key" -d "$NOTARY_API_KEY_ID" -i "$NOTARY_API_ISSUER_ID" || true
        rm -f "$key"
        exit 1
    fi
    rm -f "$key"
    trap - EXIT
}

if [ "$notarize" = yes ]; then
    : "${NOTARY_API_KEY:?}" "${NOTARY_API_KEY_ID:?}" "${NOTARY_API_ISSUER_ID:?}"
    # The app gets its own ticket so it starts offline after being copied out of the DMG.
    ditto -c -k --keepParent "$app" "$out/app.zip"
    notary "$out/app.zip"
    xcrun stapler staple "$app"
    rm -f "$out/app.zip"
fi

dmg="$out/Symaira-Media-Server-$version.dmg"
rm -f "$dmg"
ln -s /Applications "$out/stage/Applications"
hdiutil create -quiet -volname "Symaira Media Server" -srcfolder "$out/stage" -format UDZO -ov "$dmg"
rm "$out/stage/Applications"
codesign --force --sign "$identity" --timestamp "$dmg"

if [ "$notarize" = yes ]; then
    notary "$dmg"
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$app"
    xcrun stapler validate "$dmg"
    spctl --assess --type exec --verbose=2 "$app"
fi
shasum -a 256 "$dmg"
ls -l "$dmg"
