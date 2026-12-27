# ADR 0002: Wiedergabe als Direktdatei oder HLS-fMP4, Remux vor Transcode, FFmpeg als Prozess

- Status: angenommen (2026-11-09, Daniel, G4 D23)
- Bezug: R09, R10, R12, Q03, RK1, RK2

## Kontext

Apple-Geräte spielen HLS mit AVPlayer. Laut Apples HLS Authoring Specification muss HEVC in HLS als fMP4 vorliegen, H.264 als fMP4 oder MPEG-TS; `hvc1` und `avc1` sind zu bevorzugen; AC-3 und E-AC-3 sind unterstützt; Untertitel als WebVTT oder IMSC1; VOD-Playlists brauchen `EXT-X-PLAYLIST-TYPE:VOD`; I-Frame-Playlists sind für Spulen Pflicht [36]. Der Anteil von MKV-Dateien und inkompatiblen Tonformaten in einer typischen Bibliothek ist unbekannt; Spike S1 misst ihn. Auf Pi und Intel-Container ist Hardware-Transcoding unklar (RK2). FFmpeg ist LGPL bzw. GPL je Build [13].

## Entscheidungstreiber

- Kein Video-Transcode für Apple-taugliche Codecs (Q03)
- Geringe CPU-Last auf schwachen Hosts
- Apache-2.0 sauber halten

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Direktdatei, sonst HLS-fMP4 per Remux, Transcode nur als Ausnahme | wenig CPU, beste Qualität | Keyframe-genaue Segmentierung ist anspruchsvoll (RK1) |
| Immer transkodieren auf HLS | einfache Segmentierung | CPU-Last, Qualitätsverlust, Pi ungeeignet |
| MPV im Client (MPVKit) | spielt MKV direkt | von Daniel abgelehnt (D19); LGPL/GPL-Bauthemen im App Store |
| FFmpeg als Bibliothek einbinden | kein Prozessstart | Lizenzbindung, schwierige Builds für drei Ziele |

## Entscheidung

Der Server entscheidet je Wiedergabe gegen die gemeldeten Gerätefähigkeiten: Direktdatei mit Byte-Ranges für kompatible MP4 und MOV; sonst HLS-VOD mit fMP4-Segmenten per Kopie (Remux) aus einem einmal erzeugten Keyframe-Index; nur Audio transkodieren, wenn nur der Ton inkompatibel ist (zum Beispiel DTS oder TrueHD); Video-Transcode als Ausnahme mit sichtbarem Grund. Bildbasierte Untertitel (PGS) erzwingen Einbrennen und damit Video-Transcode; Textuntertitel gehen als WebVTT. FFmpeg und ffprobe laufen als separate Prozesse. Der Web-Player nutzt natives HLS in Safari und hls.js sonst (D18).

## Konsequenzen

- Positiv: wenig Last, Wiedergabegrund ist Datensatz (Plex-Muster [I2])
- Negativ: Seeking, Ton-Synchronität und HDR/Dolby Vision sind eigenes Risiko
- Folgearbeit: Spike S1 und S2; Entscheidungstabelle als Test mit echten ffprobe-Ausgaben
- Nachtrag 2026-11-09 aus Spike S1b: Der Server erzeugt Master- und Medien-Playlists selbst (CODECS, VIDEO-RANGE, Spitzen-BANDWIDTH aus Video und Ton). Mit der ffmpeg-Playlist starten 4K-HDR-Streams in AVPlayer nicht (CoreMediaErrorDomain -1292); siehe Spike S1 (nicht im öffentlichen Repo)

## Prüfung

Falsch, wenn Spike S1 auf Apple TV mit echten Dateien Spulfehler, Ton-Versatz oder Abbrüche zeigt, die sich nicht durch Segmentierung beheben lassen. Dann neue Entscheidung zu Player oder Ausweichclient vorlegen (D17).

## Nachtrag 2026-11-09 (D40)

FFmpeg wird als LGPL-Build ohne GPL-Teile verteilt. Damit fehlen libx264 und libx265; Video-Transcode nutzt Hardware-Encoder (VideoToolbox auf macOS, VAAPI oder QSV unter Linux), sonst einen LGPL-tauglichen Software-Encoder mit geringerer Qualität. Das stärkt Remux zuerst und die Codec-Regel R37.

## Nachtrag 2026-12-27 (D131, D132)

- **Ton:** „Nur Audio transkodieren“ heißt nicht mehr Stereo-AAC. Zu Hause wird aus DTS, TrueHD und PCM verlustfreies FLAC mit allen Kanälen, wenn das Gerät sie ausgeben kann, sonst Dolby Digital Plus 5.1.
- **Ein Durchlauf je Abschnitt:** ffmpeg steigt in Matroska nur an Schlüsselbildern des Index ein. Der Ton eines Abschnitts beginnt kurz davor, deshalb las ein zweiter Eingang ab dem Schlüsselbild davor. Jetzt sucht der Server den letzten Cluster 0,6 s vor dem Abschnitt, schreibt ffmpeg Kopf und Cluster in die Standardeingabe und lässt es die Bilder bis zum ersten eigenen verwerfen. Das liest höchstens etwa 1 s Film zu viel und gibt jedem Bild die Zeit aus der Quelle. Misslingt es vor den ersten Bildern, schneidet ffmpeg wie vorher selbst.
- **Prüfung:** `segments_are_the_film` setzt einen HEVC-Film mit offenen, tief verketteten Gruppen aus einzeln geschnittenen Abschnitten zusammen und vergleicht Inhalt und Zeit jedes Bildes und Tonpakets mit der Quelle.
