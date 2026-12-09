# Spike S4: RAM des Servers im Leerlauf

> Status: ✅ abgeschlossen 2026-11-09 · Freigabe: D54 · Erfolg: unter 150 MiB nach 10 Minuten Leerlauf auf macOS und im Linux-Container

## Ergebnis zuerst

| Lauf | Titel / Dateien | Spitze | nach 10 min Leerlauf | Kriterium < 150 MiB |
|---|---|---:|---:|---|
| macOS arm64 (M4 Pro), Release-Binary | 308 / 2525 | 155 MiB RSS | 14,0 MiB RSS | ✅ |
| Linux arm64 Container, glibc ohne Einstellungen | 308 / 2525 | 191 MiB | 186,3 MiB | ❌ (unter Abbruch 300) |
| Linux arm64 Container, Image mit Einstellungen | 308 / 2525 | 149,5 MiB | **111,6 MiB** | ✅ |

**Ursache der Linux-Lücke:** glibc behält freigegebenen Speicher nach Scan und Zuordnung in den Arenen der Arbeitsthreads. macOS gibt ihn nach einigen Minuten zurück (RSS fällt von 155 auf 14 MiB, `vmmap` zeigt 23,4 MiB Physical Footprint kurz davor). Das Image setzt deshalb `MALLOC_ARENA_MAX=2`, `MALLOC_TRIM_THRESHOLD_=131072` und `MALLOC_MMAP_THRESHOLD_=131072` (Dockerfile). `unsafe` ist im Workspace verboten, `malloc_trim` aus dem Code schied deshalb aus.

**Nebenbefund, behoben:** Wikidata antwortet auf die Zuordnung von 2500 Dateien mit HTTP 429. Der Client brach dann nach 14 s ab und mit ihm der ganze Zuordnungslauf, unsichtbar im Standard-Log. Jetzt: `Retry-After`, längere Wartezeiten (bis etwa eine Minute plus Serverwunsch) und eine Warnung, wenn ein Lauf trotzdem stoppt (Commit 084ce1a). Im Schlusslauf wartete der Server viermal 11 bis 15 s und ordnete alles zu.

## Vorgehen

- `build_library.py` baut aus den 338 echten Ordnernamen der S7-Stichprobe (nicht im Repo) eine Bibliothek: Filme mit einer Datei, Serien mit zwei Staffeln zu je zehn Folgen. Jede Datei ist ein Symlink auf ein echtes Video, ffprobe läuft also wirklich (213 Filmdateien, 2500 Folgen).
- `measure.sh` (macOS) und `measure_docker.sh` (Container) legen den Eigentümer an, legen beide Bibliotheken an, scannen, warten bis die Zuordnung fertig ist und messen dann 20-mal im Abstand von 30 s. RSS kommt auf macOS aus `ps`, im Container aus `/proc/1/status` (`VmRSS`, Spitze `VmHWM`).
- Container: OrbStack auf demselben M4 Pro, `linux/arm64`, das Image aus dem Dockerfile mit LGPL-FFmpeg. Die Zuordnung fragt die echten Dienste TVmaze und Wikidata.

```sh
python3 -I research/spikes/s4/build_library.py <S7 sample.json> <video> <media-out>
research/spikes/s4/measure.sh <symmedia> <media-out> <out> 18496
DOCKER_ENV="-e SYMMEDIA_LOG_LEVEL=info" research/spikes/s4/measure_docker.sh symmedia:m1-arm64 linux/arm64 <media-out> <video-dir> <out> 18499
```

## Grenzen

- Ein Host (M4 Pro), Linux nur in der OrbStack-VM, kein amd64-Leerlauf gemessen. Das amd64-Image lief im Einrichtungstest auf einer frischen Debian-VM, aber ohne RSS-Messreihe.
- Die Spitze während des Scans hängt an der Bibliotheksgröße; 150 MiB im Leerlauf sind für diese Größe belegt, nicht für 50 000 Dateien.
- Zwischenläufe mit Einstellungen, die von Wikidata gedrosselt abbrachen (61, 117 und 251 Titel), sind nicht gewertet; ihre Werte (115 bis 122 MiB) passen zum Schlusslauf.

## Rohdaten

`_planning/symaira-media/research/spikes/s4/out/`: `macos/` (mit `vmmap-idle.txt`), `linux-arm64/` (ohne Einstellungen), `linux-arm64-final/` (Image mit Einstellungen und Retry-Fix, `proc-status.txt`, `server.log`), dazu die nicht gewerteten Zwischenläufe `linux-arm64-tuned/`, `linux-arm64-image/`, `linux-arm64-image2/`.
