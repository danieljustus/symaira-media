# Architektur: Symaira Media v0.3

> Status: v0.2 freigegeben (2026-11-09, Daniel; D43 bis D46); v0.3 ergänzt Konten, Rechte und Einladungen nach D47 bis D51 und ADR 0011; v0.3 mit G5 freigegeben (2026-11-09, D53) · Basis: 02-produktbrief.md v0.3, 03-loesungsoptionen.md (Option A, D17) · Details: [04a-daten-und-vertraege.md](04a-daten-und-vertraege.md)

## Ergebnis zuerst

Symaira Media ist **ein Rust-Binary `symmedia`** für Server, CLI, MCP und Hilfsprozesse, das jeder Haushalt selbst betreibt (D33): als **Docker-Image** für Linux amd64 und arm64 oder in einer **macOS-Server-App** (D37). Der Server besitzt eine SQLite-Datenbank, die Medienordner und einen neu aufbaubaren Cache; er erwirbt über eingebaute Usenet- und Torrent-Engines oder vorhandene Clients (D36), verwaltet die Bibliothek und liefert Direktdatei oder HLS mit fMP4, **Remux vor Transcode**, Playlists selbst erzeugt (S1b). Verwaltet wird in der serverseitig gerenderten Weboberfläche mit Einrichtungsassistent; geschaut wird in **einer SwiftUI-App aus dem App Store** für iPhone, iPad, Mac und Apple TV, die den Server per Bonjour findet und ohne Server einen Demo-Modus zeigt (D34, D39). Eine zweite Variante derselben App mit automatischem Anbieterverlauf gibt es nur als Selbstbau und intern über TestFlight (D35, D42). Zugang regeln **Konten mit Rechtesätzen**: Der Admin lädt auch Gäste aus anderen Haushalten ein, der Server prüft jedes Recht selbst (ADR 0011). Alle Änderungen laufen durch den Befehlskern mit Vorschlag und Freigabe (ADR 0003), Löschungen über Journal und Papierkorb (ADR 0004). Größte Risiken: Umfang für einen Entwickler (RK4), App-Review (RK13) und Apple-TV-Wiedergabe (RK1, Gate G-S1).

## 1. Qualitätsziele

| ID | Qualität | Kurzszenario | Priorität |
|---|---|---|---|
| Q01 | Zuverlässigkeit, Datenintegrität | Scheitert Import, Upgrade oder Löschung, geht kein Original verloren | 1 |
| Q04 | Sicherheit | Ohne gültige Sitzung oder Schlüssel keine Antwort; Geheimnisse nie in Logs, Index oder Agentenantworten | 1 |
| Q12 | App-Store-Konformität | App erfüllt Guidelines 2.1, 5.2.2, 5.2.3 und Datenschutzangaben | 1 |
| Q10 | Installierbarkeit | Fremder Betreiber kommt ohne Rückfrage bis zur ersten Wiedergabe | 1 |
| Q03 | Kompatibilität | Gerätetaugliche Codecs in MKV laufen ohne Video-Transcode | 1 |
| Q06 | Wartbarkeit | Ändert sich eine externe Quelle, ist nur ihr Adapter betroffen | 2 |
| Q11 | Lizenzkonformität | FFmpeg als LGPL-Build, UnRAR-Bedingung, Namensnennungen erfüllt | 2 |
| Q09 | Rechtskonformität der Daten | TMDB-Inhalte erreichen keine Agentenschnittstelle | 2 |
| Q08 | Datenschutz | Keine Telemetrie; Anbieter-Sitzungen bleiben auf dem Gerät | 2 |
| Q05 | Benutzbarkeit, Barrierefreiheit | Kernabläufe mit VoiceOver, großer Schrift, tvOS-Fernbedienung | 2 |
| Q02 | Effizienz | Ohne Wiedergabe unter 150 MiB RAM auf der Mindestausstattung (S4) | 3 |
| Q07 | Portabilität | Linux amd64, Linux arm64, macOS arm64 aus demselben Quellstand | 3 |

## 2. Randbedingungen

