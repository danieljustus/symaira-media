# Produktbrief: Symaira Media v0.3

> Status: v0.2 freigegeben (2026-11-09, Daniel; D33 bis D42); v0.3 ergänzt Benutzerverwaltung nach D47 bis D51; v0.3 mit G5 freigegeben (2026-11-09, D53) · Basis: 01-recherche (nicht im öffentlichen Repo), [02a](02a-aenderung-universelles-produkt.md), [02b](02b-aenderung-benutzerverwaltung.md)

## Ergebnis zuerst

Symaira Media ist eine selbst gehostete Medienplattform, die **jeder Haushalt** auf eigener Hardware betreiben kann (D33): Wünschen, Finden, Laden, Einsortieren, Abspielen und Erinnern für Filme und Serien in einem Produkt, als Ersatz für einen Arr-Stapel samt Downloader und für Plex oder Jellyfin. Der Server läuft als Docker-Container auf Linux oder als macOS-App (D37); verwaltet wird im Browser, geschaut wird in einer **App aus dem offiziellen App Store** für iPhone, iPad, Mac und Apple TV, die Abspielen, Bibliothek, Profile und Wünsche kann (D34). Der Admin lädt auch Personen aus anderen Haushalten ein und legt je Konto fest, ob sie nur schauen oder auch suchen, wünschen oder verwalten dürfen (D47). Agenten arbeiten über CLI und MCP mit, Menschen geben frei. Daniels Haushalt ist der erste Testbetrieb, nicht die Produktgrundlage.

## 1. Problem und Kosten des Nichtstuns

| Heute | Folge | Beleg |
|---|---|---|
| Ein typischer Self-Hosting-Stapel besteht aus vielen Diensten (Anfragen, Serien, Filme, Indexer, Downloader, Untertitel, Medienserver) | Einrichtung, Updates und Fehlersuche verteilen sich auf viele Oberflächen | Recherche, Mediarium-README [22] |
| Plex verlangt zunehmend Geld, auch für Fernzugriff in Drittclients (Lifetime 749,99 USD) | Abhängigkeit von Plex-Geschäftspolitik | [1], [2], [3] |
| Jellyfin ist frei, die Apple-TV-Erfahrung wird in Nutzerforen als Schwachpunkt genannt | Haushalte bleiben bei Plex oder zahlen für Infuse | [29], [7] |
| Bestehende Lösungen kennen Abos wie Netflix nicht | „Was gucken wir heute?“ beantwortet keine App vollständig | [5], [I9] |
| Kein Produkt ist auf Zusammenarbeit mit KI-Agenten ausgelegt | Agenten handeln höchstens über einzelne APIs ohne Freigabelogik | Recherche |

**Kosten des Nichtstuns:** Wer selbst hostet, pflegt viele Dienste oder zahlt Plex. Für Daniel: weiter Mediarium, Plex und Watch getrennt.

## 2. Zielgruppe und Jobs to be done

| Persona | Situation | Job (Wenn, möchte ich, damit) | Heutige Lösung |
|---|---|---|---|
| Betreiber eines Haushalts | Hat einen Rechner oder NAS mit Docker oder einen Mac, will Medien selbst verwalten | Wenn ich einrichte, möchte ich ein System statt vieler Dienste, damit Wartung beherrschbar bleibt | Arr-Stapel plus Plex oder Jellyfin, Mediarium |
| Umsteiger | Nutzt Sonarr, Radarr, Prowlarr, Plex oder Jellyfin | Wenn ich wechsle, möchte ich Bibliothek, Wünsche und Verlauf mitnehmen, damit nichts verloren geht | manuell |
| Mitnutzer | Schaut auf Apple TV, iPhone oder Mac, nicht technisch | Wenn ich etwas sehen will, möchte ich die App aus dem App Store öffnen, finden oder wünschen | Plex, Infuse, Swiftfin |
| Gast aus anderem Haushalt | Vom Admin eingeladen, schaut von außerhalb | Wenn ich eingeladen werde, möchte ich ohne Technikwissen schauen und, falls erlaubt, wünschen, damit ich nicht nachfragen muss | Plex-Freigabe unter Freunden |
| Kinder | Schauen auf Apple TV oder iPad | Nur Freigegebenes sehen, ohne dass Eltern danebensitzen | Kinderprofile in Plex |
| Agent (Hermes, Claude, andere MCP-Clients) | Arbeitet im Auftrag des Betreibers | Lesen, vorschlagen, begründen; ein Mensch entscheidet | einzelne APIs |
| Daniels Haushalt | Erster Testbetrieb | Mediarium, Plex und Watch ablösen | Mediarium, Plex, Watch |

