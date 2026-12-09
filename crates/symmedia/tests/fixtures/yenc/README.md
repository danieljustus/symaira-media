# yEnc fixtures

`original.bin` (3024 bytes: every byte value four times, runs of bytes that encode to critical
characters, deterministic random rest) split into three yEnc parts of 1100 bytes by the Python
encoder `yenc_encode` from `tests/contract/make_fixtures.py`, the same encoder that feeds the
contract NNTP server. `make.py` regenerates them; the Rust decoder must reproduce
`original.bin` bit for bit (`yenc::tests::python_reference_bit_equal`).
