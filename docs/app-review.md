# App-Prüfung: Demo-Modus und Review-Notizen

> Stand: 2026-11-14 · Gilt für: Client-App „Symaira Media“ (App-Store-Variante, D34) · Grundlage: R45, R54, D39, D75, ADR 0007

## Ergebnis zuerst

Die App braucht einen eigenen Server. Damit Apple sie ohne Server prüfen kann, hat sie einen Demo-Modus (D39): **Verbinden, „Ohne Server ausprobieren“, Demo starten**. Er zeigt Bibliothek, Abspielen, Weiterschauen, ein Buch mit Hörbuch, Profile mit Kinderprofil, Suche, Entdecken mit Wünschen und das Löschen des Kontos, alles mit Inhalten aus der App und ohne Netzverbindung. Eingereicht wird erst nach erneuter Rückfrage bei Daniel (D75, Spike S10).

## Was der Demo-Modus zeigt

| Bereich | In der Demo | Verhalten |
|---|---|---|
| Medienbereiche | eigene Tabs für Filme, Bücher und Hörbücher (D95) | Filme zeigt die 4 Filme der Blender Foundation mit Filter (Alle, Kinder) und Titelseite samt Namensnennung und Lizenzlink; „Serien“ fehlt, weil die Demo keine Serien enthält |
| Abspielen | 20-Sekunden-Clips aus der App | Direktwiedergabe der Datei im App-Bundle, Fortschritt alle 10 s, Weiterschauen |
| Bücher und Hörbücher | „Die Verwandlung“ von Franz Kafka (gemeinfrei) | eigene Bereiche Bücher und Hörbücher; Lesen der drei Kapitel und 150 s Hörbuch aus dem App-Bundle, Fortschritt je Format; auf Apple TV nur Hörbücher; nicht im Kinderprofil |
| Start | „Sintel“ bei 0:07 angefangen, „Die Verwandlung“ zu 13 % gelesen | Leerer Start wird so vermieden; zeigt Weiter, „Was gucken wir heute?“, Merkliste und „Neu dazugekommen“ |
| Profile | „Alex“ (Erwachsen), „Kinder“ (englisch „Kids“, Kind, bis 6 Jahre) | Kinderprofil sieht nur „Big Buck Bunny“ (Eltern-Freigabeliste), keine „Auch Neues“-Suche, keine Wünsche (R14, D63) |
| Suche und Anfragen | 5 weitere offene Blender-Filme über Suche → „Auch Neues“ im Bereich Filme | „Anfragen“ legt einen Wunsch an (D63: keine Preise, keine Quellen), Status „Wartet auf Freigabe“, Hinweis und Badge „Demo“: Wünsche bleiben auf diesem Mac |
| Konto | Konto „Demo“ | „Konto löschen“ funktioniert und beendet die Demo (5.1.1(v)) |
| Kennzeichnung | immer | Untertitel „Demo ohne Server“ im Fenstertitel, „Demo · Profil“ in der Seitenleiste, „· Demo“ im Player-Fenster |

Die Demo speichert nichts: kein Schlüsselbund, keine Einstellungen außer dem Erscheinungsbild, Ende mit „Demo beenden“, „Konto löschen“ oder dem Beenden der App. Ein `symmedia://`-Link aus dem Web beendet die Demo und führt zum Verbinden.

## Clips und Lizenzen

Die Clips baut `tests/apple/demo_clips.sh` aus den Originaldateien (SHA-256 im Skript): H.264 High, CRF 26, höchstens 1280 Pixel breit, AAC Stereo 128 kbit/s, Ein- und Ausblendung, Metadaten der Quelle entfernt. Sie liegen in `apple/Sources/SymmediaKit/DemoClips/` und gehen als Ressource in die App.

| Clip | Werk | Ausschnitt | Größe | Lizenz |
|---|---|---|---|---|
| `big-buck-bunny.mp4` | Big Buck Bunny (2008), © Blender Foundation | ab 2:00, 20 s, 1280×720 | 2 465 076 Byte | CC BY 3.0 |
| `elephants-dream.mp4` | Elephants Dream (2006), © Blender Foundation | ab 7:15, 20 s, 640×360 | 1 168 038 Byte | CC BY 2.5 |
| `sintel.mp4` | Sintel (2010), © Blender Foundation | ab 5:00, 20 s, 1280×546 | 3 267 482 Byte | CC BY 3.0 |
| `tears-of-steel.mp4` | Tears of Steel (2012), © Blender Foundation | ab 8:40, 20 s, 1280×534 | 3 054 072 Byte | CC BY 3.0 |

