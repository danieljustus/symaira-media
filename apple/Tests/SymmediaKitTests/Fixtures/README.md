# Fixtures

Answers of a real `symmedia serve` (debug build of this repository) with the self-made test
library from `tests/apple/make_library.py`, recorded by `tests/apple/record_fixtures.py` on the
date in `manifest.json`. Metadata came from Wikidata at that time.

Each file is `{"status": <HTTP status>, "body": <answer>}`. Per-run secrets are replaced by
placeholders (`smd_<device-token>`, `<invitation-token>`, `<playback_hls-token>`,
`<playback_direct-token>`, `<playback_resume-token>`); the recorder fails if a device token survives. Everything else is
unchanged. Re-record after API changes:

    python3 -I tests/apple/record_fixtures.py --bin <target>/debug/symmedia --library <dir>

`golden/` holds the answers that are not recorded from a full server but produced by a Rust test
from the in-process server (`crates/symmedia/src/api_contract.rs`, `make update-api-contract`):
`{"method", "path", "route", "status", "body"}` per route the app decodes, with timestamps,
tokens, the server id and volume sizes replaced by fixed placeholders. Do not edit them by hand;
`ContractTests` decodes each of them with the app's decoder, and `make check` fails when they
drift from the server.
