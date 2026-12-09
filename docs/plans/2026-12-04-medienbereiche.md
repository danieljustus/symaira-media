# Medienbereiche: Filme, Serien, Bücher und Hörbücher als eigene Seiten

> **Für Hermes:** Planungsauftrag vom 2026-12-04 (TestFlight-Feedback `AEVvdL0BESOvAWtcc4w4rmk`, Daniel, macOS Build 27). Dieses Dokument plant nur. Der Umbau läuft in einer eigenen Runde mit eigenem Build; das zugehörige GitHub-Issue verweist auf diesen Plan. Bei der Umsetzung: Phasen der Reihe nach, Tests zuerst, ein Commit je Phase, `make check` und `make apple-check` vor jedem Commit.

**Ziel:** Die App bekommt für jede Medienart eine eigene Seite (Filme, Serien, Bücher, Hörbücher) mit den vorhandenen Titeln zuerst, Vorschlägen in der Mitte und den angefragten Titeln ganz unten. „Start“ bleibt, wird aber ruhiger. „Entdecken“ verschwindet als eigener Ort, die Suche gehört zu jedem Medienbereich. Ein Band aus Genres und Zielgruppe filtert jede Medienseite.

**Architektur:** Ein neuer Serverendpunkt `GET /api/v1/areas/{key}` liefert je Medienart die Titel der Bibliothek (mit Genre- und Zielgruppenfilter), die Genreliste mit Anzahl, „Für dich“ aus dem eigenen Verlauf und „Gerade beliebt“ aus den Signalen des eigenen Servers. Die App bekommt vier neue Ziele in Seitenleiste und Tabs und verliert drei (Bibliothek, Suche, Entdecken). Anfragen bleiben Anfragen: kein Preis, keine Quelle, keine Wörter wie „Kaufen“ (D63). Alles wird über den vorhandenen Befehlskern und die vorhandenen Rechte gelesen; es gibt keine neue Tabelle und keine Migration.

**Tech Stack:** Rust (axum, rusqlite, kein neues Crate), SwiftUI mit SymairaAppKit, vorhandene Tests (`make check`, `make apple-test`, `make apple-check`, XCUITest in `apple/UITests/Phone`).

---

## 1 Anlass

Wortlaut des Feedbacks (Daniel, macOS Build 27):

> „Lass uns bitte den Aufbau umstrukturieren. Also dass Start natürlich bleibt, aber irgendwie geändert wird, dass es übersichtlicher ist. Ich weiß noch nicht genau wie. Also ich finde es wie aktuell zu durcheinander, dass da Bücher und Filme und so alles so in einer Ansicht so sind. Also es soll diese Startseite geben und dann soll entdecken links weg. Und dann aber Filme, Serien, Bücher, Hörbücher einzeln hinkommen. Und das bei den jeweiligen Medien, also wenn ich dann auf Filme klicke, dann sehe ich halt zuerst die Filme, die ich schon habe. Und dann vielleicht ganz unten, wenn ich es runterscrolle, die ich angefragt habe. Und wenn ich da auf Suchen klicke, dass ich auswählen kann, ob nur die ich schon habe oder auch neue suchen kann. Und auch so eine Leiste mit irgendwie gerade im Trend, wo mir ein paar Vorschläge gemacht werden und dann halt irgendwie was auf Basis meiner bisherigen Verlauf auch irgendwie empfehlen könnte. Und das dann halt auch bei Serien, bei Filmen, bei Büchern. Und dann möchte ich aber auch bei den einzelnen Medien, wenn ich zum Beispiel auf Filme klicke, dass ich dann bei so einer anklickbaren Leiste alle oder einzelne Genres dann irgendwie auswählen kann. Und auch für nur für Kinder oder auch für ganze Familie.“

Der Screenshot zeigte die Mac-Seitenleiste mit Start, Entdecken, Aktivität, Downloads und die Startseite mit den Regalen WEITER, „Was gucken wir heute?“, Filme >.

Daniel hat am 2026-12-04 entschieden: Plan und Issue jetzt, der Umbau in einer eigenen, späteren Runde mit eigenem Build.

## 2 Ergebnis

| Ort | Was sich ändert |
|---|---|
| Start | bleibt der erste Ort, wird ruhiger: Weiter (alle Medien), „Was gucken wir heute?“, Merkliste, „Neu dabei“ als eine gemischte Reihe. Die vier Regale je Art entfallen, weil jede Art ihre eigene Seite hat |
| Filme, Serien, Bücher, Hörbücher | vier neue Ziele in Seitenleiste (Mac) und Tabs (iPhone, iPad, Apple TV). Jede Seite: Filterband (Genres, Zielgruppe), vorhandene Titel als Raster, „Für dich“, „Gerade beliebt“, ganz unten „Angefragt“ |
| Suche | gehört zu jeder Medienseite: Lupe im Werkzeugbereich, dann Umfang „Meine Bibliothek“ oder „Auch Neues“ (nur mit Wunschrecht der Art) |
| Entdecken | entfällt als eigener Ort. Die Anfragefunktion wandert in die Suche der Medienseite, die Anfragen selbst in den Abschnitt „Angefragt“ und in „Aktivität“ |
| Bibliothek | entfällt als eigener Ort. Die Titel stehen auf ihrer Medienseite, die Merkliste auf Start und als eigene Seite über die Merkliste-Überschrift |
| Aktivität | bleibt unverändert (Anfragen mit Stand, Verlauf als Zeitleiste, Kontingent, Speicher) |
| Downloads | Mac: eigener Eintrag in der Seitenleiste. iPhone und iPad: erreichbar über die Zeile „Auf diesem Gerät“ in „Aktivität“, damit die Tab-Leiste bei sechs Tabs bleibt (offene Entscheidung 3) |
| Einstellungen | „Bereiche“ heißt „Medienbereiche“ und ordnet die vier Medienziele (D68) |
| Apple TV | dieselben Ziele wie iPhone und iPad, ohne „Bücher“ (kein Leser, S8). Die Bereichsleiste entfällt (D86 wird ersetzt) |

## 3 Bildschirmkarten (GUIDELINES Abschnitt 2)

### Start

