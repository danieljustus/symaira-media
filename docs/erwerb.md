# Erwerb, Import und Aufräumen (M2a, M2b)

> Stand: 2026-12-01 · gilt für den Server aus den Meilensteinen M2a und M2b samt Stufe 2. Installation: [installation.md](installation.md)

Symaira Media sucht Gewünschtes bei deinen eigenen Indexern, lädt mit der eingebauten Usenet- oder Torrent-Engine oder über deinen Download-Client, prüft jede Datei und legt sie in die Bibliothek. Gesehenes räumt es nach deinen Regeln über einen Papierkorb auf. Indexer, Tracker oder andere Quellen bringt Symaira Media nicht mit.

## Ablauf

1. **Wunsch:** unter Entdecken (Filme aus Wikidata, Serien aus TVmaze) oder auf der Titelseite. Ohne das Recht „ohne Freigabe holen“ entsteht eine Anfrage, die jemand mit „Wünsche freigeben“ unter Anfragen annimmt; auf der Startseite und in der App steht für diese Konten, wie viele warten. Kontingente gelten rollierend je Art; ist eins aufgebraucht, nennt die Seite den Zeitpunkt des nächsten möglichen Wunsches.
2. **Suche:** sofort nach der Freigabe, danach regelmäßig über RSS. Die Suche fragt zuerst nach der Kennung (IMDb, TVmaze); findet ein Indexer darunter nichts, fragt sie ihn mit dem Namen. RSS nutzt höchstens die Hälfte eines Tageslimits, der Rest bleibt für Suchen. Jede Fundstelle wird gegen die Regeln geprüft; warum ein Release gewählt oder abgelehnt wurde, steht unter Erwerb beim Wunsch.
3. **Download:** das gewählte Release geht an einen aktiven Download-Weg der passenden Art. Fehlt der, nimmt der Server das nächste zulässige Release.
4. **Import:** echtes `ffprobe` prüft die fertige Datei (Videocodec, Auflösung, jede Pflichtsprache als Tonspur). Eine Ablehnung sperrt das Release, entfernt den Download beim Client und sucht weiter; die Datei kommt nie in die Bibliothek. Sonst landet sie als `Name (Jahr)/Name (Jahr).ext` bzw. `Name/Staffel NN/Name - SxxEyy.ext`.
5. **Ankunft:** Fertige Wünsche stehen auf der Startseite und in den Apps unter „Deine Wünsche sind da“, bis das Profil sie anfängt oder als gesehen markiert. iPhone und iPad melden sie außerdem als Mitteilung, sobald die App sie im Hintergrund findet; das kann Stunden dauern, weil iOS den Zeitpunkt bestimmt.
6. **Aufräumen:** Regeln unter Aufräumen legen Gesehenes nach einer Frist in den Papierkorb; endgültig gelöscht wird erst nach 7 Tagen.

## Regeln

| Regel | Wo | Wirkung |
|---|---|---|
| Pflicht- und Wunschsprachen | Medienordner, je Bibliothek | Pflicht: ohne diese Tonspur kein Import. Wunsch: bevorzugt bei der Wahl. Ein Release ohne Sprachkürzel im Namen gilt als Originalsprache der Serie (TVmaze), sonst als Englisch |
| Qualitätsprofil | Erwerb | harte Grenzen (Auflösung, Quelle, Größe je Film oder Folge) vor Vorlieben; danach zählen Auflösung, Datenrate, HDR, Dolby Vision und Tonformat, hochgerechnete Fassungen haben keinen Vorteil. Die Knöpfe „Sparsam“, „Standard“ und „Kino“ (4K bis 40 GB je Film) füllen das Formular, gespeichert wird erst mit „Speichern“. Legst du ein zweites Profil an, wählst du darunter für jede Film- und Serienbibliothek, welches gilt, etwa „Kino“ nur für Filme. „Vorhandene Filme ersetzen“ holt nach und nach bessere Fassungen, solange genug Platz ist und kein Indexer pausiert; die alte Datei kommt in den Papierkorb. Getauscht wird nur gegen denselben Film in voller Länge mit allen Sprachen, und nie, während ihn jemand schaut (D133) |
| Geräteprofile | Assistent Schritt 3 oder Erwerb | was deine Geräte abspielen; daraus folgen die erlaubten Videocodecs. AV1 und VVC sind immer ausgeschlossen |
| Sperrliste | Erwerb | gesperrte Releases werden nie wieder gewählt |
| Torrent | Erwerb, Download-Wege | aus, bis du es einschaltest; bis dahin fragt die Suche keine Torznab-Indexer |

