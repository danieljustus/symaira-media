# Direktquellen (EAPI): Umsetzungsplan

> **For Hermes:** Von Daniel beauftragt (2026-12-01, „wie kann man das einbauen, dass wir nichts mitliefern, aber die Nutzer es leicht aktivieren können" → „ja ok"). Phasen der Reihenfolge nach, je Phase Tests zuerst, ein Commit je Phase. Feature-Branch `eapi-sources` im Worktree `Worktrees/symaira-media/eapi-sources` von `origin/main` (4fb1099); der Haupt-Checkout hat fremde, isoliert belassene WIP (Bericht `~/.local/state/agent-wip/danieljustus__symaira-media/20261201T140955Z-60f6340/report.md`).

**Ziel:** Buchwünsche (Stufe 2, Phase 6) können zusätzlich über vom Betreiber selbst konfigurierte Direktquellen erfüllt werden, die das EAPI-Protokoll sprechen. Der Server sucht, lädt und importiert wie bei jedem anderen Downloadweg (ADR 0010).

**Leitplanken (D93):**

- Nichts mitgeliefert: keine Domainliste, kein Mirror, kein Konto, kein Markenname im Code oder in der UI. Der Betreiber trägt Domain und eigenes Konto selbst ein (Muster: Indexer in M2a). Standardmäßig aus; Verwaltung nur hinter `ctx.advanced()` (D76).
- Zugangsdaten verschlüsselt im Server-Geheimnisspeicher (ADR 0009), nie in Antworten, Berichten oder Protokollen (Redaktion wie bei Indexer-Schlüsseln).
- Verwaltung nur mit Erwerb-Recht und Sitzung; Agentenschlüssel dürfen höchstens lesen (ADR 0003, ADR 0011). Jede neue Route in `access::ROUTES`.
- Downloads laufen durch denselben Prüf- und Importweg wie Usenet/Torrent: Datei zuerst in einen temporären Pfad, EPUB-Prüfung und DRM-Ablehnung aus Stufe 2, Import nach `Autor/Titel/` in die Bibliothek des Formats (Journal und Papierkorb, ADR 0004).
- Tests nie gegen echte Domains: Vertragstest gegen einen eigenen falschen EAPI-Server in `tests/contract/` (Muster `nntpserver.py`). `make check` bleibt ohne Netz.
- Kein DRM-Umgang, keine Captcha-Umgehung (R35 bleibt für diese Teile unverändert); HTML-Anti-Bot-Antworten beim Download werden erkannt und verworfen, nicht umgangen.

## Referenz: EAPI-Protokoll

Anmeldung über Cookies. Basis ist die konfigurierte Domain, Browser-User-Agent.

| Schritt | Anfrage | Antwort |
|---|---|---|
| Gesundheit (ohne Anmeldung) | `GET {domain}/eapi/info/domains` | `{"success":1,"domains":[...]}` |
| Login | `POST {domain}/eapi/user/login`, Formular `email`, `password` | `{"success":1,"user":{"id":…,"remix_userkey":"…"}}` → Cookies `remix_userid`, `remix_userkey` |
| Suche | `POST {domain}/eapi/book/search`, Formular `message`, `page`, `limit`, optional `yearFrom`, `yearTo`, `languages[]` (klein, z. B. `german`), `extensions[]` (klein, z. B. `epub`), `order` | `{"success":1,"books":[{id,hash,title,author,year,publisher,isbn,language,cover,extension,filesize,dl,description}],"pagination":{"current","total_pages"}}` |
| Buch | `GET {domain}/eapi/book/{id}/{hash}` | `{"success":1,"book":{… wie oben …}}` |
| Dateilink | Wenn `dl` auf demselben Host mit Pfad `/eapi/book/.../file`: `GET` darauf | `{"success":1,"file":{"downloadLink":"…"}}` (Fallbacks: oberes `downloadLink`, `url`, `link`), relativ zur Domain absolut machen |
| Download | `GET` des Dateilinks mit Cookies; Dateiname aus `Content-Disposition`; Antwort mit `text/html` bei Nicht-HTML-Datei verwerfen (Anti-Bot-Seite kommt mit Status 200) | Datei |
| Profil/Quota | `GET {domain}/eapi/user/profile` | `user.downloads_today`/`downloads_limit` (Fallback `dailyDownloadsCount`/`dailyDownloadLimit`) |