1. **Ort:** erstes Ziel in Seitenleiste und Tab-Leiste; Titelblatt und Titel öffnen sich darüber.
2. **Aufgabe:** dort weitermachen, wo angefangen wurde, und zu einer Medienseite führen.
3. **Daten:** `GET /api/v1/continue` (Filme und Serien), derselbe Aufruf mit `books` (Weiterlesen und Weiterhören), `GET /api/v1/tonight` (nur Video), `GET /api/v1/watchlist`, `GET /api/v1/titles` ohne `kind` für „Neu dabei“.
4. **Zustände:** Laden je Abschnitt („Weiter wird geladen …“), Fehler mit Ursache und „Erneut versuchen“, leere Bibliothek mit Hinweis auf den Medienordner, Merkliste leer heißt „Die Merkliste ist leer“.
5. **Dichte:** eine Seite, Abschnitte mit 16 pt Abstand, Reihen mit 15 Kacheln, Raster höchstens 1200 pt breit (Mac und iPad), Apple TV volle Breite.
6. **Plattform:** iPhone, iPad, Mac, Apple TV. Auf dem Apple TV liegt die Topografie hinter den Regalen (D89), sonst nirgends.

### Filme

1. **Ort:** eigenes Ziel in Seitenleiste und Tab-Leiste, direkt nach Start in der Reihenfolge aus D68.
2. **Aufgabe:** die eigenen Titel dieser Art sehen, filtern, weiterschauen, anfragen; Suche mit wählbarem Umfang.
3. **Daten:** `GET /api/v1/areas/{key}` (`movies`, `series`, `books`, `audiobooks`) mit `genre` und `audience`; `GET /api/v1/requests` für „Angefragt“; `GET /api/v1/continue` und `continueBooks` für „Weiter“; Suche über `GET /api/v1/titles?q=` und, mit Wunschrecht, `GET /api/v1/discover?q=`.
4. **Zustände:** Laden („Filme werden geladen …“), Fehler mit Ursache, leer („Noch keine Filme, leg welche in den Medienordner oder such neue“), Filter ohne Treffer („Kein Film passt zu Genre und Zielgruppe“), Anfrage läuft („Wird angefragt …“), angefragt (Marke „Angefragt“), nicht erlaubt (Kindprofil: kein Wunschrecht, kein „Auch Neues“).
5. **Dichte:** Filterband als eine scrollbare Reihe aus Chips (Alle, dann Genres mit Anzahl, rechts Zielgruppe), darunter Raster mit mindestens 150 pt Kachelbreite, Apple TV 230 pt; Abschnitte dazwischen mit Überschrift in Versalien.
6. **Plattform:** iPhone, iPad, Mac, Apple TV. Auf dem Apple TV Fokus-Stopps unter dem letzten Knopf.

### Serien

1. **Ort:** eigenes Ziel nach Filme; Titelblatt mit Folgen wie heute (`TitlePage`, `EpisodeList`).
2. **Aufgabe:** Serien der Bibliothek sehen, Folge wählen, ganze Staffeln oder einzelne Folgen anfragen.
3. **Daten:** `GET /api/v1/areas/series`, `GET /api/v1/requests` (Stand je Anfrage), `GET /api/v1/continue`, `GET /api/v1/titles/{key}` mit `episodes`, für gezielte Wünsche `GET /api/v1/series/{key}/episodes` und `POST /api/v1/wanted`.
4. **Zustände:** Laden, Fehler, leer, Serie ohne Folgen („Noch keine Folgen eingelesen“), Anfrage je Staffel oder Folge mit Stand („Staffel 2 angefragt“), Marke „Angefragt“ in der Liste.
5. **Dichte:** Raster wie Filme, Folgen bleiben auf der Titelseite als Liste; das Genreband filtert Serien, nicht Folgen.
6. **Plattform:** iPhone, iPad, Mac, Apple TV, überall gleich; auf dem Apple TV Fokus-Stopps unter der letzten Reihe.

### Bücher

1. **Ort:** eigenes Ziel nach Serien; fehlt auf dem Apple TV, weil tvOS keinen Leser hat (S8, D10).
2. **Aufgabe:** E-Books sehen, weiterlesen, neue anfragen oder eine Datei hinzufügen.
3. **Daten:** `GET /api/v1/areas/books` (nur Werke mit E-Book-Format), `GET /api/v1/continue` mit `books`, `GET/PUT /api/v1/titles/{key}/reading`, `POST /api/v1/books` für eine eigene Datei (D91).
4. **Zustände:** Laden, leer mit „Buch hinzufügen …“ für Konten mit `request.book` (bestehender `AddBookButton`), „Weiterlesen“ mit Prozent, Anfrage je Werk und Format (D64), Fehler beim Öffnen mit Ursache.
5. **Dichte:** 2:3-Cover mit Autorzeile, Raster wie Filme; „Für dich“ und „Gerade beliebt“ zeigen Werke, nicht Formate doppelt.
6. **Plattform:** iPhone, iPad, Mac. Kein Bücher-Ziel auf dem Apple TV; die Abweichung steht in D95.

### Hörbücher

1. **Ort:** eigenes Ziel nach Büchern; der Mini-Player bleibt über allen Seiten sichtbar (D62).
2. **Aufgabe:** hören, weiterhören, neue Hörbücher anfragen.
3. **Daten:** `GET /api/v1/areas/audiobooks` (Werke mit Hörbuch-Format), `GET /api/v1/continue` mit `books` (Format `audiobook`), `GET/PUT /api/v1/titles/{key}/reading`, Wiedergabe über `AudiobookPlayer`.
4. **Zustände:** Laden, leer, „Weiterhören“ mit Anteil, laufende Wiedergabe im Mini-Player, Anfrage je Werk, Fehler mit Ursache.
5. **Dichte:** quadratische Cover in derselben Höhe wie die übrigen Kacheln (`Format.coverAspect`), Raster wie Filme.
6. **Plattform:** iPhone, iPad, Mac, Apple TV; auf dem Apple TV ohne Downloads (D87).

### Suche in einer Medienart

1. **Ort:** von der Medienseite über die Lupe (Werkzeugbereich bzw. Knopf im Seitenkopf), als Seite über der Medienseite; Apple TV als eigener Zustand im selben Tab.
2. **Aufgabe:** in der eigenen Bibliothek dieser Art suchen oder, mit Wunschrecht, auch Titel suchen, die noch nicht da sind, und anfragen.
3. **Daten:** `GET /api/v1/titles?q=&kind=`, `GET /api/v1/discover?q=&kind=`, Anfrage über `POST /api/v1/wanted`, Serien über `GET /api/v1/series/{key}/episodes`.
4. **Zustände:** vor dem Tippen Hinweis („Mindestens zwei Buchstaben“), Suchen, nichts gefunden je Umfang mit eigenem Satz, Fehler, angefragt, Wunschrecht fehlt (Umschalter „Auch Neues“ nicht sichtbar).
5. **Dichte:** ein Suchfeld höchstens 420 pt, darunter der Umschalter für den Umfang, dann eine Liste von Zeilen (`DiscoverRow`), keine Preise und keine Quellen (D63).
6. **Plattform:** iPhone, iPad, Mac, Apple TV (dort ohne Umschalter für neue Titel im Kinderprofil, D66).

