# Einfach und Erweitert (D76): Umsetzungsplan

> **For Hermes:** Umsetzung von Daniel beauftragt (2026-11-12, D76). Phasen der Reihe nach, Tests zuerst, ein Commit je Phase, kein Push vor dem ersten Release (D56). Der Agent prüft jede Phase selbst mit echtem Binary, echtem Browser und echter App.

**Ziel:** Menschen ohne Technikwissen richten Symaira Media mit Name und Passwort ein und legen Filme in einen Ordner, der von selbst in der Bibliothek erscheint. Alles Bisherige bleibt über „Erweiterte Ansicht“ erreichbar.

**Architektur:** Der Server kennt einen Medienordner (`--media-root`, `SYMMEDIA_MEDIA_ROOT`, Vorgabe `~/Symaira Media`; Docker `/media`; Server-App `~/Symaira Media`). `POST /api/v1/setup/owner` legt nach dem Konto die Unterordner (Deutsch „Filme“ und „Serien“, Englisch „Movies“ und „Shows“) und die beiden Bibliotheken an und startet den ersten Scan; Speicherort und Ordnernamen sind optionale Felder. Eine Ordnerüberwachung (`notify`, CC0-1.0) stößt je Bibliothek gebündelt einen Scan an, ein Scan alle 30 Minuten fängt Fälle ohne Dateiereignisse ab (Netzlaufwerke, Docker auf dem Mac). Jedes Konto hat den Schalter `advanced_ui`; die Weboberfläche zeigt im einfachen Modus Bibliothek, Entdecken, Wünsche, Personen und Einstellungen. Die Mac-Apps zeigen technische Teile (Adressen, Protokoll, Kopplungscode, Adresseingabe) erst unter „Erweitert“.

**Tech Stack:** wie M3, neu `notify` (CC0-1.0, in `deny.toml` erlaubt).

---

## Phasen

| Phase | Inhalt | Abnahme | Stand |
|---|---|---|---|
| 1 Medienordner und Einrichtung | `--media-root`; Einrichtung auf einer Seite (Name, Passwort mit Anzeigen-Schalter); aufklappbar „Erweiterte Einstellungen“ (Speicherort, Ordnernamen, Sprache, Land, Tonsprachen); Land und Tonsprachen aus `Accept-Language`; Ordner und Bibliotheken automatisch; alte Schritte 2 und 3 leiten auf die Verwaltung um; leere Bibliothek erklärt den Ordner | Tests für Vorgaben, eigene Namen, nicht beschreibbaren Ort, zweite Einrichtung; echter Browser: Einrichtung in einem Schritt, Ordner liegen auf der Platte | erledigt |
| 2 Ordnerüberwachung | Watcher je Bibliothek, Bündelung 10 s, neu bei angelegter oder entfernter Bibliothek; Scan alle 30 min | Test: Datei anlegen → Scan-Job ohne Knopf; echtes Binary: Film hineinkopieren erscheint in der Bibliothek | erledigt |
| 3 Einfache und erweiterte Ansicht | Migration `account.advanced_ui`; `PATCH /api/v1/me` mit `advanced_ui`; Seitenleiste nach Modus; Schalter unter Einstellungen; Personen vereinfacht (Einladung: Familie oder Gast, Rest in Erweitert); Hinweis auf nicht erkannte Dateien in der Bibliothek | Rechte-Matrix unverändert (Modus ist Anzeige, kein Recht); Tests für Navigation in beiden Modi; echter Browser beide Modi | erledigt |
| 4 Server-App | `--media-root ~/Symaira Media`; Menü: „Symaira Media öffnen“, „Medienordner öffnen“, Untermenü „Erweitert“ (Adressen, Protokoll, Neustart) | `make apple-check`; echte App: Ordner entsteht, Menü zeigt Einträge | erledigt (Build und Tests; Menü nicht im laufenden Betrieb geprüft) |
| 5 Client-App | Verbinden: Anmeldung mit Name und Passwort als Vorgabe, ein gefundener Server ist vorausgewählt; Kopplungscode und Adresse unter „Erweitert“ | `make apple-check`; echte App gegen echten Server | erledigt |
| 6 Doku und Abnahme | `docs/installation.md`, README, 04a (R39), Bildschirmfotos | `make check`, `make apple-check`, Abnahmeläufe unter `Symaira_Dev/builds/symaira-media/simple/acceptance/` | erledigt |

## Leitplanken

- Modus ist reine Anzeige: Rechte und `access::ROUTES` bleiben unverändert, jede Seite bleibt per Adresse erreichbar.
- Ordner werden nur angelegt, nie verschoben oder gelöscht (ADR 0004); ein vorhandener Ordner gleichen Namens wird übernommen.
- Einrichtung bleibt nur aus dem lokalen Netz möglich und nur einmal.

## Umsetzungsnotizen

### Phasen 1 bis 6 (2026-11-12)

