# ADR 0005: Anbieterverlauf wird auf dem iPhone geholt; Server erhält nur Einträge

- Status: angenommen (2026-11-09, Daniel, G4 D23); präzisiert durch D35 und D42 (2026-11-09)
- Bezug: R15, R16, Q08, RK7; D03

## Kontext

Symaira Watch holt den Verlauf von Netflix, Prime Video, Crunchyroll und MUBI direkt vom iPhone mit der Sitzung aus dem WebKit-Speicher des Geräts; Symaira sieht und speichert keine Anbieter-Passwörter [I9]. Die Watch-Planung hält fest, dass die deutschen Netflix-Bedingungen automatisierten Zugriff untersagen und Builds deshalb privat bleiben [I8]. Die alte Watch-Zielarchitektur sah einen Server-Sync in TypeScript vor; D02 ersetzt die Technikbasis.

## Entscheidungstreiber

- Keine Anbieter-Sitzungen auf dem Server (Q08)
- Vorhandenen, getesteten Watch-Code weiter nutzen
- Server als eine Wahrheit für den gemeinsamen Verlauf (R16)

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Abruf auf dem iPhone, Upload normalisierter Einträge | keine Sitzung verlässt das Gerät, Watch-Code bleibt | Abruf nur, wenn das iPhone entsperrt ist |
| Abruf auf dem Server mit übertragener Sitzung | läuft ohne iPhone | Sitzungen auf dem Server, höheres Risiko, widerspricht Q08 |
| Nur manueller CSV-Import | rechtlich einfacher | widerspricht R15 |

## Entscheidung

Die iOS-App übernimmt die Anbieter-Connectoren aus Watch. Sie sendet je Profil nur normalisierte Einträge (Anbieter, Anbieter-Titel-ID, Titel, Zeitpunkt) an `POST /api/v1/history/imports`. Der Server ordnet zu und markiert Unsicheres als ungeklärt. Anbieterwechsel des Profils oder abgelaufener Login werden gemeldet, nichts wird still importiert.

## Konsequenzen

- Positiv: Q08 erfüllt, Watch geht ohne Neuentwicklung auf
- Negativ: Aktualität hängt am iPhone; App Store bleibt bis zur Rechteklärung ausgeschlossen
- Folgearbeit: WatchCore aus `symaira-watch` in das neue Repo übernehmen; Zuordnungslogik serverseitig in Rust. Das Repo ist seit 2026-11-12 entfernt (D77); Quelle ist das Git-Bundle in `Symaira_Dev/recovery/symaira-watch/`, der Netflix-CSV-Import liegt dort nur auf Branch `hermes-subagent/subagent-sa-0-cc3fc281`

## Prüfung

Falsch, wenn Daniel Verlauf ohne iPhone braucht oder wenn Anbieter die Abrufe sperren. Neu prüfen vor jeder öffentlichen Version (R33).

## Nachtrag 2026-11-09 (D35, D42, ADR 0007)

Der automatische Abruf steckt nur in der Selbstbau-Variante der App (Quellcode, interne TestFlight-Verteilung für Daniels Haushalt). Die App im App Store enthält ihn nicht. Datei-Exporte der Anbieter als erlaubter Weg folgen nach dem MVP (D41).
