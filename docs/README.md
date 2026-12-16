# Planung: Symaira Media

> Spur: B Symaira-Produkt · Stand: 2026-11-12 · Status: Planung abgeschlossen (G5, D53); M1, M2a, M2b und M3 lokal umgesetzt, „Einfach und Erweitert“ (D76) lokal umgesetzt

## Ergebnis zuerst

Symaira Media ist eine selbst gehostete Medienplattform für jeden Haushalt (D33): Arr-Stapel, Downloader und Plex bzw. Jellyfin in einem Rust-Server (Docker unter Linux oder macOS-Server-App), Verwaltung samt Konten und Einladungen für Gäste im Web, Wiedergabe in einer App aus dem offiziellen App Store für iPhone, iPad, Mac und Apple TV, Mensch-Agent-Zusammenarbeit über CLI und MCP. Symaira Watch geht darin auf (D03, Produktvertrag PB-2026-09-09 Revision 5). Daniels Haushalt ist erster Testbetrieb.

## Status

| Phase | Dokument | Status |
|---|---|---|
| 0 Aufnahme | 00-idee (nicht im öffentlichen Repo) | ✅ |
| 1 Recherche | 01-recherche (nicht im öffentlichen Repo), [Quellen](../research/SOURCES.md) | ✅ freigegeben |
| 2 Produktbrief | [02-produktbrief](02-produktbrief.md) v0.3, Änderungen [02a](02a-aenderung-universelles-produkt.md), [02b](02b-aenderung-benutzerverwaltung.md) | ✅ freigegeben (D38, D53) |
| 3 Lösungsoptionen | [03-loesungsoptionen](03-loesungsoptionen.md) | ✅ freigegeben (D17) |
| 4 Architektur | [04-architektur](04-architektur.md) v0.3, [04a](04a-daten-und-vertraege.md), [ADR 0001 bis 0012](adr/) | ✅ freigegeben (D43, D53) |
| 5 Validierung und Roadmap | [05-validierung-und-roadmap](05-validierung-und-roadmap.md) v0.2 | ✅ freigegeben (D53) |
| 6 Übergabe | diese Datei, Repo, GitHub-Milestones und Spike-Issues | ✅ 2026-11-09 (D55, D56) |
| App-Bedienung | Skizzen [001](skizzen/001-app-navigation/index.html), [002](skizzen/002-werk-suche-bereiche/index.html); D58 bis D71 | ✅ Grundsätze entschieden (2026-11-09) |
| Spikes | [research/spikes/](../research/spikes/) | S1 ⏳ macOS 7 von 7, Apple TV 4K auf echtem Gerät ✅ (G-S1, 2026-11-14) · S2 bis S9 ✅ · S10 Beta-Prüfung bestanden 2026-11-12 |
| Umsetzung | Pläne [M1](plans/2026-11-09-m1-server-und-web.md), [M2a](plans/2026-11-09-m2a-erwerb.md), [M2b](plans/2026-11-10-m2b-eigene-engines.md), [M3](plans/2026-11-10-m3-macos.md), [Einfach und Erweitert](plans/2026-11-12-einfach-und-erweitert.md), [M4](plans/2026-11-12-m4-iphone-ipad.md), [Stufe 2](plans/2026-11-13-stufe2-buecher-hoerbuecher.md), [M5](plans/2026-11-13-m5-apple-tv.md), [Downloads auf Geräte](plans/2026-11-20-downloads-auf-geraete.md), [Medienbereiche](plans/2026-12-04-medienbereiche.md), [Sofort schauen](plans/2026-12-12-sofort-schauen.md), [Jetzt schauen](plans/2026-12-16-jetzt-schauen.md), [Buch zu Hörbuch](plans/2026-12-12-buch-zu-hoerbuch.md) (Plan, offen) | MVP-Roadmap M1 bis M5 und Stufe 2 ✅ lokal geprüft, Apps intern in TestFlight (macOS, iOS, Selbstbau, tvOS), keine Einreichung (D81); Validierung durch Personen offen |

Entscheidungen D01 bis D95: [entscheidungen.md](entscheidungen.md). Haushaltsbezogene Planung (Idee, Recherche, Vorversionen, Spikes S1, S6, S7) und Spike-Rohdaten liegen außerhalb des Repos (D55, D97).

## Offene Fragen

1. Preisfrage (D38)
2. Anbieterrolle für App Store, Impressum und Datenschutzerklärung
3. Sichtbarkeit des Repos zum ersten Release (öffentlich unter Apache-2.0 vorgesehen)

## Nächste Aktion

Validierung durch Personen nach [05](05-validierung-und-roadmap.md) Abschnitt 4 (G-M1 bis G-M5, Sichtprüfung Ton-Bild-Versatz auf dem Apple TV), danach Entscheidung über Einreichung und ersten Release (D56, D81).