- Phase 1 (`3fe6647`): `--media-root` / `SYMMEDIA_MEDIA_ROOT` (Vorgabe `~/Symaira Media`, ohne `HOME` `<data-dir>/media`; Docker `/media`, Server-App `~/Symaira Media`). `POST /api/v1/setup/owner` nimmt optional `media_root`, `movies_folder`, `series_folder`; der Ordner entsteht vor dem Konto, Fehler `media_folder_unusable` und `folder_name_invalid` lassen die Einrichtung wiederholbar. Bibliotheken nur auf einem Server ohne Bibliotheken. Ohne Medienordner aus Server oder Formular (Tests) entsteht nichts. Land aus `Accept-Language` (`de-DE` gibt `DE`). Alte Schritte `/setup/libraries` und `/setup/acquisition` leiten um.
- Phase 2 (`b484c77`): `watch.rs` mit `notify` 8.2.0 (CC0-1.0, `cargo deny` grün). Ein frisch beobachteter Ordner bekommt einen Scan, weil Dateien vor dem Beobachten kein Ereignis senden (Befund aus dem echten Lauf: ohne das ging eine Kopie direkt nach der Einrichtung verloren). Abgleich der Bibliotheken alle 5 s, Ruhe 10 s, Ersatzscan alle 30 min, versteckte Einträge (Papierkorb, `.symmedia-part`, `.DS_Store`) zählen nicht. Läuft ein Scan, bleibt die Bibliothek markiert und bekommt danach einen weiteren.
- Phase 3 (`a0bf89d`): Migration `0025_advanced_ui.sql`, `PATCH /api/v1/me` mit `advanced_ui` (und weiterhin `history_visible_to_admin`, beide optional), `GET /api/v1/me` liefert `account.advanced_ui`. Seitenleiste einfach: Bibliothek, Entdecken, Anfragen, Personen, Einstellungen; erweitert zusätzlich Medienordner, Erwerb, Übernahme, Aufräumen, Server. Eine Verwaltungsseite, die per Link geöffnet wird, zeigt ihren Eintrag auch im einfachen Modus. „Mein Konto“ heißt jetzt „Einstellungen“, „Konten“ heißt „Personen“. Einfach ohne Sicherheit (TOTP), Agentenschlüssel, Kopplungscode und Tonsprachen je Profil; Einladung nur Familie oder Gast (Vorlage „Schauen und wünschen“). Sprachnamen statt ISO-Codes.
- Phase 4 und 5: Menü der Server-App mit „Symaira Media öffnen“, „Medienordner öffnen“, „Beim Anmelden starten“, Untermenü „Erweitert“ (Adressen, Neustart, Protokoll, Updates). Client-App: Name und Passwort als Vorgabe, ein einzelner gefundener Server ist vorausgewählt, Methodenwahl und Adresse (wenn Server gefunden) hinter dem Schalter „Erweitert“; ein Kopplungslink schaltet ihn ein.
- Nachweise: `make check` 157 + 43 Tests grün, `make deny` grün, `make apple-check` grün (Swift-Tests 6, 28, 8, 12; beide Schemes bauen; Übersetzungen vollständig; `gui-review.py` 13 Dateien, 0 Befunde). Abnahmeläufe unter `Symaira_Dev/builds/symaira-media/simple/acceptance/`: `p1_setup.py` (echter Chrome, deutsch: nur Name, Passwort, Anzeigen-Schalter sichtbar; Erweitert mit `Filme`, `Serien`, `DE`; Ordner auf der Platte; leere Bibliothek nennt die Pfade; Passwort nicht im Log), `p2_watch.py` (echtes Binary und ffprobe: kopiertes Video nach 3,2 s in der Bibliothek, gelöschtes nach 11,9 s weg, ohne Scan-Aufruf), `p3_views.py` (5 Einträge einfach, 10 erweitert, Schalter hin und zurück, Einladung nur Familie oder Gast), Client-App per Debug-Build: Verbinden einfach und erweitert (Bildschirmfotos `simple/p5/`).
- Notarisierter Build installiert (2026-11-12, `6ec0396`): App und DMG `Accepted`, geheftet, `spctl` „Notarized Developer ID“; DMG 38 271 264 Byte, SHA-256 `8bb7a9ce…2dfd574c`. Menü im laufenden Betrieb per Bedienungshilfen ausgelesen: Status, „Symaira Media öffnen“, „Medienordner öffnen“, „Beim Anmelden starten“, „Erweitert“ mit Adressen, Neustart, Protokoll, Updates.
- Befunde aus dem echten Betrieb: (1) Daniels Server war vor D76 eingerichtet (Konto, keine Bibliothek); dafür bietet die leere Bibliothek jetzt „Medienordner anlegen“ (`POST /api/v1/libraries/media-folder`, nur ohne Bibliotheken, `377fb42`). (2) „Medienordner öffnen“ blieb ausgegraut, nachdem der Ordner entstand, weil ein Menüleistenmenü seine erste Darstellung behält; der Eintrag entscheidet jetzt beim Klick und öffnet ohne Ordner die Weboberfläche (`6ec0396`).
- Bonjour-Vorauswahl eines einzelnen Servers in der App nur im Code, nicht im echten Netz geprüft.
