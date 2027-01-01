# Installation und Betrieb (M1 bis M4, Stufe 2)

> Stand: 2026-12-24 · gilt für den Server aus den Meilensteinen M1 bis M4 und Stufe 2 (Bücher und Hörbücher): Docker auf Linux amd64 oder arm64, Menüleisten-App auf dem Mac (Apple-Chip)

## In fünf Minuten

1. Image laden oder bauen (Abschnitt „Image“).
2. In `deploy/compose.yaml` den Pfad `/srv/media` durch den Ordner ersetzen, in dem deine Filme und Serien liegen sollen.
3. `docker compose -f deploy/compose.yaml up -d`
4. Im selben Netz `http://<server>:8484` öffnen, Name und Passwort eingeben, „Einrichten“. Sprache, Land und Tonsprachen übernimmt der Server aus dem Browser.
5. Der Server legt in `/media` die Ordner `Filme`, `Serien`, `Bücher` und `Hörbücher` an (englische Oberfläche: `Movies`, `TV Shows`, `Books`, `Audiobooks`). Kopiere oder verschiebe deine Medien hinein; sie erscheinen nach wenigen Sekunden von selbst in der Bibliothek.

Wer etwas anderes will, klappt im Assistenten „Erweiterte Einstellungen“ auf: Speicherort, Ordnernamen, Sprache, Land und Tonsprachen. Vorhandene Ordner an anderer Stelle, Download-Wege, Geräteprofile, Übernahme, Aufräumen und Server-Einstellungen findest du nach der Einrichtung unter **Einstellungen, Erweiterte Ansicht** (D76). Ohne diesen Schalter zeigt die Seitenleiste nur Bibliothek, Entdecken, Anfragen, Personen und Einstellungen; jede Seite bleibt aber über ihre Adresse erreichbar.

Neue oder gelöschte Dateien bemerkt der Server über die Ordnerüberwachung; auf Netzlaufwerken und in Docker auf dem Mac, wo das nicht geht, spätestens nach 30 Minuten.

Wünsche, Indexer, Download-Wege samt eingebauter Engines, Import, Aufräumen und die Übernahme aus Sonarr, Radarr, Prowlarr oder Mediarium beschreibt [erwerb.md](erwerb.md).

Die Ersteinrichtung klappt nur aus dem lokalen Netz. Wer den Server zuerst einrichtet, wird Eigentümer.

## Mac: Symaira Media Server

Auf einem Mac mit Apple-Chip (macOS 15 oder neuer) läuft der Server ohne Docker als Menüleisten-App (ADR 0008). Sie bringt `symmedia`, ein eigenes LGPL-`ffmpeg` mit VideoToolbox (Umwandlung über den Grafikchip) und `ffprobe` mit.

1. `Symaira-Media-Server-<Version>.dmg` öffnen und „Symaira Media Server“ in den Ordner „Programme“ ziehen.
2. Die App starten. Sie erscheint nur in der Menüleiste und öffnet beim ersten Start den Assistenten im Browser. Nach Name und Passwort liegt dein Medienordner unter `~/Symaira Media` mit `Filme` und `Serien`; „Medienordner öffnen“ im Menü zeigt ihn im Finder.
3. macOS fragt, ob die App im lokalen Netzwerk suchen darf: **Erlauben**, sonst finden die Apps den Server nicht per Bonjour. Liegen Medien auf einem externen Laufwerk oder in „Filme“, fragt macOS beim ersten Zugriff ebenfalls; auch das erlauben.
4. Im Menü „Beim Anmelden starten“ einschalten, damit der Server nach einem Neustart wieder läuft.

| Was | Wo |
|---|---|
| Filme und Serien | `~/Symaira Media/Filme` und `~/Symaira Media/Serien` (anderer Ort im Assistenten unter „Erweiterte Einstellungen“) |
| Datenbank, Sicherungen | `~/Library/Application Support/Symaira Media` |
| Protokoll | `~/Library/Logs/Symaira Media/server.log` (Menü „Erweitert, Protokoll im Finder zeigen“) |
| Schlüssel des Geheimnisspeichers | Schlüsselbund „Anmeldung“, Dienst `dev.symaira.media-server`; gehört zur Sicherung dazu (ADR 0009) |
| Port | 8484; ist er belegt, nimmt die App den nächsten freien (bis 8494) und behält ihn |

