# M1 Server und Web: Umsetzungsplan

> **For Hermes:** Umsetzung ist von Daniel beauftragt (2026-11-09, „fang nun mit dem coden an“). Phasen der Reihe nach, je Phase Tests zuerst, ein Commit je Aufgabe, kein Push vor dem ersten Release (D56).

**Ziel:** M1 aus `docs/05-validierung-und-roadmap.md`: Server mit Konten, Rechten, Einladungen, Bibliothek und Wiedergabe im Browser, als Docker-Image.

**Architektur:** Ein Binary `symmedia` (ADR 0001). IO-freie Fachlogik in `crates/symmedia-domain`, Server, Speicher und CLI in `crates/symmedia`. SQLite über `symaira-core-sqlite` mit eingebetteten Migrationen. HTTP über axum, alle Antworten JSON mit `schema_version`, Fehler als `{ "error": { "code", "message", "details" } }` (04a Abschnitt 2).

**Tech Stack:** Rust 1.98 (Edition 2024), tokio, axum 0.8, rusqlite über CoreKit, clap, serde, argon2. Versionen wie in `symaira-desktop` gepinnt.

**Befehle:** Alle Cargo-Aufrufe über den Wrapper `dev-external` (Ziel `Symaira_Dev/builds/symaira-media/target`). `make check` = fmt, clippy mit `-D warnings`, Tests.

---

## Phasen

| Phase | Inhalt | Anforderungen | Abnahme | Stand |
|---|---|---|---|---|
| 1 Gerüst | Workspace, `symmedia version`, Speicher mit Migrationen, `symmedia serve` mit `/api/v1/health`, JSON-Fehler, sauberes Beenden | R24 (Teil), Q07 | `make check` grün; Health-Test; Migration zweimal ohne Fehler | ✅ 2026-11-09 |
| 2 Konten und Rechte | Rechtekatalog und Vorlagen (Domäne), wirksame Rechte, Vergabegrenze, Eigentümer im Einrichtungsschritt, Anmeldung mit Sitzung, `/me`, Rechte-Middleware mit Deny by default, Rechte-Matrix-Test | R39 (Teil), R50, Q04 | Matrix-Test: jede Route gegen jede Vorlage | ✅ 2026-11-09 |
| 3 Einladungen und Verwaltung | Einladungen (einmalig, Ablauf, Widerruf), Konten ändern, sperren, löschen, Selbstlöschung, Profile mit Einschränkung, TOTP-Pflicht bei Fernzugriff, Sperre nach Fehlanmeldungen | R49, R51 (Teil), R53, R54, R55, D50 | Szenario „Gast einladen“ aus 04a als Test | ✅ 2026-11-09 (3a Einladungen, Kontoverwaltung, Sperre; 3b Profile mit Kinder-PIN, Fernzugriff mit TOTP-Pflicht, Verlaufsfreigabe) |
| 4 Bibliotheken | Bibliotheken anlegen, Ordner scannen, ffprobe-Inventar, `media_file`, Bibliotheksfilter in Abfragen | R08 (Teil), R51 | fremde Bibliothek in keiner Antwort | ✅ 2026-11-09 |
| 5 Metadaten und Zuordnung | Adapter TVmaze und Wikidata, Zuordnung sicher oder ungeklärt, Herkunft je Feld | R08, Q09 | S7-Quote ✅ 94,1 % | ✅ 2026-11-09 |
| 6 Altersfreigaben | Systeme aus Wikidata, Konto- und Profilgrenze, Titel ohne Freigabe verborgen | R14 | Kinderprofil sieht nichts Unfreigegebenes | ✅ 2026-11-09; S5 abgeschlossen (31 Systeme), Endtest mit einer echten Filmbibliothek: Kinderprofil (12) sieht keinen Titel ohne oder über Freigabe; Hand-Alter wirkt, Kinderprofil darf es nicht setzen |
| 7 Wiedergabe | Wiedergabe-Entscheidung mit Grund, Direktdatei mit Range, HLS mit eigener Playlist (Muster aus Spike S1), Fortschritt, Stream-Limit, Token je Segment | R09 bis R12, R51, ADR 0002 | S1b-Kriterien in Safari | ✅ 2026-11-09; AVPlayer-Prüfstand aus S1 bestanden (Remux, Audio- und Video-Transcode), S1b in Safari über die Weboberfläche bestanden |
| 8 Weboberfläche | Einrichtungsassistent, Anmeldung, Bibliothek, Player mit hls.js, Konten und Einladungen | R10, R39, R46 | Einrichtung ohne Rückfrage | ✅ 2026-11-09; Einrichtung in Safari ohne Rückfrage, Abläufe in Chrome geprüft |
| 9 Betrieb | Geheimnisspeicher, Backup und Restore, CLI und MCP lesend, Zuordnungsvorschläge | R19, R20, R22, R25 | Restore-Test; Schema-Vertragstest | ✅ 2026-11-09; Restore-Test (Konten, Bibliothek, Fortschritt, Geheimnisse) und Schema-Vertragstest grün, Ablauf Schlüssel → Vorschlag per CLI → Freigabe in Chrome geprüft |
| 10 Auslieferung | Docker-Image amd64 und arm64 mit LGPL-FFmpeg, Doku | R24, Q10, Q11 | Einrichtungstest auf frischem Linux | ✅ 2026-11-09; Images amd64 und arm64 mit LGPL-FFmpeg, Einrichtung bis Wiedergabe auf frischer Debian-12-VM (amd64) in Chrome ohne Konsolenfehler; S2 und S4 abgeschlossen, glibc-Einstellungen im Image (Leerlauf 111,6 MiB) |