## 4 Was aus den bisherigen Entscheidungen wird

| Entscheidung | Wirkung |
|---|---|
| D58 | unverändert: alle Medienarten in einer App |
| D61 | gilt weiter und wird genauer: ein Medienziel erscheint nur, wenn das Konto eine Bibliothek dieser Art sehen darf. Im Demo fehlt „Serien“, weil das Demo keine Serie hat |
| D62 | wird abgelöst: keine globale Bereichsleiste mehr, sondern Ziele je Medienart. Der Mini-Player bleibt über allen Bereichen |
| D63 | gilt weiter: Anfragen ohne Preise, ohne Quellen, ohne „Kaufen“; der Ort ist jetzt die Suche der Medienseite und „Angefragt“ |
| D66 | gilt weiter im Kern (ein Feld, Bibliothek zuerst, Entdecken verzögert danach, nie nach oben schieben). Der Umfang wird zusätzlich ausdrücklich gewählt und die Bereichswahl kommt von der Seite, nicht aus einer Leiste |
| D68 | gilt weiter für Ordnung und Sichtbarkeit, jetzt für die vier Medienziele statt für „Alle, Filme und Serien, Bücher, Hörbücher“. „Alle“ entfällt |
| D69 | unverändert: Eltern legen die Medienbereiche im Kinderprofil fest |
| D76 | unverändert: die neuen Seiten sind Standard, nichts Technisches kommt dazu |
| D83 | wird präzisiert: „Entdecken“ als Tab entfällt, die Anfrage steht in jeder Medienseite; „Aktivität“ bleibt wie in D83 |
| D86 | wird ersetzt: keine Bereichsleiste mehr, auch nicht auf dem Apple TV; das Apple TV bekommt Medien-Tabs |
| D88 | gilt weiter und ist Teil dieses Plans: jede Seite wird im selben Zug für iPhone, iPad, Mac und Apple TV gebaut, Abweichungen stehen in D95 |
| D89 | unverändert: Topografie nur hinter Start, jetzt auch dort nur noch hinter einer Reihe |
| D90 | unverändert: der Abschnitt „Was Kritiker sagen“ gehört auf die Titelseite, nicht auf die Medienseiten |

## 5 Offene Entscheidungen

| Nr. | Frage | Empfehlung | Warum |
|---|---|---|---|
| 1 | Woher kommt „Im Trend“? | Kein externer Dienst in der ersten Runde. Der Server rechnet aus eigenen Signalen: Anfragen der letzten 30 Tage, Verlauf aller Profile des Kontos, Neuzugänge. Die Reihe heißt „GERADE BELIEBT“ und nennt je Titel einen Grund | ADR 0006 lässt TMDB nur zur Anzeige zu, Wikidata kennt keine Trends, TVmaze hat keine Trendliste. Eigene Signale sind sofort da, kostenlos, ohne Lizenzrisiko und ohne Lüge in der Überschrift. Ein echter Trendkanal (TMDB `/trending`, nur Anzeige, mit Schlüssel) ist ein eigener späterer Entscheid |
| 2 | Bleibt die tvOS-Bereichsleiste (D86)? | Nein. Das Apple TV bekommt Start, Filme, Serien, Hörbücher, Aktivität, Einstellungen. „Bücher“ fehlt ohne Leser (S8), „Alle“ entfällt | Die Leiste filterte dieselbe Seite, die jetzt ein eigenes Ziel hat. Zwei Bedienwege für dasselbe wären der nächste Durcheinander-Befund |
| 3 | Wie viele Tabs auf dem iPhone? | Start, Filme, Serien, Bücher, Hörbücher, Aktivität sind sechs. Downloads bleibt ein eigener Eintrag nur auf dem Mac und liegt auf iPhone und iPad als Zeile in „Aktivität“ | Sechs Tabs sind die Grenze, die iOS ohne „Mehr“-Ordner sauber zeigt. Daniel hat Downloads nicht genannt, es soll nichts wegfallen |
| 4 | Was heißt „nur für Kinder“ und „für die ganze Familie“? | Kinder: Altersfreigabe bis 6 (Konstante im Server, später Einstellung). Familie: der Titel ist für das strengste Profil des Kontos erlaubt | Beides nutzt die vorhandene Alterslogik (`ratings::age_scope`, Profil `max_age`, Kontogrenze). Keine neue Datenquelle, kein neues Recht, Kindprofile sehen weiterhin nur Erlaubtes |
| 5 | Was zeigt Start noch? | Weiter, „Was gucken wir heute?“, Merkliste, „Neu dabei“. Keine vier Regale je Art mehr | Genau die Regale waren der Grund für „zu durcheinander“. Alles, was sie zeigten, steht jetzt einen Klick entfernt auf der Medienseite |
| 6 | Wird „Entdecken“ ganz gelöscht? | Als Ort ja, als Code nein: `DiscoverRow`, `SeriesWishOptions` und `FormatWishButton` wandern in die Suche der Medienseite. `DiscoverPage` wird zu `MediaSearchPage` | Der Anfrageweg bleibt derselbe und geprüft; nur der Einstieg ändert sich (D63 bleibt) |
| 7 | Genres übersetzen? | Nein, Genres erscheinen so, wie Wikidata sie beschriftet, nur das erste Zeichen groß | Eine Genreübersetzung wäre eine eigene Redaktionsarbeit. Genrelose Titel (keine Wikidata-Fakten) erscheinen unter „Alle“, nie unter einem Genre |
| 8 | Wie werden Empfehlungen gerechnet? | Deterministisch: Genres aus dem eigenen Verlauf und der Merkliste, dann ungesehene Titel dieser Genres, zuerst aus der Bibliothek, dann anfragbar (nur mit Wunschrecht) | Nachvollziehbar und mit Grund je Titel, wie „Was gucken wir heute?“ (R17). Kein Modell, keine Telemetrie, kein externer Dienst |

## 6 Neuer Entscheid D95

Nach der höchsten vergebenen Nummer (D94) ist D95 die nächste freie. Vorschlag für `docs/entscheidungen.md`, Status `Vorschlag`, Datum `2026-12-04`:

