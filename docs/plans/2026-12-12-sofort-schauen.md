# Sofort schauen: Filme aus dem Usenet abspielen, während sie laden (D99, D100)

Stand 2026-12-12. Auftrag: Einen Film nicht erst ganz laden müssen, sondern nach höchstens etwa einer Minute losschauen, wie bei NzbDav, aber im eigenen Rust-Server.

## Ergebnis

| Was | Wie |
|---|---|
| Auslöser | keiner: jeder Filmwunsch, den die eingebaute Usenet-Engine lädt, wird abspielbar, sobald der Anfang da ist |
| Bibliothek | eine vorläufige Datei am späteren Zielpfad mit der Titel-ID des Wunsches; Apps und Web zeigen den Film wie jeden anderen |
| Wiedergabe | HLS und Direktdatei wie gehabt; ffmpeg und ffprobe lesen über einen Leser nur auf `127.0.0.1` |
| Engine | lädt zuerst das erste Stück jeder Datei, dann bevorzugt ab der Stelle, die der Leser gerade braucht |
| Lücken | ein Artikel, den kein Server hat, liest sich als Nullen; die fertige Datei repariert PAR2 |
| Import | übernimmt die vorläufige Datei am selben Pfad (gleiche ID), Fortschritt bleibt |

## Technik

1. `rar_layout.rs`: Kopfleser für RAR4 und RAR5. Aus den ersten 64 KiB jedes Bandes folgt, wo die Bytes des einen gespeicherten Inhalts liegen. Prüfsumme je Kopf; komprimiert, verschlüsselt, mehrere Inhalte oder Bände in falscher Folge werden abgelehnt.
2. `usenet_engine.rs`: Lage jedes fertigen Artikels in seiner Datei (Anfang, Länge) wird gespeichert (`usenet_part`). Neue Leseschnittstelle: wartet auf die Artikel eines Bereichs und zieht sie vor (Fokus), meldet Lücken.
3. `usenet_stream.rs`: Quelle eines Downloads (Einzeldatei oder RAR-Inhalt) als Datei mit `read_at`, Leser mit `Read + Seek`, kleiner HTTP-Dienst auf `127.0.0.1` mit Zufallsgeheimnis für ffmpeg und ffprobe, Vorbereitung (Anfang laden, ffprobe, Cues, Regeln wie beim Import) und Anlage der vorläufigen Datei.
4. `media_file.stream_download_id`: markiert die vorläufige Datei. Der Ordnerscan übergeht sie, der Import und der Scan übernehmen sie per Upsert, ein gescheiterter oder abgebrochener Download entfernt sie.
5. `playback.rs`: Quelle `stream_download_id` statt Pfad: ffmpeg bekommt die Leser-URL, Cues kommen über den Leser, die Direktdatei streamt aus dem Leser.

## Prüfung

- Unit-Tests: RAR4 und RAR5 mit mehreren Bänden gegen unrar-rs als Referenz, Ablehnungsfälle; Engine liest einen Bereich vor dem Rest und meldet Lücken; Ende-zu-Ende mit Test-NNTP-Server und dem Matroska-Testfilm: vorläufige Datei, HLS-Segment mit echtem ffmpeg, Import übernimmt die Datei.
- Echt: ein freier Film (zum Beispiel Sintel, CC BY) als RAR-Set über den eigenen News-Server, Zeit bis zum ersten Bild messen.

## Grenzen

- Nur Filme, nur Matroska mit Cues (MP4 bräuchte einen eigenen `stss`-Leser), nur die eingebaute Usenet-Engine.
- RAR4-Sets mit verschleierten Namen werden nicht erkannt (die Folge der Bände käme erst aus PAR2); RAR5 ordnet nach der Bandnummer im Kopf.
- Ein Artikel, den kein Server hat, zeigt einen kurzen Bildfehler; PAR2 repariert erst die fertige Datei.
- Springt man weit nach vorn, wartet der Player, bis die Engine dort ist; die Geschwindigkeit begrenzt die Leitung zum News-Server.
- Zwischen dem Löschen der Bände nach dem Entpacken und dem Import liest der Leser aus offenen Dateihandles weiter; der Speicher ist so lange doppelt belegt.
