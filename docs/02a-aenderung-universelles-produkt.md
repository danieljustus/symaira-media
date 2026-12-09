# Änderungsanalyse: Symaira Media als universelles Produkt

> Status: beantwortet (2026-11-09, Daniel; D33 bis D42) · Anlass: Daniel am 2026-11-09: „möglichst universelle Software …, die dann ‚jeder‘ bei sich einrichten und nutzen kann. Möglichst so, dass es dann auch ne App im offiziellen Apple Appstore gibt zum konsumieren der Medien.“

## Ergebnis zuerst

Der technische Kern der Architektur ist bereits universell und bleibt: ein Rust-Server je Haushalt, versionierte API, CLI und MCP, Befehlskern mit Vorschlag und Freigabe, Journal und Papierkorb, HLS mit Remux und eigener Playlist. Auf Daniels Setup zugeschnitten sind dagegen Zielgruppe, mehrere Muss-Anforderungen, Hosts, Fernzugriff und die Roadmap. Zwei Punkte kollidieren mit dem App-Store-Ziel und brauchen eine Entscheidung: der automatische Abruf des Streaming-Verlaufs aus Netflix und anderen Diensten (Guideline 5.2.2 [14]) und der Umfang der App (Konsum gegen Verwaltung und Erwerb, Guideline 5.2.3 [14]).

## 1. Was auf Daniels Setup zugeschnitten ist

| Bereich | Heute im Plan | Universell (Vorschlag) |
|---|---|---|
| Zielgruppe (D08) | Erst Haushalt, öffentlich später offen | Öffentliches Produkt von Anfang an; Daniels Haushalt ist erster Testbetrieb |
| Migration (R07) | Mediarium als einzige Quelle, Muss | Import-Schnittstelle mit Adaptern: Sonarr, Radarr, Prowlarr, Jellyfin, Plex, Mediarium |
| Fremdverlauf (R38) | Plex nur lesen bis M5 | Verlaufsimport für Umsteiger aus Plex, Jellyfin, Emby; Übergangsbetrieb bleibt möglich |
| Sprache (R04) | Deutsch als harte Regel | Pflicht- und Wunschsprachen je Bibliothek und Profil; Deutsch ist Daniels Konfiguration |
| Codecs (R37) | H.264 und HEVC hart, VVC und AV1 aus | Regel aus den Geräteprofilen des Haushalts; Voreinstellung „nur direkt abspielbar“ |
| Kinderprofile (R14) | FSK | Altersfreigabesysteme je Land; Abdeckung in Wikidata je System prüfen (S5 erweitern) |
| Download (R03, R34) | Eigene Usenet-Engine, Torrents später | Eigene Usenet-Engine plus Torrent; zusätzlich externe Clients anbindbar (Annahme: viele Self-Hoster nutzen Torrents und vorhandene Clients, nicht belegt) |
| Hosts (D11, D24, D28, Gate H) | Intel Mac mini, HA-Pi, Apple-Silicon-Mac | Docker für Linux amd64 und arm64 als Hauptweg, macOS-arm64-App mit eingebautem Server, HA-Add-on optional; Daniels Geräte sind nur Testmatrix |
| Windows | außerhalb des Symaira-Scopes | Nur über Docker (WSL); native Builds wären eine Änderung der Symaira-Plattformregel |
| Fernzugriff (D15, R26) | Cloudflare Tunnel mit Access, Tailscale | Eigene Domain mit TLS-Reverse-Proxy oder Tailscale, dokumentiert; ein Relay wie bei Plex wäre ein gehosteter, kostenpflichtiger Dienst (später, eigene Entscheidung) |
| Einrichtung | nicht geplant | Einrichtungsassistent im Web, Bonjour-Erkennung im LAN, Kopplung per Code oder QR, Deutsch und Englisch |
| Effizienz (Q02) | 8-GiB-Host | Mindestausstattung festlegen und messen (S4) |