| ID | Entscheidung | Status | Datum | Begründung und Quelle |
|---|---|---|---|---|
| D95 | Medienbereiche statt Bereichsleiste (präzisiert D62, D66, D68 und D83, ersetzt D86): Unter „Start“ stehen Filme, Serien, Bücher und Hörbücher als eigene Ziele in Seitenleiste und Tabs. „Entdecken“ entfällt als eigener Ort, die Suche gehört zu jedem Medienbereich und bietet dort die Umfänge „Meine Bibliothek“ und, mit Wunschrecht der Art, „Auch Neues“. Jede Medienseite zeigt zuerst die vorhandenen Titel, darunter „Für dich“ aus dem eigenen Verlauf und „Gerade beliebt“ aus den Signalen des eigenen Servers, ganz unten die angefragten Titel. Ein Band aus Genres und Zielgruppe (Alle, Kinder, Familie) filtert die Seite. Genres und Empfehlungen kommen aus Wikidata-Fakten und eigenen Daten, kein externer Trend- oder Empfehlungsdienst (ADR 0006). D63 und D66 gelten für die Anfrage unverändert. Die Bereichsleiste entfällt auf allen Plattformen, das Apple TV bekommt dieselben Ziele ohne Bücher (D88, S8). Ordnung und Sichtbarkeit aus D68 gelten für die vier Medienziele, ein Medienziel erscheint nur mit einer sichtbaren Bibliothek dieser Art (D61). „Alle“ als Bereich entfällt | Vorschlag | 2026-12-04 | TestFlight-Feedback `AEVvdL0BESOvAWtcc4w4rmk` (Daniel, macOS Build 27): „entdecken links weg“, „Filme, Serien, Bücher, Hörbücher einzeln“, „zuerst die Filme, die ich schon habe“, „ganz unten … die ich angefragt habe“, „anklickbare Leiste … Genres … nur für Kinder oder … ganze Familie“. Daniel entschied am 2026-12-04: Plan und Issue jetzt, Umbau in eigener Runde mit eigenem Build. Abweichung von D88: „Bücher“ fehlt auf dem Apple TV, weil es dort keinen Leser gibt |

## 7 Serververtrag

### Eine neue Route

`GET /api/v1/areas/{key}` mit `key` aus `movies`, `series`, `books`, `audiobooks`, dazu optional `genre` und `audience` (`kids`, `family`).

| Punkt | Festlegung |
|---|---|
| Recht | `Access::Requires(Permission::Play)` in `access::ROUTES`; die Route kommt zusätzlich in `devices::DEVICE_ROUTES`, sonst antwortet sie Geräten mit `device_not_allowed` |
| Pfadmuster | `{key}` (nicht `{area}`), damit der Rechte-Matrix-Test in `server.rs` die Route mit `999999` aufrufen kann |
| Bibliothek und Alter | `library_scope(&caller.effective.libraries, "f.library_id")` und `age_scope(caller.effective.max_age, "t.id")`, also genau wie in der Titelliste |
| Agenten | nur lesend, ohne Sonderfelder. Es gibt keine TMDB-Felder in der Antwort (ADR 0006) |
| Antwort | siehe unten, alles in einer Anfrage, damit die Seite einmal lädt |

```json
{
  "area": "movies",
  "audience": { "kids_max_age": 6, "family_max_age": 12 },
  "genres": [ { "name": "Drama", "count": 12 }, { "name": "Komödie", "count": 4 } ],
  "titles": [ /* TitleSummary, wie GET /api/v1/titles */ ],
  "for_you": [ { "title_id": 7, "name": "…", "kind": "movie", "year": 2019, "poster": "…",
                 "reason": { "code": "history", "value": 3 } } ],
  "popular": [ { "title_id": 9, "name": "…", "kind": "series", "poster": "…",
                 "reason": { "code": "popular", "value": 5 } } ],
  "truncated": false
}
```

`truncated` ist `true`, wenn mehr als 2000 Titel zur Art gehören; dann nennt `titles` die ersten 2000 und die Suche findet den Rest.

`family_max_age` fehlt, wenn kein Profil des Kontos eine Altersgrenze hat. `reason` ist `crate::tonight::Reason`; die Codes `history`, `popular` und `new` kommen neu dazu, `watchlist` und `unseen` gelten wie bisher.

### Regeln im Handler

| Bereich | Regel |
|---|---|
| Art | `movies`: `t.kind = 'movie'`. `series`: `t.kind = 'series'`. `books`: `t.kind = 'book'` und eine E-Book-Datei (`json_extract(media_file.book, '$.format') = 'ebook'`). `audiobooks`: `t.kind = 'book'` und `'audiobook'` |
| Genre | `EXISTS (SELECT 1 FROM title_facts tf, json_each(json_extract(tf.facts, '$.genres')) g WHERE tf.title_id = t.id AND g.value = ?1 COLLATE NOCASE)`. Genres ohne Fakten erscheinen unter „Alle“, nicht unter einem Genre |
| Kinder | `age_scope(Some(KIDS_MAX_AGE), "t.id")` mit `pub const KIDS_MAX_AGE: u8 = 6` in `areas.rs` |
| Familie | `age_scope(family_limit, "t.id")` mit `family_limit = list_profiles(account).filter_map(max_age).min()` |
| Unbekannte Werte | `genre` länger als 40 Zeichen oder mit Steuerzeichen, `audience` außerhalb `kids`/`family`: `ApiError::invalid` |
| Genreliste | dieselben Filter wie `titles`, gruppiert über `json_each`, höchstens 40 Genres, absteigend nach Anzahl |
| „Für dich“ | Genres der zuletzt gesehenen Titel (aus `view_event`, `match_state = 'matched'`) und der Merkliste des aktiven Profils, dann ungesehene Titel dieser Genres, die das Profil sehen darf, höchstens 12 |
| „Gerade beliebt“ | je Titel: Zahl der `view_event` aller Profile des Kontos in 30 Tagen, Zahl offener Wünsche, `created_at` in 30 Tagen. Sortiert nach dieser Summe, höchstens 12, gesehene Titel des aktiven Profils ausgenommen |
| Genre-Filter und Vorschläge | Vorschläge folgen `genre` und `audience` mit, damit das Band die ganze Seite filtert |

### Keine Migration, keine neuen Tabellen

Alles Nötige liegt schon da: `title_facts.facts` (Genres, Migration 0036), `title_rating` und `min_age` (`ratings`), `view_event` (0026), `progress` (0007), `watchlist` (0026), `wanted` und `command` (0013), `profile.max_age` (0002). `KIDS_MAX_AGE` ist eine Konstante; eine Einstellung dafür wäre eine eigene kleine Runde (Einstellungen im Web, `server_setting`).

### Was ausdrücklich nicht passiert

Kein Aufruf nach außen beim Laden einer Medienseite. Keine Anfrage an Wikidata, TVmaze oder TMDB. Eine Medienseite ist ohne Netz erreichbar, sofern der Server läuft.

## 8 App-Aufbau

### Ziele

`AppModel.Destination` bekommt `home, movies, series, books, audiobooks, activity, downloads`; `library`, `search` und `discover` entfallen. Jedes Medienziel hat eine `HomeShelf` (die es schon gibt: `movies`, `series`, `books`, `audiobooks`) als Zuordnung für Label, Symbol und Titelfilter.

