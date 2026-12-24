# Validierung und Roadmap: Symaira Media v0.2

> Status: freigegeben (2026-11-09, Daniel; D53) · Basis: 02-produktbrief.md v0.3, 04-architektur.md v0.3 (D43, D47 bis D51)

## Ergebnis zuerst

Größte Risiken sind der Umfang für einen Entwickler (RK4), die App-Prüfung durch Apple (RK13) und die Apple-TV-Wiedergabe (RK1). Darum: Server und Web zuerst (D31), externe Download-Clients vor eigenen Engines (D45), früh eine TestFlight-Betaprüfung mit Demo-Modus (S10) und Apple TV zuletzt nach Gate G-S1. Konten, Rechte und Einladungen für Gäste aus anderen Haushalten kommen in M1, Wunschrechte und Kontingente in M2a (D51). Das MVP kommt in sechs jeweils allein nützlichen Schritten: **M1 Server und Web**, **M2a Erwerb mit externen Clients**, **M2b eigene Usenet- und Torrent-Engine**, **M3 macOS (Client im Mac App Store, Server-App per Download)**, **M4 iPhone und iPad samt App-Store-Einreichung**, **M5 Apple TV**. Daniels Haushalt ist Testbetrieb: Mediarium fällt nach M2b (oder nach M2a mit externem Client), Plex nach M5.

## 1. Spikes

Alle Spikes laufen erst nach ausdrücklicher Freigabe, lesen fremde Bibliotheken nur und schreiben nach `research/spikes/`. Schwellen sind Vorschläge.

| ID | Frage | Kleinster reversibler Test | Erfolgskriterium | Abbruchkriterium | Zu Risiko | Stand |
|---|---|---|---|---|---|---|
| S1 | Spielt Remux-HLS auf Apple-Geräten sauber? | Inventar, HLS-Paket, AVPlayer-Prüfstand, Wegwerf-tvOS-App | 9 von 10 Dateien, Start unter 3 s, Sprünge exakt, kein Versatz, Tonspurwahl | systematische Sprung- oder Versatzfehler | RK1, Q03 | macOS 7 von 7 ✅; Apple TV 4K 7 von 7 ✅ 2026-11-14 (Versatz nach 30 min als Sichtprüfung offen) |
| S2 | Wie viel Transcoding schafft welche Hardware mit LGPL-FFmpeg? | 1080p nach H.264 mit VideoToolbox (MacBook), VAAPI oder QSV und Software-Encoder (Intel Mac mini, Linux-Container), HA-Pi | Echtzeitfaktor je Weg dokumentiert, Host-Grenzen übernommen | Apple Silicon unter Echtzeit für einen Strom | RK2, R24 | ✅ Erfolg, teilweise: M4 Pro VideoToolbox 4,58x, 4 Ströme parallel über Echtzeit; Linux-Software (OpenH264) 3,00x; VAAPI, QSV und HA-Pi offen; Grenzen in `playback.rs` übernommen (`research/spikes/s2/`) |
| S3 | Hält eine eigene Usenet-Kette mit vorhandenen Crates? | Wegwerfprogramm mit 3 guten und 1 defekten Release | bitgleich zu bekannten Ergebnissen; Defekt erkannt | PAR2 oder Entpacken nicht korrekt lösbar | RK3 | ✅ 2026-11-10, Erfolg ([S3](../research/spikes/s3/README.md)); RAR über unrar-rs mit unRAR-Klausel (D73) |
| S4 | Bleibt der Server sparsam? | Gerüst mit realistischen Bibliotheksdaten; RSS nach 10 min Leerlauf | unter 150 MiB | über 300 MiB ohne Ursache | Q02 | ✅ Erfolg: macOS 14 MiB, Linux-Container 111,6 MiB nach 10 min Leerlauf mit 2525 Dateien; glibc-Einstellungen im Image nötig (`research/spikes/s4/`) |
| S5 | Wie gut decken Wikidata-Altersfreigaben Titel ab, je System? | Für eine Stichprobe bekannter Filme und Serien alle Freigabe-Eigenschaften in Wikidata abfragen; Zuordnung je System zu Altersstufen prüfen | Abdeckung je System und Medienart dokumentiert; Systeme mit belastbarer Zuordnung benannt | keiner; Ergebnis bestimmt, welche Systeme sichtbar sind | RK5, R14, D46 | ✅ Erfolg: 34 Systeme erfasst, 31 belastbar; Filme je System bis 62 %, Serien praktisch ohne Freigabe (`research/spikes/s5/`) |
| S6 | Liefert Mediarium alles für den Import nur lesend? | GET-Abrufe | alle Entitäten abbildbar | nur über Datenbank | R07 | ✅ Erfolg |
| S7 | Wie gut ordnet der Katalog fremde Ordner zu? | Daniels Ordner plus eine öffentliche Stichprobe typischer Ordnernamen gegen TVmaze und Wikidata | mindestens 90 % sichere Zuordnungen | unter 70 % | R08 | ✅ Erfolg: 94,1 % im Testteil, 0 sicher falsch |
| S8 | Baut AppKit für tvOS? | lokale Kopie, tvOS ergänzen, `SymairaTheme` bauen | baut mit kleinen Weichen | starke Plattformabhängigkeit | D10 | ✅ 2026-11-13, Erfolg ([S8](../research/spikes/s8/README.md)): CoreKit 0.22.1 baut `SymairaTheme` und `SymairaKeychain` für tvOS, `SymmediaKit` und `VideoPlayback` bauen mit Pin und `.tvOS(.v18)`; `MediaApp` baut im Messversuch nach Weichen an 12 Stellen (nur der Buchleser ist stark, er entfällt) (kein Abbruch) |
| S9 | Taugt librqbit als eingebettete Torrent-Engine? | Wegwerfprogramm lädt freie Inhalte (zum Beispiel Linux-Images) mit Grenzen für Verhältnis und Seed-Zeit; Bindung an eine Schnittstelle | Download, Grenzen und Schnittstellenbindung funktionieren; RAM gemessen | Grenzen oder Bindung nicht steuerbar | RK4, R34 | ✅ 2026-11-10, Erfolg ([S9](../research/spikes/s9/README.md)) |
| S10 | Akzeptiert Apple den Demo-Modus? | App mit Demo-Modus (D75) über externe TestFlight-Gruppe zur Beta-App-Prüfung einreichen | Beta-Prüfung bestanden | Ablehnung wegen Demo-Modus oder Wunschfunktion | RK13, R45 | ✅ 2026-11-12 von Apple freigegeben (Build 0.1.0 (1)) |

