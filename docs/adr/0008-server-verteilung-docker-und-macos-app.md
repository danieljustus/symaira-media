# ADR 0008: Server als Docker-Image und als macOS-Server-App außerhalb des App Store

- Status: angenommen (2026-11-09, Daniel, G4 erneut D43)
- Bezug: R24, R39, Q07, Q10; D37

## Kontext

Der Server soll für jeden laufen: Docker unter Linux als Hauptweg, dazu eine macOS-App mit eingebautem Server; Windows nur über Docker (D37). Der Server öffnet Netzwerkports, liest und schreibt frei gewählte Medienordner, startet ffmpeg als Kindprozess und lädt aus dem Internet. Eine Mac-App-Store-App muss in der App Sandbox laufen (Apple-Vorgabe; im Detail für diesen Server nicht geprüft, Annahme).

## Entscheidungstreiber

- Einfache Einrichtung für Linux- und Mac-Nutzer
- Ein Server-Binary, keine Sonderzweige
- Keine Sandbox-Konflikte mit Ordnerzugriff, Ports und Kindprozessen

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Docker-Image plus macOS-Server-App mit Developer ID außerhalb des App Store | volle Freiheit, notarisiert | eigener Update-Weg |
| macOS-Server im Mac App Store | Auffindbarkeit | Sandbox-Konflikte (Annahme), Review-Risiko 5.2.3 |
| Nur Docker, auch auf dem Mac | ein Weg | Docker Desktop oder OrbStack nötig, keine VideoToolbox im Container |

## Entscheidung

Docker-Image für Linux amd64 und arm64 aus derselben Quelle; macOS-Server-App als dünne SwiftUI-Hülle um das eingebettete `symmedia`-Binary, signiert mit Developer ID, notarisiert, als Download. Der Mac App Store bekommt nur die Client-App (ADR 0007). Ein HA-Add-on bleibt optional.

## Konsequenzen

- Positiv: VideoToolbox für Transcode auf dem Mac; keine Sandbox-Kämpfe
- Negativ: Update-Mechanismus für die Server-App selbst bauen (AppKit UpdateCheck oder CoreKit `update`)
- Folgearbeit: Image-Build in CI mit LGPL-FFmpeg; Notarisierung im Release-Prozess

## Prüfung

Falsch, wenn eine sandboxfähige Server-App im Mac App Store machbar wäre und Nutzer das deutlich bevorzugen; neu prüfen vor der öffentlichen Beta.
