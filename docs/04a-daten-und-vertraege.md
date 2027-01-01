# Daten und Verträge: Symaira Media v0.3

> Status: v0.2 freigegeben (2026-11-09, Daniel; D43); v0.3 ergänzt Konten, Rechte, Einladungen (D47 bis D51, ADR 0011), mit G5 freigegeben (D53) · Teil von [04-architektur.md](04-architektur.md)

## Ergebnis zuerst

Eine SQLite-Datenbank mit fortlaufenden, vorwärts gerichteten Migrationen hält allen Zustand, Geheimnisse verschlüsselt; Medien bleiben Dateien. Neu in v0.2: Bibliotheken, Geräteprofile, Download-Wege, Importquellen und Fremdserver als Daten statt fester Annahmen. Drei Verträge tragen das Produkt: HTTP-API v1 für App, Web und CLI, MCP-Werkzeuge für Agenten und das Backup-Format. Alle Verträge sind versioniert und durch Schema-Tests abgesichert. Agenten bekommen Lese- und Vorschlagswerkzeuge, aber kein Freigabewerkzeug. Neu in v0.3: Konten mit Rechtesätzen, Einladungen und Kontingenten (ADR 0011).

## 1. Daten

### Entitäten

| Entität | Kernfelder (Auswahl) | Besitzer | Hinweis |
|---|---|---|---|
| `account` | id, name, art (eigentümer, haushalt, gast), pw_hash (Argon2id), totp_secret_ref, status (aktiv, gesperrt), ablauf, fehlanmeldungen, verlauf_für_admin_sichtbar | `auth` | genau ein Eigentümer; Registrierung nur per Einladung (ADR 0011) |
| `permission_set` | account_id, vorlage_herkunft, rechte (Liste aus geschlossenem Enum), bibliotheken (alle oder Liste), altersgrenze_max, streams_max, bitrate_remote_max, kontingente (art, anzahl, zeitraum) | `auth` | Vorlagenänderung wirkt nicht rückwirkend |
| `permission_template` | id, name, rechtesatz | `auth` | Voreinstellung: Nur schauen, Schauen und wünschen, Familie, Mitverwalter |
| `invitation` | id, token_hash, rechtesatz, ablauf, erstellt_von, angenommen_von, widerrufen | `auth` | einmalig; Token nur als Hash |
| `request_quota_usage` | account_id, art, zeitpunkt | `acquisition.wanted` | rollierendes Fenster |
| `profile` | id, account_id, name, kind (ja, nein), altersgrenze (system, stufe), einschränkungen, sprachen_bevorzugt, pin_hash | `auth` | Rechte nur einschränkend; Kinderprofil ohne Wünsch- und Freigaberecht |
| `library` | id, art (film, serie), pfad, pflichtsprachen, wunschsprachen, qualitätsprofil | `catalog` | mehrere Bibliotheken je Server |
| `device_profile` | id, name, videocodecs, audiocodecs, hdr, max_auflösung | `playback`, `acquisition` | speist Wiedergabe-Entscheidung und Codec-Regel R37 |
| `secret` | id, art, chiffrat, schlüssel_version | `secrets` | verschlüsselt; Schlüssel aus Keychain (macOS) oder Datei mit Rechten 600 bzw. Umgebung (Docker); SymVault optional (ADR 0009) |
| `download_client` | id, art (usenet_intern, torrent_intern, sabnzbd, nzbget, qbittorrent), adresse, zugang_secret, kategorie | `acquisition.clients` | ADR 0010 |
| `import_source` | id, art (sonarr, radarr, prowlarr, mediarium), adresse, zugang_secret, letzter_lauf | `import` | nur lesen |
| `foreign_server` | id, art (plex, jellyfin, emby), adresse, zugang_secret, letzter_vollständiger_abruf | `context.foreign` | R38 |
| `device` | id, account_id, profil_default, name, plattform, fähigkeiten, token_hash, zuletzt_gesehen | `auth` | Token nur als Hash |
| `api_key` | id, account_id, name, umfang (lesen, vorschlagen), token_hash | `auth` | Agentenschlüssel; höchstens Rechte des Kontos; Umfang „freigeben“ existiert nicht |
| `title` | id, art (film, serie), name, jahr, ids (tvmaze, wikidata, imdb, tmdb), fsk, status, `overview` (Herkunft `tmdb`) | `catalog` | Herkunft je Feld |
| `artwork` / `artwork_lookup` | Titel, Art (`poster`, `backdrop`, `logo`; Logo nur aus lokalen Dateien), Quelle (`local`, `embedded`, `tmdb`, `tvmaze`, `openlibrary`), Pfad, Version, Seitenverhältnis `aspect` (Breite/Höhe aus dem JPEG-/PNG-Kopf, sonst leer); je Titel letzte Suche mit nächstem Versuch (7 Tage nach „nichts gefunden“, 1 Stunde nach Ausfall) | `artwork` | Kopien unter `<Datenordner>/artwork/<Titel>/`, lokale Bilder bleiben am Ort; `embedded` = in der Buchdatei eingebettetes Cover (nur Bücher, Poster, ohne Netz: EPUB-Coverbild per OPF, bei Hörbüchern das Bild der ersten Audiodatei mit Bildstream über ffmpeg als eigenen Prozess, D40); Rangfolge `local` vor `embedded` vor `openlibrary` |
| `season`, `episode` | title_id, nummer, name, `nfo_name`, ausstrahlung, `score` | `catalog` | aus TVmaze; `score` ist der TVmaze-Schnitt (0 bis 10, CC BY-SA, darf an Agenten), leer bei zu wenigen Stimmen; Serien von vor der Migration 0045 holen ihre Folgenliste einmal nach (`title.episodes_checked`); `nfo_name` aus der Episoden-NFO (`<episodedetails><title>` in `<Dateiname>.nfo`), schlägt `name`. Ein TVmaze-Name in einer Schrift, die die Katalogsprache nicht nutzt (kyrillisch bei `de`/`en`), wird beim Lesen weggelassen (`name: null`), Clients zeigen nur `S1E1` |
| `field_source` | entität, feld, quelle (`tvmaze`, `wikidata`, `tmdb`, `manuell`, `file` für Name, Jahr und IMDb-ID aus einer NFO), abgerufen | `metadata` | Grundlage für ADR 0006 |
| `media_file` | id, pfad, größe, mtime, container, streams (JSON aus ffprobe), zuordnung (sicher, ungeklärt), `stream_download_id` (vorläufige Datei eines Films oder einer Folge, die noch lädt, D99; zählt nirgends als vorhanden) | `catalog` | Tonspuren sind Daten, nicht Releasenamen; der Ordnerscan übergeht vorläufige Zeilen, der Import übernimmt sie |
| `wanted` | title_id, account_id (leer nach Kontolöschung), profil_quelle, status (angefragt, freigegeben, überwacht, vorhanden), qualitätsprofil, original_language (ISO 639-2/B, bei Serien aus TVmaze bei der ersten Suche), `watch_now` (nur zum Schauen geholt, bis „Behalten“, D108), `quality_rule` (vom Server selbst angelegt, um einen Film durch eine bessere Fassung zu ersetzen) | `acquisition` | Ein solcher Wunsch zählt gegen kein Kontingent, steht nicht unter „Deine Wünsche sind da“ und wird sofort geschlossen, wenn die Suche nichts ergibt; geschlossen merkt er, wann der Film zuletzt geprüft wurde (30 Tage Ruhe), und erscheint in keiner Liste |
| `quality_profile` | harte Regeln (Pflichtsprachen, Codecs aus Geräteprofilen, Mindestqualität, Quellen), Präferenzen, Upgrade-Grenze, Größengrenzen je Film oder Folge, `replace_existing` (vorhandene Filme unter der Grenze nach und nach ersetzen) | `acquisition` | Daniels Testbetrieb: Deutsch Pflicht, H.264 und HEVC [I10], D29 |
| `indexer` | name, protokoll (newznab, torznab), url, api_key_secret, tageslimit, grab_limit, rate, pausiert_bis, pausengrund, streaming (spielt schon beim Laden, D136), owner_only (nur für Wünsche des Besitzers, D141) | `acquisition` | Grab-Limit fehlt in Mediarium [I10] |
| `usenet_server` | host, port, tls, verbindungen, zugang_secret | `acquisition` | |
| `release_decision` | kandidat, indexer, ergebnis (gewählt, abgelehnt), regel, werte, zeit | `acquisition` | Antwort auf R21 |
| `blocklist` | release_hash, grund, bis | `acquisition` | |
| `download` | client_id, quelle (nzb_hash, infohash), zustand, bytes_gesamt, bytes_fertig, verhältnis, seed_bis, fehler | `acquisition` | |
| `import` | download_id, ziel, zustand (geladen, geprüft, importiert, gescheitert), prüfergebnis | `acquisition` | |
| `journal` | id, operation (papierkorb, wiederherstellen, löschen, umbenennen), quelle, ziel, zustand (geplant, ausgeführt, offen, abgeschlossen) | `retention` | vor jeder Dateioperation |
| `trash_item` | journal_id, ursprung, papierkorbpfad, löschbar_ab | `retention` | |
| `play_session` | id (nie neu vergeben), gerät, datei, entscheidung (direkt, remux, audio_transcode, video_transcode), grund | `playback` | Grund für R09; unter der id liegen Untertitel und Schnitte einer Wiedergabe im Speicher |
| `progress` | profil, datei bzw. episode, position, dauer, gesehen, aktualisiert | `playback` | |
| `file_markers` | datei, größe, mtime, version, markers (JSON: intro, credits mit start und ende in Sekunden), analysiert | `markers` | D96; gilt nur, solange Größe und mtime der Datei passen; Quelle Kapitelnamen oder Audiovergleich der Folgen einer Staffel |
| `history_entry` | profil, title_id oder ungeklärt, quelle (lokal, plex, jellyfin, emby, netflix, prime, crunchyroll, mubi), zeitpunkt, anbieter_id | `context` | ein Titel, mehrere Quellen |
| `rating`, `watchlist_item` | profil, title_id, wert bzw. zeit | `context` | |
| `book_annotation` | profil, id (UUID vom Gerät, klein), title_id, file_id, art (`highlight`, `bookmark`), locator (JSON, höchstens 1024 Bytes), zitat, notiz, farbe, kapitel, erstellt, aktualisiert, gelöscht (Grabstein) | `reading` | Schlüssel `(profil, id)`, damit dasselbe Zeichen auf allen Geräten denselben Schlüssel hat; es gewinnt der neuere `updated_at`, Löschen ist ein Grabstein; „Ganz entfernen“ (D85) löscht die des eigenen Profils |
| `command` | id, art, auftraggeber (profil, agent, regel), begründung, nutzlast, zustand, freigeber, idempotenz_schlüssel | `commands` | nur anhängen |
| `standing_rule` | id, befehlsart, bedingung, erstellt_von | `commands` | stehende Freigaben, nur vom Betreiber gepflegt |
| `job` | id, art, nutzlast, zustand, lease_bis, generation, versuche | `jobs` | |
| `service_status` | dienst (`tmdb`, `wikidata`, `tvmaze`, `openlibrary`, `wikipedia`, `commons`), zustand (`ok`, `rejected` bei 401/403, `unreachable` ohne Verbindung oder bei 5xx), http_status, seit, letzte_antwort | `services` | D103; letzte echte Antwort aus den Abfragen des Servers, kein eigener Testaufruf; 429 zählt als erreichbar; ein neuer oder entfernter TMDB-Schlüssel löscht die Zeile |