**Bücher und Hörbücher (Stufe 2):** Ein Buchwunsch nennt ein Werk und ein Format. Die Suche fragt die Buchkategorie des Indexers (7020 E-Book, 3030 Hörbuch) mit „Nachname Titel“. Ein Release passt, wenn sein Name den Titel als Wortfolge und den Nachnamen eines Autors enthält; dann zählt der Container (E-Book: EPUB vor PDF, MOBI und AZW3 nie, weil der Leser sie nicht öffnet; Hörbuch: M4B vor MP3 vor FLAC, AAC, Opus), eine angegebene Sprache gegen die Pflichtsprachen der Bibliothek und „ungekürzt“ vor „gekürzt“. Qualitätsprofile und Codecs gelten für Bücher nicht. Der Import prüft das EPUB (lesbar, ohne DRM) oder die Tonspur und legt die Dateien unter `Autor/Titel/` in den Ordner des Formats; das Werk bekommt die Kennung des Wunschs oder geht im Werk auf, das sie schon hat.

## Indexer

Unter Erwerb trägst du Newznab- oder Torznab-Indexer mit Adresse und API-Schlüssel ein. Der Schlüssel liegt verschlüsselt im Geheimnisspeicher und erscheint nirgends wieder. Je Indexer gibt es ein Tageslimit und ein Grab-Limit (gezählt je UTC-Tag). Antwortet ein Indexer mit HTTP 429 oder meldet sein Limit, pausiert der Server ihn mit Grund und Ende; „Pause beenden“ hebt sie von Hand auf. Verbietet ein Indexer in seinen Regeln das Streamen aus dem Usenet, schalte bei ihm „Spielt schon beim Laden“ aus: Was von dort kommt, spielt dann erst nach dem Laden, und „Jetzt schauen“ lässt es aus (D136).

Manche Indexer erlauben das Laden nur für das Mitglied selbst und verbieten Wunschsysteme für andere Personen. Dafür gibt es je Indexer **Nur für Wünsche des Besitzers**: Eingeschaltet fragt ihn der Server für Wünsche anderer Konten weder bei der Suche noch über RSS und holt dort auch nichts, selbst wenn du den Wunsch freigibst. Diese Wünsche laufen über die übrigen Indexer; gibt es keinen, bleiben sie offen. Lies die Regeln deiner Indexer, bevor du andere einlädst (D141).

## Direktquellen für Bücher (D93)

E-Book-Wünsche kann zusätzlich eine **Direktquelle** erfüllen: ein Host, der die EAPI spricht, mit deinem eigenen Konto. Symaira Media bringt keine Adresse, keinen Spiegel und kein Konto mit, nennt keinen Dienst und schaltet nichts von allein ein. Den Abschnitt findest du unter Erwerb im erweiterten Blick (D76).

Du trägst Bezeichnung, Adresse (`http://` oder `https://`) und E-Mail mit Passwort ein. Das Passwort liegt verschlüsselt im Geheimnisspeicher und erscheint nie wieder; beim Bearbeiten bleibt es, wenn das Feld leer bleibt. „Verbindung prüfen“ fragt die Quelle ohne Konto, meldet sich an und liest das Tageskontingent, das die Liste als „gebraucht/vorhanden“ zeigt. „Pausieren“ nimmt eine Quelle aus der Suche, ohne sie zu löschen; „Entfernen“ löscht Adresse und Konto.

Die Wunschsuche fragt aktive Quellen bei E-Book-Wünschen mit „Nachname Titel“ (EPUB zuerst, dann PDF; Hörbücher kommen nicht über Direktquellen). Treffer laufen durch dieselbe Buch-Entscheidung wie Indexer-Funde und werden wie jeder andere Buchdownload geprüft und unter `Autor/Titel/` abgelegt. Ist das Tageskontingent erschöpft, pausiert sich die Quelle bis zum nächsten Tag und nennt den Grund. Antwortet die Quelle mit einer Webseite statt der Datei (Anti-Bot), wird das verworfen und nicht umgangen (R35).

## Download-Wege

SABnzbd, NZBGet und qBittorrent, je mit Adresse, Zugangsdaten und Kategorie (Voreinstellung `symmedia`). Sieht der Client seine fertigen Dateien unter einem anderen Pfad als der Server, gibt die **Pfadabbildung** an, wie sie zusammenpassen, zum Beispiel `/downloads` (im Client) → `/downloads` (im Symaira-Container). Mit Docker hängst du dafür den Download-Ordner des Clients zusätzlich ein (Beispiel in `deploy/compose.yaml`).

