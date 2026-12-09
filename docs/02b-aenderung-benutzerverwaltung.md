# Änderungsanalyse: Benutzerverwaltung, Einladungen und Rechte

> Status: beantwortet (2026-11-09, Daniel; D47 bis D51, jeweils Empfehlung) · eingearbeitet in 02 v0.3, 04 v0.3, 04a v0.3, ADR 0011, 05 v0.2; freigegeben mit G5 (D53) · Anlass: Daniel am 2026-11-09: „Benutzerverwaltungssystem, wo der Admin Benutzer und deren Rechte verwalten kann … eine Person aus nem anderen Haushalt einladen … Rechte auswählen ob nur Konsum oder auch Medien suchen und anfragen usw.“ · Betrifft: 02-produktbrief v0.2, 04-architektur v0.2, 04a v0.2, 05 v0.2

## Ergebnis zuerst

Die Architektur v0.2 kennt nur **Profile eines Haushalts** mit den festen Rollen Admin, Erwachsen und Kind (04a Abschnitt 1). Für Gäste aus anderen Haushalten reicht das nicht. Vorschlag: **Konto und Profil trennen**. Ein Konto ist ein Login (Person oder Gasthaushalt) mit einem **Rechtesatz**; darunter liegen ein oder mehrere Profile zum Schauen, die Rechte nur weiter einschränken können. Der Admin lädt per **Einladungslink oder QR-Code** ein, wählt eine **Vorlage** („Nur schauen“, „Schauen und wünschen“, „Familie“, „Mitverwalter“) und passt Einzelrechte, Bibliotheken, Altersgrenze, Stream-Limit und Wunschkontingent an. Der Server prüft jedes Recht selbst, Web und App blenden nur aus. Gäste von außerhalb brauchen Fernzugriff (R26). Neu im Produktbrief: R49 bis R55. Umfang: Konten, Rechte und Einladungen in M1, Wunschrechte und Kontingente in M2a, Annahme und Kontolöschung in der App in M3 und M4.

## 1. Vorbilder (nur Muster, kein Code)

| Vorbild | Was es löst | Übernahme | Quelle |
|---|---|---|---|
| Jellyfin `UserPolicy` | Je Benutzer: Admin, gesperrt, Fernzugriff, Wiedergabe, Transcoding getrennt nach Audio und Video, Remux, Löschen, Download, freigegebene Ordner, höchste Altersfreigabe, Zeitpläne, `MaxActiveSessions`, `RemoteClientBitrateLimit`, Sperre nach Fehlanmeldungen | Bibliotheksfreigabe, Stream- und Bitratengrenze, Transcoding-Recht, Fehlanmeldesperre. Lizenz GPL-2.0, daher nur Muster | [41] |
| Overseerr bzw. Nachfolger Seerr | Bitfeld-Rechte: `REQUEST`, getrennt nach Film und Serie, `AUTO_APPROVE` je Art, `MANAGE_REQUESTS`, `MANAGE_USERS`, `ADMIN`, 4K-Wünsche getrennt, `REQUEST_VIEW`, `RECENT_VIEW`, `WATCHLIST_VIEW` | Wünschen und Auto-Freigabe je Art, Freigeben, Benutzer verwalten, Kontingente. Overseerr archiviert, Seerr aktiv, beide MIT | [42] |
| Plex | Unterscheidet Haushalt (Plex Home) und Freunde mit geteilten Bibliotheken | Begriffe Haushalt und Gast; Freigabe je Bibliothek | [1] |
| Tailscale Node Sharing | Einzelne Maschine an Nutzer anderer Tailnets freigeben, in allen Tarifen, eingehend isoliert | dokumentierter Fernzugriffsweg für Gäste ohne eigene Domain | [44] |

Lücke bei den Vorbildern: Keins verbindet Rechte mit Agenten. Hier gilt weiter ADR 0003: Agentenschlüssel hängen an einem Konto, haben höchstens dessen Rechte und können nie freigeben.