Phasen 3 bis 10 werden vor ihrem Start in diesem Dokument zu Einzelaufgaben ausgearbeitet; die GitHub-Issues des Milestones M1 bilden die Phasen ab.

## Umsetzungsnotizen

- Rechtesatz liegt als JSON in `account.permissions` statt in einer eigenen Tabelle `permission_set` (04a); er wird immer als Ganzes gelesen und geschrieben.
- Rechte je Route stehen in `crates/symmedia/src/access.rs` (`ROUTES`); nicht eingetragene Routen liefern `forbidden`.
- TOTP-Geheimnis liegt bis Phase 9 hex-kodiert in `account.totp_secret` (`shortcut:` in Migration 0004), danach im verschlüsselten Geheimnisspeicher.
- Verlassen eines Kinderprofils: PIN des Zielprofils, ohne PIN das Kontopasswort.
- Solange Fernzugriff an ist, entstehen Verwaltungsrechte nur für Konten mit TOTP; Einladungen mit Verwaltungsrechten werden dann abgelehnt.
- Bibliotheksscan läuft vorerst innerhalb der Anfrage und ffprobe ohne Zeitlimit (`shortcut:`); beides wandert mit der Job-Warteschlange in Phase 9. Fehlgeschlagene Analysen werden bei jedem Scan wiederholt; eine Bibliothek zu löschen entfernt nur den Index, nie Dateien.
- Dateilisten und ungeklärte Dateien brauchen `library.edit`; Konten mit nur `play` sehen Bibliotheksnamen, Titel kommen mit Phase 5.
- Unbekannte API-Routen liefern `unknown_route`, unbekannte Objekte `not_found`; der Matrix-Test unterscheidet so „nicht geroutet“ von „nicht vorhanden“.
- Grenzen (Streams, Bitrate, Alter) werden bei `can_grant` noch nicht gegen die eigenen des Vergebenden geprüft (`shortcut:` im Code).
- Zuordnung (Phase 5): Regeln aus Spike S7 in `symmedia-domain::matching`, gegen die Python-Ausgaben aller 288 öffentlichen S7-Namen geprüft (Orakeltest). Adapter in `metadata.rs` stellen dieselben Anfragen wie der Spike; der Test spielt echte, gekürzte Antworten ab und scheitert bei jeder nicht aufgezeichneten Anfrage. Neu gegenüber S7: Doppelpunkt-Varianten bei fehlendem starkem Treffer (Fehlerklasse 4) und bei Einzeldateien der Dateiname als zweiter Versuch (Fehlerklasse 5). Gruppen: Film je eigener Ordner, Serie je oberster Ordner.
- Zuordnungslauf startet nach jedem Scan im Hintergrund (`spawn_blocking`, `shortcut:` bis zur Job-Warteschlange in Phase 9); fällt eine Quelle aus, bleiben die restlichen Dateien ungeprüft und kommen beim nächsten Lauf dran. Bestätigen per `POST /files/{id}/match` gilt für die ungeklärten Dateien derselben Gruppe.
- Wiedergabe (Phase 7): Segmente beginnen an Matroska-Cue-Punkten (Cues direkt gelesen, sonst ffprobe-Paketscan), je Segment ein ffmpeg-Lauf mit `-copyts` und fMP4 ohne Edit-Liste, damit das Init-Segment für alle Segmente gleich ist. ffmpeg setzt einen Sprung bei B-Frames bis 0,13 s zurück, darum suchen Kopiermodi 0,2 s hinter dem Cue. ffmpeg beendet kopierte Segmente nach Dekodierzeit; den überstehenden Videoteil des letzten Fragments entfernt `fmp4::trim_video_tail` samt seinen Bytes im `mdat` (verwaiste Bytes ließen AVPlayer AC-3/E-AC-3 rund 3 % zu langsam spielen), der Ton dieses Fragments bleibt. Ton je Segment genau von Segmentanfang bis nächstem Segmentanfang (Fix 16.11.2026, vorher 70 bis 120 ms Überlappung je Grenze, Ton stockte und fiel nach einiger Zeit aus): kopierter Ton per `noise`-Bitstream-Filter nach Paketzeit, transkodierter Ton aus zweitem Input eine Sekunde früher, auf festem 1024-Sample-Raster bei 48 kHz, AAC-Priming verworfen. Bekannte Grenze: offene GOPs (HEVC mit CRA) können an Segmentgrenzen wenige Bilder verlieren (`shortcut:`, Abhilfe wäre Schnitt auf Sample-Ebene).
- Prüfstand S1 (AVPlayer, macOS 27.2) gegen den echten Server mit zwei echten Folgen: Remux HEVC/AC-3 Start 0,70 s, H.264/AAC 0,34 s, je 20 Sprünge exakt; Audio-Transcode Start 0,50 s, Abweichung höchstens 0,036 s; Video-Transcode (VideoToolbox) Start 1,94 s, Sprünge exakt.
- Eine neue Wiedergabe beendet die vorige desselben angemeldeten Geräts; das Stream-Limit zählt andere Geräte mit Abruf in den letzten 120 s. Jeder Segmentabruf prüft Sitzung, Konto, Recht und Bibliothek (R53). Fern gilt, wer nicht aus privaten Netzen kommt; hinter einem lokalen Reverse-Proxy entscheidet die erste `X-Forwarded-For`-Adresse.
- HDR ohne HDR-Gerät wird ohne Tonemapping nach SDR umgewandelt (`shortcut:` bis ein LGPL-taugliches Tonemapping gewählt ist). Untertitel sind nicht Teil von M1 (R30 später).
- Alle Segmente bekommen 10 s Zeitversatz (`-output_ts_offset`, `playback::TS_OFFSET`): sonst beginnt Segment 0 mit negativen Decode-Zeiten (B-Frames, AAC-Vorlauf), die ffmpeg als riesige `tfdt` schreibt; AVPlayer verkraftet das, MSE-Player (hls.js) zeigen dann eine 74-Stunden-Zeitachse. Der Ablauftest prüft das.
- Weboberfläche (Phase 8): HTML vom Server mit `maud` (automatisches Escaping), Schreibaktionen per `app.js` gegen dieselbe JSON-API, damit es genau einen Rechtepfad gibt. Seiten stehen in `access::ROUTES`; ohne Sitzung leiten sie zur Anmeldung, ohne Recht zeigen sie eine 403-Seite, solange kein Eigentümer existiert führt jede Seite zum Assistenten. Strenge CSP ohne Inline-Skripte und -Stile, `Referrer-Policy: no-referrer` wegen Einladungstoken in der URL.
- Texte Deutsch und Englisch in `web::i18n` als ein Strukturtyp, der Compiler erzwingt beide Sprachen vollständig; Sprache aus `Accept-Language`, sonst Serversprache.
- AppKit-Bausteine (Tokens, `symaira-topo.js`, Icons) und hls.js 1.7.4 liegen gepinnt unter `crates/symmedia/web/vendor/` mit `SHA256SUMS`; `scripts/check-web-vendor.sh` vergleicht mit AppKit-Tag 0.18.1. Schriftdateien sind nicht eingebunden (`shortcut:`, Systemschrift als Rückfall der Tokens).
- Natives HLS nur in Safari (Apple-WebKit), sonst hls.js, auch wenn Chrome selbst HLS anbietet (D18). Der neue native HLS-Player von Chrome blieb im Test hängen.
- Der Assistent fragt Konto, Sprache, Land für Altersfreigaben, Tonsprachen und Medienordner (Ordnerauswahl über `GET /api/v1/fs/dirs`) und startet die ersten Scans. Geräteprofile und Download-Wege aus R39 kommen mit M2a.
- Suche über FTS5 (`title_fts`, Migration 0008) auf Name und Originalname, Akzente egal, jedes Wort als Präfix (D66).
- Zweiter Faktor wird als Schlüssel plus `otpauth://`-Link angezeigt, ohne QR-Code (`shortcut:`, QR folgt mit der App-Kopplung).
- Titel sind sichtbar, sobald eine ihrer Dateien in einer erlaubten Bibliothek liegt; Dateipfade nur mit `library.edit`.
- Geheimnisspeicher (Phase 9): Tabelle `secret` mit XChaCha20-Poly1305, der Eintragsname ist zusätzliche authentisierte Angabe (kopiertes Chiffrat öffnet sich unter anderem Namen nicht). Schlüssel als Hex-Datei mit Rechten 600 (Voreinstellung `<data-dir>/secret.key`, sonst `--secret-key-file` oder `SYMMEDIA_SECRET_KEY`). Falscher oder fehlender Schlüssel: `serve` startet nicht, die API antwortet `secret_unavailable` (503), nie Klartext. TOTP-Geheimnisse liegen jetzt dort; alte Hex-Werte wandern beim Öffnen einmalig um. macOS-Keychain als Schlüsselquelle folgt mit der Server-App in M3 (`shortcut:`).
- Backup ist eine SQLite-Datei aus `VACUUM INTO` plus Tabelle `backup_manifest` (Formatversion 1), läuft im Betrieb, enthält nie den Schlüssel. Restore prüft Format und Migrationen (neuere werden abgelehnt), braucht den gestoppten Server (exklusive Sperre `symmedia.lock`, die `serve` hält), legt die vorige Datenbank unter `backups/` ab und stellt sie wieder her, wenn der Schlüssel nicht passt. Danach Abgleich der Dateien gegen `media_file` (nur zählen, nichts löschen). Vor jeder Migration einer bestehenden Datenbank entsteht ein Backup; scheitert es, läuft die Migration nicht. Datenbanken eines neueren Servers werden nicht geöffnet. Journalabgleich kommt mit dem Journal (M2a).
- Agentenschlüssel (`smk_…`, nur Hash gespeichert) gehören zu einem Konto, lesen mit dessen kontoweiten Rechten und dürfen außer `GET /api/v1/*` nur `POST /api/v1/commands`; der Rechte-Matrix-Test prüft das für jede Route und Vorlage. Befehlskern mit Art `match`: Vorschlag mit Pflichtbegründung, Freigabe oder Ablehnung im Web mit `library.edit`, einmalig (`proposed` → `running` → `executed`/`failed`). Die Ausführung läuft in einem eigenen Task, damit ein abgebrochener Browser keinen halben Befehl hinterlässt (im Chrome-Test gefunden). Der Schlüsselname bleibt beim Befehl, auch nach Widerruf.
- CLI (`search`, `title`, `unmatched`, `propose-match`, `proposal`) und `symmedia mcp` (CoreKit `symaira-core-mcp`) rufen den laufenden Server per HTTP mit `SYMMEDIA_AGENT_KEY` auf; derselbe Rechtepfad wie im Web. Ausgabe nur JSON auf stdout. Vertrag in `contracts/agent-tools.schema.json`; der Vertragstest prüft echte Antworten dagegen und sucht nach Geheimnis- und TMDB-Feldern. Weitere Werkzeuge aus 04a (Warteschlange, Verlauf, Regeln) kommen mit ihren Daten in M2a.
- ffprobe wird nach 120 s beendet. Die dauerhafte Job-Warteschlange für Scan und Zuordnung verschiebt sich nach M2a, wo Downloads und Importe sie ohnehin brauchen; bis dahin gehen laufende Zuordnungen bei Neustart verloren und werden beim nächsten Lauf nachgeholt (`shortcut:` im Code).

