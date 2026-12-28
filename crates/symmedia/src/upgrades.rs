//! Raising the films that are there (package Q): a quality profile can have the server replace
//! films below its target with better versions. Every half hour it does at most one thing: it
//! makes one replacement wish, like a person's "Ersatz anfragen", for the owner and approved
//! (ADR 0003: the switch is the operator's approval), marked `wanted.quality_rule`. Search,
//! download and import are the usual ones, so the old file goes to the trash through the journal
//! and progress stays.

use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use symmedia_domain::permissions::{Libraries, RequestKind};

use crate::auth;
use crate::indexers::{Protocol, gate, share_used};
use crate::probe::{Stream, StreamKind};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::wanted::WishTitle;

pub const TICK: i64 = 30 * 60;
/// A film is looked at again after this long, whatever came of the last time.
const LOOK_AGAIN: i64 = 30 * 86_400;
/// A file somebody watched within this time is left alone.
const PLAYED_RECENTLY: i64 = 86_400;
/// The room a replacement is assumed to need when the profile sets no size limit.
const DEFAULT_MAX_MB: u64 = 40 * 1024;

/// A film library whose profile has the switch on.
struct Raised {
    library: i64,
    path: String,
    /// The resolution its films are brought to.
    height: u32,
    max_mb: u64,
}

/// Keeps one tick pending while a profile has the switch on; an earlier wish moves it up.
pub fn enqueue(state: &AppState, delay: i64) {
    let run_at = auth::now() + delay;
    let queued = state.with_store(|s| -> Result<bool, StoreError> {
        let on: bool = s.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM quality_profile WHERE replace_existing = 1)",
            [],
            |r| r.get(0),
        )?;
        if !on {
            return Ok(false);
        }
        let moved = s.conn().execute(
            "UPDATE job SET run_after = MIN(run_after, ?1)
             WHERE kind = 'quality_upgrade' AND state = 'pending'",
            [run_at],
        )?;
        if moved == 0 {
            let key = format!("quality_upgrade:{run_at}");
            s.enqueue_job("quality_upgrade", &key, &json!({}), run_at)?;
        }
        Ok(true)
    });
    if matches!(queued, Ok(Ok(true))) {
        crate::jobs::wake(state);
    }
}

/// One tick. Blocking: run inside `spawn_blocking`.
pub fn sweep(state: &AppState) -> Result<Value, String> {
    sweep_with(state, crate::storage::free_bytes)
}

fn sweep_with(state: &AppState, free: fn(&Path) -> Option<u64>) -> Result<Value, String> {
    let done = state
        .with_store(|s| one_step(s, free))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if done.get("wished").is_some() {
        crate::jobs::wake(state);
    }
    Ok(done)
}

/// Closes a wish of this rule whose search left nothing to download: it does not stay on the
/// waiting list. Called right after the search.
pub(crate) fn settle(state: &AppState, wanted_id: i64) {
    let _ = state.with_store(|s| close_idle(s, Some(wanted_id)));
}

/// Cancels the rule's wishes without a download: the one given (its search has just run), or
/// all that have no search waiting either.
fn close_idle(s: &Store, searched: Option<i64>) -> Result<usize, StoreError> {
    Ok(s.conn().execute(
        "UPDATE wanted SET state = 'cancelled', updated_at = ?1
         WHERE quality_rule = 1 AND state IN ('monitored', 'downloading')
           AND (?2 IS NULL OR id = ?2)
           AND NOT EXISTS (SELECT 1 FROM download d WHERE d.wanted_id = wanted.id
                           AND d.state IN ('queued', 'downloading', 'completed'))
           AND (?2 IS NOT NULL OR NOT EXISTS
                (SELECT 1 FROM job j WHERE j.key = 'search:' || wanted.id
                 AND j.state IN ('pending', 'leased')))",
        params![auth::now(), searched],
    )?)
}

fn skipped(why: &str) -> Value {
    json!({ "skipped": why })
}

