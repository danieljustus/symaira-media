# Spike S2: Transcoding und Host-Grenzen

> Status: abgeschlossen 2026-11-09 · Freigabe: D54 · Ergebnis: teilweise

## Ergebnis zuerst

Der Apple M4 Pro schafft mit VideoToolbox einen H.264-Stream deutlich schneller als Echtzeit. Das Abbruchkriterium für Apple Silicon wurde bei den getesteten Ausschnitten nicht erreicht. Auf dem M4 waren vier H.264-Eingangsströme gleichzeitig über Echtzeit, beim fünften fiel der langsamste auf 0,82x. Auf dem Intel Mac mini waren drei gleichzeitig über Echtzeit und vier nicht. Im Linux-arm64-Container blieben zwölf OpenH264-Prozesse über Echtzeit; die Grenze oberhalb davon ist offen. Die gemessenen Grenzen sind kurze Momentaufnahmen, keine Zusicherung für andere Inhalte oder Dauerlast.

| Host und Pfad | Eingang | Median Echtzeitfaktor | Gleichzeitige Videoströme |
|---|---|---:|---:|
| M4 Pro, h264_videotoolbox | H.264, 1920x1080, 50 fps | 4,58x | 4; 5 verfehlt |
| M4 Pro, h264_videotoolbox | HEVC, 1920x804, 24 fps | 8,66x | nicht separat geprüft |
| M4 Pro, Audio AAC, Video Copy | AC-3 5.1 | 26,19x | nicht geprüft |
| Intel i5-8500B, h264_videotoolbox | H.264, 1920x1080, 50 fps | 3,29x | 3; 4 verfehlt |
| Intel i5-8500B, h264_videotoolbox | HEVC, 1920x804, 24 fps | 6,06x | nicht separat geprüft |
| Intel i5-8500B, libopenh264 | H.264, 1920x1080, 50 fps | 2,38x | nicht geprüft |
| Intel i5-8500B, Audio AAC, Video Copy | AC-3 5.1 | 26,57x | nicht geprüft |
| Linux arm64 auf M4 Pro, libopenh264 | H.264, 1920x1080, 50 fps | 3,00x | mindestens 12; obere Grenze offen |
| Linux arm64 auf M4 Pro, libopenh264 | HEVC, 1920x804, 24 fps | 5,08x | nicht separat geprüft |
| Linux arm64 auf M4 Pro, Audio AAC, Video Copy | AC-3 5.1 | 45,18x | nicht geprüft |

## Vorgehen

Echte S1-HLS-Renditions wurden lokal per Stream Copy zu 60-Sekunden-MKV-Ausschnitten zusammengeführt. Video stammt aus t4 H.264 und t3 HEVC; die AC-3-5.1-Spur stammt für beide unabhängig aus t1, ist also nicht der Originalton des Videos. `ffprobe`-Ausgaben und SHA-256 liegen in den Rohdaten. HEVC hat tatsächlich nur 804 Zeilen; beim Video-Test wird es ohne Erhalt des Seitenverhältnisses auf 1920x1080 skaliert. Das ist ein Lasttest, keine korrekte Bildausgabe. Der H.264-Test liefert die echte 1080p-Messung.

`bench.py` führt 60 s mit H.264-Ziel, 8 Mbit/s Video, AAC-Stereo 192 kbit/s und Null-Muxer aus. Der Audiopfad kopiert Video statt es zu dekodieren und transkodiert AC-3 nach AAC. Die jeweiligen Kommandos stehen vollständig in den JSON-Dateien. Einzelmessungen: drei Läufe, Median aus 60 s geteilt durch monotone Prozess-Wallzeit einschließlich Start und bei Docker einschließlich Containerstart. FFmpeg `-benchmark` und abschließendes `speed=` sind zusätzlich pro Lauf gespeichert; sie können wegen der anderen Zeitbasis abweichen. Parallellast: jeweils ein Durchlauf pro N, gewertet wird die langsamste Wallzeit. Das ist eine Stichprobe, keine statistisch abgesicherte Kapazität. Die Grenze für Video wurde anhand des H.264-Eingangs bestimmt, nicht durch Hochrechnung aus Einzelmessungen.

Der M4-Lauf verwendet Homebrew FFmpeg 9.0.2 mit GPL-Konfiguration. Nur der Apple-Encoder VideoToolbox wurde gemessen, kein libx264. Dies ist ein Anhaltspunkt für denselben Apple-Encoder mit LGPL-FFmpeg, aber kein gemessener LGPL-Build und kein Lizenznachweis für dieses Homebrew-Binary. Mac mini: macOS 15.8.1, i5-8500B, temporär Evermeet FFmpeg 9.0.2, ebenfalls GPL-konfiguriert. VideoToolbox und die BSD-lizenzierte OpenH264-Implementierung sind einzeln als Pfade relevant, das konkrete Binary selbst darf nicht ausgeliefert werden. Das Intel-System liegt außerdem außerhalb des vorgesehenen macOS-Produktscopes. Es wurden keine GPL-Encoder als Produktpfade gemessen.

