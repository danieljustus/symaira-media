#!/bin/sh
# Builds the demo clips of the app (M3 phase 6, D39) from the open Blender films.
#
#     tests/apple/demo_clips.sh SOURCE_DIR
#
# SOURCE_DIR holds the downloads below (checked against their SHA-256). Output goes to
# apple/Sources/SymmediaKit/DemoClips/; the clips are committed, rerun this only to change them.
# Licenses: Big Buck Bunny, Sintel and Tears of Steel CC BY 3.0, Elephants Dream CC BY 2.5,
# all (c) Blender Foundation; credits are shown in the app (DemoCatalog.credits).
set -eu

src=${1:?usage: demo_clips.sh SOURCE_DIR}
out=$(cd "$(dirname "$0")/../../apple/Sources/SymmediaKit" && pwd)/DemoClips
mkdir -p "$out"

# name | file in SOURCE_DIR | sha256 | start second | download
clips='big-buck-bunny|big_buck_bunny_720p_h264.mov|45c8bafeb9a53df7f491198d2e71529701bcf1cd51805782089fac1d32869f9b|120|https://download.blender.org/peach/bigbuckbunny_movies/big_buck_bunny_720p_h264.mov.zip
elephants-dream|ed_hd.mp4|9766c83b135ef10df2d7f5b232058e93cef9199556b2cc44ca234b75e39b1e30|435|https://archive.org/download/ElephantsDream/ed_hd.mp4
sintel|sintel-2048-stereo.mp4|24820089e5882c604eec07d6a2382ab28d28a951909aea29b0ab63fb63d80299|300|https://archive.org/download/Sintel/sintel-2048-stereo.mp4
tears-of-steel|tears_of_steel_720p.mov|efa9062d9cdb7a338e40ad530dfdf234806743f29ae6a1a136b97ece4e588e8f|520|https://archive.org/download/Tears-of-Steel/tears_of_steel_720p.mov'

length=20
echo "$clips" | while IFS='|' read -r name file sum start url; do
    path=$(find "$src" -name "$file" -type f | head -n 1)
    [ -n "$path" ] || { echo "missing $file (download: $url)" >&2; exit 1; }
    actual=$(shasum -a 256 "$path" | cut -d' ' -f1)
    [ "$actual" = "$sum" ] || { echo "$file: sha256 $actual, expected $sum" >&2; exit 1; }
    fade=$((length - 1))
    ffmpeg -nostdin -v error -y -ss "$start" -i "$path" -t "$length" \
        -map 0:v:0 -map 0:a:0 \
        -vf "scale='min(1280,iw)':-2,fade=t=in:st=0:d=0.5,fade=t=out:st=$fade.5:d=0.5" \
        -c:v libx264 -preset slow -crf 26 -profile:v high -pix_fmt yuv420p \
        -af "afade=t=in:st=0:d=0.5,afade=t=out:st=$fade.5:d=0.5" \
        -c:a aac -b:a 128k -ac 2 -metadata:s:a:0 language=eng \
        -map_metadata -1 -movflags +faststart \
        "$out/$name.mp4"
    printf '%s %s bytes\n' "$name" "$(stat -f %z "$out/$name.mp4" 2>/dev/null || stat -c %s "$out/$name.mp4")"
done