Usenet-Dateien auf demselben Datenträger werden umbenannt, alles andere kopiert und per SHA-256 geprüft; Torrents seeden weiter. „Verbindung prüfen“ testet Adresse und Zugangsdaten.

## Eingebaute Engines (M2b)

Unter Erwerb, Karte „Eingebaute Engines“, oder im Einrichtungsassistenten (Schritt 3) lädt Symaira Media selbst, ohne SABnzbd, NZBGet oder qBittorrent. Beide Engines sind Download-Wege wie die externen Clients; der Server nimmt den Weg mit der kleinsten Priorität, der zum Protokoll passt.

**Usenet:** Download-Ordner angeben, dann deinen Newsserver mit Adresse, Port (leer: 563 mit TLS, sonst 119), Benutzer, Passwort und Verbindungen. Das Passwort liegt verschlüsselt im Geheimnisspeicher, die Seite zeigt nur „Passwort gespeichert“; beim Bearbeiten bleibt es, wenn das Feld leer bleibt. TLS vertraut nur öffentlich anerkannten Zertifikaten. Ein zweiter Server mit höherer Priorität holt nur Artikel, die dem ersten fehlen. Nach dem Download prüft und repariert die Engine mit PAR2 (Reparaturbände lädt sie nur, wenn etwas fehlt), entpackt RAR- und 7z-Archive, auch Archive in Archiven, und räumt Archive und PAR2-Dateien weg. Das Passwort eines verschlüsselten Archivs nimmt sie aus der NZB oder aus `{{…}}` im Namen des Release; passt keines, endet der Download möglichst nach dem ersten Artikel statt nach dem letzten. Ein nicht reparierbares Release wird gesperrt, die Suche geht weiter. Nach einem Neustart lädt sie nur den Rest.

**Sofort schauen (D99):** Lädt die eingebaute Usenet-Engine einen gewünschten Film, kannst du ihn meist schon nach wenigen Sekunden abspielen. Die Engine holt zuerst den Anfang jeder Datei, der Server prüft den Film wie beim Import (Sprache, Codec, Auflösung) und legt ihn vorläufig in der Bibliothek an. Während du schaust, lädt die Engine zuerst die Stelle, an der du gerade bist; springst du weit nach vorn, wartet der Player kurz. Der Download läuft dabei zu Ende, wird repariert, entpackt und wie immer importiert; Fortschritt und Weiterschauen bleiben erhalten. Fehlt ein Artikel bei allen Newsservern, siehst du an der Stelle einen kurzen Bildfehler, die fertige Datei repariert PAR2. Das klappt für Matroska, MP4 und MOV mit Index, als Einzeldatei, in RAR (auch verschlüsselt, wenn das Passwort dabei ist) und in 7z, solange der Film darin nicht gepackt ist, für Filme und für Releases genau einer Folge (D134). Staffelpakete, externe Download-Clients und Ersatz in besserer Qualität laden wie bisher erst ganz.

**Jetzt schauen (D108, D134):** Der Knopf steht bei Filmen und einzelnen Folgen, die noch fehlen, auch bei Folgen einer Serie, die schon gewünscht ist; der Wunsch bleibt danach bestehen. Der Server sucht, nimmt die beste Fassung und startet nach wenigen Sekunden. Läuft sie nicht, versucht er von selbst die nächste, höchstens sechs. Solange jemand schaut, lädt er nur so viel gleichzeitig, wie die Leitung braucht: Der Player wartet immer auf ein bestimmtes Stück, und das kommt am schnellsten, wenn es die Leitung nicht mit vierzig anderen teilt (D135). Liegt das Laufwerk für Downloads an der Speicherreserve, sagt der Knopf das sofort.

**Torrent:** Torrents sind gesperrt, bis du den Haken „Torrent“ unter Download-Wege setzt. Für die Engine gibst du Download-Ordner, Port für Peers (Vorgabe 6881, im Router freigeben; UPnP bleibt aus) und auf Wunsch ein Netzwerkgerät an, zum Beispiel `wg0` für ein VPN. Fehlt das Gerät, startet die Engine nicht und lädt nichts ungebunden. Seeden endet beim Verhältnis (Vorgabe 1,0) oder nach der Seed-Zeit (Vorgabe 1440 Minuten), je nachdem, was zuerst erreicht ist. Die Datei in der Bibliothek ist eine Kopie und bleibt unberührt; den Ordner des Torrents entfernt die Engine erst nach dem Import. DHT kannst du für private Tracker ausschalten. Mit Docker gibst du den Port frei, zum Beispiel `-p 6881:6881`.