| Art | Randbedingung | Quelle |
|---|---|---|
| Technik | Rust; CoreKit v0.19.0 und AppKit 0.18.1 als gepinnte Abhängigkeiten (AppKit seit 2026-11-10 Teil von CoreKit, erster gemeinsamer Tag v0.20.0, CoreKit ADR 0006) | D02, [I13], [I14] |
| Umfang | Voller Eigenbau; keine Laufzeitabhängigkeit von Mediarium, Plex oder Jellyfin; deren Daten nur über Importer und Lese-Adapter | D09, D17 |
| Plattform Server | Docker Linux amd64 und arm64 (Hauptweg), macOS arm64; Windows nur über Docker | D37 |
| Plattform Clients | iOS, iPadOS, tvOS, macOS (eine SwiftUI-Codebasis), Web; AppKit deklariert heute nur macOS 14 und iOS 17 | D10, [I14] |
| App Store | App ohne Indexer- und Download-Verwaltung, ohne automatischen Anbieterabruf; Demo-Modus für die Prüfung | D34, D35, D39, [14] |
| Organisation | Ein Entwickler mit KI-Agenten; öffentliche Nutzer erwarten Doku und Updates | Daniel, D33 |
| Kosten | Keine kostenpflichtigen Dienste ohne Freigabe; kein Demo-Server, kein Relay im MVP | D39, Daniel |
| Vertrag | Produktvertrag PB-2026-09-09 braucht die Domäne „Medien“ als öffentliches Produkt | D04, [I12] |
| Lizenz | Apache-2.0; kein GPL/AGPL-Code; FFmpeg als LGPL-Build ohne GPL-Teile im separaten Prozess | D40, [13] |
| Daten | Keine festen Pfade; der Assistent prüft, ob Downloads und Bibliothek atomar umbenannt werden können, sonst Kopie mit Prüfsumme | R39, [I10] |

## 3. Kontext (C4 Ebene 1)

```mermaid
flowchart LR
  betreiber([Betreiber]) -->|Web: Einrichtung, Verwaltung| sm[Symaira Media Server]
  haushalt([Haushalt]) -->|App aus dem App Store, Web| sm
  agent([Agenten]) -->|symmedia mcp, CLI| sm
  sm -->|Newznab, Torznab| idx[(Indexer des Betreibers)]
  sm -->|NNTP über TLS| nntp[(Usenet-Anbieter)]
  sm -->|BitTorrent| swarm[(Torrent-Netz)]
  sm -.optional.-> dl[(SABnzbd, NZBGet, qBittorrent)]
  sm -->|Metadaten| meta[(TVmaze, Wikidata,<br/>TMDB nur Bilder)]
  sm -.Import, nur lesen.-> arr[(Sonarr, Radarr, Prowlarr, Mediarium)]
  sm -.Verlauf, nur lesen.-> fremd[(Plex, Jellyfin, Emby)]
  sm -.optional.-> vault[[SymVault]]
  selbstbau[Selbstbau-App iPhone] -->|Verlauf auf dem Gerät| prov[(Streaming-Dienste)]
  selbstbau -->|Verlaufseinträge| sm
```

| Nachbar | Art | Schnittstelle | Daten |
|---|---|---|---|
| Betreiber | Mensch | Weboberfläche | Einrichtung, Indexer, Downloads, Regeln, Freigaben |
| Haushalt | Mensch | App (App Store), Web | Abspielen, Bibliothek, Profile, Wünsche |
| Agenten | Software | `symmedia mcp` (stdio), CLI `--json` | lesen; Vorschläge; nie freigeben |
| Indexer | extern, vom Betreiber eingetragen | Newznab, Torznab über HTTPS | Suche, NZB, Torrent-Dateien, Magnet-Links; keine mitgelieferten Listen |
| Usenet-Anbieter | extern | NNTP RFC 3977 über TLS | Artikel |
| Torrent-Netz | extern | BitTorrent (eingebaute Engine) | Teile; Grenzen für Verhältnis und Seed-Zeit |
| Externe Download-Clients | optional | SABnzbd-, NZBGet-, qBittorrent-API | Aufträge, Fortschritt, fertige Pfade |
| TVmaze, Wikidata | offen | REST, Wikidata-API | Serien, IDs, Altersfreigaben je Land (FSK P1981 [34], weitere Systeme zu prüfen) |
| TMDB | extern | Bild-API | nur Anzeige mit Namensnennung (D14) |
| Arr-Dienste, Mediarium | einmalig | jeweilige HTTP-API, nur GET | Bibliothek, Überwachung, Profile, Indexer (R07; Mediarium-Pfad belegt durch S6) |
| Plex, Jellyfin, Emby | Umstieg, Parallelbetrieb | jeweilige API, nur lesen | Gesehen-Status (R38) |
| SymVault | optional | `symvault://`-Referenzen | Geheimnisse; sonst eingebauter Geheimnisspeicher (ADR 0009) |
| Streaming-Dienste | nur Selbstbau-App | Sitzung im WebKit-Speicher des iPhones | Verlaufseinträge (D35, D42, ADR 0005) |
| Fernzugriff | Betreiber | eigene Domain mit TLS-Reverse-Proxy oder Tailscale | dokumentiert, nicht eingebaut (D37) |