- Sichtbarkeit: ein Medienziel erscheint, wenn die Art in `me.mediaKinds` liegt (D61), Bücher zusätzlich nur mit `Area.deviceReads`. Im Demo fehlt „Serien“.
- Reihenfolge: aus `AreaPreferences` (D68), neu über `HomeShelf` statt `Area`.
- `AppModel.area` und `AppModel.areas` fallen weg. `Area` bleibt als Typ nur so lange bestehen, wie `AreaPreferences` und `AreaSettingsSection` ihn nutzen, und wird im selben Zug auf `HomeShelf` umgestellt (Phase 2).

### Plattformen

| Plattform | Aufbau |
|---|---|
| Mac | `Sidebar` mit den Zielen, `SymairaWorkspace`, ⌘1 bis ⌘7, Downloads als letzter Eintrag vor der Statuszeile |
| iPhone, iPad | `TabView` mit sechs Tabs, `sidebarAdaptable` bleibt; Downloads als Zeile in „Aktivität“ |
| Apple TV | `TVTabContent` je Ziel, Tabs oben, Zahnrad zuletzt, Topografie nur auf Start, Bücher fehlen |

## 9 Phasen und Aufgaben

### Phase 1: Server, die Medienseite als eine Antwort

**Aufgabe 1.1: Modul und Art-Aufzählung**

- Dateien: neu `crates/symmedia/src/areas.rs`, ändern `crates/symmedia/src/lib.rs` (`pub mod areas;`).
- Schritt 1: Test schreiben, der `Area::parse("movies")` und `Area::parse("filme")` prüft (zweites muss `None` sein).
- Schritt 2: `cargo test -p symmedia areas::` zeigt den Fehler.
- Schritt 3: `pub enum Area { Movies, Series, Books, Audiobooks }` mit `parse`, `kind() -> Option<&'static str>`, `format() -> Option<&'static str>` und `label()` für Fehlermeldungen.
- Schritt 4: `cargo test -p symmedia areas::` grün.
- Abnahme: Test grün, `cargo fmt --all --check` sauber.

**Aufgabe 1.2: Titel einer Medienart mit Genre- und Zielgruppenfilter**

- Dateien: `crates/symmedia/src/areas.rs`, nutzt `crates/symmedia/src/catalog.rs` (`SUMMARY_COLUMNS`, `summary_from_row`), `crates/symmedia/src/library.rs` (`library_scope`), `crates/symmedia/src/ratings.rs` (`age_scope`).
- Schritt 1: Fixture im Testmodul: zwei Filme, eine Serie, ein Buch mit E-Book und Hörbuch, Altersfreigaben 0, 6, 12, 16. `movies` liefert nur Filme, `books` nur das Buch, `series` nur die Serie.
- Schritt 2: Test läuft rot.
- Schritt 3: `Store::area_titles(&self, rights: &PermissionSet, area: Area, genre: Option<&str>, audience: Option<u8>) -> Result<Vec<TitleSummary>, StoreError>` mit den SQL-Bausteinen aus Abschnitt 7.
- Schritt 4: Tests für `genre = "Drama"` (nur der Drama-Film), `audience = Some(6)` (nur FSK 0 und 6), unbekanntes Genre (leer, kein Fehler).
- Abnahme: `cargo test -p symmedia areas::` grün.

**Aufgabe 1.3: Genres mit Anzahl**

- Dateien: `crates/symmedia/src/areas.rs`.
- Schritt 1: Test: zwei Filme mit „Drama“, einer mit „Komödie“ ergibt `[("Drama", 2), ("Komödie", 1)]`.
- Schritt 2: rot.
- Schritt 3: `Store::area_genres(&self, rights, area) -> Result<Vec<(String, i64)>, StoreError>` über `json_each`, höchstens 40 Einträge, absteigend nach Anzahl, dann alphabetisch.
- Schritt 4: grün.
- Abnahme: Test grün, Genre ohne Fakten fehlt in der Liste.

**Aufgabe 1.4: „Für dich“ und „Gerade beliebt“**

- Dateien: `crates/symmedia/src/areas.rs`, `crates/symmedia/src/tonight.rs` (Doku der `Reason`-Codes ergänzen).
- Schritt 1: Test: Profil A sah den Drama-Film, der zweite Drama-Film ist ungesehen und erscheint in `for_you` mit `code = "history"`. Ein Titel mit fünf Ansichten aller Profile erscheint in `popular` mit `code = "popular"`, ein frisch hinzugefügter mit `code = "new"`.
- Schritt 2: rot.
- Schritt 3: `Store::area_suggestions(&self, rights, profiles: &[Profile], area, genre, audience) -> Result<(Vec<Suggestion>, Vec<Suggestion>), StoreError>` mit `Suggestion { title_id, name, kind, year, poster, reason }`.
- Schritt 4: grün, dazu ein Test, dass ein gesehener Titel nicht in `popular` steht.
- Abnahme: Tests grün; Höchstzahl 12 je Reihe.

**Aufgabe 1.5: Route, Rechte, Geräte**

- Dateien: `crates/symmedia/src/areas.rs` (Handler `get_area`), `crates/symmedia/src/access.rs` (`ROUTES`), `crates/symmedia/src/devices.rs` (`DEVICE_ROUTES`), `crates/symmedia/src/server.rs` (Router).
- Schritt 1: Test wie in `tonight.rs`: Anmeldung als Eigentümer, `GET /api/v1/areas/movies` liefert 200 mit `area`, `genres`, `titles`; `GET /api/v1/areas/filme` liefert 400; ein Gastkonto ohne Buchbibliothek bekommt für `books` eine leere Liste, nie fremde Titel.
- Schritt 2: rot.
- Schritt 3: Eintrag `("GET", "/api/v1/areas/{key}", Access::Requires(Permission::Play))`, derselbe Eintrag in `DEVICE_ROUTES`, `.route("/api/v1/areas/{key}", get(crate::areas::get_area))` im Router.
- Schritt 4: `cargo test -p symmedia rights_matrix` und `cargo test -p symmedia areas::` grün. Die Matrix prüft die neue Route gegen jede Vorlage und jedes Gerät automatisch.
- Abnahme: `make check` grün, `make deny` unverändert grün.

**Aufgabe 1.6: Datenvertrag nachziehen**

- Dateien: `docs/04a-daten-und-vertraege.md` (Tabelle „Katalog“ oder eigener Eintrag „Medienbereiche“), `docs/04-architektur.md` Abschnitt 8 (Kurzfassung der Schnittstellen).
- Schritt 1: Route, Recht, Parameter, Antwort und die Regel „kein Aufruf nach außen“ eintragen.
- Schritt 2: `git diff` prüfen: nur diese zwei Dokumente.
- Abnahme: Dokumente beschreiben genau die gebaute Route.

