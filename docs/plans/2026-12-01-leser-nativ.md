# Leser wie Apple Bücher und Kindle (D91)

Stand 2026-12-01. Auftrag im Chat vom 2026-12-01: „den E-Book-Reader optimieren, er soll sich wirklich nativ und intuitiv, schnell und clean anfühlen, ähnlich wie Apple Bücher und/oder Kindle; Bücher (PDF, EPUB) am MacBook einfach öffnen und lesen und dann nahtlos am iPhone weiterlesen; mit Markierungen und Notizen.“

## Ergebnis

| Was | Wie |
|---|---|
| Blättern | EPUB in Seiten statt Endlos-Scrollen (CSS-Spalten), Tippen links/rechts, Wischen, Trackpad, Pfeiltasten und Leertaste; auf breiten Mac-Fenstern zwei Seiten nebeneinander; Kapitelwechsel ohne Bruch (am Kapitelende geht es auf Seite 1 des nächsten, rückwärts auf die letzte des vorigen); „Scrollen“ als Einstellung |
| Ruhige Seite | Leiste nur bei Bedarf: Tippen in die Mitte blendet sie ein und aus (iPhone, iPad); unten dezent Seite im Kapitel, beim Einblenden Schieberegler über das ganze Buch |
| Darstellung (Aa) | Thema (Automatisch, Hell, Sepia, Dunkel), Schrift (Original, New York, Georgia, Iowan, San Francisco), Größe (bestehender Schlüssel `media_reader_font`), Zeilenabstand, Blocksatz, Blättern oder Scrollen; gilt sofort, die Stelle bleibt |
| Markieren und Notizen | Text auswählen: im nativen Menü „Markieren“ (fünf Farben) und „Notiz“; Tippen auf eine Markierung: Farbe, Notiz, Kopieren, Entfernen; Lesezeichen je Seite; Liste „Inhalt, Lesezeichen, Notizen“ mit Sprung und Teilen als Text; EPUB und PDF |
| Weiterlesen auf anderem Gerät | Stand wie bisher alle 5 s und beim Schließen; neu genauer über den Zeichenversatz (`offset`); Handoff vom Mac aufs iPhone und zurück; kommt die App nach vorn und ein anderes Gerät ist weiter, bietet ein Hinweis den Sprung dorthin an |
| Datei öffnen | Mac: Ablage > „Buch öffnen …“ (⌘O), Datei aufs Fenster ziehen, im Finder „Öffnen mit“; iPhone und iPad: „Buch hinzufügen“ und „Öffnen in …“ aus Dateien oder Mail. Die Datei geht in die Buchbibliothek des Servers und öffnet sofort, damit Stand und Notizen auf jedem Gerät da sind |
| Tempo | Kapitel bleiben im Speicher, das nächste wird vorab geholt, geöffnete Bücher liegen im Cache des Geräts (wird mit Abmelden gelöscht wie Downloads, D87) |

## Bildschirmkarte (GUIDELINES Abschnitt 2)

1. **Ort:** Vollbild über allen Tabs (iPhone, iPad), eigenes Fenster (Mac), geöffnet von Titelseite, Start, Downloads, Handoff oder Datei.
2. **Aufgabe:** lesen; die eine Handlung ist Weiterblättern.
3. **Daten:** Lesesitzung und Kapitel vom Server (`/files/{id}/open`, `/book/{token}/…`), Stand (`/titles/{id}/reading`), Markierungen (`/titles/{id}/annotations`); geladene Bücher vom Gerät.
4. **Zustände:** „Buch wird geöffnet …“, Fehler mit Ursache (Server nicht erreichbar, Datei nicht lesbar, kopiergeschützt), leere Notizenliste mit Hinweis „Text auswählen und Markieren wählen“.
5. **Dichte:** Lesespalte; Seitenbreite aus dem Fenster, Textspalte höchstens etwa 40 em.
6. **Plattform:** iPhone, iPad, Mac; kein Leser auf dem Apple TV (S8, D10, bleibt Abweichung von D88). Neue Einstellungsschlüssel `media_reader_theme`, `media_reader_family`, `media_reader_spacing`, `media_reader_justify`, `media_reader_scroll`.

## Serververtrag

### Markierungen, Notizen, Lesezeichen

Migration `0043_book_annotations.sql`, Tabelle `book_annotation` je Profil und Werk:

| Spalte | Bedeutung |
|---|---|
| `id` TEXT | vom Gerät erzeugte UUID (klein geschrieben), gleich auf allen Geräten; Schlüssel `(profile_id, id)` |
| `profile_id`, `title_id` | Profil und Werk (`ON DELETE CASCADE`) |
| `file_id` | E-Book-Datei des Werks (`ON DELETE SET NULL`, damit Notizen einen Neuscan überleben) |
| `kind` | `highlight` oder `bookmark` (eine Notiz ist eine Markierung mit Text in `note`) |
| `locator` | JSON-Objekt, höchstens 1024 Bytes: EPUB `{"spine": 3, "start": 120, "end": 180}` (Zeichenversatz im Text des Dokuments), Lesezeichen `{"spine": 3, "offset": 120}`, PDF `{"page": 12, "start": 40, "end": 95}` |
| `quote` | markierter Text, höchstens 4000 Zeichen |
| `note` | Notiz, höchstens 10000 Zeichen |
| `color` | `yellow`, `green`, `blue`, `pink`, `purple` oder leer |
| `chapter` | Index ins Inhaltsverzeichnis des Formats oder leer |
| `created_at`, `updated_at` | Millisekunden seit 1970, vom Gerät gesetzt (Offline-Änderungen behalten ihre Zeit) |
| `deleted` | 0 oder 1; Löschen ist ein Grabstein, damit andere Geräte es erfahren |

