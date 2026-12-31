//! Import (M2a phase 6; R04 to R06, R37, Z3). A finished download becomes a library file:
//!
//! 1. ffprobe checks the real file against the rules (codec, resolution, required languages);
//!    a rejection blocks the release, removes the download and searches again.
//! 2. The file goes to `.<name>.symmedia-part` next to its final place: renamed when it may be
//!    moved and lies on the same volume, otherwise copied and verified by SHA-256 against the
//!    source. Without a verified copy the source stays untouched.
//! 3. Files it replaces go to the trash through the journal (ADR 0004), only after step 2.
//! 4. The part file is renamed into place and the catalog updated.
//!
//! Usenet downloads are moved; torrents are copied so they keep seeding.

use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use symmedia_domain::books::BookFormat;
use symmedia_domain::decision::Finding;
use symmedia_domain::import::{self as check, Track, TrackKind};
use symmedia_domain::matching;
use symmedia_domain::permissions::Libraries;

use crate::auth;
use crate::books;
use crate::catalog::{self, Pending};
use crate::downloads::{self, Download};
use crate::library::{self, Found, Library, LibraryKind};
use crate::metadata::Catalog;
use crate::probe::{self, Probe, StreamKind};
use crate::retention::{self, Origin};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::usenet_stream::Unplayable;

const PART_SUFFIX: &str = ".symmedia-part";

pub fn enqueue(state: &AppState, download_id: i64) {
    let _ = state.with_store(|s| {
        s.enqueue_job(
            "import",
            &format!("import:{download_id}"),
            &json!({ "download_id": download_id }),
            auth::now(),
        )
    });
    crate::jobs::wake(state);
}

/// What the wish behind a download says about naming and the catalog.
#[derive(Clone, Debug)]
struct Wish {
    id: i64,
    kind: LibraryKind,
    name: String,
    year: Option<i32>,
    wikidata: Option<String>,
    tvmaze: Option<i64>,
    title_id: Option<i64>,
    /// Book wishes (Stufe 2 phase 6).
    format: Option<BookFormat>,
    authors: Vec<String>,
    quality_height: Option<u32>,
    scope: Option<crate::wanted_scope::SeriesScope>,
    replacement: Option<crate::replacement::Replacement>,
    /// The server asked for the replacement by itself ([`crate::upgrades`]).
    quality_rule: bool,
}

#[derive(Debug, Serialize)]
pub struct Placed {
    pub rel_path: String,
    pub moved: bool,
    pub replaced: Vec<i64>,
}

fn store_err(e: crate::api::ApiError) -> String {
    e.message().to_owned()
}

/// What became of the file a replacement is for.
enum Swap {
    /// It is in the trash, under this journal entry.
    Done(i64),
    /// Somebody may be watching it.
    InUse,
    /// It is not the one the wish was made for any more.
    Changed,
}