## 2. Modell

| Begriff | Bedeutung | Neu oder geändert |
|---|---|---|
| Konto | Login mit Name, Passwort (Argon2id), optional zweitem Faktor; gehört zum Betreiberhaushalt oder ist Gast; trägt den Rechtesatz | neu (ersetzt Rolle am Profil) |
| Eigentümer | das Konto aus dem Einrichtungsassistenten; immer genau eins; nicht löschbar und nicht herabstufbar; Übertragung nur aktiv | neu |
| Profil | Zuschauer innerhalb eines Kontos mit Verlauf, Sprachen, Merkliste; Kinderprofil mit Altersgrenze und PIN beim Verlassen | geändert: Rechte nur einschränkend |
| Rechtesatz | Einzelrechte plus Grenzen (Abschnitt 3); aus Vorlage erzeugt, danach frei änderbar | neu |
| Vorlage | benannte Voreinstellung eines Rechtesatzes; Änderung einer Vorlage wirkt nicht rückwirkend | neu |
| Einladung | einmaliger Link oder QR-Code mit Rechtesatz, Bibliotheken, Ablauf | neu |
| Gerät | gekoppelte App, gehört zu einem Konto | geändert: vorher Profil |
| Agentenschlüssel | gehört zu einem Konto; Umfang höchstens dessen Lese- und Vorschlagsrechte | geändert |

Wirksame Rechte = Rechtesatz des Kontos ∩ Einschränkungen des Profils ∩ Serverregeln (zum Beispiel ist Fernzugriff serverweit aus). Ein Profil kann nie mehr als sein Konto.

## 3. Rechtekatalog (Vorschlag)

| Gruppe | Recht oder Grenze | Wirkung |
|---|---|---|
| Schauen | `play` | abspielen, weiterschauen, Merkliste, Bewertungen |
| | Bibliotheken | Auswahl oder alle; Titel außerhalb erscheinen nirgends: Suche, Verlauf, Vorschläge, API, MCP |
| | Altersgrenze des Kontos | Obergrenze für alle Profile des Kontos (R14) |
| | `play.transcode` | darf Transcoding auslösen; ohne Recht nur Direktwiedergabe und Remux |
| | Streams gleichzeitig | Zahl je Konto (Vorschlag Gast: 2) |
| | Bitrate außerhalb des Heimnetzes | Obergrenze je Konto oder serverweit |
| | `remote` | darf von außerhalb des Heimnetzes zugreifen |
| Entdecken | `discover` | sieht den Katalog über die eigene Bibliothek hinaus (Titel, die es noch nicht gibt) |
| Wünschen | `request.movie`, `request.series`, `request.book` | Wunsch erzeugen; ohne Auto-Freigabe entsteht eine Anfrage (R01); `request.book` seit Stufe 2 (E-Book oder Hörbuch eines Werks) |
| | `request.auto.movie`, `request.auto.series`, `request.auto.book` | Wunsch startet sofort die Überwachung |
| | Kontingent | Zahl je Art und Zeitraum (Vorschlag Gast: 5 Filme und 2 Serien je Woche) |
| | `request.uhd` | darf 4K wünschen (eigene Qualitätsstufe) |
| Freigeben | `approve` | Anfragen anderer freigeben, ablehnen, ändern |
| Verwalten | `library.edit` | Zuordnung, Metadaten, Sammlungen |
| | `library.delete` | Löschen und Aufräumregeln, immer über Journal und Papierkorb (ADR 0004) |
| | `acquisition.manage` | Indexer, Download-Wege, Qualitäts- und Sprachregeln |
| | `users.manage` | Konten, Einladungen, Rechte; kann keine Rechte vergeben, die es selbst nicht hat; Eigentümer bleibt unantastbar |
| | `server.manage` | Einstellungen, Backup, Restore, Agentenschlüssel, Fernzugriff |
| Profile | `profiles.manage` | eigene Profile anlegen, auch Kinderprofile, innerhalb der Kontogrenzen |

