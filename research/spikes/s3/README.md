# Spike S3: Eigene Usenet-Kette mit vorhandenen Crates

> Status: abgeschlossen 2026-11-10 · Freigabe: D72 · Ergebnis: **Erfolg**, Abbruchkriterium nicht erreicht · offen: Lizenzentscheidung für das RAR-Entpacken

## Ergebnis zuerst

Eine eigene Kette aus NZB, NNTP mit 8 Verbindungen, yEnc mit CRC-Prüfung, PAR2-Prüfung und -Reparatur und RAR-Entpacken liefert bei drei guten Releases die Originaldateien **bitgleich** und erkennt das defekte Release, ohne etwas zu entpacken. PAR2 übernimmt `par2-rs` 0.11.1 (Apache-2.0, reines Rust). Sein Ergebnis bestätigt par2cmdline unabhängig. Fürs RAR-Entpacken tragen zwei Wege alle Fälle: `unrar-rs` 0.16.1 (reines Rust, im Prozess) und das offizielle 7-Zip 26.06 als eigener Prozess. Beide stehen unter der unRAR-Lizenzklausel; welcher Weg ins Produkt kommt, entscheidet Daniel (unten).

## Vorgehen

- Testinhalte selbst erzeugt (R35, `make_fixtures.py`): ffmpeg-Testbild mit Rauschen (H.264, 8 Mbit/s, Ton `ger` und `eng`), dazu NFO und SRT. RAR mit rarlabs eigenem `rar` im Container (7.23, für RAR4 6.24, weil RAR 7 kein RAR4 mehr schreibt), PAR2 mit par2cmdline. Beide Werkzeuge erzeugen nur Testdaten und kommen nie ins Produkt.
- Jede Datei als yEnc-Artikel (768000 Byte je Teil, 128 Zeichen je Zeile) mit NZB, ausgeliefert vom eigenen NNTP-Testserver `tests/contract/nntpserver.py`. Schäden auf Artikelebene, nur in RAR-Bänden: fehlende Artikel (430) oder ein verfälschtes Byte (CRC-Fehler).
- Wegwerfprogramm `engine/` (nicht im Produkt-Workspace) und `run.py`: jedes Release mit jedem Entpack-Weg. Erwartung vorab in `truth.json` (SHA-256 aller Originale und aller geposteten Dateien).
- Rohdaten außerhalb des Repos in `_planning/symaira-media/research/spikes/s3/out/` (D55): 4 Releases, 233 Artikel, 164 MB.

| Release | Aufbau | Schaden | Erwartung |
|---|---|---|---|
| Alpha | RAR5 ohne Kompression, 5 Bände à 10 MB, PAR2 10 % | keiner | geprüft, bitgleich |
| Bravo | RAR4 ohne Kompression, alte Namen `.rar`, `.r00` bis `.r03`, PAR2 10 % | 3 Artikel fehlen | repariert, bitgleich |
| Charlie | RAR5 komprimiert (`-m3`), MKV, NFO, SRT über 4 Bände, PAR2 8 % | 1 Byte verfälscht | repariert, bitgleich |
| Delta | RAR5 ohne Kompression, PAR2 2 % | 20 Artikel fehlen | als nicht reparierbar erkannt, nichts entpackt |

## Ergebnis je Entpack-Weg

| Weg | Lizenz | Alpha | Bravo | Charlie | Delta |
|---|---|---|---|---|---|
| `unrar-rs` 0.16.1, im Prozess | Apache-2.0 plus unRAR-Klausel | ✅ bitgleich | ✅ bitgleich | ✅ bitgleich | ✅ erkannt |
| 7-Zip 26.06 (offizieller Build), eigener Prozess | LGPL-2.1 plus unRAR-Klausel für den RAR-Code | ✅ | ✅ | ✅ | ✅ |
| `rar` 0.4.0, im Prozess | MIT | ✅ | ❌ `InvalidArchiveBlock` (RAR4) | ❌ `InvalidEnd` (Kompression) | ✅ |
| 7-Zip 26.06 aus Homebrew | LGPL-2.1, ohne RAR-Codec gebaut | ✅ | ✅ | ❌ „Unsupported Method“ | ✅ |

PAR2 (`par2-rs`) in allen Läufen gleich: Alpha `Verified`; Bravo und Charlie `Repaired`, danach jeder Band bitgleich zur geposteten Datei; Delta `Insufficient` mit 20 fehlenden Artikeln. Gegencheck mit par2cmdline 1.4.0 auf denselben Ordnern: Bravo und Charlie „All files are correct“, Delta „You need 901 more recovery blocks“.