Linux: OrbStack auf demselben M4 Pro, linux/arm64, vorhandenes Image ubuntu:24.04, Image-ID `sha256:fe81560990fae86dc4743202b2cb4d3df98d0bcf949173cecef15ce1127ef852`. FFmpeg-Build N-128560-g967f0ffb10 vom 2026-11-07: [BtbN LGPL linuxarm64](https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-11-07-12-47/ffmpeg-N-128560-g967f0ffb10-linuxarm64-lgpl.tar.xz), Archiv-SHA-256 `0c4f2eaddb1cd228a25b74cee6e88bda43ebf64d5e65149e295a6726ad5f2f1f`. `-encoders` bestätigt libopenh264; libx264 und libx265 sind in der Konfiguration deaktiviert. Der Build ist trotz statisch eingebundener Bibliotheken ein dynamisches ELF mit glibc-Interpreter; Alpine konnte ihn nicht starten, Ubuntu funktionierte. Keine fremden Images wurden heruntergeladen oder erzeugt. Messungen auf dem M4 und in OrbStack fanden nacheinander statt; auf dem separat genutzten Mac mini liefen währenddessen andere Dienste.

Der Intel-Download [Evermeet 9.0.2](https://evermeet.cx/ffmpeg/ffmpeg-9.0.2.zip) hat Archiv-SHA-256 `4acc0be580f9b2788029eb7bd4d645ff87968911b0a62aeeb3940d42d54558d5`, Binary-SHA-256 `a45b462cf91ed89148ae218c4577e30896485d7a6792c3673bcf5f823fa01b63`. Die vollständigen Build-Konfigurationen und Encoderlisten stehen in den Rohdaten. Das temporäre Intel-Verzeichnis wurde entfernt.

## Host-Grenzen für den Server

Diese Defaults sind bewusst niedriger als die kurzen Videostichproben und überschreibbar. Audio-Parallelität wurde nicht gemessen: 1 ist eine Annahme, kein gemessenes Maximum. Gemischte Video- und Audiolast wurde nicht getestet. Die Grenzen müssen sichtbar sein und bei Überlast zurückweisen oder warten. Remux zuerst und Audiokonvertierung als separater Pfad bleiben gemäß ADR 0002 vorrangig.

| Hostklasse | Video gleichzeitig | Audio gleichzeitig | Bevorzugter Encoder |
|---|---:|---:|---|
| macos-apple-silicon, M4 Pro beobachtet | 3 | 1 | h264_videotoolbox |
| macos-intel-experimental, i5-8500B beobachtet | 2 | 1 | h264_videotoolbox |
| linux-arm64-container-software, OrbStack auf M4 Pro beobachtet | 2 | 1 | libopenh264 |
| unknown, ungemessene Annahme | 1 | 1 | libopenh264, sofern verfügbar |

Die Klassen sind nicht für beliebige schwächere Apple- oder ARM-Geräte kalibriert. Insbesondere ist der Linux-Wert kein Raspberry-Pi-Wert. Ein Stream im unbekannten Fallback ist eine Zulassungsgrenze, keine Echtzeitgarantie. Produktionszuordnung nach Hardwarefähigkeit prüfen. Die maschinenlesbaren Werte stehen in `limits.json`.

## Grenzen

VAAPI und QSV unter Linux wurden nicht gemessen: kein verfügbarer nativer Intel-Linux-Host und keine GPU-Passthrough-Messung in OrbStack. Der HA-Pi war per nichtinteraktivem SSH wegen fehlgeschlagener Authentisierung nicht erreichbar. Linux-amd64 wurde nicht emuliert und bleibt offen. Die Linux-Parallelreihe wurde nach 12 Prozessen ohne Unterschreiten von 1,0x beendet, um die Last zu begrenzen; ein Maximum ist nicht belegt. Audio-Parallelität, HEVC-Parallelität, Langzeitlast, Bildqualität, variable Quellkomplexität und HDR-Tonemapping wurden nicht gemessen. Die gemischten Audio- und Videorenditions erlauben keine Prüfung der Synchronität. Eventuelle Last anderer Dienste und thermischer Zustand sind nicht kontrolliert.

## Rohdaten

Nicht im Repository: `Symaira_Dev/Repos/_planning/symaira-media/research/spikes/s2/out/`. Dort liegen unveränderte FFmpeg-Logs, pro Lauf JSON mit Argumenten und Zeitmessungen, Probe- und Build-Daten und Prüfsummen. Die Intel-JSON-Dateien enthalten die ursprünglichen entfernten temporären Logpfade; Kopien der Logs liegen im selben `intel/`-Verzeichnis. `docker-ffmpeg.sh` verwendet ein vorhandenes Ubuntu-Image, `--rm` und `--network none`. Für Wiederholung `FFMPEG_BINARY` und `S2_INPUT_DIR` absolut setzen und `python3 -I research/spikes/s2/bench.py --help` aufrufen. Docker-Container der Messung und Intel-Temporärverzeichnisse wurden entfernt.
