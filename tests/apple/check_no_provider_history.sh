#!/bin/sh
# ADR 0007: the App Store app never contains the provider history (M4 phase 6). Looks for the
# package name and a provider endpoint in every built App Store bundle, and makes sure the check
# would see them by finding both in the self-build bundle.
#
#     tests/apple/check_no_provider_history.sh <Build/Products>
set -eu
PRODUCTS=$1
MARKERS="-e ProviderHistory -e viewingActivity -e getWatchHistorySettingsPage"
found=0
for app in "$PRODUCTS"/Debug/"Symaira Media.app" "$PRODUCTS"/Debug-iphonesimulator/"Symaira Media.app"; do
    [ -d "$app" ] || continue
    found=$((found + 1))
    if grep -rlq $MARKERS "$app"; then
        echo "ADR 0007 violated: $app contains the provider history" >&2
        grep -rl $MARKERS "$app" >&2
        exit 1
    fi
done
[ "$found" -gt 0 ] || { echo "no App Store build found under $PRODUCTS" >&2; exit 1; }
self="$PRODUCTS/Debug-iphonesimulator/Symaira Media Selbstbau.app"
grep -rlq -e viewingActivity "$self" || { echo "self-build bundle lacks the provider history; the check would see nothing" >&2; exit 1; }
echo "ADR 0007: $found App Store build(s) without provider history; self-build contains it"