Vorlagen:

| Vorlage | Rechte |
|---|---|
| Nur schauen | `play`, gewählte Bibliotheken, `remote`, 2 Streams, kein Transcoding, Kontingent 0 |
| Schauen und wünschen | wie oben plus `discover`, `request.movie`, `request.series`, `request.book`, Kontingent 5 Filme, 2 Serien und 5 Bücher je Woche, ohne Auto-Freigabe |
| Familie | alle Bibliotheken, `play.transcode`, `discover`, Wünschen mit Auto-Freigabe, `approve`, `profiles.manage` |
| Mitverwalter | Familie plus `library.edit`, `library.delete`, `acquisition.manage`, `users.manage` |
| Eigentümer | alles, nur einmal |

## 4. Abläufe

### Einladen

| Schritt | Ablauf |
|---|---|
| 1 | Admin mit `users.manage` öffnet im Web „Person einladen“, wählt Vorlage, passt Rechte, Bibliotheken, Altersgrenze und Ablauf an (Vorschlag: 7 Tage, einmalig) |
| 2 | Server prüft, ob eine Adresse von außen konfiguriert ist (R26). Ohne sie: Hinweis, dass die Einladung nur im Heimnetz funktioniert, mit Verweis auf Reverse-Proxy oder Tailscale-Freigabe |
| 3 | Server erzeugt Link und QR-Code mit zufälligem Einmalgeheimnis (nur als Hash gespeichert) und Server-Fingerabdruck. Kein Mailversand nötig; Admin teilt den Link selbst |
| 4 | Gast öffnet den Link im Browser oder in der App (Universal Link), legt Namen und Passwort fest und bestätigt einen kurzen Hinweis zu Datenschutz (Abschnitt 6) |
| 5 | Konto entsteht mit genau dem Rechtesatz der Einladung; die Einladung ist verbraucht; der Admin sieht „angenommen“ |
| 6 | Gast koppelt weitere Geräte wie bisher (Szenario App-Kopplung), nur innerhalb seines Kontos |

Ohne Einladung gibt es keine Registrierung. Eine offene Selbstregistrierung ist nicht vorgesehen.

### Ändern, sperren, entfernen

| Aktion | Wirkung |
|---|---|
| Rechte ändern | gilt ab der nächsten Anfrage; laufende Streams ohne neues Recht enden spätestens mit dem nächsten HLS-Segment |
| Sperren oder Ablauf | alle Sitzungen, Gerätetoken und Agentenschlüssel des Kontos sofort ungültig; Daten bleiben |
| Entfernen durch Admin | Konto, Profile, Geräte, Schlüssel, Verlauf werden gelöscht; Wünsche bleiben ohne Personenbezug („gelöschtes Konto“) erhalten, damit Journal und Gründe (R21) nachvollziehbar bleiben |
| Löschen durch den Gast | gleiche Wirkung; in Web und App erreichbar (Apple-Regel 5.1.1(v), [45]) |
| Passwort vergessen | Admin erzeugt einen einmaligen Zurücksetzen-Link; kein Mailserver nötig |

## 5. Neue Anforderungen für den Produktbrief

