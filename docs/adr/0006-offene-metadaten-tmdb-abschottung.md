# ADR 0006: Offene Metadaten; TMDB-Felder herkunftsmarkiert und vom Agentenvertrag ausgeschlossen

- Status: angenommen (2026-11-09, Daniel, G4 D23)
- Bezug: R08, R14, Q09, RK5, RK8

## Kontext

TMDB-Bedingungen enthalten eine Klausel zur Nutzung „in connection with, including for training, a machine learning (ML) or artificial intelligence (AI) based Application“ [16]. TVmaze und Wikidata sind offen lizenziert [19], [20]. Wikidata führt die FSK-Altersfreigabe als Eigenschaft P1981 [34]. D14: offene Quellen als Grundlage, TMDB nur für Bilder und Anzeige, nie an Agenten.

## Entscheidungstreiber

- Agentenvertrag ohne AGB-Risiko (Q09)
- Kinderprofile brauchen Altersfreigaben (R14)
- Adapter austauschbar (Q06)

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Herkunft je Feld speichern und im Vertrag filtern | prüfbar, flexibel | mehr Datenmodell |
| TMDB gar nicht nutzen | kein Risiko | schwächere Bilder |
| TMDB voll nutzen | beste Abdeckung | widerspricht D14 |

## Entscheidung

Jedes Metadatenfeld trägt eine Herkunft (`tvmaze`, `wikidata`, `tmdb`, `manuell`). Serien aus TVmaze, Filme und IDs aus Wikidata, FSK aus Wikidata P1981 mit manueller Freigabe durch Eltern, Bilder aus TMDB. CLI, MCP und Agentenantworten filtern Felder mit Herkunft `tmdb` serverseitig; ein Vertragstest sichert das ab.

## Konsequenzen

- Positiv: D14 ist technisch erzwungen, nicht nur Konvention
- Negativ: Filmabdeckung und FSK-Abdeckung hängen an Wikidata (RK5)
- Folgearbeit: Spike S5 und S7 messen Abdeckung an einer echten Bibliothek

## Prüfung

Falsch, wenn Spike S5 oder S7 eine Abdeckung zeigt, mit der Kinderprofile oder Zuordnung unbrauchbar werden. Dann Quellen neu entscheiden; kostenpflichtige Quellen nur mit Daniels Freigabe.