### Phase 2: App-Gerüst, Ziele statt Bereiche

**Aufgabe 2.1: Ziele im Modell**

- Dateien: `apple/Sources/MediaApp/AppModel.swift`.
- Schritt 1: Swift-Test in `apple/Tests/MediaAppTests` (neue Datei `DestinationTests.swift`): `AppModel.Destination.allCases` enthält `movies` und nicht `library`; `Destination.movies.shelf == .movies`.
- Schritt 2: `make apple-test` rot.
- Schritt 3: `Destination` auf `home, movies, series, books, audiobooks, activity, downloads` umstellen, `shelf: HomeShelf?` ergänzen, `destinations` aus `HomeShelf.available(mediaKinds:reads:)` und der gespeicherten Ordnung bauen, `keepDestination` entfernen, `area`/`areas`/`applyAreas` durch `mediaAreas`/`mediaOrder` ersetzen.
- Schritt 4: `make apple-test` grün; alle Compilerfehler in den Aufrufern sichtbar (nächste Aufgaben).
- Abnahme: Test grün, keine Warnungen.

**Aufgabe 2.2: Seitenleiste und Tabs**

- Dateien: `apple/Sources/MediaApp/MainView.swift` (`Sidebar`, macOS `Workspace.page`, iOS `Workspace` inklusive `TabView`), `apple/Sources/MediaApp/TVWorkspace.swift` (`TVTabContent.page`), `apple/Sources/MediaApp/HomeViews.swift` (`HomeShelf.available`).
- Schritt 1: `HomeShelf.available(mediaKinds:reads:)` nach dem Muster von `Area.available` schreiben, Test dafür.
- Schritt 2: `page`-Umschalter auf die neuen Ziele umstellen, `MediaPage(shelf:)` einhängen (kommt in Phase 3, bis dahin `NoTitlesYet()`).
- Schritt 3: `make apple-check` bauen; ⌘1 bis ⌘7 neu vergeben (heute gibt es keine Zahlentasten, der Kommentar in `AppModel.swift` nennt sie nur) und auf dem Mac prüfen.
- Abnahme: Seitenleiste zeigt Start, Filme, Serien, Bücher, Hörbücher, Aktivität, Downloads; Tabs zeigen sechs Einträge auf dem iPhone; ⌘3 öffnet Serien.

**Aufgabe 2.3: Einstellungen „Medienbereiche“**

- Dateien: `apple/Sources/MediaApp/Areas.swift` (`AreaPreferences`, `AreaSettingsSection`), `apple/Sources/MediaApp/SettingsView.swift`.
- Schritt 1: `AreaPreferences` auf `[HomeShelf]` umstellen, Schlüssel `media_shelves.<server>.<profil>` (alte Schlüssel werden ignoriert, Vorgabe: alle sichtbaren Arten in fester Folge).
- Schritt 2: Abschnitt heißt „Medienbereiche“, Fußzeile nennt „gilt für dieses Gerät und dieses Profil“ (D68), Kinderprofil weiterhin nur über Eltern (D69).
- Schritt 3: Swift-Test für Reihenfolge und Ausblenden.
- Abnahme: `make apple-test` grün, Einstellungen zeigen vier Schalter.

### Phase 3: Die Medienseite

**Aufgabe 3.1: Modelle und Dienst**

- Dateien: `apple/Sources/SymmediaKit/Models.swift` (`AreaPage`, `GenreCount`, `Suggestion`), `apple/Sources/SymmediaKit/MediaService.swift` (neue Methode plus Vorgabe in der Erweiterung), `apple/Sources/SymmediaKit/APIClient.swift` (keine Änderung, `get` reicht), `LiveMediaService` in `MediaService.swift`.
- Schritt 1: `func area(_ area: String, genre: String?, audience: Audience?) async throws -> AreaPage` mit `enum Audience: String { case kids, family }`; Vorgabe in der Erweiterung liefert `AreaPage.empty`.
- Schritt 2: `LiveMediaService.area` ruft `/api/v1/areas/\(area)` mit `URLQueryItem` für `genre` und `audience`.
- Schritt 3: Swift-Test in `apple/Tests/SymmediaKitTests` gegen eine aufgenommene JSON-Antwort (Datei unter `apple/Tests/SymmediaKitTests/Fixtures`, wie `TitleFactsTests`).
- Abnahme: `make apple-test` grün, Dekodierung eines leeren und eines vollen Falls.

**Aufgabe 3.2: Filterband**

- Dateien: neu `apple/Sources/MediaApp/MediaViews.swift`.
- Schritt 1: `MediaFilterBar` mit zwei Reihen in einer scrollbaren Leiste: Chips „Alle“ und je Genre „Drama 12“, rechts „Alle“, „Kinder“, „Familie“ als Umschalter. Auswahl als `@State` in der Seite, nicht im Modell (nichts wird gespeichert).
- Schritt 2: VoiceOver-Beschriftung je Chip („Genre Drama, 12 Titel“), ausgewählter Chip mit `.isSelected`.
- Schritt 3: Auf dem Apple TV `focusSection()` um das Band, damit die Fernbedienung es erreicht.
- Abnahme: Simulator iPhone und Apple TV, Band scrollt, Auswahl filtert sichtbar.

**Aufgabe 3.3: Die Seite selbst**

- Dateien: `apple/Sources/MediaApp/MediaViews.swift`.
- Schritt 1: `MediaPage` mit `@State state: SymairaPageLoadState<AreaPage>`, `task(id:)` auf `(shelf, genre, audience, model.reloadToken)`.
- Schritt 2: Aufbau: Überschrift, Filterband, „WEITER“ (aus `continueWatching` und `continueBooks` gefiltert über `ContinueEntry.merged`), „IN DEINER BIBLIOTHEK“ als `TitleGrid`, „FÜR DICH“ (`SuggestionRow`), „GERADE BELIEBT“ (`SuggestionRow`), „ANGEFRAGT“ (aus `requests()`, gefiltert über `HomeShelf.contains`). Kein Sammelknopf: jede Zeile fragt einzeln an wie `DiscoverRow`.
- Schritt 3: Leerzustände je Abschnitt, Fehler mit `model.message(for:)`, Ladezustand mit `SymairaPageState`.
- Schritt 4: `SuggestionRow` nutzt `Shelf` und `PosterTile`, zeigt den Grund unter dem Namen („Weil du Drama gesehen hast“, „Bei euch beliebt“, „Neu dabei“), Tippen öffnet die Titelseite, bei nicht vorhandenen Titeln die Suche der Medienart.
- Abnahme: Demo zeigt Filme (4) und Bücher (1), Hörbücher (1); Apple TV zeigt dieselbe Seite mit Fokus-Stopps.

