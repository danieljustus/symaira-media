# Spike S5: Altersfreigaben in Wikidata

> Status: ✅ abgeschlossen 2026-11-09 · Freigabe: D54, Umfang D46 (alle Systeme, die Wikidata führt) · Ergebnis: 34 Systeme erfasst, 31 mit belastbarer Zuordnung, Phase 6 freigegeben

## Ergebnis zuerst

- **Filme:** Jedes große System deckt einen spürbaren Teil ab. Spitzenreiter in der öffentlichen Stichprobe (168 Filme): CNC Frankreich 62 %, FSK 54 %, Kijkwijzer 52 %, Medierådet 39 %, MPA 33 %.
- **Serien:** praktisch keine Freigaben in Wikidata. Über alle 34 Systeme hat höchstens RARS (Russland) 4 von 123 Serien, FSK hat 0. In Kinderprofilen bleiben Serien deshalb verborgen, bis Eltern ein Alter von Hand setzen (Titelseite, Karte „Altersfreigabe“). Das ist das geplante Verhalten aus R14 und RK5, kein Fehler.
- **Belastbar:** 31 Systeme in 28 Ländern. Nicht genutzt: Netflix-Einstufung (keine Behörde), die norwegische Eigenschaft (verwendet dänische Werte, 8 Verwendungen) und LPF Malaysia (13 Verwendungen).
- **Wichtig:** P2899 (Mindestalter) an den Freigabewerten ist für die großen Systeme nicht direkt nutzbar. FSK 12 trägt zum Beispiel Werte für Begleitung, andere Länder und Zeiträume (6, 12, 14 mit Qualifikatoren). Die neun meistgenutzten Systeme sind deshalb Wert für Wert kuratiert.

Das Produktartefakt ist [`ratings.json`](ratings.json); eine Kopie liegt als `crates/symmedia/ratings.json` im Binary.

## Abdeckung je System

Stichprobe aus S7: ein privater Teil aus Bibliothek, Wunsch- und Sperrlisten (32 Filme, 3 Serien) und die öffentliche Stichprobe (168 Filme, 120 Serien, davon 83 auf Wikidata auflösbar; nicht auflösbare zählen im Nenner). „Verwendungen“ zählt alle nicht abgewerteten Aussagen in Wikidata.

| Land | System | Eigenschaft | Verwendungen | Filme öffentlich | Filme privat | Serien | belastbar | Zuordnung |
|---|---|---|---:|---:|---:|---:|---|---|
| FR | CNC film rating (France) | P2758 | 29261 | 62 % | 59 % | 0/123 | ja | kuratiert |
| DE | FSK film rating | P1981 | 19864 | 54 % | 47 % | 0/123 | ja | kuratiert |
| NL | Kijkwijzer rating | P2684 | 19675 | 52 % | 53 % | 1/123 | ja | kuratiert |
| DK | Medierådet rating | P5970 | 11222 | 39 % | 28 % | 0/123 | ja | kuratiert |
| US | MPA film rating | P1657 | 7072 | 33 % | 59 % | 0/123 | ja | kuratiert |
| JP | EIRIN film rating | P2756 | 11157 | 29 % | 44 % | 0/123 | ja | P2899 |
| GB | BBFC rating | P2629 | 4287 | 26 % | 47 % | 0/123 | ja | kuratiert |
| HU | Filmiroda rating | P2747 | 7478 | 25 % | 12 % | 0/123 | ja | P2899 |
| AU | Australian Classification | P3156 | 4626 | 22 % | 25 % | 0/123 | ja | P2899 |
| ES | ICAA rating | P3306 | 6271 | 22 % | 50 % | 0/123 | ja | kuratiert |
| BR | ClassInd rating | P3216 | 5424 | 21 % | 44 % | 0/123 | ja | P2899 |
| PT | IGAC rating | P5150 | 2663 | 21 % | 28 % | 0/123 | ja | P2899 |
| HU | NMHH film rating | P2363 | 6478 | 20 % | 44 % | 0/123 | ja | P2899 |
| MX | RTC film rating | P3834 | 2752 | 18 % | 31 % | 0/123 | ja | P2899 |
| RO | CNC film rating (Romania) | P3402 | 3379 | 18 % | 19 % | 0/123 | ja | P2899 |
| AT | JMK film rating | P3650 | 2578 | 17 % | 28 % | 0/123 | ja | kuratiert |
| CA | RCQ classification | P6658 | 2405 | 16 % | 34 % | 0/123 | ja | P2899 |
| SG | IMDA rating | P5201 | 1783 | 16 % | 22 % | 0/123 | ja | P2899 |
| RU | RARS rating | P2637 | 5749 | 14 % | 19 % | 4/123 | ja | P2899 |
| KR | KMRB film rating | P3818 | 1547 | 11 % | 25 % | 0/123 | ja | P2899 |
| AR | INCAA film rating | P3428 | 1273 | 10 % | 31 % | 0/123 | ja | P2899 |
| ZA | FPB rating | P4437 | 1346 | 10 % | 16 % | 0/123 | ja | P2899 |
| IE | IFCO rating | P7573 | 2808 | 9 % | 38 % | 0/123 | ja | kuratiert |
| HK | Hong Kong film rating | P8874 | 534 | 6 % | 3 % | 0/123 | ja | P2899 |
| ID | LSF rating | P13773 | 1457 | 5 % | 6 % | 0/123 | ja | P2899 |
| FI | KAVI rating | P5152 | 332 | 4 % | 3 % | 0/123 | ja | P2899 |
| TW | BAMID film rating | P9086 | 868 | 4 % | 6 % | 0/123 | ja | P2899 |
| CA | CHVRS Classification | P6657 | 221 | 4 % | 6 % | 0/123 | ja | P2899 |
| PH | MTRCB rating | P8889 | 1094 | 4 % | 3 % | 0/123 | ja | P2899 |
| IN | CBFC rating | P6452 | 193 | 1 % | 0 % | 0/123 | ja | P2899 |
| NZ | OFLC classification | P7327 | 921 | 1 % | 0 % | 0/123 | ja | P2899 |
| NO | Norwegian media rating | P11611 | 8 | 1 % | 0 % | 0/123 | nein | dänische Werte, unter 100 Verwendungen |
| – | Netflix maturity rating | P8652 | 737 | 1 % | 3 % | 0/123 | nein | keine Behörde, kein Land |
| MY | LPF rating | P14869 | 13 | 0 % | 3 % | 0/123 | nein | unter 100 Verwendungen, „U“ ohne Alter |