fn one_step(s: &Store, free: fn(&Path) -> Option<u64>) -> Result<Value, StoreError> {
    close_idle(s, None)?;
    let libraries = raised_libraries(s)?;
    if libraries.is_empty() {
        return Ok(skipped("no film library wants its films replaced"));
    }
    let running: bool = s.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM wanted WHERE quality_rule = 1
                        AND state IN ('monitored', 'downloading'))",
        [],
        |r| r.get(0),
    )?;
    if running {
        return Ok(skipped("a replacement is still running"));
    }
    if s.shadow_mode()? {
        return Ok(skipped("shadow mode"));
    }
    let now = auth::now();
    let torrent_on = s.torrent_enabled()?;
    let mut indexers = s.indexers()?;
    indexers.retain(|ix| ix.enabled && (torrent_on || ix.protocol != Protocol::Torznab));
    if indexers.is_empty() {
        return Ok(skipped("no indexer can be asked"));
    }
    // A film has its turn once a month, so all of them have to be there to answer. Like RSS this
    // leaves half of a daily limit to the searches people wait for.
    let open = |ix| gate(ix, now, false).is_ok() && !share_used(ix);
    if !indexers.iter().all(open) {
        return Ok(skipped("an indexer is paused or had its share today"));
    }
    let downloads: Vec<String> = s
        .download_clients()?
        .into_iter()
        .filter(|c| c.enabled)
        .map(|c| c.options.download_dir.unwrap_or_default())
        .collect();
    if downloads.is_empty() {
        return Ok(skipped("no download client"));
    }
    // Room for the download and the file beside it, on every drive they are written to.
    let reserve = s.disk_reserve_bytes()?;
    let room = |library: &Raised| {
        let needed = 2 * library.max_mb * 1024 * 1024;
        downloads
            .iter()
            .filter(|d| !d.is_empty())
            .chain([&library.path])
            .all(|p| free(Path::new(p)).is_some_and(|f| f.saturating_sub(reserve) >= needed))
    };
    let with_room: Vec<&Raised> = libraries.iter().filter(|l| room(l)).collect();
    if with_room.is_empty() {
        return Ok(skipped("not enough free space above the reserve"));
    }
    let Some(owner) = s
        .conn()
        .query_row(
            "SELECT id FROM account WHERE kind = 'owner' ORDER BY id LIMIT 1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(skipped("no owner account"));
    };
    for (title, library) in candidates(s, now)? {
        let Some(raised) = with_room.iter().find(|l| l.library == library) else {
            continue;
        };
        let Some(file) = file_below(s, title, library, raised.height)? else {
            continue;
        };
        let Some(original) = s.replacement_file(title, file)? else {
            continue;
        };
        let mut wish = s.conn().query_row(
            "SELECT name, year, wikidata_id, imdb_id FROM title WHERE id = ?1",
            [title],
            |r| {
                Ok(WishTitle {
                    kind: RequestKind::Movie,
                    name: r.get(0)?,
                    year: r.get(1)?,
                    wikidata_id: r.get(2)?,
                    tvmaze_id: None,
                    imdb_id: r.get(3)?,
                    format: None,
                    authors: Vec::new(),
                    quality_height: None,
                    scope: None,
                    replacement: None,
                })
            },
        )?;
        wish.quality_height = Some(raised.height);
        wish.replacement = Some(original.identity);
        // Refused when somebody else already asked for this film or file.
        let Ok((_, Some(wanted))) = s.create_wish(&wish, "", owner, true, None)? else {
            continue;
        };
        s.conn()
            .execute("UPDATE wanted SET quality_rule = 1 WHERE id = ?1", [wanted])?;
        s.enqueue_job(
            "search",
            &crate::indexers::search_key(wanted),
            &json!({ "wanted_id": wanted }),
            now,
        )?;
        return Ok(json!({ "wished": wanted }));
    }
    Ok(skipped("no film to raise"))
}

fn raised_libraries(s: &Store) -> Result<Vec<Raised>, StoreError> {
    let mut raised = Vec::new();
    for library in s.list_libraries(&Libraries::All)? {
        if library.kind != crate::library::LibraryKind::Movie {
            continue;
        }
        let Some((_, rules)) = s.rules_for("movie", Some(library.id))? else {
            continue;
        };
        let p = rules.profile;
        // A replacement is asked for in one of the download qualities.
        let height = [2160, 1080, 720]
            .into_iter()
            .find(|&h| p.upgrade_until_height >= h);
        if let Some(height) = height.filter(|_| p.replace_existing) {
            raised.push(Raised {
                library: library.id,
                path: library.path,
                height,
                max_mb: p.max_size_mb.map_or(DEFAULT_MAX_MB, u64::from),
            });
        }
    }
    Ok(raised)
}