**Aufgabe 3.4: Anfragen unten und in „Aktivität“**

- Dateien: `apple/Sources/MediaApp/MediaViews.swift`, `apple/Sources/MediaApp/ActivityViews.swift`.
- Schritt 1: „ANGEFRAGT“ zeigt je Anfrage Zustand und Fortschritt wie `RequestRow`; Tippen öffnet die Titelseite, solange sie in der Bibliothek ist, sonst die Suche der Art.
- Schritt 2: `ActivityPage` behält seine Anfragenliste unverändert; die Zeile „Auf diesem Gerät“ mit den Downloads kommt für iPhone und iPad dazu (offene Entscheidung 3).
- Abnahme: Demo und echter Server, Anfrage erscheint unten und in „Aktivität“.

### Phase 4: Suche mit Umfang, Entdecken geht auf

**Aufgabe 4.1: `MediaSearchPage`**

- Dateien: neu `apple/Sources/MediaApp/MediaSearchViews.swift` (aus `DiscoverPage` in `MainView.swift` herausgelöst), `apple/Sources/MediaApp/MainView.swift` (alte Typen entfernen).
- Schritt 1: Ein Suchfeld, darunter ein Umschalter „Meine Bibliothek“ / „Auch Neues“. Der zweite Umschalter erscheint nur, wenn `model.canRequest` bzw. `canRequestBooks` für die Art gilt (D63, D66) und nicht im Kinderprofil.
- Schritt 2: Umfang „Bibliothek“ ruft `titles(query:kind:)`, Umfang „Neu“ ruft `discover(query:kind:)` und zeigt `DiscoverRow`; die Bibliothekstreffer stehen auch im zweiten Umfang oben (D66, nie nach unten schieben). Ein Tipp auf Cover oder Namen öffnet wie heute die Titelseite bzw. `DiscoverPreview` (Fakten über `GET /api/v1/discover/facts`, seit TestFlight-Feedback `AFu-K1WS6sPFXbid5jze3LI`).
- Schritt 3: `model.discoverSeed` öffnet die Seite mit der gesuchten Art und dem Titelnamen (aus „Aktivität“ und „Angefragt“).
- Schritt 4: Debounce 250 ms wie heute, Abbruch über `Task.isCancelled` wie in `DiscoverPage`.
- Abnahme: Demo: „Sintel“ findet den Bibliothekstitel; „Cosmos Laundromat“ erscheint nur unter „Auch Neues“ und lässt sich anfragen.

**Aufgabe 4.2: Lupe und Rückweg**

- Dateien: `apple/Sources/MediaApp/AppModel.swift` (`browse` durch `searching` ersetzen), `apple/Sources/MediaApp/MainView.swift` (Werkzeugbereich Mac, Navigationsleiste iPhone, Zurück), `apple/Sources/MediaApp/HomeViews.swift` (Suchknopf auf Start).
- Schritt 1: `public var searching = false` statt `browse: Browse?`; `destination`-Wechsel und `openTitle` setzen es zurück.
- Schritt 2: Lupe im Werkzeugbereich der Medienseite (Mac und iPhone), auf dem Apple TV ein Knopf „Suchen“ unter dem Filterband.
- Schritt 3: Mac: ⌘F öffnet die Suche der aktuellen Medienart.
- Abnahme: Zurück führt immer auf die Medienseite, nie auf Start.

**Aufgabe 4.3: Alte Orte entfernen**

- Dateien: `apple/Sources/MediaApp/MainView.swift` (`LibraryPage`, `SearchPage`, `DiscoverPage`, `BrowsePage`), `apple/Sources/MediaApp/HomeViews.swift` (`KindShelf`, `TitleFilterBar`).
- Schritt 1: `rg "LibraryPage|SearchPage|DiscoverPage|BrowsePage|KindShelf|TitleFilterBar"` zeigt alle Aufrufer, jeden einzeln umstellen.
- Schritt 2: Typen löschen, `TitleGrid`, `PosterTile`, `Shelf`, `DiscoverRow`, `DiscoverPreview`, `SeriesWishOptions`, `FormatWishButton` behalten.
- Schritt 3: `make apple-check` bauen.
- Abnahme: keine Warnung über unbenutzte Typen, App baut für macOS, iOS, tvOS.

### Phase 5: Start und Apple TV

**Aufgabe 5.1: Start ruhiger**

- Dateien: `apple/Sources/MediaApp/HomeViews.swift` (`HomeFeed`), `apple/Sources/MediaApp/MainView.swift` (`HomePage` für tvOS).
- Schritt 1: Reihenfolge: Weiter, „Was gucken wir heute?“ (nur Video), Merkliste, „Neu dabei“ (zehn neueste Titel aller sichtbaren Arten, eine Reihe).
- Schritt 2: Die vier Regale je Art entfernen, `KindShelf` löschen; die Merkliste-Überschrift öffnet die Merkliste als Seite (neuer Zustand `showingWatchlist` als `Bool` im Modell, Muster wie `searching`).
- Schritt 3: Apple TV: dieselbe Reihenfolge, Topografie hinter der Weiter-Reihe, Fokus-Stopp unter der letzten Reihe.
- Abnahme: Demo und Apple TV-Simulator, Start passt auf einen Bildschirm plus eine Reihe.

**Aufgabe 5.2: Bereichsleiste entfernen**

- Dateien: `apple/Sources/MediaApp/Areas.swift` (`AreaBar` löschen, `Area` nur behalten, wenn noch benutzt), `apple/Sources/MediaApp/TVWorkspace.swift` (`AreaBar()` aus `TVTabContent` nehmen), `apple/Sources/MediaApp/MainView.swift` (iOS-Bereichsleiste, falls vorhanden).
- Schritt 1: `rg "AreaBar|model.area"` zeigt alle Stellen.
- Schritt 2: Entfernen; `model.area` bleibt nur, wo die Titelseite es braucht (Trailer, Altersfreigabe), sonst fällt es weg.
- Schritt 3: `make apple-check` bauen.
- Abnahme: Apple TV zeigt sechs Tabs, keine Leiste; `Area` ist aus `Areas.swift` verschwunden oder heißt `MediaShelfPreferences`.

**Aufgabe 5.3: App-Review-Regeln prüfen**

- Dateien: `docs/app-review.md`.
- Schritt 1: Prüfen, dass die Suche weiterhin nur „Anfragen“ anbietet, keine Preise, keine Quellen, keine Wörter wie „Kaufen“ oder „Laden“ (D63, Guideline 5.2.3).
- Schritt 2: Satz ergänzen, dass die Medienseiten dieselbe Anfragefunktion wie bisher zeigen.
- Abnahme: Dokument passt zur gebauten Oberfläche.