Fehlerbild: `success != 1` oder `error`-Feld; abgelaufene Anmeldung → erneuter Login mit den gespeicherten Zugangsdaten.

## Phasen

| Phase | Inhalt | Abnahme | Stand |
|---|---|---|---|
| 1 EAPI-Client und Quellen | `crates/symmedia/src/eapi.rs`: Client (Login, Suche, Buch, Dateilink, Download in Temp-Datei, Profil, Gesundheit) mit Cookie-Sitzung und erneutem Login bei 401/`success=0` auth; Migration `0044_eapi_sources.sql` (`eapi_source`: id, label, domain, username, Passwort im Geheimnisspeicher, enabled, letzter Stand, Quota-Cache); Routen `GET/POST/PATCH/DELETE /api/v1/eapi-sources`, `POST /api/v1/eapi-sources/{id}/test` (Erwerb-Recht, Sitzung; Agenten lesen nur Liste ohne Geheimnisse); `access::ROUTES` | Unit-Tests mit eigenem HTTP-Testserver (Login, Suche, HTML-Maske verworfen, Relogin); Rechte-Matrix-Test grün; `make check`, `make deny` | erledigt 2026-12-01 |
| 2 Wunsch-Pipeline | Buchwunsch-Suche fragt aktivierte Quellen zusätzlich zu Indexern (Freitext „Nachname Titel", Formatfilter aus dem Wunsch: E-Book `epub`, dann `pdf`; Hörbuch kommt nicht über EAPI); Treffer durchlaufen die Buch-Entscheidung aus `books.rs` (Titel, Autor, Format, Sprache); Grab = Download in Temp, dann bestehender Import (Prüfung, `Autor/Titel/`, Gruppierung, Kennung des Wunsches); Tagesquota vor dem Grab prüfen und erschöpfte Quelle bis zum nächsten Tag pausieren | Szenario-Test mit aufgezeichneten falschen Serverantworten von Wunsch bis Werk mit Datei; Quota-Stopp getestet; `make check` | erledigt 2026-12-01 |
| 3 Web | Erweiterte Einstellungen: Abschnitt „Direktquellen" (Liste mit Stand und Quota, Anlegen mit Domain + Konto, Test-Knopf, Aktivieren/Pausieren, Löschen); Quota in den Quellen-Stand auf der Aktivitätsseite des Webs | Abnahme mit echtem Binary und echtem Chrome gegen den falschen Vertragsserver (Skript unter `Symaira_Dev/builds/symaira-media/eapi/acceptance/`) | erledigt 2026-12-01: `acceptance/p3_web.py`, 19 Prüfungen grün (Quota erst nach dem Test-Knopf, da sie aus dem Profil kommt) |
| 4 Vertrag und Doku | `tests/contract/eapiserver.py` (falscher Server: Login, Suche, Buch, Dateilink, Download, Profil, Anti-Bot-Maske-Fall) + Vertragstest; Doku-Abschnitt in `docs/` (Neutralität, Eigenkonfiguration, kein Hinweis auf konkrete Dienste); Plan-Abnahmetabelle | `make contract` grün; Doku committed | erledigt 2026-12-01: `contract_eapi.rs` grün (auch gegen den Prozess ohne Docker), Doku in `docs/erwerb.md` |

## Entscheidungen

- D93: Direktquellen (EAPI) als betreiberkonfigurierte Fähigkeit ohne mitgelieferte Quellen; siehe `docs/entscheidungen.md`.
- Agent: Name im Code und in der UI ist „Direktquelle"/`eapi`; keine Dienst- oder Markennamen (D93 Neutralität).
- Agent: Hörbücher bleiben bei Indexern/Usenet; EAPI liefert praktisch nur E-Books (EPUB/PDF), und der Hörbuchweg wäre ungetestetes Neuland (YAGNI).
- Agent: Kein Send-to-Kindle, keine Metadaten-Bearbeitung, keine Feeds (Favoriten/Empfehlungen) — nur Suche, Download und Quota, weil die Wunsch-Pipeline genau das braucht.