## Phase 1: Gerüst

### Aufgabe 1.1: Workspace

- Anlegen: `Cargo.toml` (Workspace, gepinnte Abhängigkeiten), `rust-toolchain.toml` (1.98.0), `Makefile`, `deny.toml`, `crates/symmedia-domain/{Cargo.toml,src/lib.rs}`, `crates/symmedia/{Cargo.toml,src/main.rs,src/lib.rs}`
- Prüfen: `dev-external cargo build` baut, `dev-external cargo test` läuft leer durch.

### Aufgabe 1.2: `symmedia version`

- Test zuerst (`crates/symmedia/tests/cli.rs`): `symmedia version --json` gibt `{"tool":"symmedia","version":"0.0.0","schema_version":1}` aus.
- Umsetzung über `symaira-core-version`.

### Aufgabe 1.3: Speicher

- Test zuerst (`crates/symmedia/src/store.rs`): `Store::open` legt die Datenbank an, wendet Migrationen an; zweites Öffnen ändert nichts; `schema_migrations` enthält `0001_init`.
- Umsetzung: eingebettete Migrationen (`migrations/*.sql` per `include_str!`) als `MigrationSource` für `symaira_core_sqlite::migrate`.

### Aufgabe 1.4: Server mit Health

- Test zuerst (`crates/symmedia/src/server.rs`): `GET /api/v1/health` liefert 200 und `{"schema_version":1,"status":"ok","version":"0.0.0"}`; unbekannte Route liefert 404 mit `{"error":{"code":"not_found",...}}`.
- Umsetzung: axum-Router, gemeinsamer Zustand mit `Store` hinter `Mutex` (ein Schreiber, ADR 0001), Fehler-Typ `ApiError` mit Code und HTTP-Status.