## 3. Ziele und Erfolgskriterien

| Ziel | Messgröße | Zielwert (Vorschlag) |
|---|---|---|
| Z1 Ein System | Dienste, die ein Haushalt für Film und Serie betreibt | 1 Server plus 1 App |
| Z2 Wunsch bis Wiedergabe ohne Handarbeit | Anteil der Wünsche, die ohne Eingriff abspielbar werden | im Testbetrieb messen, dann festlegen |
| Z3 Regeln halten | Importe, die eine Pflichtsprache oder Codec-Regel verletzen | 0 bei mindestens 20 Importen im Testbetrieb |
| Z4 Kein Datenverlust | Dateien ohne abgelaufene Papierkorbfrist endgültig gelöscht | 0 |
| Z5 Direkte Wiedergabe | Wiedergaben auf Apple-Geräten ohne Video-Transcode | messen; S1a: 75 % in einer echten Bibliothek |
| Z6 Agent als Mitarbeiter | Routineaufgaben, die per MCP und Freigabe enden | qualitativ prüfen, kein erfundener Prozentwert |
| Z7 Einrichtung ohne Hilfe | Fremde Haushalte, die vom Docker-Start bis zur ersten Wiedergabe ohne Rückfrage kommen | öffentliche Beta; Schwelle offen |
| Z8 App Store | Zulassung der App für iOS, iPadOS, macOS und tvOS | zugelassen |

## 4. Nicht-Ziele

- Inhalte bereitstellen, hosten, verlinken oder Quellen empfehlen; keine mitgelieferten Indexer- oder Tracker-Listen.
- DRM-, Captcha- oder Cloudflare-Umgehung; IPTV-Portale.
- Im App-Store-Build: automatischer Abruf aus Streaming-Konten (D35), Indexer- und Download-Verwaltung (D34).
- Änderungen an Streaming-Konten, Speicherung von Streaming-Passwörtern, Weitergabe von Streaming-Sitzungen an Server oder Agenten.
- Eigener LLM-Betrieb oder kostenpflichtige Modellaufrufe im Produkt.
- Native Windows- und macOS-Intel-Builds (Symaira-Plattformregel); Windows nur über Docker (D37).
- Gehostetes Relay wie bei Plex im MVP; wäre ein kostenpflichtiger Dienst und eine eigene Entscheidung.

## 5. Anforderungen

Änderungen gegenüber v0.1 sind in der Spalte Herkunft mit „v0.2“ markiert.

### Erwerb (nur Weboberfläche, D34)

