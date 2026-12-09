# Lösungsoptionen: Symaira Media

> Status: freigegeben (2026-11-09, Daniel) · Basis: 02-produktbrief.md · G3-Entscheide: D06, D17 bis D20

## Ergebnis zuerst

**Gewählt: Option A, Domäne zuerst (D17, Daniel: „komplett selber bauen“).** Die Jellyfin-Reserve aus der Empfehlung entfällt als Plan. Ein Rust-Server nach dem Muster von SymDesk (eine Binärdatei als CLI, MCP, Server und Worker; HA-Add-on für aarch64 und amd64) mit eigener versionierter API, eigenen SwiftUI-Clients für iOS, iPadOS, tvOS und macOS sowie einer serverseitig gerenderten Weboberfläche. Wiedergabe über HLS mit fragmentiertem MP4: der Server verpackt Apple-taugliche Codecs nur um und transkodiert lediglich als Ausnahme, FFmpeg läuft als separater Prozess. Eine Jellyfin-kompatible Schnittstelle bleibt ein späteres, optionales Modul, falls der Apple-TV-Spike zeigt, dass Infuse als Ausweichclient nötig ist.

## 1. Optionen

| Option | Kurzbeschreibung | Wiederverwendung | Plattformen | Wichtigstes Risiko |
|---|---|---|---|---|
| 0 Baseline | Status quo: Mediarium, Plex, Audiobookshelf, Calibre-Web, Symaira Watch getrennt | Alles bestehend | wie heute, inklusive PS5 über Plex | Sechs Oberflächen, Fremdabhängigkeit; widerspricht D09 |
| A Domäne zuerst | Eigener Rust-Server mit eigener Domänen-API (REST, Ereignisse, CLI, MCP); eigene SwiftUI-Multiplattform-App; Web serverseitig gerendert; Wiedergabe HLS/fMP4 mit Remux zuerst | CoreKit, AppKit, Symaira-Watch-Swift-Code, SymDesk-Servermuster, Apache-taugliche Crates (axum, rusqlite, par2-rs, unrar-rs, sevenz-rust2, yenc), FFmpeg als Prozess, hls.js im Web | Server: Linux amd64/arm64, macOS arm64, HA-Add-on; Clients: iOS, iPadOS, tvOS, macOS, Web | Apple-TV-Wiedergabequalität liegt komplett bei uns |
| B Jellyfin-API zuerst | Eigener Rust-Server, dessen Hauptschnittstelle die öffentliche Jellyfin-API ist; Infuse, Swiftfin, Jellyfin-Web funktionieren sofort; eigene Clients später | Bestehende Jellyfin-Clients; Ferrofin und Remux als Belege, dass es geht (nur als Muster, GPL/AGPL) | wie A, plus fremde Jellyfin-Clients | Fremde API mit 412 Operationen bestimmt Domänenmodell und Aufwand; Agentenvertrag wird zweitrangig; rechtliche Frage zur Nachbildung einer GPL-Projekt-API |
| C Fork | Scryer (Erwerb) und Ferrofin (Server) forken und zusammenführen | Großer Funktionsumfang sofort | Linux, macOS | GPL-3.0 statt Apache-2.0 widerspricht Symaira-Lizenzregel; zwei fremde, junge Codebasen (Ferrofin rund 360k Zeilen) dauerhaft pflegen |

## 2. Bewertung

Skala 1 (schlecht) bis 5 (gut). Gewichte sind Vorschläge; Aufwand ist relativ und unbelegt.