| ID | User Story | Abnahme (WENN, DANN SOLL) | Priorität |
|---|---|---|---|
| R49 | Als Admin möchte ich Personen, auch aus anderen Haushalten, per Einladung aufnehmen. | WENN eine Einladung angenommen wird DANN SOLL ein Konto mit genau den gewählten Rechten entstehen; Einladungen sind einmalig, laufen ab und sind widerrufbar; ohne Einladung keine Registrierung. | Muss |
| R50 | Als Admin möchte ich Rechte je Konto aus Vorlagen wählen und einzeln anpassen. | WENN ein Konto eine Aktion ohne Recht aufruft DANN SOLL der Server mit `forbidden` ablehnen, unabhängig vom Client; Web und App zeigen die Aktion nicht an. | Muss |
| R51 | Als Admin möchte ich je Konto Bibliotheken, Altersgrenze, gleichzeitige Streams, Transcoding und Bitrate begrenzen. | WENN das Stream-Limit erreicht ist DANN SOLL ein weiterer Start mit Grund abgelehnt werden; Titel aus nicht freigegebenen Bibliotheken erscheinen in keiner Antwort, auch nicht über MCP. | Muss |
| R52 | Als Admin möchte ich Wünsche von Konten kontingentieren. | WENN ein Konto sein Kontingent erreicht DANN SOLL ein weiterer Wunsch abgelehnt und der Zeitpunkt des nächsten freien Wunsches angezeigt werden. | Muss |
| R53 | Als Admin möchte ich Konten sperren, ablaufen lassen und entfernen. | WENN ein Konto gesperrt wird DANN SOLL die nächste Anfrage jedes Geräts und Schlüssels dieses Kontos `unauthenticated` erhalten. | Muss |
| R54 | Als Gast möchte ich mein Konto selbst löschen, auch in der App. | WENN ein Nutzer sein Konto löscht DANN SOLLEN Konto, Profile, Verlauf und Geräte entfernt werden; der Eigentümer kann sich nicht selbst löschen. | Muss (Guideline 5.1.1(v)) |
| R55 | Als Gast möchte ich wissen, was der Admin über meine Nutzung sieht. | WENN ein Admin Konten verwaltet DANN SOLL er nur sehen, was D48 festlegt; die Einladung zeigt das vor der Annahme an. | Muss |

Ergänzung bestehender Anforderungen:

- R01: „Freigeber“ heißt künftig Konto mit `approve`.
- R14: Altersgrenze zweistufig: Konto als Obergrenze, Profil darunter.
- R20, R22: Agentenschlüssel gehören zu einem Konto und erben höchstens dessen Rechte.
- R26: Einladungen nach außen setzen einen dokumentierten Fernzugriff voraus; Tailscale-Freigabe als zweiter Weg [44].
- R39: Assistent legt das Eigentümerkonto an.
- R36 (Freundesgruppen über CloudKit, später) bleibt getrennt: Das ist Teilen von Verlauf zwischen Servern, kein Zugang zum Server.
- Q04: Konten mit Verwaltungsrechten brauchen bei aktivem Fernzugriff einen zweiten Faktor (TOTP), Vorschlag D50. Passkeys später.

## 6. Recht, Datenschutz, Apple

| Punkt | Folge für das Produkt | Beleg |
|---|---|---|
| Öffentliche Wiedergabe: Öffentlich ist eine Wiedergabe für eine Mehrzahl von Personen, die nicht durch persönliche Beziehungen verbunden sind | Einladungsdialog weist darauf hin, nur persönlich bekannte Personen einzuladen. Keine öffentliche Registrierung, keine öffentlichen Freigabelinks, keine Bezahlfunktionen zwischen Betreiber und Gästen (neu unter „Nie“, R35). Verantwortung liegt beim Betreiber. Keine Rechtsberatung, Annahme | § 15 Abs. 3 UrhG [43]; Privatkopie nur ohne Erwerbszweck, § 53 Abs. 1 UrhG [46] |
| Daten der Gäste liegen auf dem Server des Betreibers, nicht bei Symaira | App-Datenschutzangabe „keine Daten erfasst“ bleibt möglich (Q08). Ob die Haushaltsausnahme der DSGVO für Gäste greift, ist eine Annahme und wird nicht zugesichert; darum Transparenz vor Annahme (R55) und Selbstlöschung (R54) | Annahme |
| App erlaubt Kontoerstellung über Einladungslink | Kontolöschung muss in der App möglich sein | Guideline 5.1.1(v) [45] |
| App bleibt Konsum-App (D34) | Benutzerverwaltung nur im Web; die App zeigt Wünschen nur mit Recht | D34 |

## 7. Architekturfolgen