Geschwindigkeit auf dem MacBook (M4 Pro, Loopback, Python-Testserver als Engpass): 350 bis 490 MB/s für Download und yEnc-Dekodierung mit 8 Verbindungen, PAR2-Prüfung eines 54-MB-Satzes 0,03 s, Reparatur 0,05 bis 0,13 s, Entpacken 0,12 bis 0,2 s. Das liegt weit über einem echten Usenet-Zugang (typisch höchstens 50 Verbindungen); RK3 „langsam“ trifft nicht zu. Gemessen ist nur die Kette, nicht TLS.

## Befunde

1. **Die unRAR-Klausel ist nicht zu umgehen.** Jede vollständige RAR-Dekompression stammt vom unRAR-Quellcode ab (unrar-rs ausdrücklich, 7-Zip für seinen RAR-Teil). Die Klausel verbietet nur, damit einen RAR-kompatiblen Packer zu bauen; Benutzung und Weitergabe sind frei, der Lizenztext muss mitgeliefert werden. Ohne sie bleibt nur RAR5 ohne Kompression (`rar`-Crate), und RAR4 fehlt ganz.
2. **`cargo deny` sieht die Klausel nicht.** `unrar-rs` deklariert `license-file`; das Werkzeug erkennt den Text als Apache-2.0 und meldet „licenses ok“. Wer sich auf `make deny` verlässt, übersieht sie. Wird `unrar-rs` genutzt, gehört eine ausdrückliche Ausnahme samt Begründung in `deny.toml` und der Lizenztext in die Auslieferung.
3. **Reife.** `par2-rs` und `unrar-rs` stammen vom selben kleinen Projekt (scryer-media/rarpar, 4 Sterne, letzte Version vom 09.11.2026). `par2-rs` steht seit 0.10.11 unter Apache-2.0, vorher GPL-3.0, und ist laut eigener Angabe eine unabhängige Implementierung, „heavily informed by“ par2cmdline-turbo (GPL). Gegenmittel: Versionen fest pinnen, Vertragstests gegen par2cmdline und rarlabs `unrar` als Referenz, externe Clients bleiben als Ausweg (R41).
4. **Homebrews 7-Zip kann kein komprimiertes RAR.** Wer den 7-Zip-Weg nimmt, muss den offiziellen Build ausliefern (Docker: `7zz` aus `7z2606-linux-arm64/x64`, macOS: `7z2606-mac`).
5. **Bedienfehler im Spike, kein Bibliotheksfehler:** `unrar-rs` muss mit allen Bänden geöffnet werden (`open_volumes`), sonst fehlen Dateien, die erst in einem späteren Band beginnen. `par2-rs` lässt den beschädigten Band als `*.1` liegen; das Produkt räumt ihn nach erfolgreicher Reparatur weg.
6. Der NNTP-Testserver nahm nur 5 wartende Verbindungen an (`request_queue_size`); macOS setzte die übrigen zurück. Auf 128 erhöht, das hilft auch SABnzbd und NZBGet in den Vertragstests.
7. **Nachtrag 2026-11-10 (M2b Phase 4):** `make_fixtures.py` maskierte `"` im NZB-Betreff nicht (`escape` ohne Zusatzzuordnung), die NZBs waren kein gültiges XML. Das Wegwerfprogramm las Namen aus yEnc und merkte nichts. Generator korrigiert, die NZBs in `out/nzb/` nachträglich maskiert, Originale in `out/nzb-invalid-xml/`. Artikel, Bände und Ergebnisse dieses Spikes ändert das nicht.

## Empfehlung

- **PAR2:** `par2-rs` (Apache-2.0), fest gepinnt, mit Vertragstest gegen par2cmdline. Eine eigene PAR2-Implementierung lohnt nicht, solange diese hält.
- **RAR:** Vorschlag `unrar-rs` im Prozess: keine weitere Binärdatei in Image und macOS-App, Entpacken direkt aus den eintreffenden Bänden möglich (`by_index_via`), reines Rust. Voraussetzung: Daniel nimmt die unRAR-Klausel als ausdrückliche Ausnahme an (neue Entscheidung, Eintrag in `deny.toml`, Lizenztext in der Auslieferung). Ausweg ohne Codeänderung am Rest: 7-Zip als eigener Prozess wie FFmpeg (D40).
- **NNTP, yEnc, NZB:** eigener, kleiner Code (in diesem Spike rund 150 Zeilen) auf `quick-xml` und `crc32fast`; TLS über `rustls`, das der Server schon mitbringt. Die Crates `yenc` (2020) und `nntp` (2017) sind veraltet und bringen nichts, was den eigenen Code ersetzt.

## Nachstellen

```sh
OUT=…/_planning/symaira-media/research/spikes/s3/out
python3 -I make_fixtures.py "$OUT"                       # braucht Docker, ffmpeg, par2
(cd engine && dev-external cargo build --release)
S3_7ZZ="$OUT/tools/7zip/mac/7zz" python3 -I run.py "$OUT" <target>/release/s3-engine 8
```