| ID | User Story | Abnahme (WENN, DANN SOLL) | Priorität | Herkunft |
|---|---|---|---|---|
| R01 | Als Haushaltsmitglied möchte ich Filme und Serien suchen und wünschen. | WENN ein Konto ohne automatische Freigabe wünscht DANN SOLL eine Anfrage an ein Konto mit Freigaberecht entstehen und erst danach die Überwachung starten. | Muss | v0.1 |
| R02 | Als Betreiber möchte ich Newznab- und Torznab-Indexer mit Tages- und Grab-Limits anbinden. | WENN ein Indexer sein Limit oder HTTP 429 erreicht DANN SOLL er bis zum Ablauf pausieren, Grund sichtbar. | Muss | v0.2 (Torznab, Grab-Limit) |
| R03 | Als Betreiber möchte ich Usenet-Releases mit der eingebauten Engine laden, reparieren und entpacken. | WENN Artikel fehlen und PAR2 nicht reicht DANN SOLL das Release scheitern, gesperrt und Ersatz gesucht werden. | Muss | v0.1 |
| R34 | Als Betreiber möchte ich Torrents mit der eingebauten Engine laden, mit Grenzen für Upload-Verhältnis und Seed-Zeit. | WENN Verhältnis oder Seed-Zeit erreicht ist DANN SOLL der Torrent enden und die importierte Datei unberührt bleiben. | Muss | v0.2, D36 (vorher Später) |
| R41 | Als Betreiber möchte ich vorhandene Download-Clients (SABnzbd, NZBGet, qBittorrent) statt oder neben der eingebauten Engine nutzen. | WENN ein externer Client einen fertigen Download meldet DANN SOLL der Import denselben Prüfweg gehen wie bei der eingebauten Engine. | Muss | v0.2, D36 |
| R04 | Als Betreiber möchte ich Pflicht- und Wunschsprachen je Bibliothek und Profil setzen. | WENN die geladene Datei keine Tonspur in einer Pflichtsprache hat DANN SOLL der Import abgelehnt, das Release gesperrt und weitergesucht werden. | Muss | v0.2 (vorher Deutsch fest) |
| R37 | Als Betreiber möchte ich nur Videocodecs laden, die die Geräte des Haushalts selbst abspielen. | WENN ein Release einen Codec außerhalb der Geräteprofile enthält (Voreinstellung: H.264, HEVC) DANN SOLL es abgelehnt und weitergesucht werden. | Muss | v0.2 (vorher fest), D29 |
| R05 | Als Betreiber möchte ich Qualitätsprofile mit Upgrades. | WENN ein Upgrade importiert wird DANN SOLL die alte Datei erst nach verifiziertem Import in den Papierkorb. | Muss | v0.1 |
| R06 | Als Betreiber möchte ich atomare, nachvollziehbare Importe. | WENN Ziel, Größe und Lesbarkeit nicht verifiziert sind DANN SOLL die Quelle erhalten bleiben und der Import als offen gelten. | Muss | v0.1 |
| R07 | Als Umsteiger möchte ich aus Sonarr, Radarr, Prowlarr und Mediarium übernehmen. | WENN ein Import läuft DANN SOLL er die Quelle nur lesen; Geheimnisse landen nur im Geheimnisspeicher des Servers oder als `symvault://`-Referenz. | Muss | v0.2 (vorher nur Mediarium) |

### Bibliothek, Wiedergabe, App

| ID | User Story | Abnahme | Priorität | Herkunft |
|---|---|---|---|---|
| R08 | Als Betreiber möchte ich vorhandene Ordner erkennen und zuordnen lassen. | WENN eine Zuordnung unsicher ist DANN SOLL sie ungeklärt bleiben bis zur Bestätigung. | Muss | v0.1 |
| R09 | Als Zuschauer möchte ich auf iPhone, iPad, Mac und Apple TV abspielen. | WENN Video und Ton vom Gerät unterstützt werden DANN SOLL ohne Video-Transcode abgespielt werden; sonst ist der Grund abrufbar. | Muss | v0.1 |
| R10 | Als Nutzer möchte ich im Browser abspielen. | WENN der Browser den Codec nicht kann DANN SOLL der Server umverpacken oder transkodieren. | Muss | v0.1 |
| R11 | Als Nutzer möchte ich auf einem anderen Gerät weiterschauen. | WENN ein Profil auf Gerät A stoppt DANN SOLL Gerät B innerhalb von 10 s nach dem Öffnen die Position anbieten. | Muss | v0.1 |
| R12 | Als Zuschauer möchte ich bevorzugte Ton- und Untertitelsprachen je Profil. | WENN eine Tonspur in der bevorzugten Sprache existiert DANN SOLL sie vorgewählt sein. | Muss | v0.2 (vorher Deutsch) |
| R14 | Als Eltern möchten wir Kinderprofile mit Altersgrenze im Freigabesystem unseres Landes. | WENN ein Kinderprofil aktiv ist DANN SOLL nur Inhalt bis zur Grenze sichtbar sein; Titel ohne Freigabe bleiben verborgen; Verlassen nur mit PIN. Die Altersgrenze des Kontos ist Obergrenze für alle seine Profile. | Muss | v0.3 (zweistufig, D49), v0.2 (vorher FSK), D22 |
| R43 | Als Mitnutzer möchte ich eine App aus dem App Store, mit der ich abspiele, stöbere, Profile wechsle und wünsche. | WENN die App installiert ist DANN SOLL sie ohne Verwaltung von Indexern und Downloads auskommen und die Guidelines 5.2.2 und 5.2.3 einhalten. | Muss | v0.2, D34 |
| R44 | Als Mitnutzer möchte ich die App mit dem Server verbinden, ohne Adressen abzutippen. | WENN App und Server im selben Netz sind DANN SOLL die App den Server per Bonjour finden; außerhalb per Adresse; Kopplung per Code oder QR. | Muss | v0.2 |
| R45 | Als App-Prüfer bei Apple brauche ich einen funktionierenden Zugang ohne eigenen Server. | WENN die App ohne Server gestartet wird DANN SOLL ein Demo-Modus mit eingebauten kurzen, rechtlich freien Clips Abspielen, Bibliothek, Profile und Wünsche zeigen. | Muss | v0.2, D39, Guideline 2.1 [14] |
| R13 | Als Familie möchten wir auf der PS5 schauen. | Weg per Spike nach dem MVP. | Später | D13 |