| Bereich | Änderung |
|---|---|
| Daten (04a Abschnitt 1) | neu `account` (id, name, art: eigentümer, haushalt, gast, pw_hash, totp_secret_ref, status, ablauf), `permission_set` (account, rechte als Liste, bibliotheken, altersgrenze, streams_max, bitrate_remote_max, kontingente), `invitation` (id, token_hash, rechtesatz, ablauf, angenommen_von, widerrufen), `request_quota_usage`; `profile` verliert `rolle`, bekommt `account_id` und Einschränkungen; `device` und `api_key` bekommen `account_id` |
| Modul `auth` | prüft wirksame Rechte zentral als Middleware je Route (Deny by default); Rechte sind ein geschlossener Enum im Code, keine freien Zeichenketten |
| `catalog`, `context`, MCP | Bibliotheksfilter auf Abfrageebene, nicht erst in der Ausgabe |
| `playback` | Stream-Zähler je Konto, Token-Prüfung je Segment, Bitrate- und Transcoding-Grenze bei der Entscheidung Direkt, Remux, Transcode |
| `acquisition.wanted` | Kontingent und Auto-Freigabe vor Anlage einer Anfrage |
| API (04a Abschnitt 3) | `GET/POST /accounts`, `PATCH /accounts/{id}`, `POST /accounts/{id}/disable`, `DELETE /accounts/{id}`, `DELETE /me`, `GET/POST /invitations`, `DELETE /invitations/{id}`, `POST /invitations/{token}/accept`, `GET /permission-templates`; alle Verwaltungsrouten nur mit Web-Sitzung und `users.manage` |
| Bedrohungen (04a Abschnitt 4) | Einladungslink geleakt: einmalig, Ablauf, widerrufbar, Admin sieht Annahme; Rechteausweitung durch Mitverwalter: kann nur eigene Rechte vergeben; Brute Force: Sperre nach Fehlanmeldungen wie bei Jellyfin [41]; Informationsabfluss über Suche oder MCP: Bibliotheksfilter in der Abfrage, Vertragstest |
| Neuer ADR | 0011 Konten, Rechtesätze und Einladungen |

## 8. Roadmap-Folgen

| Schritt | Umfang |
|---|---|
| M1 | Eigentümer, Konten, Rechtesätze, Vorlagen, Einladungen per Link und QR im Web, Bibliotheksfreigabe, Streams und Transcoding-Recht, Sperren und Löschen, TOTP nach D50; Abnahme: Rechte-Matrix-Test (jede Route gegen jede Vorlage), Gast aus anderem Netz über Reverse-Proxy und über Tailscale-Freigabe |
| M2a | Wunschrechte je Art, Auto-Freigabe, Kontingente, `approve` |
| M3, M4 | Einladung in der App annehmen (Universal Link), Konto löschen in der App, App zeigt nur erlaubte Aktionen |
| M5 | tvOS: Konto- und Profilwahl, Einladung per QR auf einem anderen Gerät annehmen |

Neues Risiko RK18: Rechteprüfung lückenhaft, Gäste sehen oder tun mehr als erlaubt (Wahrscheinlichkeit mittel, Auswirkung hoch). Gegenmaßnahme: Deny by default, Rechte-Matrix-Test in CI, Bibliotheksfilter in der Abfrage.

## 9. Entscheidungen

| ID | Frage | Empfehlung |
|---|---|---|
| D47 | Rechte als Vorlagen plus Einzelrechte oder nur feste Rollen? | Vorlagen plus Einzelrechte |
| D48 | Was sieht der Admin über Gäste? | laufende Sitzungen und Nutzungsmengen; Titelverlauf nur, wenn der Gast es freigibt |
| D49 | Dürfen Gäste eigene Profile, auch Kinderprofile, anlegen? | ja, mit `profiles.manage`, innerhalb der Kontogrenzen |
| D50 | Zweiter Faktor für Verwaltungskonten bei Fernzugriff? | Pflicht (TOTP) |
| D51 | Wann? | Konten, Rechte, Einladungen in M1; Wunschrechte in M2a |
