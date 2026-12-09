# Spike S9: librqbit als eingebettete Torrent-Engine

> Status: abgeschlossen 2026-11-10 · Freigabe: D72 · Ergebnis: **Erfolg**, Abbruchkriterium nicht erreicht

## Ergebnis zuerst

librqbit 9.1.0 (Apache-2.0) lädt eingebettet im eigenen Prozess das Debian-13-Netinst-Image (735 MB) in 22 s aus dem echten Schwarm, die SHA-256 stimmt mit Debians `SHA256SUMS` überein. Die Bindung an ein Interface ist steuerbar: an `en0` gebunden lädt es, an `lo0` gebunden kommt kein Byte, ein unbekanntes Interface lässt die Session gar nicht erst entstehen. Grenzen für Verhältnis und Seed-Zeit hat librqbit nicht eingebaut. Ein kleiner Regelkreis über die eigenen Zähler des Torrents hält sie aber genau ein: Er stoppt bei Verhältnis 1,0 und nach 8,03 s Seed-Zeit. RAM: 7 MB vor der Session, 10 MB mit Session, höchstens 35 MB beim Download.

## Vorgehen

- Wegwerfprogramm `engine/` (librqbit ohne Standard-Features, nur `rust-tls`; nicht im Produkt-Workspace) und `run.py`. Rohdaten außerhalb des Repos in `_planning/symaira-media/research/spikes/s9/out/` (D55).
- **Schwarm:** offizieller Torrent `debian-13.7.0-arm64-netinst.iso.torrent` von cdimage.debian.org (freier Inhalt), DHT ohne Persistenz, Trackers an, UPnP aus, danach 30 s Seed-Zeit.
- **Grenzen:** eigene 200-MB-Zufallsdatei, drei Sessions auf Loopback ohne DHT, Tracker und LSD: Seeder → Engine → Leecher. Nachdem die Engine fertig ist, pausiert der Seeder; jedes Byte des Leechers kommt dann von der Engine. Lauf 1: Verhältnis 1,0. Lauf 2: Upload auf 5 MB/s gedrosselt, Seed-Zeit 8 s.
- **Bindung:** `SessionOptions::bind_device_name` (macOS `IP_BOUND_IF`, Linux `SO_BINDTODEVICE`) mit `nonexistent0`, `lo0` und `en0`.
- RAM über `ps -o rss` des eigenen Prozesses, alle 0,5 s.

## Ergebnis

| Prüfung | Ergebnis |
|---|---|
| Download aus dem Schwarm | 735 358 976 Byte in 22,1 s (33 MB/s), SHA-256 `6e93fa17…024b` = Debian `SHA256SUMS` ✅ |
| Verhältnis 1,0 | Engine stoppt bei genau 1,0 (209 715 200 Byte hochgeladen), Leecher bitgleich fertig, Zustand danach `paused` ✅ |
| Seed-Zeit 8 s | Engine stoppt nach 8,03 s bei Verhältnis 0,22; Leecher hat 45 von 210 MB, `paused` ✅ |
| Seed-Zeit im Schwarm | 30,0 s, dann `paused` (1,1 MB hochgeladen) ✅ |
| Bindung an unbekanntes Interface | Session-Fehler „invalid bind device: Device not configured“: scheitert geschlossen ✅ |
| Bindung an `lo0` im echten Schwarm | 90 s lang 0 Byte, 0 gesehene Peers ✅ |
| Bindung an `en0` im echten Schwarm | fertig in 23,9 s (31 MB/s), SHA-256 korrekt ✅ |
| RAM (RSS) | 7,4 MB ohne, 9,6 MB mit Session, Spitze 35 MB beim Download, 23 bis 32 MB beim Seeden |
| Lizenzen | `cargo deny check licenses` mit der Produkt-`deny.toml`: ok (312 Crates im Baum) ✅ |

## Befunde

1. **Verhältnis und Seed-Zeit sind Produktcode**, nicht librqbit. Der Regelkreis braucht nur `stats()` (`uploaded_bytes`, `total_bytes`) und `Session::pause`. Er reagiert in 100-ms-Schritten. Bei gedrosseltem Upload schießt er nicht über, ungedrosselt auf Loopback stoppte er genau bei 1,0.
2. **Der Upload-Zähler beginnt nach einer Pause bei 0** (`uploaded_after_pause: 0`). Das Produkt muss die hochgeladenen Bytes je Torrent selbst speichern, damit Verhältnis und Seed-Zeit einen Neustart überstehen.
3. **Bindung heißt Gerätename**, nicht IP. Für ein VPN (zum Beispiel `utun3` oder `wg0`) ist das der richtige Hebel und scheitert geschlossen, wenn das VPN fehlt. Der Server sollte den Torrent dann nicht ungebunden starten, sondern mit Grund pausieren.
4. **UPnP ist in librqbit voreingestellt** (`enable_upnp_port_forwarding`). Das Produkt schaltet es ab oder macht es zur bewussten Einstellung des Betreibers.
5. **Baumgröße:** 312 Crates, unter anderem `reqwest` mit `rustls`. Der Server bringt mit `ureq` schon einen HTTP-Client mit; der Mehraufwand an Kompilierzeit und Image-Größe ist im Produkt zu messen, die Lizenzen sind sauber.
6. Ein realer Test hinter einem echten VPN-Interface fehlt (auf diesem MacBook kein `utun` mit eigenem Ausgang). Die Mechanik ist mit `en0` und `lo0` in beide Richtungen belegt.

## Empfehlung

librqbit 9.1.0 als eingebaute Torrent-Engine hinter der Download-Schnittstelle (ADR 0010), fest gepinnt, ohne Standard-Features, mit `rust-tls`. Dazu im Produkt: eigener Regelkreis für Verhältnis und Seed-Zeit mit gespeicherten Zählern, Interface-Bindung als Einstellung mit geschlossenem Scheitern, UPnP aus. Torrent bleibt aus, bis der Betreiber es einschaltet (D36).

## Nachstellen

```sh
(cd engine && dev-external cargo build --release)
python3 -I run.py …/_planning/symaira-media/research/spikes/s9/out <target>/release/s9-engine
```
