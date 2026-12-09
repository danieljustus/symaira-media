# syntax=docker/dockerfile:1
# Symaira Media server image (R24, ADR 0008): Linux amd64 and arm64. FFmpeg is an LGPL build and
# runs only as a separate process (D40). Data lives in /data, the secret key in /config, so a
# backup of /data never contains the key (ADR 0009).
#
#   docker buildx build --platform linux/amd64,linux/arm64 -t symmedia .

FROM rust:1.100.1-slim-bookworm@sha256:e7e97f5b70b6b2ddad4aa07a235d2cf56863618ea254483aebf9e93fbac6f3bc AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p symmedia \
 && cp target/release/symmedia target/release/symmedia-unrar /

# LGPL FFmpeg from BtbN/FFmpeg-Builds, release branch 9.0. Checksums match the digests GitHub
# publishes for these assets. Pin a month-end build: BtbN deletes daily builds after about two
# weeks and keeps the last one of each month. Source: https://github.com/FFmpeg/FFmpeg/commit/7adfbe40dc
FROM debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc AS ffmpeg
ARG TARGETARCH
ARG FFMPEG_RELEASE=autobuild-2026-10-31-12-59
ARG FFMPEG_BUILD=ffmpeg-n9.0.2-39-g7adfbe40dc
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl xz-utils \
 && rm -rf /var/lib/apt/lists/*
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) arch=linux64;    sum=6046d6731b26f58887e953561551d254a6eec9fbca4100dfeab56e19af8328d5 ;; \
      arm64) arch=linuxarm64; sum=3d1f66827a73ce5a446312bc4924234dc1515726d3743e2df35c0177e1f82128 ;; \
      *) echo "unsupported architecture $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    name="$FFMPEG_BUILD-$arch-lgpl-9.0"; \
    curl -fsSL -o /tmp/ffmpeg.tar.xz "https://github.com/BtbN/FFmpeg-Builds/releases/download/$FFMPEG_RELEASE/$name.tar.xz"; \
    echo "$sum  /tmp/ffmpeg.tar.xz" | sha256sum -c -; \
    mkdir /ffmpeg; \
    tar -xJf /tmp/ffmpeg.tar.xz -C /ffmpeg --strip-components=1; \
    /ffmpeg/bin/ffmpeg -hide_banner -L | grep -q "Lesser General Public License"; \
    if /ffmpeg/bin/ffmpeg -hide_banner -buildconf | grep -q -- "--enable-gpl"; then echo "GPL build refused (D40)" >&2; exit 1; fi; \
    /ffmpeg/bin/ffmpeg -hide_banner -encoders | grep -q libopenh264

FROM debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 1000 --user-group --home-dir /data --no-create-home symmedia \
 && mkdir -p /data /config \
 && chown symmedia:symmedia /data /config \
 && chmod 700 /config
COPY --from=ffmpeg /ffmpeg/bin/ffmpeg /ffmpeg/bin/ffprobe /usr/local/bin/
COPY --from=ffmpeg /ffmpeg/LICENSE.txt /usr/share/doc/ffmpeg/LICENSE.txt
COPY --from=build /symmedia /symmedia-unrar /usr/local/bin/
COPY LICENSE NOTICE /usr/share/doc/symmedia/
# The unRAR clause must ship with every binary (unrar-rs, D73).
COPY licenses/ /usr/share/doc/symmedia/licenses/
USER symmedia
# glibc keeps freed memory in per-thread arenas after a scan or match run (spike S4: 186 MiB
# idle without, 112 MiB with these settings); fewer arenas and fixed trim and mmap thresholds
# hand it back to the system.
ENV SYMMEDIA_DATA_DIR=/data \
    SYMMEDIA_SECRET_KEY_FILE=/config/secret.key \
    SYMMEDIA_BIND=0.0.0.0:8484 \
    SYMMEDIA_MEDIA_ROOT=/media \
    MALLOC_ARENA_MAX=2 \
    MALLOC_TRIM_THRESHOLD_=131072 \
    MALLOC_MMAP_THRESHOLD_=131072
VOLUME ["/data", "/config"]
EXPOSE 8484
ENTRYPOINT ["symmedia"]
CMD ["serve"]