## 4. Lösungsstrategie

- **Technologie:** Rust, tokio, axum, rusqlite über CoreKit; FFmpeg als LGPL-Build im Kindprozess; SwiftUI mit AVKit; Web als HTML vom Server, hls.js nur außerhalb von Safari (ADR 0001, 0002).
- **Konfiguration statt Konstanten:** Sprachen, Codecs, Altersfreigabesystem, Pfade und Download-Wege sind Einstellungen mit Voreinstellungen aus dem Assistenten; Daniels Werte sind ein Profil im Testbetrieb.
- **Adapterfamilien:** Indexer, Download-Wege, Importer, Fremdverlauf, Metadaten; jede mit gemeinsamer Schnittstelle, eigenem Status, Zeit- und Wiederholungsbudget ([I3] Muster 4, ADR 0010).
- **Datenhaltung:** SQLite ist die Wahrheit; Medien bleiben Dateien; Suchindex, Keyframe-Indizes, Bilder und Segmente sind abgeleitet.
- **Mensch-Agent:** ein Mutationsweg für Web, App, CLI, MCP und Automatik (ADR 0003).
- **Verteilung:** ein Server-Binary in zwei Hüllen (Docker, macOS-App) und eine Client-Codebasis in zwei Varianten (App Store, Selbstbau) (ADR 0007, 0008).

## 5. Bausteine

### C4 Ebene 2: Container

```mermaid
flowchart TB
  subgraph host[Host: Docker unter Linux oder macOS-Server-App]
    server[symmedia serve<br/>Rust, axum]
    db[(SQLite<br/>Zustand, Verlauf, Protokoll, Geheimnisse verschlüsselt)]
    cache[(Cache<br/>Segmente, Bilder, Indizes)]
    media[(Medienordner<br/>Bibliotheken, Downloads, Papierkorb)]
    ff[ffmpeg und ffprobe<br/>LGPL-Build]
  end
  store[App aus dem App Store<br/>iOS, iPadOS, macOS, tvOS]
  self[Selbstbau-App<br/>plus Anbieterverlauf]
  web[Browser<br/>Einrichtung, Verwaltung, Wiedergabe]
  cli[symmedia CLI und mcp]
  store -->|Bonjour, Kopplung, API v1, HLS| server
  self -->|API v1, Verlaufseinträge| server
  web -->|HTML, HLS| server
  cli -->|API v1, Agentenschlüssel| server
  server --> db
  server --> cache
  server --> media
  server --> ff
```

| Baustein | Verantwortung | Technologie | Besitzt Daten | Schnittstellen nach außen |
|---|---|---|---|---|
| `symmedia serve` | Fachlogik, Jobs, API, Web, Streams, Bonjour-Anzeige | Rust | SQLite, Cache | API v1, SSE, HTML, HLS, mDNS `_symmedia._tcp` |
| macOS-Server-App | Hülle um `symmedia serve`: Start, Status in der Menüleiste, Ordnerzugriff, Updates | SwiftUI, AppKit, eingebettetes Binary | keine eigenen | startet und überwacht den Server |
| Docker-Image | Hülle für Linux: Server, ffmpeg, Gesundheitsprüfung | Multi-Arch-Image | keine eigenen | Port, Volumes, Umgebungsvariablen |
| ffmpeg, ffprobe | Analyse, Remux, Transcode, Keyframe-Index | LGPL-Build; Hardware-Encoder VideoToolbox, VAAPI, QSV | keine | Kommandozeile, Prozess-Pool |
| `symmedia` CLI und `mcp` | Agenten- und Admin-Zugang; `serve`, `backup`, `restore`, `import` lokal | dasselbe Binary, CoreKit | Client-Konfiguration | stdio-MCP, JSON auf stdout |
| App (App Store) | Abspielen, Bibliothek, Profile, Wünsche je Recht, Einladung annehmen, Konto löschen, Demo-Modus | SwiftUI, AVKit, AppKit | Gerätetoken in Keychain | API v1, HLS |
| Selbstbau-App | wie App Store plus Anbieterverlauf auf dem iPhone | gleiche Codebasis, Build-Flag, WatchCore | Anbieter-Sitzungen nur auf dem Gerät | API v1 |
| Weboberfläche | Einrichtungsassistent, Verwaltung, Erwerb, Freigaben, Konten und Einladungen, Wiedergabe | HTML vom Server, hls.js | keine | vom Server ausgeliefert |

