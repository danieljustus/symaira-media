#!/bin/sh
# LGPL ffmpeg and ffprobe for the macOS server app (M3 phase 7, D40, ADR 0008): static, arm64,
# VideoToolbox for H.264 and HEVC, zimg for HDR tone mapping (zscale), no GPL or nonfree parts,
# nothing from Homebrew linked in.
#
#     dev-external sh scripts/build-ffmpeg-macos.sh [OUT]
#
# OUT defaults to Symaira_Dev/builds/symaira-media/ffmpeg-macos. Result: OUT/bin/{ffmpeg,ffprobe},
# OUT/licenses/, OUT/BUILDINFO.txt. Needs Xcode, pkg-config, autoconf, automake and libtool
# (only to build zimg). The checks at the end fail the script on a GPL build or a dylib outside
# the system.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$(cd "$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir)/../../.." && pwd)/builds/symaira-media/ffmpeg-macos}
min=15.0
ffmpeg_url=https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n9.0.2.tar.gz
ffmpeg_sum=6e374ed621e48faa40639307dff48ba6fe574a509977956d2cce9669b7cc27e9
zimg_url=https://github.com/sekrit-twc/zimg/archive/refs/tags/release-3.0.6.tar.gz
zimg_sum=be89390f13a5c9b2388ce0f44a5e89364a20c1c57ce46d382b1fcc3967057577

src=$out/src
work=$out/work
prefix=$out/prefix
mkdir -p "$src"
rm -rf "$work" "$prefix" "$out/bin" "$out/licenses"
mkdir -p "$work" "$prefix" "$out/bin" "$out/licenses"

fetch() { # url sum file
    [ -f "$src/$3" ] || curl -fsSL -o "$src/$3" "$1"
    echo "$2  $src/$3" | shasum -a 256 -c - >/dev/null || { echo "$3: checksum mismatch" >&2; exit 1; }
}
fetch "$ffmpeg_url" "$ffmpeg_sum" ffmpeg-n9.0.2.tar.gz
fetch "$zimg_url" "$zimg_sum" zimg-3.0.6.tar.gz
tar -xzf "$src/ffmpeg-n9.0.2.tar.gz" -C "$work"
tar -xzf "$src/zimg-3.0.6.tar.gz" -C "$work"
jobs=$(sysctl -n hw.ncpu)
protocols='async cache concat concatf crypto data fd file http md5 pipe subfile tcp tee'
flags="-arch arm64 -mmacosx-version-min=$min -O2"

# zimg (WTFPL): static library only.
(
    cd "$work/zimg-release-3.0.6"
    autoreconf -fi >/dev/null 2>&1
    CFLAGS="$flags" CXXFLAGS="$flags" LDFLAGS="-arch arm64 -mmacosx-version-min=$min" \
        ./configure --prefix="$prefix" --disable-shared --enable-static --disable-dependency-tracking >/dev/null
    make -j"$jobs" >/dev/null
    make install >/dev/null
)

# ffmpeg: autodetection off, so only what is listed here gets in. PKG_CONFIG_LIBDIR replaces
# pkg-config's search path, so Homebrew libraries cannot sneak in. Of the network only plain HTTP:
# the server hands over a running download as an address on this machine ("Watch Now"). The
# formats named after --disable-demuxer and --disable-muxer would bring UDP and RTP in.
(
    cd "$work/FFmpeg-n9.0.2"
    PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig" ./configure \
        --prefix="$prefix" --cc=clang --arch=arm64 --target-os=darwin \
        --enable-static --disable-shared --disable-autodetect \
        --disable-doc --disable-ffplay --disable-debug \
        --disable-protocols --enable-protocol="$(echo $protocols | tr ' ' ,)" \
        --disable-demuxer=rtp,rtsp,sap,sdp --disable-muxer=rtsp,sap \
        --enable-videotoolbox --enable-audiotoolbox --enable-libzimg \
        --enable-zlib --enable-bzlib --enable-iconv --enable-pthreads \
        --pkg-config-flags=--static --extra-libs=-liconv \
        --extra-cflags="-mmacosx-version-min=$min" --extra-ldflags="-mmacosx-version-min=$min" >/dev/null
    make -j"$jobs" >/dev/null
    make install >/dev/null
    cp COPYING.LGPLv2.1 LICENSE.md "$out/licenses/"
    mv "$out/licenses/LICENSE.md" "$out/licenses/FFMPEG-LICENSE.md"
)
cp "$work/zimg-release-3.0.6/COPYING" "$out/licenses/ZIMG-COPYING"
cp "$prefix/bin/ffmpeg" "$prefix/bin/ffprobe" "$out/bin/"

# Checks (D40): LGPL, no GPL or nonfree switch, VideoToolbox encoder and tone mapping present,
# only system libraries linked.
ff=$out/bin/ffmpeg
conf=$("$ff" -hide_banner -buildconf)
if echo "$conf" | grep -q -- '--enable-gpl'; then echo "GPL build refused (D40)" >&2; exit 1; fi
if echo "$conf" | grep -q -- '--enable-nonfree'; then echo "nonfree build refused" >&2; exit 1; fi
"$ff" -hide_banner -L | grep -q 'Lesser General Public License' || { echo "not LGPL" >&2; exit 1; }
"$ff" -hide_banner -encoders | grep -q h264_videotoolbox || { echo "no h264_videotoolbox" >&2; exit 1; }
"$ff" -hide_banner -filters | grep -q ' zscale ' || { echo "no zscale" >&2; exit 1; }
"$ff" -hide_banner -filters | grep -q ' tonemap ' || { echo "no tonemap" >&2; exit 1; }
for bin in "$out/bin/ffmpeg" "$out/bin/ffprobe"; do
    has=$("$bin" -hide_banner -protocols | sed -n 's/^  *//p' | sort -u | tr '\n' ' ')
    [ "$has" = "$protocols " ] || { echo "$bin: protocols are $has, expected $protocols" >&2; exit 1; }
    if otool -L "$bin" | tail -n +2 | grep -v -e '^\s*/usr/lib/' -e '^\s*/System/Library/'; then
        echo "$bin links a library outside the system" >&2
        exit 1
    fi
done

{
    echo "ffmpeg n9.0.2  $ffmpeg_url  sha256 $ffmpeg_sum"
    echo "zimg 3.0.6     $zimg_url  sha256 $zimg_sum"
    echo "built $(date -u +%Y-%m-%dT%H:%M:%SZ) on macOS $(sw_vers -productVersion), $(clang --version | head -n 1)"
    echo "configuration: $conf" | tr -s ' '
    echo "Source and build script: this file names the exact sources; scripts/build-ffmpeg-macos.sh"
    echo "in the symaira-media repository rebuilds the binaries (LGPL 2.1 section 6)."
} > "$out/BUILDINFO.txt"
ls -l "$out/bin"
