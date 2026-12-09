#!/bin/sh
# Rebuilds the pinned AppKit web assets from the tag in web/vendor/appkit/PIN and compares them
# byte for byte with the vendored copies (D71: no product-local edits).
# Usage: scripts/check-web-vendor.sh [path-to-symaira-corekit-checkout]
# AppKit lives in symaira-corekit since CoreKit v0.20.0 (ADR 0006): under appkit/ in v0.20.0,
# under swift/ in later tags. The directory is taken from the pinned tag.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
vendor="$repo/crates/symmedia/web/vendor/appkit"
corekit=${1:-$repo/../symaira-corekit}
tag=$(awk '$1 == "tag" { print $2 }' "$vendor/PIN")
work=$(mktemp -d "${TMPDIR:-/tmp}/appkit-pin.XXXXXX")
trap 'rm -rf "$work"' EXIT
dir=appkit
git -C "$corekit" cat-file -e "$tag:swift" 2>/dev/null && dir=swift
git -C "$corekit" archive "$tag" "$dir" | tar -x -C "$work"
src="$work/$dir"
(cd "$src/design/liquid-topography" && python3 -I build.py >/dev/null)
status=0
check() {
  if ! cmp -s "$1" "$2"; then
    echo "differs from CoreKit $tag $dir/: ${2#"$repo"/}" >&2
    status=1
  fi
}
check "$src/design/liquid-topography/dist/tokens.css" "$vendor/tokens.css"
check "$src/design/liquid-topography/web/symaira-topo.js" "$vendor/symaira-topo.js"
check "$src/design/liquid-topography/topo.json" "$vendor/topo.json"
check "$src/Brand/Icons/dist/symaira-icons.css" "$vendor/symaira-icons.css"
for icon in "$vendor"/icons/*.svg; do
  check "$src/Brand/Icons/dist/svg/$(basename "$icon")" "$icon"
done
[ "$status" -eq 0 ] && echo "web vendor matches CoreKit $tag $dir/"
exit "$status"
