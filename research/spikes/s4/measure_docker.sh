#!/bin/bash
# Spike S4 in the Linux container: same flow as measure.sh, RSS from /proc/1/status.
#   measure_docker.sh IMAGE PLATFORM MEDIA VIDEO_DIR OUT PORT
# MEDIA and VIDEO_DIR are mounted at the same paths, so the symlinks resolve.
# Optional: DOCKER_ENV="-e NAME=value ..." for extra container environment.
set -eu
IMG=$1; PLAT=$2; MEDIA=$3; VIDEO_DIR=$4; OUT=$5; PORT=$6
NAME=symmedia-s4; J="$OUT/jar"; U="http://127.0.0.1:$PORT"
mkdir -p "$OUT"
docker rm -f $NAME >/dev/null 2>&1 || true
docker volume rm symmedia-s4-data symmedia-s4-config >/dev/null 2>&1 || true
# shellcheck disable=SC2086
docker run -d --name $NAME --platform "$PLAT" -p "$PORT:8484" ${DOCKER_ENV:-} \
  -v symmedia-s4-data:/data -v symmedia-s4-config:/config \
  -v "$MEDIA:$MEDIA:ro" -v "$VIDEO_DIR:$VIDEO_DIR:ro" "$IMG" > "$OUT/container.id"
trap 'docker logs $NAME > "$OUT/server.log" 2>&1; docker rm -f $NAME >/dev/null; docker volume rm symmedia-s4-data symmedia-s4-config >/dev/null' EXIT
sleep 3
docker image inspect "$IMG" --format '{{.Id}} {{.Architecture}}' > "$OUT/image.txt"
rss() { docker exec $NAME sh -c 'grep VmRSS /proc/1/status' | awk '{print $2}'; }
echo "start_rss_kib $(rss)" | tee "$OUT/samples.txt"
curl -s -c "$J" -X POST "$U/api/v1/setup/owner" -H 'content-type: application/json' \
  -d '{"name":"S4","password":"spike-s4-only","language":"de"}' -o /dev/null
for lib in "Filme movie" "Serien series"; do
  set -- $lib
  id=$(curl -s -b "$J" -X POST "$U/api/v1/libraries" -H 'content-type: application/json' \
    -d "{\"name\":\"$1\",\"kind\":\"$2\",\"path\":\"$MEDIA/$1\"}" | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')
  t0=$(date +%s)
  curl -s -b "$J" -X POST "$U/api/v1/libraries/$id/scan" > "$OUT/scan-$1.json"
  echo "scan_$1_seconds $(( $(date +%s) - t0 )) rss_kib $(rss)" | tee -a "$OUT/samples.txt"
done
t0=$(date +%s)
while curl -s -b "$J" "$U/api/v1/libraries" | python3 -c 'import sys,json; sys.exit(0 if any(l["matching"] for l in json.load(sys.stdin)["libraries"]) else 1)'; do
  sleep 5
done
echo "match_seconds $(( $(date +%s) - t0 )) rss_kib $(rss)" | tee -a "$OUT/samples.txt"
curl -s -b "$J" "$U/api/v1/titles" | python3 -c 'import sys,json; d=json.load(sys.stdin)["titles"]; print("titles", len(d), "files", sum(t["file_count"] for t in d))' | tee -a "$OUT/samples.txt"
for i in $(seq 1 20); do
  sleep 30
  echo "idle_$((i * 30))s rss_kib $(rss)" | tee -a "$OUT/samples.txt"
done
docker exec $NAME sh -c 'cat /proc/1/status' > "$OUT/proc-status.txt"
docker exec $NAME sh -c 'cat /proc/1/smaps_rollup' > "$OUT/smaps-rollup.txt" 2>&1 || true
