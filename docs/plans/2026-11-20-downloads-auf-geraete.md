# Downloads auf Geräte (R31, D87)

Stand 2026-11-20. Auftrag: Titel auf iPhone, iPad und Mac herunterladen, damit Serien und Bücher zum Beispiel im Flugzeug ohne Verbindung laufen.

## Ergebnis

| Was | Wie |
|---|---|
| Film, Folge | Knopf „Laden“ auf der Titelseite und in jeder Folgenzeile; je Staffel „Staffel laden“ |
| E-Book, Hörbuch | Knopf „Laden“ in der Formatkarte; mehrteilige Hörbücher laden alle Dateien |
| Seite „Downloads“ | eigener Tab (iPhone, iPad) bzw. Seitenleiste (Mac), nach Titel gruppiert, Fortschritt, Abbrechen, Entfernen, belegter Speicher; ohne Server die Startseite |
| Wiedergabe | geladene Titel spielen immer vom Gerät, auch mit Server |
| Fortschritt | geht wie bisher an den Server; ohne Server bleibt er auf dem Gerät und wird beim nächsten Kontakt nachgereicht |

## Technik

- Videos: `POST /api/v1/playback` mit den Fähigkeiten des Geräts, also dieselbe Entscheidung wie beim Streamen. `direct` lädt die Datei per Hintergrund-`URLSession`, alle anderen Modi laden den HLS-Strom per `AVAssetDownloadURLSession` (Hintergrund) als `.movpkg`. Der Wiedergabeplatz am Server endet nach dem Download.
- Bücher: `POST /api/v1/files/{id}/open`, dann die ganze Datei. EPUBs entpackt `ZipArchive` (Apple Compression, nur stored und deflate, Schutz gegen Pfade außerhalb des Ordners); der Reader bedient `symbook://` dann aus dem Ordner, wie schon beim Demo-Buch.
- Katalog: `OfflineCatalog` als JSON unter Application Support, vom Backup ausgenommen; Pfade relativ zum Home-Ordner, weil sich der App-Container auf iOS verschiebt.
- Profile: jeder Download gehört dem Profil, das ihn lädt; ohne Server gilt das zuletzt aktive Profil.
- Abmelden, Widerruf, anderer Server: alle Downloads und lokale Stände werden gelöscht.
- Server: unverändert. Laden zählt während des Downloads als Wiedergabe (Stream- und Umwandlungsgrenzen gelten).

## Prüfung

- Unit-Tests: `OfflineTests` (Katalog, Profiltrennung, Fortschritt, EPUB-Entpacken inkl. Zip-Slip), `DownloadTests` (Offline-Start, Nachsenden, Abmelden).
- Gegen echten Server (`make apple-integration`): `OfflineIntegrationTests` lädt den HLS-Strom eines Testfilms, prüft `isPlayableOffline`, Laufzeit und Wiedergabe ohne Server und entpackt ein EPUB passend zur Lesereihenfolge.

## Grenzen

- Kein `handleEventsForBackgroundURLSession` im App-Delegate: Downloads laufen im Hintergrund weiter, die App erfährt das Ende beim nächsten Öffnen.
- Nach Beenden der App per Wischen bricht iOS laufende Downloads ab; sie stehen dann als „unterbrochen“ mit „Erneut laden“.
- Beim Nachreichen gewinnt der zuletzt gesendete Stand am Server (der Server kennt keinen Zeitstempel des Geräts).
- Kein eigenes Recht `play.download`; falls nötig, später serverseitig ergänzen.
- Apple TV bekommt keine Downloads.
