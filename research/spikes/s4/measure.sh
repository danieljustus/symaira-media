#!/bin/bash
# Spike S4: RSS of the server after scan, match and 10 minutes idle.
#   measure.sh BIN MEDIA OUT PORT
# Native macOS run. Raw samples go to OUT (outside the repo, D55).
set -eu
BIN=$1; MEDIA=$2; OUT=$3; PORT=$4
DATA="$OUT/data"; J="$OUT/jar"; U="http://127.0.0.1:$PORT"
mkdir -p "$OUT"; rm -rf "$DATA"
"$BIN" version --json > "$OUT/version.json"
"$BIN" serve --data-dir "$DATA" --bind "127.0.0.1:$PORT" > "$OUT/server.log" 2>&1 &
PID=$!
trap 'kill $PID 2>/dev/null' EXIT
sleep 1.5
rss() { ps -o rss= -p "$PID" | tr -d ' '; }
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
curl -s -b "$J" "$U/api/v1/files/unmatched" | python3 -c 'import sys,json; print("unmatched_files", len(json.load(sys.stdin)["files"]))' | tee -a "$OUT/samples.txt"
# Idle: no requests for 10 minutes, one sample every 30 s.
for i in $(seq 1 20); do
  sleep 30
  echo "idle_$((i * 30))s rss_kib $(rss)" | tee -a "$OUT/samples.txt"
done
ls -l "$DATA" >> "$OUT/samples.txt"
"$BIN" backup --data-dir "$DATA" --out "$OUT/s4-library.db" > "$OUT/backup.json"