### Schema, Migration, Backup

| Thema | Festlegung |
|---|---|
| Schema-Version | `PRAGMA user_version` plus Migrationstabelle; jede Migration einzeln committet; unbekannte neuere Version: Start verweigern. Mediarium warnt in diesem Fall nur [I3]; das Startverbot ist eigene Verbesserung |
| Migration | nur vorwärts; vor jeder Migration automatisches Backup; scheitert das Backup, bricht die Migration ab (Mediarium warnt nur [I3]) |
| Backup | SQLite-Online-Backup plus Konfiguration in ein versioniertes Archiv; Geheimnisse nur verschlüsselt, Schlüssel nicht im Archiv; Medien sind nicht Teil des Backups |
| Restore | prüft Formatversion; danach Abgleich von Dateien gegen `media_file` und offene Journaleinträge |
| Export | `symmedia export` liefert Verlauf, Bewertungen, Merkliste je Profil als JSON |
| Löschung | Profil löschen entfernt Verlauf, Fortschritt, Bewertungen und Merkliste dieses Profils |
| Abgeleitete Daten | FTS5, Bilder, Keyframe-Indizes, HLS-Segmente; `symmedia rebuild-cache` baut neu auf |

## 2. HTTP-API v1

Alle Antworten JSON mit `schema_version`. Fehler als `{ "error": { "code", "message", "details" } }`. Authentisierung: Sitzungscookie (Web), Gerätetoken (App), API-Schlüssel (CLI und MCP).