### C4 Ebene 3

Module mit Zuständen und Mustern: [04a](04a-daten-und-vertraege.md) Abschnitt 5. Neu gegenüber v0.1: `setup`, `secrets`, `discovery`, `acquisition.torrent`, `acquisition.clients`, `import` (ersetzt `migration`), `context.foreign`, `ratings`, `i18n`. Neu in v0.3: `auth` mit Konten, Rechtesätzen, Einladungen und Kontingenten.

## 6. Laufzeitsicht

### Wunsch bis Wiedergabe, Fehlerfall Pflichtsprache fehlt

```mermaid
sequenceDiagram
  actor M as Mitglied
  actor B as Betreiber
  participant S as Server
  participant X as Indexer
  participant L as Download-Weg
  M->>S: Wunsch in der App
  S-->>B: Anfrage zur Freigabe
  B->>S: freigeben
  S->>X: Suche, Kontingent prüfen
  X-->>S: Kandidaten
  S->>S: harte Regeln vor Präferenzen, Begründung speichern
  S->>L: laden über Usenet, Torrent oder externen Client
  L-->>S: fertig
  S->>S: ffprobe: Tonspuren und Codec der echten Datei
  alt Pflichtsprache oder Codec verletzt
    S->>S: Import ablehnen, Release sperren, Grund protokollieren
    S->>X: nächster Kandidat
  else Regeln erfüllt
    S->>S: atomar umbenennen oder kopieren mit Prüfsumme
    S-->>M: verfügbar (SSE)
  end
```

Weitere Szenarien in [04a](04a-daten-und-vertraege.md) Abschnitt 6: Wiedergabe in der App mit eigener Playlist, Ersteinrichtung, App-Kopplung, Agent räumt auf, Fremdverlauf.

## 7. Daten (Kurzfassung)

| Bereich | Besitzer | Speicherort | Abgeleitet |
|---|---|---|---|
| Bibliotheken, Katalog, Dateien, Zuordnung | `catalog` | SQLite | FTS5, Bilder |
| Konten, Rechtesätze, Einladungen, Profile, Geräte, Geräteprofile | `auth` | SQLite; Passwort als Argon2id-Hash, TOTP-Geheimnis im Geheimnisspeicher | nein |
| Regeln, Indexer, Download-Wege, Importquellen | `acquisition`, `import` | SQLite; Geheimnisse verschlüsselt (ADR 0009) | nein |
| Downloads, Importe, Entscheidungen | `acquisition` | SQLite; Dateien im Download-Ordner | Zwischendateien |
| Journal, Papierkorb | `retention` | SQLite plus `.symmedia-trash` je Datenträger | nein |
| Verlauf, Fortschritt, Bewertungen, Merkliste | `context`, `playback` | SQLite | Kandidatenliste |
| Vorschläge, Freigaben, Protokoll | `commands` | SQLite, nur anhängen | nein |
| Segmente, Keyframe-Indizes | `playback` | Cache mit Größenlimit | ja |

Details, Migration, Backup: [04a](04a-daten-und-vertraege.md) Abschnitt 1.

## 8. Schnittstellen (Kurzfassung)

| Schnittstelle | Art | Version | Konsument |
|---|---|---|---|
| `/api/v1` | HTTP JSON, OpenAPI 3.1 (`contracts/api-v1.openapi.json`) | v1, additiv | App, Web, CLI |
| `/api/v1/events` | SSE | v1 | App, Web |
| `/stream/{sitzung}/{segment}` | Direktdatei, HLS-VOD fMP4 | an Sitzung gebunden | AVPlayer, Safari, hls.js |
| `_symmedia._tcp` | Bonjour/mDNS | Protokollversion im TXT-Eintrag | App |
| `symmedia <befehl> --json`, `symmedia mcp` | CLI, MCP stdio | `schema_version` | Agenten |
| Backup-Archiv | Datei | Formatversion | `symmedia restore` |

Der Vertrag von `/api/v1` ist maschinenlesbar und eingefroren: `contracts/api-v1.openapi.json` wird aus `access::ROUTES` erzeugt (jede Route mit Methode, Pfadparametern, benötigtem Recht und Fehlerantworten) und um Antwortschemata der Routen ergänzt, die die App dekodiert. `make update-api-contract` schreibt ihn und die goldenen Antworten in `apple/Tests/SymmediaKitTests/Fixtures/golden/`; `make check` schlägt fehl, sobald der Server davon abweicht (Details: [04a](04a-daten-und-vertraege.md) Abschnitt 2).