## 2. App Store: was geht und was kollidiert

| Thema | Befund | Typ | Quelle |
|---|---|---|---|
| Clients für eigene Medienserver | Plex, Infuse und Swiftfin sind im deutschen App Store, kostenlos | Beobachtung | iTunes Lookup 2026-11-09 |
| Verwaltungs-Apps für Arr-Dienste | Ruddarr (Radarr und Sonarr) ist im App Store, letzte Version 2026-11-03 | Beobachtung | [32], iTunes Lookup |
| Guideline 5.2.3 | Apps sollen kein illegales Filesharing erleichtern und keine Medien aus Drittquellen ohne Erlaubnis laden | Regel | [14] |
| Guideline 5.2.2 | Wer Inhalte eines Drittdienstes nutzt oder anzeigt, braucht die Erlaubnis laut dessen Nutzungsbedingungen | Regel | [14] |
| Automatischer Netflix-Verlauf | Watch-Planung hält fest, dass die deutschen Netflix-Bedingungen automatisierten Zugriff untersagen | Beobachtung | [I8], [I9] |
| Folgerung Verlauf | Der automatische Abruf mit Anbieter-Sitzung ist im App-Store-Build ein hohes Ablehnungs- und Sperrrisiko | Inferenz | 5.2.2 |
| Folgerung Erwerb | Indexer- und Download-Verwaltung in der App erhöht das 5.2.3-Risiko; Ruddarr zeigt, dass Verwaltungs-Apps nicht grundsätzlich abgelehnt werden | Inferenz | [14], [32] |
| Prüfung durch Apple | App Review verlangt ein Demo-Konto oder einen voll funktionsfähigen Demo-Modus und laufende Backend-Dienste | Regel | [14] |
| Folgerung Demo | Ein öffentlich erreichbarer Demo-Server mit rechtlich freien Inhalten (zum Beispiel offene Filme unter CC-BY) ist nötig; Betrieb und Kosten sind eine eigene Entscheidung | Inferenz | [14] |

## 3. Was dadurch zusätzlich entschieden werden muss

| Thema | Grund |
|---|---|
| FFmpeg-Lizenz (RK9) | Bei öffentlicher Verteilung Pflicht: LGPL-Build ohne GPL-Teile oder GPL-Pflichten für Images erfüllen |
| TMDB (D14) | Kostenlos nur nicht kommerziell mit Namensnennung [16]; kostenlose Open-Source-App vermutlich abgedeckt, ein kostenpflichtiges Angebot nicht |
| Indexer-Definitionen | Keine mitgelieferten Listen von Indexern oder Tracker-Seiten; Nutzer tragen eigene Quellen ein (5.2.3, Reputation) |
| Produktvertrag und Strategie | Öffentliches Symaira-Produkt mit App-Store-App; Kern Apache-2.0, gehosteter Mehrwert (Relay, Demo) nur über private Pro-Repos [I17] |

## 4. Was bleibt

ADR 0001 bis 0006 bleiben inhaltlich gültig; ADR 0005 (Anbieterverlauf auf dem Gerät) hängt an der Entscheidung zum Streaming-Verlauf. Spike-Ergebnisse S1a, S1b und S6 bleiben gültig; S1a und S6 gelten dann als Daniels Testbetrieb, nicht als Produktgrundlage. Die Reihenfolge Server und Web vor Apple-Apps (D31) passt weiterhin.

## 5. Vorgehen

1. Entscheidungen dieser Analyse (G2 erneut).
2. Produktbrief v0.2: Zielgruppe, Anforderungen generisch, Muss neu schneiden.
3. Architektur v0.2: nur betroffene Abschnitte (Kontext, Einrichtung, Import- und Download-Adapter, Verteilung, Fernzugriff), Block-Abstimmung G4 erneut für die Änderungen.
4. Roadmap v0.2 mit App-Store-Voraussetzungen.