### Aufgabe 1.5: `symmedia serve`

- `symmedia serve --data-dir <pfad> --bind <adresse>`; Umgebungsvariablen `SYMMEDIA_DATA_DIR`, `SYMMEDIA_BIND`; Voreinstellung `127.0.0.1:8484`. Beenden bei SIGTERM oder Strg-C.
- Prüfen: Server starten, `curl /api/v1/health`, beenden.

## Phase 2: Konten und Rechte

### Aufgabe 2.1: Rechtekatalog (Domäne)

- `Permission` als geschlossener Enum mit den Namen aus 02b Abschnitt 3 (`play`, `play.transcode`, `remote`, `discover`, `request.movie`, `request.series`, `request.auto.movie`, `request.auto.series`, `request.uhd`, `approve`, `library.edit`, `library.delete`, `acquisition.manage`, `users.manage`, `server.manage`, `profiles.manage`).
- `PermissionSet` mit Rechten, Bibliotheken (alle oder Liste), Altersgrenze, Streams, Bitrate, Kontingenten. Vorlagen `watch_only`, `watch_and_request`, `family`, `co_admin`, `owner`.
- Tests: Serialisierung der Namen stabil; Vorlagen enthalten genau die Rechte aus 02b.

### Aufgabe 2.2: Wirksame Rechte und Vergabegrenze