## 9. Verteilung und Betrieb

| Komponente | Läuft auf | Build und Verteilung | Updates | Konfiguration und Secrets | Laufende Kosten |
|---|---|---|---|---|---|
| Docker-Image | Linux amd64, arm64; Windows über Docker | GitHub Actions, ghcr.io, signiert; FFmpeg LGPL im Image | Image-Tag, Hinweis in der Weboberfläche | Volumes, Umgebungsvariablen, eingebauter Geheimnisspeicher | keine |
| macOS-Server-App | macOS arm64 | Developer ID, notarisiert, Download außerhalb des App Store (ADR 0008) | AppKit UpdateCheck bzw. CoreKit `update` | Keychain für Schlüssel des Geheimnisspeichers | Apple Developer Program, bestehend |
| App (App Store) | iPhone, iPad, Mac, Apple TV | App Store Connect, eine Universal-App | App Store | Server und Gerätetoken in Keychain | bestehend |
| Selbstbau-App | iPhone | Quellcode; intern TestFlight für Daniels Haushalt (D42) | TestFlight | wie App Store plus Anbieter-Sitzung auf dem Gerät | bestehend |
| HA-Add-on | Home Assistant OS | optional, Muster SymDesk [I18] | Add-on-Version | Add-on-Optionen | keine |
| Doku | Web | Quellrepo, statische Seite | mit Release | keine | keine (Hosting offen) |

Betriebsregeln: ein Server je Haushalt, ein Datenbank-Schreiber. Testmatrix aus Daniels Geräten: MacBook M4 Pro (macOS), Intel Mac mini (Docker in OrbStack, bekannte VM-Hänger [I10]), HA-Pi (arm64).

## 10. Querschnittliche Konzepte

| Konzept | Festlegung | Herkunft |
|---|---|---|
| Vertrauensgrenzen | Internet zu Reverse-Proxy oder Tailscale; LAN zu API; API zu Befehlskern; Server zu ffmpeg, Indexern, Torrent-Netz, Fremd-APIs. STRIDE in 04a Abschnitt 4 | [I18] |
| Rechte | Konto mit Rechtesatz aus Vorlage plus Einzelrechten; Profil schränkt nur ein; wirksame Rechte = Konto ∩ Profil ∩ Serverregeln; Deny by default als Middleware je Route; Rechte als geschlossener Enum; Bibliotheksfilter in der Abfrage; Agentenschlüssel gehören zu einem Konto, ohne Freigaberecht; Verwaltung nur im Web | [I3] Muster 5, D34, D47, ADR 0011 |
| Konten und Gäste | Registrierung nur per Einladung; TOTP Pflicht für Verwaltungskonten bei Fernzugriff (D50); Admin sieht von anderen Konten Sitzungen und Mengen, Titelverlauf nur nach Freigabe (D48) | R49 bis R55 |
| Mensch-Agent | Vorschlag, Freigabe, Protokoll; stehende Regeln nur vom Betreiber | ADR 0003 |
| Rechtliche Neutralität | Keine mitgelieferten Indexer, Tracker oder Quellen; Beispiele in Doku nur für legale Inhalte | R35, 5.2.3 [14] |
| Datenschutz | Keine Telemetrie; App-Store-Angabe „keine Daten erfasst“ als Ziel; Anbieter-Sitzungen nur auf dem iPhone | Q08 |
| Zustände und Fehler | Explizite Zustandsmaschinen; gefunden, geladen, geprüft, importiert, gescannt getrennt | [I3] Muster 4 |
| Nebenläufigkeit | Ein Schreiber; Jobs mit Lease und Generation; Idempotenz-Schlüssel je Befehl | [I3] |
| Diagnose | CoreKit `log` nach stderr; Geheimnisse geschwärzt; Diagnose-Export ohne Geheimnisse für Support | Q04, Q10 |
| Lokalisierung | Deutsch und Englisch in Web und App; Sprachen und Altersfreigaben aus Einstellungen | R46, R14 |
| Barrierefreiheit | VoiceOver, dynamische Schrift, tvOS-Fokus, Tastaturbedienung im Web | Q05 |
| Teststrategie | Domäne ohne IO; Vertragstests für API, CLI, MCP, Adapter; Wiedergabe-Tabelle mit echten ffprobe-Ausgaben; NNTP- und Torrent-Testserver; Einrichtungstest auf frischem Linux und macOS; Abnahme auf echtem Apple TV | Q06, Q10 |

