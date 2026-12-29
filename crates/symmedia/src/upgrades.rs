//! Raising the films that are there (package Q): a quality profile can have the server replace
//! films below its target with better versions. Every half hour it does at most one thing: it
//! makes one replacement wish, like a person's "Ersatz anfragen", for the owner and approved
//! (ADR 0003: the switch is the operator's approval), marked `wanted.quality_rule`. Search,
//! download and import are the usual ones, so the old file goes to the trash through the journal
//! and progress stays.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use symmedia_domain::decision::Finding;
use symmedia_domain::import::canonical_language;
use symmedia_domain::permissions::{Libraries, RequestKind};
use symmedia_domain::playback::is_picture;

use crate::auth;
use crate::indexers::{Protocol, gate, share_used};
use crate::probe::{Probe, Stream, StreamKind};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::wanted::WishTitle;

pub const TICK: i64 = 30 * 60;
/// A film is looked at again after this long, whatever came of the last time.
const LOOK_AGAIN: i64 = 30 * 86_400;
/// A film somebody watched within this time is left alone.
const PLAYED_RECENTLY: i64 = 86_400;
/// The download may take hours: its file is not swapped while somebody may be in the middle of
/// the film, a pause for dinner included.
const IN_USE: i64 = 4 * 3600;
/// SQL over `title t`: somebody watched the film since `?1`.
const PLAYED: &str = "(EXISTS (SELECT 1 FROM media_file o JOIN progress p ON p.file_id = o.id
                      WHERE o.title_id = t.id AND p.updated_at > ?1)
              OR EXISTS (SELECT 1 FROM view_event v
                         WHERE v.title_id = t.id AND v.watched_at > ?1)
              OR EXISTS (SELECT 1 FROM media_file o JOIN play_session ps ON ps.file_id = o.id
                         WHERE o.title_id = t.id AND ps.last_seen_at > ?1))";
/// Releases one wish of this rule may try: when they fail or are not what they claim to be, the
/// film waits for its next turn.
const MAX_TRIES: i64 = 3;
/// Two versions of a film differ this much in length at most: by logos and credits, two minutes
/// and a half in two hours. Another cut is further away.
const SAME_LENGTH: f64 = 0.02;
/// The size a replacement may have, and the room it needs, when the profile sets no limit.
pub(crate) const DEFAULT_MAX_MB: u32 = 40 * 1024;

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
    let stalled = state
        .with_store(stalled)
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    for (download, dead) in stalled {
        if dead {
            crate::import::give_up(state, download)?;
        } else {
            crate::import::enqueue(state, download);
        }
    }
    let done = state
        .with_store(|s| one_step(s, free))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if done.get("wished").is_some() {
        crate::jobs::wake(state);
    }
    Ok(done)
}