## Zuordnungsregeln

Das Alter eines Werts ist das jüngste Alter, ab dem ein Kind den Film ohne Begleitung sehen darf. Ein Kinderprofil mit Grenze 12 sieht also FSK 12, aber nicht FSK 16.

1. **Kuratiert** (FSK, JMK, CNC Frankreich, Kijkwijzer, MPA, BBFC, ICAA, Medierådet, IFCO): Tabelle in `build.py`, Wert für Wert gegen das Schema des Systems geprüft.
2. **Sonst P2899** am Wert: bevorzugte Aussagen, sonst normale, abgewertete nie; mehrere Alter ergeben das höchste.
3. **Reine Empfehlungsstufen ohne eigenes Alter** (MPA PG, GP, M; IMDA PG; CHVRS PG) bekommen das Alter der nächststrengeren Stufe mit Altersangabe. Das ist absichtlich streng: ein Kind sieht dadurch eher zu wenig als zu viel.
4. **Verbote ohne Alter** (prohibited, refused, objectionable, RC, Hongkong Kategorie II A/B) bekommen das Alter der nächststrengeren Stufe, oben 18.
5. **Zusätze** (CNC-Warnhinweis, ICAA „besonders für Kinder geeignet“ und „Gleichstellung“) und Fremdeinträge (Schauspieler als Wert) bleiben außen vor. Ein Titel mit nur solchen Werten gilt als ohne Freigabe.
6. **Korrekturen an P2899:** ClassInd „L“ (livre) 0 statt 10; IMDA PG 13 und CHVRS PG 14 nach Regel 3.
7. **Belastbar** ist ein System mit Behörde und eindeutigem Land, mindestens 100 Verwendungen und Alter für jeden Wert mit mindestens 1 % der Verwendungen.

Länder, die Wikidata nicht eindeutig führt, sind in `build.py` gesetzt: Kijkwijzer NL (Wikidata nennt den Landesteil Q55 ohne ISO-Code), RARS RU (Wikidata nennt zusätzlich Belarus), LSF ID, Hongkong HK.

## Folgen für das Produkt

- Der Server zeigt in Kinderprofilen nur Titel mit bekanntem Alter für das Land des Servers (Einstellung „Land für Altersfreigaben“). Mehrere Systeme eines Landes (Ungarn, Kanada) gelten zusammen, das strengste gewinnt.
- Ein von Hand gesetztes Alter gewinnt immer. Für Serien ist das der einzige Weg in ein Kinderprofil.
- Länder ohne belastbares System (zum Beispiel CH, NO, PL, IT) sehen in Kinderprofilen nur Titel mit Hand-Alter. Eine spätere Rückfallregel auf ein Nachbarsystem wäre eine Produktentscheidung, nicht Teil von M1.

## Grenzen

- Die Stichprobe ist nach Sitelinks, Jahrzehnt und TVmaze-Auswahl geschichtet, keine Zufallsstichprobe aller Titel. Der private Teil enthält Wunsch- und Sperrlisten.
- Erfasst sind die Systeme, die an den Stichprobentiteln vorkommen. Ein System, das an keinem dieser 290 Titel hängt, fehlt; eine Abfrage über die Eigenschaftsklasse Q105208518 scheiterte am Ratenlimit des Abfragedienstes und ist nicht Teil dieses Ergebnisses.
- Die P2899-Systeme sind nicht einzeln gegen die Veröffentlichungen der Behörden geprüft, sondern über die Werte in Wikidata und die Regeln 2 bis 6. Fehler wirken dort meist streng (höheres Alter), aber nicht, wenn Wikidata selbst ein zu niedriges Alter führt.
- Die erste FSK-Sondierung (`fsk_probe.py`) zeigte dieselben FSK-Zahlen und keinen Titel mit widersprüchlichen FSK-Werten.

## Wiederholen

```sh
cd research/spikes/s5
export SSL_CERT_FILE=/etc/ssl/cert.pem         # auf diesem Host nötig
python3 fsk_probe.py                           # erste FSK-Sondierung
python3 inventory.py discover                  # Systeme an den Stichprobentiteln
python3 inventory.py values P1981 P3650 ...    # Werte je System (Liste aus discover)
python3 build.py                               # ratings.json
cp ratings.json ../../../crates/symmedia/ratings.json
```

Rohdaten und HTTP-Cache: `_planning/symaira-media/research/spikes/s5/out/` (`inventory-discover.json`, `inventory-values.json`, `fsk-probe.json`, `cache/`). Wiederholungen nutzen den Cache.