## 11. Wiederverwendung

Tabelle mit Quelle, Lizenz und Entscheidung je Baustein: [04a](04a-daten-und-vertraege.md) Abschnitt 7. Neu in v0.2: librqbit (Apache-2.0) für Torrent, mdns-sd (Apache-2.0 oder MIT) für Bonjour, FFmpeg als LGPL-Build.

## 12. Risiken und technische Schulden

| ID | Risiko | Wahrsch. | Auswirkung | Gegenmaßnahme oder Spike |
|---|---|---|---|---|
| RK1 | Remux-HLS auf Apple TV fehlerhaft | mittel | hoch | macOS 7 von 7 (S1b); Gate G-S1 vor tvOS |
| RK2 | Transcoding auf schwacher Hardware zu langsam, im LGPL-Build ohne x264/x265 schwächer | hoch | mittel | Remux zuerst, Codec-Regel R37, Hardware-Encoder; S2 misst |
| RK3 | Eigene Usenet-Engine fehlerhaft oder langsam | mittel | hoch | S3; externe Clients als Ausweg (R41) |
| RK4 | Umfang für einen Entwickler mit Agenten zu groß, jetzt plus Torrent, Importer, öffentliche Doku | hoch | hoch | Stufen in 05; externe Clients vor eigenen Engines (D45); eine Client-Codebasis |
| RK5 | Altersfreigaben in Wikidata decken Länder und Titel schlecht ab; viele Systeme brauchen je eine Zuordnung zu Altersstufen (D46) | mittel | mittel | S5 je System; Eltern-Freigabeliste; Systeme ohne belastbare Zuordnung bleiben ausgeblendet |
| RK7 | Anbieter-Bedingungen untersagen automatischen Abruf | sicher | mittel | nur Selbstbau und interne TestFlight-Verteilung (D35, D42) |
| RK8 | TMDB-Klausel zu KI-Anwendungen; kommerzielle Nutzung lizenzpflichtig | mittel | mittel | ADR 0006; Preisfrage berücksichtigt TMDB (D38) |
| RK9 | Lizenzpflichten beim Verteilen | niedrig | mittel | D40 LGPL-Build; NOTICE-Datei; `cargo deny` |
| RK11 | Eigener Code verliert Dateien | niedrig | sehr hoch | ADR 0004 |
| RK13 | App Review lehnt ab (Demo-Modus genügt nicht, Wunschfunktion wirkt wie Beschaffung) | mittel | hoch | Demo-Modus vollständig (D39); Wünsche ohne Quellenangaben; Review-Notizen; Vorbilder Plex, Swiftfin, Ruddarr |
| RK14 | Ruf und Recht: eingebaute Torrent- und Usenet-Engines werden mit Piraterie verbunden | mittel | mittel | keine Quellen mitliefern; neutrale Doku; App ohne Erwerb (D34) |
| RK15 | Supportlast durch öffentliche Nutzer | hoch | mittel | Einrichtungsassistent, Diagnose-Export, Doku; Issues statt Direktsupport |
| RK16 | Docker-Dateirechte, Pfade und Hardlinks scheitern bei fremden Setups | hoch | mittel | Assistent prüft Schreibrechte und atomares Umbenennen; Kopie mit Prüfsumme als Rückfall |
| RK18 | Rechteprüfung lückenhaft: Gäste sehen oder tun mehr als erlaubt, etwa über Suche, MCP oder Segment-URLs | mittel | hoch | Deny by default; Rechte-Matrix-Test in CI (jede Route gegen jede Vorlage); Bibliotheksfilter in der Abfrage; Token-Prüfung je Segment |
| RK19 | Betreiber lädt einen zu großen, nicht persönlich verbundenen Kreis ein (öffentliche Wiedergabe) | niedrig | hoch | nur Einladungen, keine Selbstregistrierung, keine Bezahlfunktion; Hinweis im Einladungsdialog; Verantwortung beim Betreiber (Annahme) |
| RK17 | Fremd-APIs (Arr, Plex, Jellyfin, Emby, Download-Clients) ändern sich | mittel | niedrig | Adapter mit Vertragstests; Importer nur lesend |

Erledigt oder verschoben: RK6 und RK12 betreffen nur Daniels Testbetrieb (D37); RK10 gilt nur für Daniels Umstieg.

## 13. Entscheidungen