| Kriterium | Gewicht | Baseline | A | B | C |
|---|---|---|---|---|---|
| Muss-Anforderungen D12 abgedeckt (R01 bis R26 ohne R13) | 3 | 2 (keine gemeinsame Sicht, kein Watch-Bezug) | 5 | 4 (Agentenvertrag R19 bis R22 nachrangig) | 4 |
| Q01 Datenintegrität (Journal, Papierkorb ohne Löschfallback) | 3 | 2 (Mediarium-Löschfallback belegt [I3]) | 5 | 5 | 3 (fremdes Verhalten erben) |
| Q03 Direkte Wiedergabe auf Apple TV | 2 | 5 (Plex, Infuse) | 3 (eigener Client, Spike) | 5 (Infuse sofort) | 4 (Swiftfin, Infuse) |
| Mensch-Agent-Fokus (D02) | 3 | 3 (Mediarium-MCP) | 5 | 3 | 3 |
| Lizenz Apache-2.0 | 3 | n/a | 5 | 4 (API-Frage offen) | 1 |
| Symaira-Leitplanken (CoreKit, AppKit, CLI plus MCP, Standalone) | 2 | 1 | 5 | 4 | 2 |
| Aufwand (relativ, unbelegt) | 2 | 5 | 2 | 2 | 3 |
| Wartungslast | 2 | 4 | 3 | 2 (Fremd-API-Paritätspflege) | 1 |
| Kosten im Betrieb | 1 | 3 (Plex Pass) | 4 | 4 | 4 |
| Umkehrbarkeit | 1 | 5 | 4 (Jellyfin-Modul nachrüstbar) | 3 | 2 |
| **Summe (gewichtet, max. 110)** | | **59** | **94** | **81** | **59** |

Rechnung per Skript: Summe der Produkte aus Gewicht und Wert; Baseline-Lizenz ohne Wert (0). Werte sind Einschätzungen auf Basis der Recherche, keine Messungen.

## 3. Wiederverwendungsleiter

| Stufe | Ergebnis |
|---|---|
| Weglassen | Torrents, Live-TV, Untertitel-Suche, Offline-Downloads, Musik, Bücher aus dem MVP (D12, R30 bis R34). PS5 im MVP offen (D13). Kein eigener Transcoding-Cluster, keine Cloud |
| Daniels Bestand | CoreKit (MCP stdio, Config, SQLite, Log, Exit, Secret-Referenzen, Update); AppKit (SymairaTheme, Keychain, MCP); Symaira-Watch-Kern und Anbieter-Connectoren (Swift, on-device); SymDesk-Muster für Server, HA-Add-on, Token-Modell, serverseitig gerendertes Web; SymVault für Zugangsdaten; RE-Muster [I2] bis [I7] |
| Open Source nutzen oder als Abhängigkeit | axum, tokio (MIT); rusqlite (MIT) über CoreKit-SQLite; utoipa (MIT/Apache) für OpenAPI; par2-rs, par3-rs, reedsolomon-rs (Apache-2.0); unrar-rs (Apache-2.0 plus UnRAR-Restriktion); sevenz-rust2 (Apache-2.0); yenc (MIT/Apache); Symphonia (MPL-2.0, ab Stufe 2); hls.js (Apache-2.0) im Web; FFmpeg (LGPL, GPL-Teile meiden) als separater Prozess. Lizenzen der Crates vor Einbindung mit `cargo deny` prüfen |
| Fork | Keiner. GPL/AGPL-Vorbilder (Scryer, Weaver, Ferrofin, Remux, Mediarium) nur als Muster |
| Plattformfunktion | AVPlayer und AVKit für Wiedergabe auf Apple-Geräten; VideoToolbox für Transcoding auf Apple-Silicon-Hosts (FFmpeg `h264_videotoolbox`/`hevc_videotoolbox`); App Intents; CloudKit für Freundesgruppen aus Watch; Safari spielt HLS nativ |
| Eigener Minimalcode | Domänenmodell (Titel, Datei, Wunsch, Regel, Entscheidung, Verlauf, Profil), Erwerbs-Pipeline (Newznab, NNTP-Abruf, Prüfung, Import), Wiedergabe-Entscheidung und HLS-Sitzungen, Vorschlag-Freigabe-Audit, Metadaten-Adapter (TVmaze, Wikidata, TMDB nur Bilder), SwiftUI-Oberflächen |

## 4. Symaira-Einordnung