## 2. Gates statt Kalender

| Gate | Arbeit | Ergebnis | Status |
|---|---|---|---|
| G0 | Recherche und Planung | Freigegebene Architektur v0.2 | ✅ D43 |
| GV | Produktvertrag PB-2026-09-09 um Domäne „Medien“ als öffentliches Produkt ergänzen; `symaira-watch` als aufgehend vermerken | Vertragsänderung (D04) | ✅ Revision 5 |
| GR | Repo `symaira-media` anlegen; lokal entwickeln, GitHub privat nur für Issues bis zum ersten Release (D52, D56) | Repo mit `README.md`, `AGENTS.md`, `LICENSE` | ✅ 2026-11-09 |
| GS1 | Spikes S2, S4, S5, S7 | Belege für M1 | ✅ S2, S4, S5, S7 |
| G-M1 | M1 | Server und Web nutzbar, Docker-Image | ✅ 2026-11-09 lokal umgesetzt und geprüft (Phasen 1 bis 10); offen: Validierung durch Personen nach Abschnitt 4 (eine Woche Daniel im Browser, Gast, Person ohne Vorwissen) |
| GS2 | Spikes S3, S9 | Belege für eigene Engines | ✅ 2026-11-10 (RAR über unrar-rs mit unRAR-Klausel, D73) |
| G-M2a, G-M2b | M2a, M2b | Erwerb mit externen Clients, dann eigene Engines | ✅ 2026-11-10 lokal umgesetzt und geprüft (M2a Phasen 1 bis 10, M2b Phasen 1 bis 7); offen: Validierung durch Personen nach Abschnitt 4 (Gast wünscht im Kontingent, Hermes per MCP, Umstieg von Mediarium) |
| G-M3 | M3 | Mac-Client und Server-App | ✅ 2026-11-11 lokal umgesetzt und geprüft (Phasen 1 bis 8, Server-App notarisiert, Client intern in TestFlight); S10 bei Apple eingereicht (Entscheidung offen); offen: Server-App auf frischem Mac durch eine Person |
| GS3 | S10 | Demo-Modus von Apple akzeptiert | ✅ 2026-11-12 |
| G-M4 | M4 | iPhone- und iPad-App, App-Store-Einreichung iOS, iPadOS, macOS | ✅ 2026-11-13 lokal erfüllt, intern in TestFlight (iOS, macOS, Selbstbau); Einreichung nach D81 verschoben; offen: echter Anbieterabruf mit echten Logins |
| G-S2 | Stufe 2 | Bücher und Hörbücher in Web und App | ✅ 2026-11-13 lokal erfüllt (`docs/plans/2026-11-13-stufe2-buecher-hoerbuecher.md`, Abnahmetabelle); offen: Ablösung von Audiobookshelf und Calibre-Web im Haushalt |
| G-S1 | S1 auf echtem Apple TV, dazu S8 | Apple-TV-Kriterien erfüllt | ✅ 2026-11-14 messbar erfüllt auf Apple TV 4K (3. Gen., tvOS 27.2) mit der Produkt-App im LAN: 7 von 7, 140 Sprünge exakt, Deutsch vorgewählt; Sichtprüfung durch Daniel 2026-12-03: Ton und Bild nach über einer Stunde synchron |
| G-M5 | M5 | tvOS im App Store | ✅ 2026-11-14 lokal erfüllt im Simulator, intern in TestFlight (tvOS Build 5); Einreichung nach D81 verschoben; offen: Sichtprüfung Versatz, zwei Wochen Haushalt |
| GB | Öffentliche Beta | fremde Haushalte richten ohne Hilfe ein (Z7) | ⏳ ab G-M2a mit Web, ab G-M4 mit App |

