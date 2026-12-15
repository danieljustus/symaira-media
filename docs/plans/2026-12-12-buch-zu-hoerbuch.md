# Buch zu Hörbuch: Vorlesen mit Symaira Soundworks

> **Für Hermes:** Planungsauftrag vom 2026-12-12 (Issue #2, D57, offener Punkt R56). Dieses Dokument plant nur und ändert keinen Code. Bei der Umsetzung: Phasen der Reihe nach, Tests zuerst, ein Commit je Phase, `make check` und `make apple-check` vor jedem Commit, Abnahme mit echtem Binary und echtem `symsound`. Alles in diesem Dokument ist auf dem Stand der Repositories vom 2026-12-12.

**Ziel:** Ein eigenes, DRM-freies E-Book wird mit einer Stimme aus Symaira Soundworks zu einem Hörbuch, das als Hörbuch-Format desselben Werks erscheint (D64) und mit dem vorhandenen Hörbuch-Player läuft, wie jedes gekaufte Hörbuch. Alles bleibt lokal: die Sprachsynthese auf dem Rechner, der das Buch gehört, die Wiedergabe über den eigenen Server. Kein Konto, kein Dienst, keine laufenden Kosten.

**Architektur:** Der Server ruft `symsound` als eigenen Prozess auf, so wie er FFmpeg für Video aufruft. Er baut aus dem EPUB je Kapitel einen Skriptabschnitt, startet das Rendern als Job, liest dessen JSON-Zeilen als Fortschritt und legt die fertige M4B in die Hörbuchbibliothek, wo sie als Format des vorhandenen Werks einsortiert wird. Ohne `symsound` oder ohne Apple silicon meldet der Server die Fähigkeit als nicht verfügbar und die Oberfläche erklärt es, statt zu scheitern.

**Tech Stack:** Rust (axum, rusqlite, tokio, kein neues Crate), SwiftUI mit SymairaAppKit, vorhandene Tests (`make check`, `make apple-check`). `symsound` ab 0.4 als externes Werkzeug; FFmpeg für Kapitelmarken bringt es selbst mit.

**Leitplanken:** Das Produkt betreibt kein eigenes Modell (`docs/02-produktbrief.md`:52); Modelle und Stimmen gehören Symaira Soundworks. Kein GPL- oder AGPL-Code, `deny.toml` bleibt unverändert. Nur DRM-freie Bücher, keine Umgehung von Kopierschutz (R35). Bibliotheksfilter in jeder Abfrage (ADR 0011), jede neue Route in `access::ROUTES`, Gerätetoken nur für die feste Liste. Keine Quellen, Indexer oder Inhalte werden mitgeliefert.

---

## 1 Anlass

Issue #2: „Idee: Ein E-Book aus der eigenen Bibliothek per Sprachsynthese in ein Hörbuch umwandeln, das dann wie jedes Hörbuch abgespielt wird.“ Offen genannt sind Sprachsynthese lokal ohne laufende Kosten, Lizenzen von Modellen und Stimmen, nur DRM-freie eigene Bücher, die Rechtslage der Privatkopie sowie Rechenaufwand je Host, Kapitel und Fortschritt und das Ausgabeformat. D57 hat die Funktion vorgemerkt und die Planung auf später gelegt; Stufe 2 hat sie ausdrücklich ausgelassen (`docs/plans/2026-11-13-stufe2-buecher-hoerbuecher.md`, Abnahmetabelle, Zeile „Buch in Hörbuch umwandeln (R56)“). R56 steht in `docs/02-produktbrief.md`:139 weiter auf „Später (Stufe 2)“.

Die Richtung des Auftraggebers vom 2026-12-12:

> „prüfen wie man das am besten mit symaira soundworks umsetzen kann. und wie am besten in der GUI darstellen. ist ja alles lokal. sowohl die tonverarbeitung als auch die nutzung des hörbuches. soll einfach eine bessere vorlesefunktion sein nur halt mit soundworks als hörbuch erstellt“

Damit ist die Rollenverteilung klar und deckt sich mit der Selbstbeschreibung von Soundworks: „It makes sound; it does not play or collect it (that is Symaira Media)“ (`symaira-soundworks/README.md`:11-12).

## 2 Was heute da ist

**Werk mit Formaten (D64).** Ein Werk ist ein `title` der Art `book`; jede Datei trägt ihr Format `ebook` oder `audiobook` (`crates/symmedia-domain/src/books.rs`:11-33). `book_works::formats` fasst die Dateien eines Werks zu Formatkarten zusammen, mit Kapiteln, Dauer und Fortschritt (`crates/symmedia/src/book_works.rs`:496-556); die Titelseite bekommt sie als `formats` (`crates/symmedia/src/catalog_api.rs`:123-134). Ein E-Book und ein Hörbuch desselben Buchs werden ohne Netz zu einem Werk gruppiert, über Titel und ersten Autor (`crates/symmedia/src/book_works.rs`:1-10).

**EPUB ist schon gelesen.** `books::open_epub` liest Paketdokument, Spine und Inhaltsverzeichnis, DRM wird erkannt und die Datei dann nicht geöffnet (`crates/symmedia/src/books.rs`:59-61, 592-731); `reading.rs` liefert je Dokument eine Lesesitzung mit Token (`crates/symmedia/src/reading.rs`:470-545). Kapiteltexte einzeln aus dem Archiv zu holen ist damit vorhanden; eine reine Textfassung je Kapitel fehlt noch.

**Hörbücher werden gespielt.** Der Player läuft in Web (`crates/symmedia/web/listen.js`) und App (`AudiobookPlayerView` in `apple/Sources/MediaApp/BookViews.swift`:199-341) über alle Dateien eines Formats, mit Kapiteln, Tempo und Fortschritt je Profil. Kapitelmarken liest der Scan über `ffprobe -show_chapters` (`crates/symmedia/src/books.rs`:397-407). „Ab Kapitel n weiter“ zwischen den Formaten leitet `reading::offers` ab (D65, `crates/symmedia/src/reading.rs`:349-410).

**Hintergrundarbeit ist da.** `job` ist eine dauerhafte Warteschlange mit Art, Schlüssel, Nutzlast, Lease und Ergebnis (`crates/symmedia/src/jobs.rs`:1-11, `crates/symmedia/migrations/0012_jobs.sql`:4-19), vier gleichzeitige Abnehmer (`crates/symmedia/src/jobs.rs`:25). Eine Spalte für Fortschritt hat die Tabelle nicht. Ereignisse gehen über einen Broadcast an die Oberflächen (`crates/symmedia/src/status.rs`:29, `crates/symmedia/src/server.rs`:43).

**Schreibaktionen.** Jede Mutation ist ein `command` mit Art, Begründung und Nutzlast; Menschen mit dem passenden Recht führen direkt aus, Agentenschlüssel schlagen nur vor (ADR 0003). `remove` zeigt das Muster: `POST /api/v1/titles/{key}/remove` zeichnet den Befehl auf und führt ihn in derselben Anfrage aus (`crates/symmedia/src/remove.rs`:1-11), die Freigaberechte stehen in `decide_right` (`crates/symmedia/src/commands.rs`:153-162). Eine Datei in die Bibliothek zu legen geht heute über `POST /api/v1/books`, das nur EPUB und PDF annimmt (`crates/symmedia/src/book_upload.rs`:2-4, 57) und `request.book` verlangt (`crates/symmedia/src/access.rs`:159-165). Ordnerüberwachung und Scan nehmen neue Dateien im Bibliotheksordner ohne Knopfdruck auf (`crates/symmedia/src/watch.rs`:1-4).

**Rechte.** `Permission` kennt `request.book`, `library.edit` und `library.delete` (`crates/symmedia-domain/src/permissions.rs`:10-29). Kinderprofile sehen nur, was die Altersfreigabe erlaubt (R14, ADR 0011); die Freigabe hängt am Werk, ein erzeugtes Hörbuch erbt sie damit automatisch.

**Plattform.** Der Server läuft als Container für Linux amd64 und arm64 oder als notarisiertes macOS-Programm für arm64 (`docs/04-architektur.md`:32). Die Testmatrix nennt einen Intel-Mac, auf dem der Server im Container läuft (`docs/04-architektur.md`:198). FFmpeg läuft als eigener Prozess, nie als Bibliothek (`docs/04-architektur.md`:38, `deny.toml`:1). Die Client-App kommt aus dem App Store und läuft auf dem Mac in der Sandbox (`apple/project.yml`:40-41).

## 3 Was Symaira Soundworks kann

| Frage | Antwort | Beleg |
|---|---|---|
| Schnittstelle | Eine Kommandozeile `symsound`; jedes Kommando gibt mit `--json` JSON aus, das Rendern eine Zeile je Ereignis. Die App benutzt genau diese Kommandos, eine HTTP-Schnittstelle gibt es nicht | `symaira-soundworks/README.md`:116-140 |
| Dokument zu Skript | `symsound import` liest txt, md, html, docx, rtf, odt, **epub** und pdf und schreibt ein Skript mit `#`-Überschriften als Kapitel | `README.md`:125, `crates/symsound-core/src/import.rs`:358-430, 651-657 |
| Skriptformat | Markdown mit Kopf (Titel, Autor, Sprache, Stimme, Sprecher, Lexikon) und Marken für Pausen, Betonung, Richtung, Kapitel und Szenenwechsel | `README.md`:84-114, `crates/symsound-core/src/script.rs`:282-309 |
| Sprachen | Nur `de` und `en`; jede andere Sprache wird im Kopf abgewiesen | `crates/symsound-core/src/script.rs`:497-501 |
| Ausgabe | M4A, **M4B**, MP3, WAV; eine Datei mit Kapitelmarken oder eine je Kapitel, Bitrate 96 kbit/s (192 mit `--acx`), Loudness-Ziel optional | `README.md`:134, `crates/symsound/src/main.rs`:129-152 |
| Kapitelmarken | FFmpeg schreibt sie aus einer `FFMETADATA1`-Datei, Zeitbasis ein Sample bei 48 kHz | `crates/symsound-core/src/export.rs`:313-353 |
| Tags | `title`, `album` (Werktitel), `artist` (Autor), `album_artist` und `composer` (Sprecher, nur wenn gesetzt) | `export.rs`:313-317 |
| Fortschritt | `{"event":"start","segments":…,"to_synthesise":…,"chapters":…}`, dann je Clip `{"event":"clip","done":…,"of":…,"seconds":…,"synth_ms":…,"status":…}`, je Kapitel `{"event":"chapter","index":…,"title":…,"seconds":…}` | `crates/symsound-core/src/render.rs`:397-442, `crates/symsound/src/main.rs`:865-940 |
| Umfang begrenzen | `render --chapters 1,3-5` und `--limit n`; `--no-export` rendert nur | `crates/symsound/src/main.rs`:173-194 |
| Unterbrechen und fortsetzen | Jeder Satz ist ein Clip, benannt nach einem Hash aus Stimme, Sprache, Text, Anweisung und Take; ein zweiter Lauf spricht nur, was fehlt. Ein Abbruch kostet nur Rechenzeit | `docs/adr/0002-clips-by-content-hash.md`, `README.md`:80-82 |
| Vorabschätzung | `check --json` nennt Kapitel, Segmente, Zeichen, Sprache und was schon gerendert ist | `crates/symsound/src/main.rs`:1019-1041 |
| Stimmen | Bibliothek auf dem Rechner (`~/.config/symsound/voices`), `voice list`, `voice design` (Vorschau etwa 21 s), `voice add --ref`, `voice export`/`import` als `.symvoice` | `README.md`:203-228 |
| Modell und Lizenz | VoxCPM2 auf MLX, Apache-2.0 (geerbt von OpenBMB/VoxCPM), etwa 4,6 GB; Zuhörer und Aligner zusätzlich etwa 2,2 GB | `README.md`:15-17, 49-50; Modellkarte `aufklarer/VoxCPM2-MLX-bf16` und `OpenBMB/VoxCPM` (Apache-2.0) |
| Plattform | „macOS on Apple silicon for now“; der Modellprozess ist ein Swift-Programm mit MLX und deklariert nur macOS 15 | `README.md`:24, `docs/adr/0001-rust-core-swift-model-worker.md`, `engine/Package.swift`:13 |
| Linux | Nur der Rust-Teil wird auf Linux geprüft; ohne den Swift-Modellprozess gibt es keine Synthese | `README.md`:326-330 |
| FFmpeg | Wird für Kapitelmarken, MP3 und M4B gebraucht, als eigener Prozess; ohne FFmpeg nur M4A und WAV | `README.md`:39, `crates/symsound-core/src/export.rs`:504-514 |
| Rechenzeit (gemessen) | 232 Sätze, 16,7 min Audio, 41 min mit Gegenhören auf einem M4 Pro; Projektion 22 h für 7.400 Sätze; etwa 1,7 s Rechenzeit je Sekunde Audio, solange kein Speicherdruck entsteht | `docs/research.md`:71-86 |

Nicht belegt und darum offen: die Lizenzen der Zuhörer und des Aligners (im Repository nicht genannt, `doctor.rs`:95-127 nennt nur die Modellkennungen), und ob ein mit `symsound` erzeugtes M4B von `ffprobe -show_chapters` so gelesen wird, wie der Medien-Scan es erwartet. Das zweite ist in Phase 1 zu messen, nicht anzunehmen.

## 4 Randbedingungen, die die Lösung bestimmen

1. **Kein Modell im Produkt.** `docs/02-produktbrief.md`:52 nennt eigenen Modellbetrieb als Nicht-Ziel. Der Server darf also kein Modell laden. Er darf das Produkt aufrufen, dem das Modell gehört, so wie er FFmpeg aufruft (D40, `docs/04-architektur.md`:38).
2. **Produkte importieren einander nicht.** `docs/product-boundaries.md`:79: „Separate products do not import each other's implementation“. Ein Aufruf der dokumentierten Kommandozeile ist zulässig, ein Linken der Crates nicht. `product-boundaries.md`:127 verlangt außerdem, dass eine fehlende Fähigkeit sichtbar ausfällt, statt still zu brechen.
3. **Der Container kann nicht synthetisieren.** Im Container läuft Linux (`docs/04-architektur.md`:32), `symsound` braucht macOS auf Apple silicon (`README.md`:24). Auch ein Apple-silicon-Mac mit Docker hilft also nicht; nur die native macOS-Server-App kann es.
4. **Die Client-App darf nicht.** Die Mac-App läuft in der Sandbox (`apple/project.yml`:40-41) und kommt aus dem App Store. Ein mitgeliefertes oder heruntergeladenes fremdes Programm aufzurufen ist damit kein Weg.
5. **Lizenz und Recht.** VoxCPM2 ist Apache-2.0 und damit mit `deny.toml` verträglich; es wird ohnehin nicht gelinkt. Nur DRM-freie Bücher, keine Umgehung (R35); der Scan erkennt DRM schon und öffnet solche Dateien nicht (`books.rs`:59-61).
6. **Ein Haushalt, ein Server.** Ein Server kann klein und ohne Apple silicon sein. Die Fähigkeit hängt deshalb am Host, nicht am Produkt.

## 5 Varianten

| Variante | Wie | Vorteile | Nachteile |
|---|---|---|---|
| **A: Server ruft `symsound`** | Job auf dem Serverhost startet `symsound render --json`, liest die Ereignisse, importiert die M4B | ein Ort für alles, Fortschritt und Abbruch in der vorhandenen Oberfläche, Ergebnis sofort im Werk, kein zweiter Bedienschritt | nur auf macOS arm64 mit installiertem Soundworks; auf dem Intel-Container nicht verfügbar |
| **B: Client-App ruft `symsound`** | die Media-App startet den Prozess auf dem Gerät | würde auch bei schwachem Server Rechenlast verteilen | App Store und Sandbox verbieten es (`project.yml`:40-41, Guideline 2.5.2); auf iPhone und iPad ohnehin unmöglich |
| **B2: Soundworks-App rendert, Datei kommt in die Bibliothek** | Nutzer importiert das EPUB in Soundworks, rendert, exportiert M4B, legt sie ab | funktioniert heute ohne eine Zeile Integration, auch auf jedem Server | zwei Programme, kein Fortschritt in Media, Datei muss von Hand ankommen |
| **C: Erzeugter Ordner wird wie jede Datei importiert** | die M4B landet unter `Autor/Titel/` in der Hörbuchbibliothek, Scan und Gruppierung übernehmen | nutzt den vorhandenen Weg, keine Sonderbehandlung im Scan | allein keine Oberfläche und kein Fortschritt |
| **D: eigener Renderdienst auf einem zweiten Mac** | Media schickt Kapitel an einen Dienst, der `symsound` spricht | würde Intel-Server mit Apple-silicon-Mac verbinden | Soundworks hat keine HTTP-Schnittstelle (`README.md`:140); ein neuer Dienst in einem zweiten Produkt, großer Schritt |

**Empfehlung:** A als Funktion, C als gemeinsame letzte Stufe, B2 als dokumentierter Ausweg für Hosts ohne Apple silicon. B entfällt. D wird nicht gebaut, aber als späterer Weg notiert, falls Soundworks je eine Dienstschnittstelle bekommt.

## 6 Ablauf der Empfehlung

1. **Prüfen.** Der Server sucht `symsound` (Einstellung `symsound_path`, sonst `PATH`, sonst der Ort in der App-Hülle) und ruft `symsound doctor --json` und `symsound version`. Erst wenn beides antwortet, gilt die Fähigkeit als vorhanden. Ergebnis und Grund werden gespeichert und angezeigt.
2. **Skript bauen.** Aus dem EPUB entsteht im Arbeitsordner ein Skript: Kopf mit `title`, `author`, `language`, `voice`; je Kapitel eine `#`-Überschrift mit dem Titel aus dem Inhaltsverzeichnis und darunter die Absätze. Kapitel der obersten Ebene (`level` 0), Dokumente ohne Text (Umschlag, Impressum, Register, Anmerkungen) fallen weg. **Kein `narrator:` im Kopf**, weil Soundworks daraus `album_artist` macht (`export.rs`:313-317) und der Medien-Scan `album_artist` vor `artist` als Autor liest (`books.rs`:382-385); das Hörbuch bekäme sonst den Sprecher als Autor.
3. **Rendern.** Job der Art `audiobook`, ein Kapitel je Aufruf (`render --chapters n --no-export`, danach ein `export -o …m4b`), damit Fortschritt je Kapitel sichtbar ist und ein Abbruch nur das laufende Kapitel kostet. Ein Platz für dieses Rendern, nicht vier: der Modellprozess braucht etwa 7 GB Speicher.
4. **Importieren.** Die M4B wird unter `Autor/Titel/` in die Hörbuchbibliothek gelegt, der Scan liest sie, und die Datei bekommt die Kennung des Werks aus dem Auftrag, wie der Wunsch-Import es schon macht. Kein Verlass auf die Gruppierung über Tags.
5. **Melden.** Ein Ereignis `render` geht über den vorhandenen Broadcast an Web und App; der Fortschritt steht in einer eigenen Tabelle, nicht im `job`.

## 7 Daten und Verträge

Neue Tabelle `audiobook_render` (Migration nach `0056`):

| Spalte | Inhalt |
|---|---|
| `id`, `title_id`, `source_file_id` | Auftrag, Werk, E-Book-Datei |
| `voice`, `language` | Stimme und Sprache aus dem Kopf des Skripts |
| `state` | `queued`, `rendering`, `importing`, `done`, `failed`, `cancelled` |
| `chapters_total`, `chapters_done`, `segments_total`, `segments_done`, `seconds_done` | Fortschritt, aus den JSON-Zeilen fortgeschrieben |
| `output_file_id`, `error`, `created_by`, `created_at`, `updated_at` | Ergebnis und Herkunft |

Routen (alle `library.edit`, alle in `access::ROUTES`):

| Route | Zweck |
|---|---|
| `GET /api/v1/titles/{key}/audiobook` | Fähigkeit des Hosts, Stimmen, letzter und laufender Auftrag des Werks |
| `POST /api/v1/titles/{key}/audiobook` | Auftrag starten (Stimme, ab Kapitel) |
| `DELETE /api/v1/audiobook/{key}` | abbrechen; die Clips bleiben, ein neuer Auftrag macht weiter |

Der Start ist ein Befehl der Art `convert` (`decide_right` → `library.edit`): eine Person mit dem Recht führt ihn in derselben Anfrage aus, ein Agentenschlüssel kann ihn nur vorschlagen. Das ist dasselbe Muster wie `remove` (`remove.rs`:1-11).

Agentenwerkzeug `propose_convert` erst in Phase 7, nicht in der ersten Ausbaustufe.

## 8 GUI

**Ort.** Werkseite, Karte des E-Book-Formats. Der Knopf steht dort, wo heute „Lesen“ und „Laden“ stehen (`apple/Sources/MediaApp/BookViews.swift`:31-74, `crates/symmedia/src/web/books.rs`:41-107), als sekundärer Knopf „Hörbuch erzeugen“. Er erscheint nur, wenn alle fünf Bedingungen gelten: Fähigkeit vorhanden, kein Hörbuch-Format am Werk, Datei ohne DRM, Sprache `de` oder `en`, Konto mit `library.edit`.

**Blatt.** Ein kleines Blatt mit drei Zeilen: Stimme (Liste der Stimmen des Hosts, Standard vorausgewählt), Sprache (aus dem EPUB, fest), Umfang (ganzes Buch, auf Wunsch „ab Kapitel …“). Darunter eine Schätzung: Dauer und Rechenzeit, aus `check --json` und dem gemessenen Tempo. Ein Knopf „Erzeugen“, ein Knopf „Abbrechen“.

**Während des Renderns.** Ein Abschnitt „In Arbeit“ über den Formatkarten: Kapitel 3 von 12, Balken, Prozent, „noch etwa 6 Stunden“, Knopf „Abbrechen“ und der Hinweis, dass ein Abbruch die Arbeit nicht wegwirft. Nach einem Neustart des Servers läuft der Job weiter, weil die Clips auf der Platte liegen.

**Danach.** Das Hörbuch erscheint als zweite Formatkarte mit Kapiteln, Dauer und „Hören“, wie ein gekauftes. Eine Fußzeile nennt die Stimme und den Tag. Das Angebot „ab Kapitel n weiter“ zwischen Lesen und Hören gilt automatisch (D65).

**Einfach und erweitert (D76).** Der Knopf gehört in die einfache Ansicht, denn er ist die Funktion. Die Stimmenwahl liegt im Blatt, nicht in einer neuen Seite. Pfad zu `symsound`, Bitrate, Gegenhören an oder aus und das Aufräumen der Clips liegen hinter „Erweiterte Einstellungen“.

**Apple TV (D88, D95).** Nichts Neues. Bücher sind auf dem Apple TV ausgeblendet, weil dort kein Leser läuft (`apple/Sources/MediaApp/Areas.swift`:7-14, 38-46); das fertige Hörbuch erscheint im Bereich Hörbücher und läuft mit dem vorhandenen Player. Kein Knopf, keine Abweichung.

**Web.** Dieselbe Karte auf der Werkseite, serverseitig gerendert, Fortschritt alle zwei Sekunden nachgeladen. Die Verwaltung bekommt in der erweiterten Ansicht eine Zeile „Vorlesen: verfügbar/nicht verfügbar“ mit Grund.

**Zustände, die die Oberfläche erklären muss:** `symsound` fehlt; Host ist kein Apple-silicon-Mac; keine Stimme eingerichtet; EPUB mit Kopierschutz; Sprache nicht `de` oder `en`; zu wenig freier Platz; Auftrag abgebrochen; Auftrag fehlgeschlagen mit Grund aus der letzten JSON-Zeile. Jeder Zustand nennt den nächsten Schritt, keiner zeigt eine leere Seite.

## 9 Phasen

| Phase | Inhalt | Anforderungen | Abnahme | Stand |
|---|---|---|---|---|
| 1 Fähigkeit und Messung | `symsound` finden, `doctor --json` und `version` auswerten, Ergebnis cachen; ein echtes M4B aus einem Fixture-E-Book erzeugen und mit `ffprobe -show_chapters` gegen die Erwartung des Scans prüfen | R56, D57 | Test mit einem nachgebauten `symsound`-Skript (Muster wie beim nachgebauten `ffprobe`); Kapitelmarken und Tags des echten M4B dokumentiert | offen |
| 2 Skript aus EPUB | `books::chapter_text` (Absätze, keine Skripte, keine Navi, keine Fußnoten), Kapitel der obersten Ebene, Kopf ohne `narrator`, Sprachprüfung | R56 | Test mit `tests/fixtures/verwandlung.epub`: Kapitelzahl und -titel wie im Inhaltsverzeichnis, keine HTML-Reste, DRM und fremde Sprache abgewiesen | offen |
| 3 Auftrag und Job | Tabelle `audiobook_render`, Routen, Befehl `convert`, Jobart `audiobook` mit einem Platz, Kindprozess mit `--json`, Ereignisse lesen, abbrechen, wiederaufnehmen, Arbeitsordner aufräumen | ADR 0003, ADR 0004, R56 | Test mit aufgezeichneten JSON-Zeilen: Fortschritt je Kapitel, Abbruch lässt Clips liegen, zweiter Lauf spricht nur Fehlendes, ein toter Prozess ergibt `failed` mit Grund | offen |
| 4 Import und Werk | M4B nach `Autor/Titel/`, Scan, Kennung des Werks setzen, Kapitel und Dauer prüfen, Formatsichtbarkeit | D64, D65 | Test: aus einem E-Book-Werk wird ein Werk mit zwei Formaten, Fortschritt und Angebot funktionieren, Kinderprofil sieht es nur mit Freigabe | offen |
| 5 Web | Knopf, Blatt, Abschnitt „In Arbeit“, Fortschritt, Abbrechen, Zustände, Texte in beiden Sprachen | D76, R46 | Abnahme mit echtem Chrome und echtem Binary gegen einen Host mit `symsound` | offen |
| 6 App | dieselbe Karte und dasselbe Blatt in `BookFormatsSection`, Fortschritt über das Ereignis, Abbrechen, Hinweis auf die Stimme | D76, D88 | Simulator iPhone und iPad und Mac gegen echtes Binary; tvOS nur Sichtprüfung, dass das fertige Hörbuch spielt | offen |
| 7 Ausweg und Agenten | `POST /api/v1/books` nimmt auch M4B und MP3 in die Hörbuchbibliothek; Agentenwerkzeug `propose_convert` | D91, ADR 0003 | Test: eine von Hand erzeugte M4B kommt über die App in die Bibliothek und wird zum Format; ein Agentenvorschlag bleibt bis zur Freigabe liegen | teilweise: Hörbuch hinzufügen fertig (2026-12-15, `book_upload::http_tests::an_audiobook_becomes_a_format_of_the_work`, App mit M4B als Dokumenttyp); `propose_convert` offen |
| 8 Abnahme | Messung auf echter Hardware, Doku in `docs/installation.md` und in der Buch-Doku, Indexeintrag in `docs/README.md`, Gate in `docs/05-validierung-und-roadmap.md` | R56 | ein echtes Buch von Kapitel 1 bis zum Ende, gemessene Dauer, Wiedergabe in Web, App und Apple TV | offen |

## 10 Offene Fragen mit Empfehlung

1. **Eigenes Format „Vorlese-Hörbuch“ oder Hörbuch-Format?** D64 nennt das Vorlese-Hörbuch als drittes Format eines Werks. Empfehlung: in der ersten Ausbaustufe das vorhandene Format `audiobook`, weil Player, Angebot, Downloads und Apple TV daran hängen; die Herkunft steht in `audiobook_render`. Ein drittes Format später ist eine eigene Entscheidung mit Migration der CHECK-Bedingungen.
2. **Welche Stimme ohne Einrichtung?** Empfehlung: die erste Stimme der Bibliothek vorauswählen; gibt es keine, im Blatt „Stimme in Symaira Soundworks anlegen“ erklären und zusätzlich eine vorgeschlagene Erzählerstimme anbieten, die der Server einmalig mit `voice design` erzeugt (etwa 21 s, danach fest).
3. **Gegenhören (Prüfen durch Zuhören) an oder aus?** Es kostet Zeit, markiert aber falsch gesprochene Sätze. Empfehlung: für Kapitel 1 an, danach aus, und den Schalter in die erweiterten Einstellungen legen.
4. **Zahlen und Abkürzungen aussprechen.** `prepare --expand` braucht ein Sprachmodell und ist damit eigener Modellbetrieb, also Nicht-Ziel. Empfehlung: ohne `prepare` starten, Grenze in der Doku nennen, Lexikon-Einträge im Skriptkopf als spätere Erweiterung offen halten.
5. **Wo liegen die Clips?** Empfehlung: `<Datenverzeichnis>/vorlesen/<auftrag>/`, nie im Medienordner; nach erfolgreichem Import löschen, nach Abbruch sieben Tage behalten. 48 kHz, 16 Bit, mono ergeben etwa 346 MB je Stunde Audio.
6. **Mehrere Aufträge gleichzeitig.** Empfehlung: einer. Ein zweiter Auftrag wartet mit sichtbarem Hinweis.
7. **Was, wenn der Host wechselt?** Die Fähigkeit hängt am Host. Empfehlung: bei fehlender Fähigkeit den Ausweg B2 erklären und den Knopf „Datei hinzufügen“ anbieten (Phase 7).
8. **Darf ein Agent das anstoßen?** Empfehlung: vorschlagen ja, ausführen nein (ADR 0003); der Vorschlag nennt Werk, Stimme und geschätzten Aufwand.
9. **Wie heißt der Knopf?** Empfehlung: „Hörbuch erzeugen“, in beiden Sprachen „Create audiobook“, nicht „Vorlesen“, weil das Ergebnis ein Hörbuch ist.
10. **Reihenfolge zu anderen Vorhaben.** Empfehlung: nach der Validierung durch Personen und vor einer App-Store-Einreichung, weil die Funktion ein Alleinstellungsmerkmal ist und kein Prüfrisiko trägt (kein Netz, kein Konto, kein Kauf).

## 11 Rechtlicher Hinweis

Der Plan baut nur den technischen Weg. Was er technisch sicherstellt: nur Dateien ohne Kopierschutz (der Scan erkennt DRM und öffnet solche Bücher nicht), keine Umgehung von Kopierschutz (R35), kein Verlassen des Haushalts, keine Weitergabe und keine Veröffentlichung. Stimmen kommen aus der eigenen Bibliothek, also aus eigenen Aufnahmen oder aus beschriebenen Stimmen; beim Klonen einer fremden Stimme ist die Zustimmung Sache des Betreibers. Die rechtliche Bewertung der Privatkopie eigener, DRM-freier Bücher bleibt beim Betreiber; D57 hat sie ausdrücklich als offenen Punkt festgehalten, und dieses Dokument ersetzt keine Rechtsberatung.

## 12 Rechenaufwand und Kosten

Gemessen in Soundworks auf einem M4 Pro, andere Arbeit lief mit (`docs/research.md`:71-86):

| Größe | Wert |
|---|---|
| 232 Sätze, 16,7 min Audio | 41 min mit Gegenhören, 10,6 s je Satz |
| Verhältnis zur Länge | etwa das 2,5-fache der Audiolänge |
| Projektion 7.400 Sätze | etwa 22 h (Projektion, keine Messung) |
| Rechenzeit je Sekunde Audio | etwa 1,7 s, solange kein Speicherdruck entsteht |
| Speicher | etwa 7 GB für Stimme, Zuhörer und Aligner |
| Clips auf der Platte | etwa 346 MB je Stunde Audio |
| M4B bei 96 kbit/s | etwa 43 MB je Stunde, also etwa 432 MB für 10 h |

Damit liegt ein Hörbuch von 10 Stunden auf einem M4 Pro bei rund 25 Stunden Rechenzeit. Für M1, M2 und M3 ist nichts gemessen, für Intel-Macs und Linux-Container ist es nicht möglich. Laufende Kosten entstehen keine; Strom und Abnutzung sind nicht gemessen. Eine Cloud Variante wird nicht gebaut.

## 13 Nicht in diesem Plan

Mehrere Sprecher je Buch (Rollenverteilung über ein Sprachmodell), Musik und Geräusche unter dem Text, Cover für Bücher, eine Dienstschnittstelle in Soundworks für einen zweiten Renderhost, eine Warteschlange mit mehreren Aufträgen, Änderungen an Aufnahme- oder Lizenzfragen des Modells.
