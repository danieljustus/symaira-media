# ADR 0003: Ein Befehlskern mit Vorschlag, Freigabe und Protokoll für alle Mutationen

- Status: angenommen (2026-11-09, Daniel, G4 D23)
- Bezug: R01, R20, R21, Q04; D02

## Kontext

Der Produktfokus ist Mensch-Agent-Zusammenarbeit (D02): Agenten lesen und schlagen vor, Menschen entscheiden (R20). Mediarium-Analyse empfiehlt, Rechte und Mutation zu zentralisieren und Anfragefreigabe über dieselbe fachliche Mutation wie direkte Anlage zu führen [I3] Muster 5. Audible trennt Automation und sensible Aktionen bei der Freigabe [I5] Muster 7.

## Entscheidungstreiber

- Ein Pfad für alle Schreibaktionen, damit Rechte, Protokoll und Idempotenz nicht pro Oberfläche nachgebaut werden
- Nachvollziehbarkeit jeder automatischen Entscheidung
- Agenten dürfen nie selbst freigeben

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Zentraler Befehlskern für alle Auftraggeber | ein Rechte- und Protokollmodell | jede Mutation braucht einen Befehlstyp |
| Nur MCP-Werkzeuge mit Freigabe, Oberflächen schreiben direkt | weniger Aufwand | zwei Wahrheiten, Lücken im Protokoll |
| Agenten mit vollen Rechten und Rücknahme | schnell | widerspricht R20 |

## Entscheidung

Jede Schreibaktion ist ein `command` mit Art, Auftraggeber (Profil, Agent, Regel), Begründung, Nutzlast und Idempotenz-Schlüssel. Menschen mit passendem Recht führen direkt aus; Agentenschlüssel erzeugen nur Vorschläge. Freigabe durch einen Menschen oder durch eine stehende Regel, die nur Daniel anlegt. Ausführung und Ergebnis werden angehängt, nie überschrieben.

## Konsequenzen

- Positiv: R20 und R21 sind strukturell erfüllt; Freigaben erscheinen in App, Web und als SSE-Ereignis
- Negativ: mehr Typen und Tests; schnelle Admin-Aktionen brauchen ebenfalls Befehle
- Folgearbeit: Befehlskatalog für Stufe 1; Freigabe-Eingang in App und Web

## Prüfung

Falsch, wenn Daniel Freigaben als Bremse empfindet und stehende Regeln die Mehrheit der Befehle abdecken; dann Regeln vereinfachen, nicht den Kern umgehen.
