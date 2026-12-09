# ADR 0012: Swift-Pakete für die App, dünne App-Targets

- Status: angenommen (2026-11-09, Daniel; D60), präzisiert durch D71 (AppKit statt eigenem UI-Paket)
- Bezug: ADR 0007, ADR 0008, D02, D58, D61, D71; AppKit `GUIDELINES.md`; M3 bis M5, Stufe 2 und 3 (D12)

## Kontext

Alle Medienarten bleiben dauerhaft in einer App (D58). Dieselbe Codebasis baut zwei Targets (App Store und Selbstbau, ADR 0007) für vier Plattformen (iOS, iPadOS, macOS, tvOS). Später kommen Hörbücher, E-Books und Musik mit eigenen Wiedergabe- und Lesefunktionen dazu. Der Anbieterabruf darf nicht im App-Store-Binary landen (ADR 0007).

## Entscheidung

Lokale Swift-Pakete im Repo, die App-Targets enthalten nur Einstieg, Navigation und Zusammenbau. Grundlage ist AppKit mit exaktem Pin (Architektur: 0.18.1, D02, D71; seit 2026-11-10 als Swift-Paket in `symaira-corekit/swift/`, Pin `symaira-corekit` `exact: "0.20.0"`, inhaltsgleich zu 0.18.1, CoreKit ADR 0006): Farben, Typografie, Abstände, Icons, Komponenten und Shell kommen aus `SymairaTheme`, Geheimnisse und Gerätetoken über `SymairaKeychain`. Das Produkt hat kein eigenes Theme, keine eigenen Tokens, Schriften, Icons und keine eigene Shell (AppKit `GUIDELINES.md` NN-2, NN-10, Abschnitt 14). Startschnitt (Namen werden im M3-Plan festgelegt):

| Paket | Inhalt | Ab |
|---|---|---|
| `SymmediaKit` | API-v1-Client, Bonjour-Suche, Kopplung, Modelle, Rechte für die Anzeige; Gerätetoken über `SymairaKeychain` | M3 |
| `VideoPlayback` | AVKit-Wiedergabe, HLS, Fortschritt; Bedienelemente aus `SymairaTheme` | M3 |
| `ProviderHistory` | Anbieterabruf (WatchCore), nur vom Selbstbau-Target gelinkt | M4 |
| `AudioPlayback`, `Reader` | Hörbücher und Musik, E-Books | Stufe 2 und 3 |

Produktansichten (Start, Werkseite, Suche, Einstellungen) liegen im App-Target oder im jeweiligen Paket und bestehen nur aus AppKit-Komponenten und -Rollen. Ein wiederverwendbares Muster, das AppKit noch nicht hat (etwa Regal mit Covern, wischbare Bereichsleiste), wird zuerst in AppKit gebaut, freigegeben und über den Pin übernommen; es entsteht nie als Kopie im Produkt (NN-10, AppKit Abschnitt 15). Fachansichten ohne Wiederverwendungswert (Werkseite, Player, Leser) bleiben im Produkt.

Die macOS-Server-App (ADR 0008) überwacht `symmedia serve` mit `SymairaDaemonKit` und prüft Updates mit `SymairaUpdateCheck`; die App aus dem App Store nutzt keinen eigenen Update-Check.

Ein Paket entsteht erst, wenn sein Meilenstein beginnt. Abhängigkeiten zeigen nur nach innen: Wiedergabe-Pakete hängen von `SymmediaKit` und `SymairaTheme` ab, nie umgekehrt.

## Konsequenzen

- Positiv: App-Store-Binary enthält den Abruf nachweisbar nicht; Logiktests laufen ohne Simulator; neue Medienarten kommen als Modul in dieselbe App
- Negativ: mehr Paketstruktur ab M3; Paketgrenzen müssen bei Änderungen mitgepflegt werden
- Folgearbeit: CI-Check, dass das App-Store-Target `ProviderHistory` nicht linkt; AppKit-Prüfung `scripts/gui-review.py` auf die Produktquellen in CI; tvOS-Unterstützung in AppKit vor M5 (S8)

## Prüfung

Falsch, wenn Paketgrenzen in M3 oder M4 laufend verschoben werden müssen oder die Build-Zeit spürbar leidet. Dann Pakete zusammenlegen, die Target-Trennung aus ADR 0007 bleibt.
