# M2b Eigene Engines: Umsetzungsplan

> **For Hermes:** Umsetzung ist von Daniel beauftragt (2026-11-09, „dann mach nun M2“; D72). Phasen der Reihe nach, je Phase Tests zuerst, ein Commit je Phase, kein Push vor dem ersten Release (D56). Validierung mit Menschen erst gesammelt am Ende (D72), bis dahin prüft der Agent jede Phase selbst mit echtem Binary, echten Clients und echtem Browser.

**Ziel:** M2b aus `docs/05-validierung-und-roadmap.md`: eingebaute Usenet-Engine (S3) und Torrent-Engine auf librqbit (S9) hinter derselben Download-Schnittstelle wie SABnzbd, NZBGet und qBittorrent (ADR 0010); Torrent bleibt aus, bis der Betreiber es einschaltet.

**Architektur:** Die eingebauten Wege sind zwei weitere `ClientKind`s (`usenet`, `torrent`) hinter `client_test`, `client_add`, `client_status`, `client_remove`. Diese Funktionen bekommen den `AppState` statt nur `Net`, damit eingebaute Wege ihren Zustand im Prozess erreichen; Abfrage-Job, Übergabe, Fehlerweg und Import bleiben unverändert. Usenet: eigener kleiner Code für NZB, NNTP (TLS über `rustls`) und yEnc, PAR2 mit `par2-rs`, RAR mit `unrar-rs` (D73). Torrent: `librqbit` ohne Standard-Features mit `rust-tls`; Verhältnis und Seed-Zeit regelt der Server selbst (S9). Beide Engines nehmen laufende Downloads nach einem Neustart wieder auf.

**Tech Stack:** wie M2a; neu `par2-rs` =0.11.1, `unrar-rs` =0.16.1 (Ausnahme in `deny.toml`, D73), `librqbit` =9.1.0, `rustls` direkt (schon im Baum über `ureq`).

**Rechtliche Leitplanken (R35):** keine mitgelieferten Server, Indexer oder Tracker. Tests nur gegen eigene Testserver mit selbst erzeugten Inhalten (eigener NNTP-Server, eigener Tracker und Seeder) und, für die Torrent-Engine, freie Inhalte wie in S9.

---

## Phasen

| Phase | Inhalt | Anforderungen | Abnahme | Stand |
|---|---|---|---|---|
| 1 Schnittstelle | `ClientKind` `usenet` und `torrent`; `client_*` mit `AppState`; Migration `download_client` (Art, Optionen als JSON); Tabelle `usenet_server` (Host, Port, TLS, Benutzer, Verbindungen, Priorität, Passwort im Geheimnisspeicher); API und Prüfen (Verbindung, TLS, AUTHINFO) | R03, R22, ADR 0010 | Rechte-Matrix; Prüfen gegen den eigenen NNTP-Server mit und ohne TLS; kein Passwort in API oder Log | erledigt |
| 2 NNTP und yEnc | `nzb.rs`, `yenc.rs`, `nntp.rs`: NZB lesen, Artikel per `BODY` holen (Dot-Stuffing, 430, 480/481 Anmeldung), yEnc mit CRC | R03 | Unit-Tests mit Fixtures; Vertragstest gegen den eigenen NNTP-Server; yEnc bitgleich zu Python-Referenz | erledigt |
| 3 Usenet-Engine | Warteschlange, Verbindungspool je Server mit Priorität, Ausweichen bei 430, Fortschritt, Abbrechen, Wiederaufnahme nach Neustart, PAR2-Reparaturbände nur bei Bedarf | R03 | Download bitgleich; Neustart mitten im Download lädt nur den Rest; fehlender Artikel kommt vom zweiten Server | erledigt |
| 4 Nachbearbeitung | `par2-rs` prüfen und reparieren, `unrar-rs` über alle Bände, verschlüsselte Archive abgelehnt, Aufräumen, fertiger Pfad; nicht reparierbar → vorhandener Fehlerweg (sperren, neu suchen) | R03, D73 | die vier S3-Fälle im Produkt: zwei Reparaturen bitgleich, Defekt gesperrt und neu gesucht | erledigt |
| 5 Torrent-Engine | librqbit-Session im Server: Port, Bindung an ein Interface (scheitert geschlossen), UPnP aus, Ratenlimits; Verhältnis und Seed-Zeit mit gespeicherten Zählern; Wiederaufnahme; Entfernen samt Dateien | R34, D36 | Download über eigenen Tracker und Seeder bitgleich; Grenzen greifen; importierte Datei bleibt beim Seed-Ende unberührt | erledigt |
| 6 Oberfläche und Status | Formulare unter „Erwerb“, Assistent Schritt 3 mit eingebauten Wegen, `GET /status` mit Engines, Fehlerliste, Doku | R39, R19 | echter Chrome: Server anlegen, prüfen, Download sichtbar; kein Geheimnis im HTML | erledigt |
| 7 Abnahme | Wunsch bis Wiedergabe über beide eingebauten Engines; dieselben Importtests wie M2a; Grenzen für Verhältnis und Seed-Zeit; Docker-Image; Doku | 05 M2b | Abnahmeliste aus 05 M2b | erledigt |