## 3. Stufen

Medienstufen aus D12 bleiben (Stufe 2 Bücher und Hörbücher, Stufe 3 Musik). Das MVP (Stufe 1, Film und Serie) wird in diesen Schritten gebaut; Reihenfolge nach D31, D45.

### M1: Server und Web

- Liefert: Docker-Image (Linux amd64 und arm64) mit LGPL-FFmpeg; Einrichtungsassistent; Eigentümer, Konten, Rechtesätze mit Vorlagen, Einladungen per Link und QR, Bibliotheksfreigabe, Stream- und Transcoding-Grenzen, Sperren und Löschen, TOTP für Verwaltungskonten; Bibliotheken, Zuordnung, Profile mit Altersgrenzen aller Wikidata-Systeme mit belastbarer Zuordnung; Wiedergabe im Browser als Direktdatei oder HLS mit eigenen Playlists; Weiterschauen; Geheimnisspeicher; Backup und Restore; CLI und MCP lesen, Zuordnungsvorschläge; Deutsch und Englisch; erste Doku.
- Enthält: R08 bis R12, R14, R19, R20 (Zuordnung), R21, R22, R24 (Docker), R25, R26, R39, R46, R49 bis R51, R53, R54 (Web), R55; ADR 0001 bis 0004, 0006, 0009, 0011
- Abnahme: Einrichtungstest auf frischem Linux (Docker) durch jemanden ohne Vorwissen; S1b-Kriterien in Safari auf Mac und iPhone; R11 zwischen zwei Geräten; Kinderprofil ohne Freigabe sieht nichts; Rechte-Matrix-Test (jede Route gegen jede Vorlage); Gast aus fremdem Netz über Reverse-Proxy und über Tailscale-Freigabe; Sperre wirkt bei der nächsten Anfrage; Restore-Test
- Testbetrieb: Daniel im Browser; Mediarium und Plex laufen unverändert weiter

### M2a: Erwerb mit externen Clients

