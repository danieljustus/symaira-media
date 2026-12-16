# Jetzt schauen: Filme direkt streamen, ohne sie erst zu wünschen (D108)

Stand 2026-12-16. Auftrag: Statt einen Film erst zu wünschen und zu warten, ihn direkt schauen können. Behalten nur, wenn man es danach will.

## Ergebnis

| Was | Wie |
|---|---|
| Auslöser | Knopf „Jetzt schauen“ an Filmen, die noch nicht in der Bibliothek sind (Web: Entdecken; Apps: Vorschau), auch an schon gewünschten Filmen |
| Wunsch | Filmwunsch mit `wanted.watch_now = 1`, ohne Freigabe (`request.auto.movie`), Kontingent wie jeder Wunsch, Suche sofort |
| Übergabe | nur Usenet-Versionen und nur an die eingebaute Usenet-Engine; Torrents und externe Clients bleiben außen vor |
| Engine | Abrufmodus: Anfang jeder Datei, danach 96 Artikel ab der Leseposition des Players, sonst nichts; Worker enden ohne Zuschauer und kommen beim nächsten Lesen wieder |
| Wiedergabe | vorläufige Datei aus D99, sofort vorbereitet statt erst beim nächsten Download-Abgleich |
| Behalten | `POST /watch-now/{id}/keep`: Marke weg, Engine lädt den Rest, Import wie gehabt (gleiche Datei-ID, Fortschritt bleibt) |
| Entfernen | `DELETE /watch-now/{id}` oder ein Tag ohne Wiedergabe: Download gestoppt, Ordner gelöscht, Wunsch abgebrochen, vorläufige Zeile weg |
| Sichtbarkeit | Web immer; Apps nur außerhalb des App-Store-Builds (`AppTransaction.environment != .production`, D34) und wenn `GET /me` `watch_now: true` meldet |

## API

- `POST /api/v1/watch-now` mit `wikidata_id`: Antwort `wanted_id`, `state`, `kept`, `title_id`; 409 `watch_now_unavailable` ohne Engine, News-Server oder Usenet-Indexer.
- `GET /api/v1/watch-now/{id}`: `state` aus `searching`, `not_found`, `loading`, `ready` (mit `file_id`), `failed` (mit `reason`), `gone`.
- `POST /api/v1/watch-now/{id}/keep`, `DELETE /api/v1/watch-now/{id}` (409 `watch_now_kept`, wenn schon behalten).
- `GET /api/v1/titles/{id}` liefert `watch_now_id`, solange der Film nicht behalten ist; `GET /api/v1/me` liefert `watch_now`.
- Web: `/watch-now/{id}` folgt dem Wunsch und öffnet den Player; die Titelseite zeigt „Behalten“ und „Entfernen“.

## Prüfung

- Engine: ein Job im Abrufmodus holt nur Anfänge und das Fenster, nach „Behalten“ den Rest (`usenet_engine::tests`).
- Ende zu Ende mit Test-NNTP-Server und echtem ffmpeg/ffprobe: vorläufige Datei, Status `ready`, `watch_now_id` an der Titelseite, „Behalten“ lädt fertig, „Entfernen“ löscht Ordner, Wunsch und Zeile; Ablauf nach einem Tag ohne Wiedergabe (`usenet_stream::tests`).
- Wunsch: ohne Engine 409, mit Engine Wunsch mit Marke und Suche, zweiter Druck folgt demselben Wunsch, Seite `/watch-now/{id}` (`wanted::tests`).
- Offen: echter Lauf mit einem freien Film über einen echten News-Server, Zeit bis zum ersten Bild messen (wie bei D99).

## Grenzen

- Wie D99: nur Filme, nur Matroska mit Cues, Einzeldatei oder unkomprimiertes, unverschlüsseltes RAR. Die Suche weiß vorher nicht, ob eine Version passt; passt sie nicht, bietet die Seite „Stattdessen anfragen“ oder „Abbrechen“.
- Weites Vorspulen wartet, bis die Engine dort ist.
- Die Apps öffnen den Player kurz nach dem Schließen der Vorschau (600 ms), weil ein noch schließendes Sheet ihn nicht zeigen kann.
- Ein Wunsch, für den die Suche nichts findet, bleibt bis zum Ablauf nach einem Tag bestehen und wird bis dahin weiter gesucht.
