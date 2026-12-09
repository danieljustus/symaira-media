#!/bin/sh
# The Apple TV has neither PDFKit nor WebKit, but the tvOS SDK ships a PDFKit stub and the tvOS
# simulator has both. A canImport guard therefore compiles, links and runs in the simulator while
# dyld aborts the app at launch on the device (issue #80). Fails if any binary of the built tvOS
# app links one of them, and makes sure the check read a linked binary at all.
#
#     tests/apple/check_tv_links.sh "<Build/Products>/Debug-appletvos/Symaira Media TV.app"
set -eu
APP=$1
[ -d "$APP" ] || { echo "no tvOS app at $APP" >&2; exit 1; }
links=$(find "$APP" -type f \( -perm -u+x -o -name '*.dylib' \) -exec otool -L {} + 2>/dev/null || true)
printf '%s\n' "$links" | grep -q '/Foundation.framework/' || { echo "no linked binary found in $APP" >&2; exit 1; }
bad=$(printf '%s\n' "$links" | awk '/:$/ { file = $0 } /\/(PDFKit|WebKit)\.framework\// { print file " " $1 }')
if [ -n "$bad" ]; then
    echo "issue #80: the tvOS app links a framework the Apple TV lacks; guard it with #if !os(tvOS)" >&2
    printf '%s\n' "$bad" >&2
    exit 1
fi
echo "issue #80: the tvOS app links neither PDFKit nor WebKit"