- Liefert: Newznab- und Torznab-Indexer mit Limits; Wünsche, Anfragen, Freigaben im Web; Wunschrechte je Art, Auto-Freigabe, Kontingente; Regeln für Pflichtsprachen und Codecs; Download über SABnzbd, NZBGet oder qBittorrent; Import mit Prüfweg; Aufräumen über Journal und Papierkorb mit Fremdverlauf aus Plex, Jellyfin, Emby; Importer aus Sonarr, Radarr, Prowlarr, Mediarium.
- Enthält: R01, R02, R04 bis R07, R18 (Wunsch aus Katalog), R21, R23, R37, R38, R41, R52; ADR 0004, 0010, 0011
- Abnahme: Z3 und Z4; Kontingent-Test (Ablehnung mit nächstem Zeitpunkt); Papierkorbfehler-Test; Indexer-Limit-Test; Vertragstests gegen alle drei Clients
- Testbetrieb: Umstieg von Mediarium mit Schattenbetrieb (D23) möglich, sobald Daniel einen externen Client betreibt; sonst nach M2b

### M2b: Eigene Engines

- Liefert: eingebaute Usenet-Engine (S3) und Torrent-Engine auf librqbit (S9) hinter derselben Schnittstelle; Torrent standardmäßig aus
- Enthält: R03, R34
- Abnahme: gleiche Importtests wie M2a mit den eigenen Engines; Grenzen für Verhältnis und Seed-Zeit
- Testbetrieb: Mediarium aus

### M3: macOS

- Liefert: Client-App (Mac App Store Target der Universal-App) und macOS-Server-App (notarisiert, Download, Menüleiste, Updates); Bonjour und Kopplung; Einladung per Universal Link annehmen; Konto löschen in der App; Demo-Modus
- Enthält: R09, R12 nativ, R24 (macOS), R44, R45, R49 und R54 in der App; ADR 0007, 0008, 0011, 0012
- Abnahme: S1b-Messung in der Produkt-App; Server-App startet auf frischem Mac ohne Terminal; S10 läuft

### M4: iPhone und iPad, App-Store-Einreichung

- Liefert: iOS- und iPadOS-Ziel der Universal-App; Selbstbau-Variante mit automatischem Anbieterverlauf für Daniels interne TestFlight-Gruppe (D42); gemeinsamer Verlauf, „Was gucken wir heute?“; Einreichung iOS, iPadOS, macOS
- Enthält: R15 (Selbstbau), R16, R17, R43; ADR 0005, 0007
- Abnahme: App Review bestanden (Z8); im App-Store-Binary kein Anbieterabruf; Selbstbau meldet abgelaufene Logins
- `symaira-watch` ist seit 2026-11-12 entfernt (D77); WatchCore kommt aus dem Git-Bundle in `Symaira_Dev/recovery/symaira-watch/`

### Stufe 2: Bücher und Hörbücher (D78)

- Direkt nach M4, vor M5; eigener Plan vor dem Start
- Gesetzt: eine App (D58), Bereiche Bücher und Hörbücher (D62), Werk mit Formaten (D64), Fortschritt kapitelgenau zwischen E-Book und Hörbuch (D65), vorgemerkt „Buch in Hörbuch umwandeln“ (R56, D57)
- Ablösung: Audiobookshelf und Calibre-Web in Daniels Haushalt

### M5: Apple TV

- Vorher S8; M5 wird im tvOS-Simulator gebaut und geprüft, G-S1 auf echtem Gerät kommt mit der Validierung am Ende (D82)
- Liefert: tvOS-Ziel mit Konto- und Profilwahl, Anmeldung per QR auf einem anderen Gerät, PIN beim Verlassen des Kinderprofils, Fernbedienung; Einreichung tvOS
- Enthält: R09, R12, R14 auf tvOS; Q05 Fernbedienung
- Testbetrieb: zwei Wochen Haushalt; danach Plex aus

### Später (eigene Planung)

- R13 PS5; R36 Freundesgruppen; R47 Datei-Exporte der Anbieter (D41); R30 Untertitel-Suche und Zeitkorrektur; R32 HA-Integration; R48 Relay
- Stufe 3 Musik (D12)
- Preisfrage (D38)

## 4. Validierung