### Streaming-Kontext

| ID | User Story | Abnahme | Priorität | Herkunft |
|---|---|---|---|---|
| R15 | Als Nutzer möchte ich den Verlauf aus Streaming-Diensten automatisch übernehmen, nur im selbst gebauten Build und Daniels interner TestFlight-Verteilung (D42). | WENN ein Anbieter-Login abläuft oder sich das Profil ändert DANN SOLL das gemeldet und nichts still importiert werden. | Muss (Selbstbau) | v0.2, D35 |
| R47 | Als Nutzer möchte ich den Verlauf aus Datei-Exporten der Anbieter importieren, in allen Builds. | WENN eine Exportdatei (zum Beispiel Netflix-Sehaktivität als CSV) importiert wird DANN SOLL jeder Eintrag einmal erscheinen, unsichere Zuordnungen bleiben ungeklärt. | Später (nach MVP) | v0.2, D35, D41; WatchCore liest Netflix-CSV [I9] |
| R16 | Als Nutzer möchte ich einen gemeinsamen Verlauf mit Bewertungen und Merkliste über Bibliothek und Abos. | WENN ein Titel lokal und bei einem Anbieter gesehen wurde DANN SOLL er einmal mit beiden Quellen erscheinen. | Muss | v0.1 |
| R17 | Als Haushalt möchten wir „Was gucken wir heute?“ fragen. | WENN vorgeschlagen wird DANN SOLL nur aus einer nachvollziehbaren Kandidatenliste gewählt und kein Titel erfunden werden. | Muss | v0.1 |
| R18 | Als Nutzer möchte ich aus der Merkliste wünschen. | WENN ein Titel nirgends verfügbar ist DANN SOLL ein Wunsch mit einem Schritt entstehen. | Muss | v0.1 |
| R38 | Als Umsteiger möchte ich den Verlauf aus Plex, Jellyfin oder Emby lesen lassen, auch im Parallelbetrieb. | WENN der Fremdverlauf nicht vollständig oder nicht frisch abgerufen ist DANN SOLL keine Löschung laufen. | Muss | v0.2 (vorher nur Plex), D32 |

### Mensch-Agent-Zusammenarbeit

| ID | User Story | Abnahme | Priorität | Herkunft |
|---|---|---|---|---|
| R19 | Als Agent möchte ich Bibliothek, Warteschlange, Verlauf, Regeln und Fehler über CLI und MCP lesen. | WENN ein Agent liest DANN SOLL die Antwort einem versionierten JSON-Vertrag entsprechen; Logs nur nach stderr. | Muss | v0.1 |
| R20 | Als Betreiber möchte ich, dass Agenten Änderungen vorschlagen statt ausführen. | WENN ein Agent schreibend handeln will DANN SOLL ein Vorschlag mit Begründung entstehen, der erst nach Freigabe oder erlaubter Regel ausgeführt und protokolliert wird; Agentenschlüssel gehören zu einem Konto und haben höchstens dessen Lese- und Vorschlagsrechte. | Muss | v0.3 (Konto), v0.1 |
| R21 | Als Betreiber möchte ich jede automatische Entscheidung nachvollziehen. | WENN ein Release gewählt, abgelehnt oder eine Datei gelöscht wird DANN SOLL der Grund (Regel, Werte, Quelle) abrufbar sein. | Muss | v0.1 |
| R22 | Als Betreiber möchte ich, dass Agenten keine Zugangsdaten sehen. | WENN ein Agent Konfiguration liest DANN SOLL er nur Referenzen sehen, nie Werte; Geheimnisse liegen verschlüsselt im Server oder optional in SymVault. | Muss | v0.2 (SymVault optional) |

