#!/usr/bin/env bash
# Starts the contract environment (detached) and configures what the images cannot take from
# files: NZBGet's news server, the seeder's torrents, Jellyfin, Emby and the Servarr apps.
# Idempotent.
#   CONTRACT_ENV=/path/to/env tests/contract/up.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
: "${CONTRACT_ENV:?set CONTRACT_ENV to a host directory}"
export CONTRACT_ENV

python3 -I "$here/make_fixtures.py" "$CONTRACT_ENV/fixtures" >/dev/null
python3 -I "$here/prepare.py" "$CONTRACT_ENV" >/dev/null
docker compose -f "$here/compose.yaml" up --detach --quiet-pull

wait_http() {
  for _ in $(seq 1 90); do
    if curl -fsS --noproxy '*' -o /dev/null "$1" 2>/dev/null; then return 0; fi
    sleep 1
  done
  echo "timeout waiting for $1" >&2
  return 1
}

# NZBGet writes its default config on first start; point Server1 at the test server.
wait_http "http://symmedia:contract-nzbget@127.0.0.1:19267/jsonrpc/version"
conf="$CONTRACT_ENV/config/nzbget/nzbget.conf"
if ! grep -q '^Server1.Host=nntp$' "$conf"; then
  sed -i.bak -e 's/^Server1.Active=.*/Server1.Active=yes/' -e 's/^Server1.Host=.*/Server1.Host=nntp/' \
    -e 's/^Server1.Port=.*/Server1.Port=119/' -e 's/^Server1.Encryption=.*/Server1.Encryption=no/' \
    -e 's/^Server1.Username=.*/Server1.Username=test/' -e 's/^Server1.Password=.*/Server1.Password=test/' \
    -e 's/^Server1.Connections=.*/Server1.Connections=4/' "$conf"
  docker compose -f "$here/compose.yaml" restart nzbget >/dev/null
  wait_http "http://symmedia:contract-nzbget@127.0.0.1:19267/jsonrpc/version"
fi

wait_http "http://127.0.0.1:19280/api?mode=version&output=json"
wait_http "http://127.0.0.1:19200/stats"

# qBittorrent 5 answers a good login with 204 and a QBT_SID cookie (4.x: 200 "Ok.").
qbit_login() {
  for _ in $(seq 1 90); do
    code=$(curl -sS --noproxy '*' -o /dev/null -w '%{http_code}' -c "$2" \
      --data "username=symmedia&password=contract-qbittorrent" "http://127.0.0.1:$1/api/v2/auth/login" || true)
    if [ "$code" = 200 ] || [ "$code" = 204 ]; then return 0; fi
    sleep 1
  done
  echo "timeout waiting for qBittorrent on $1" >&2
  return 1
}
jar="$(mktemp)"
qbit_login 19281 "$jar"
# Seeder: add every test torrent with the files already in place; 409 = already there.
qbit_login 19282 "$jar"
for t in "$CONTRACT_ENV"/fixtures/files/*.torrent; do
  code=$(curl -sS --noproxy '*' -o /dev/null -w '%{http_code}' -b "$jar" -F "torrents=@$t" -F "savepath=/seed/" \
    http://127.0.0.1:19282/api/v2/torrents/add)
  case "$code" in 200|409) ;; *) echo "seeder refused $t (HTTP $code)" >&2; exit 1 ;; esac
done
rm -f "$jar"
# Jellyfin and Emby: wizard, film library, users, watched films, API key (phase 7).
python3 -I "$here/foreign_setup.py" "$CONTRACT_ENV" >/dev/null
# Audiobookshelf: users, book library, listening progress, API token (Stufe 2 phase 7).
python3 -I "$here/abs_setup.py" "$CONTRACT_ENV" >/dev/null
# Sonarr, Radarr, Prowlarr: titles, own indexer, SABnzbd (phase 8).
python3 -I "$here/arr_setup.py" "$CONTRACT_ENV" >/dev/null
echo "contract environment ready in $CONTRACT_ENV"
