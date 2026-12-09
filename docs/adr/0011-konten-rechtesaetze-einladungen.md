# ADR 0011: Konten mit Rechtesätzen, Profile darunter, Registrierung nur per Einladung

- Status: angenommen (2026-11-09, Daniel; D47 bis D51)
- Bezug: R01, R14, R20, R26, R49 bis R55, Q04, Q08; [02b](../02b-aenderung-benutzerverwaltung.md)

## Kontext

v0.2 kannte nur Profile eines Haushalts mit festen Rollen Admin, Erwachsen, Kind. Daniel will Personen aus anderen Haushalten einladen und je Person wählen, ob sie nur schauen oder auch suchen, wünschen oder verwalten darf.

## Entscheidungstreiber

- Gäste dürfen nie mehr sehen oder tun als freigegeben, unabhängig vom Client
- Einfach für den Admin, fein genug für Sonderfälle
- App-Store-Regeln (Kontolöschung in der App, 5.1.1(v) [45]) und Datenschutz der Gäste
- Agenten bleiben unter Menschenrechten (ADR 0003)

## Optionen

| Option | Vorteile | Nachteile |
|---|---|---|
| Feste Rollen am Profil (v0.2) | einfach | keine Gäste, keine Grenzen je Person |
| Konto plus Rechtesatz aus Vorlage und Einzelrechten, Profile darunter | deckt Gäste, Familie, Mitverwalter ab; Muster aus Jellyfin [41] und Seerr [42] | mehr Prüfaufwand; braucht Rechte-Matrix-Test |
| Externer Identitätsanbieter (OIDC) als Pflicht | zentrale Logins | für Haushalte zu schwer; Abhängigkeit |

## Entscheidung

Konto und Profil werden getrennt. Ein Konto ist ein Login mit Rechtesatz (geschlossene Rechteliste plus Grenzen: Bibliotheken, Altersgrenze, Streams, Bitrate, Kontingente). Vorlagen erzeugen Rechtesätze, die danach frei änderbar sind (D47). Profile liegen unter einem Konto und schränken nur ein; Gäste dürfen mit `profiles.manage` eigene Profile anlegen (D49). Registrierung gibt es nur über einmalige, ablaufende, widerrufbare Einladungen. Genau ein Eigentümer. Wirksame Rechte = Konto ∩ Profil ∩ Serverregeln, geprüft als Middleware je Route mit Deny by default; Bibliotheksfilter wirken in der Abfrage. Verwaltungskonten brauchen bei aktivem Fernzugriff TOTP (D50). Der Admin sieht von anderen Konten Sitzungen und Mengen, den Titelverlauf nur nach Freigabe (D48). Agentenschlüssel gehören zu einem Konto. OIDC bleibt eine spätere Option.

## Konsequenzen

- Positiv: Gäste aus anderen Haushalten ohne Sonderwege; Rechte überall gleich durchgesetzt (Web, App, CLI, MCP)
- Negativ: zusätzlicher Umfang in M1 (D51); jede neue Route braucht einen Eintrag im Rechte-Matrix-Test
- Folgearbeit: Rechte-Matrix-Test in CI; Kontolöschung in der App (M3, M4); Hinweis zu persönlichen Beziehungen im Einladungsdialog (§ 15 Abs. 3 UrhG [43], Annahme)

## Validierung

Rechte-Matrix-Test (jede Route gegen jede Vorlage); Gast aus fremdem Netz über Reverse-Proxy und über Tailscale-Freigabe [44]; Sperre wirkt bei der nächsten Anfrage; App Review mit Kontolöschung.