`GET /api/v1/status` zeigt unter `engines` beide Engines mit Ordnern, Newsservern, offenen Downloads und dem Port der Torrent-Engine, `GET /api/v1/errors` jeden Newsserver, dessen letzte Prüfung scheiterte.

## Übernahme aus Sonarr, Radarr, Prowlarr oder Mediarium

Unter Übernahme liest Symaira Media die Quelle nur lesend (nur GET) und zeigt eine Vorschau: Wünsche, Indexer, Download-Wege, Sperrliste, Ordner. Übernommen wird genau diese Vorschau. Verdeckte Schlüssel trägst du dabei ein; Indexer und Download-Wege ohne Schlüssel bleiben aus. Titel, die sich nicht über Wikidata oder TVmaze auflösen lassen, stehen mit Grund in der Antwort.

Nach der Übernahme läuft der **Schattenbetrieb**: Suche und Entscheidung laufen, aber nichts wird übergeben. So vergleichst du in Ruhe mit dem alten System. Der Haken unter Erwerb schaltet um.

## Aufräumen und Papierkorb

Eine Regel nennt Frist, Mengengrenze je Lauf und Frische des Fremdverlaufs (Voreinstellung 1 Tag, 50 Dateien, 48 Stunden). „Behalten“ auf der Titelseite und angefangene Filme bleiben. Die Vorschau zeigt, was jetzt ginge; „Jetzt aufräumen“ legt genau das in den Papierkorb, automatische Regeln laufen stündlich.

- **Fremdverlauf:** Plex, Jellyfin und Emby lassen sich als Quelle eintragen, damit dort Gesehenes zählt. Ist eine eingetragene Quelle unvollständig oder älter als die Frische-Grenze, ist das Aufräumen gesperrt und nennt den Grund.
- **Papierkorb:** `.symmedia-trash/` im Bibliotheksordner, also auf demselben Datenträger; Wiederherstellen überschreibt nie etwas. Jede Dateioperation steht vorher im Journal; scheitert sie, bleibt der Eintrag offen, die Datei liegt unverändert, und unter Aufräumen erscheint er zur Prüfung.

## Agenten

Agentenschlüssel lesen Warteschlange, Gründe, Regeln, Indexer, Fehler, Journal und Aufräumvorschau und schlagen Wünsche, Aufräumen und Wiederholungen vor, immer mit Begründung. Freigeben kann nur ein Mensch im Web. Befehle: [installation.md](installation.md#agenten-cli-und-mcp).

## Fehlermeldungen

| Meldung | Ursache | Abhilfe |
|---|---|---|
| `language_missing (file eng, missing ger)` | Datei ohne Pflichtsprache | nichts; Release ist gesperrt, die Suche geht weiter |
| `paused: HTTP 429` am Indexer | Indexer drosselt | Pause läuft von selbst ab oder unter Erwerb „Pause beenden“ |
| `shadow mode: decisions only` | Schattenbetrieb nach der Übernahme | unter Erwerb umschalten |
| `cleanup_blocked` | Fremdverlauf unvollständig oder zu alt | Quelle unter Aufräumen prüfen und abrufen |
| `the client no longer knows this download` | Download im Client von Hand entfernt | Release wird gesperrt, die Suche geht weiter |
| `not repairable: N more PAR2 recovery blocks needed, M left in the release` | Usenet-Release mit zu vielen fehlenden Artikeln | nichts; Release ist gesperrt, die Suche geht weiter |
| `encrypted archive` | Release mit einem Passwort, das weder in der NZB noch im Namen steht | nichts; Release ist gesperrt |
| `compressed archive` | der Film ist im Archiv gepackt | nichts; er lädt ganz und spielt nach dem Import, „Jetzt schauen“ nimmt die nächste Fassung |
| `N of M articles are on none of the news servers, no PAR2 to repair them` | Artikel auf keinem Newsserver und keine PAR2-Dateien | zweiten Newsserver mit höherer Priorität eintragen; das Release ist gesperrt |
| `login rejected (481 …)` am Newsserver | Benutzer oder Passwort falsch | unter Erwerb beim Newsserver korrigieren und prüfen |
| `TLS: invalid peer certificate: UnknownIssuer` | Newsserver mit selbst ausgestelltem Zertifikat | Port ohne TLS des Anbieters nutzen oder Anbieter fragen |
| `torrent engine cannot start (bound to wg0): …` | Netzwerkgerät fehlt, etwa VPN aus | VPN starten; die Downloads warten so lange |