### Konten, Einladungen und Rechte

| ID | User Story | Abnahme | Priorität | Herkunft |
|---|---|---|---|---|
| R49 | Als Admin möchte ich Personen, auch aus anderen Haushalten, per Einladung aufnehmen. | WENN eine Einladung angenommen wird DANN SOLL ein Konto mit genau den gewählten Rechten entstehen; Einladungen sind einmalig, laufen ab und sind widerrufbar; ohne Einladung keine Registrierung. | Muss | v0.3, D47 |
| R50 | Als Admin möchte ich Rechte je Konto aus Vorlagen wählen und einzeln anpassen (nur schauen, entdecken, wünschen, automatisch freigegeben, freigeben, verwalten). | WENN ein Konto eine Aktion ohne Recht aufruft DANN SOLL der Server mit `forbidden` ablehnen, unabhängig vom Client; Web und App zeigen die Aktion nicht an. | Muss | v0.3, D47 |
| R51 | Als Admin möchte ich je Konto Bibliotheken, Altersgrenze, gleichzeitige Streams, Transcoding und Bitrate begrenzen. | WENN das Stream-Limit erreicht ist DANN SOLL ein weiterer Start mit Grund abgelehnt werden; Titel aus nicht freigegebenen Bibliotheken erscheinen in keiner Antwort, auch nicht über MCP. | Muss | v0.3, D47 |
| R52 | Als Admin möchte ich Wünsche je Konto kontingentieren. | WENN ein Konto sein Kontingent erreicht DANN SOLL ein weiterer Wunsch abgelehnt und der Zeitpunkt des nächsten freien Wunsches angezeigt werden. | Muss | v0.3, D47, D51 |
| R53 | Als Admin möchte ich Konten sperren, ablaufen lassen und entfernen. | WENN ein Konto gesperrt wird DANN SOLL die nächste Anfrage jedes Geräts und Schlüssels dieses Kontos `unauthenticated` erhalten; laufende Streams enden spätestens mit dem nächsten Segment. | Muss | v0.3 |
| R54 | Als Gast möchte ich mein Konto selbst löschen, auch in der App. | WENN ein Nutzer sein Konto löscht DANN SOLLEN Konto, Profile, Verlauf und Geräte entfernt werden; Wünsche bleiben ohne Personenbezug; der Eigentümer kann sich nicht selbst löschen. | Muss | v0.3, Guideline 5.1.1(v) [45] |
| R55 | Als Gast möchte ich wissen, was der Admin über meine Nutzung sieht. | WENN ein Admin Konten verwaltet DANN SOLL er laufende Sitzungen und Nutzungsmengen sehen, den Titelverlauf nur nach Freigabe durch das Konto; die Einladung zeigt das vor der Annahme an. | Muss | v0.3, D48 |

### Einrichtung und Betrieb