Zusammen 9 954 668 Byte. Die Namensnennung steht in der App auf jeder Titelseite der Demo und unter Einstellungen, „Clips in der Demo“. Die Ausschnitte wurden ohne Gewalt- und Schreckmomente gewählt. Wikidata-Kennungen der Filme sind echt; Altersfreigaben haben die Filme in Wikidata nicht, darum zeigt die Demo keine erfundene Freigabe.

Das Buch liegt in `apple/Sources/SymmediaKit/DemoBook/` (Herkunft und Befehle in der README dort), zusammen 1 109 163 Byte:

| Datei | Inhalt | Größe | Lizenz |
|---|---|---|---|
| `kapitel-1.xhtml` bis `kapitel-3.xhtml` | Text von Project Gutenberg #22367 ohne dessen Kopf, Fuß und Lizenz, an den Kapiteln I. bis III. geteilt | 124 898 Byte | gemeinfrei |
| `hoerbuch.m4a` | erste 150 s von Abschnitt 1 der LibriVox-Aufnahme, gelesen von Markus Wachenheim; AAC mono | 950 895 Byte | gemeinfrei |
| `cover.jpg` | Schrift auf Farbe, für die App gemacht, 600×900 | 32 423 Byte | eigenes Werk |

In der App steht beim Buch „Die Verwandlung · Franz Kafka · LibriVox, gelesen von Markus Wachenheim“ mit Link „Public Domain“ zur LibriVox-Seite, ohne Copyright-Zeichen.

## Prüfung im Repo

- `DemoServiceTests` (`swift test`): der ganze Demo-Pfad (Bibliothek, Titel, Abspielen mit Fortschritt, Wunsch, Profilwechsel, Abmelden) löst keine URLSession-Anfrage aus, Kontrollanfrage wird erkannt; Clips je 20 s, zusammen unter 12 MB; jede Namensnennung CC BY mit Lizenzlink, dazu die gemeinfreie des Buchs; Buch lesen und hören aus dem App-Bundle mit Fortschritt; Kinderprofil nur Freigabeliste, ohne Wünsche; Wünsche nicht doppelt; Weiterschauen und „gesehen“.
- `AppModelTests`: Demo ohne Server, Schlüsselbund unberührt, Kinderprofil ohne Entdecken, „Konto löschen“ beendet die Demo, ein Kopplungslink beendet sie.
- Abnahme mit der echten App ohne laufenden Server: Plan M3, Umsetzungsnotizen Phase 6.

## Review-Notizen für App Store Connect

Text zum Einfügen (englisch, Feld „Notes“ unter App Review Information). Kein Demo-Konto nötig; die Felder für Benutzername und Passwort bleiben leer, „Sign-in required“ aus.

```text
Symaira Media plays movies and series from a media server that each household runs itself
(open source, Docker on Linux or a Mac app). The app contains no content, no store and no
download or source management; adding media happens in the server's web interface.

To review without a server, use the built-in demo mode, which needs no network:
1. Launch the app. The "Connect to Your Server" screen appears.
2. Under "No Server Yet?" click "Start Demo".
3. Library: four open films by the Blender Foundation (Creative Commons Attribution).
   Open one and click "Play"; it plays a 20-second clip bundled with the app.
4. Home shows "Continue Watching" with the resume position.
   The tabs "Books" and "Audiobooks" hold a public-domain book (Kafka, "Die Verwandlung")
   to read and an excerpt of its LibriVox recording to listen to, both bundled with the app.
5. Settings (Cmd-,): switch to the profile "Kids" (age limit 6, no requests), switch back.
6. Discover: search "cosmos", click "Request". In the demo the request stays on this Mac.
7. Settings > Account > "Delete Account..." deletes the account; in the demo this ends the demo.
   With a real server it deletes the account, its profiles, history and devices
   (Guideline 5.1.1(v)). The server owner's own account cannot be deleted in the app.

"Demo" is shown in the window title and the sidebar the whole time. Clip credits are on
each title page and in Settings > "Clips in the Demo".

Local network: the app asks for local network access only on the connect screen, to find
the household's server via Bonjour (_symmedia._tcp). It collects no data and has no
analytics.
```