| Bereich | Endpunkte (Auswahl) | Recht |
|---|---|---|
| Einrichtung | `GET /setup/state`, `POST /setup/{schritt}` (nur solange keine Einrichtung abgeschlossen ist) | lokal beim ersten Start |
| Sitzung und Geräte | `POST /auth/login` (bei Verwaltungskonto mit Fernzugriff plus TOTP), `POST /auth/pair` (Kopplung per Einmalcode aus dem Web oder mit Name und Passwort samt TOTP; Antwort mit Gerätetoken `smd_…`), `POST /me/pairing-codes` (Einmalcode, 5 min, nur Web-Sitzung), `POST /auth/device-requests` (Anmeldung per QR für Geräte ohne Tastatur wie das Apple TV, M5: Antwort mit Code, Abfragegeheimnis, Adressen; 10 min, öffentlich, gedrosselt), `GET /auth/device-requests/{id}` (Geheimnis in Kopfzeile `x-device-secret`; `pending`, `approved` mit Gerätetoken einmalig, `denied`, `expired`), `POST /auth/device-requests/approve` und `…/deny` (Code; nur Web-Sitzung, nicht im Kinderprofil; Seite `/link`), `GET/DELETE /me/devices`, `GET /me` (mit wirksamen Rechten und `media_kinds`, den Arten der sichtbaren Bibliotheken für die Bereiche der Apps, D61, sowie `remote_url`, der Adresse von unterwegs, solange Fernzugriff an ist, D106), `PATCH /me` (`history_visible_to_admin`, `advanced_ui`; `share_views` für das aktive Profil: andere Konten des Servers sehen dessen Gesehenes und Sterne, D101), `DELETE /me` (Selbstlöschung, R54), `POST /profiles/{id}/switch`, `GET /discovery` (Servername, Version, Kopplung möglich) | öffentlich bzw. Gerät |
| Konten und Einladungen | `GET/POST /accounts`, `PATCH /accounts/{id}` (Rechtesatz), `POST /accounts/{id}/disable`, `DELETE /accounts/{id}`, `POST /accounts/{id}/reset-link`, `GET /permission-templates`, `GET/POST /invitations`, `DELETE /invitations/{id}`, `GET /invitations/{token}` (Rechte und Sichtbarkeit vor Annahme), `POST /invitations/{token}/accept` | `users.manage` mit Web-Sitzung; Annahme öffentlich mit gültigem Token |
| Katalog | `GET /titles` (`kind=book` für Werke; optional `sort=relevance|added|newest|oldest|name`, `year_from`, `year_to`; ohne `sort` mit Suchtext nach bestem Treffer, sonst nach Name, #60; Bücher mit `authors` und `formats`; optional `poster`, `backdrop` und `logo` als relative URL mit `?v=<version>`, dazu `poster_aspect` = Breite/Höhe des Posters, z. B. `1.0` für quadratische Hörbuchcover, fehlt wenn unbekannt; Agentenschlüssel bekommen es nicht), `GET /titles/{id}` (zusätzlich optional `household`: andere Profile des Servers, die teilen, mit `profile`, `watched_at` und `rating`, nicht für Gäste und Agentenschlüssel, D101; optional `review`: Notiz, Sterne je Kategorie (`aspects`) und die möglichen Kategorien (`offered`) des eigenen Profils, nicht für Agentenschlüssel, D129; optional `overview` mit `sources.overview` = `tmdb`, gefüllt aus dem `<plot>` (sonst `<outline>`) einer Kodi-NFO neben den Medien (`movie.nfo`, `<Dateiname>.nfo`, `tvshow.nfo`, ohne Netz, vor TMDB) oder von TMDB; Bücher mit `formats`: Format, Dateien, Kapitel, Dauer, D64; mit aktivem Profil, sobald es den Titel gesehen hat, `last_watched_at` (Unix-Sekunden des letzten Sehens) und `watched_sources` (sortierte Quellen: `local`, `manual` oder ein Anbieter)), `GET /titles/{id}/artwork/{poster\|backdrop\|logo}` (Bild mit `ETag`, bei `v=` `Cache-Control: private, max-age=31536000, immutable`, sonst 300 s; optional `w=<Pixel>`: verkleinerte Kopie, lange Seite auf der nächsten Stufe 320, 640, 960, 1280, 1920 oder 2560 (darüber das Original), nie größer als das Original, Poster und Backdrops als JPEG, Logos als PNG, beim ersten Abruf mit ffmpeg als eigenem Prozess erzeugt (D40, höchstens zwei gleichzeitig) und unter `<Datenordner>/artwork/sized/` gehalten, eigenes `ETag` `<Version>-w<Stufe>`; WebP, fehlendes ffmpeg oder ein Fehler liefern das Original; Quellen: Bilddateien neben den Medien (`poster`, `fanart`, `clearlogo`, je auch als `<Dateiname>-<art>`), bei Büchern danach das eingebettete Cover (EPUB, Audiotags), TMDB mit Schlüssel `tmdb_api_key`, TVmaze, Open Library; Hintergrundjobs, nie in der Anfrage; Agentenschlüssel bekommen weder Bilder (auch kein `logo`) noch `overview`, die Bildroute antwortet ihnen 404), `GET /search?q=`, `GET /files/unmatched`; Zuordnung vor der Namenssuche über IDs aus der Kodi-NFO (`<uniqueid type="imdb\|tmdb\|tvdb\|wikidata">`, alt `<id>`, `<imdbid>`, `<tmdbid>`, `<tvdbid>`; `movie.nfo`, `<Dateiname>.nfo`, `tvshow.nfo`): IMDb-/Wikidata-/TMDB-Treffer bei Wikidata (nur als Suchschlüssel, die TMDB-ID wird nicht gespeichert), bei Serien TVmaze per TVDB/IMDb, sicher mit `match_reason` `nfo_id`; kennt Wikidata die IMDb-ID eines Films nicht, entsteht der Titel aus `<title>`/`<year>` der NFO (sonst Ordnername) mit `imdb_id`, Quelle `file` | `play`; Bibliotheks- und Altersfilter in der Abfrage; Titel außerhalb der Bibliothek nur mit `discover` |
| Wünsche | `GET /discover?kind=movie|series|book&q=` (optional `sort=relevance|popularity|newest|oldest|title`, `year_from`, `year_to`, `language` als ISO-639-1-Code der Originalsprache, `status=new` ohne Vorhandenes und Angefragtes, bei Büchern `match=title|author`; gefiltert wird vor dem Kürzen auf 20, `left_out_unknown` nennt die Zahl der Treffer ohne bekanntes Jahr oder bekannte Sprache, #58) (Bücher: Werke aus Wikidata mit `authors` und `formats`, dem Stand je Format: vorhanden, gewünscht, angefragt oder frei; nur Formate mit Bibliothek ihrer Art; dahinter Werke, die nur Open Library kennt, ohne `wikidata_id`, D112; keine Aufsätze, Abschlussarbeiten, Blogbeiträge oder Ausgaben, und nur Treffer, deren Titel und Autoren mindestens die halbe Suche nennen, #57), `GET /discover/facts?kind=&wikidata_id=` (Fakten eines Titels, der nicht in der Bibliothek ist, für die Vorschau: Genres, Bewertungen, Besetzung, Trailer, Rezeption; live aus Wikidata, Recht `discover`), `GET /trailer?kind=movie|series&wikidata_id=` (`trailer` mit `youtube_id` und `url` oder `null`: das YouTube-Video, das TMDB für den Titel nennt, für den Trailer-Knopf neben Abspielen; braucht den TMDB-Schlüssel, je Titel zwischengespeichert, Agentenschlüssel bekommen immer `null`, D105; Recht `play` oder `discover`, Gerätetoken erlaubt), `POST /wanted` (Bücher: `kind=book`, `wikidata_id`, `format` `ebook` oder `audiobook`; E-Book und Hörbuch eines Werks sind getrennte Wünsche, D64; ohne `wikidata_id` stattdessen `name` (bis 200 Zeichen) und `authors` (1 bis 10 Namen, je bis 100 Zeichen), D112), `GET /requests`, `GET /wanted` (Bücher mit `format` und `authors`), beide sowie `GET /watch-now/{id}` optional mit `nothing_fits` (`rule` und bei `language_missing` die fehlenden Sprachen in `missing`), wenn die letzte Suche den Titel fand, aber nichts annahm (#94); Jetzt schauen (D108): `POST /watch-now` (Film: `wikidata_id`; eine Folge wie bei `POST /wanted`: `kind=series`, `tvmaze_id`, `season`, `episode`), `GET /watch-now/{id}` (`state` aus `searching`, `not_found`, `loading`, `ready` mit `file_id`, `failed` mit `reason`, `gone`; `kept`; `attempt` ab 1: kann eine Fassung nicht laufen oder schlägt ihr Download fehl, folgt ohne Sperre die nächstbeste desselben Suchlaufs, höchstens 6, erst dann `failed`), `POST /watch-now/{id}/keep`, `DELETE /watch-now/{id}`; `GET /me` meldet `watch_now` (Filme), `GET /titles/{id}` `watch_now_id` (beim Film am Titel, bei Serien je Folge in `episodes`) | `request.movie`, `request.series` bzw. `request.book`; Kontingent je Art; Kinderprofile nie; Jetzt schauen zusätzlich `request.auto.movie` bzw. `request.auto.series`, keine Agentenschlüssel, Gerätetoken erlaubt, Behalten und Entfernen nur eigenes Konto oder `approve` |
| Erwerb | `GET /queue`, `DELETE /queue/{id}` (abbrechen; mit `?requeue=true` werden die geladenen Dateien gelöscht und der Wunsch bleibt überwacht, D104), `PUT /acquisition/settings` (unter anderem `disk_reserve_gb`, Standard 50, D104), `GET /decisions?title=`, `GET /indexers`, `GET /download-clients` (ohne Geheimnisse), `GET /blocklist` | lesen; Verwaltung nur mit Web-Sitzung des Betreibers, nie mit App-Gerätetoken (D34) |
| Import | `POST /imports` (Quelle, nur lesen), `GET /imports/{id}` | Betreiber |
| Befehle | `POST /commands` (Vorschlag oder direkter Befehl), `GET /commands?state=proposed`, `POST /commands/{id}/approve`, `POST /commands/{id}/reject` | Freigabe mit `approve` bzw. passendem Verwaltungsrecht je Art |
| Aufbewahrung | `GET /retention/preview`, `GET /trash`, `GET /journal?state=open`; `POST /retention/rules/{id}/run` (Regel von Hand ausführen; `files` = das `file` jeder Zeile der gezeigten Vorschau, Pflicht: ohne Liste 400 und nichts wird verschoben; es gehen nur Dateien daraus, die noch fällig und unverändert sind) | lesen; Ausführen `library.delete` |
| Wiedergabe | `POST /playback` (Gerätefähigkeiten, optional `profile_ids` oder `watch_session_id` für gemeinsames Schauen), Antwort mit Entscheidung, Grund, Stream-URL, `markers` (Intro, Abspann), `next` (nächste abspielbare Folge der Serie, D96), dazu, wenn das Gerät mit `capabilities.subtitles` danach fragt (`all`, `own` für die Sprachen des Profils, `apart` für eine Webseite, die den Text selbst lädt und in der Playlist keine will; ohne Angabe wie früher keine), `subtitles` (Textspuren mit `id`, `language` nach BCP 47, `name`, `forced`, `sdh`) und `subtitle` (die Spur, die von selbst erscheint, D118); der HLS-Strom trägt sie als WebVTT (`master-all.m3u8`, `master-own.m3u8`, `s<id>.m3u8`, `s<id>-<n>.vtt`), bei einer Direktdatei gibt es `s<id>.vtt`; `master-all.m3u8` nennt dazu die Vorschaubilder am Zeitstrahl (`t.m3u8`, `t.mp4`, `t<n>.m4s`, D126); `PUT /progress` (optional `profile_ids` desselben Kontos; unter 1 s ohne Wirkung; `at` in Unix-Sekunden nur für eine offline gemerkte Stelle: eine neuere auf dem Server bleibt, zu Ende gesehen zählt trotzdem); `PUT` und `DELETE /files/{id}/watched` (gesehen, ungesehen), `DELETE /continue/{id}` (Eintrag aus „Weiter“, D119); `POST /together`, `DELETE /together/{id}`, `GET /together/current` (gemeinsame Ansicht eines Kontos auf einem Gerät, zählt als 1 Stream); `POST /watch-sessions`, `POST /watch-sessions/{key}/join`, `GET /watch-sessions/{key}` (optional `?new_code=true`), `PUT /watch-sessions/{key}` (Last-Write-Wins), `DELETE /watch-sessions/{key}` (synchrones Schauen über mehrere Geräte desselben Kontos); `GET /watch-sessions/{key}/invite`, `POST /watch-sessions/{key}/guests`, `GET /foreign-views`, `POST /foreign-views/{key}/resume` (Gäste mit Konto auf diesem Server per Einmal-QR/Code, getrennter Gastverlauf nach R55, explizite Übernahme mit Größen- und Längenprüfung ohne Dateikopie) | `play`; Stream-Limit, Bitrate und `play.transcode` fließen in die Entscheidung; Token-Prüfung je Segment; Kinderprofil trägt nur sich selbst ein und lädt keine Gäste ein, strengste Altersgrenze aller Beteiligten gilt (ADR 0011); Gasteinladung und `foreign-views` sperren Agentenschlüssel |
| Lesen und Hören (Stufe 2) | `POST /files/{id}/open` (Lesesitzung mit Token; für EPUB Kapitelfolge und Inhaltsverzeichnis, je Kapitel mit `size` = entpackte Größe der Datei im Archiv, damit der Anteil nach Textmenge rechnet; Einträge des Inhaltsverzeichnisses mit `level` = Tiefe in der Gliederung, fehlt bei 0, und `spine` leer, wenn der Eintrag außerhalb der Lesereihenfolge liegt; die Positionen bleiben stabil, weil Stand und Notizen sie als Kapitelindex speichern), `GET /book/{token}/file` (Byte-Bereiche), `GET /book/{token}/epub/{*path}` (Dokument aus dem Archiv, Sandbox-CSP, keine Skripte), `GET/PUT /titles/{id}/reading` (Stand je Format mit `locator`, Kapitel, Anteil, fertig, `at` wie bei `PUT /progress`; Angebote „ab Kapitel n weiter“, D65), Weiterlesen und Weiterhören in `GET /continue` (`books`) | `play`, aktives Profil; Gerätetoken erlaubt; jede Anfrage mit Token prüft Anmeldung und Rechte erneut (R53) |
| Markierungen und Notizen (D91) | `GET /titles/{id}/annotations` (alle Markierungen, Notizen und Lesezeichen des aktiven Profils zu dem Werk, Grabsteine eingeschlossen), `PUT /titles/{id}/annotations/{uuid}` (eine Markierung mit `file_id`, `kind` `highlight` oder `bookmark`, `locator`, `quote`, `note`, `color`, `chapter`, `created_at`, `updated_at`, `deleted`; es gewinnt der neuere `updated_at`, die Antwort ist immer der gespeicherte Stand mit 200) | `play`, aktives Profil; Gerätetoken erlaubt; Bibliotheksfilter und Altersgrenze wie `/reading`, `file_id` muss eine E-Book-Datei des Werks sein |
| Buch hinzufügen (D91) | `POST /books?name=` mit der Datei als Rumpf (bis 512 MiB, in eine Datei gestreamt, nicht in den Speicher): EPUB (lesbar, ohne DRM) oder PDF (Kopf `%PDF-`) in die erste sichtbare Buchbibliothek, Hörbuchdateien (M4B, M4A, MP3 und die übrigen Endungen des Hörbuch-Scans, mit einer Tonspur, die `ffprobe` liest) in die erste sichtbare Hörbuchbibliothek (Plan buch-zu-hoerbuch, Phase 7), Ablage `Autor/Titel/Dateiname` wie beim Import, PDFs ohne Angaben unter `Importiert/`; liegt dieselbe Datei (Größe und SHA-256) schon in einer sichtbaren Bibliothek derselben Art, wird nichts kopiert und ihr Werk geantwortet (`existing: true`), sonst bekommt der gleiche Name eine Nummer; danach Scan und Gruppierung, Antwort 201 mit `title_id`, `file_id`, `existing` | `request.book`, Sitzung oder Gerätetoken; Agentenschlüssel werden abgewiesen; 409 `no_book_library` bzw. `no_audiobook_library` ohne sichtbare Bibliothek der Art, 422 mit Grund bei abgelehnter Datei (`unsupported_type`, `unreadable`, `not_a_pdf`, `drm_protected`) |
| Buchcover (D91) | `PUT /books/{id}/cover` mit dem Bild als Rumpf (JPEG `FF D8 FF` oder PNG `89 50 4E 47`, bis 10 MiB): schreibt `<Dateiname>-poster.jpg` bzw. `.png` neben die E-Book-Datei, den Namen, den die lokale Cover-Suche liest; liegt dort schon ein eigenes Poster oder ein generisches `poster`/`folder`/`cover` (in einem geteilten Ordner wie `Importiert/` zählt nur der eigene Dateiname), wird nichts geschrieben; danach liest der Server das Cover ohne Netz neu. Antwort 200 mit `written` und `poster` (relative URL, sonst `null`) | `request.book`, Sitzung oder Gerätetoken; Agentenschlüssel werden abgewiesen; 404 ohne sichtbare E-Book-Datei, 422 `not_an_image` |
| Übernahme Audiobookshelf (Stufe 2) | `GET/POST /audiobookshelf` (Server mit Adresse und Token, der Token kommt nie zurück), `PUT/DELETE /audiobookshelf/{id}`, `POST /audiobookshelf/{id}/read` (Bibliotheken, Ordner, Nutzer lesen), `PUT /audiobookshelf/{id}/users/{abs_id}` (Profil wählen), `POST /audiobookshelf/{id}/libraries` (Bibliothek `audiobook` und `book` für einen gelesenen ABS-Ordner anlegen und scannen; `path`, optional `ebook_path`), `POST /audiobookshelf/{id}/import` (Hörfortschritt der zugeordneten Nutzer, Bericht je Nutzer) | `acquisition.manage`, nur mit Sitzung; gegenüber ABS nur GET |
| Kontext | `GET /history`, `POST /history/imports`, `GET /history/providers`, `GET /history/unmatched`, `POST /history/unmatched/{key}/match` (Titel oder ignorieren), `POST /history/manual` und `DELETE /history/manual/{id}` („woanders gesehen“, Quelle `manual`), `PUT/DELETE /titles/{id}/stars` (0,5 bis 5 in halben Schritten; die Titelseite liefert `rating` exakt, `stars` gerundet für ältere Apps und `star_step` 0,5), `PUT /titles/{id}/review` (ersetzt Notiz und Sterne je Kategorie, leer löscht, D129), `GET /watchlist`, `PUT/DELETE /watchlist/{id}`, `GET /tonight?profiles=&kind=` (bis zu 40 Kandidaten mit Begründungen `watchlist`, `stars`, `history` samt `genre`, `new`, `unseen`, M4, D127; je Kandidat optional `scores`, `poster` und `backdrop` wie in der Titelliste) | `play`, aktives Profil; Gerätetoken erlaubt |
| Medienbereiche | `GET /areas/{key}?genre=&audience=&format=` (`key` aus `movies`, `series`, `books`; `books` umfasst jedes Buchwerk mit E-Book oder Hörbuch, optional `format` aus `ebook` oder `audiobook` engt es ein (D107); `audiobooks` bleibt für Apps vor D107 und entspricht `books?format=audiobook`; optional `genre` höchstens 40 druckbare Zeichen und `audience` aus `kids` bis 6 Jahre oder `family` strengste Profilgrenze des Kontos); liefert `area`, `audience` (`kids_max_age`, optional `family_max_age`), `genres` (höchstens 40 mit Anzahl), `titles` (höchstens 2000 `TitleSummary` mit `truncated`), `for_you` (höchstens 12 aus Verlauf/Merkliste) und `popular` (höchstens 12 aus Ansichten/Wünschen/Neuzugängen der letzten 30 Tage); kein Aufruf nach außen (D95) | `play`, Bibliotheks- und Altersfilter; Gerätetoken erlaubt; Agentenschlüssel erhalten keine Bilder (ADR 0006) |
| Betrieb | `GET /health`, `GET /status` (Adapter, Kontingente, Host-Grenzen), `GET /events` (SSE) | lesen |
| Dienste (D103) | `GET /services`: je externer Dienst `id`, `name`, `group` (`metadata`, `indexers`, `downloads`, `foreign`, `storage`), `state` (`ok`, `unknown`, `missing_key`, `rejected`, `unreachable`, `error`, `disabled`, `low_space`), bei `storage` zusätzlich `storage` mit `folders`, `free_bytes`, `total_bytes`, `reserve_bytes` (ein Eintrag je Laufwerk mit Download- oder Bibliotheksordnern, `attention` unter der Reserve, D104), `attention`, `since`, `checked_at`, `detail` (HTTP-Status oder letzter Adapterfehler), `key` (nur bei Diensten mit Schlüssel: gespeichert ja/nein, nie der Schlüssel). `attention` gilt bei abgelehntem Schlüssel, bei fehlendem TMDB-Schlüssel nur, solange ein Film kein Cover hat, bei Ausfall erst nach einer Stunde, bei Adaptern mit letztem Fehler. Die Apps zeigen damit dem Eigentümer einen Hinweis in „Aktivität“ (D137); Schlüssel werden nur im Web auf `/manage/services` eingetragen | `server.manage`; Gerätetoken erlaubt |

Fehlercodes (Auswahl): `unauthenticated`, `forbidden`, `second_factor_required`, `stream_limit_reached`, `request_quota_reached`, `invitation_invalid`, `not_found`, `conflict_idempotent` (Befehl schon ausgeführt, Ergebnis wird erneut geliefert), `quota_exhausted`, `adapter_unavailable`, `secret_unavailable` (Schlüssel oder Vault fehlt, scheitert geschlossen), `unsupported_media`.

Schreibende Fachaktionen laufen ausschließlich über `POST /commands`; Komfort-Endpunkte wie `POST /wanted` erzeugen intern denselben Befehl ([I3] Muster 5).

### Auswahl der Veröffentlichung und Anheben der Qualität

Nach den harten Regeln entscheiden Punkte, jeder mit seinen Werten gespeichert: Auflösung, Quelle, Codec, Sprachen, Datenrate (bis 60 Punkte gegen eine gute Größe: Film 2160p 40 GB, 1080p 14 GB H.264 oder 9 GB HEVC, 720p 5 GB; Folge ein Viertel; Staffelpakete keine), Bildformat ab 1080p (HDR10 25, mit Dolby Vision 35, HDR10+ 5 mehr, Dolby Vision ohne HDR10-Basis nur 10), Ton (verlustfrei 25, Dolby Digital Plus 20, DTS-HD 18, DTS 12, Dolby Digital 8, Atmos 10, ab 5.1 weitere 5) und AV1 mit −60. Hochgerechnete Fassungen und 2160p unter 8 GB (Folge 1,5 GB) zählen höchstens wie die Auflösung darunter. Bei Gleichstand gewinnt die größere Datei.

Welches Profil für eine Film- oder Serienbibliothek gilt, setzt `PUT /api/v1/libraries/{id}/quality-profile` mit `quality_profile_id`; ohne eigene Wahl gilt das erste. `min_size_mb` und `max_size_mb` gelten je Film oder Folge; bei Staffelpaketen je Folge der Staffel. Wie viele das sind, sagt der Wunsch oder bei einer ganzen Serie der Katalog (ausgestrahlte Folgen); ist die Anzahl unbekannt, gilt die obere Grenze für 30 Folgen, sonst bleibt die Größe ungeprüft (`to_verify`: `size`).

Mit `replace_existing` legt der Job `quality_upgrade` alle 30 Minuten höchstens einen Ersatzwunsch an (Konto des Besitzers, freigegeben, `wanted.quality_rule`): nur Filme unter `upgrade_until_height`, nicht in den letzten 24 Stunden geschaut, nicht in den letzten 30 Tagen geprüft, kein anderer Wunsch offen, Länge und Sprache jeder Tonspur bekannt (Kommentare ausgenommen); nur solange über der Speicherreserve doppelt so viel wie `max_size_mb` (sonst 40 GB) frei ist, alle eingeschalteten Indexer gefragt werden können (keiner pausiert, von keinem Tageslimit mehr als die Hälfte verbraucht) und kein Schattenbetrieb läuft. Er nimmt weder hochgerechnete noch zu kleine 2160p-Fassungen noch Dolby Vision ohne HDR10-Basis, keine, der laut Name eine Sprache der vorhandenen Datei fehlt (`language_lost`; „DL“ zählt für eine weitere), und ohne `max_size_mb` nichts über 40 GB. Der Import sieht sich die Datei selbst an und lehnt ab, was nicht derselbe Film ist: Länge außerhalb von 2 % (`length`; 25 statt 24 Bilder je Sekunde sind mitgerechnet), fehlendes Ende (`incomplete`: keine Matroska-Datei mit Größenangabe, sie reicht über das Dateiende hinaus, oder der Suchindex fehlt oder endet vor dem Film), fehlende Sprache, mehrere Bildspuren (`several_videos`), nur Dolby Vision. Hat in den letzten vier Stunden jemand den Film geschaut, versucht er es alle 30 Minuten wieder. Hat sich die alte Datei inzwischen geändert, bleibt sie (`original_changed`, ohne Sperre des Releases). Nach drei Downloads endet der Wunsch. Aus den Neuheiten der Indexer (RSS) nimmt er nichts. Scheitert der Import, etwa weil die Platte fehlt, beginnt er alle 30 Minuten neu, und solange wird kein anderer Film ersetzt. Die alte Datei kommt über das Journal in den Papierkorb, Stand und Gesehen-Marken bleiben. `GET /wanted` und `GET /requests` nennen `quality_rule`.

### Maschinenlesbarer Vertrag (Issue #94)

`contracts/api-v1.openapi.json` beschreibt jede Route aus `crates/symmedia/src/access.rs` (Methode, Pfadparameter, benötigtes Recht, Fehlerantworten); die Liste wird aus `access::ROUTES` erzeugt und kann deshalb nicht von den tatsächlich erlaubten Routen abweichen. Für die Routen, die die Apple-App dekodiert, hängt ein Antwortschema an der Operation, das aus einer aufgezeichneten Antwort abgeleitet ist.

Diese goldenen Antworten liegen in `apple/Tests/SymmediaKitTests/Fixtures/golden/` und entstehen im Test `api_contract_and_golden_answers_are_current` aus dem In-Process-Server (kein Netz, `metadata::Offline`). Zeitstempel, Token, Server-ID und Laufwerksgrößen ersetzt der Test durch feste Platzhalter, damit die Dateien stabil bleiben. `make update-api-contract` schreibt Vertrag und Antworten neu; `make check` schlägt fehl, sobald eine von beiden vom Server abweicht. `SymmediaKitTests` dekodiert jede goldene Antwort mit dem Decoder der App, und der macOS-Job in `.github/workflows/apple.yml` führt diese Tests bei Änderungen an `apple/`, `contracts/` oder `crates/` aus. Nicht aufgezeichnet sind Routen, die eine lebende Metadaten-Quelle brauchen (`/discover`, `/series/{id}/episodes`, `/people/{qid}/titles`) — sie laufen offline nicht.

## 3. CLI und MCP

| Werkzeug bzw. Befehl | Wirkung | Art |
|---|---|---|
| `library_search`, `title_get`, `files_unmatched` | Katalog lesen | lesen |
| `queue_status`, `decision_explain` | Warteschlange, Gründe für Wahl oder Ablehnung | lesen |
| `history_list`, `watchlist_list`, `recommend_candidates` | Verlauf, Merkliste, Kandidatenliste | lesen |
| `rules_get`, `indexers_status`, `errors_list`, `journal_open` | Regeln, Kontingente, Fehler, offene Journaleinträge | lesen |
| `retention_preview` | Aufräumvorschau mit Mengen | lesen |
| `propose_wanted`, `propose_cleanup`, `propose_rule_change`, `propose_match`, `propose_retry` | Vorschlag mit Pflichtfeld Begründung | vorschlagen |
| `proposal_status` | Stand eines eigenen Vorschlags | lesen |

Regeln: Antworten enthalten nie Geheimniswerte und nie Felder mit Herkunft `tmdb`. Die CLI spiegelt dieselben Werkzeuge als Unterbefehle mit `--json`; Admin-Befehle (`serve`, `backup`, `restore`, `import`, `rebuild-cache`) laufen nur lokal auf dem Host. Ein Freigabewerkzeug gibt es für Agenten nicht; stehende Regeln legt nur der Betreiber im Web an.

## 4. Bedrohungen (STRIDE, kurz)

| Bedrohung | Beispiel | Gegenmaßnahme |
|---|---|---|
| Spoofing (Einladung) | Einladungslink gelangt an Fremde | einmalig, Ablauf (Vorschlag 7 Tage), widerrufbar; Admin sieht Annahme; Token nur als Hash |
| Spoofing (Anmeldung) | Passwort erraten oder abgegriffen | Argon2id; Sperre nach Fehlanmeldungen; TOTP für Verwaltungskonten bei Fernzugriff (D50) |
| Spoofing | Fremder Client gibt sich als App aus; gefälschter Bonjour-Eintrag im LAN | Kopplungscode mit Bestätigung durch Erwachsenen; Token nur als Hash; Server-Fingerabdruck bei Kopplung angezeigt und gemerkt; Fernzugriff nur über TLS mit Anmeldung |
| Tampering | Manipulierte NZB oder Archiv mit Pfad außerhalb des Ziels; manipuliertes RAR, das den Parser angreift | Entpacken nur in eigenen Arbeitsordner, Pfadprüfung wie SymDesk [I18], Größenlimits; RAR nur im Hilfsprozess `symmedia-unrar` ohne eigenen Dateizugriff, auf macOS in der App Sandbox, der Server prüft Namen und schreibt selbst (D94) |
| Repudiation | Unklar, wer eine Löschung veranlasst hat | `command` mit Auftraggeber, Freigeber, Begründung; nur anhängen |
| Information Disclosure | Indexer-Schlüssel im Log oder in Agentenantwort | `symvault://`-Referenzen, Schwärzung im Log, Vertragstests (Q04) |
| Denial of Service | Viele Transcodes oder Torrent-Verbindungen legen den Host lahm | Prozess-Pool und Verbindungsgrenzen je Host; Ablehnung mit Grund statt Überlast |
| Exposition | Torrent-Port und Peer-Verbindungen verraten die IP des Haushalts | Hinweis im Assistenten; Bindung an eine wählbare Netzwerkschnittstelle (zum Beispiel VPN); Torrent standardmäßig aus, bis der Betreiber ihn einschaltet |
| Elevation of Privilege (Mitverwalter) | Konto mit `users.manage` gibt sich oder anderen mehr Rechte | kann nur eigene Rechte vergeben; Eigentümer unantastbar; Änderung als Befehl protokolliert |
| Information Disclosure (Gäste) | Gast findet Titel fremder Bibliotheken über Suche, Verlauf, Vorschläge, MCP | Bibliotheksfilter in der Abfrage; Rechte-Matrix-Test; Admin sieht Gastverlauf nur nach Freigabe (D48) |
| Elevation of Privilege | Kinderprofil oder Agent gibt Wunsch frei | Rechte serverseitig je Route (Deny by default); Agentenschlüssel ohne Freigaberecht; Wechsel aus dem Kinderprofil nur mit PIN (D22) |
| Prompt-Injektion über Fremdtexte | Release- oder Metadatentext enthält Anweisungen an Agenten | Fremdtexte im MCP als Daten markiert; Agenten können nur vorschlagen, ein Mensch prüft |

## 5. Module im Server (C4 Ebene 3)

| Modul | Verantwortung | Wichtige Zustände bzw. Regeln | Muster |
|---|---|---|---|
| `setup` | Einrichtungsassistent beim ersten Start; Prüfungen für Schreibrechte, atomares Umbenennen, ffmpeg, Netzwerk | offen → abgeschlossen; danach gesperrt | R39, RK16 |
| `secrets` | Verschlüsselter Geheimnisspeicher, optional SymVault | Schlüssel vorhanden / fehlt (scheitert geschlossen) | ADR 0009 |
| `discovery` | Bonjour-Anzeige `_symmedia._tcp`, Kopplung | Kopplung offen für 5 min nach Freigabe im Web (Vorschlag) | R44 |
| `auth` | Konten, Rechtesätze, Vorlagen, Einladungen, Profile, Geräte-Kopplung, Sitzungen, TOTP, API-Schlüssel je Konto | Einladung offen → angenommen / abgelaufen / widerrufen; Konto aktiv ↔ gesperrt → gelöscht; wirksame Rechte = Konto ∩ Profil ∩ Serverregeln | [I3] Muster 5, Jellyfin [41], Seerr [42], ADR 0011 |
| `ratings` | Altersfreigabesysteme je Land, Zuordnung je Titel, Eltern-Freigabeliste | Titel ohne Freigabe gilt als nicht freigegeben | R14 |
| `commands` | Einziger Mutationsweg: Befehl, Vorschlag, Freigabe, Ausführung, Protokoll; Idempotenz-Schlüssel | Vorschlag → freigegeben/abgelehnt → ausgeführt/gescheitert | [I5] Muster 7 |
| `catalog` | Titel, Staffeln, Episoden, Dateien, Zuordnung, Suche | Zuordnung sicher/ungeklärt; Herkunft je Feld | [I4] |
| `metadata` | Adapter TVmaze, Wikidata, TMDB-Bilder | Herkunftsmarke `open` bzw. `tmdb` je Feld | Q06, Q09 |
| `acquisition.wanted` | Wünsche, Anfragen, Überwachung, Merkliste-zu-Wunsch | Anfrage → freigegeben → überwacht → vorhanden | R01, R18 |
| `acquisition.indexer` | Newznab- und Torznab-Suche, RSS, Kontingente | Tageslimit, Grab-Limit, Pause bis Ablauf mit Grund | R02 |
| `acquisition.decision` | Release-Auswahl: harte Regeln vor Präferenzen, Begründung je Entscheidung | Kandidat → abgelehnt (Grund) / gewählt | [I3] Muster 2 |
| `acquisition.usenet` | NZB, NNTP-Pool, yEnc, PAR2-Prüfung und Reparatur, Entpacken | Warteschlange → lädt → prüft → repariert → entpackt → fertig / gescheitert | R03 |
| `acquisition.torrent` | Torrent-Engine (librqbit), Grenzen für Verhältnis und Seed-Zeit | Warteschlange → lädt → seedet → fertig | R34, ADR 0010 |
| `acquisition.clients` | Adapter für SABnzbd, NZBGet, qBittorrent hinter derselben Download-Schnittstelle | übergeben → läuft → fertig / gescheitert | R41, ADR 0010 |
| `acquisition.import` | Prüfung echter Tonspuren, atomare Umbenennung, Upgrade | geladen → geprüft → importiert → in Bibliothek | R04 bis R06 |
| `retention` | Aufräumregeln, Journal, Papierkorb, Wiederherstellen | Plan → Vorschau → Journal → Papierkorb → abgeschlossen | ADR 0004 |
| `playback` | Gerätefähigkeiten, Wiedergabe-Entscheidung mit Grund, HLS-Sitzungen, Fortschritt | Direktdatei / Remux / Audio-Transcode / Video-Transcode | [I2], ADR 0002 |
| `markers` | Intro und Abspann je Datei aus Kapitelnamen und Audiovergleich der Folgen einer Staffel; nächste Folge | nicht analysiert → analysiert (an Größe, mtime und Version gebunden) | D96, ADR 0002 |
| `context` | Gemeinsamer Verlauf (lokal, Fremdserver, Anbieter), Bewertungen, Merkliste, Kandidatenliste „Was gucken wir heute?“ | Eintrag sicher/ungeklärt zugeordnet | [I8], [I9] |
| `context.foreign` | Lese-Adapter Plex, Jellyfin, Emby für Gesehen-Status | Abruf vollständig und frisch / unvollständig (blockiert Löschen) | R38 |
| `i18n` | Texte für Web und Server-Meldungen in Deutsch und Englisch | | R46 |
| `jobs` | Dauerhafte Job-Warteschlange in SQLite mit Lease und Generation; Zeitpläne | ausstehend → geleast → erledigt / Wiederholung / tot | [I18] |
| `import` | Lese-Import aus Sonarr, Radarr, Prowlarr, Mediarium | Vorschau → Übernahme; optional Schattenbetrieb ohne Grabs bis Umschaltung | R07 |

## 6. Weitere Laufzeitszenarien

### Agent räumt auf, Fehlerfall Papierkorb

| Schritt | Ablauf |
|---|---|
| 1 | Agent ruft `retention_preview` und dann `propose_cleanup` auf; es entsteht ein Vorschlag mit Begründung, Mengen und Regelbezug |
| 2 | Der Betreiber gibt im Web frei; der Befehlskern prüft Frische und Vollständigkeit des Verlaufs ([I3] Muster 3) |
| 3 | Je Datei: Journaleintrag, dann Umbenennen in den Papierkorb, erst danach Bibliothekszustand ändern |
| 4 | Scheitert Schritt 3, bleibt die Datei erhalten, der Journaleintrag offen und der Auftrag im Status sichtbar; kein Löschfallback |
| 5 | Nach Ablauf der Papierkorbfrist (heute 7 Tage) endgültiges Löschen als eigener, protokollierter Job |

### Streaming-Verlauf aus Netflix (nur Selbstbau-App, D35, D42)

| Schritt | Ablauf |
|---|---|
| 1 | iPhone-App holt Verlauf mit der Anbieter-Sitzung aus dem WebKit-Speicher des Geräts (Watch-Verhalten [I9]) |
| 2 | App sendet nur normalisierte Einträge (Anbieter, Anbieter-Titel-ID, Titel, Zeitpunkt, Profilbezug) an `POST /api/v1/history/imports` |
| 3 | Server ordnet über IDs und Titel zu; unsichere Zuordnung bleibt „ungeklärt“ und erscheint zur Bestätigung |
| 4 | Abgelaufener Login oder geändertes Anbieterprofil: App meldet es, nichts wird still importiert (R15) |

### Wiedergabe in der App

```mermaid
sequenceDiagram
  participant A as App
  participant S as Server
  participant F as ffmpeg
  A->>S: Wiedergabe anfordern (Datei, Geräteprofil)
  S->>S: Entscheidung gegen Profil: direkt, Remux, Audio- oder Video-Transcode
  alt MP4 oder MOV kompatibel
    S-->>A: Direktdatei mit Byte-Ranges
  else MKV mit unterstützten Codecs
    S->>F: Keyframe-Index (einmalig)
    S-->>A: eigene Master-Playlist mit CODECS, VIDEO-RANGE, Spitzen-BANDWIDTH, I-Frame-Playlist
    A->>S: Segment n
    S->>F: Segment n kopieren
    F-->>A: Segment
  end
  A->>S: Fortschritt alle 10 s und bei Pause
```

### Ersteinrichtung

| Schritt | Ablauf |
|---|---|
| 1 | Betreiber startet den Docker-Container oder die macOS-Server-App; der Server zeigt im Log und in der Menüleiste die Adresse des Assistenten |
| 2 | Assistent auf einer Seite (D76): Name und Passwort des Eigentümers; Sprache, Land für Altersfreigaben und Tonsprachen kommen aus dem Browser. Aufklappbar „Erweiterte Einstellungen“: Speicherort, Ordnernamen, Sprache, Land, Tonsprachen |
| 3 | Der Server legt den Medienordner (Mac `~/Symaira Media`, Docker `/media`) mit `Filme` und `Serien` an, daraus je eine Bibliothek, und startet die erste Suche; ein Ordner, der sich nicht anlegen lässt, bricht vor dem Konto ab |
| 4 | Neue Dateien erscheinen über die Ordnerüberwachung von selbst; unsichere Zuordnungen landen in „ungeklärt“ |
| 5 | Später in der erweiterten Ansicht: weitere Ordner, Pflicht- und Wunschsprachen, Geräteprofile (Voreinstellung Apple-Geräte: H.264, HEVC), Download-Wege (eingebaute Usenet- oder Torrent-Engine, externer Client; Indexer trägt der Betreiber selbst ein), TOTP |
| 6 | Optional Import aus Sonarr, Radarr, Prowlarr, Mediarium und Verlauf aus Plex, Jellyfin, Emby; jeweils Vorschau vor Übernahme |

### App mit dem Server koppeln

| Schritt | Ablauf |
|---|---|
| 1 | App findet Server im LAN über `_symmedia._tcp`; außerhalb gibt der Nutzer die Adresse ein |
| 2 | Die Person meldet sich in der App mit Name und Passwort an; in der erweiterten Ansicht erzeugt sie unter „Einstellungen“ alternativ einen Einmalcode (5 min) mit QR-Code und Link `symmedia://pair` (D74, D76) |
| 3 | Das Konto meldet sich an oder ein Konto mit Recht bestätigt; der Server gibt ein Gerätetoken für dieses Konto aus, die App speichert es mit Server-Fingerabdruck in der Keychain |
| 4 | Ohne Server oder vor der Kopplung bietet die App den Demo-Modus mit eingebauten freien Clips (D39) |

### Gast aus anderem Haushalt einladen

| Schritt | Ablauf |
|---|---|
| 1 | Admin mit `users.manage` wählt im Web eine Vorlage, passt Rechte, Bibliotheken, Altersgrenze, Streams, Kontingent und Ablauf an |
| 2 | Server prüft, ob eine Adresse von außen konfiguriert ist; sonst Hinweis „nur im Heimnetz nutzbar“ mit Verweis auf Reverse-Proxy oder Tailscale-Freigabe [44] |
| 3 | Server erzeugt Link und QR-Code (Einmaltoken, Server-Fingerabdruck); der Dialog weist darauf hin, nur persönlich verbundene Personen einzuladen |
| 4 | Gast öffnet den Link in Browser oder App (Universal Link), sieht Rechte und was der Admin sehen kann (R55), legt Namen und Passwort fest |
| 5 | Konto entsteht mit genau dem Rechtesatz; Einladung verbraucht; Admin sieht „angenommen“ |
| Fehlerfall | Token abgelaufen, verbraucht oder widerrufen: `invitation_invalid`, kein Konto, Admin kann neu einladen |

### Fremdverlauf beim Umstieg

| Schritt | Ablauf |
|---|---|
| 1 | Betreiber trägt Plex, Jellyfin oder Emby nur lesend ein |
| 2 | `context.foreign` ruft den Gesehen-Status regelmäßig vollständig ab und merkt sich den Zeitpunkt des letzten vollständigen Abrufs |
| 3 | `retention` löscht nur, wenn alle eingetragenen Quellen vollständig und frisch sind (R38, [I3] Muster 3) |

## 7. Wiederverwendung (v0.2)

| Baustein | Quelle | Lizenz | Entscheidung | Begründung |
|---|---|---|---|---|
| CLI, MCP, Config, Log, SQLite, Secret-Referenzen, Update | CoreKit v0.19.0 [I13] | Apache-2.0 | Abhängigkeit | D02 |
| Theme, Keychain, MCP, UpdateCheck, DaemonKit (Server-App); Web: Tokens, `symaira-icons.css`, `symaira-topo.js` | AppKit 0.18.1 [I14], seit 2026-11-10 in CoreKit v0.20.0 (`appkit/`, auf `main` seit 2026-11-10 `swift/`; ADR 0006) | Apache-2.0 | Abhängigkeit; tvOS ergänzen (S8, CoreKit #469); fehlende Muster zuerst in AppKit | D02, D71 |
| Anbieterverlauf, Netflix-CSV, Empfehler | WatchCore [I9] | eigener Code | übernehmen | D03 |
| Server-, Token-, Add-on-Muster | SymDesk [I18] | eigener Code | Muster | Standalone-first |
| HTTP, Laufzeit | axum, tokio | MIT | Abhängigkeit |
| OpenAPI-Vertrag | eigener Code: `contracts/api-v1.openapi.json` aus `access::ROUTES` erzeugt | Apache-2.0 | kein `utoipa`: die Routenliste existiert schon, nur die Antwortschemata der von der App genutzten Routen kommen aus aufgezeichneten Antworten (Abschnitt 2) |
| Usenet-Nebenarbeit | yenc; par2-rs, par3-rs, reedsolomon-rs; unrar-rs; sevenz-rust2 | MIT/Apache; Apache-2.0; Apache plus UnRAR-Bedingung; Apache-2.0 | Abhängigkeit nach `cargo deny` | [27] |
| Torrent-Engine | librqbit 9.1.0 (rqbit) | Apache-2.0 (Crate-Metadaten und LICENSE geprüft 2026-11-09) | Abhängigkeit, Spike vor M2 | D36 |
| Bonjour/mDNS | mdns-sd 0.21.7 | Apache-2.0 oder MIT | Abhängigkeit | R44 |
| Medienwerkzeuge | FFmpeg | LGPL-Build | separater Prozess | D40 |
| Web-Player | hls.js | Apache-2.0 [35] | Abhängigkeit | D18 |
| Apple-Player | AVPlayer, AVKit | Plattform | nutzen | D19 |
| Vorbilder | Mediarium, Scryer, Ferrofin, Remux | AGPL bzw. GPL | nur Muster | Clean Room |