Phasen werden vor ihrem Start hier zu Einzelaufgaben ausgearbeitet; die GitHub-Issues des Milestones M2b bilden die Phasen ab.

## Testumgebung

- `tests/contract/` aus M2a: eigener NNTP-Server (jetzt mit TLS-Variante und zweitem Server ohne einzelne Artikel), Tracker, Seeder, Testindexer. `make contract` startet sie; `make check` bleibt ohne Netz und Docker.
- Die S3-Fixtures (`research/spikes/s3/make_fixtures.py`) liefern die Schadensfälle; der Vertragstest der Usenet-Engine nutzt dieselbe Erzeugung.
- Abnahmeläufe mit echtem Binary und Docker-Image (`p3_e2e.py`, `p4_e2e.py`, `p4_docker.py`, `p5_docker.py`, `p6_browser.py`) liegen außerhalb des Repos in `Symaira_Dev/builds/symaira-media/m2b/acceptance/`.

## Umsetzungsnotizen

### Phase 1 (2026-11-10)

- Eingebaute Wege sind `ClientKind::Usenet` und `ClientKind::Torrent` (`builtin()`): ohne Adresse, Konto, Geheimnis und Pfadzuordnung, dafür `options.download_dir` (absolut, ohne `..`); je Art höchstens ein Weg (409 `builtin_taken`). `client_*` nehmen den `AppState`. Hinzufügen, Status und Entfernen der eingebauten Wege antworten bis Phase 3 (Usenet) und 5 (Torrent) mit „not ready“; das Prüfen des Usenet-Wegs prüft Ordner und alle aktiven Newsserver.
- Newsserver: `/api/v1/usenet-servers` (Recht „Erwerb“), Passwort nur im Geheimnisspeicher, Antworten nennen `has_password`. Port-Vorgabe 563 mit TLS, sonst 119.
- TLS vertraut nur den öffentlichen Wurzeln (webpki-roots, wie der HTTP-Client); kein Schalter für eigene Zertifikate (YAGNI, sicherer Standard). Belegt durch: Unit-Test mit eigenem Zertifikat (vertraut → Gespräch im Tunnel, öffentliche Wurzeln → `UnknownIssuer`), Vertragsdienst `nntp-tls` (selbst erzeugtes Zertifikat, wird abgelehnt) und einmalig mit dem echten Binary gegen `news.eternal-september.org:563` (Let's-Encrypt-Kette, Begrüßung kommt an).
- Vertragsumgebung: `nntp` prüft jetzt das Konto (`test`/`test`, 480 vor der Anmeldung, 481 bei falschem Passwort) und ist am Host auf 19119 erreichbar; `nntp-tls` auf 19563. `nntpserver.py --missing` für den Ausweichserver in Phase 3.
- Testflake `status::tests::agent_tools_status_and_events` behoben: unter Last lief der wiederbelebte Job schon durch; geprüft wird jetzt „genau ein neuer Job, alte Zeile erledigt“ statt des Zustands des neuen Jobs.

### Phase 2 (2026-11-10)

- `nzb.rs`: NZB 1.1 mit quick-xml, Segmente sortiert und je Nummer einmal, Name aus dem Betreff, PAR2 und Reparaturbände erkannt, `<meta type="password">` gelesen (Phase 4 lehnt verschlüsselte Archive ab). Grenzen gegen übergroße NZBs (10 000 Dateien, 2 Mio. Segmente). Befund beim Test: `trim_text` schnitt Leerzeichen an Entitäten ab (`geheim &amp; mehr`), deshalb wird erst am Elementende getrimmt.
- `yenc.rs`: ein Artikel ergibt einen Teil (`begin`, Daten), Länge gegen `=ypart` und `=yend size` geprüft, CRC32 gegen `pcrc32` (Einzelteil: `crc32`). Ein Fehler zählt in Phase 3 wie ein fehlender Artikel. CRC32 als kleine Tabelle; par2-rs bringt in Phase 4 crc-turbo mit.
- Nachweise: Fixtures aus dem Python-Encoder der Vertragsumgebung (`tests/fixtures/yenc/`, alle Bytewerte, Escapes am Zeilenrand) dekodieren bitgleich; Vertragstest holt Big Buck Bunny komplett über den eigenen NNTP-Server mit Konto und vergleicht mit dem ffmpeg-Original, Elephants Dream meldet genau einen fehlenden Artikel (430), vor der Anmeldung 480.

### Phase 3 (2026-11-10)

- `usenet_engine.rs`: eine Artikelwarteschlange über alle Jobs (ältester zuerst), Worker-Threads je Newsserver bis zu dessen Verbindungszahl, beendet nach 60 s ohne Arbeit. Ein Server mit höherem Prioritätswert bekommt nur Artikel, die alle wachen Server davor nicht haben (430 oder kaputter yEnc-Teil). Abgewiesene Anmeldung oder Verbindung: Server ruht 30 s, Artikel bleibt offen. Drei abgebrochene Verbindungen am selben Artikel zählen als „nicht da“.
- Schreiben direkt an die Stelle in der Zieldatei (`write_all_at`), Dateiname aus dem Betreff, sonst aus yEnc; Namen werden bereinigt (kein `/`, kein führender Punkt). Fertige Artikel in `usenet_part`, Job samt NZB in `usenet_job` (Migration 0022); beim Start lädt der Server offene Jobs und holt nur den Rest. PAR2-Reparaturbände bleiben zurückgehalten (Phase 4).
- Entfernen löscht nur den eigenen Job-Ordner direkt im Download-Ordner (Arbeitsdaten der Engine, nicht Bibliothek; ADR 0004 betrifft die Bibliothek).
- Nachweise: Unit-Tests gegen den In-Prozess-NNTP-Server (bitgleich über 4+2 Verbindungen, Reserveserver nur für die Lücke gefragt, Neustart mit höchstens einem doppelten Artikel, Fehlermeldung bei Artikel auf keinem Server); Vertragstest `engine_download_with_backup` (`nntp-gaps` ohne Artikel 4 von Big Buck Bunny, `nntp` als Reserve, bitgleich; Elephants Dream scheitert); echtes Binary: Wunsch Big Buck Bunny über Testindexer und eingebaute Engine bis in die Bibliothek, bitgleich; Sintel per SIGKILL bei 5 von 11 Artikeln abgebrochen, nach Neustart fertig mit 12 Anfragen für 11 Artikel.
- Bekannt: Fortschritt in der Warteschlange folgt dem 15-s-Abfragetakt; das Ende eines Jobs stößt die Abfrage sofort an.

### Phase 4 (2026-11-10, Teil 1)

- Nach dem letzten Artikel: PAR2 prüfen und reparieren mit par2-rs (`purge` räumt PAR2 und Sicherungen bei Erfolg weg); fehlen Blöcke, werden zurückgehaltene Reparaturbände nur so weit nachgeladen wie nötig (kleinster ausreichender Band, sonst die größten zuerst), danach erneuter Lauf; reichen sie nicht: „not repairable“ über den vorhandenen Fehlerweg (sperren, neu suchen). RAR über alle Bände mit unrar-rs, Mitgliedsnamen nur unterhalb des Job-Ordners, verschlüsselte Archive (NZB-Passwort oder unrar-Fehler) abgelehnt, Bände danach gelöscht. Offene Nachbearbeitung läuft nach einem Neustart erneut.
- Beide Crates ohne aws-lc (Feature `crypto-rust`, reines Rust). unRAR-Klausel ausdrücklich in `deny.toml` (clarify mit Datei-Hash plus Ausnahme; ohne Ausnahme scheitert `make deny`), Lizenztext in `licenses/unrar-rs-LICENSE`, im Docker-Image unter `/usr/share/doc/symmedia/licenses/`, Hinweis in `NOTICE`.
- Nachweise bisher: Unit-Tests mit von par2-rs erzeugtem PAR2-Satz (unbeschädigt ohne einen einzigen Reparaturband geprüft und PAR2 entfernt; zwei fehlende Artikel mit nachgeladenen Bänden bitgleich repariert; zu viel Schaden „not repairable“), Reihenfolge der RAR-Bände; `make check` 130 Tests grün, `make deny` ok.

### Phase 4 (2026-11-10, Teil 2, Abnahme)

- Vertragstest `s3_cases_repair_extract_or_fail` (`make contract`, braucht `S3_OUT`, Vorgabe im Makefile): die vier S3-Releases über den NNTP-Testserver und die eingebaute Engine, Erwartung aus `truth.json`. Alpha geprüft ohne einen einzigen Reparaturartikel; Bravo (RAR4, alte Bandnamen, 3 Artikel fehlen) mit 6 nachgeladenen Reparaturartikeln, Charlie (RAR5 komprimiert, MKV, NFO, SRT, ein Byte verfälscht) mit 2 repariert, beide bitgleich, nur die entpackten Dateien bleiben; Delta „not repairable: 941 more PAR2 recovery blocks needed, 40 left in the release“, nichts entpackt.
- Befund und Fix: Reichen alle zurückgehaltenen Reparaturbände zusammen nicht (Blockzahlen aus den Namen bekannt), scheitert der Job jetzt sofort, statt erst alle Bände zu laden. Die Meldung nennt Bedarf und Rest (vorher „901 short“, nach dem Laden aller Bände).
- Befund im Spike, nicht im Produkt: `research/spikes/s3/make_fixtures.py` schrieb `"` im NZB-Betreff unmaskiert (`xml.sax.saxutils.escape` maskiert keine Anführungszeichen), die NZBs waren kein gültiges XML. Der Parser las tolerant weiter, fand aber keinen Dateinamen im Betreff, hielt deshalb keine Reparaturbände zurück und nahm die Namen aus yEnc; der Download war trotzdem bitgleich. Generator korrigiert, vorhandene NZBs maskiert (Originale in `out/nzb-invalid-xml/`).
- Echtes Binary (`p4_e2e.py`): Wunsch Tears of Steel über echte Wikidata, eigener Testindexer bietet 1080p (Delta-NZB) und 720p (Charlie-NZB). 1080p scheitert als nicht reparierbar, wird gesperrt (Grund in der Sperrliste und unter Fehlern), die neue Suche nimmt 720p, Reparatur, Entpacken, Import in die Bibliothek bitgleich zum S3-Original, Download-Ordner danach leer. Bei Delta wurden keine Reparaturartikel geholt.
- Docker-Image linux/arm64 (`p4_docker.py`): dieselbe Kette im Container mit Testindexer und NNTP-Server auf dem Host, gleiches Ergebnis (Delta gesperrt, Charlie bitgleich importiert), `/usr/share/doc/symmedia/licenses/unrar-rs-LICENSE` im Image. amd64 folgt mit der Abnahme in Phase 7.
- Bekannt: Der Import übernimmt nur die Videodatei; NFO und SRT aus dem Release bleiben außen vor (Verhalten aus M2a, nicht Teil von M2b).

### Phase 5 (2026-11-10)

- `torrent_engine.rs`: eine librqbit-Session (9.1.0, ohne Standard-Features, `rust-tls`) je Server auf eigener kleiner Tokio-Runtime (2 Worker), weil die Download-Schnittstelle blockierend ist; aufgerufen wird über einen Kanal, so geht es aus Jobs, Tests und Handlern. Gestartet beim ersten Gebrauch, neu gebaut, wenn sich Ordner, Port, Bindung, Ratenlimits oder DHT ändern; Grenzen für Verhältnis und Seed-Zeit gelten ohne Neustart.
- Einstellungen in `options` des Download-Wegs `torrent`: `listen_port` (Vorgabe 6881), `bind_interface` (Gerätename wie `wg0`), `upload_limit_kib`, `download_limit_kib`, `ratio_limit` (Vorgabe 1,0), `seed_minutes` (Vorgabe 1440), `dht` (Vorgabe an). UPnP und lokale Peer-Suche sind immer aus, librqbit bringt keine eigenen Tracker mit (R35). Nur IPv4-Peers wie in S9 (`ponytail:` im Code, IPv6 bei Bedarf).
- Bindung scheitert geschlossen: Fehlt das Gerät, startet die Session nicht; Hinzufügen und Status melden „torrent engine cannot start (bound to …)“, Downloads bleiben stehen statt ungebunden zu laufen.
- Verhältnis und Seed-Zeit: Monitor-Task jede Sekunde, Summen in `torrent_job` (Migration 0023), weil librqbits Zähler in jedem Lauf bei 0 beginnt (S9 Befund 2); gespeichert alle 10 s und beim Ende. Ende → Pause, Zustand `seeded`, Grund gespeichert, Warteschlange erfährt `seeding = 0`. Der Ordner des Torrents geht erst, wenn kein Download mehr darauf wartet (Import fertig oder abgelehnt); die Bibliothek hat eine Kopie (Import kopiert Torrents) und bleibt unberührt. Neustart: aktive Torrents werden mit `overwrite` neu hinzugefügt, librqbit prüft die vorhandenen Stücke.
- Nachweise: Unit-Tests ohne Netz mit librqbit-Seeder und kleinem HTTP-Tracker im Test: bitgleicher Download; Verhältnis 1,0 durch einen zweiten Peer, der alles von der Engine holt; Dateien bleiben, solange der Import aussteht, danach Ordner weg, Bibliothekskopie bitgleich; Neustart bei über 30 % lädt nur den Rest (Seeder sendet weniger als das 1,3-Fache); Seed-Zeit beendet das Seeden; Entfernen mit Dateien; fehlendes Gerät startet nichts. Docker-Image linux/arm64 im Vertragsnetz (`p5_docker.py`): Wunsch Big Buck Bunny über echte Wikidata, eigener Torznab-Testindexer, eigener Tracker und qBittorrent-Seeder, Import nach 16 s bitgleich, Seed-Zeit 1 min, Ordner nach 64 s weg, Bibliotheksdatei weiter bitgleich.
- Befund beim Test: Ohne wartenden Download räumt derselbe Monitor-Tick, der das Seed-Ende feststellt, den Torrent sofort weg. Das ist gewollt; der Test legt deshalb wie der echte Ablauf einen Download-Eintrag an.
- Kosten: Image 519 → 528 MB (arm64), Debug-Binary 131 MB, `make deny` ok ohne neue Ausnahme.
- Bekannt: Ein Test hinter einem echten VPN-Gerät fehlt weiterhin (S9 Befund 6); belegt ist das geschlossene Scheitern ohne Gerät.

### Phase 6 (2026-11-10)

- `web/engines.rs`: Karte „Eingebaute Engines“ unter Erwerb und in Schritt 3 des Assistenten. Usenet: einschalten mit Download-Ordner, Status, Prüfen, Bearbeiten, Ausschalten; Newsserver-Tabelle mit Prüfen, Bearbeiten (Passwortfeld leer lässt das gespeicherte), Löschen, Hinzufügen. Torrent: einschalten mit Ordner, Port, Netzwerkgerät, Ratenlimits, Verhältnis, Seed-Zeit, DHT; zeigt laufenden Port und Grenzen. Ist Torrent global gesperrt, sagt ein Hinweis, dass auch diese Engine nichts bekommt. Eingebaute Wege stehen nicht mehr in der Tabelle der externen Clients.
- `app.js`: `data-option` legt ein Feld in das verschachtelte `options`-Objekt, `data-type="float"` nimmt Komma und Punkt. Sonst keine neue Formularlogik.
- `GET /api/v1/status` hat `engines` (konfiguriert, Ordner, Newsserver mit letztem Fehler, offene Usenet-Jobs, aktive und auf den Import wartende Torrents, Grenzen, Port der laufenden Torrent-Engine; das Lesen startet keine Engine). `GET /api/v1/errors` nennt aktive Newsserver mit Fehler (`usenet_server`).
- Doku: `docs/erwerb.md` Abschnitt „Eingebaute Engines“ und sechs neue Fehlermeldungen; `deploy/compose.yaml` mit Torrent-Port und Download-Ordner der Engines.
- Nachweise: Test `engines_card_status_and_errors_without_secrets` (Karte auf Erwerb und im Assistenten, Status, Fehlerliste, Passwort nirgends). Echter Chrome mit echtem Binary (`p6_browser.py`): im Assistenten Usenet-Engine eingeschaltet, Newsserver mit Konto angelegt und geprüft („bereit“), bearbeitet ohne Passwort, erneut geprüft, zweiter Server mit eindeutigem Passwort angelegt, Torrent-Engine mit eigenem Port eingeschaltet und geprüft („läuft, Port 16881“); Wunsch Big Buck Bunny lief über die eingebaute Usenet-Engine bis „übernommen“ und steht so in der Warteschlange; das Passwort steht weder im HTML von Assistent und Erwerb noch in `/status`; keine Konsolenfehler. Die Bildprüfung des Screenshots fand zwei Mängel (widersprüchlicher Torrent-Hinweis, „Aktiv: –“), beide behoben.
- Speicher: Die NVMe lief beim Bau voll (827 MiB frei). Nach Daniels Freigabe `target/debug/incremental` gelöscht (8 GB); weitere Läufe mit `CARGO_INCREMENTAL=0`.

### Phase 7 (2026-11-10)

- `p7_e2e.py usenet` (echtes Binary): Wunsch Big Buck Bunny und Sintel über echte Wikidata, eigener Testindexer, eingebaute Usenet-Engine mit Hauptserver ohne einen Artikel und Reserve. Big Buck Bunny bitgleich in der Bibliothek (gleicher Datenträger: umbenannt, Download-Ordner danach leer), im Katalog Q282456 mit `ger` und `eng`, Wiedergabe als Remux, erstes HLS-Segment 1,44 MB. Sintel („German.DL“, Datei nur `eng`) abgelehnt mit `language_missing (file eng, missing ger)`, gesperrt, nicht in der Bibliothek. Kein Indexerschlüssel im Log.
- `p7_e2e.py torrent` (Docker-Image linux/arm64 im Vertragsnetz, `/downloads` und `/media` getrennt eingehängt): dieselben Wünsche über Torznab, eigenen Tracker und Seeder. Big Buck Bunny nach 19 s bitgleich importiert (Kopie), Torrent seedet weiter; Sintel abgelehnt, gesperrt, sein Torrent-Ordner entfernt. Seed-Zeit 1 min beendet das Seeden („seed time 1 min reached“), der Ordner geht 41 s nach dem Import, die Bibliotheksdatei ist danach bitgleich und spielt (Remux, Segment 1,44 MB).
- `make contract`: 12 Vertragstests grün, darunter die vier S3-Fälle (285 s) und die M2a-Tests gegen SABnzbd, NZBGet und qBittorrent.
- Dasselbe `p7_e2e.py torrent` mit dem amd64-Image unter Emulation: gleiches Ergebnis (Import nach 17 s, Seed-Ende, Wiedergabe). Ergebnisse als JSON in `builds/symaira-media/m2b/p7/`.

## Abnahme M2b (05, Abschnitt M2b)

| Punkt | Nachweis | Stand |
|---|---|---|
| Eingebaute Usenet-Engine hinter derselben Schnittstelle (R03) | Phasen 1 bis 4; Vertragstests gegen eigene NNTP-Server (Konto, TLS, Lückenserver, S3-Fälle); `p7_e2e.py usenet` | ✅ |
| Eingebaute Torrent-Engine auf librqbit (R34), Torrent standardmäßig aus | Phase 5; Unit-Tests offline; `p5_docker.py`, `p7_e2e.py torrent`; Übergabe nur nach dem Haken (D36, M2a-Sperre greift auch für die Engine) | ✅ |
| Gleiche Importtests wie M2a mit den eigenen Engines | Big Buck Bunny bitgleich, katalogisiert und abgespielt über beide Engines; Sintel über beide abgelehnt (`language_missing`), gesperrt, vom Weg entfernt; Usenet umbenannt, Torrent kopiert und weiter geseedet; getrennte Mounts im Container | ✅ |
| Grenzen für Verhältnis und Seed-Zeit | Unit-Tests (Verhältnis 1,0 durch zweiten Peer, Seed-Zeit, Zähler über Neustart); Container: Seed-Zeit 1 min, Ordner weg, Bibliotheksdatei unberührt | ✅ |
| Wiederaufnahme nach Neustart | Usenet: SIGKILL bei 5 von 11 Artikeln, danach 12 Anfragen für 11 Artikel (Phase 3); Torrent: Neustart bei über 30 %, Seeder sendet weniger als das 1,3-Fache (Phase 5) | ✅ |
| Docker-Image | linux/arm64 mit allen Abnahmeläufen; linux/amd64 (unter Emulation) mit `p7_e2e.py torrent`: Import nach 17 s bitgleich, Sintel abgelehnt, Seed-Ende, Wiedergabe danach; unRAR-Lizenz im Image | ✅ |
| Oberfläche und Status | Phase 6 im echten Chrome; `/status` mit `engines`, `/errors` mit Newsservern | ✅ |
| Validierung durch Menschen (05, Abschnitt 4) | Umstieg von Mediarium auf die eingebaute Usenet-Engine im Testbetrieb (echter Newsserver, eigene Indexer) | ⏳ G-M2b |