## Stand TestFlight (2026-11-11)

- App-Eintrag „Symaira Media“ (macOS, `com.symaira.media`, SKU `symaira-media`), Build 0.1.0 (1) verarbeitet, Exportangabe: keine nicht befreite Verschlüsselung (`ITSAppUsesNonExemptEncryption` false).
- Interne Gruppe „Intern“ mit Daniel, Testinformationen Deutsch und Englisch. Hochladen mit `scripts/testflight.sh macos|ios|selbstbau --upload`.
- Daniel hat das Einreichen für TestFlight freigegeben (D75 erfüllt), nicht für den App Store.

## Externe Beta-Prüfung (S10)

- Eingereicht 2026-11-12: Gruppe „Demo-Prüfung“, Build 0.1.0 (1), Review-Notizen von oben, kein Demo-Konto, Kontakt Daniel.
- Datenschutz-URL `https://symaira.com/#/privacy` (Abschnitt „Apps: Symaira Media“). Anbieter ist Daniels Einzelunternehmen, Impressum auf symaira.com.
- Wiederholen oder neuer Build: `m3/acceptance/asc_testflight.py --external` (Werte für `PRIVACY_URL` und `CONTACT_PHONE` innerhalb von `symvault run` per `env` setzen).
- Offen für den App Store (M4): Datenschutzangaben „keine Daten erfasst“, Paid Applications Schedule durch den Account Holder.

- Freigegeben 2026-11-12 (`betaReviewState APPROVED`), S10 damit bestanden.

## Stand TestFlight (2026-11-13)

- iOS 0.1.0 (3) und macOS 0.1.0 (3) der App-Store-Variante, Selbstbau iOS 0.1.0 (4) als „TestFlight Internal Only“; alle in der Gruppe „Intern“.
- Keine Einreichung zur App-Prüfung (D81).

## Externe Tester auf iPhone und iPad (ab 2026-12-31, D142)

- Gruppe „Familie“, extern, ohne öffentlichen Link. Build: `scripts/testflight.sh extern --upload` (ohne „Jetzt schauen“), reicht ihn auch zur Beta-Prüfung ein. Vorher die Notizen unten in App Store Connect eintragen, wenn sich die Demo geändert hat.
- Notizen für Apple:

```text
Symaira Media plays movies, series, books and audiobooks from a media server that each household
runs itself (open source, Docker on Linux or a Mac app). The app contains no content and no store.
It can keep files from the household's own server on the device for offline use, and a member with
that right can remove a title from the household's server. How media gets onto the server is managed
only in the server's web interface, not in this app.

To review without a server, use the built-in demo mode, which needs no network:
1. Launch the app. The "Connect to Your Server" screen appears.
2. Under "No Server Yet?" tap "Start Demo".
3. Movies: four open films by the Blender Foundation (Creative Commons Attribution). Open one and
   tap "Play"; it plays a 20-second clip bundled with the app.
4. Home shows "Continue" with the resume position. Books holds a public-domain book (Kafka, "Die
   Verwandlung") to read and an excerpt of its LibriVox recording, both bundled with the app.
5. Settings (gear): switch to the profile "Kids" (age limit 6, no requests) and back.
6. Movies, search (magnifying glass), "Also New", type "cosmos": "Request" records a wish. In the demo it stays on this device; with a
   real server the owner of the server decides about it.
7. Settings > "Delete Account…" deletes the account; in the demo this ends the demo.
   With a real server it deletes the account, its profiles, history and devices
   (Guideline 5.1.1(v)). The server owner's own account cannot be deleted in the app.

Settings show "Demo Mode" at the top, with "End Demo". Clip credits are on each title page and in
Settings under "Clips in the Demo".

Local network: the app asks for local network access only on the connect screen, to find the
household's server via Bonjour (_symmedia._tcp). It collects no data and has no analytics.
```
