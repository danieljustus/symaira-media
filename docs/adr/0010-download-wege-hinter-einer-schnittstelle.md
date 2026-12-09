# ADR 0010: Eingebaute Engines und externe Clients hinter einer Download-Schnittstelle

- Status: angenommen (2026-11-09, Daniel, G4 erneut D43)
- Bezug: R02, R03, R34, R41, Q06, RK3, RK4; D36

## Kontext

D36 verlangt eingebaute Usenet- und Torrent-Engines und zusätzlich die Anbindung vorhandener Clients (SABnzbd, NZBGet, qBittorrent). Für Torrent steht librqbit unter Apache-2.0 bereit [39]. Der Import muss für alle Wege denselben Prüfweg gehen (Pflichtsprache, Codec, atomarer Import).

## Entscheidungstreiber

- Ein Prüf- und Importweg, egal woher die Datei kommt
- Externe Clients als Ausweg, falls eine eigene Engine nicht reift (RK3)
- Adapter austauschbar (Q06)

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Gemeinsame Schnittstelle `DownloadWeg` mit Implementierungen intern und extern | ein Importweg, Reihenfolge der Umsetzung frei | Schnittstelle muss beide Welten abdecken (Teilfortschritt, Seed-Zustand) |
| Getrennte Pfade je Art | einfach je Pfad | doppelter Prüfweg, Fehlerquelle |

## Entscheidung

Eine Schnittstelle mit Operationen übergeben, Status, abbrechen, fertiger Pfad und Seed-Ende. Implementierungen: eingebaute Usenet-Engine, eingebaute Torrent-Engine (librqbit), SABnzbd, NZBGet, qBittorrent. `acquisition.import` kennt nur die Schnittstelle. Torrent ist bis zur ausdrücklichen Aktivierung durch den Betreiber aus.

## Konsequenzen

- Positiv: Reihenfolge der Umsetzung kann externe Clients vor eigene Engines stellen und RK4 entlasten
- Negativ: Vertragstests für fünf Implementierungen
- Folgearbeit: Spike S3 (Usenet) und neuer Spike zu librqbit vor M2

## Prüfung

Falsch, wenn die Schnittstelle für eine Implementierung Sonderfälle im Import erzwingt; dann Schnittstelle schärfen, nicht den Import verzweigen.