/// Tries again in a while: somebody watches the film whose file is to be swapped.
fn later(state: &AppState, download_id: i64) -> Result<Value, String> {
    state
        .with_store(|s| {
            s.enqueue_job_again(
                "import",
                &format!("import:{download_id}"),
                &json!({ "download_id": download_id }),
                auth::now() + crate::upgrades::TICK,
            )
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    Ok(json!({ "waiting": "the film is being watched" }))
}

/// What tells the bytes at a path from others, without reading them.
fn stamp(path: &Path) -> Option<(u64, u64, u64, i64, i64)> {
    let m = path.metadata().ok()?;
    Some((m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()))
}

/// Imports one completed download. Blocking. `Err` leaves the download `completed` for the
/// job's retry; a rejection is `Ok`.
pub fn run(state: &AppState, download_id: i64) -> Result<Value, String> {
    let (download, wish) = state
        .with_store(|s| -> Result<_, StoreError> {
            let Some(d) = s.download(download_id)? else {
                return Ok(None);
            };
            let wish = match d.wanted_id {
                Some(w) => wish_by_id(s, w)?,
                None => None,
            };
            Ok(Some((d, wish)))
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?
        .ok_or("unknown download")?;
    if download.state != "completed" {
        return Ok(json!({ "skipped": format!("download is {}", download.state) }));
    }
    let wish = wish.ok_or("the download has no wish; import it by hand")?;
    if let Some(format) = wish.format {
        return run_book(state, &download, &wish, format);
    }
    let raised = wish.replacement.as_ref().filter(|_| wish.quality_rule);
    if let Some(original) = raised
        && state
            .with_store(|s| crate::upgrades::in_use(s, original.title_id))
            .map_err(store_err)?
            .map_err(|e| e.to_string())?
    {
        return later(state, download.id);
    }
    let (library, rules) = library_for(state, &wish)?;
    let source = PathBuf::from(
        download
            .local_path
            .as_deref()
            .ok_or("the client reported no path")?,
    );
    let mut files = pick_files(&source, wish.kind, &download.name)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    // A whole series by an episode counted through without seasons ("E41"): the largest file,
    // placed once the catalog says which season that is (issue #10).
    let absolute = absolute_episode(&wish, &download.name);
    if files.is_empty() && absolute.is_some() {
        files = pick_files(&source, LibraryKind::Movie, &download.name)
            .map_err(|e| format!("{}: {e}", source.display()))?;
    }
    if let Some(scope) = &wish.scope {
        let missing = if wish.replacement.is_some() {
            scope.episodes.clone()
        } else {
            state
                .with_store(|s| scope.missing(s, wish.tvmaze))
                .map_err(store_err)?
                .map_err(|e| e.to_string())?
        };
        let release = symmedia_domain::release::parse(&download.name);
        let needed = if release.episodes.is_empty() {
            missing.clone()
        } else {
            missing
                .iter()
                .copied()
                .filter(|n| release.episodes.contains(n))
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        files.retain(|(path, episode)| {
            let Some((season, number)) = *episode else {
                return false;
            };
            let parsed = symmedia_domain::release::parse(
                path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
            );
            // An obfuscated file name says nothing (`a1b2c3.mkv`); the download name decides
            // then, and `episode` carries it (#92).
            let own = parsed.episodes.is_empty()
                || (parsed.season == Some(season) && parsed.episodes == [number]);
            season == scope.season && needed.contains(&number) && own && seen.insert(number)
        });
        if !missing.is_empty() && (!scope.matches(&release, &missing) || seen.len() != needed.len())
        {
            return reject(
                state,
                &download,
                &[finding(
                    "episode_mismatch",
                    &[("expected", scope.label()), ("files", listing(&source))],
                )],
            );
        }
    }
    if files.is_empty() && wish.scope.is_none() {
        return reject(
            state,
            &download,
            &[finding(
                "no_video_file",
                &[
                    ("path", source.display().to_string()),
                    ("files", listing(&source)),
                ],
            )],
        );
    }

    // 1. Check every file before anything moves.
    let mut checked = Vec::new();
    for (path, episode) in files {
        let seen = stamp(&path);
        let probe = match probe::run(state.ffprobe(), &path) {
            Ok(p) => p,
            Err(e) => {
                return reject(
                    state,
                    &download,
                    &[finding("unreadable", &[("error", e.to_string())])],
                );
            }
        };
        let mut findings = check::check(&rules, &tracks(&probe));
        if let Some(expected) = wish.quality_height
            && !matches_quality(&probe, expected)
        {
            findings.push(finding("resolution", &[("expected", expected.to_string())]));
        }
        if let Some(original) = raised {
            let differs = state
                .with_store(|s| crate::upgrades::differs(s, original.file_id, &probe))
                .map_err(store_err)?
                .map_err(|e| e.to_string())?;
            findings.extend(differs);
            if !crate::keyframes::is_whole(&path, probe.duration.unwrap_or(0.0)) {
                findings.push(finding("incomplete", &[]));
            }
        }
        if !findings.is_empty() {
            return reject(state, &download, &findings);
        }
        checked.push((path, episode, probe, seen));
    }

    // The title in the catalog; a metadata failure is retried by the job.
    let title_id = match wish.title_id {
        Some(t) => t,
        None => ensure_title(state, &wish)?,
    };
    if let Some(number) = absolute {
        let episode = state
            .with_store(|s| episode_by_absolute(s, title_id, number))
            .map_err(store_err)?
            .map_err(|e| e.to_string())?;
        let Some(episode) = episode else {
            return reject(
                state,
                &download,
                &[finding(
                    "episode_mismatch",
                    &[
                        ("expected", format!("E{number}")),
                        ("files", listing(&source)),
                    ],
                )],
            );
        };
        for (_, slot, ..) in &mut checked {
            slot.get_or_insert(episode);
        }
    }
    let may_move = download.protocol == "usenet";
    let mut placed = Vec::new();
    // Files of the download that got a second name in the library.
    let mut linked = Vec::new();
    for (path, episode, probe, seen) in &checked {
        let rel = target_rel(&wish, *episode, path);
        if let Some(original) = &wish.replacement {
            let (stem, ext) = rel.rsplit_once('.').ok_or("target has no extension")?;
            let height = wish.quality_height.ok_or("replacement has no quality")?;
            let rel = format!("{stem} [{height}p symmedia-{}].{ext}", download.id);
            let staged = StagedAddition::new(&library, &rel, path, may_move)?;
            if stamp(path) != *seen {
                return Err("the download changed while it was looked at".into());
            }
            linked.extend(staged.digest.is_none().then_some(path));
            let swapped = state.with_store(|s| -> Result<Swap, String> {
                let reason = format!("quality replacement (download {}, file {})", download.id, original.file_id);
                let legacy_reason = format!("quality replacement (download {})", download.id);
                retention::reconcile(s).map_err(|e| e.to_string())?;
                let previous: Option<(i64, String, String, String)> = s.conn().query_row(
                    "SELECT j.id, j.source, j.target,
                            CASE WHEN j.state = 'planned' THEN 'planned' ELSE coalesce(i.state, 'missing') END FROM journal j
                     LEFT JOIN trash_item i ON i.journal_id = j.id
                     WHERE j.operation = 'trash' AND j.state IN ('planned', 'done')
                     AND (j.reason IN (?1, ?4) AND i.library_id = ?2 AND i.title_id = ?3
                         OR j.reason = ?4 AND i.library_id IS NULL AND i.title_id IS NULL)
                     ORDER BY j.id DESC LIMIT 1",
                    params![reason, library.id, title_id, legacy_reason],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                ).optional().map_err(|e| e.to_string())?;
                if let Some((journal, source, target, status)) = previous {
                    if status == "planned" {
                        return Err("the original's trash move still needs reconciliation".into());
                    }
                    let old = Path::new(&source);
                    let old_rel = old.strip_prefix(&staged.root).map_err(|e| e.to_string())?;
                    if !old_rel.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                        return Err("the journaled original has an invalid library path".into());
                    }
                    let original_absent = matches!(old.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
                    if matches!(status.as_str(), "trashed" | "missing") {
                        let name = old.file_name().ok_or("the journaled original has no filename")?;
                        let expected = staged.root.join(retention::TRASH_DIR).join(journal.to_string()).join(name);
                        let target_path = Path::new(&target);
                        // Never author a restore/purge record for a path reached through a symlink.
                        if target_path != expected || !target_path.canonicalize().is_ok_and(|p| p == expected) {
                            return Err("the journaled original is outside its expected trash location or missing".into());
                        }
                        let metadata = target_path.symlink_metadata().map_err(|e| e.to_string())?;
                        if !metadata.is_file() || (status == "missing" && !original_absent) {
                            return Err("the journaled original's trash move cannot be confirmed".into());
                        }
                        if status == "missing" {
                            s.conn().execute(
                                "INSERT INTO trash_item (journal_id, origin, trash_path, library_id, title_id, size, deletable_after)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                                params![journal, source, target, library.id, title_id, metadata.len() as i64,
                                    auth::now() + retention::TRASH_DAYS * 86_400],
                            ).map_err(|e| e.to_string())?;
                        }
                    }
                    // Revalidate the replacement copy, but never move the original a second time.
                    let new = staged.publish(s, &library, title_id, original.episode_id, &rel, probe)?;
                    s.conn().execute(
                        "UPDATE trash_item SET library_id = ?2, title_id = ?3 WHERE journal_id = ?1 AND library_id IS NULL AND title_id IS NULL",
                        params![journal, library.id, title_id],
                    ).map_err(|e| e.to_string())?;
                    if status != "restored" && original_absent {
                        s.places(library.id, &old_rel.to_string_lossy())
                            .and_then(|places| s.take_over_places(new, &places))
                            .map_err(|e| e.to_string())?;
                        s.conn().execute(
                            "DELETE FROM media_file WHERE id = ?1 AND library_id = ?2 AND rel_path = ?3 AND title_id = ?4",
                            params![original.file_id, library.id, old_rel.to_string_lossy(), title_id],
                        ).map_err(|e| e.to_string())?;
                    }
                    return Ok(Swap::Done(journal));
                }
                // Checking and copying took a while.
                if wish.quality_rule && crate::upgrades::in_use(s, title_id).map_err(|e| e.to_string())? {
                    return Ok(Swap::InUse);
                }
                let Some(old) = original.current(s).map_err(|e| e.to_string())? else {
                    return Ok(Swap::Changed);
                };
                if old.rel == rel || old.identity.title_id != title_id || old.root != staged.root {
                    return Err("the replacement no longer matches the original library or title".into());
                }
                let new = staged.publish(s, &library, title_id, original.episode_id, &rel, probe)?;
                let journal = retention::trash(s, &old.root, &old.root.join(&old.rel),
                    &reason,
                    Origin { library_id: Some(library.id), title_id: Some(title_id) },
                ).map_err(|e| format!("the new file is available, but the original could not go to the trash: {e:?}"))?;
                s.places(library.id, &old.rel)
                    .and_then(|places| s.take_over_places(new, &places))
                    .and_then(|()| s.remove_file_row(library.id, &old.rel))
                    .map_err(|e| e.to_string())?;
                Ok(Swap::Done(journal))
            }).map_err(store_err)??;
            let journal = match swapped {
                Swap::Done(journal) => journal,
                Swap::InUse => return later(state, download.id),
                // Nobody waits for it, so nobody would clear it away: the rule would stand still.
                Swap::Changed if wish.quality_rule => {
                    return refuse(state, &download, &[finding("original_changed", &[])], false);
                }
                Swap::Changed => return Err("the original file changed after the request".into()),
            };
            placed.push(Placed {
                rel_path: rel,
                moved: false,
                replaced: vec![journal],
            });
            continue;
        }
        if let (Some(_), Some((season, number))) = (&wish.scope, episode) {
            let staged = StagedAddition::new(&library, &rel, path, may_move)?;
            linked.extend(staged.digest.is_none().then_some(path));
            state
                .with_store(|s| -> Result<(), String> {
                    let episode_id = s
                        .episode_id(title_id, *season, *number)
                        .map_err(|e| e.to_string())?
                        .ok_or("the selected episode is no longer in the catalog")?;
                    let present: bool = s
                        .conn()
                        .query_row(
                            "SELECT EXISTS (SELECT 1 FROM media_file WHERE episode_id = ?1
                             AND library_id = ?2 AND stream_download_id IS NULL)",
                            params![episode_id, library.id],
                            |r| r.get(0),
                        )
                        .map_err(|e| e.to_string())?;
                    if !present {
                        staged.publish(s, &library, title_id, Some(episode_id), &rel, probe)?;
                        placed.push(Placed {
                            rel_path: rel.clone(),
                            moved: false,
                            replaced: Vec::new(),
                        });
                    }
                    Ok(())
                })
                .map_err(store_err)??;
            continue;
        }
        // ponytail: a failure after a file moved (catalog write) leaves the source gone and
        // the retry rejects the download; a resume list per file would fix that.
        let result = place(
            state,
            &library,
            title_id,
            &rel,
            path,
            probe,
            may_move,
            &download.name,
            &|_| {},
        )?;
        placed.push(result);
    }
    let imported_path = placed.first().map(|p| {
        Path::new(&library.path)
            .join(&p.rel_path)
            .display()
            .to_string()
    });
    let more = state
        .with_store(|s| -> Result<bool, StoreError> {
            let tx = s.conn().unchecked_transaction()?;
            let now = auth::now();
            let more = match (&wish.scope, &wish.replacement) {
                (Some(scope), None) => !scope.missing(s, wish.tvmaze)?.is_empty(),
                // A whole series stays monitored while an aired episode is missing: a season pack
                // of season 2 alone settled Achtsam Morden and season 1 was never searched.
                (None, None) if wish.kind == LibraryKind::Series => match wish.tvmaze {
                    Some(tvmaze) => s.series_episodes_held(tvmaze)?.lacks_aired(),
                    None => false,
                },
                _ => false,
            };
            s.conn().execute(
                "UPDATE download SET state = 'imported', imported_path = ?2, error = NULL,
                 updated_at = ?3 WHERE id = ?1",
                params![download.id, imported_path, now],
            )?;
            s.conn().execute(
                "UPDATE wanted SET state = CASE WHEN ?4 THEN 'monitored' ELSE 'available' END,
                     title_id = ?2, updated_at = ?3
                 WHERE id = ?1 AND state <> 'cancelled' AND NOT EXISTS (
                     SELECT 1 FROM download WHERE wanted_id = ?1 AND state IN ('queued', 'downloading', 'completed'))",
                params![wish.id, title_id, now, more],
            )?;
            tx.commit()?;
            Ok(more)
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    if more {
        crate::indexers::enqueue_search(state, wish.id);
    }
    // Nothing that is done to the download later reaches the film, also when the client is away.
    // Its last name always stays: a client may load straight to where the film belongs.
    for path in linked {
        if separate_download(state, path) && path.symlink_metadata().is_ok_and(|m| m.nlink() > 1) {
            let _ = std::fs::remove_file(path);
        }
    }
    if may_move {
        // The client's history entry and leftovers (NFO, par2) go; the video is in the library.
        tidy_client(state, &download);
    }
    let _ = symaira_core_log::default_logger().info(format!(
        "download {}: imported {} file(s) into {}",
        download.id,
        placed.len(),
        library.name
    ));
    crate::status::emit(
        state,
        "import",
        json!({ "download_id": download.id, "state": "imported", "title_id": title_id, "files": placed.len() }),
    );
    crate::usenet_stream::sweep(state);
    Ok(json!({ "imported": placed, "title_id": title_id }))
}

fn wish_by_id(s: &Store, id: i64) -> rusqlite::Result<Option<Wish>> {
    s.conn()
        .query_row(
            "SELECT id, kind, name, year, wikidata_id, tvmaze_id, title_id, format,
                    authors, (SELECT json_extract(payload, '$.quality_height')
                              FROM command WHERE id = wanted.command_id), scope, replacement,
                    quality_rule
             FROM wanted WHERE id = ?1",
            [id],
            |r| {
                let kind: String = r.get(1)?;
                Ok(Wish {
                    id: r.get(0)?,
                    kind: LibraryKind::parse(&kind),
                    name: r.get(2)?,
                    year: r.get(3)?,
                    wikidata: r.get(4)?,
                    tvmaze: r.get(5)?,
                    title_id: r.get(6)?,
                    format: r
                        .get::<_, Option<String>>(7)?
                        .as_deref()
                        .and_then(BookFormat::parse),
                    authors: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
                    quality_height: r.get(9)?,
                    scope: crate::wanted_scope::json_column(r, 10)?,
                    replacement: crate::wanted_scope::json_column(r, 11)?,
                    quality_rule: r.get(12)?,
                })
            },
        )
        .optional()
}

/// The library a wish names itself; without one its files land in the first of their kind.
fn named_library(wish: &Wish) -> Option<i64> {
    wish.replacement
        .as_ref()
        .map(|r| r.library_id)
        .or_else(|| wish.scope.as_ref().and_then(|s| s.library_id))
}

/// The library the files of this wish land in, like [`library_for`] and [`run_book`].
pub(crate) fn library_of_wish(s: &Store, wanted_id: i64) -> Result<Option<i64>, StoreError> {
    let Some(wish) = wish_by_id(s, wanted_id)? else {
        return Ok(None);
    };
    let kind = wish.format.map_or(wish.kind, book_library_kind);
    let rules = s.rules_for(kind.as_str(), named_library(&wish))?;
    Ok(rules.map(|(library, _)| library))
}

/// The kind of library a book of this format goes to.
fn book_library_kind(format: BookFormat) -> LibraryKind {
    match format {
        BookFormat::Ebook => LibraryKind::Book,
        BookFormat::Audiobook => LibraryKind::Audiobook,
    }
}

/// The library a wish lands in and the rules its files must pass.
fn library_for(
    state: &AppState,
    wish: &Wish,
) -> Result<(Library, symmedia_domain::decision::Rules), String> {
    let kind_str = wish.kind.as_str();
    let (library, mut rules) = state
        .with_store(|s| -> Result<_, StoreError> {
            let Some((library_id, rules)) = s.rules_for(kind_str, named_library(wish))? else {
                return Ok(None);
            };
            Ok(s.library(library_id, &Libraries::All)?.map(|l| (l, rules)))
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no {kind_str} library to import into"))?;
    if wish.quality_height.is_some() {
        // Match the requested quality below with both dimensions. Keep the codec and audio rules.
        rules.profile.min_height = 0;
    }
    Ok((library, rules))
}

/// The place of a film or episode that plays while it downloads.
pub(crate) struct StreamTarget {
    pub library_id: i64,
    pub rel: String,
    pub title_id: i64,
    pub episode_id: Option<i64>,
}

/// Where a film or a single episode that plays while it downloads will land, checked like its
/// import (D99): same library, rules and path, so the import later takes the provisional row
/// over. An episode only from a `release` that names exactly it; season packs, books and
/// quality replacements wait for the import.
pub(crate) fn stream_target(
    state: &AppState,
    wanted_id: i64,
    release: &str,
    member: &Path,
    probe: &Probe,
) -> Result<StreamTarget, Unplayable> {
    let wish = state
        .with_store(|s| wish_by_id(s, wanted_id))
        .map_err(store_err)?
        .map_err(|e| e.to_string())?
        .ok_or("the wish is gone")?;
    let only =
        || Unplayable::release("only new films and single episodes play while they download");
    if wish.format.is_some() || wish.replacement.is_some() {
        return Err(only());
    }
    let episode = match wish.kind {
        LibraryKind::Movie if wish.scope.is_none() => None,
        LibraryKind::Series => {
            let parsed = symmedia_domain::release::parse(release);
            let (Some(season), &[number]) = (parsed.season, &parsed.episodes[..]) else {
                return Err(only());
            };
            // What the file name says must not contradict it, as at the import.
            let own = symmedia_domain::release::parse(
                member.file_name().and_then(|n| n.to_str()).unwrap_or(""),
            );
            if wish
                .scope
                .as_ref()
                .is_some_and(|s| s.season != season || !s.episodes.contains(&number))
                || !(own.episodes.is_empty()
                    || (own.season == Some(season) && own.episodes == [number]))
            {
                return Err(Unplayable::release("not the wished episode"));
            }
            Some((season, number))
        }
        _ => return Err(only()),
    };
    let (library, rules) = library_for(state, &wish)?;
    let mut findings = check::check(&rules, &tracks(probe));
    if let Some(expected) = wish.quality_height
        && !matches_quality(probe, expected)
    {
        findings.push(finding("resolution", &[("expected", expected.to_string())]));
    }
    if !findings.is_empty() {
        return Err(Unplayable::release(summary(&findings)));
    }
    let title_id = match wish.title_id {
        Some(t) => t,
        None => ensure_title(state, &wish)?,
    };
    let episode_id = match episode {
        Some((season, number)) => {
            let (id, present) = state
                .with_store(|s| -> Result<(i64, bool), String> {
                    let id = s
                        .episode_id(title_id, season, number)
                        .map_err(|e| e.to_string())?
                        .ok_or("the episode is not in the catalog")?;
                    let present = s
                        .conn()
                        .query_row(
                            "SELECT EXISTS (SELECT 1 FROM media_file WHERE episode_id = ?1
                             AND library_id = ?2 AND stream_download_id IS NULL)",
                            params![id, library.id],
                            |r| r.get(0),
                        )
                        .map_err(|e| e.to_string())?;
                    Ok((id, present))
                })
                .map_err(store_err)??;
            if present {
                return Err("the episode is already in the library".into());
            }
            Some(id)
        }
        None => None,
    };
    Ok(StreamTarget {
        library_id: library.id,
        rel: target_rel(&wish, episode, member),
        title_id,
        episode_id,
    })
}

fn matches_quality(probe: &Probe, expected: u32) -> bool {
    probe
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video)
        .is_some_and(|s| {
            // Cropped or anamorphic encodes may keep only one full dimension. Real UHD encodes
            // are often cut further: 3832x1600 is 4K.
            let width = s.width.unwrap_or(0);
            let height = s.height.unwrap_or(0);
            let (min_width, min_height, max_width, max_height) = match expected {
                720 => (1280, 680, 1366, 760),
                1080 => (1920, 1040, 2048, 1120),
                2160 => (3500, 1900, 4096, 2200),
                _ => return false,
            };
            (width >= min_width || height >= min_height)
                && width <= max_width
                && height <= max_height
        })
}

/// Names and sizes of what the download folder holds, for a rejection that could not name a
/// video file. Obfuscated posts delete their folder with the rejected download, so this is the
/// only trace left to find the cause (#92). Bounded: 20 entries, read two folder levels deep.
fn listing(source: &Path) -> String {
    let mut entries: Vec<String> = Vec::new();
    let mut pending = vec![source.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            if entries.len() >= 20 {
                break;
            }
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let name = path.strip_prefix(source).unwrap_or(&path);
            entries.push(format!("{:.80} ({size} bytes)", name.display()));
        }
    }
    entries.sort();
    entries.join(", ")
}

fn finding(rule: &str, values: &[(&str, String)]) -> Finding {
    Finding {
        rule: rule.to_owned(),
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
        points: None,
    }
}

pub fn tracks(probe: &Probe) -> Vec<Track> {
    probe
        .streams
        .iter()
        .map(|s| Track {
            kind: match s.kind {
                StreamKind::Video => TrackKind::Video,
                StreamKind::Audio => TrackKind::Audio,
                _ => TrackKind::Other,
            },
            codec: s.codec.clone(),
            language: s.language.clone(),
            height: s.height,
        })
        .collect()
}

/// `rule (key value, ...)` per finding, for the queue and the blocklist.
pub fn summary(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|f| {
            let values: Vec<String> = f.values.iter().map(|(k, v)| format!("{k} {v}")).collect();
            if values.is_empty() {
                f.rule.clone()
            } else {
                format!("{} ({})", f.rule, values.join(", "))
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Blocks the release, removes the download with its files and searches again.
fn reject(state: &AppState, d: &Download, findings: &[Finding]) -> Result<Value, String> {
    refuse(state, d, findings, true)
}

/// The same; without `blame` it is not the release that is wrong: it is not blocked, and the
/// wish ends with it.
fn refuse(
    state: &AppState,
    d: &Download,
    findings: &[Finding],
    blame: bool,
) -> Result<Value, String> {
    let reason = format!("import rejected: {}", summary(findings));
    state
        .with_store(|s| -> Result<(), StoreError> {
            let now = auth::now();
            if blame {
                s.block_release(&d.name, d.wanted_id, &reason, None, None)?;
            }
            s.conn().execute(
                "UPDATE download SET state = 'rejected', error = ?2, updated_at = ?3 WHERE id = ?1",
                params![d.id, reason, now],
            )?;
            if let Some(w) = d.wanted_id {
                s.conn().execute(
                    "UPDATE wanted SET state = CASE WHEN ?3 THEN 'monitored' ELSE 'cancelled' END,
                         updated_at = ?2
                     WHERE id = ?1 AND state = 'downloading'",
                    params![w, now, blame],
                )?;
            }
            Ok(())
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    tidy_client(state, d);
    crate::usenet_stream::sweep(state);
    let _ = symaira_core_log::default_logger().warn(format!(
        "download {}: {reason}{}",
        d.id,
        if blame { "; release blocked" } else { "" }
    ));
    crate::status::emit(
        state,
        "import",
        json!({ "download_id": d.id, "state": "rejected", "reason": reason }),
    );
    if let Some(w) = d.wanted_id.filter(|_| blame) {
        crate::indexers::enqueue_search(state, w);
    }
    Ok(json!({ "rejected": findings, "reason": reason }))
}

/// A client can remove the entire job folder. Leave it alone if it overlaps any library
/// or a missing mount prevents us from establishing that the paths are separate.
pub(crate) fn separate_download(state: &AppState, path: &Path) -> bool {
    // A file that was imported is gone from here; its folder still says where it was.
    let moved = || Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?));
    let Some(source) = path.canonicalize().ok().or_else(moved) else {
        return false;
    };
    let Ok(Ok(libraries)) = state.with_store(|s| s.list_libraries(&Libraries::All)) else {
        return false;
    };
    libraries.iter().all(|library| {
        Path::new(&library.path)
            .canonicalize()
            .is_ok_and(|root| !is_inside(&source, &root) && !is_inside(&root, &source))
    })
}

/// Whether a path is this folder or lies in it, also when the folder has a second path: two
/// mounts of one folder in a container have different names and the same number.
fn is_inside(path: &Path, folder: &Path) -> bool {
    let number = |p: &Path| p.metadata().ok().map(|m| (m.dev(), m.ino()));
    path.starts_with(folder)
        || number(folder).is_some_and(|n| path.ancestors().any(|a| number(a) == Some(n)))
}

/// Removes the item from its client with its files. A client that is gone only logs.
fn tidy_client(state: &AppState, d: &Download) {
    if !d
        .local_path
        .as_deref()
        .is_some_and(|p| separate_download(state, Path::new(p)))
    {
        let _ = symaira_core_log::default_logger().warn(format!(
            "download {}: left in its client, its files are not known to be apart from the libraries",
            d.id
        ));
        return;
    }
    let Some(client_id) = d.client_id else { return };
    let Ok(_guard) = state.handover.lock() else {
        return;
    };
    let found = state
        .with_store(|s| -> Result<_, StoreError> {
            if s.transfer_in_use(client_id, &d.client_ref, Some(d.id))? {
                return Ok(None);
            }
            Ok(s.download_client(client_id)?
                .map(|c| (s.client_secret(client_id), c)))
        })
        .ok()
        .and_then(Result::ok)
        .flatten();
    let Some((Ok(secret), client)) = found else {
        return;
    };
    if let Err(e) = downloads::client_remove(state, &client, &secret, &d.client_ref, true) {
        let _ = symaira_core_log::default_logger().warn(format!(
            "download {}: removing from {} failed: {e}",
            d.id, client.name
        ));
    }
}

/// A file to import and, for series, its season and episode.
type Picked = (PathBuf, Option<(u32, u32)>);

/// Video files of a download: a movie is its largest file, a series every file whose name
/// says which episode it is. Samples are skipped. When no file name says it, a download name
/// with exactly one episode decides for the largest file (`release`): obfuscated posts name
/// their video `a1b2c3.mkv` while the NZB name still says `S02E06` (#92).
pub(crate) fn pick_files(
    source: &Path,
    kind: LibraryKind,
    release: &str,
) -> std::io::Result<Vec<Picked>> {
    let meta = std::fs::metadata(source)?;
    let (root, found): (PathBuf, Vec<Found>) = if meta.is_dir() {
        (
            source.to_path_buf(),
            library::walk(source, library::VIDEO_EXTENSIONS)?,
        )
    } else {
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let is_video = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| library::VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
        let parent = source.parent().unwrap_or(Path::new("/")).to_path_buf();
        let found = if is_video {
            vec![Found {
                rel_path: name,
                size: meta.len() as i64,
                mtime: 0,
            }]
        } else {
            Vec::new()
        };
        (parent, found)
    };
    let found: Vec<Found> = found
        .into_iter()
        .filter(|f| {
            let file = f.rel_path.rsplit('/').next().unwrap_or(&f.rel_path);
            !file.to_ascii_lowercase().contains("sample")
        })
        .collect();
    Ok(match kind {
        LibraryKind::Movie => found
            .into_iter()
            .max_by_key(|f| f.size)
            .map(|f| (root.join(&f.rel_path), None))
            .into_iter()
            .collect(),
        LibraryKind::Series => {
            let mut picked: Vec<Picked> = found
                .iter()
                .filter_map(|f| {
                    matching::parse_episode(&f.rel_path).map(|e| (root.join(&f.rel_path), Some(e)))
                })
                .collect();
            if picked.is_empty() {
                let parsed = symmedia_domain::release::parse(release);
                if let (Some(season), 1) = (parsed.season, parsed.episodes.len())
                    && let Some(f) = found.iter().max_by_key(|f| f.size)
                {
                    picked.push((root.join(&f.rel_path), Some((season, parsed.episodes[0]))));
                }
            }
            picked
        }
        // ponytail: book wishes come with Stufe 2 phase 6.
        LibraryKind::Book | LibraryKind::Audiobook => Vec::new(),
    })
}

/// The episode number of a download for a whole series that counts its episodes through
/// without seasons (`Name.-.E41.-.Title`); `None` for anything else.
fn absolute_episode(wish: &Wish, release: &str) -> Option<u32> {
    if wish.kind != LibraryKind::Series || wish.scope.is_some() || wish.replacement.is_some() {
        return None;
    }
    let parsed = symmedia_domain::release::parse(release);
    match (parsed.season, &parsed.episodes[..]) {
        (None, [number]) if *number > 0 => Some(*number),
        _ => None,
    }
}

/// Season and episode of the `number`th regular episode of a title (specials, season 0, left
/// out), in the order of the catalog.
pub(crate) fn episode_by_absolute(
    s: &Store,
    title_id: i64,
    number: u32,
) -> Result<Option<(u32, u32)>, StoreError> {
    Ok(s.conn()
        .query_row(
            "SELECT season, number FROM episode WHERE title_id = ?1 AND season > 0
             ORDER BY season, number LIMIT 1 OFFSET ?2",
            params![title_id, i64::from(number) - 1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Characters no file system of the household accepts become spaces. Shared with adding a book
/// from the app (D91).
pub(crate) fn clean(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if "/\\:*?\"<>|".contains(c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches(|c| c == '.' || c == ' ').to_owned();
    if s.is_empty() { "Unbenannt".into() } else { s }
}

/// `Name (Year)/Name (Year).mkv` or `Name/Staffel 01/Name - S01E02.mkv`.
fn target_rel(wish: &Wish, episode: Option<(u32, u32)>, source: &Path) -> String {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mkv")
        .to_ascii_lowercase();
    let name = clean(&wish.name);
    match (wish.kind, episode) {
        (LibraryKind::Series, Some((season, number))) => {
            format!("{name}/Staffel {season:02}/{name} - S{season:02}E{number:02}.{ext}")
        }
        _ => {
            let full = match wish.year {
                Some(y) => format!("{name} ({y})"),
                None => name,
            };
            format!("{full}/{full}.{ext}")
        }
    }
}

fn ensure_title(state: &AppState, wish: &Wish) -> Result<i64, String> {
    let language = state
        .with_store(|s| s.language())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| "en".into());
    let catalog = Catalog::new(state.metadata(), &language);
    let id = match wish.kind {
        LibraryKind::Movie => wish.wikidata.clone(),
        LibraryKind::Series => wish.tvmaze.map(|t| t.to_string()),
        LibraryKind::Book | LibraryKind::Audiobook => None,
    }
    .ok_or("the wish has no source id")?;
    catalog::import_title(&catalog, state, wish.kind, &id)
        .map_err(|e| format!("metadata: {e}"))?
        .ok_or_else(|| format!("metadata: {id} not found"))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Copies `src` to `part` and reads the copy back: the SHA-256 of what was read from the source
/// must equal that of the copy on disk. On any failure the part file is removed and the
/// source is untouched. `after_copy` lets tests damage the copy.
fn copy_verified(src: &Path, part: &Path, after_copy: &dyn Fn(&Path)) -> Result<String, String> {
    let copy = || -> std::io::Result<String> {
        let mut input = std::fs::File::open(src)?;
        let _ = std::fs::remove_file(part);
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(part)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            output.write_all(&buf[..n])?;
        }
        output.sync_all()?;
        Ok(hex::encode(h.finalize()))
    };
    let result = copy()
        .map_err(|e| format!("copy failed: {e}"))
        .and_then(|expected| {
            after_copy(part);
            let got = sha256_file(part).map_err(|e| format!("reading the copy failed: {e}"))?;
            if got == expected {
                Ok(expected)
            } else {
                Err(format!("checksum mismatch: source {expected}, copy {got}"))
            }
        });
    if result.is_err() {
        let _ = std::fs::remove_file(part);
    }
    result
}

/// Renames `src` to `part` when it may move and stays on the volume, else copies and verifies
/// it. `true` when it was moved.
fn stage(
    src: &Path,
    dir: &Path,
    part: &Path,
    may_move: bool,
    after_copy: &dyn Fn(&Path),
) -> Result<bool, String> {
    let same_volume = std::fs::metadata(src)
        .and_then(|a| std::fs::metadata(dir).map(|b| a.dev() == b.dev()))
        .unwrap_or(false);
    // Two bind mounts of one file system share `st_dev`, but rename(2) refuses to cross mount
    // points (EXDEV, see its man page), as with Docker volumes for downloads and media: copy.
    let moved = may_move
        && same_volume
        && match std::fs::rename(src, part) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => false,
            Err(e) => return Err(format!("rename failed: {e}")),
        };
    if !moved {
        copy_verified(src, part, after_copy)?;
    }
    Ok(moved)
}

/// The new file on the destination volume, under a hidden name: a second name for a finished
/// Usenet download, which nobody writes to any more, or else a verified copy. Made outside the
/// database lock; publish the file and attach it to the catalog under that lock before a
/// replacement may trash the original.
struct StagedAddition {
    root: PathBuf,
    target: PathBuf,
    part: PathBuf,
    /// Of a copy.
    digest: Option<String>,
}

impl Drop for StagedAddition {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

impl StagedAddition {
    fn new(library: &Library, rel: &str, source: &Path, may_link: bool) -> Result<Self, String> {
        use std::path::Component;
        let io = |e: std::io::Error| e.to_string();
        let root = Path::new(&library.path).canonicalize().map_err(io)?;
        let path = Path::new(rel);
        let mut dir = root.clone();
        for component in path.parent().ok_or("target has no folder")?.components() {
            let Component::Normal(name) = component else {
                return Err("invalid target folder".into());
            };
            dir.push(name);
            match std::fs::create_dir(&dir) {
                Ok(()) => (),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        && dir.symlink_metadata().is_ok_and(|m| m.is_dir()) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let name = path.file_name().ok_or("target has no name")?;
        let token = auth::new_token().map_err(|e| e.to_string())?;
        let part = dir.join(format!(".symmedia-{token}{PART_SUFFIX}"));
        // Copying 50 GB keeps a hard disk busy for half an hour, and films on it jump half as fast.
        // A symbolic link is copied: a second name for it would point nowhere tomorrow.
        let plain = source.symlink_metadata().is_ok_and(|m| m.is_file());
        let link = || {
            std::fs::hard_link(source, &part).and_then(|()| std::fs::File::open(&part)?.sync_all())
        };
        let linked = may_link && plain && link().is_ok();
        let digest = (!linked)
            .then(|| copy_verified(source, &part, &|_| {}))
            .transpose()?;
        Ok(Self {
            root,
            target: dir.join(name),
            part,
            digest,
        })
    }

    fn publish(
        &self,
        s: &Store,
        library: &Library,
        title_id: i64,
        episode_id: Option<i64>,
        rel: &str,
        probe: &Probe,
    ) -> Result<i64, String> {
        let dir = self.target.parent().ok_or("target has no folder")?;
        if s.library(library.id, &Libraries::All)
            .map_err(|e| e.to_string())?
            .is_none_or(|l| l.path != library.path)
            || dir.canonicalize().ok().as_deref() != Some(dir)
        {
            return Err("destination library changed during import".into());
        }
        let bound: bool = s
            .conn()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM media_file WHERE library_id = ?1 AND rel_path = ?2
             AND title_id IS NOT NULL AND NOT (title_id = ?3 AND episode_id IS ?4))",
                params![library.id, rel, title_id, episode_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if bound {
            return Err("target belongs to a different title or episode".into());
        }
        match std::fs::hard_link(&self.part, &self.target) {
            Ok(()) => (),
            // A previous attempt may have published exactly these bytes before recording them.
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && self.target.symlink_metadata().is_ok_and(|m| m.is_file())
                    && match &self.digest {
                        Some(digest) => sha256_file(&self.target).is_ok_and(|d| d == *digest),
                        None => stamp(&self.target) == stamp(&self.part),
                    } => {}
            Err(e) => return Err(format!("could not publish without overwriting a file: {e}")),
        }
        let io = |e: std::io::Error| e.to_string();
        std::fs::File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(io)?;
        let meta = self.target.metadata().map_err(io)?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let write = || -> Result<i64, StoreError> {
            let tx = s.conn().unchecked_transaction()?;
            let id = s.record_file(library.id, rel, meta.len() as i64, mtime, probe)?;
            s.assign_file(id, title_id, episode_id, "import")?;
            tx.commit()?;
            Ok(id)
        };
        write().map_err(|e| e.to_string())
    }
}

/// Moves or copies one checked file into the library, replaces older files of the same title
/// or episode through the trash, and records it in the catalog.
#[allow(clippy::too_many_arguments)]
fn place(
    state: &AppState,
    library: &Library,
    title_id: i64,
    rel: &str,
    src: &Path,
    probe: &Probe,
    may_move: bool,
    release: &str,
    after_copy: &dyn Fn(&Path),
) -> Result<Placed, String> {
    let root = PathBuf::from(&library.path);
    let target = root.join(rel);
    let dir = target.parent().ok_or("target has no folder")?.to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("target has no name")?;
    // Hidden, so a scan running meanwhile does not pick it up.
    let part = dir.join(format!(".{file_name}{PART_SUFFIX}"));
    let moved = stage(src, &dir, &part, may_move, after_copy)?;
    let undo = |why: String| -> String {
        if moved {
            let _ = std::fs::rename(&part, src);
        } else {
            let _ = std::fs::remove_file(&part);
        }
        why
    };

    // Older files: the same title (movie) or episode in this library, and whatever already
    // sits at the target path.
    let episode = matching::parse_episode(rel);
    type Replaced = (Vec<i64>, Vec<library::Place>);
    let (replaced, places) = state
        .with_store(|s| -> Result<Result<Replaced, String>, StoreError> {
            let episode_id = match episode {
                Some((season, number)) => s.episode_id(title_id, season, number)?,
                None => None,
            };
            // The provisional row at the target (D99) is no older file: it is taken over.
            let mut stmt = s.conn().prepare(
                "SELECT id, rel_path FROM media_file WHERE library_id = ?1 AND title_id = ?2
                 AND (?3 IS NULL OR episode_id = ?3) AND (?3 IS NOT NULL OR episode_id IS NULL)
                 AND NOT (stream_download_id IS NOT NULL AND rel_path = ?4)",
            )?;
            let mut old: Vec<(i64, String)> = stmt
                .query_map(params![library.id, title_id, episode_id, rel], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<Result<_, _>>()?;
            if target.exists() && !old.iter().any(|(_, r)| r == rel) {
                old.push((0, rel.to_owned()));
            }
            let mut journal = Vec::new();
            let mut places = Vec::new();
            for (_, old_rel) in &old {
                places.extend(s.places(library.id, old_rel)?);
                let path = root.join(old_rel);
                if !path.exists() {
                    s.remove_file_row(library.id, old_rel)?;
                    continue;
                }
                match retention::trash(
                    s,
                    &root,
                    &path,
                    &format!("replaced by {release}"),
                    Origin {
                        library_id: Some(library.id),
                        title_id: Some(title_id),
                    },
                ) {
                    Ok(id) => {
                        s.remove_file_row(library.id, old_rel)?;
                        journal.push(id);
                    }
                    Err(retention::TrashError::Move { journal, error }) => {
                        return Ok(Err(format!(
                            "the old file could not go to the trash (journal {journal}): {error}"
                        )));
                    }
                    Err(retention::TrashError::Store(e)) => return Err(e),
                }
            }
            Ok(Ok((journal, places)))
        })
        .map_err(|e| undo(store_err(e)))?
        .map_err(|e| undo(e.to_string()))?
        .map_err(undo)?;

    std::fs::rename(&part, &target).map_err(|e| undo(format!("final rename failed: {e}")))?;
    let meta = std::fs::metadata(&target).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let file = Pending {
        id: state
            .with_store(|s| -> Result<i64, StoreError> {
                let id = s.record_file(library.id, rel, meta.len() as i64, mtime, probe)?;
                s.take_over_places(id, &places)?;
                Ok(id)
            })
            .map_err(store_err)?
            .map_err(|e| e.to_string())?,
        rel_path: rel.to_owned(),
    };
    catalog::assign(
        state,
        library.kind,
        Path::new(&library.path),
        title_id,
        &[file],
        "import",
    )?;
    Ok(Placed {
        rel_path: rel.to_owned(),
        moved,
        replaced,
    })
}

/// Book files of a download: the best E-Book (EPUB before PDF, then the largest) or every audio
/// file of an audiobook in name order. Samples are skipped.
fn pick_book_files(source: &Path, format: BookFormat) -> std::io::Result<Vec<PathBuf>> {
    let extensions = match format {
        BookFormat::Ebook => books::EBOOK_EXTENSIONS,
        BookFormat::Audiobook => books::AUDIO_EXTENSIONS,
    };
    let (root, mut found) = if std::fs::metadata(source)?.is_dir() {
        (source.to_path_buf(), library::walk(source, extensions)?)
    } else {
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let found = if books::has_extension(&name, extensions) {
            vec![Found {
                rel_path: name,
                size: std::fs::metadata(source)?.len() as i64,
                mtime: 0,
            }]
        } else {
            Vec::new()
        };
        (
            source.parent().unwrap_or(Path::new("/")).to_path_buf(),
            found,
        )
    };
    found.retain(|f| {
        let file = f.rel_path.rsplit('/').next().unwrap_or(&f.rel_path);
        !file.to_ascii_lowercase().contains("sample")
    });
    Ok(match format {
        BookFormat::Ebook => {
            let epub = found
                .iter()
                .any(|f| books::has_extension(&f.rel_path, &["epub"]));
            found
                .into_iter()
                .filter(|f| !epub || books::has_extension(&f.rel_path, &["epub"]))
                .max_by_key(|f| f.size)
                .map(|f| root.join(f.rel_path))
                .into_iter()
                .collect()
        }
        BookFormat::Audiobook => {
            found.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
            found.into_iter().map(|f| root.join(f.rel_path)).collect()
        }
    })
}

/// `Author/Title/Title.epub`; the files of a multi-file audiobook keep their names.
fn book_rel(wish: &Wish, source: &Path, single: bool) -> String {
    let author = clean(wish.authors.first().map_or("Unbekannt", String::as_str));
    let title = clean(&wish.name);
    let file = if single {
        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .to_ascii_lowercase();
        format!("{title}.{ext}")
    } else {
        clean(
            &source
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_default(),
        )
    };
    format!("{author}/{title}/{file}")
}

/// Moves or copies one file to `rel`; a file already there goes to the trash first (ADR 0004).
/// The catalog learns about it from the scan.
fn place_book_file(
    state: &AppState,
    library: &Library,
    rel: &str,
    src: &Path,
    may_move: bool,
    release: &str,
) -> Result<bool, String> {
    let root = PathBuf::from(&library.path);
    let target = root.join(rel);
    let dir = target.parent().ok_or("target has no folder")?.to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("target has no name")?;
    let part = dir.join(format!(".{file_name}{PART_SUFFIX}"));
    let moved = stage(src, &dir, &part, may_move, &|_| {})?;
    let undo = |why: String| -> String {
        if moved {
            let _ = std::fs::rename(&part, src);
        } else {
            let _ = std::fs::remove_file(&part);
        }
        why
    };
    if target.exists() {
        state
            .with_store(|s| -> Result<Result<(), String>, StoreError> {
                match retention::trash(
                    s,
                    &root,
                    &target,
                    &format!("replaced by {release}"),
                    Origin {
                        library_id: Some(library.id),
                        title_id: None,
                    },
                ) {
                    Ok(_) => {
                        s.remove_file_row(library.id, rel)?;
                        Ok(Ok(()))
                    }
                    Err(retention::TrashError::Move { journal, error }) => Ok(Err(format!(
                        "the old file could not go to the trash (journal {journal}): {error}"
                    ))),
                    Err(retention::TrashError::Store(e)) => Err(e),
                }
            })
            .map_err(|e| undo(store_err(e)))?
            .map_err(|e| undo(e.to_string()))?
            .map_err(undo)?;
    }
    std::fs::rename(&part, &target).map_err(|e| undo(format!("final rename failed: {e}")))?;
    Ok(moved)
}

/// The work of an imported file: it gets the wish's Wikidata id, or joins the work that already
/// has it (the other format of the same book).
fn attach_work(
    state: &AppState,
    library_id: i64,
    rel: &str,
    wish: &Wish,
) -> Result<Option<i64>, String> {
    state
        .with_store(|s| -> Result<Option<i64>, StoreError> {
            let title: Option<i64> = s
                .conn()
                .query_row(
                    "SELECT title_id FROM media_file WHERE library_id = ?1 AND rel_path = ?2",
                    params![library_id, rel],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            let (Some(title), Some(qid)) = (title, wish.wikidata.as_deref()) else {
                return Ok(title);
            };
            let other: Option<i64> = s
                .conn()
                .query_row(
                    "SELECT id FROM title WHERE wikidata_id = ?1 AND id <> ?2",
                    params![qid, title],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(Some(match other {
                Some(other) => {
                    s.merge_titles(title, other)?;
                    other
                }
                None => {
                    s.conn().execute(
                        "UPDATE title SET wikidata_id = ?1 WHERE id = ?2 AND wikidata_id IS NULL",
                        params![qid, title],
                    )?;
                    title
                }
            }))
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())
}

/// Runs a future from blocking code: inside the job worker's runtime or, in tests, a new one.
fn block_on<F: std::future::Future>(f: F) -> Result<F::Output, String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(handle.block_on(f)),
        Err(_) => Ok(tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(f)),
    }
}

/// Imports a book download (Stufe 2 phase 6): check, place under `Author/Title/` in the library
/// of the format's kind, scan and group, attach the work to the wish.
fn run_book(
    state: &AppState,
    download: &Download,
    wish: &Wish,
    format: BookFormat,
) -> Result<Value, String> {
    let kind = book_library_kind(format);
    let library = state
        .with_store(|s| -> Result<_, StoreError> {
            let Some((library_id, _)) = s.rules_for(kind.as_str(), None)? else {
                return Ok(None);
            };
            s.library(library_id, &Libraries::All)
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no {} library to import into", kind.as_str()))?;
    let source = PathBuf::from(
        download
            .local_path
            .as_deref()
            .ok_or("the client reported no path")?,
    );
    let files =
        pick_book_files(&source, format).map_err(|e| format!("{}: {e}", source.display()))?;
    if files.is_empty() {
        return reject(
            state,
            download,
            &[finding(
                "no_book_file",
                &[("path", source.display().to_string())],
            )],
        );
    }
    for path in &files {
        let problem = match format {
            BookFormat::Ebook => {
                let dir = path.parent().unwrap_or(Path::new("/"));
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                match books::read_ebook(dir, name) {
                    Err(e) => Some(finding("unreadable", &[("error", e)])),
                    Ok((_, meta)) if meta.drm => Some(finding("drm_protected", &[])),
                    Ok(_) => None,
                }
            }
            BookFormat::Audiobook => match probe::run(state.ffprobe(), path) {
                Err(e) => Some(finding("unreadable", &[("error", e.to_string())])),
                Ok(p) if !p.streams.iter().any(|s| s.kind == StreamKind::Audio) => {
                    Some(finding("no_audio", &[("path", path.display().to_string())]))
                }
                Ok(_) => None,
            },
        };
        if let Some(f) = problem {
            return reject(state, download, &[f]);
        }
    }
    let may_move = download.protocol == "usenet";
    let single = files.len() == 1;
    let mut placed = Vec::new();
    for path in &files {
        let rel = book_rel(wish, path, single);
        let moved = place_book_file(state, &library, &rel, path, may_move, &download.name)?;
        placed.push(Placed {
            rel_path: rel,
            moved,
            replaced: Vec::new(),
        });
    }
    // The scan reads the files and groups the work; matching asks the open sources.
    block_on(library::scan(
        state,
        &library,
        state.ffprobe().to_path_buf(),
    ))?
    .map_err(store_err)?;
    let report = crate::catalog_api::run_match(state, library.id, kind, false);
    if let Some(e) = report.error {
        let _ = symaira_core_log::default_logger().warn(format!(
            "download {}: matching after import stopped: {e}",
            download.id
        ));
    }
    let title_id = attach_work(state, library.id, &placed[0].rel_path, wish)?;
    let imported_path = Path::new(&library.path)
        .join(&placed[0].rel_path)
        .display()
        .to_string();
    state
        .with_store(|s| -> Result<(), StoreError> {
            let now = auth::now();
            s.conn().execute(
                "UPDATE download SET state = 'imported', imported_path = ?2, error = NULL,
                 updated_at = ?3 WHERE id = ?1",
                params![download.id, imported_path, now],
            )?;
            s.conn().execute(
                "UPDATE wanted SET state = 'available', title_id = ?2, updated_at = ?3 WHERE id = ?1",
                params![wish.id, title_id, now],
            )?;
            Ok(())
        })
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    if may_move {
        tidy_client(state, download);
    }
    let _ = symaira_core_log::default_logger().info(format!(
        "download {}: imported {} book file(s) into {}",
        download.id,
        placed.len(),
        library.name
    ));
    crate::status::emit(
        state,
        "import",
        json!({ "download_id": download.id, "state": "imported", "title_id": title_id, "files": placed.len() }),
    );
    crate::usenet_stream::sweep(state);
    Ok(json!({ "imported": placed, "title_id": title_id }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4K is also the cut picture of a real UHD encode; 1080p stays what it was.
    #[test]
    fn a_cropped_picture_still_has_its_resolution() {
        let probe = |width: u32, height: u32| Probe {
            container: None,
            duration: None,
            streams: vec![
                serde_json::from_value(serde_json::json!({
                    "index": 0, "kind": "video", "codec": "hevc",
                    "width": width, "height": height, "default": true,
                }))
                .unwrap(),
            ],
            tags: Default::default(),
            chapters: Vec::new(),
        };
        for (width, height, expected, matches) in [
            (3840, 2160, 2160, true),
            (3832, 1600, 2160, true),
            (3500, 1460, 2160, true),
            (2880, 2160, 2160, true),
            (2600, 1900, 2160, true),
            (3440, 1440, 2160, false),
            (1920, 1080, 2160, false),
            (7680, 4320, 2160, false),
            (1920, 804, 1080, true),
            (1440, 1080, 1080, true),
            (1280, 720, 1080, false),
            (3832, 1600, 1080, false),
            (1280, 536, 720, true),
            (960, 720, 720, true),
            (720, 576, 720, false),
        ] {
            assert_eq!(
                matches_quality(&probe(width, height), expected),
                matches,
                "{width}x{height} as {expected}"
            );
        }
    }

    #[test]
    fn names_follow_the_library_layout() {
        let movie = Wish {
            id: 1,
            kind: LibraryKind::Movie,
            name: "Alien: Romulus".into(),
            year: Some(2024),
            wikidata: Some("Q1".into()),
            tvmaze: None,
            title_id: None,
            format: None,
            authors: Vec::new(),
            quality_height: None,
            scope: None,
            replacement: None,
            quality_rule: false,
        };
        assert_eq!(
            target_rel(&movie, None, Path::new("/dl/x/Alien.Romulus.2024.MKV")),
            "Alien Romulus (2024)/Alien Romulus (2024).mkv"
        );
        let series = Wish {
            kind: LibraryKind::Series,
            name: "Tatort".into(),
            year: None,
            ..movie
        };
        assert_eq!(
            target_rel(&series, Some((2024, 7)), Path::new("a.mp4")),
            "Tatort/Staffel 2024/Tatort - S2024E07.mp4"
        );
        assert_eq!(clean(" ..a/b?. "), "a b");
        assert_eq!(clean("..."), "Unbenannt");
    }

    #[test]
    fn a_damaged_copy_is_removed_and_the_source_stays() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.mkv");
        std::fs::write(&src, vec![7u8; 3 << 20]).unwrap();
        let part = dir.path().join(".dst.mkv.symmedia-part");
        let err = copy_verified(&src, &part, &|p| {
            let mut f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
            f.write_all(b"X").unwrap();
        })
        .unwrap_err();
        assert!(err.starts_with("checksum mismatch"), "{err}");
        assert!(!part.exists());
        assert_eq!(std::fs::read(&src).unwrap().len(), 3 << 20);
        let ok = copy_verified(&src, &part, &|_| {}).unwrap();
        assert_eq!(ok, sha256_file(&src).unwrap());
        assert!(src.exists() && part.exists());
    }

    /// A Usenet download gets a second name, a torrent goes on seeding from a file of its own, and
    /// what is only a symbolic link is copied: all three outlive the download.
    #[test]
    fn a_staged_file_outlives_its_download() {
        let env = env();
        let library = env.state.with_store(|s| s.library(1, &Libraries::All));
        let library = library.unwrap().unwrap().unwrap();
        let film = env.downloads.join("film.mkv");
        std::fs::write(&film, b"film").unwrap();
        let link = env.downloads.join("link.mkv");
        std::os::unix::fs::symlink(&film, &link).unwrap();
        let staged = [(&film, true), (&film, false), (&link, true)]
            .map(|(source, may_link)| StagedAddition::new(&library, "a/b.mkv", source, may_link));
        let staged = staged.map(Result::unwrap);
        let same = staged.each_ref().map(|s| stamp(&s.part) == stamp(&film));
        assert_eq!(same, [true, false, false]);
        std::fs::remove_file(&film).unwrap();
        for file in &staged {
            assert_eq!(std::fs::read(&file.part).unwrap(), b"film");
        }
    }

    #[test]
    fn movies_take_the_largest_file_and_skip_samples() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("Film.2020.1080p");
        std::fs::create_dir_all(d.join("Sample")).unwrap();
        std::fs::write(d.join("film.mkv"), vec![0u8; 100]).unwrap();
        std::fs::write(d.join("film-sample.mkv"), vec![0u8; 500]).unwrap();
        std::fs::write(d.join("Sample/x.mkv"), vec![0u8; 50]).unwrap();
        std::fs::write(d.join("film.nfo"), b"x").unwrap();
        let picked = pick_files(&d, LibraryKind::Movie, "Film.2020.1080p").unwrap();
        assert_eq!(picked, vec![(d.join("film.mkv"), None)]);
        let s = dir.path().join("Serie.S01");
        std::fs::create_dir_all(&s).unwrap();
        std::fs::write(s.join("Serie.S01E01.mkv"), b"1").unwrap();
        std::fs::write(s.join("Serie.S01E02.mkv"), b"2").unwrap();
        std::fs::write(s.join("extras.mkv"), b"3").unwrap();
        let mut eps: Vec<_> = pick_files(&s, LibraryKind::Series, "Serie.S01")
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        eps.sort();
        assert_eq!(eps, vec![Some((1, 1)), Some((1, 2))]);
        let single = d.join("film.mkv");
        assert_eq!(
            pick_files(&single, LibraryKind::Movie, "Film.2020.1080p").unwrap(),
            vec![(single.clone(), None)]
        );
    }

    /// An obfuscated post names its video `a1b2c3.mkv`; the release name still says which
    /// episode it is (#92).
    #[test]
    fn an_obfuscated_file_takes_the_episode_from_the_release_name() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("d4e5f6");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a1b2c3.mkv"), vec![0u8; 900]).unwrap();
        std::fs::write(d.join("b2c3d4.mkv"), b"sample bytes").unwrap();
        std::fs::write(d.join("c3d4e5.nfo"), b"nfo").unwrap();
        let release = "Dexter.Resurrection.2025.S02E06.German.DL.1080p.WEB.h264-OBF";
        assert_eq!(
            pick_files(&d, LibraryKind::Series, release).unwrap(),
            vec![(d.join("a1b2c3.mkv"), Some((2, 6)))]
        );
        // A season pack says no single episode: nothing to fall back to.
        assert!(
            pick_files(
                &d,
                LibraryKind::Series,
                "Dexter.Resurrection.2025.S02.German.DL"
            )
            .unwrap()
            .is_empty()
        );
        // A name that parses keeps its own episode.
        std::fs::write(d.join("Show.S03E04.mkv"), b"own").unwrap();
        assert_eq!(
            pick_files(&d, LibraryKind::Series, release).unwrap(),
            vec![(d.join("Show.S03E04.mkv"), Some((3, 4)))]
        );
    }

    #[test]
    fn a_rejection_names_what_the_folder_held() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a1b2c3"), b"rar bytes").unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/d4e5f6.par2"), b"par2").unwrap();
        let listed = listing(dir.path());
        assert!(listed.contains("a1b2c3 (9 bytes)"), "{listed}");
        assert!(listed.contains("sub/d4e5f6.par2 (4 bytes)"), "{listed}");
    }

    use crate::server::testing::fake_ffprobe;
    use crate::store::Store;

    struct Env {
        _dir: tempfile::TempDir,
        root: PathBuf,
        downloads: PathBuf,
        state: AppState,
    }

    /// A movie library requiring German, a wish with its title already in the catalog, and the
    /// real ffprobe fixture (H.264 320x180, audio `ger` and `eng`). The resolution floor is
    /// lowered because the fixture is tiny.
    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Filme");
        let downloads = dir.path().join("downloads");
        let data = dir.path().join("data");
        for d in [&root, &downloads, &data] {
            std::fs::create_dir_all(d).unwrap();
        }
        let tools = dir.path().join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let state = AppState::new(Store::open(&data).unwrap())
            .with_ffprobe(fake_ffprobe(&tools))
            .with_metadata(std::sync::Arc::new(crate::metadata::Offline));
        state
            .with_store(|s| {
                s.create_library("Filme", LibraryKind::Movie, root.to_str().unwrap(), &["ger".into()], &[])
                    .unwrap()
                    .unwrap();
                s.conn()
                    .execute_batch(
                        "UPDATE quality_profile SET min_height = 0;
                         INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at)
                             VALUES (1, 'movie', 'Big Buck Bunny', 2008, 'Q36778', 0, 0);
                         INSERT INTO wanted (id, kind, name, year, wikidata_id, state, title_id, created_at, updated_at)
                             VALUES (1, 'movie', 'Big Buck Bunny', 2008, 'Q36778', 'downloading', 1, 0, 0);",
                    )
                    .unwrap();
            })
            .unwrap();
        Env {
            _dir: dir,
            root,
            downloads,
            state,
        }
    }

    /// A completed download of `name` with one file holding `content`.
    fn completed(env: &Env, name: &str, protocol: &str, content: &[u8]) -> (i64, PathBuf) {
        let folder = env.downloads.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("{name}.mkv"));
        std::fs::write(&file, content).unwrap();
        let id = env
            .state
            .with_store(|s| {
                s.conn()
                    .execute(
                        "INSERT INTO download (wanted_id, client_ref, name, protocol, state, local_path,
                         created_at, updated_at) VALUES (1, 'x', ?1, ?2, 'completed', ?3, 0, 0)",
                        params![name, protocol, folder.to_str().unwrap()],
                    )
                    .unwrap();
                s.conn().last_insert_rowid()
            })
            .unwrap();
        (id, file)
    }

    fn q<T: rusqlite::types::FromSql>(env: &Env, sql: &str) -> T {
        env.state
            .with_store(|s| s.conn().query_row(sql, [], |r| r.get(0)).unwrap())
            .unwrap()
    }

    /// Issue #10: a whole series whose release counts its episodes through without seasons;
    /// E03 is the third regular episode (S02E01), E09 does not exist.
    #[test]
    fn an_episode_counted_through_lands_in_its_season() {
        let env = env();
        env.state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "UPDATE library SET kind = 'series';
             UPDATE title SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
             UPDATE wanted SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
             INSERT INTO episode (id, title_id, season, number)
                 VALUES (1,1,0,1),(2,1,1,1),(3,1,1,2),(4,1,2,1),(5,1,2,2);",
                    )
                    .unwrap()
            })
            .unwrap();
        let (missing, _) = completed(&env, "Serie.-.E09.-.Wo.ist.der.Schatz", "torrent", b"ninth");
        assert_eq!(
            run(&env.state, missing).unwrap()["rejected"][0]["rule"],
            "episode_mismatch"
        );
        let (id, _) = completed(
            &env,
            "Serie.-.E03.-.Die.Nacht.der.Entscheidung",
            "torrent",
            b"third",
        );
        let out = run(&env.state, id).unwrap();
        assert!(out["rejected"].is_null(), "{out}");
        assert!(
            env.root
                .join("Serie/Staffel 02/Serie - S02E01.mkv")
                .is_file(),
            "{out}"
        );
    }

    #[test]
    fn scoped_series_import_rejects_incomplete_packs_and_preserves_other_episodes() {
        let env = env();
        env.state.with_store(|s| s.conn().execute_batch(
            "UPDATE library SET kind = 'series';
             INSERT INTO library (id, name, kind, path, created_at)
                 VALUES (2, 'Other library', 'series', '/other-series', 0);
             UPDATE title SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
             UPDATE wanted SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7,
                 scope = '{\"season\":1,\"episode\":null,\"episodes\":[1,2,3],\"library_id\":1}';
             INSERT INTO episode (id, title_id, season, number) VALUES (1,1,1,1),(2,1,1,2),(3,1,1,3),(4,1,2,1);
             INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, episode_id)
                 VALUES (1,'Serie/Staffel 01/Serie - S01E01.mkv',8,0,0,1,1),
                        (2,'Existing episode 2.mkv',8,0,0,1,2);"
        ).unwrap()).unwrap();
        let old = env.root.join("Serie/Staffel 01/Serie - S01E01.mkv");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, b"original").unwrap();
        let (pack, source) = completed(
            &env,
            "Serie.S01.German.720p.WEB.h264-A",
            "torrent",
            b"ignored",
        );
        let folder = source.parent().unwrap();
        for (file, bytes) in [
            ("Serie.S01E01.mkv", b"duplicate".as_slice()),
            ("Serie.S01E02.mkv", b"second"),
            ("Serie.S02E01.mkv", b"foreign"),
        ] {
            std::fs::write(folder.join(file), bytes).unwrap();
        }
        let rejected = run(&env.state, pack).unwrap();
        assert_eq!(rejected["rejected"][0]["rule"], "episode_mismatch");
        assert_eq!(q::<i64>(&env, "SELECT COUNT(*) FROM media_file"), 2);
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "monitored");
        let (single, _) = completed(
            &env,
            "Serie.S01E02.German.720p.WEB.h264-B",
            "torrent",
            b"second",
        );
        assert!(run(&env.state, single).unwrap()["rejected"].is_null());
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "monitored");
        let (pack, source) = completed(
            &env,
            "Serie.S01.German.720p.WEB.h264-C",
            "torrent",
            b"ignored",
        );
        for (file, bytes) in [
            ("Serie.S01E01.mkv", b"duplicate".as_slice()),
            ("Serie.S01E03.mkv", b"third"),
            ("Serie.S02E01.mkv", b"foreign"),
        ] {
            std::fs::write(source.parent().unwrap().join(file), bytes).unwrap();
        }
        assert!(run(&env.state, pack).unwrap()["rejected"].is_null());
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "available");
        assert_eq!(
            q::<i64>(
                &env,
                "SELECT COUNT(*) FROM media_file WHERE library_id = 1 AND episode_id IN (1,2,3)"
            ),
            3
        );
        assert_eq!(
            q::<i64>(&env, "SELECT COUNT(*) FROM media_file WHERE episode_id = 4"),
            0
        );
        assert_eq!(std::fs::read(&old).unwrap(), b"original");
        assert_eq!(q::<i64>(&env, "SELECT COUNT(*) FROM journal"), 0);
    }

    #[test]
    fn whole_series_wish_stays_monitored_while_an_aired_episode_is_missing() {
        let env = env();
        env.state
            .with_store(|s| {
                s.conn().execute_batch(
                    "UPDATE library SET kind = 'series';
                     UPDATE title SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
                     UPDATE wanted SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
                     INSERT INTO episode (id, title_id, season, number, airdate)
                         VALUES (1,1,1,1,'2024-10-31'), (2,1,2,1,'2026-11-01'), (3,1,3,1,'2999-01-01');",
                )
            })
            .unwrap()
            .unwrap();
        let (second, _) = completed(&env, "Serie.S02E01.German.720p.WEB.h264-A", "usenet", b"s2");
        assert!(run(&env.state, second).unwrap()["rejected"].is_null());
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "monitored");
        // Season 3 has not aired: it keeps nothing open.
        let (first, _) = completed(&env, "Serie.S01E01.German.720p.WEB.h264-B", "usenet", b"s1");
        assert!(run(&env.state, first).unwrap()["rejected"].is_null());
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "available");
    }

    /// A scoped episode whose files carry obfuscated names imports through the download
    /// name, without a new search and without a rejection (#92).
    #[test]
    fn an_obfuscated_download_imports_through_its_release_name() {
        let env = env();
        env.state
            .with_store(|s| {
                s.conn().execute_batch(
                    "UPDATE library SET kind = 'series';
                     UPDATE title SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
                     UPDATE wanted SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7,
                         scope = '{\"season\":2,\"episode\":6,\"episodes\":[6],\"library_id\":1}';
                     INSERT INTO episode (id, title_id, season, number) VALUES (6, 1, 2, 6);",
                )
            })
            .unwrap()
            .unwrap();
        let (id, mkv) = completed(
            &env,
            "Dexter.Resurrection.2025.S02E06.German.DL.1080p.WEB.h264-OBF",
            "usenet",
            b"episode",
        );
        // The post named its video `a1b2c3.mkv`; only the download name says which episode.
        std::fs::remove_file(&mkv).unwrap();
        std::fs::write(mkv.parent().unwrap().join("a1b2c3.mkv"), b"episode").unwrap();
        let out = run(&env.state, id).unwrap();
        assert_eq!(out["rejected"], Value::Null, "{out}");
        assert_eq!(
            q::<String>(&env, "SELECT rel_path FROM media_file"),
            "Serie/Staffel 02/Serie - S02E06.mkv"
        );
        assert_eq!(
            std::fs::read(env.root.join("Serie/Staffel 02/Serie - S02E06.mkv")).unwrap(),
            b"episode"
        );
        assert_eq!(q::<String>(&env, "SELECT state FROM download"), "imported");
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "available");
    }

    const TARGET: &str = "Big Buck Bunny (2008)/Big Buck Bunny (2008).mkv";

    #[test]
    fn replacement_finishes_after_an_interrupted_trash_move() {
        replacement_recovers_interrupted_move(None);
        replacement_recovers_interrupted_move(Some("planned"));
        replacement_recovers_interrupted_move(Some("done"));
    }

    fn replacement_recovers_interrupted_move(legacy_state: Option<&str>) {
        let env = env();
        let mut metadata: Value =
            serde_json::from_str(include_str!("../tests/fixtures/ffprobe_sample_mkv.json"))
                .unwrap();
        metadata["streams"][0]["width"] = json!(1280);
        metadata["streams"][0]["height"] = json!(720);
        let fixture = env.downloads.join("ffprobe.json");
        std::fs::write(&fixture, metadata.to_string()).unwrap();
        std::fs::write(
            env.state.ffprobe(),
            format!("#!/bin/sh\ncat '{}'\n", fixture.display()),
        )
        .unwrap();
        let (first, _) = completed(&env, "old-release", "torrent", b"original");
        run(&env.state, first).unwrap();
        let (second, source) = completed(&env, "replacement-release", "torrent", b"new edition");
        let probe = probe::run(env.state.ffprobe(), &source).unwrap();
        let new_rel = "Big Buck Bunny (2008)/Big Buck Bunny (2008) [720p symmedia-2].mkv";
        let journal =
            env.state
                .with_store(|s| {
                    let old = s.replacement_file(1, 1).unwrap().unwrap();
                    let library = s.library(1, &Libraries::All).unwrap().unwrap();
                    s.conn()
                        .execute(
                            "INSERT INTO command (id, kind, payload, reason, state, created_at)
                 VALUES (1, 'wanted', '{\"quality_height\":720}', '', 'executed', 0)",
                            [],
                        )
                        .unwrap();
                    s.conn().execute(
                "UPDATE wanted SET state = 'downloading', replacement = ?1, command_id = 1",
                [serde_json::to_string(&old.identity).unwrap()],
            ).unwrap();
                    StagedAddition::new(&library, new_rel, &source, false)
                        .unwrap()
                        .publish(s, &library, 1, None, new_rel, &probe)
                        .unwrap();
                    let reason = if legacy_state.is_some() {
                        format!("quality replacement (download {second})")
                    } else {
                        format!("quality replacement (download {second}, file 1)")
                    };
                    let journal = retention::trash(
                        s,
                        &old.root,
                        &old.root.join(&old.rel),
                        &reason,
                        Origin {
                            library_id: Some(1),
                            title_id: Some(1),
                        },
                    )
                    .unwrap();
                    s.conn()
                        .execute(
                            "UPDATE journal SET state = ?2 WHERE id = ?1",
                            params![journal, legacy_state.unwrap_or("planned")],
                        )
                        .unwrap();
                    if legacy_state.is_some() {
                        s.conn()
                            .execute("DELETE FROM trash_item WHERE journal_id = ?1", [journal])
                            .unwrap();
                    }
                    if legacy_state == Some("done") {
                        std::fs::write(env.root.join("unrelated.mkv"), b"unrelated").unwrap();
                        s.conn()
                            .execute(
                                "UPDATE media_file SET rel_path = 'unrelated.mkv' WHERE id = 1",
                                [],
                            )
                            .unwrap();
                    }
                    assert!(s.trash_items(None).unwrap().is_empty());
                    journal
                })
                .unwrap();
        let out = run(&env.state, second).unwrap();
        assert_eq!(out["imported"][0]["replaced"], json!([journal]));
        assert_eq!(
            q::<String>(&env, "SELECT state FROM download WHERE id = 2"),
            "imported"
        );
        if legacy_state == Some("done") {
            assert_eq!(
                q::<String>(&env, "SELECT rel_path FROM media_file WHERE id = 1"),
                "unrelated.mkv"
            );
            assert_eq!(
                std::fs::read(env.root.join("unrelated.mkv")).unwrap(),
                b"unrelated"
            );
        } else {
            assert_eq!(q::<i64>(&env, "SELECT COUNT(*) FROM media_file"), 1);
        }
        assert_eq!(
            q::<i64>(
                &env,
                "SELECT COUNT(*) FROM journal WHERE operation = 'trash'"
            ),
            1
        );
        assert_eq!(
            std::fs::read(env.root.join(new_rel)).unwrap(),
            b"new edition"
        );
        let (_, library) = env
            .state
            .with_store(|s| retention::restore(s, journal).unwrap())
            .unwrap();
        assert_eq!(library, Some(1));
        assert_eq!(std::fs::read(env.root.join(TARGET)).unwrap(), b"original");
    }

    #[test]
    fn import_moves_then_an_upgrade_trashes_the_old_file_after_the_new_one_is_in_place() {
        let env = env();
        let (first, src) = completed(
            &env,
            "Big.Buck.Bunny.2008.German.DL.720p.WEB.h264-A",
            "usenet",
            b"v1",
        );
        let out = run(&env.state, first).unwrap();
        assert_eq!(out["imported"][0]["moved"], true, "{out}");
        assert!(!src.exists());
        assert_eq!(std::fs::read(env.root.join(TARGET)).unwrap(), b"v1");
        assert_eq!(
            q::<String>(&env, "SELECT state FROM download WHERE id = 1"),
            "imported"
        );
        assert_eq!(
            q::<String>(&env, "SELECT state FROM wanted WHERE id = 1"),
            "available"
        );
        assert_eq!(
            q::<String>(
                &env,
                "SELECT rel_path FROM media_file WHERE title_id = 1 AND match_state = 'matched'"
            ),
            TARGET
        );

        // A torrent upgrade is copied (it keeps seeding); the old file goes to the trash.
        let (second, src2) = completed(
            &env,
            "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-B",
            "torrent",
            b"v2",
        );
        let out = run(&env.state, second).unwrap();
        assert_eq!(out["imported"][0]["moved"], false, "{out}");
        assert_eq!(
            std::fs::read(&src2).unwrap(),
            b"v2",
            "torrent source stays for seeding"
        );
        assert_eq!(std::fs::read(env.root.join(TARGET)).unwrap(), b"v2");
        let journal: i64 = q(
            &env,
            "SELECT id FROM journal WHERE state = 'done' AND operation = 'trash'",
        );
        let trashed = env
            .root
            .join(retention::TRASH_DIR)
            .join(journal.to_string())
            .join("Big Buck Bunny (2008).mkv");
        assert_eq!(std::fs::read(trashed).unwrap(), b"v1");
        assert_eq!(q::<i64>(&env, "SELECT COUNT(*) FROM media_file"), 1);
        assert_eq!(
            q::<i64>(&env, "SELECT COUNT(*) FROM trash_item WHERE title_id = 1"),
            1
        );
    }

    /// A client can sort what it loads into the library by itself, under the very name it gets
    /// there. That name is the only one.
    #[test]
    fn what_was_loaded_straight_into_the_library_stays_there() {
        let series = "UPDATE library SET kind = 'series';
             UPDATE title SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7;
             UPDATE wanted SET kind = 'series', name = 'Serie', wikidata_id = NULL, tvmaze_id = 7,
                 scope = '{\"season\":1,\"episode\":2,\"episodes\":[2],\"library_id\":1}';
             INSERT INTO episode (id, title_id, season, number) VALUES (2, 1, 1, 2);";
        for (setup, name, rel) in [
            ("", "Big.Buck.Bunny.2008.German.DL.720p.WEB.h264-A", TARGET),
            (
                series,
                "Serie.S01E02.German.720p.WEB.h264-B",
                "Serie/Staffel 01/Serie - S01E02.mkv",
            ),
        ] {
            let env = env();
            let (id, source) = completed(&env, name, "usenet", b"film");
            let film = env.root.join(rel);
            std::fs::create_dir_all(film.parent().unwrap()).unwrap();
            std::fs::rename(&source, &film).unwrap();
            std::fs::hard_link(&film, env.downloads.join("extra.mkv")).unwrap();
            let alias = env.downloads.join("alias");
            std::os::unix::fs::symlink(film.parent().unwrap(), &alias).unwrap();
            assert!(!separate_download(&env.state, &alias));
            assert!(!separate_download(&env.state, &env.root));
            assert!(!separate_download(&env.state, env.root.parent().unwrap()));
            assert!(separate_download(&env.state, &env.downloads));
            // Already moved into the library, or never there: only the folder decides.
            assert!(separate_download(
                &env.state,
                &env.downloads.join("moved.mkv")
            ));
            assert!(!separate_download(&env.state, &env.root.join("gone.mkv")));
            assert!(!separate_download(
                &env.state,
                &env.downloads.join("away/film.mkv")
            ));
            let there = format!("UPDATE download SET local_path = '{}';", film.display());
            env.state
                .with_store(|s| s.conn().execute_batch(&(there + setup)))
                .unwrap()
                .unwrap();
            let out = run(&env.state, id).unwrap();
            assert_eq!(out["imported"][0]["rel_path"], rel, "{out}");
            assert_eq!(std::fs::read(&film).unwrap(), b"film");
            assert_eq!(q::<String>(&env, "SELECT rel_path FROM media_file"), rel);
        }
    }

    /// macOS shows the folder of the users under two names, like two mounts in a container.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_with_two_paths_is_one_folder() {
        let (one, other) = (Path::new("/System/Volumes/Data/Users"), Path::new("/Users"));
        let below = |p: &Path| p.join("Shared");
        assert!(is_inside(one, other) && is_inside(other, one));
        assert!(is_inside(&below(one), other) && !is_inside(other, &below(one)));
        assert!(!is_inside(&below(one), Path::new("/Applications")));
    }

    /// A better version takes the place of the file, not of what people did with the film.
    #[test]
    fn a_better_version_keeps_places_and_watched_marks() {
        let env = env();
        let (first, _) = completed(
            &env,
            "Big.Buck.Bunny.2008.German.DL.720p.WEB.h264-A",
            "usenet",
            b"v1",
        );
        run(&env.state, first).unwrap();
        env.state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                         VALUES (1, 'Daniel', 'owner', 'x', 'active', '{}', 0);
                     INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'A'), (2, 1, 'B');
                     INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                         SELECT 1, id, 2400, 7200, 0, 5 FROM media_file UNION ALL
                         SELECT 2, id, 7200, 7200, 1, 6 FROM media_file;",
                )
            })
            .unwrap()
            .unwrap();
        // The same name, and another one for the third version.
        for (n, name) in [(2, "mkv"), (3, "mp4")] {
            let (id, file) = completed(
                &env,
                &format!("Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-{n}"),
                "torrent",
                format!("v{n}").as_bytes(),
            );
            std::fs::rename(&file, file.with_extension(name)).unwrap();
            let out = run(&env.state, id).unwrap();
            assert!(out["rejected"].is_null(), "{out}");
            assert_eq!(q::<i64>(&env, "SELECT COUNT(*) FROM media_file"), 1);
            assert_eq!(
                q::<String>(
                    &env,
                    "SELECT group_concat(p.profile_id || ' ' || p.position || ' ' || p.watched || ' ' || p.updated_at, ', ')
                     FROM progress p JOIN media_file f ON f.id = p.file_id WHERE f.title_id = 1"
                ),
                "1 2400.0 0 5, 2 7200.0 1 6",
                "{name}"
            );
        }
    }

    #[test]
    fn a_file_without_the_required_language_is_rejected_blocked_and_searched_again() {
        let env = env();
        env.state
            .with_store(|s| {
                s.conn()
                    .execute("UPDATE library SET required_languages = '[\"fre\"]'", [])
                    .unwrap()
            })
            .unwrap();
        let name = "Big.Buck.Bunny.2008.French.1080p.WEB.h264-C";
        let (id, src) = completed(&env, name, "usenet", b"x");
        let out = run(&env.state, id).unwrap();
        assert_eq!(out["rejected"][0]["rule"], "language_missing", "{out}");
        assert_eq!(out["rejected"][0]["values"]["file"], "ger, eng");
        assert!(src.exists(), "a rejected download is not moved");
        assert!(!env.root.join(TARGET).exists());
        assert_eq!(q::<String>(&env, "SELECT state FROM download"), "rejected");
        assert_eq!(q::<String>(&env, "SELECT state FROM wanted"), "monitored");
        let blocked: String = q(&env, "SELECT reason FROM blocklist");
        assert!(
            blocked.contains("language_missing (file ger, eng, missing fre)"),
            "{blocked}"
        );
        assert_eq!(
            q::<i64>(&env, "SELECT COUNT(*) FROM job WHERE kind = 'search'"),
            1
        );
    }

    #[test]
    fn without_a_verified_copy_the_source_and_the_old_file_stay() {
        let env = env();
        let (first, _) = completed(
            &env,
            "Big.Buck.Bunny.2008.German.DL.720p.WEB.h264-A",
            "usenet",
            b"old",
        );
        run(&env.state, first).unwrap();
        let (_, src) = completed(
            &env,
            "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-B",
            "torrent",
            b"new",
        );
        let library = env
            .state
            .with_store(|s| s.library(1, &Libraries::All).unwrap().unwrap())
            .unwrap();
        let probe = probe::run(env.state.ffprobe(), &src).unwrap();
        let err = place(
            &env.state,
            &library,
            1,
            TARGET,
            &src,
            &probe,
            false,
            "B",
            &|p| {
                std::fs::write(p, b"damaged").unwrap();
            },
        )
        .unwrap_err();
        assert!(err.starts_with("checksum mismatch"), "{err}");
        assert_eq!(std::fs::read(&src).unwrap(), b"new");
        assert_eq!(std::fs::read(env.root.join(TARGET)).unwrap(), b"old");
        assert_eq!(q::<i64>(&env, "SELECT COUNT(*) FROM journal"), 0);
        let leftovers: Vec<_> = std::fs::read_dir(env.root.join("Big Buck Bunny (2008)"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }
}
