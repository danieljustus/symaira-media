# ADR 0009: Eingebauter, verschlüsselter Geheimnisspeicher; SymVault optional

- Status: angenommen (2026-11-09, Daniel, G4 erneut D43)
- Bezug: R07, R22, Q04; D33

## Kontext

v0.1 nahm an, dass Geheimnisse (Indexer-Schlüssel, Usenet-Zugang, Tokens externer Clients und Fremdserver) als `symvault://`-Referenzen in SymVault liegen. Öffentliche Nutzer haben kein SymVault. Agenten dürfen nie Werte sehen (R22).

## Entscheidungstreiber

- Funktioniert ohne Symaira-Werkzeuge
- Geheimnisse nie im Klartext in Datenbank, Backup oder Logs
- Standalone-first, SymVault als Laufzeitoption

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Verschlüsselte Tabelle in SQLite, Schlüssel außerhalb der Datenbank | ein System, Backup ohne Klartext | Schlüsselverwaltung je Plattform |
| Nur Umgebungsvariablen | einfach | unbequem im Assistenten, kein Ändern zur Laufzeit |
| Pflicht SymVault | Symaira-Standard | für Öffentlichkeit untauglich |

## Entscheidung

Geheimnisse liegen als Chiffrat in der Tabelle `secret` (authentifizierte Verschlüsselung). Der Schlüssel liegt auf macOS in der Keychain, im Docker-Betrieb in einer Datei mit Rechten 600 im Konfigurations-Volume oder in einer Umgebungsvariablen. Statt eines Werts kann jeder Eintrag eine `symvault://`-Referenz sein (CoreKit `secretref`). API, CLI und MCP liefern nur Kennungen.

## Konsequenzen

- Positiv: öffentliche Nutzer brauchen nichts zusätzlich; Daniel kann SymVault weiter nutzen
- Negativ: Verlust des Schlüssels macht Geheimnisse unbrauchbar; Backup-Doku muss das sagen
- Folgearbeit: Schlüsselrotation und Wiederherstellungsweg beschreiben

## Prüfung

Falsch, wenn Nutzer den Schlüssel häufig verlieren oder Backups ohne Schlüssel zurückspielen; dann Exportweg mit Passphrase ergänzen.
