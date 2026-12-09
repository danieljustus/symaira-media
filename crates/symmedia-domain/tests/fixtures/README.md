# Test fixtures

- `s7_matching_oracle.json`: outputs of `research/spikes/s7/match.py` (`parse`, `sim`) and `difflib.SequenceMatcher.ratio` (Python 3.14) for all 288 names of the public S7 sample plus 160 title pairs (150 random with seed 20261109, 10 hand-picked edge cases: umlauts, accents, `&`, Cyrillic, subtitles). Only the public part of the S7 sample is included. The Rust port must reproduce every value exactly.

- `release_decisions.json`: decision table for M2a phase 3 (R04, R37, D29). 57 real release names: 54 from the public predb.club API (`https://predb.club/api/v1/?q=...`, names and metadata only, fetched 2026-11-09; query and pre time per case), 3 real names of VVC files whose video codec ffprobe confirmed. The expected rejections were written by hand from scene naming conventions before the parser ran; the raw API answers stay outside the repo in `_planning/symaira-media/research/m2a/predb_raw.json`.