/// Downloads of this rule that are through and that no import is coming for: whether it has given
/// up, or was lost when the server stopped. The rule would wait for them for good.
fn stalled(s: &Store) -> Result<Vec<(i64, bool)>, StoreError> {
    let mut stmt = s.conn().prepare(
        "SELECT d.id, EXISTS (SELECT 1 FROM job j WHERE j.key = 'import:' || d.id AND j.state = 'dead')
         FROM download d JOIN wanted w ON w.id = d.wanted_id
         WHERE w.quality_rule = 1 AND w.state = 'downloading' AND d.state = 'completed'
           AND NOT EXISTS (SELECT 1 FROM job j WHERE j.key = 'import:' || d.id
                           AND j.state IN ('pending', 'leased'))",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Closes a wish of this rule whose search left nothing to download: it does not stay on the
/// waiting list. Called right after the search.
pub(crate) fn settle(state: &AppState, wanted_id: i64) {
    let _ = state.with_store(|s| close_idle(s, Some(wanted_id)));
}

/// Ends a wish of this rule that has had its tries. Called right before the search.
pub(crate) fn limit(state: &AppState, wanted_id: i64) {
    let _ = state.with_store(|s| {
        s.conn().execute(
            "UPDATE wanted SET state = 'cancelled', updated_at = ?2
             WHERE id = ?1 AND quality_rule = 1 AND state = 'monitored'
               AND (SELECT COUNT(*) FROM download WHERE wanted_id = ?1) >= ?3",
            params![wanted_id, auth::now(), MAX_TRIES],
        )
    });
}

/// Whether somebody may be in the middle of this film.
pub(crate) fn in_use(s: &Store, title: i64) -> Result<bool, StoreError> {
    let sql = format!("SELECT {PLAYED} FROM title t WHERE t.id = ?2");
    let since = auth::now() - IN_USE;
    let used = s.conn().query_row(&sql, [since, title], |r| r.get(0));
    Ok(used.optional()?.unwrap_or(false))
}

/// Length and tracks of a file in the library.
fn held(s: &Store, file: i64) -> Result<Option<(f64, Vec<Stream>)>, StoreError> {
    let row = s
        .conn()
        .query_row(
            "SELECT coalesce(duration, 0), streams FROM media_file WHERE id = ?1",
            [file],
            |r| Ok((r.get(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    Ok(row.map(|(seconds, streams)| (seconds, serde_json::from_str(&streams).unwrap_or_default())))
}

/// The languages one can hear a file of the library in.
pub(crate) fn held_languages(s: &Store, file: i64) -> Result<Vec<String>, StoreError> {
    let streams = held(s, file)?.map(|(_, streams)| streams);
    Ok(languages(&streams.unwrap_or_default())
        .into_iter()
        .collect())
}

/// The film among the tracks; a cover counts as video, too.
fn pictures(streams: &[Stream]) -> impl Iterator<Item = &Stream> {
    let film = |s: &&Stream| s.kind == StreamKind::Video && !is_picture(&s.codec);
    streams.iter().filter(film)
}

/// What one can hear it in, without commentary and the like.
fn spoken(streams: &[Stream]) -> impl Iterator<Item = &Stream> {
    let film = |s: &&Stream| s.kind == StreamKind::Audio && !s.is_aside();
    streams.iter().filter(film)
}

fn languages(streams: &[Stream]) -> BTreeSet<String> {
    spoken(streams)
        .filter_map(|s| s.language.as_deref())
        .map(canonical_language)
        .filter(|l| l != "und")
        .collect()
}

/// Why a file may not take the place of the one that is there. Nobody looks at it before the old
/// one goes to the trash: it has to be the same film in full length, with every language there is
/// today and a picture that every device shows.
pub(crate) fn differs(s: &Store, file: i64, probe: &Probe) -> Result<Vec<Finding>, StoreError> {
    // Gone: the import finds that out.
    let Some((seconds, streams)) = held(s, file)? else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    let mut add = |rule: &str, values: &[(&str, String)]| {
        let values = values.iter().map(|(k, v)| ((*k).to_owned(), v.clone()));
        found.push(Finding {
            rule: rule.to_owned(),
            values: values.collect(),
            points: None,
        });
    };
    let (before, now) = (pictures(&streams).next(), pictures(&probe.streams).next());
    let near = |a: f64, b: f64, by: f64| a > 0.0 && b > 0.0 && (a / b - 1.0).abs() <= by;
    let length = probe.duration.unwrap_or(0.0);
    // At 25 pictures a second instead of 24 the same film is 4 percent shorter.
    let rate = |v: Option<&Stream>| v.and_then(|v| v.frame_rate).unwrap_or(0.0);
    let (was, is) = (rate(before), rate(now));
    let speed = if near(is, was, 0.05) { is / was } else { 1.0 };
    if !near(seconds, length, SAME_LENGTH) && !near(seconds, length * speed, SAME_LENGTH) {
        let minutes = |s: f64| format!("{:.0} min", s / 60.0);
        add(
            "length",
            &[("file", minutes(length)), ("existing", minutes(seconds))],
        );
    }
    let lost: Vec<String> = languages(&streams)
        .difference(&languages(&probe.streams))
        .cloned()
        .collect();
    if !lost.is_empty() {
        add("language_lost", &[("languages", lost.join(","))]);
    }
    let vision = now.and_then(|v| v.dolby_vision());
    if vision.is_some_and(|v| v.is_alone()) {
        add("dolby_vision_only", &[]);
    }
    // Which one plays, and which one is the film?
    if pictures(&probe.streams).count() > 1 {
        add("several_videos", &[]);
    }
    Ok(found)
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
        // In one step: without its mark it would be the wish of a person, who looks at the file.
        let tx = s.conn().unchecked_transaction()?;
        // Refused when somebody else already asked for this film or file.
        let Ok((_, Some(wanted))) = s.record_wish(&wish, "", owner, true, None)? else {
            continue;
        };
        tx.execute("UPDATE wanted SET quality_rule = 1 WHERE id = ?1", [wanted])?;
        s.enqueue_job(
            "search",
            &crate::indexers::search_key(wanted),
            &json!({ "wanted_id": wanted }),
            now,
        )?;
        tx.commit()?;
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
                max_mb: p.max_size_mb.unwrap_or(DEFAULT_MAX_MB).into(),
            });
        }
    }
    Ok(raised)
}

/// Films that may be replaced now, as (title, library): those added or watched last first.
/// Left out are films watched within a day, looked at within a month or already wished, and
/// files that are still downloading or unreadable.
fn candidates(s: &Store, now: i64) -> Result<Vec<(i64, i64)>, StoreError> {
    let mut stmt = s.conn().prepare(&format!(
        "SELECT t.id, f.library_id
         FROM media_file f
         JOIN library l ON l.id = f.library_id AND l.kind = 'movie'
         JOIN title t ON t.id = f.title_id AND t.kind = 'movie' AND t.wikidata_id IS NOT NULL
         WHERE f.probe_error IS NULL AND f.stream_download_id IS NULL
           AND NOT {PLAYED}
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
         ) DESC, t.created_at DESC, t.id DESC"
    ))?;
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
/// resolution. A 3D file stays: it was chosen on purpose. So does one whose length or a language
/// is unknown: nothing can be compared with it.
fn file_below(s: &Store, title: i64, library: i64, target: u32) -> Result<Option<i64>, StoreError> {
    let mut stmt = s.conn().prepare(
        "SELECT f.id, f.library_id, f.streams, coalesce(f.duration, 0) > 0 FROM media_file f
         JOIN library l ON l.id = f.library_id AND l.kind = 'movie'
         WHERE f.title_id = ?1",
    )?;
    let files = stmt
        .query_map([title], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut best: Option<(u64, i64)> = None;
    for (file, in_library, streams, timed) in files {
        let streams: Vec<Stream> = serde_json::from_str(&streams).unwrap_or_default();
        let Some(video) = pictures(&streams).next() else {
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
        let known = timed && spoken(&streams).all(|s| s.language.is_some());
        if in_library == library && flat && known && best.is_none_or(|(p, _)| pixels > p) {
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
        added: std::sync::atomic::AtomicUsize,
    }

    impl Net for FakeNet {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            let body = if r.param("mode") == Some("addfile") {
                let n = self
                    .added
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                format!(r#"{{"status":true,"nzo_ids":["raised{n}"]}}"#)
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
            let streams = json!([
                { "index": 0, "kind": "video", "codec": "h264",
                  "width": size.0, "height": size.1, "default": true },
                { "index": 1, "kind": "audio", "codec": "aac", "language": "ger", "default": true },
                { "index": 2, "kind": "audio", "codec": "aac", "language": "eng", "default": false },
            ]);
            self.state
                .with_store(|s| {
                    s.conn().execute(
                        "INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at)
                         VALUES (?1, 'movie', ?2, 2020, 'Q' || ?1, 0, 0)",
                        params![id, name],
                    )?;
                    s.conn().execute(
                        "INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at,
                             title_id, match_state, streams, added_at, duration)
                         VALUES (?1, ?2, ?3, 1, 0, 0, ?1, 'matched', ?4, ?5, 1.02)",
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

        /// In every new file ffprobe finds the sample in 4K, after `change`. It leaves the file
        /// `asked` and waits while there is one called `hold`.
        fn probing(self, change: impl FnOnce(&mut Value)) -> Env {
            let sample = include_str!("../tests/fixtures/ffprobe_sample_mkv.json");
            let mut probe: Value = serde_json::from_str(sample).unwrap();
            probe["streams"][0]["width"] = json!(3840);
            probe["streams"][0]["height"] = json!(1600);
            change(&mut probe);
            let tools = self.dir.path().join("tools");
            std::fs::create_dir_all(&tools).unwrap();
            std::fs::write(tools.join("uhd.json"), probe.to_string()).unwrap();
            let script = tools.join("ffprobe");
            let text = format!(
                "#!/bin/sh\ncd '{}'\n: > asked\nwhile [ -e hold ]; do sleep 0.02; done\ncat uhd.json\n",
                tools.display()
            );
            std::fs::write(&script, text).unwrap();
            std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            Env {
                state: self.state.clone().with_ffprobe(script),
                ..self
            }
        }

        fn offers(&self, releases: &[(&str, u64)]) {
            let releases = releases.iter().map(|(name, mb)| ((*name).to_owned(), *mb));
            *self.net.releases.lock().unwrap() = releases.collect();
        }

        /// The latest download is through: its id.
        fn completed(&self) -> i64 {
            self.completed_with(include_bytes!("../tests/fixtures/subtitles_indexed.mkv"))
        }

        fn completed_with(&self, film: &[u8]) -> i64 {
            let id: i64 = self.q("SELECT max(id) FROM download");
            let name: String = self.q(&format!("SELECT name FROM download WHERE id = {id}"));
            let folder = self.dir.path().join(format!("fertig-{id}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("{name}.mkv")), film).unwrap();
            self.sql(&format!(
                "UPDATE download SET state = 'completed', local_path = '{}' WHERE id = {id}",
                folder.display()
            ));
            id
        }

        /// Files in the film library.
        fn files(&self) -> usize {
            let folders = [self.films(), self.films().join("Beispielfilm (2020)")];
            let entries = folders.iter().filter_map(|f| std::fs::read_dir(f).ok());
            entries
                .flatten()
                .filter(|e| e.as_ref().unwrap().path().is_file())
                .count()
        }

        fn trashed(&self) -> i64 {
            self.q("SELECT COUNT(*) FROM trash_item")
        }
    }

    const GOOD: &str = "Beispielfilm.2020.German.DL.HDR.2160p.UHD.BluRay.h264-GRP";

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
            ("unknown length", "UPDATE media_file SET duration = NULL"),
            (
                "sound in a language nobody knows",
                "UPDATE media_file SET streams = json_remove(streams, '$[2].language')",
            ),
            (
                "a 4K picture behind a cover",
                "UPDATE media_file SET streams = json_insert(json_set(streams, '$[0].codec', 'png'),
                     '$[#]', json_set(streams -> '$[0]', '$.width', 3840))",
            ),
            (
                "nothing in the way, a commentary in some language",
                "UPDATE media_file SET streams = json_set(json_remove(streams, '$[2].language'),
                     '$[2].title', 'Kommentar')",
            ),
            ("nothing in the way", "SELECT 1"),
        ] {
            let env = env();
            env.film(1, "Beispielfilm", 1, (1916, 796), 100);
            env.sql(sql);
            let done = env.tick();
            let expected = case.starts_with("nothing in the way");
            assert_eq!(done["wished"].is_i64(), expected, "{case}: {done}");
        }
    }

    /// The mark is what the import goes by: a wish is made with it or not at all.
    #[test]
    fn a_wish_of_the_rule_is_never_without_its_mark() {
        let env = env();
        env.film(1, "Beispielfilm", 1, (1920, 1080), 100);
        env.sql(
            "CREATE TRIGGER stop BEFORE UPDATE OF quality_rule ON wanted
             BEGIN SELECT RAISE(ABORT, 'the server stops'); END",
        );
        assert!(sweep_with(&env.state, |_| Some(u64::MAX / 2)).is_err());
        assert_eq!(env.q::<i64>("SELECT COUNT(*) FROM wanted"), 0);
        assert_eq!(env.q::<i64>("SELECT COUNT(*) FROM command"), 0);
        env.sql("DROP TRIGGER stop");
        assert!(env.tick()["wished"].is_i64());
    }

    /// An import that got lost begins again; one that has given up ends the wish, and the film
    /// stays. The rule waits for neither.
    #[test]
    fn an_import_that_does_not_come_is_not_waited_for() {
        let env = env();
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.film(2, "Anderer Film", 1, (1920, 1080), 50);
        env.offers(&[(GOOD, 20_000)]);
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.search(), "downloading");
        env.completed();
        let imports = "SELECT COUNT(*) FROM job WHERE kind = 'import' AND state = 'pending'";
        for _ in 0..2 {
            assert_eq!(env.tick()["skipped"], "a replacement is still running");
            assert_eq!(env.q::<i64>(imports), 1);
        }
        env.sql("UPDATE job SET state = 'dead' WHERE kind = 'import'");
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.wished(), 2);
        let left: String = env.q(
            "SELECT d.state || ' ' || w.state || ' ' || (SELECT COUNT(*) FROM blocklist)
             FROM download d JOIN wanted w ON w.id = d.wanted_id WHERE d.error LIKE '%import_failed%'",
        );
        assert_eq!(left, "rejected cancelled 0");
        assert_eq!((env.trashed(), env.files()), (0, 2));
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
        let env = env().probing(|_| ());
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.sql(&format!(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
             VALUES (1, 1, 42, 1, {})",
            auth::now() - 5 * 86_400
        ));
        env.offers(&[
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
            // The film can be heard in English, too, and room was measured for 40 GB.
            (
                "Beispielfilm.2020.German.HDR.2160p.UHD.BluRay.h264-ONE",
                25_000,
            ),
            (
                "Beispielfilm.2020.German.DL.HDR.2160p.UHD.BluRay.Remux.h264-BIG",
                90_000,
            ),
            (GOOD, 20_000),
        ]);

        assert!(env.tick()["wished"].is_i64());
        // The best one among all indexers, not the first that turns up in a feed.
        let feed = crate::indexers::rss_sync(&env.state).unwrap();
        assert_eq!(feed["decided"], json!([]));
        assert_eq!(env.search(), "downloading");
        assert_eq!(env.q::<String>("SELECT name FROM download"), GOOD);
        assert_eq!(
            env.q::<i64>("SELECT COUNT(*) FROM release_decision WHERE outcome <> 'rejected'"),
            1,
            "the others are not what they claim, lack a language or are too large"
        );
        assert_eq!(env.tick()["skipped"], "a replacement is still running");

        let download = env.completed();
        // Importing still counts as running.
        assert_eq!(env.tick()["skipped"], "a replacement is still running");
        let out = crate::import::run(&env.state, download).unwrap();
        assert_eq!(out["rejected"], Value::Null, "{out}");
        assert_eq!(env.q::<String>("SELECT state FROM wanted"), "available");
        assert_eq!((env.trashed(), env.files()), (1, 1));
        assert!(!env.films().join("Beispielfilm.mkv").exists());
        let new: String = env.q("SELECT rel_path FROM media_file");
        let fetched = env.dir.path().join(format!("fertig-{download}/{GOOD}.mkv"));
        let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap());
        assert_eq!(inode(&env.films().join(new)), inode(&fetched), "not copied");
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

    /// The new file has to be the same film: logos, credits and the speed of European
    /// television make no other one, a missing half or ten more minutes do. No language may get
    /// lost, and the picture has to be one for every device.
    #[test]
    fn what_differs_does_not_take_its_place() {
        let env = env();
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        let found = |old: (f64, f64), new: (f64, f64), more: Value| {
            env.sql(&format!(
                "UPDATE media_file SET duration = {},
                     streams = json_set(streams, '$[0].frame_rate', {})",
                old.0, old.1
            ));
            let mut streams = json!([
                { "index": 0, "kind": "video", "codec": "hevc", "width": 3840, "height": 2160,
                  "default": true, "frame_rate": new.1 },
                { "index": 1, "kind": "audio", "codec": "eac3", "language": "deu", "default": true },
                { "index": 2, "kind": "audio", "codec": "ac3", "language": "en", "default": false },
            ]);
            for (at, fields) in more.as_object().unwrap() {
                let at = at.parse::<usize>().unwrap();
                if at == 3 {
                    let track = json!({ "index": 3, "kind": "video", "default": false });
                    streams.as_array_mut().unwrap().push(track);
                }
                for (name, value) in fields.as_object().unwrap() {
                    streams[at][name] = value.clone();
                }
            }
            let probe = Probe {
                container: None,
                duration: Some(new.0),
                streams: serde_json::from_value(streams).unwrap(),
                tags: Default::default(),
                chapters: Vec::new(),
            };
            let found = env.state.with_store(|s| differs(s, 1, &probe).unwrap());
            let rules = found.unwrap().into_iter().map(|f| f.rule);
            rules.collect::<Vec<_>>()
        };
        let film = (7200.0, 24.0);
        for (old, new, same) in [
            (film, film, true),
            (film, (7330.0, 23.976), true),
            ((7200.0, 23.976), (6905.0, 25.0), true),
            ((6905.0, 25.0), (7200.0, 23.976), true),
            ((7200.0, 25.0), (7200.0, 50.0), true),
            ((7200.0, 0.0), (7200.0, 25.0), true),
            (film, (6905.0, 24.0), false),
            (film, (3600.0, 48.0), false),
            (film, (3600.0, 24.0), false),
            (film, (7360.0, 24.0), false),
            (film, (0.0, 24.0), false),
        ] {
            let expected: &[&str] = if same { &[] } else { &["length"] };
            assert_eq!(found(old, new, json!({})), expected, "{old:?} {new:?}");
        }
        let vision = |profile: u8| {
            let vision = json!({ "profile": profile, "base": 1, "level": 6 });
            json!({ "0": { "dynamic_hdr": { "dolby_vision": vision } } })
        };
        let french = json!({ "2": { "language": "fre" } });
        for (more, expected) in [
            (french.clone(), &["language_lost"][..]),
            (json!({ "2": { "aside": true } }), &["language_lost"]),
            (
                json!({ "2": { "title": "Commentary" } }),
                &["language_lost"],
            ),
            (vision(5), &["dolby_vision_only"]),
            (vision(8), &[]),
            (json!({ "3": { "codec": "hevc" } }), &["several_videos"]),
            (json!({ "3": { "codec": "mjpeg" } }), &[]),
        ] {
            assert_eq!(found(film, film, more.clone()), expected, "{more}");
        }
        // What is commentary today is no language to keep.
        env.sql("UPDATE media_file SET streams = json_set(streams, '$[2].title', 'Kommentar')");
        assert!(found(film, film, french).is_empty());
    }

    /// A film whose end is missing tells its full length all the same.
    #[test]
    fn half_a_film_does_not_take_its_place() {
        let env = env().probing(|_| ());
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.offers(&[(GOOD, 20_000)]);
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.search(), "downloading");
        let film = include_bytes!("../tests/fixtures/subtitles_indexed.mkv");
        let download = env.completed_with(&film[..film.len() / 2]);
        let out = crate::import::run(&env.state, download).unwrap();
        assert_eq!(out["rejected"][0]["rule"], "incomplete", "{out}");
        assert_eq!((env.trashed(), env.files()), (0, 1));
    }

    /// What takes the place is what was looked at.
    #[test]
    fn a_download_that_changes_meanwhile_does_not_take_its_place() {
        use std::io::Write;
        let env = env().probing(|_| ());
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.offers(&[(GOOD, 20_000)]);
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.search(), "downloading");
        let script = env.dir.path().join("tools/ffprobe");
        let mut script = std::fs::OpenOptions::new()
            .append(true)
            .open(script)
            .unwrap();
        script
            .write_all(b"for film; do :; done\nprintf x >> \"$film\"\n")
            .unwrap();
        drop(script);
        let error = crate::import::run(&env.state, env.completed()).unwrap_err();
        assert!(error.contains("changed"), "{error}");
        assert_eq!((env.trashed(), env.files()), (0, 1));
    }

    /// Releases that turn out to be something else never replace a file, and the third one ends
    /// the wish: every try costs a download and the indexers' limits.
    #[tokio::test(flavor = "multi_thread")]
    async fn three_releases_that_are_something_else_end_the_wish() {
        let env = env().probing(|probe| probe["format"]["duration"] = json!("0.5"));
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        let names = ["AA", "BB", "CC", "DD"].map(|group| GOOD.replace("GRP", group));
        env.offers(&names.each_ref().map(|name| (name.as_str(), 20_000)));
        assert!(env.tick()["wished"].is_i64());
        for n in 1..=3 {
            crate::server::testing::settle(&env.state).await;
            assert_eq!(env.q::<i64>("SELECT COUNT(*) FROM download"), n);
            crate::import::enqueue(&env.state, env.completed());
        }
        crate::server::testing::settle(&env.state).await;
        let ended: String = env.q(
            "SELECT COUNT(*) || ' ' || group_concat(DISTINCT d.state) || ' ' || w.state
             FROM download d JOIN wanted w ON w.id = d.wanted_id
             WHERE d.error LIKE '%length%'",
        );
        assert_eq!(ended, "3 rejected cancelled");
        assert_eq!((env.trashed(), env.files()), (0, 1));
        assert_eq!(env.tick()["skipped"], "no film to raise");
    }

    /// The download took hours, and somebody watches the film meanwhile: its file is swapped
    /// when they are through, also when they begin while the new one is being looked at.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_somebody_watches_is_swapped_later() {
        let env = env().probing(|_| ());
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.sql(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
             VALUES (1, 1, 42, 0, 0)",
        );
        env.offers(&[(GOOD, 20_000)]);
        assert!(env.tick()["wished"].is_i64());
        crate::server::testing::settle(&env.state).await;
        let download = env.completed();
        let watched = |ago: i64| {
            let at = auth::now() - ago;
            env.sql(&format!("UPDATE progress SET updated_at = {at}"));
        };
        let again = || {
            env.sql("UPDATE job SET run_after = 0 WHERE kind = 'import'");
            crate::jobs::wake(&env.state);
        };
        let waits = || {
            let soon = auth::now() + TICK - 60;
            let jobs: i64 = env.q(&format!(
                "SELECT COUNT(*) FROM job WHERE kind = 'import' AND state = 'pending'
                     AND run_after > {soon}"
            ));
            let download: String = env.q("SELECT state FROM download");
            (jobs, download, env.trashed(), env.files())
        };
        let tools = env.dir.path().join("tools");
        let (asked, hold) = (tools.join("asked"), tools.join("hold"));

        watched(0);
        crate::import::enqueue(&env.state, download);
        crate::server::testing::settle(&env.state).await;
        assert_eq!(waits(), (1, "completed".into(), 0, 1));
        assert!(
            !asked.exists(),
            "nothing is copied or looked at for nothing"
        );

        watched(IN_USE + 60);
        std::fs::write(&hold, "").unwrap();
        again();
        while !asked.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        watched(0);
        std::fs::remove_file(&hold).unwrap();
        crate::server::testing::settle(&env.state).await;
        assert_eq!(waits(), (1, "completed".into(), 0, 1));

        watched(IN_USE + 60);
        again();
        crate::server::testing::settle(&env.state).await;
        assert_eq!(waits(), (0, "imported".into(), 1, 1));
    }

    /// A file that was changed while its successor was on the way stays as it is. The release is
    /// not to blame, and the rule goes on with the next film.
    #[test]
    fn a_changed_original_stays_and_the_rule_goes_on() {
        let env = env().probing(|_| ());
        env.film(1, "Beispielfilm", 1, (1920, 804), 100);
        env.film(2, "Anderer Film", 1, (1920, 1080), 50);
        env.offers(&[(GOOD, 20_000)]);
        assert!(env.tick()["wished"].is_i64());
        assert_eq!((env.search().as_str(), env.wished()), ("downloading", 1));
        std::fs::write(env.films().join("Beispielfilm.mkv"), "changed").unwrap();
        let out = crate::import::run(&env.state, env.completed()).unwrap();
        assert!(out.to_string().contains("original_changed"), "{out}");
        assert_eq!((env.trashed(), env.files()), (0, 2));
        let left: String = env.q(
            "SELECT (SELECT state FROM download) || ' ' || (SELECT state FROM wanted) || ' '
                 || (SELECT COUNT(*) FROM blocklist) || ' '
                 || (SELECT COUNT(*) FROM job WHERE kind = 'search' AND state = 'pending')",
        );
        assert_eq!(left, "rejected cancelled 0 0");
        assert!(env.tick()["wished"].is_i64());
        assert_eq!(env.wished(), 2);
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
