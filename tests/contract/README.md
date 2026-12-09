# Contract environment (M2a)

Real download clients against self-made content only (R35): no real indexer, tracker, news
server or release is involved.

| Service | Role | Port on 127.0.0.1 |
|---|---|---|
| `nntp` | own NNTP server (`nntpserver.py`), yEnc articles of MKVs made by ffmpeg (resolution as the name claims, so the import check sees real 720p/1080p) | internal |
| `tracker` | own BitTorrent tracker (`tracker.py`) | internal |
| `indexer`, `torznab` | own Newznab/Torznab indexer (`testindexer.py`) | 19200, 19201 |
| `sabnzbd`, `nzbget`, `qbittorrent` | clients under test, images pinned by digest | 19280, 19267, 19281 |
| `seeder` | qBittorrent that seeds the test torrents | 19282 |
| `sonarr`, `radarr`, `prowlarr` | importer sources (phase 8): API keys preset in `config.xml` (`prepare.py`), titles from the apps' own lookup (metadata only), the own test indexer and SABnzbd; set up by `arr_setup.py` | 19289, 19278, 19269 |
| `jellyfin`, `emby` | foreign history sources (phase 7): film library with NFO files (IMDb ids, no metadata provider), users `symmedia` and `Ida` with watched films, API key; set up by `foreign_setup.py` | 19296, 19297 |
| `audiobookshelf` | takeover source (Stufe 2 phase 7): book library with an M4B with chapters next to an EPUB and a two-file audiobook (self-made tones, `prepare.py`), users `root` and `ida` with listening progress, API token; set up by `abs_setup.py` (answers recorded for the unit tests by `abs_record.py`) | 19300 |

`eapiserver.py` is the fake EAPI server of the direct sources (D93). It needs no container: the
contract test starts it on 19312 itself and stops it again. It serves one book (the EPUB fixture
`verwandlung.epub`), an account, a daily allowance, and two switches of its own, `/test/expire`
(the session is lost, the client must sign in again) and `/test/bot-mask` (an HTML page instead of
the file).

`make_fixtures.py` builds three releases: Big Buck Bunny (German and English audio), Sintel
(English audio only, although the name says German: the import must reject it in phase 6) and
Elephants Dream (one article missing: the download must fail).

```bash
make contract        # build fixtures, start, configure, run tests/contract_clients.rs, contract_foreign.rs and contract_importer.rs
make contract-down   # stop and remove the containers
```

`CONTRACT_ENV` (default under `Symaira_Dev/builds/symaira-media/contract/env`) holds fixtures,
client configs and downloads. Credentials in `prepare.py` are test values for this environment
only. Findings from the first run, kept as code comments in `downloads.rs`:

- SABnzbd 5.1.3 marks a job with missing articles and no par2 as "Completed"; the stage log says
  "articles were missing". The adapter reports it as failed.
- qBittorrent 5.x answers a good login with 204 and a `QBT_SID_<port>` cookie, and a duplicate
  torrent with 409.
- NZBGet drops a second download of the same content as `DELETED/COPY` unless the duplicate
  mode is `FORCE`.
- Jellyfin 12.4 accepts the API key only in `Authorization: MediaBrowser … Token="…"`; `X-Emby-Token`
  and `api_key` answer 401. Emby 4.10 reads `X-Emby-Token`. The adapter sends both.
- Emby keeps no `LastPlayedDate` for films marked as played by hand (`DatePlayed` is ignored); the
  sync then takes the moment it first saw the film as watched, never an old date.
- Radarr 6 and Sonarr 4 return keys of indexers and download clients as `********`; the importer
  asks for them at the takeover. They refuse a Newznab feed without `pubDate` even with
  `forceSave`, and Prowlarr refuses a Torznab feed whose enclosure is not
  `application/x-bittorrent` and a Usenet indexer without `redirect`; the test indexer now
  behaves like a real one.
