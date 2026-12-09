# ADR 0004: Destruktive Dateioperationen nur über Journal und Papierkorb

- Status: angenommen (2026-11-09, Daniel, G4 D23)
- Bezug: R05, R06, R23, Q01, RK11

## Kontext

Die Mediarium-Analyse fand einen Löschfallback, wenn das Verschieben in den Papierkorb scheitert, und empfiehlt: erst Wiederherstellungseintrag, dann Verschieben, erst danach Bibliothekszustand ändern; ein Journal muss Datei- und Datenbankteil zusammenführen [I3] Muster 1. Dateisystem und SQLite bilden keine gemeinsame Transaktion [I3]. Daniels heutige Regel: gesehene Filme nach 1 Tag, 7 Tage Papierkorb, Tag „behalten“ schützt, höchstens 50 je Lauf, nur bei vollständigem Verlauf jünger als 48 h [I10].

## Entscheidungstreiber

- Kein Datenverlust (Z4, Q01)
- Wiederholbarkeit nach Absturz
- Sichtbare offene Aufträge statt stiller Fallbacks

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Journal plus Papierkorb auf demselben Datenträger | atomare Umbenennung, wiederherstellbar | Speicher bleibt bis Fristende belegt |
| Direkt löschen mit Bestätigung | einfach | widerspricht Q01 |
| Betriebssystem-Papierkorb | vertraut | nicht auf Linux und HA verfügbar |

## Entscheidung

Jede destruktive Operation (Upgrade-Ersatz, Aufräumen, manuelles Entfernen) schreibt zuerst einen Journaleintrag, verschiebt dann per Umbenennung in `.symmedia-trash` auf demselben Datenträger und ändert erst danach den Katalog. Scheitert ein Schritt, bleibt der Eintrag offen und sichtbar; es gibt keinen Fallback auf Löschen. Endgültiges Löschen ist ein eigener Job nach Fristablauf. Beim Start werden offene Einträge abgeglichen. Aufräumen verlangt Vorschau, Mengenbegrenzung und einen vollständigen, frischen Verlauf.

## Konsequenzen

- Positiv: Prüfpflichten aus [I3] werden testbar
- Negativ: Papierkorb belegt Platz; Speicherwarnung nötig
- Folgearbeit: Tests für Papierkorbfehler, belegten Restore-Pfad, verspäteten Teil-Sync

## Prüfung

Falsch, wenn je eine Datei ohne abgelaufene Frist verschwindet (Z4). Prüfung bei jedem Restore-Test.