- **Besitzendes Produkt:** neues Produkt „Symaira Media“ (D04, Arbeitstitel D06). Domäne: Medienbibliothek, Erwerb, Wiedergabe, Streaming-Kontext und Haushaltsprofile.
- **Produktvertrag:** PB-2026-09-09 braucht eine neue Zeile für diese Domäne. Das ist eine eigene Vertragsänderung vor jedem Repo; `symaira-watch` wird darin als aufgehend in Symaira Media vermerkt (D03).
- **Standalone-first:** kein Import anderer Symaira-Produkte. SymVault nur zur Laufzeit über `symvault://`-Referenzen (CoreKit `symaira-core-secretref`); Brain optional als Governance-Schicht über das MCP-Profil. Fehlt Vault oder Brain, degradiert die Funktion sichtbar; Autorisierung scheitert geschlossen.
- **Kits:** CoreKit und AppKit nur als gepinnte Abhängigkeiten. Nichts Neues in ein Kit, solange es keinen zweiten Konsumenten gibt. Einzige Kit-Folge: AppKit muss tvOS für `SymairaTheme` deklarieren (heute nur iOS und macOS [I14]); das ist eine Plattformerweiterung, kein neues Modul.
- **Namen:** Produkt Symaira Media, CLI `symmedia`, Repo `symaira-media` (Vorschlag D06).
- **Plattform:** tvOS wird für dieses Produkt aufgenommen (D10). Server-Hosts laut D11; der Intel Mac Mini läuft als Linux-Container (kein natives Intel-Build).

## 5. Empfehlung und verworfene Optionen

- **Empfehlung: A, Domäne zuerst**, weil sie die Muss-Anforderungen samt Agentenvertrag am vollständigsten erfüllt, Apache-2.0 sauber hält und sich an bewährten Symaira-Mustern orientiert (SymDesk-Server, CoreKit, AppKit, Watch-Code). Das Hauptrisiko, die Apple-TV-Wiedergabe, wird durch zwei Spikes vor dem Client-Ausbau abgesichert: (1) Remux nach HLS/fMP4 mit Daniels echten Dateien auf Apple TV, (2) Transcoding-Kapazität je Host. Fällt (1) schlecht aus, wird die Jellyfin-kompatible Teilschnittstelle (Option B als Modul) nachgerüstet, damit Infuse als Ausweichclient dient.
- **Verworfen: Baseline**, weil Daniel in G1 den vollen Eigenbau gewählt hat (D09) und sie sechs Oberflächen beibehält.
- **Verworfen: B als Hauptweg**, weil die fremde API mit 412 Operationen Domäne und Aufwand bestimmt und den Mensch-Agent-Fokus nach hinten schiebt. Als optionales Modul behalten.
- **Verworfen: C**, weil ein Fork GPL-3.0 erzwingt (Konflikt mit Symaira-Lizenz) und zwei junge, fremde Codebasen dauerhaft gepflegt werden müssten.

### Technische Unterentscheidungen (G3: Web D18, Player D19, Agentenzugang D20 bestätigt; übrige Zeilen Vorschlag)

| Thema | Vorschlag | Alternative | Grund |
|---|---|---|---|
| Prozessschnitt | Ein Rust-Binary `symmedia` mit Modulen; FFmpeg und Usenet-Abruf als getrennte Worker-Aufgaben im selben Prozessbaum | Mehrere Dienste | SymDesk-Muster, ein Container, einfaches HA-Add-on |
| Web | Serverseitig gerendertes HTML mit wenig JavaScript; `<video>` mit nativem HLS in Safari, hls.js in anderen Browsern | SPA in TypeScript oder Rust/WASM | SymDesk-Entscheidung zur Browseroberfläche, kleinster Bauaufwand |
| Apple-Player | AVPlayer mit Server-Remux | MPV über MPVKit wie Swiftfin | Keine LGPL/GPL-Bauprobleme im App Store; MKV-Lücke deckt der Server |
| Datenbank | SQLite über CoreKit (WAL), FTS5 für Suche | PostgreSQL, tantivy | Ein Haushalt, Pi-tauglich, CoreKit-Vertrag vorhanden |
| Agentenzugang | `symmedia mcp` (stdio, CoreKit) spricht mit dem Server per API-Schlüssel; Schreibaktionen als Vorschläge | HTTP-MCP direkt im Server | Symaira-Konvention CLI plus MCP stdio; Fernagenten nutzen die CLI |
| Metadaten | TVmaze (Serien), Wikidata (Filme, IDs, FSK-Altersfreigabe P1981 [34]), TMDB nur Bilder | TMDB voll | D14 |
