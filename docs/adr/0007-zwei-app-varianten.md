# ADR 0007: Eine Client-Codebasis, zwei Varianten: App Store und Selbstbau

- Status: angenommen (2026-11-09, Daniel, G4 erneut D43)
- Bezug: R15, R43, R45, Q12; D34, D35, D39, D42

## Kontext

Die App im offiziellen App Store darf nur Abspielen, Bibliothek, Profile und Wünsche (D34) und keinen automatischen Abruf aus Streaming-Konten enthalten (D35, Guideline 5.2.2 [14]). Daniel will den automatischen Abruf trotzdem für seinen Haushalt behalten, als Selbstbau und interne TestFlight-Verteilung (D42). Apple verlangt für die Prüfung ein Demo-Konto oder einen vollständigen Demo-Modus [14]; gewählt ist ein Demo-Modus ohne Server (D39).

## Entscheidungstreiber

- App-Store-Zulassung ohne Sonderwege
- Ein Codebestand für iOS, iPadOS, macOS und tvOS
- Kein Code des automatischen Abrufs im App-Store-Binary

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Eine Codebasis, Build-Flag bzw. eigenes Target für die Selbstbau-Variante | ein Bestand, App-Store-Binary enthält den Abruf nicht | zwei Build-Konfigurationen testen |
| Abruf per Laufzeitschalter in derselben App | ein Binary | Code ist im App-Store-Binary enthalten; Review-Risiko |
| Zwei getrennte Apps | klare Trennung | doppelte Pflege |

## Entscheidung

Eine SwiftUI-Codebasis mit zwei Targets: `SymairaMedia` (App Store, Universal-App für iPhone, iPad, Mac, Apple TV) und `SymairaMediaSelbstbau` (zusätzlich WatchCore-Anbieterabruf, nur iOS). Der Anbieterabruf liegt in einem Modul, das nur das Selbstbau-Target linkt. Der Demo-Modus ist Teil beider Targets und spielt eingebaute kurze Clips unter freier Lizenz.

## Konsequenzen

- Positiv: App-Store-Binary ohne Abrufcode; Watch geht ohne Neuentwicklung auf
- Negativ: zwei Targets in CI; Demo-Clips vergrößern die App
- Folgearbeit: Lizenz und Größe der Demo-Clips festlegen; Review-Notizen schreiben

## Prüfung

Falsch, wenn App Review den Demo-Modus nicht akzeptiert oder die Wunschfunktion als Beschaffung wertet (RK13). Dann Wünsche aus der App nehmen oder einen Demo-Server als kostenpflichtige Entscheidung vorlegen.