Das Menü zeigt „Symaira Media öffnen“, „Medienordner öffnen“ und „Beim Anmelden starten“. Unter „Erweitert“ liegen die Adressen im Heimnetz (Bonjour-Name und IPv4 von WLAN oder Ethernet) zum Kopieren, Neustart, Protokoll und Updates. Beenden über das Menü stoppt auch den Server; stürzt die App ab, beendet sich der Server von selbst (`--exit-with-parent`). Die Lizenztexte liegen in der App unter `Contents/Resources/licenses/`, die genauen ffmpeg-Quellen in `licenses/ffmpeg/BUILDINFO.txt`; `scripts/build-ffmpeg-macos.sh` baut ffmpeg nach, `scripts/package-server-macos.sh` die App samt DMG.

## Image

Vor dem ersten Release gibt es kein öffentliches Image. Zwei Wege:

```sh
# aus dem Quellcode (Linux oder Mac mit Docker)
docker buildx build --platform linux/amd64 -t symmedia:latest --load .

# fertiges Archiv übernehmen
docker load -i symmedia-m1-amd64.tar
```

Das Image enthält `symmedia`, `ffmpeg` und `ffprobe` in einer LGPL-Fassung (Lizenzen in `/usr/share/doc/`, dort auch die unRAR-Lizenz der eingebauten Usenet-Engine). Der Server läuft als Benutzer mit UID 1000. Nur zum Schauen reichen die Medien lesend; Import und Aufräumen (M2a) brauchen Schreibrecht für UID 1000.