### Phase 6: Tests, Doku, Abnahme

**Aufgabe 6.1: UI-Tests anpassen und ergänzen**

- Dateien: `apple/UITests/Phone/FeedbackMediaAreasTests.swift` (neu), `FeedbackLibraryTests.swift`, `FeedbackDiscoverTests.swift`, `FeedbackNavigationTests.swift`, `PhoneScreenTour.swift`, `ReaderAcceptance.swift`, `apple/UITests/TV/TVRemoteAcceptance.swift`.
- Schritt 1: Neue Tests: Tabs heißen „Start, Filme, Serien, Bücher, Hörbücher, Aktivität“ (Serien fehlt im Demo, also nur die vorhandenen prüfen); „Filme“ zeigt das Raster, das Genreband filtert, „Kinder“ filtert, „Auch Neues“ erscheint beim Wunschrecht, eine Anfrage steht unten unter „ANGEFRAGT“.
- Schritt 2: Alte Tests: „Entdecken“ als Tab gibt es nicht mehr, `shelf(...)`-Helfer durch direkten Tab-Aufruf ersetzen, Bereichsleisten-Zusicherungen entfernen.
- Schritt 3: `make apple-check` (baut die UI-Tests mit) und die UI-Tests auf dem iPhone-Simulator laufen lassen.
- Abnahme: alle Phone-Tests grün, TV-Abnahme (Scheme `SymairaMediaTVAcceptance`) gegen Simulator und laufenden Server angepasst.

**Aufgabe 6.2: Doku**

- Dateien: `docs/README.md` (Zeile „Umsetzung“), `docs/entscheidungen.md` (D95), `docs/04a-daten-und-vertraege.md`, `AGENTS.md` (Satz zur Navigation im Abschnitt „Current state“, falls er die Bereichsleiste nennt), `CHANGELOG.md`.
- Schritt 1: Plan verlinken, D95 als Vorschlag eintragen (falls Daniel ihn bestätigt, Status ändern), CHANGELOG-Eintrag „Medienbereiche“.
- Abnahme: `rg "Bereichsleiste" docs AGENTS.md` zeigt nur noch historische Stellen, die als ersetzt markiert sind.

**Aufgabe 6.3: Abnahme mit echtem Server**

- Schritte: echtes Binary mit Testbibliothek (Filme, Serien, Buch, Hörbuch, Altersfreigaben 0/6/12/16), App auf Mac und iPhone gegen diesen Server, Apple TV im Simulator.
- Prüfliste: Filme zeigt nur Filme; Genre „Drama“ filtert; „Kinder“ zeigt nur bis 6; „Familie“ zeigt nur, was das strengste Profil darf; „Für dich“ nennt einen Grund; „Gerade beliebt“ sortiert nach Ansichten; Anfrage erscheint unten und in „Aktivität“; „Auch Neues“ fehlt im Kinderprofil; Server aus, Seite zeigt Fehler mit Ursache; Server wieder an, Seite lädt.
- Abnahme: Prüfliste vollständig, Bildschirmfotos unter `Symaira_Dev/builds/symaira-media/medienbereiche/acceptance/`.

## 10 Tests und Befehle

| Befehl | Was er abdeckt |
|---|---|
| `make check` | Formatierung, Clippy, Rust-Tests inklusive Rechte-Matrix mit der neuen Route |
| `make deny` | Lizenzliste, muss unverändert grün bleiben (kein neues Crate) |
| `make apple-test` | Swift-Pakettests inklusive neuer Modelle, Filterlogik und Dekodierung |
| `make apple-check` | Projekt erzeugen, Mac-, iOS- und tvOS-Build, deutsche Texte, AppKit-Prüfung |
| XCUITest `apple/UITests/Phone` | Tabs, Filterband, Anfrage, Suche mit Umfang |
| Scheme `SymairaMediaTVAcceptance` | Apple TV mit Fernbedienung gegen Simulator und Server (nicht Teil von `make apple-check`) |

Neue Tests im Server liegen in `crates/symmedia/src/areas.rs` unter `#[cfg(test)] mod tests` und nutzen das Fixture-Muster aus `crates/symmedia/src/tonight.rs` (`crate::server::testing::*`). Neue Swift-Tests liegen in `apple/Tests/MediaAppTests` und `apple/Tests/SymmediaKitTests`.

## 11 Grenzen und Nicht-Ziele

- Keine Änderung an Rechten: die Medienseite ist Anzeige, der Server filtert (ADR 0011).
- Kein neues Recht, keine neue Rolle, keine Einstellung im Web außer dem Genre- und Zielgruppenfilter, der nichts speichert.
- Kein externer Trend- oder Empfehlungsdienst (offene Entscheidung 1).
- Keine Musik (Stufe 3, D12), keine PS5 (R13).
- Der Web-Leser und die Weboberfläche bleiben unverändert; die Medienseiten sind App-Seiten.
- „Für dich“ ist keine Empfehlung im Sinne eines Modells, sondern eine nachvollziehbare Auswahl mit Grund (R17).

## 12 Risiken

| Risiko | Wirkung | Gegenmaßnahme |
|---|---|---|
| Genres fehlen, weil Wikidata-Fakten noch nicht geholt sind | Genreband zeigt wenige Genres, Titel fehlen unter Genres | `title_facts::enqueue_backfill` läuft nach jedem Zuordnungslauf (`crates/symmedia/src/jobs.rs`) und holt die Fakten im Hintergrund; das Band zeigt die Anzahl je Genre, damit die Lücke sichtbar ist; Titel ohne Fakten bleiben unter „Alle“ |
| Sechs Tabs auf dem iPhone | Tab-Leiste wirkt eng, „Serien“ kann in den Mehr-Ordner rutschen | Abnahme auf iPhone 15 und iPhone SE im Simulator; falls nötig, Downloads endgültig nach „Aktivität“ und „Serien“ mit Filmen zusammenlegen, das wäre ein eigener Entscheid |
| Apple TV mit sechs Tabs und ohne Bereichsleiste | Fernbedienung erreicht Filterband oder letzte Reihe nicht | `focusSection()` um das Band, `tvFocusStop()` unter der letzten Reihe (D88), Abnahme im TV-Scheme |
| Große Bibliotheken | eine Antwort mit allen Titeln wird groß | Obergrenze 2000 Titel je Antwort mit `truncated: true`, Rest über die Suche; Messung mit 2000 Titeln im Test |
| Verlust der Anfragefunktion beim Umbau | Anfragen wären nicht mehr erreichbar | `DiscoverRow` und die Anfragewege bleiben, nur der Einstieg ändert sich; UI-Test „Anfrage aus der Medienseite“ in Phase 6 |