| Wer | Was | Erfolgskriterium (Vorschlag) |
|---|---|---|
| Person ohne Vorwissen | Nach M1 Einrichtung auf frischem Linux mit Docker nur mit Doku | erste Wiedergabe ohne Rückfrage |
| Daniel | Nach M1 eine Woche im Browser; nach M2 Umstieg von Mediarium | kein Rückfall auf Mediarium oder Plex für Film und Serie im Browser |
| Gast aus anderem Haushalt | Nach M1 Einladung annehmen und schauen, ohne Hilfe; nach M2a wünschen innerhalb des Kontingents | Einladung bis zur ersten Wiedergabe ohne Rückfrage; nichts außerhalb der freigegebenen Bibliotheken sichtbar |
| Daniel mit Hermes | Nach M2a Routineaufgaben per MCP (Z6) | Aufgaben enden per Freigabe; qualitative Notiz |
| Öffentliche Beta | ab G-M2a (Web) bzw. G-M4 (App) | fremde Haushalte richten ohne Hilfe ein (Z7); Anzahl vor Start festlegen |
| Apple | S10, dann App Review in M4 und M5 | zugelassen (Z8) |
| Haushalt mit Kindern | Nach M5 zwei Wochen Apple TV | Titel ohne Hilfe finden; Kinder sehen nur Freigegebenes; Verlassen nur mit PIN |

## 5. Release-Voraussetzungen

- Recht und Pflichtangaben: Impressum und Datenschutzerklärung für App und Doku-Seite (App Store verlangt eine Datenschutz-URL); Anbieter ist Daniels Einzelunternehmen (Annahme, zu bestätigen); keine Indexer- oder Quellenlisten in Doku, App oder Image.
- App Store: Universal-App, Kontolöschung in der App (5.1.1(v)), Datenschutzangaben „keine Daten erfasst“ als Ziel, Exportangaben zur Verschlüsselung, Altersfreigabe der App, Review-Notizen mit Demo-Modus; Selbstbau-Variante nie im App Store.
- Server: Docker-Image signiert, Multi-Arch, LGPL-FFmpeg mit NOTICE; macOS-Server-App mit Developer ID notarisiert.
- Daten: Backup vor jeder Migration und jedem Import; Restore-Test je Release.
- Lizenzen: `cargo deny` mit Apache-kompatibler Liste; Namensnennung TMDB, TVmaze, Wikidata.
- Betrieb und Support: Doku für Docker, macOS, Fernzugriff (Reverse-Proxy, Tailscale); Diagnose-Export; Issues als Supportkanal; Sicherheitsrichtlinie.

## 6. Übergabe

Erledigt nach G5 (D53): Vertragsänderung (D04, Revision 5), Repo mit Planung unter `docs/` und `research/` (D55), Milestones und Spike-Issues auf GitHub (D56). Spike-Rohdaten bleiben außerhalb des Repos (D55). Nächste Schritte: (1) Spikes S2, S4, S5, S7 (D54), (2) `writing-plans` für M1, (3) Detail-Issues für M1.

## 7. Selbstprüfung (Stand 2026-11-09, v0.2 mit Benutzerverwaltung)

| Kriterium aus „Fertig wenn“ | Ergebnis |
|---|---|
| Dokumente mit Statuskopf, widerspruchsfrei | ✅ 02 v0.3, 02a, 02b, 04 v0.3, 04a v0.3, ADR 0001 bis 0011, 05 v0.2; Vorversionen im Archiv |
| Jede Muss-Anforderung mit Baustein und Abnahme oder Spike | ✅ 04 Abschnitt 14 |
| Jedes hohe Risiko mit Gegenmaßnahme oder Spike | ✅ RK1 bis RK19; S1 bis S10 |
| Externe Aussagen mit Quelle; Annahmen markiert | ✅ [1] bis [46], [I1] bis [I19]; Annahmen zu Sandbox, DSGVO-Exporten, Anbieterrolle markiert |
| Verworfene Optionen, Wiederverwendung mit Lizenz | ✅ 03; 04a Abschnitt 7 |
| Kosten, Plattformen, Lizenzen als Entscheidung | ✅ D37, D39, D40, D44; Preisfrage offen (D38) |
| Entscheidungen nachvollziehbar, offene Fragen in README | ✅ D01 bis D51 |
| Nichts gebaut oder veröffentlicht über freigegebene Gates hinaus | ✅ nur Planungsdokumente und freigegebene Wegwerf-Spikes |
