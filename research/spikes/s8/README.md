# Spike S8: Bauen die Symaira-Pakete für tvOS?

> Status: abgeschlossen 2026-11-13 · Freigabe: D10, D82 · Ergebnis: **Erfolg**, Abbruchkriterium nicht erreicht

## Ergebnis zuerst

„AppKit“ heißt heute `symaira-corekit` (Swift-Paket seit v0.20.0, ADR 0006); `symaira-appkit` ist archiviert. Der gepinnte Stand 0.20.0 hat keinen tvOS-Eintrag und `SymairaTheme` bricht mit 10 Fehlern. Der Fehler ist in CoreKit schon behoben (Issue #469, in v0.21.0 und v0.22.x veröffentlicht). Mit dem Pin `exact: "0.22.1"` und `.tvOS(.v18)` in `apple/Package.swift` bauen `SymairaTheme`, `SymairaKeychain`, `SymmediaKit` und `VideoPlayback` für den tvOS-Simulator ohne einen Fehler und ohne Codeänderung am Produkt. `MediaApp` baut nicht von selbst: Buchleser (WebKit und PDFKit gibt es auf tvOS nicht) und 11 weitere Stellen in 5 Dateien brauchen Weichen oder Ersatz. Im Messversuch baute `MediaApp` danach. Das ist keine starke Plattformabhängigkeit, also kein Abbruch. CoreKit braucht nichts Neues, daher kein neues Issue.

## Vorgehen

- Xcode 27.2 (27B52), tvOS-Simulator-SDK 27.2 (24K122). Gebaut mit `xcodebuild -scheme <Ziel> -destination 'generic/platform=tvOS Simulator'` (`swift build` reicht für tvOS nicht).
- **Ausgangslage:** `apple/Package.swift` vom Stand `main` 941aee3 mit Pin 0.20.0, ohne tvOS-Plattform.
- **CoreKit lokal:** `git archive` der Tags v0.20.0 und v0.22.1 nach `Symaira_Dev/tmp/symaira-media/s8/`, ohne das Hauptverzeichnis von CoreKit zu berühren. `SymairaTheme` und `SymairaKeychain` einzeln im CoreKit-Paket gebaut. Danach eine Kopie von `apple/` mit `.package(path:)` auf die lokale Kopie von 0.22.1 und `.tvOS(.v18)`.
- **MediaApp:** in der Kopie Fehler Runde für Runde geschlossen (Swift meldet die Fehler je Phase, ein fehlendes Modul verdeckt alle weiteren), nur um die vollständige Liste zu bekommen. Die Kopie liegt als Patch in den Rohdaten, nicht im Repo.
- **Endprüfung** im Repo mit dem echten Pin 0.22.1 von GitHub; `make apple-test` für macOS und ein iOS-Simulator-Build von `MediaApp` für iOS.
- Rohdaten (24 Logs, Patch) außerhalb des Repos in `_planning/symaira-media/research/spikes/s8/out/` (D55).

## Ergebnis je Ziel

Fehler sind eindeutige Stellen (Datei und Zeile), nicht die mehrfach gedruckten Meldungen.

| Ziel | Pin 0.20.0 | Pin 0.22.1 |
|---|---|---|
| `SymairaKeychain` (CoreKit allein) | baut ✅ (0 Fehler) | baut ✅ |
| `SymairaTheme` (CoreKit allein) | **10 Fehler** | baut ✅ |
| `SymmediaKit` | baut ✅ (0 Fehler) | baut ✅ |
| `VideoPlayback` | **11 Fehler**, alle in `SymairaTheme` | baut ✅ |
| `MediaApp` | 1 Fehler (WebKit), verdeckt weitere | 1 Fehler (WebKit), dahinter 11 weitere Stellen (siehe unten) |

`SymmediaKit` baut mit 0.20.0, weil es nur `SymairaKeychain` braucht (Security, Foundation, Network). Ohne tvOS-Eintrag im Paket nimmt SwiftPM das Standardziel; mit `.tvOS(.v18)` gilt dasselbe, ohne Änderung.

### Fehler in `SymairaTheme` 0.20.0 (11 Stellen im Baum, Einordnung)

| Fehler | Stellen | Klasse |
|---|---|---|
| `onHover(perform:)` nicht verfügbar auf tvOS | `SymairaIcon` (2), `SymairaWorkspace` (1) | kleine Weiche |
| `keyboardShortcut` nicht verfügbar auf tvOS | `Onboarding` (2), `SheetScaffold` (2) | kleine Weiche |
| `glassEffect`, `GlassEffectContainer`, `.glass` nur ab tvOS 26 | `Components` (4) | kleine Weiche (Verfügbarkeit oder `.tvOS(.v26)`) |

In CoreKit 0.21.0 mit `#if` und Verfügbarkeitsprüfungen behoben (Commit `0b81697`, `bd10cb8`); 0.22.0 rendert die Topografie auf iOS und tvOS über die Metal-Fläche. `Package.swift` von CoreKit führt seitdem `.tvOS(.v17)`.

### Fehler in `MediaApp` auf tvOS (Messversuch)

| Stelle | Fehler | Klasse | Weiche im Messversuch |
|---|---|---|---|
| `Reader.swift` | `WebKit` und `PDFKit` fehlen auf tvOS (Modul nicht auflösbar) | **starke Abhängigkeit**, aber abgegrenzt auf eine Datei | `ReadRequest` bleibt, der Rest der Datei `#if !os(tvOS)` |
| `MainView` (Leser-Vollbild) | `ReaderView` nicht vorhanden | folgt aus Reader | `#if !os(tvOS)` |
| `Areas.swift` | `DragGesture` nicht verfügbar (Wischen der Bereichsleiste) | Weiche | `#if !os(tvOS)`, Fokus und Fernbedienung reichen |
| `MainView` Mini-Player | `tabViewBottomAccessory` nicht verfügbar | Weiche | `#if os(iOS)`, auf tvOS ohne Mini-Player (M5 braucht eine eigene Lösung) |
| `BookViews.swift` | `Slider` nicht verfügbar | Weiche mit Ersatz | auf tvOS Fortschrittsbalken statt Schieber; M5 braucht Springen per Fernbedienung (Q05) |
| `BookViews.swift` | `DisclosureGroup` nicht verfügbar | Weiche mit Ersatz | eigene Aufklappliste |
| `onHover` (`MainView`), `keyboardShortcut` (`ConnectView`, `MainView`, `HistoryViews`, `BookViews`) | nicht verfügbar | kleine Weiche | `#if !os(tvOS)` |

Danach baut `MediaApp` für den tvOS-Simulator mit 0 Fehlern (Lauf `local0221-guard6`). Nicht untersucht: `ProviderHistory` (nur Selbstbau-App, nicht für tvOS vorgesehen) und `ServerApp` (nur macOS, D52).

## Urteil

**Erfolg** nach dem Kriterium „baut mit kleinen Weichen“. Die einzige starke Abhängigkeit ist der Buchleser (WebKit, PDFKit); er ist auf eine Datei begrenzt, und Bücher lesen gehört nicht zu den Aufgaben von Apple TV (D10 nennt Wiedergabe). Das Abbruchkriterium „starke Plattformabhängigkeit“ ist nicht erreicht.

## Was im Repo geändert wurde

- `apple/Package.swift`: `.tvOS(.v18)` und Pin von 0.20.0 auf **0.22.1**. Damit bauen `SymmediaKit` und `VideoPlayback` für tvOS. `MediaApp` bleibt unverändert; ein tvOS-Ziel kommt erst mit M5.
- `apple/Package.resolved` auf 0.22.1; `Makefile`: Pfad von `gui-review.py` von `appkit/` auf `swift/` (CoreKit hat das Verzeichnis in 0.21.0 umbenannt).
- Nicht angefasst: iOS- und macOS-Verhalten, `crates/symmedia/web/vendor/appkit/PIN` (Web, bleibt bei v0.20.0).
- Geprüft nach der Änderung: `make apple-test` bestanden (macOS), `MediaApp` für iOS-Simulator gebaut, `SymmediaKit` und `VideoPlayback` für tvOS-Simulator gebaut.

## Was CoreKit braucht

Nichts Neues für den Bau. tvOS ist seit v0.21.0 ein Plattformeintrag (`.tvOS(.v17)`), `SymairaTheme` und `SymairaKeychain` bauen darauf. Issue #469 ist geschlossen; es gibt kein neues. Offen für M5, falls die Muster wiederverwendbar sind (D71: zuerst in AppKit): ein tvOS-tauglicher Ersatz für `Slider` und `DisclosureGroup`, der Mini-Player ohne `tabViewBottomAccessory` und Tabs oben mit Fokusführung.

## Was M5 auf tvOS ausschließen oder ersetzen muss

- **Ausschließen:** Buchleser (`Reader.swift`: WebKit, PDFKit), Mac-Fenster und Tastenkürzel, Wischgeste der Bereichsleiste, Hover.
- **Ersetzen:** Mini-Player, Positionsschieber des Hörbuchs, aufklappbare Kapitelliste.
- **Beibehalten:** `SymmediaKit` (Netz, Pairing, Keychain), `VideoPlayback` (AVKit-Wiedergabe) und `SymairaTheme` unverändert.
- **Noch zu prüfen:** `MPNowPlayingInfoCenter` und Fernbedienung (Q05) im Simulator, QR-Anmeldung auf einem anderen Gerät.

## Nachstellen

```sh
cd apple
dev-external xcodebuild -scheme SymmediaKit -destination 'generic/platform=tvOS Simulator' \
  -derivedDataPath <builds>/DerivedData -clonedSourcePackagesDirPath <builds>/SourcePackages build
# ebenso VideoPlayback; MediaApp scheitert bis M5 an WebKit
```