Routen (Recht `play`, aktives Profil, Gerätetoken erlaubt, Bibliotheksfilter wie bei `/reading`):

- `GET /api/v1/titles/{id}/annotations` liefert `{"annotations": [ … ]}` mit allen Einträgen des Profils zu diesem Werk, Grabsteine eingeschlossen.
- `PUT /api/v1/titles/{id}/annotations/{uuid}` mit `{"file_id", "kind", "locator", "quote", "note", "color", "chapter", "created_at", "updated_at", "deleted"}`. Gewinnt nur, wenn `updated_at` neuer ist als der gespeicherte Eintrag; die Antwort ist immer der gespeicherte Stand (200), so erfährt das Gerät den Gewinner.

„Ganz entfernen“ (D85) löscht auch die Markierungen des eigenen Profils zu dem Werk.

### Buch hinzufügen

`POST /api/v1/books?name=<Dateiname>` mit der Datei als Rumpf (bis 512 MiB, in eine Datei gestreamt, nicht in den Speicher):

- Recht `request.book` (das Recht, mit dem die App Bücher in die Bibliothek bringt, D83); Menschen mit Sitzung oder Gerätetoken führen direkt aus, Agentenschlüssel werden abgewiesen (wie Übernahme und `remove`).
- Nur `.epub` (lesbar, ohne DRM) und `.pdf` (Kopf `%PDF-`); sonst 422 mit Grund.
- Ziel ist die erste für den Aufrufer sichtbare Bibliothek der Art `book` (409 `no_book_library`, wenn keine), Ablage `Autor/Titel/Dateiname` wie beim Import (Phase 6 Stufe 2), PDFs ohne Angaben unter `Importiert/`.
- Liegt in irgendeiner sichtbaren Buchbibliothek schon eine bytegleiche Datei (gleiche Größe, gleicher SHA-256), wird nichts kopiert und das vorhandene Werk geöffnet (`"existing": true`); sonst bekommt ein gleicher Name eine Nummer.
- Danach Scan und Gruppierung dieser Datei wie beim Import, Antwort 201 `{"title_id", "file_id", "existing"}`.

### Kleinigkeit für den Fortschritt

`POST /files/{id}/open` nennt je Kapitel der EPUB-Kapitelfolge die entpackte Größe (`size`), damit der Anteil am Buch nach Textmenge statt nach Kapitelzahl rechnet. Ältere Server ohne `size` bleiben lesbar (gleich große Scheiben).

## Phasen

| Phase | Inhalt | Prüfung | Stand |
|---|---|---|---|
| 1 Server | Migration, Markierungsrouten, Buch hinzufügen, `size` je Kapitel, Rechte-Matrix, Geräterouten, D85-Entfernen, Datenvertrag `04a` | `make check`; Tests: Gewinner nach `updated_at`, Grabsteine, fremdes Profil sieht nichts, Bibliotheksfilter, Datei nicht vom Werk abgewiesen, Upload EPUB mit DRM und Nicht-PDF abgewiesen, bytegleiche Datei ergibt `existing`, Agentenschlüssel abgewiesen | offen |
| 2 Leser | Blättern, Darstellung, ruhige Leiste, Cache und Vorladen, genauer Stand, Hinweis „anderes Gerät ist weiter“, Handoff | Swift-Tests für Seitenrechnung, Stand und Zusammenführung; Simulator iPhone und Mac gegen echtes Binary, Bildschirmfotos hell und dunkel | offen |
| 3 Markierungen | EPUB und PDF, natives Auswahlmenü, Bearbeiten, Liste, Teilen, Offline-Warteschlange | Swift-Tests gegen aufgenommene Antworten; Markierung auf dem Mac, sichtbar auf dem iPhone (zwei Simulatoren gegen einen Server) | offen |
| 4 Datei öffnen | Ablage-Menü, Ziehen, Dokumenttypen, „Öffnen in …“, Hochladen mit Fortschritt | EPUB und PDF aus dem Finder bzw. der Dateien-App bis zum offenen Leser, Stand auf dem zweiten Gerät | offen |

## Grenzen

- Der Web-Leser bleibt beim Scrollen und zeigt keine Markierungen; der Server liefert sie, die Web-Oberfläche folgt bei Bedarf.
- Markierungen hängen am Text des Dokuments; ersetzt jemand die Datei durch eine andere Ausgabe, prüft der Leser das Zitat und lässt nicht passende Markierungen in der Liste stehen, ohne sie auf die Seite zu malen.
- PDFs bekommen keine Farbthemen (das Bild der Seite bleibt), aber Markierungen, Notizen und Lesezeichen.
- Kein Leser auf dem Apple TV (S8, D10).