Wer `symmedia` ohne Docker und ohne die Mac-App startet, braucht `ffmpeg` und `ffprobe` ab Fassung 6.1. Mit 5.1 (Debian 12) überlappen sich Tonpakete benachbarter Abschnitte (#95); der Server warnt dann beim Start im Protokoll.

## Ordner im Container

| Pfad | Inhalt | Sichern |
|---|---|---|
| `/data` | Datenbank `symmedia.db`, Sicherungen unter `backups/` | ja |
| `/config` | Schlüssel `secret.key` für den Geheimnisspeicher | ja, getrennt von `/data` |
| `/media` | deine Filme und Serien in `Filme` und `Serien` (legt die Einrichtung an, `SYMMEDIA_MEDIA_ROOT`), Papierkorb `.symmedia-trash/` im Bibliotheksordner | eigene Sicherung |
| `/downloads` (optional) | Arbeitsordner der eingebauten Engines und fertige Downloads externer Clients | nein |

Der Schlüssel verschlüsselt Geheimnisse wie TOTP-Schlüssel. Ohne ihn startet der Server mit einer zurückgespielten Datenbank nicht. Bewahre `secret.key` deshalb getrennt auf, zum Beispiel im Passwortmanager. Statt der Datei geht auch die Umgebungsvariable `SYMMEDIA_SECRET_KEY` mit 64 Hex-Zeichen.

## Sichern und Zurückspielen

```sh
# Sicherung im laufenden Betrieb, landet in /data/backups/
docker compose -f deploy/compose.yaml exec symmedia symmedia backup

# Zurückspielen: Server stoppen, Archiv einspielen, starten
docker compose -f deploy/compose.yaml stop symmedia
docker compose -f deploy/compose.yaml run --rm symmedia restore /data/backups/backup-<zeit>.db
docker compose -f deploy/compose.yaml start symmedia
```

Das Zurückspielen behält die vorige Datenbank unter `backups/before-restore-*.db`. Passt der Schlüssel nicht, bricht es ab und ändert nichts. Vor jedem Update mit Datenbankänderung legt der Server selbst eine Sicherung `backups/pre-migration-*.db` an. Eine Datenbank aus einer neueren Version öffnet eine ältere Version nicht.

## Update

```sh
docker compose -f deploy/compose.yaml pull   # bzw. neues Image laden oder bauen
docker compose -f deploy/compose.yaml up -d
```

Zurück zur vorigen Version, zum Beispiel weil etwas nicht läuft: Server stoppen, in `deploy/compose.yaml` das vorige Image eintragen, mit ihm die Sicherung von vor dem Update einspielen und starten. Was seit dem Update dazukam (Stände, Wünsche), ist dann nicht dabei. Ohne Datenbankänderung gibt es keine solche Sicherung, dann genügt das vorige Image.

```sh
docker compose -f deploy/compose.yaml run --rm symmedia restore /data/backups/pre-migration-<stand>-<zeit>.db
```

## Untertitel

Der Player bietet jede Textspur einer Datei an, dazu jede `.srt`- oder `.vtt`-Datei, die neben dem Video liegt und dessen Namen trägt: `Film (2010).de.srt`, mit Zusatz `Film (2010).de.forced.srt` (nur fremdsprachige Stellen und Schilder) oder `Film (2010).en.sdh.srt` (für Hörgeschädigte). Ohne Sprachkürzel heißt die Spur „Untertitel“. Versteht das Profil die Sprache des Tons, erscheinen nur die erzwungenen von selbst, sonst die in seiner ersten Sprache, die es gibt. Untertitel aus Bildern (Blu-ray, DVD) zeigt der Player nicht; eine passende `.srt` daneben hilft.

## Weiterschauen

Ist eine Folge zu Ende, steht unter „Weiter“ (im Web „Weiterschauen“) die nächste, je Serie ein Eintrag; „Abspielen“ auf der Serienseite startet dieselbe Folge. Schon woanders gesehen? In den Apps lange auf die Folge drücken und „Als gesehen markieren“ wählen, im Web der Haken neben „Abspielen“; derselbe Weg nimmt es zurück. „Aus ‚Weiter‘ entfernen“ (Langdruck auf die Kachel, im Web das ×) löscht keine Datei. Alles gilt nur für das eigene Profil.

## Bücher und Hörbücher

E-Books (EPUB, PDF) gehören in `Bücher`, Hörbücher (M4B, M4A, MP3, AAC, Ogg, Opus, FLAC) in `Hörbücher`, am besten als `Autor/Titel/Datei`. Ein Hörbuch aus mehreren Dateien liegt in einem Ordner und gilt als ein Format. Der Server liest Titel, Autoren, Sprache, ISBN und Kapitel aus den Dateien und führt E-Book und Hörbuch desselben Buchs zu einem Werk mit zwei Formaten zusammen; offene Quellen (Wikidata, Open Library) ergänzen Jahr und Kennungen nur, wenn sie sicher passen. Kopiergeschützte EPUBs (DRM) zeigt die Bibliothek mit Hinweis, öffnet sie aber nicht. Bücher ohne Altersfreigabe bleiben für Kinderprofile verborgen, bis du auf der Werkseite ein Alter setzt.

- **Lesen und Hören:** im Web unter `/read/…` und `/listen/…`, in der App über die Werkseite. Der Stand gilt je Profil und Format; wer im E-Book bis Kapitel 3 gelesen hat, bekommt im Hörbuch „Weiter ab Kapitel 3“ angeboten (und umgekehrt), wenn beide dieselben Kapitel haben.
- **Calibre:** einen Calibre-Ordner (`Autor/Titel (123)/…` mit `metadata.opf`) unter Einstellungen, Erweiterte Ansicht, Medienordner als Bibliothek der Art „Bücher“ hinzufügen. Die Angaben aus `metadata.opf` gewinnen gegen die Datei. Calibre-Web brauchst du danach nicht mehr; der Ordner kann bleiben, wo er ist.
- **Audiobookshelf:** unter **Übernahme** (erweiterte Ansicht) Adresse und API-Token eines Administrators eintragen und „Lesen“: Der Server zeigt die Buchbibliotheken mit ihren Ordnern und die Nutzer. Er legt für die Ordner Bibliotheken an, du wählst je Nutzer ein Profil, „Übernehmen“ holt den Hörfortschritt. Audiobookshelf wird nur gelesen, nie verändert; ein neuerer Stand hier wird nie überschrieben. E-Book-Positionen übernimmt der Server nur als „fertig gelesen“.
- **Wünschen:** im Web unter Entdecken, Reiter „Bücher“, in der App unter Entdecken im Bereich Bücher oder Hörbücher (mit dem Recht „Bücher wünschen“ und einer Buch- oder Hörbuchbibliothek): je Werk „E-Book anfragen“ oder „Hörbuch anfragen“; fehlende Formate auch auf der Werkseite unter „Weitere Formate“. Steht ein Buch nicht in den Treffern, fragst du es im Web unter der Trefferliste („Buch nicht dabei?“) mit Titel und Autor an. Indexer bekommen dafür die Kategorien 7020 (E-Book) und 3030 (Hörbuch), änderbar je Indexer. Der Import legt die Dateien unter `Autor/Titel/` in den passenden Ordner ([erwerb.md](erwerb.md)).

## Apps im Heimnetz finden den Server (Bonjour)

Der Server meldet sich im lokalen Netz als `_symmedia._tcp` an, damit die Apps ihn ohne Adresse finden. Den Namen, unter dem er erscheint, legst du unter Server fest; die Bonjour-Anzeige übernimmt ihn nach dem nächsten Start. Bonjour reicht nur so weit wie das lokale Netz:

- **Docker unter Linux:** Im üblichen Bridge-Netz (so ist `deploy/compose.yaml` voreingestellt) bleibt die Anzeige im Netz des Containers, die Apps finden den Server nicht. Mit `network_mode: host` sind sie sichtbar: in der Compose-Datei die Zeile einkommentieren und den Block `ports:` entfernen. Der Server lauscht dann direkt auf Port 8484 des Rechners; eine Firewall muss 8484/TCP und 5353/UDP (mDNS) im Heimnetz durchlassen.
- **Docker auf dem Mac** (Docker Desktop, OrbStack, Colima) kann sich nicht anmelden, auch nicht mit `network_mode: host`, weil Docker dort in einer virtuellen Maschine läuft. Der unterstützte Weg ist die [Mac-App](#mac-symaira-media-server); sonst gibst du in den Apps die Adresse ein.
- Läuft der Server in einem Container-Netz, steht beim Start einmal im Protokoll: `bonjour: running in a container network, apps in the LAN will not find this server; use host networking or enter the address`. Die Erkennung schätzt nach den Netzschnittstellen und den üblichen Docker-Adressen; bei eigenen Docker-Netzen kann der Hinweis fehlen.
- **Ohne Anzeige** gibst du in der App die Adresse ein, etwa `http://192.0.2.10:8484` mit der Adresse deines Rechners. Findet die App nach ein paar Sekunden nichts, sagt sie das und sucht weiter.
- **Anzeige vom Host aus,** wenn das Bridge-Netz bleiben soll: Der Rechner, auf dem Docker läuft, kann den veröffentlichten Port selbst anmelden. Auf dem Mac, solange der Befehl läuft: `dns-sd -R "Symaira Media" _symmedia._tcp local 8484`. Unter Linux mit Avahi als Datei `/etc/avahi/services/symmedia.service`:

  ```xml
  <?xml version="1.0" standalone="no"?>
  <!DOCTYPE service-group SYSTEM "avahi-service.dtd">
  <service-group>
    <name>Symaira Media</name>
    <service><type>_symmedia._tcp</type><port>8484</port></service>
  </service-group>
  ```

- **Mehrere Netze:** `SYMMEDIA_ANNOUNCE_IP=192.0.2.10` (oder `--announce-ip`) meldet genau diese Adresse. Sie muss zum Netz einer Schnittstelle gehören, die der Server sieht; in Docker also nur mit `network_mode: host`. Eine ungültige Angabe steht einmal im Protokoll, der Server meldet dann seine Schnittstellen-Adressen.
- **Lauscht der Server nur auf `127.0.0.1`,** meldet er sich nicht an, weil ihn ohnehin kein anderes Gerät erreicht.
- **Ausschalten:** `SYMMEDIA_ANNOUNCE=off` (oder `SYMMEDIA_NO_MDNS=true`, `--no-mdns`).

## Apps koppeln

Normalerweise meldest du dich in der App mit Name und Passwort an (mit zweitem Faktor, falls eingerichtet). In der erweiterten Ansicht erzeugt unter **Einstellungen, Geräte** „Gerät koppeln“ einen Code für 5 Minuten, dazu einen QR-Code und den Link „In der App öffnen“. Gekoppelte Apps spielen ab und schicken Wünsche; verwaltet wird nur im Web. In derselben Liste entfernst du ein Gerät, die App ist dann sofort abgemeldet. Nach zehn falschen Codes in fünf Minuten verfallen alle offenen Codes.

### Mac-App „Symaira Media“

1. Beim ersten Start fragt macOS, ob die App im lokalen Netzwerk suchen darf: **Erlauben**. Dann erscheinen Server im Heimnetz unter „Im Netzwerk“; ist es genau einer, ist er schon ausgewählt. Findet die App keinen, die Adresse eintippen (`192.168.1.20:8484`). Ein Name ohne `https://` (`media.example.org` oder `media.example.org:8443`) wird zuerst über HTTPS versucht, danach über HTTP mit Port 8484; IP-Adressen und `.local`-Namen gehen direkt über HTTP.
2. Name und Passwort eingeben, „Verbinden“. Unter „Erweitert“ gibt es zusätzlich die Adresse und den Einmalcode aus dem Web; der Link „In der App öffnen“ füllt beides aus.
3. Einladungen aus dem Web (`symmedia://invite`) öffnen in der App eine Übersicht der Rechte und was der Eigentümer sieht; „Einladung annehmen“ legt das Gastkonto an und koppelt den Mac.
4. In den Einstellungen (⌘,) wechselst du Profil und Erscheinungsbild, legst mit dem Recht „Profile verwalten“ ein neues Profil an (auch ein Kinderprofil mit Altersgrenze), meldest den Mac ab oder löschst dein Konto samt Profilen, Verlauf und Geräten. Das Konto des Eigentümers lässt sich in der App nicht löschen. Hat das Konto mehrere Profile, fragt ein neu gekoppeltes Gerät einmal, wer es nutzt.

### Apple TV im Haushalt

Jede Person im Haushalt bekommt ein eigenes Konto (Einladung unter Personen) und meldet sich damit auf dem eigenen iPhone an. Das gemeinsame Apple TV hält mehrere Konten gleichzeitig: unter „Wer schaut?“ die Kachel **Konto hinzufügen** (oder Einstellungen, „Konten auf diesem Apple TV“), dann mit dem Handy bestätigen oder Name und Passwort eingeben. Danach zeigt „Wer schaut?“ bei jedem Start die Profile aller Konten, ein Druck genügt. Für zwei Erwachsene steht daneben eine gemeinsame Kachel; andere Gruppen stellt **Mehrere zusammen** zusammen, danach haben auch sie eine Kachel. Der Fortschritt landet bei allen, die mitschauen. Wechseln geht jederzeit über die Namen oben links auf „Start“. Abmelden in den Einstellungen entfernt nur das gerade aktive Konto.

Ohne Server zeigt „Demo starten“ auf dem Verbinden-Bildschirm Bibliothek, Wiedergabe, Profile und Wünsche mit kurzen Clips offener Blender-Filme ([app-review.md](app-review.md)). Die Demo speichert nichts und öffnet keine Netzverbindung. Tastatur: ⌘1 bis ⌘4 für Start, Bibliothek, Suche und Entdecken, ⌘R lädt neu, Return spielt auf der Titelseite ab.

## Zugriff von unterwegs

Fernzugriff schaltest du unter Server ein. Vorher brauchen alle Konten mit Verwaltungsrechten einen zweiten Faktor (Einstellungen, Erweiterte Ansicht, Sicherheit). Dann brauchst du einen Weg von draußen zum Server:

| Weg | Wofür | Web | Apps | Zu beachten |
|---|---|---|---|---|
| **Tailscale** | der einfachste Weg: kein Router-Umbau, keine Domain | ja | ja | Die Tailscale-App läuft auf dem Server-Rechner und auf jedem Gerät, das von unterwegs zugreift. |
| **Eigene Domain** mit HTTPS-Reverse-Proxy und Portweiterleitung im Router | Geräte ohne Zusatz-App, auch für Gäste | ja | ja | Nur HTTPS (Port 443) zum Proxy weiterleiten, **nie** den Port 8484 ins Internet. |
| **Cloudflare Tunnel** | ohne Portweiterleitung, für die Weboberfläche | ja | nicht hinter Cloudflare Access | Die Apps kommen an der Anmeldeseite von Access nicht vorbei und sagen das auch. Im Gratis-Tarif erlauben die Bedingungen von Cloudflare keine Videos über das CDN (D15). |

Zum Proxy und zu Tailscale:

- **Reverse-Proxy** mit HTTPS vor Port 8484, zum Beispiel Caddy: `media.example.org { reverse_proxy 127.0.0.1:8484 }`. Der Proxy muss `X-Forwarded-For` mit der echten Adresse setzen (Caddy macht das selbst). Kommt ein Proxy-Header ohne verwertbare Adresse an, zählt der Zugriff als fern. Der Proxy muss die echte Adresse auch selbst sehen: Docker Desktop, OrbStack und ähnliche Engines auf dem Mac ersetzen sie bei Portweiterleitungen durch eine interne Adresse. Dort den Proxy direkt auf dem Mac starten, nicht im Container, und Port 8484 nie direkt ins Internet weiterleiten.
- **Tailscale**: Zugriffe aus dem Tailnet (100.x) gelten als fern.

Unter Server prüft **Prüfen** neben „Adresse von unterwegs“ (nur für den Eigentümer) die gespeicherte Adresse: ob dort dieser Server antwortet, ein anderer, ein Anmeldeportal oder niemand. Der Server ruft die Adresse selbst auf, ohne Anmeldung und ohne Weiterleitungen zu folgen. Kommt keine Antwort, kann es auch am Weg vom Server aus liegen: Manche Router erreichen die eigene Domain nicht von innen, und ein Container ohne Tailscale erreicht keine Tailnet-Adresse. Dann prüfst du mit dem Handy im Mobilfunk.

Von außen kommen nur Konten mit dem Recht „von unterwegs schauen“ herein, und nur solange Fernzugriff an ist; alle anderen bekommen `remote_not_allowed`. Alle Vorlagen bringen das Recht mit; wer nur zu Hause schauen soll, dem nimmst du es unter Personen ab.

Trag die Adresse danach unter Server bei „Adresse von unterwegs“ ein. Einladungen nennen dann diese Adresse, auch wenn du sie im Heimnetz erstellst; so kann eine Person aus einem anderen Haushalt den Link direkt öffnen. Ohne eingetragene Adresse steht im Link die Adresse, unter der du die Weboberfläche gerade geöffnet hast. Die Adresse ist: die HTTPS-Adresse des Proxys oder die Tailscale-Adresse des Servers (`http://100.x.y.z:8484` oder `http://<name>.<tailnet>.ts.net:8484`; einfaches HTTP nur im Tailnet, dessen Tunnel schon verschlüsselt). Beim Koppeln merkt sich die App die Adresse sofort, auch wenn du von unterwegs koppelst; schon gekoppelte Apps lernen eine neu eingetragene Adresse, sobald sie den Server das nächste Mal erreichen. Als Heimadresse gilt die, über die gekoppelt wurde: Ein von unterwegs gekoppeltes Gerät nutzt sie auch zu Hause. Antwortet die Heimadresse nicht, etwa im Mobilfunk, wechseln sie von selbst dorthin und zurück, sobald sie wieder zu Hause sind. Neu koppeln musst du dafür nichts. Mit Tailscale braucht jedes Gerät die Tailscale-App und dasselbe Tailnet; das Apple TV kann Tailscale ebenfalls.

## Transcoding

Der Server spielt Dateien wenn möglich direkt oder neu verpackt ab und wandelt nur um, wenn das Gerät das Format nicht kann. Unter Server siehst du den Encoder und wie viele Videoumwandlungen gleichzeitig laufen dürfen. Auf Linux ist die Voreinstellung 1; mit `SYMMEDIA_MAX_VIDEO_TRANSCODES` kannst du sie erhöhen, wenn dein Rechner mehr schafft (Messwerte in `research/spikes/s2/README.md`).

## Agenten (CLI und MCP)

Unter Einstellungen, Agentenschlüssel (erweiterte Ansicht), legst du einen Schlüssel an. Er liest mit höchstens den Rechten deines Kontos und kann nur vorschlagen: Zuordnungen, Wünsche, Aufräumen und Wiederholungen. Freigeben kannst nur du im Web (Medienordner, Anfragen, Aufräumen); ein Freigabewerkzeug gibt es nicht.

```sh
export SYMMEDIA_URL=http://<server>:8484
export SYMMEDIA_AGENT_KEY=smk_...
symmedia search "Der letzte Zeuge"
symmedia unmatched
symmedia propose-match --file 42 --wikidata Q2474154 --reason "Ordner und Jahr passen"
symmedia queue                 # Downloads mit Zustand und Grund
symmedia decisions 7           # warum welches Release gewählt oder abgelehnt wurde
symmedia rules | indexers | errors | journal
symmedia cleanup-preview 1     # was Regel 1 jetzt in den Papierkorb legen würde
symmedia propose-wanted --movie Q925587 --reason "Freier Blender-Film"
symmedia propose-cleanup --rule 1 --reason "Speicher knapp"
symmedia propose-retry --wanted 7 --reason "Indexer war gedrosselt"
symmedia mcp        # MCP-Server auf stdin/stdout mit denselben Werkzeugen
```

Alle Ausgaben sind JSON nach dem Vertrag in `contracts/agent-tools.schema.json`. Für Dashboards gibt es `GET /api/v1/status` und Ereignisse als Server-Sent Events unter `GET /api/v1/events` (beides mit dem Recht „Downloads verwalten“).

## Protokoll und Speicher

`docker compose -f deploy/compose.yaml logs symmedia` zeigt Warnungen und Fehler. Mehr zeigt `SYMMEDIA_LOG_LEVEL=info` (oder `debug`) im Abschnitt `environment` der Compose-Datei, zum Beispiel jeden Zuordnungslauf mit Ergebnis.

Bei der Zuordnung fragt der Server TVmaze und Wikidata. Drosselt ein Dienst (HTTP 429), wartet er und versucht es erneut; bricht ein Lauf trotzdem ab, steht das als Warnung im Protokoll, und der nächste Scan macht mit den übrigen Dateien weiter.

Im Leerlauf braucht der Server mit gut 300 Titeln und 2500 Dateien etwa 112 MiB RAM (`research/spikes/s4/README.md`); größere Bibliotheken brauchen mehr. Das Image setzt dafür `MALLOC_ARENA_MAX` und zwei Schwellen der C-Bibliothek; bitte nicht entfernen.

## Fehlermeldungen

| Meldung | Ursache | Abhilfe |
|---|---|---|
| `the secret key does not open the stored secrets` beim Start | falscher oder fehlender `secret.key` | passenden Schlüssel nach `/config` legen |
| „Die Ersteinrichtung geht nur aus dem lokalen Netz.“ | Einrichtung über Proxy oder Internet | im Heimnetz einrichten |
| `the data directory is in use by a running server` | Zurückspielen bei laufendem Server | Server vorher stoppen |
| `database has migrations this server does not know` | Datenbank aus neuerer Version | neuere Version verwenden oder Sicherung zurückspielen |