/// Films that may be replaced now, as (title, library): those added or watched last first.
/// Left out are films watched within a day, looked at within a month or already wished, and
/// files that are still downloading or unreadable.
fn candidates(s: &Store, now: i64) -> Result<Vec<(i64, i64)>, StoreError> {
    let mut stmt = s.conn().prepare(
        "SELECT t.id, f.library_id
         FROM media_file f
         JOIN library l ON l.id = f.library_id AND l.kind = 'movie'
         JOIN title t ON t.id = f.title_id AND t.kind = 'movie' AND t.wikidata_id IS NOT NULL
         WHERE f.probe_error IS NULL AND f.stream_download_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM media_file o JOIN progress p ON p.file_id = o.id
                           WHERE o.title_id = t.id AND p.updated_at > ?1)
           AND NOT EXISTS (SELECT 1 FROM view_event v
                           WHERE v.title_id = t.id AND v.watched_at > ?1)
           AND NOT EXISTS (SELECT 1 FROM media_file o JOIN play_session ps ON ps.file_id = o.id
                           WHERE o.title_id = t.id AND ps.last_seen_at > ?1)
           AND NOT EXISTS (SELECT 1 FROM wanted w WHERE w.quality_rule = 1
                           AND w.title_id = t.id AND w.updated_at > ?2)
           AND NOT EXISTS (SELECT 1 FROM wanted w WHERE w.state IN ('monitored', 'downloading')
                           AND (w.title_id = t.id OR w.wikidata_id = t.wikidata_id))
         GROUP BY t.id, f.library_id
         ORDER BY max(
             max(f.added_at),
             coalesce((SELECT max(p.updated_at) FROM media_file o JOIN progress p
                       ON p.file_id = o.id WHERE o.title_id = t.id), 0),
             coalesce((SELECT max(v.watched_at) FROM view_event v WHERE v.title_id = t.id), 0)
         ) DESC, t.created_at DESC, t.id DESC",
    )?;
    let rows = stmt.query_map(params![now - PLAYED_RECENTLY, now - LOOK_AGAIN], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether a picture already is of this resolution: by width or height, as the import judges a
/// download, with more room below so that a slightly cut picture is not fetched again.
fn reaches(width: u32, height: u32, target: u32) -> bool {
    let (min_width, min_height) = match target {
        720 => (1200, 680),
        1080 => (1800, 1040),
        _ => (3500, 1900),
    };
    width >= min_width || height >= min_height
}

/// The best file of the film in this library, when no file of the film anywhere has the wanted
/// resolution. A 3D file stays: it was chosen on purpose.
fn file_below(s: &Store, title: i64, library: i64, target: u32) -> Result<Option<i64>, StoreError> {
    let mut stmt = s.conn().prepare(
        "SELECT f.id, f.library_id, f.streams FROM media_file f
         JOIN library l ON l.id = f.library_id AND l.kind = 'movie'
         WHERE f.title_id = ?1",
    )?;
    let files = stmt
        .query_map([title], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut best: Option<(u64, i64)> = None;
    for (file, in_library, streams) in files {
        let streams: Vec<Stream> = serde_json::from_str(&streams).unwrap_or_default();
        let Some(video) = streams.iter().find(|s| s.kind == StreamKind::Video) else {
            continue;
        };
        let (Some(width), Some(height)) = (video.width, video.height) else {
            continue;
        };
        if reaches(width, height, target) {
            return Ok(None);
        }
        let pixels = u64::from(width) * u64::from(height);
        let flat = !video.stereo.is_some_and(|s| s.is_packed());
        if in_library == library && flat && best.is_none_or(|(p, _)| pixels > p) {
            best = Some((pixels, file));
        }
    }
    Ok(best.map(|(_, file)| file))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::*;
    use crate::library::LibraryKind;
    use crate::net::{Net, NetError, Reply, Request};

    const CAPS: &str = r#"<caps><searching><search available="yes" supportedParams="q"/>
        <movie-search available="yes" supportedParams="q"/></searching>
        <categories><category id="2000" name="Movies"/></categories></caps>"#;

    /// An indexer that answers with the given releases (name, size in MB), and a SABnzbd that
    /// takes what it is handed.
    #[derive(Default)]
    struct FakeNet {
        releases: Mutex<Vec<(String, u64)>>,
    }

    impl Net for FakeNet {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            let body = if r.param("mode") == Some("addfile") {
                r#"{"status":true,"nzo_ids":["raised"]}"#.to_owned()
            } else if r.param("t") == Some("caps") {
                CAPS.to_owned()
            } else if r.param("t") == Some("get") || r.url.contains("t=get") {
                "<?xml version=\"1.0\"?><nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"></nzb>"
                    .to_owned()
            } else {
                let items: String = self
                    .releases
                    .lock()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .map(|(i, (name, mb))| {
                        format!(
                            "<item><title>{name}</title><guid>g{i}</guid>\
                             <link>http://idx.test/api?t=get&amp;id=g{i}</link>\
                             <size>{}</size></item>",
                            mb * 1024 * 1024
                        )
                    })
                    .collect();
                format!("<rss><channel>{items}</channel></rss>")
            };
            Ok(Reply {
                status: 200,
                headers: Vec::new(),
                body: body.into_bytes(),
            })
        }
    }

    struct Env {
        dir: tempfile::TempDir,
        state: AppState,
        net: Arc<FakeNet>,
    }

    impl Env {
        fn films(&self) -> PathBuf {
            self.dir.path().join("Filme")
        }

        fn sql(&self, sql: &str) {
            self.state
                .with_store(|s| s.conn().execute_batch(sql))
                .unwrap()
                .unwrap();
        }

        fn q<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
            self.state
                .with_store(|s| s.conn().query_row(sql, [], |r| r.get(0)))
                .unwrap()
                .unwrap()
        }

        /// A film with one file of this picture, in the library `library`.
        fn film(&self, id: i64, name: &str, library: i64, size: (u32, u32), added: i64) {
            let rel = format!("{name}.mkv");
            std::fs::write(self.films().join(&rel), name).unwrap();
            let streams = json!([{
                "index": 0, "kind": "video", "codec": "h264",
                "width": size.0, "height": size.1, "default": true,
            }]);
            self.state
                .with_store(|s| {
                    s.conn().execute(
                        "INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at)
                         VALUES (?1, 'movie', ?2, 2020, 'Q' || ?1, 0, 0)",
                        params![id, name],
                    )?;
                    s.conn().execute(
                        "INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at,
                             title_id, match_state, streams, added_at)
                         VALUES (?1, ?2, ?3, 1, 0, 0, ?1, 'matched', ?4, ?5)",
                        params![id, library, rel, streams.to_string(), added],
                    )
                })
                .unwrap()
                .unwrap();
        }

        /// One tick with plenty of free space.
        fn tick(&self) -> Value {
            sweep_with(&self.state, |_| Some(u64::MAX / 2)).unwrap()
        }

        /// What the job runner does with the queued search, and returns the wish's state.
        fn search(&self) -> String {
            let job = self
                .state
                .with_store(|s| s.claim_job(auth::now()))
                .unwrap()
                .unwrap()
                .expect("a search is queued");
            assert_eq!(job.kind, "search");
            let wanted = job.payload["wanted_id"].as_i64().unwrap();
            let report = crate::indexers::search_wanted(&self.state, wanted).unwrap();
            let _ = crate::downloads::send_chosen(&self.state, wanted, &report.run_id);
            settle(&self.state, wanted);
            self.state
                .with_store(|s| s.finish_job(&job, &json!({})))
                .unwrap()
                .unwrap();
            self.q(&format!("SELECT state FROM wanted WHERE id = {wanted}"))
        }

        /// The film the latest wish of the rule names.
        fn wished(&self) -> i64 {
            self.q("SELECT title_id FROM wanted WHERE quality_rule = 1 ORDER BY id DESC LIMIT 1")
        }
    }

    /// A film library that replaces up to 2160p, an owner, a Usenet indexer and SABnzbd.
    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["Filme", "Serien", "data"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        let net = Arc::new(FakeNet::default());
        let state = AppState::new(Store::open(&dir.path().join("data")).unwrap())
            .with_net(net.clone())
            .with_metadata(Arc::new(crate::metadata::Offline));
        state
            .with_store(|s| {
                for (name, kind, folder) in [
                    ("Filme", LibraryKind::Movie, "Filme"),
                    ("Serien", LibraryKind::Series, "Serien"),
                ] {
                    let path = dir.path().join(folder);
                    let ger = ["ger".to_owned()];
                    s.create_library(name, kind, path.to_str().unwrap(), &ger, &ger)
                        .unwrap()
                        .unwrap();
                }
                s.conn()
                    .execute_batch(
                        "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                             VALUES (1, 'Besitz', 'owner', 'x', 'active', '{}', 0);
                         INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'Besitz');
                         UPDATE quality_profile SET replace_existing = 1, upgrade_until_height = 2160,
                             preferred_height = 2160;",
                    )
                    .unwrap();
                s.save_indexer(
                    None,
                    &serde_json::from_value(json!({
                        "name": "Test", "protocol": "newznab", "url": "http://idx.test",
                    }))
                    .unwrap(),
                )
                .unwrap()
                .unwrap();
                s.save_download_client(
                    None,
                    &serde_json::from_value(json!({
                        "kind": "sabnzbd", "name": "Test client", "url": "http://sab.test",
                    }))
                    .unwrap(),
                )
                .unwrap()
                .unwrap();
            })
            .unwrap();
        Env { dir, state, net }
    }

    /// Recently added or watched films first, one at a time, a month's rest after a look that
    /// found nothing; series and films already in 4K are not touched.
    #[test]
    fn one_film_at_a_time_and_an_empty_search_is_closed_at_once() {
        let env = env();
        env.film(1, "Beispielfilm Eins", 1, (1920, 804), 100);
        env.film(2, "Beispielfilm Zwei", 1, (1920, 1080), 200);
        env.film(3, "Beispielfilm Drei", 1, (3832, 1600), 900);
        env.film(4, "Beispielfilm Vier", 1, (1280, 720), 50);
        env.sql(&format!(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
                 VALUES (1, 4, 10, 0, {});
             INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                 VALUES (9, 'series', 'Beispielserie', 7, 0, 0);
             INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id,
                 streams, added_at)
                 VALUES (9, 2, 'e.mkv', 1, 0, 0, 9,
                 '[{{\"index\":0,\"kind\":\"video\",\"codec\":\"h264\",\"width\":1280,\
                    \"height\":720,\"default\":true}}]', 999);",
            auth::now() - 10 * 86_400
        ));

        let done = env.tick();
        let wanted = done["wished"].as_i64().expect("a wish");
        assert_eq!(env.wished(), 4, "watched last comes first");
        let row: String = env.q(&format!(
            "SELECT w.state || ' ' || w.account_id || ' ' || c.state || ' '
                 || json_extract(c.payload, '$.quality_height') || ' '
                 || json_extract(w.replacement, '$.file_id')
             FROM wanted w JOIN command c ON c.id = w.command_id WHERE w.id = {wanted}"
        ));
        assert_eq!(row, "monitored 1 executed 2160 4");
        // No quota is used, and the waiting list says what it is.
        let (used, listed) = env
            .state
            .with_store(|s| {
                (
                    s.quota_usage(1, RequestKind::Movie, 0).unwrap().0,
                    s.wanted_list(None).unwrap(),
                )
            })
            .unwrap();
        assert_eq!(used, 0);
        assert!(listed.len() == 1 && listed[0].quality_rule, "{listed:?}");
        assert_eq!(env.tick()["skipped"], "a replacement is still running");

        assert_eq!(env.search(), "cancelled");
        let (wishes, requests) = env
            .state
            .with_store(|s| {
                (
                    s.wanted_list(None).unwrap().len(),
                    s.wish_requests(None, None).unwrap().len(),
                )
            })
            .unwrap();
        assert_eq!((wishes, requests), (0, 0), "nothing stays on a list");

        for expected in [2, 1] {
            assert!(env.tick()["wished"].is_i64());
            assert_eq!(env.wished(), expected);
            assert_eq!(env.search(), "cancelled");
        }
        assert_eq!(env.tick()["skipped"], "no film to raise");
        // A month later it looks again.
        env.sql(&format!(
            "UPDATE wanted SET updated_at = {} WHERE title_id = 2",
            auth::now() - LOOK_AGAIN - 60
        ));
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.wished(), 2);
        assert_eq!(
            env.q::<i64>("SELECT COUNT(*) FROM wanted WHERE title_id IN (3, 9)"),
            0
        );
    }

    /// A wish left without a search or a download (the job died, the download was cancelled)
    /// is closed by the next tick and does not block the rule.
    #[test]
    fn an_orphaned_wish_does_not_block_the_rule() {
        let env = env();
        env.film(1, "Beispielfilm Eins", 1, (1920, 1080), 100);
        env.film(2, "Beispielfilm Zwei", 1, (1920, 1080), 200);
        assert!(env.tick()["wished"].is_i64());
        env.sql("UPDATE job SET state = 'dead' WHERE kind = 'search'");
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.wished(), 1);
        assert_eq!(
            env.q::<String>("SELECT state FROM wanted WHERE title_id = 2"),
            "cancelled"
        );
    }

    #[test]
    fn what_the_rule_leaves_alone() {
        let now = auth::now();
        let played = format!(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
             VALUES (1, 1, 10, 0, {})",
            now - 3600
        );
        let seen = format!(
            "INSERT INTO view_event (profile_id, title_id, source, item_key, watched_at)
             VALUES (1, 1, 'local', 'file:1', {})",
            now - 3600
        );
        let streaming = "INSERT INTO download (id, client_ref, name, protocol, state, created_at,
                 updated_at) VALUES (5, 'x', 'x', 'usenet', 'downloading', 0, 0);
             UPDATE media_file SET stream_download_id = 5";
        let wished = "INSERT INTO wanted (kind, wikidata_id, name, state, created_at, updated_at)
             VALUES ('movie', 'Q1', 'x', 'monitored', 0, 0)";
        let second_copy = "INSERT INTO media_file (id, library_id, rel_path, size, mtime,
                 scanned_at, title_id, streams)
             VALUES (2, 1, 'uhd.mkv', 1, 0, 0, 1, '[{\"index\":0,\"kind\":\"video\",
                 \"codec\":\"hevc\",\"width\":3840,\"height\":2160,\"default\":true}]')";
        for (case, sql) in [
            ("played today", played.as_str()),
            ("marked watched today", &seen),
            ("still downloading", streaming),
            ("wished already", wished),
            ("a 4K copy beside it", second_copy),
            ("unreadable", "UPDATE media_file SET probe_error = 'broken'"),
            ("no catalog id", "UPDATE title SET wikidata_id = NULL"),
            (
                "3D on purpose",
                "UPDATE media_file SET streams = json_set(streams, '$[0].stereo', 'side_by_side')",
            ),
            (
                "1080p is the goal, and a cut picture is 1080p",
                "UPDATE quality_profile SET upgrade_until_height = 1080, preferred_height = 1080",
            ),
            (
                "switched off",
                "UPDATE quality_profile SET replace_existing = 0",
            ),
            ("file gone", "UPDATE media_file SET rel_path = 'weg.mkv'"),
            ("nothing in the way", "SELECT 1"),
        ] {
            let env = env();
            env.film(1, "Beispielfilm", 1, (1916, 796), 100);
            env.sql(sql);
            let done = env.tick();
            let expected = case == "nothing in the way";
            assert_eq!(done["wished"].is_i64(), expected, "{case}: {done}");
        }
    }

    /// The waiting list and the queue say what such an entry is.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_lists_call_it_raising_the_quality() {
        use crate::server::testing::{owner_token, page, state};
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO wanted (id, kind, wikidata_id, name, state, account_id, quality_rule,
                         created_at, updated_at)
                     VALUES (1, 'movie', 'Q1', 'Beispielfilm', 'downloading', 1, 1, 0, 0);
                     INSERT INTO download (wanted_id, client_ref, name, protocol, state, created_at,
                         updated_at)
                     VALUES (1, 'x', 'Beispielfilm.2020.2160p', 'usenet', 'downloading', 0, 0);",
                )
            })
            .unwrap()
            .unwrap();
        for uri in ["/requests", "/manage/acquisition"] {
            let (status, html) = page(&app, uri, Some(&owner)).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{uri}");
            assert!(html.contains("Raising quality"), "{uri}");
        }
    }

    #[test]
    fn it_waits_for_room_an_indexer_and_a_client() {
        const GB40: u64 = 40 * 1024 * 1024 * 1024;
        let env = env();
        env.film(1, "Beispielfilm", 1, (1920, 1080), 100);
        let tick = |free: fn(&Path) -> Option<u64>| sweep_with(&env.state, free).unwrap();
        // Twice 40 GB when the profile sets no limit, and above the reserve.
        for free in [|_: &Path| Some(2 * GB40 - 1), |_: &Path| None] {
            assert_eq!(
                tick(free)["skipped"],
                "not enough free space above the reserve"
            );
        }
        env.sql("INSERT INTO server_setting (key, value) VALUES ('disk_reserve_gb', '1')");
        assert_eq!(
            tick(|_| Some(2 * GB40))["skipped"],
            "not enough free space above the reserve"
        );
        env.sql("DELETE FROM server_setting WHERE key = 'disk_reserve_gb'");
        let second = json!({"name": "Zwei", "protocol": "newznab", "url": "http://zwei.test"});
        let second = serde_json::from_value(second).unwrap();
        env.state
            .with_store(|s| s.save_indexer(None, &second).unwrap().unwrap())
            .unwrap();
        for (break_it, mend, why) in [
            (
                "UPDATE indexer SET enabled = 0",
                "UPDATE indexer SET enabled = 1",
                "no indexer can be asked",
            ),
            (
                "UPDATE indexer SET paused_until = 99999999999 WHERE name = 'Zwei'",
                "UPDATE indexer SET paused_until = NULL",
                "an indexer is paused or had its share today",
            ),
            (
                "UPDATE indexer SET daily_limit = 2;
                 INSERT INTO indexer_usage (indexer_id, day, queries, grabs)
                 SELECT id, unixepoch() / 86400, 1, 0 FROM indexer",
                "UPDATE indexer SET daily_limit = 3",
                "an indexer is paused or had its share today",
            ),
            (
                "UPDATE download_client SET enabled = 0",
                "UPDATE download_client SET enabled = 1",
                "no download client",
            ),
            (
                "INSERT INTO server_setting (key, value) VALUES ('acquisition_shadow', '1')",
                "DELETE FROM server_setting WHERE key = 'acquisition_shadow'",
                "shadow mode",
            ),
        ] {
            env.sql(break_it);
            assert_eq!(env.tick()["skipped"], why);
            env.sql(mend);
        }
        assert_eq!(env.q::<i64>("SELECT COUNT(*) FROM wanted"), 0);
        // A limit of 10 GB needs 20 GB.
        env.sql("UPDATE quality_profile SET max_size_mb = 10240");
        assert!(tick(|_| Some(GB40 / 2))["wished"].is_i64());
    }

    /// The whole way: only a release that really is better is fetched, the old file goes to the
    /// trash, progress stays, and it is no news on Home.
    #[test]
    fn a_film_is_replaced_and_the_old_file_goes_to_the_trash() {
        let env = env();
        let tools = env.dir.path().join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let mut probe: Value =
            serde_json::from_str(include_str!("../tests/fixtures/ffprobe_sample_mkv.json"))
                .unwrap();
        probe["streams"][0]["width"] = json!(3840);
        probe["streams"][0]["height"] = json!(1600);
        let fixture = tools.join("uhd.json");
        std::fs::write(&fixture, probe.to_string()).unwrap();
        let script = tools.join("ffprobe");
        std::fs::write(&script, format!("#!/bin/sh\ncat '{}'\n", fixture.display())).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let env = Env {
            state: env.state.clone().with_ffprobe(script),
            ..env
        };
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.sql(&format!(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
             VALUES (1, 1, 42, 1, {})",
            auth::now() - 5 * 86_400
        ));
        let good = "Beispielfilm.2020.German.DL.HDR.2160p.UHD.BluRay.h264-GRP";
        *env.net.releases.lock().unwrap() = [
            (
                "Beispielfilm.2020.German.DL.UPSCALE.2160p.BluRay.h264-GRP",
                30_000,
            ),
            ("Beispielfilm.2020.German.DL.HDR.2160p.WEB.h264-TINY", 2_000),
            ("Beispielfilm.2020.German.DL.DV.2160p.WEB.h264-GRP", 16_000),
            (
                "Beispielfilm.2020.German.DL.1080p.BluRay.Remux.h264-GRP",
                30_000,
            ),
            (good, 20_000),
        ]
        .map(|(n, mb)| (n.to_owned(), mb))
        .to_vec();

        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.search(), "downloading");
        assert_eq!(env.q::<String>("SELECT name FROM download"), good);
        assert_eq!(
            env.q::<i64>("SELECT COUNT(*) FROM release_decision WHERE outcome <> 'rejected'"),
            1,
            "the others are not what they claim or not the wanted height"
        );
        assert_eq!(env.tick()["skipped"], "a replacement is still running");

        let folder = env.dir.path().join("fertig");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{good}.mkv")), b"better").unwrap();
        env.sql(&format!(
            "UPDATE download SET state = 'completed', local_path = '{}'",
            folder.display()
        ));
        // Importing still counts as running.
        assert_eq!(env.tick()["skipped"], "a replacement is still running");
        let download = env.q("SELECT id FROM download");
        let out = crate::import::run(&env.state, download).unwrap();
        assert_eq!(out["rejected"], Value::Null, "{out}");
        assert_eq!(env.q::<String>("SELECT state FROM wanted"), "available");
        assert_eq!(env.q::<i64>("SELECT COUNT(*) FROM trash_item"), 1);
        assert!(!env.films().join("Beispielfilm.mkv").exists());
        assert_eq!(
            env.q::<String>(
                "SELECT p.position || ' ' || p.watched FROM progress p
                 JOIN media_file f ON f.id = p.file_id WHERE f.rel_path LIKE '%2160p%'"
            ),
            "42.0 1"
        );
        let rights = symmedia_domain::permissions::Template::Owner.permission_set();
        let arrivals = env
            .state
            .with_store(|s| s.arrivals(1, 1, &rights).unwrap())
            .unwrap();
        assert!(arrivals.is_empty(), "{arrivals:?}");
        assert_eq!(env.tick()["skipped"], "no film to raise");
    }

    /// The switch starts the job; the job asks once and queues its next tick.
    #[tokio::test(flavor = "multi_thread")]
    async fn saving_the_switch_starts_the_job() {
        let env = env();
        env.sql("UPDATE quality_profile SET replace_existing = 0; DELETE FROM job");
        enqueue(&env.state, 0);
        assert_eq!(env.q::<i64>("SELECT COUNT(*) FROM job"), 0, "off: no job");
        // The job looks at the real disk: a film of 1 MB fits on any.
        env.sql(
            "UPDATE quality_profile SET replace_existing = 1, max_size_mb = 1;
             INSERT INTO server_setting (key, value) VALUES ('disk_reserve_gb', '0')",
        );
        env.film(1, "Beispielfilm", 1, (1920, 1080), 100);
        enqueue(&env.state, 0);
        crate::server::testing::settle(&env.state).await;
        assert_eq!(
            env.q::<String>("SELECT state FROM wanted WHERE quality_rule = 1"),
            "cancelled",
            "the job's search found nothing and closed the wish"
        );
        assert_eq!(
            env.q::<i64>(
                "SELECT COUNT(*) FROM job WHERE kind = 'quality_upgrade' AND state = 'pending'"
            ),
            1
        );
    }
}