| ID | User Story | Abnahme | Priorität | Herkunft |
|---|---|---|---|---|
| R39 | Als Betreiber möchte ich einen Einrichtungsassistenten im Browser. | WENN der Server zum ersten Mal startet DANN SOLL der Assistent nur Name und Passwort verlangen, den Medienordner mit Unterordnern für Filme und Serien selbst anlegen und eine erste Bibliothekssuche starten; Sprachen und Land kommen aus dem Browser, Speicherort, Ordnernamen, Geräteprofile und Download-Wege sind über erweiterte Einstellungen erreichbar (D76). | Muss | v0.2 |
| R46 | Als Nutzer möchte ich Oberfläche und App auf Deutsch und Englisch. | WENN die Systemsprache Deutsch oder Englisch ist DANN SOLL alles in dieser Sprache erscheinen. | Muss | v0.2 |
| R23 | Als Betreiber möchte ich Gesehenes nach Regeln aufräumen. | WENN das Verschieben in den Papierkorb scheitert DANN SOLL die Datei erhalten bleiben; WENN der Verlauf nicht vollständig und frisch ist DANN SOLL nichts gelöscht werden. | Muss | v0.1 |
| R24 | Als Betreiber möchte ich den Server als Docker-Container (Linux amd64, arm64) oder als macOS-App mit eingebautem Server betreiben. | WENN der Server auf einer dieser Plattformen startet DANN SOLL derselbe Funktionsumfang laufen; Transcoding-Grenzen sind sichtbar. | Muss | v0.2, D37 |
| R25 | Als Betreiber möchte ich sichern und wiederherstellen. | WENN ein Backup zurückgespielt wird DANN SOLL der Server mit Bibliothek, Verlauf, Regeln und Freigaben starten. | Muss | v0.1 |
| R26 | Als Haushalt möchten wir unterwegs schauen. | WENN von außerhalb zugegriffen wird DANN SOLL das nur über TLS und Anmeldung gehen; dokumentierte Wege: eigene Domain mit Reverse-Proxy, Tailscale (für Gäste über Maschinen-Freigabe [44]). | Muss | v0.3 (Gäste), v0.2, D37 |
| R32 | Als Betreiber möchte ich Home Assistant nutzen. | Add-on optional, Integration (Sensoren, Aktionen) später. | Später | D16 |

### Später und Nie

| ID | Fähigkeit | Priorität | Grund |
|---|---|---|---|
| R27, R28 | Hörbücher, E-Books | Später (Stufe 2) | D12 |
| R56 | Bücher (E-Books) per Sprachsynthese in Hörbücher umwandeln; nur vorgemerkt, Planung und Umsetzung später | Später (Stufe 2) | D57 |
| R29 | Musik | Später (Stufe 3) | D12 |
| R30 | Untertitel-Suche und Zeitkorrektur | Später | |
| R31 | Offline-Downloads auf Geräte | vorgezogen, gebaut auf iPhone, iPad und Mac | D87 |
| R33 | Öffentliche Version | aufgegangen in D33 (R39, R43 bis R46) | v0.2 |
| R36 | Freundesgruppen über CloudKit | Später; Vorstufe mit den Konten desselben Servers umgesetzt (D101) | D25, D101 |
| R48 | Gehostetes Relay für Fernzugriff ohne eigene Domain | Später, kostenpflichtig | Nicht-Ziele |
| R35 | Inhalte hosten oder verlinken, Indexer-Listen mitliefern, DRM- oder Captcha-Umgehung, IPTV; offene Selbstregistrierung, öffentliche Freigabelinks, Bezahlfunktionen zwischen Betreiber und Gästen | Nie | Nicht-Ziele; § 15 Abs. 3 UrhG [43] |

## 6. Nicht-funktionale Anforderungen