- `effective(account, profile, server)`: Schnittmenge; Kinderprofil verliert Wünschen und Freigeben; `remote` entfällt, wenn der Server Fernzugriff abschaltet.
- `can_grant(granter, requested)`: nur Teilmenge der eigenen Rechte; Eigentümer nie änderbar.
- Tests für jede Regel.

### Aufgabe 2.3: Konten und Sitzungen im Speicher

- Migration `0002_accounts.sql`: `account`, `permission_set`, `profile`, `session`.
- Passwort als Argon2id-Hash; Sitzungstoken zufällig, gespeichert nur als SHA-256.

### Aufgabe 2.4: Einrichtung und Anmeldung

- `GET /api/v1/setup/state`, `POST /api/v1/setup/owner` (nur solange kein Eigentümer existiert), `POST /api/v1/auth/login`, `POST /api/v1/auth/logout`, `GET /api/v1/me` mit wirksamen Rechten.
- Tests: zweiter Eigentümer wird abgelehnt (`conflict`); falsches Passwort `unauthenticated`; `/me` ohne Sitzung `unauthenticated`.

### Aufgabe 2.5: Rechte-Middleware und Matrix-Test

- Jede Route deklariert ihr Recht in einer Tabelle; fehlt der Eintrag, wird abgelehnt (Deny by default).
- Matrix-Test: für jede Vorlage ein Konto, jede Route aufrufen, erwartet 2xx bzw. `forbidden` gemäß Tabelle.
