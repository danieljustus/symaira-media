# ADR 0001: Ein Rust-Binary `symmedia` mit axum, tokio und SQLite über CoreKit

- Status: angenommen (2026-11-09, Daniel, G4 D23)
- Bezug: R19, R24, R25, Q02, Q07; D02, D20

## Kontext

Der Server muss auf HA-Pi (aarch64, 8 GiB), Intel Mac mini (Linux-Container) und Apple-Silicon-Mac laufen (D11) und neben anderen Diensten sparsam bleiben (Q02). Symaira-Werkzeuge sind CLI plus MCP stdio auf CoreKit (D02, D20). SymDesk betreibt bereits `symdesk serve` als axum-Server mit dauerhafter Warteschlange, Bearer-Token und HA-Add-on für aarch64 und amd64 [I18].

## Entscheidungstreiber

- Ein Container, ein HA-Add-on, ein Binary für alle Rollen
- CoreKit-Verträge für CLI, MCP, Config, Log, SQLite wiederverwenden
- Ein Haushalt, ein Schreiber: kein verteiltes System nötig

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Ein Binary, Module im Prozess | einfacher Betrieb, ein Image, SymDesk-Muster | Absturz trifft alles; Disziplin bei Modulgrenzen nötig |
| Mehrere Dienste (Erwerb, Server, Downloader) | Ausfälle isoliert | mehr Betrieb, Netzverträge zwischen eigenen Teilen, mehr RAM |
| PostgreSQL statt SQLite | Mehrbenutzer-Schreibzugriff | zusätzlicher Dienst auf dem Pi, kein CoreKit-Vertrag |

## Entscheidung

Ein Binary `symmedia` mit den Rollen `serve`, Client-CLI, `mcp`, `backup`, `restore`, `migrate`. Laufzeit tokio, HTTP axum, Datenbank SQLite im WAL-Modus über `symaira-core-sqlite`. Medienwerkzeuge (ffmpeg, ffprobe) als Kindprozesse mit begrenztem Pool. Reine Domänenlogik in einer IO-freien Crate.

## Konsequenzen

- Positiv: ein Artefakt für drei Host-Arten; Agenten- und Admin-Zugang aus demselben Code
- Negativ: Speicherfehler oder Panik in einem Modul beendet den Server; Gegenmittel: Prozessaufsicht (launchd, Container-Neustart) und keine `unsafe`-Eigenimplementierungen
- Folgearbeit: Crate-Schnitt festlegen (Domäne, Usenet, Medien, Server); CI für drei Ziele

## Prüfung

Falsch, wenn Spike S4 im Leerlauf deutlich über 150 MiB RAM misst oder wenn ein Modul (zum Beispiel Usenet) den Server wiederholt blockiert. Neu prüfen nach Stufe 1.