| ID | Qualität | Szenario | Priorität |
|---|---|---|---|
| Q01 | Zuverlässigkeit, Datenintegrität | WENN beim Löschen, Import oder Upgrade ein Schritt scheitert DANN SOLL kein Original verloren gehen; destruktiv nur über Journal und Papierkorb. | Muss |
| Q02 | Effizienz | WENN der Server ohne Wiedergabe läuft DANN SOLL er auf der dokumentierten Mindestausstattung unter 150 MiB RAM bleiben (Vorschlag, S4). | Muss |
| Q03 | Kompatibilität | WENN eine Datei gerätetaugliche Codecs in MKV enthält DANN SOLL sie ohne Video-Transcode laufen (Remux). | Muss |
| Q04 | Sicherheit | WENN eine Anfrage ohne gültige Sitzung oder Schlüssel kommt DANN SOLL sie abgelehnt werden; Geheimnisse nie in Logs, Index oder Agentenantworten; Konten mit Verwaltungsrechten nur mit zweitem Faktor (TOTP), sobald Fernzugriff aktiv ist (D50). | Muss |
| Q05 | Benutzbarkeit, Barrierefreiheit | WENN App oder Web mit VoiceOver, großer Schrift oder tvOS-Fernbedienung bedient werden DANN SOLLEN Suchen, Wünschen, Abspielen und Profilwechsel erreichbar sein. | Muss |
| Q06 | Wartbarkeit | WENN sich eine externe Quelle ändert DANN SOLL nur ihr Adapter betroffen sein; Verträge durch Tests abgesichert. | Muss |
| Q07 | Portabilität | WENN auf Linux amd64, Linux arm64 oder macOS arm64 gebaut wird DANN SOLL derselbe Quellstand ohne Sonderzweige laufen. | Muss |
| Q08 | Datenschutz | WENN Server oder App laufen DANN SOLLEN sie keine Telemetrie senden; App-Store-Datenschutzangabe „keine Daten erfasst“ als Ziel; Streaming-Sitzungen bleiben auf dem Gerät. | Muss |
| Q09 | Rechtskonformität der Daten | WENN Metadaten an Agenten gehen DANN nur aus offenen Quellen; TMDB nur zur Anzeige mit Namensnennung (D14). | Muss |
| Q10 | Installierbarkeit | WENN ein Betreiber der Anleitung folgt DANN SOLL er ohne Rückfrage bis zur ersten Wiedergabe kommen (Z7). | Muss |
| Q11 | Lizenzkonformität | WENN Images und Apps verteilt werden DANN SOLLEN alle Lizenzpflichten erfüllt sein (FFmpeg, UnRAR, Namensnennungen). | Muss |
| Q12 | App-Store-Konformität | WENN die App geprüft wird DANN SOLL sie die Guidelines 2.1, 5.2.2, 5.2.3 und die Datenschutzangaben erfüllen. | Muss |

## 7. Randbedingungen und Leitplanken

| Randbedingung | Quelle |
|---|---|
| Rust, CoreKit, AppKit, Mensch-Agent-Fokus | D02 |
| Voller Eigenbau; keine Laufzeitabhängigkeit von Mediarium, Plex oder Jellyfin | D09, D17 |
| Server: Docker Linux amd64 und arm64, macOS arm64; Clients: iOS, iPadOS, tvOS, macOS, Web | D10, D37 |
| Apache-2.0; kein GPL- oder AGPL-Code; FFmpeg als separater Prozess im LGPL-Build ohne GPL-Teile | [13], D40 |
| Keine kostenpflichtigen Dienste ohne Daniels Freigabe; betrifft Relay, TMDB kommerziell; App Review ohne Server (D39) | Daniel |
| Produktvertrag PB-2026-09-09 braucht die Domäne „Medien“ | D04, [I12] |
| Öffentliche Kerne Apache-2.0, gehosteter Mehrwert nur in privaten Pro-Repos | [I17] |
| Datenschutz und Barrierefreiheit werden nicht wegvereinfacht | Leitplanken |
| Gäste nur per Einladung; Betreiber trägt die Verantwortung für den Kreis der Eingeladenen; Hinweis auf persönliche Beziehungen im Einladungsdialog (Annahme, keine Rechtsberatung) | § 15 Abs. 3 UrhG [43], 02b |

## 8. Geschäftsmodell

Preisfrage später (D38). Daniel hat eine von Anfang an geplante kostenpflichtige Pro-Stufe nicht gewählt (D33). Möglicher späterer Mehrwert nach Symaira-Strategie [I17]: gehostetes Relay, verwaltete Dienste; jeweils eigene Entscheidung mit Preisquelle. Validierung: öffentliche Beta, in der fremde Haushalte ohne Hilfe einrichten (Z7).

## 9. Offene Produktfragen

In G2 erneut am 2026-11-09 beantwortet: P5 → D39 (Demo-Modus in der App), P6 → D40 (FFmpeg LGPL), P7 → D41 (Datei-Exporte nach dem MVP), P8 → D42 (Selbstbau plus interne TestFlight-Verteilung). Offen bleibt nur die Preisfrage (D38). Benutzerverwaltung am 2026-11-09 ergänzt: D47 bis D51.
