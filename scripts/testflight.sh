#!/bin/sh
# Archives the client app "Symaira Media" and exports it for TestFlight (M3 phase 8, M4 phase 7,
# M5 phase 5).
# Signing is automatic with the App Store Connect API key, so Xcode creates the App Store profile
# and uses the cloud-managed distribution certificate.
#
#   NOTARY_API_KEY=<.p8, raw or base64> NOTARY_API_KEY_ID=<key id> NOTARY_API_ISSUER_ID=<issuer id> \
#       sh scripts/testflight.sh macos|ios|extern|tvos|selbstbau [--upload]
#
# (Daniel injects the three values with `symvault run --env NAME=<entry> ... --`.)
#
# macos and ios are the App Store variant (scheme SymairaMedia), tvos the Apple TV target with the
# same bundle ID (the app record needs the tvOS platform). extern is ios for testers outside the
# team (D142): without "Watch Now", handed to the external group "Familie" and submitted for beta
# review. selbstbau is the self-build with
# provider history (ADR 0007, D79): exported as "TestFlight Internal Only", which App Store Connect
# can never submit for review. Without --upload the signed package lands in the output folder; with
# --upload Xcode sends it to App Store Connect (the app record must exist). BUILD_NUMBER overrides
# CURRENT_PROJECT_VERSION; build numbers must differ per platform. symvault run passes only the
# variables it injects, so set it inside: symvault run … -- env BUILD_NUMBER=5 sh scripts/testflight.sh …
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
variant=${1:?usage: testflight.sh macos|ios|extern|tvos|selbstbau [--upload]}
store_rules=NO
case $variant in
    macos) scheme=SymairaMedia; platform=macOS; internal_only=false ;;
    ios) scheme=SymairaMedia; platform=iOS; internal_only=false ;;
    extern) scheme=SymairaMedia; platform=iOS; internal_only=false; store_rules=YES; TESTFLIGHT_GROUP=Familie; export TESTFLIGHT_GROUP ;;
    tvos) scheme=SymairaMediaTV; platform=tvOS; internal_only=false ;;
    selbstbau) scheme=SymairaMediaSelbstbau; platform=iOS; internal_only=true ;;
    *) echo "unknown variant: $variant" >&2; exit 2 ;;
esac
out=${OUT:-$(cd "$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir)/../../.." && pwd)/builds/symaira-media/testflight/$variant}
dev=${DEV_EXTERNAL:-$HOME/.local/bin/dev-external}
destination=export
[ "${2:-}" = "--upload" ] && destination=upload
: "${NOTARY_API_KEY:?}" "${NOTARY_API_KEY_ID:?}" "${NOTARY_API_ISSUER_ID:?}"

mkdir -p "$out"
keydir=$(mktemp -d "${TMPDIR:-/tmp}/asc-key.XXXXXX")
chmod 700 "$keydir"
key="$keydir/AuthKey_$NOTARY_API_KEY_ID.p8"
trap 'rm -rf "$keydir"' EXIT INT TERM
if printf '%s' "$NOTARY_API_KEY" | base64 --decode 2>/dev/null | grep -q -- '-----BEGIN'; then
    printf '%s' "$NOTARY_API_KEY" | base64 --decode > "$key"
else
    printf '%s\n' "$NOTARY_API_KEY" > "$key"
fi
chmod 600 "$key"
key_id=$NOTARY_API_KEY_ID
issuer=$NOTARY_API_ISSUER_ID
# Xcode does not need the secrets in its environment.
unset NOTARY_API_KEY NOTARY_API_KEY_ID NOTARY_API_ISSUER_ID
auth="-allowProvisioningUpdates -authenticationKeyPath $key -authenticationKeyID $key_id -authenticationKeyIssuerID $issuer"

cd "$repo/apple"
xcodegen generate --quiet
build_setting="STORE_RULES=$store_rules"
[ -n "${BUILD_NUMBER:-}" ] && build_setting="$build_setting CURRENT_PROJECT_VERSION=$BUILD_NUMBER"
# tvOS is archived signed like the others (the Apple TV is registered since G-S1): an unsigned
# archive loses the App Group entitlement the app and its Top Shelf extension share.
rm -rf "$out/SymairaMedia.xcarchive"
# shellcheck disable=SC2086
"$dev" xcodebuild -project SymairaMedia.xcodeproj -scheme "$scheme" -configuration Release \
    -destination "generic/platform=$platform" -archivePath "$out/SymairaMedia.xcarchive" \
    -derivedDataPath "$out/DerivedData" $auth $build_setting archive
# An external build must carry the App Store's rules, or Apple reviews an app with "Watch Now".
if [ "$variant" = extern ]; then
    rules=$(/usr/libexec/PlistBuddy -c "Print :SymmediaStoreRules" "$out/SymairaMedia.xcarchive/Products/Applications/Symaira Media.app/Info.plist")
    [ "$rules" = YES ] || { echo "extern: SymmediaStoreRules is '$rules'" >&2; exit 1; }
fi
# Never upload a tvOS build that links a framework the Apple TV lacks (issue #80).
if [ "$variant" = tvos ]; then
    sh "$repo/tests/apple/check_tv_links.sh" "$out/SymairaMedia.xcarchive/Products/Applications/Symaira Media TV.app"
fi

cat > "$out/ExportOptions.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>method</key><string>app-store-connect</string>
    <key>destination</key><string>$destination</string>
    <key>teamID</key><string>M4744F3TAA</string>
    <key>signingStyle</key><string>automatic</string>
    <key>manageAppVersionAndBuildNumber</key><false/>
    <key>uploadSymbols</key><true/>
    <key>testFlightInternalTestingOnly</key><$internal_only/>
</dict>
</plist>
EOF
rm -rf "$out/export"
# shellcheck disable=SC2086
"$dev" xcodebuild -exportArchive -archivePath "$out/SymairaMedia.xcarchive" \
    -exportOptionsPlist "$out/ExportOptions.plist" -exportPath "$out/export" $auth
# With destination upload Xcode sends the package and writes no export folder.
if [ "$destination" != upload ]; then
    ls -la "$out/export"
    exit 0
fi
# The group "Intern" does not get new builds by itself: wait for processing, add the build and
# set What to Test (WHAT_TO_TEST, WHAT_TO_TEST_EN; set them inside symvault run like BUILD_NUMBER).
plist="$out/SymairaMedia.xcarchive/Info.plist"
bundle_id=$(/usr/libexec/PlistBuddy -c "Print :ApplicationProperties:CFBundleIdentifier" "$plist")
version=$(/usr/libexec/PlistBuddy -c "Print :ApplicationProperties:CFBundleVersion" "$plist")
case $platform in macOS) asc_platform=MAC_OS ;; iOS) asc_platform=IOS ;; tvOS) asc_platform=TV_OS ;; esac
ASC_KEY_PATH=$key ASC_KEY_ID=$key_id ASC_ISSUER_ID=$issuer \
    uv run --no-project --with pyjwt --with cryptography python -I "$repo/scripts/testflight-assign.py" \
    "$bundle_id" "$asc_platform" "$version"