| ADR | Titel | Status |
|---|---|---|
| [0001](adr/0001-ein-rust-binary-symmedia.md) | Ein Rust-Binary `symmedia` mit axum, tokio und SQLite | angenommen (2026-11-09) |
| [0002](adr/0002-wiedergabe-remux-vor-transcode.md) | Direktdatei oder HLS-fMP4, Remux vor Transcode, eigene Playlists | angenommen, Nachträge S1b und D40 |
| [0003](adr/0003-befehlskern-vorschlag-freigabe.md) | Befehlskern mit Vorschlag, Freigabe und Protokoll | angenommen (2026-11-09) |
| [0004](adr/0004-journal-und-papierkorb.md) | Destruktiv nur über Journal und Papierkorb | angenommen (2026-11-09) |
| [0005](adr/0005-anbieterverlauf-auf-dem-geraet.md) | Anbieterverlauf auf dem iPhone, nur Selbstbau-App | angenommen, präzisiert durch D35, D42 |
| [0006](adr/0006-offene-metadaten-tmdb-abschottung.md) | Offene Metadaten, TMDB abgeschottet | angenommen (2026-11-09) |
| [0007](adr/0007-zwei-app-varianten.md) | Eine Client-Codebasis, zwei Varianten: App Store und Selbstbau | angenommen (2026-11-09, D43) |
| [0008](adr/0008-server-verteilung-docker-und-macos-app.md) | Server als Docker-Image und als macOS-Server-App außerhalb des App Store | angenommen (2026-11-09, D43) |
| [0009](adr/0009-geheimnisspeicher-im-server.md) | Eingebauter, verschlüsselter Geheimnisspeicher; SymVault optional | angenommen (2026-11-09, D43) |
| [0010](adr/0010-download-wege-hinter-einer-schnittstelle.md) | Eingebaute Engines und externe Clients hinter einer Download-Schnittstelle | angenommen (2026-11-09, D43) |
| [0011](adr/0011-konten-rechtesaetze-einladungen.md) | Konten mit Rechtesätzen, Profile darunter, Registrierung nur per Einladung | angenommen (2026-11-09, D47 bis D51) |
| [0012](adr/0012-swift-pakete-fuer-die-app.md) | Swift-Pakete für die App, dünne App-Targets | angenommen (2026-11-09, D60) |

## 14. Nachverfolgbarkeit

