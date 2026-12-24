#!/bin/sh
# Swift integration tests against a real server (M3): builds symmedia, makes the test library,
# starts the server with Bonjour and runs the SymmediaKit tests against it. Needs network for
# Wikidata. Outputs under Symaira_Dev/builds/symaira-media/m3/.
set -eu
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BUILDS=$(cd "$ROOT/../../builds/symaira-media" && pwd)
DEV=${DEV_EXTERNAL:-$HOME/.local/bin/dev-external}
STATE="$BUILDS/m3/integration-state.json"
"$DEV" cargo build -p symmedia --manifest-path "$ROOT/Cargo.toml"
# The films are kept between runs, made again when their recipe changed.
[ "$BUILDS/m3/library" -nt "$ROOT/tests/apple/make_library.py" ] || rm -rf "$BUILDS/m3/library"
python3 -I "$ROOT/tests/apple/make_library.py" "$BUILDS/m3/library" >/dev/null
rm -f "$STATE"
python3 -I "$ROOT/tests/apple/server.py" --bin "$BUILDS/target/debug/symmedia" --library "$BUILDS/m3/library" \
    --port 18732 --state "$STATE" --hold --bonjour > "$BUILDS/m3/integration-server.out" &
SERVER=$!
trap 'kill $SERVER 2>/dev/null; wait $SERVER 2>/dev/null || true' EXIT
for _ in $(seq 1 600); do [ -s "$STATE" ] && break; sleep 0.5; done
[ -s "$STATE" ] || { echo "server did not get ready" >&2; exit 1; }
SYMMEDIA_TEST_STATE="$STATE" SYMMEDIA_TEST_BONJOUR=1 "$DEV" swift test --package-path "$ROOT/apple"
# S1b on the product playback code (M3 phase 4) when asked for: S1B_OUT=<result.json>.
if [ -n "${S1B_OUT:-}" ]; then
    "$DEV" swift run --package-path "$ROOT/apple" s1b-probe "$STATE" "$S1B_OUT"
fi
