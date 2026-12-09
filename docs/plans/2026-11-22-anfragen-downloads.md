# Anfragen und Serverdownloads

> **Für Hermes:** Lokal implementieren und mit eigenen Testmedien verifizieren. Keine Live-Umschaltung zusammen mit dem Altbestand ohne Entscheidung über dessen Behandlung.

**Ziel:** Vom Anfragen über die Suche bis zum sichtbaren, steuerbaren Download und geprüften Import. Standardqualität, Ausnahmen je Anfrage und gezielte Wünsche für Serien.

**Architektur:** Der bestehende Wunschpfad und die gemeinsame Download-Schnittstelle bleiben. Anbieter und Release-Namen bleiben in der Web-Verwaltung (D34, D83). Die Apple-App zeigt verständliche Status, Fortschritt und Restzeit. Ablösung vorhandener Dateien läuft nur nach Prüfung des Ersatzes und durch Journal und Papierkorb.

1. `indexers.rs`: RSS wie gezielte Suche an den Download-Weg übergeben. Regression für Fund im Schattenbetrieb, danach echte Übergabe an den Adapter, keine zweite Übergabe bei erneutem RSS. `cargo test -p symmedia rss_matches_monitored_wishes`.
2. `downloads.rs`, Engines, `wanted.rs`, Web und Apple Activity: Transportphase, beobachteter Fortschritt und ETA von Importstatus trennen. Downloadsteuerung im Web prüfen; Stop darf den Auftrag nicht automatisch wieder starten. `make check`, `make apple-check`.
3. `wanted.rs`, `rules.rs`, `indexers.rs`, `import.rs`: Qualität beim Anfragen festhalten, im Release und am fertigen Video prüfen. Anforderungen an Sprache und Codec erhalten. Für einen vorhandenen Titel Ersatz erst nach Prüfung und im selben Bibliothekskontext einordnen.
4. `wanted.rs` und `wanted_scope.rs`: Staffel oder Folge aus TVmaze validieren und als feste Menge in der Anfrage speichern. Überlappende aktive Anfragen in derselben Transaktion ausschließen. `indexers.rs` und `downloads.rs`: Suche und RSS auf fehlende Folgen filtern und nur einen Download je Auswahl gleichzeitig zulassen. `import.rs`: Paket vor der Ablage auf Vollständigkeit prüfen, nicht gewählte Dateien ignorieren und einen Titel ohne Überschreiben ergänzen. Web: Auswahl in Entdecken und auf der Serienseite, Umfang in Freigabe und Aktivität.
5. Mit dem vorhandenen lokalen Newznab-/NNTP-Vertrag einen Download bis in die Mediathek prüfen; keine Produktionsquellen für Tests belasten. Mediarium-Vergleich separat belegen.

## Lokale Abnahme

- [x] Ohne manuell angestoßene Polls: per Anfrage herunterladen, Fortschritt und Restzeit beobachten, pausieren, fortsetzen, bytegenau importieren und einen zweiten Auftrag ohne erneute Einreihung stoppen (`wanted_acceptance::request_download_pause_resume_import_stop_and_replace`).
- [x] Voreinstellung und Ausnahme je Anfrage im Web; die ausgewählte 1080p-Datei wurde mit `ffprobe` geprüft. RSS-Handover inklusive Schattenbetrieb und Deduplizierung (`rss_matches_monitored_wishes`).
- [x] `make apple-check`: Swift-Clienttest für gezielte Serienanfragen und Builds für macOS, iOS und tvOS. Kein Rollout und kein Test auf echten Apple-Geräten.
- [x] Gezielte Staffeln und Folgen (#54 im Archiv-Repo): API, Web-Formular, gezielte Suche und RSS ohne Doppelstart, unvollständiges Staffelpaket abgelehnt, vollständiges Paket ohne fremde Folgen importiert und vorhandene Dateien unverändert.
- [x] Verlustfreier Ersatz vorhandener Fassungen (#55 im Archiv-Repo): isolierter Newznab-/NNTP-Test mit Original im Papierkorb, unveränderter zweiter Fassung und Ablehnung eines falsch als 4K benannten Releases.
- [x] Abschließendes `make check`: Formatierung, Clippy und Rust-Tests bestanden. Der separat gestartete Ende-zu-Ende-Test für den Qualitätsersatz ist ebenfalls bestanden.
- [x] Usenet-Job-IDs nach Stopp nicht wiederverwenden (#56 im Archiv-Repo). Regression mit gelöschtem Auftrag und erneut geöffneter Datenbank. Migration erhält laufende Aufträge und deren bereits erfasste Artikel.
- [x] Funktionsvergleich mit Mediarium (nicht im öffentlichen Repo).

### Download und Qualitätsersatz mit eigenen Testmedien

```sh
export REQUEST_FIXTURES=<workspace>/builds/symaira-media/anfragen/fixtures
dev-external --status && python3 -I tests/contract/make_fixtures.py "$REQUEST_FIXTURES" --quality-replacement
dev-external cargo test -p symmedia --lib wanted_acceptance::request_download_pause_resume_import_stop_and_replace -- --ignored --nocapture
```

Der Test lädt über lokales Newznab und NNTP mit yEnc. `ffprobe` prüft die echten Testvideos. Der Test ersetzt eine von zwei Fassungen bitgenau und prüft den Papierkorb. Ein als 2160p benanntes 720p-Video darf die neue Fassung nicht ablösen. Nur die Metadatenquelle ist simuliert. Kein Produktivserver und keine externe Downloadquelle sind beteiligt.
