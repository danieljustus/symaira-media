#!/bin/sh
# FFMPEG_BINARY and S2_INPUT_DIR must be absolute host paths.
set -eu
exec docker run --rm --network none --platform linux/arm64 -v "$FFMPEG_BINARY:/ffmpeg:ro" -v "$S2_INPUT_DIR:$S2_INPUT_DIR:ro" ubuntu:24.04 /ffmpeg "$@"