| Anforderung | Baustein | ADR | Abnahme oder Spike |
|---|---|---|---|
| R01 Wunsch und Freigabe | `acquisition.wanted`, `commands` | 0003 | Anfrage ohne Recht, Überwachung erst nach Freigabe |
| R02 Indexer, Limits | `acquisition.indexer` | 0010 | 429 und Limit pausieren mit Grund |
| R03 Usenet-Engine | `acquisition.usenet` | 0010 | S3; fehlende Artikel sperren das Release |
| R34 Torrent-Engine | `acquisition.torrent` | 0010 | Torrent-Testserver; Verhältnis und Seed-Zeit beenden, Datei bleibt |
| R41 Externe Clients | `acquisition.clients` | 0010 | Vertragstests gegen SABnzbd, NZBGet, qBittorrent; gleicher Prüfweg |
| R04 Pflichtsprachen | `acquisition.decision`, `import` | | ffprobe-Fixture ohne Pflichtsprache wird abgelehnt |
| R37 Codec-Regel | `acquisition.decision` | 0002 | VVC- und AV1-Fixture abgelehnt |
| R05 Upgrades | `acquisition.import`, `retention` | 0004 | alte Datei erst nach verifiziertem Import |
| R06 Atomarer Import | `acquisition.import` | 0004 | ohne Verifikation bleibt Quelle |
| R07 Import aus Arr und Mediarium | `import` | 0009 | S6 (Mediarium belegt); Arr-Vertragstests |
| R08 Zuordnung | `catalog`, `metadata` | 0006 | S7 |
| R09 Apple-Wiedergabe | `playback`, App | 0002 | S1b; G-S1 |
| R10 Browser | `playback`, Web | 0002 | Safari und Chrome |
| R11 Weiterschauen | `playback`, `context` | | Position auf Gerät B in 10 s |
| R12 Bevorzugte Sprachen | `playback`, App | | Sprache des Profils vorgewählt |
| R14 Kinderprofile | `auth`, `ratings` | | S5; Titel ohne Freigabe verborgen; PIN |
| R43 App-Store-App | App (App Store) | 0007 | Build ohne Verwaltung und Anbieterabruf; Review |
| R44 Bonjour und Kopplung | `discovery`, `auth`, App | | Fund im LAN; Kopplung per Code und QR |
| R45 Demo-Modus | App | 0007 | App ohne Server zeigt Kernabläufe mit eingebauten freien Clips |
| R15 Anbieterverlauf | Selbstbau-App, `context` | 0005, 0007 | abgelaufener Login gemeldet, nichts still importiert |
| R16 Gemeinsamer Verlauf | `context` | | Titel einmal mit allen Quellen |
| R17 Was gucken wir heute | `context`, App | | nur Kandidatenliste |
| R18 Merkliste zu Wunsch | `context`, `acquisition.wanted` | | ein Schritt |
| R38 Fremdverlauf | `context.foreign` | 0004 | unvollständiger Abruf blockiert Löschen |
| R19 Lesen über CLI und MCP | CLI, MCP | 0001 | Schema-Vertragstest |
| R20 Vorschläge | `commands`, MCP | 0003 | Agentenschlüssel kann nicht freigeben |
| R21 Gründe | `acquisition.decision`, `retention`, `playback` | 0003 | Grund abrufbar |
| R22 Keine Geheimnisse an Agenten | `secrets`, `auth` | 0009 | Vertragstest: nur Referenzen |
| R39 Einrichtungsassistent | `setup`, Web | | Einrichtungstest auf frischem Linux und macOS |
| R46 Deutsch und Englisch | `i18n`, Web, App | | beide Sprachen vollständig |
| R23 Aufräumen | `retention`, `context` | 0004 | Papierkorbfehler erhält Datei |
| R24 Docker und macOS | Verteilung | 0001, 0008 | S2, S4 je Plattform |
| R25 Backup und Restore | CLI | 0001 | Restore-Test je Release |
| R26 Fernzugriff | Doku, `auth` | | ohne TLS und Anmeldung keine Antwort; Gast über Reverse-Proxy und über Tailscale-Freigabe |
| R49 Einladungen | `auth`, Web, App | 0011 | einmalig, Ablauf, Widerruf; ohne Einladung keine Registrierung |
| R50 Rechte | `auth`, alle Routen | 0011 | Rechte-Matrix-Test: jede Route gegen jede Vorlage |
| R51 Grenzen | `auth`, `catalog`, `playback`, MCP | 0011 | Stream-Limit; fremde Bibliothek in keiner Antwort |
| R52 Kontingente | `acquisition.wanted` | 0011 | Ablehnung mit Zeitpunkt des nächsten Wunsches |
| R53 Sperren | `auth`, `playback` | 0011 | nächste Anfrage `unauthenticated`; Stream endet mit nächstem Segment |
| R54 Selbstlöschung | `auth`, App, Web | 0011 | Löschung in der App; Wünsche ohne Personenbezug |
| R55 Transparenz | `auth`, `context`, Web | 0011 | Admin sieht Verlauf nur nach Freigabe |
| Q01 | `retention`, `import` | 0004 | wie R05, R06, R23 |
| Q02 | Server | 0001 | S4 |
| Q03 | `playback` | 0002 | S1b, G-S1 |
| Q04 | `auth`, `secrets`, Logs | 0003, 0009, 0011 | Vertragstest auf Geheimnisse; TOTP-Pflicht bei Fernzugriff |
| Q05 | App, Web | | VoiceOver, tvOS-Fernbedienung |
| Q06 | Adapter | 0010 | Vertragstests |
| Q07 | Build | 0001 | CI für drei Ziele |
| Q08 | App, `context` | 0005 | keine Anbieter-Sitzung im Server; Datenschutzangabe |
| Q09 | `metadata`, MCP | 0006 | kein `tmdb`-Feld im Agentenvertrag |
| Q10 | `setup`, Doku | | Einrichtungstest; öffentliche Beta (Z7) |
| Q11 | Build, Image | 0002 | Lizenzprüfung im CI, NOTICE |
| Q12 | App | 0007 | App-Review |

R13 (PS5), R47 (Datei-Exporte, D41) und die Medienstufen 2 und 3 sind „Später“ und bewusst keinem Baustein zugeordnet.

## 15. Offene Fragen

In G4 erneut beantwortet: Mac App Store nur Client, Server per Download (D44); erst externe Clients, eigene Engines danach (D45); Altersfreigaben aller Systeme in Wikidata (D46). Benutzerverwaltung am 2026-11-09 beantwortet: D47 bis D51.

## Quellen

Siehe [research/SOURCES.md](../research/SOURCES.md); neu in v0.2: [14] Guidelines 2.1, 5.2.2, 5.2.3 sowie [38] bis [40]; neu in v0.3: [41] bis [46].
