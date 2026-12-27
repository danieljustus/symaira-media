//! Wishes that reached the library and wait to be watched (D120). A wish can take minutes or
//! weeks, and nobody looks every day, so Home lists what came until it is started.

use rusqlite::params;
use serde::Serialize;
use symmedia_domain::permissions::PermissionSet;

use crate::library::library_scope;
use crate::ratings::age_scope;
use crate::store::{Store, StoreError};

/// Home shows a row, not an archive; the requests page has them all.
const LIMIT: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Arrival {
    pub title_id: i64,
    /// When the download of the wish was done, else when the server found the title in a folder
    /// (Unix seconds).
    pub arrived_at: i64,
}

impl Store {
    /// Titles the account wished that are here and that the profile has not started since they
    /// came, the latest first. A series counts again when more of it arrives, also while older
    /// episodes are still missing. Films fetched only to watch them now (D108) and replacements
    /// of a file are no news.
    pub fn arrivals(
        &self,
        account_id: i64,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<Arrival>, StoreError> {
        // `download.updated_at` moves once more when a torrent stops seeding, `finished_at` not.
        let sql = format!(
            "WITH come AS (
                 SELECT w.title_id, MAX(COALESCE(
                     (SELECT MAX(COALESCE(d.finished_at, d.updated_at)) FROM download d
                       WHERE d.wanted_id = w.id AND d.state = 'imported'),
                     CASE WHEN w.state = 'available' THEN w.updated_at END)) AS at
                 FROM wanted w
                 WHERE w.account_id = ?1 AND w.title_id IS NOT NULL AND w.state <> 'cancelled'
                   AND w.watch_now = 0 AND w.replacement IS NULL
                 GROUP BY w.title_id)
             SELECT t.id, come.at FROM come JOIN title t ON t.id = come.title_id
             WHERE come.at IS NOT NULL
               AND EXISTS (SELECT 1 FROM media_file f
                    WHERE f.title_id = t.id AND f.probe_error IS NULL
                      AND f.stream_download_id IS NULL{})
               AND NOT EXISTS (SELECT 1 FROM media_file f CROSS JOIN progress p ON p.file_id = f.id
                    WHERE p.profile_id = ?2 AND f.title_id = t.id
                      AND (t.kind = 'movie' OR p.updated_at >= come.at))
               AND NOT EXISTS (SELECT 1 FROM view_event v
                    WHERE v.profile_id = ?2 AND v.title_id = t.id
                      AND (v.watched_at >= come.at OR (t.kind = 'movie' AND v.source = 'manual')))
               AND NOT EXISTS (SELECT 1 FROM book_progress b
                    WHERE b.profile_id = ?2 AND b.title_id = t.id AND b.updated_at >= come.at){}
             ORDER BY come.at DESC, t.id DESC LIMIT {LIMIT}",
            library_scope(&rights.libraries, "f.library_id"),
            age_scope(rights.max_age, "t.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![account_id, profile_id], |r| {
            Ok(Arrival {
                title_id: r.get(0)?,
                arrived_at: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Requests that wait for somebody with the right to approve.
    pub fn open_request_count(&self) -> Result<i64, StoreError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM command WHERE kind = 'wanted' AND state = 'proposed'",
            [],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use symmedia_domain::permissions::{Libraries, PermissionSet, Template};

    use crate::server::router;
    use crate::server::testing::*;
    use crate::store::Store;

    /// Ten titles with a file each: films 1 to 8, the series 9 (two episodes) and the book 10.
    /// Account 1 is the owner with profile 1; account 7 with profile 70 wished film 3.
    fn library(s: &Store) {
        s.conn()
            .execute_batch(
                "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                   VALUES (7, 'Gast', 'guest', 'x', 'active', '{}', 0);
                 INSERT INTO profile (id, account_id, name) VALUES (70, 7, 'Gast');
                 INSERT INTO library (id, name, kind, path, created_at) VALUES
                   (1, 'Filme', 'movie', '/f', 0), (2, 'Serien', 'series', '/s', 0),
                   (3, 'Bücher', 'book', '/b', 0);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10)
                 INSERT INTO title (id, kind, name, created_at, updated_at)
                   SELECT i, CASE i WHEN 9 THEN 'series' WHEN 10 THEN 'book' ELSE 'movie' END,
                          'Titel ' || i, 0, 0 FROM n;
                 INSERT INTO episode (id, title_id, season, number) VALUES (1, 9, 1, 1), (2, 9, 2, 1);
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id)
                   SELECT id, CASE kind WHEN 'movie' THEN 1 ELSE 3 END, id || '.x', 1, 0, 0, id
                   FROM title WHERE kind <> 'series';
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, episode_id)
                   VALUES (91, 2, 's1.mkv', 1, 0, 0, 9, 1), (92, 2, 's2.mkv', 1, 0, 0, 9, 2);
                 INSERT INTO wanted (id, kind, wikidata_id, tvmaze_id, name, state, account_id, title_id,
                     created_at, updated_at, watch_now, replacement) VALUES
                   (1, 'movie', 'Q1', NULL, 'a', 'available', 1, 1, 0, 100, 0, NULL),
                   (2, 'movie', 'Q2', NULL, 'b', 'available', 1, 2, 0, 200, 0, NULL),
                   (3, 'movie', 'Q3', NULL, 'c', 'available', 7, 3, 0, 300, 0, NULL),
                   (4, 'movie', 'Q4', NULL, 'd', 'downloading', 1, 4, 0, 400, 1, NULL),
                   (5, 'movie', 'Q5', NULL, 'e', 'available', 1, 5, 0, 500, 0, '{\"file_id\": 5}'),
                   (6, 'movie', 'Q6', NULL, 'f', 'downloading', 1, 6, 0, 600, 0, NULL),
                   (7, 'movie', 'Q7', NULL, 'g', 'cancelled', 1, 7, 0, 700, 0, NULL),
                   (9, 'series', NULL, 9, 'i', 'monitored', 1, 9, 0, 999, 0, NULL),
                   (10, 'book', 'Q10', NULL, 'j', 'available', 1, 10, 0, 1000, 0, NULL);
                 INSERT INTO download (wanted_id, client_ref, name, protocol, state, created_at,
                     updated_at, finished_at) VALUES
                   (1, 'r1', 'n1', 'torrent', 'imported', 0, 5000, 90),
                   (9, 'r2', 'n2', 'usenet', 'imported', 0, 800, 800),
                   (9, 'r3', 'n3', 'usenet', 'failed', 0, 990, 990);",
            )
            .unwrap();
    }

    #[tokio::test]
    async fn finished_wishes_wait_until_they_are_started() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let all = Template::Owner.permission_set();
        let sql = |sql: &str| {
            state
                .with_store(|s| s.conn().execute_batch(sql))
                .unwrap()
                .unwrap();
        };
        let ids = |account: i64, profile: i64, rights: &PermissionSet| -> Vec<(i64, i64)> {
            state
                .with_store(|s| s.arrivals(account, profile, rights))
                .unwrap()
                .unwrap()
                .iter()
                .map(|a| (a.title_id, a.arrived_at))
                .collect()
        };
        state.with_store(|s| library(s)).unwrap();

        // Not another account's, not only to watch, no replacement, not on its way or cancelled.
        // The end of seeding (5000) and a failed download (990) are no arrival.
        let everything = [(10, 1000), (9, 800), (2, 200), (1, 90)];
        assert_eq!(ids(1, 1, &all), everything);
        assert_eq!(ids(7, 70, &all), [(3, 300)]);
        let (_, body) = send(
            &app,
            request("GET", "/api/v1/continue", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(
            body["arrived"][1],
            json!({"title_id": 9, "arrived_at": 800})
        );

        // Libraries and age count here too: a title without a rating stays hidden from a limit.
        let mut films = all.clone();
        films.libraries = Libraries::Only([1].into());
        assert_eq!(ids(1, 1, &films), [(2, 200), (1, 90)]);
        let mut child = all.clone();
        child.max_age = Some(6);
        assert_eq!(ids(1, 1, &child), []);

        // A film that was started before its import was through is in "Continue" already; one
        // seen elsewhere needs no hint. Another profile's progress changes nothing.
        sql(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
               VALUES (1, 1, 60, 0, 10), (70, 2, 60, 0, 9999);
             INSERT INTO view_event (profile_id, title_id, source, item_key, watched_at)
               VALUES (1, 3, 'manual', 'x', 1);",
        );
        assert_eq!(ids(1, 1, &all), [(10, 1000), (9, 800), (2, 200)]);
        sql("UPDATE view_event SET title_id = 2");
        assert_eq!(ids(1, 1, &all), [(10, 1000), (9, 800)]);

        // Season 1 watched long ago, then season 2 came: news. Watched since: none.
        sql(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at) VALUES (1, 91, 1, 1, 700)",
        );
        assert_eq!(ids(1, 1, &all), [(10, 1000), (9, 800)]);
        sql("UPDATE progress SET updated_at = 801 WHERE file_id = 91");
        assert_eq!(ids(1, 1, &all), [(10, 1000)]);
        sql(
            "INSERT INTO book_progress (profile_id, title_id, format, file_id, locator, fraction, finished, updated_at)
               VALUES (1, 10, 'ebook', 10, '{}', 0.1, 0, 1001)",
        );
        assert_eq!(ids(1, 1, &all), []);

        // Without its file a wish has nothing to show.
        sql("DELETE FROM progress; DELETE FROM media_file WHERE id = 1");
        assert_eq!(ids(1, 1, &all), [(9, 800)]);
    }

    /// Whoever may approve sees on every page that requests wait, everybody else nothing.
    #[tokio::test]
    async fn open_requests_show_to_those_who_decide() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let page = async |token: &str, uri: &str| -> String {
            let response = send_raw(&app, request("GET", uri, Some(token), Value::Null)).await;
            let bytes = http_body_util::BodyExt::collect(response.into_body())
                .await
                .unwrap()
                .to_bytes();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        assert!(!page(&owner, "/").await.contains("open-requests"));
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO command (kind, payload, reason, state, account_id, created_at) VALUES
                       ('wanted', '{\"kind\": \"movie\", \"name\": \"A\"}', '', 'proposed', 1, 0),
                       ('wanted', '{\"kind\": \"movie\", \"name\": \"B\"}', '', 'proposed', 1, 0),
                       ('wanted', '{\"kind\": \"movie\", \"name\": \"C\"}', '', 'rejected', 1, 0),
                       ('match', '{}', '', 'proposed', 1, 0);",
                )
            })
            .unwrap()
            .unwrap();
        let html = page(&owner, "/").await;
        assert!(html.contains("id=\"open-requests-notice\""), "{html}");
        assert!(html.contains("2 requests wait for you"), "{html}");
        assert!(html.contains("class=\"nav-count\""), "{html}");
        // The page itself lists them; it does not say next to them that nothing was wished.
        let html = page(&owner, "/requests").await;
        assert!(!html.contains("Nothing wished yet"), "{html}");

        let guest = {
            let (_, invite) = send(
                &app,
                request(
                    "POST",
                    "/api/v1/invitations",
                    Some(&owner),
                    json!({"template": "watch_and_request"}),
                ),
            )
            .await;
            let uri = format!(
                "/api/v1/invitations/{}/accept",
                invite["token"].as_str().unwrap()
            );
            let body = json!({"name": "Gast", "password": "geheim123"});
            cookie_token(&send_raw(&app, request("POST", &uri, None, body)).await)
        };
        let html = page(&guest, "/").await;
        assert!(html.contains("/requests"), "{html}");
        assert!(!html.contains("open-requests-notice") && !html.contains("nav-count"));
    }
}
