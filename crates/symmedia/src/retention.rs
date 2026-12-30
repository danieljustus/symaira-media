//! Journal, trash and cleanup (ADR 0004; R05, R23, R38, Q01). The only way a media file leaves
//! its place: journal row first, then a rename into `<root>/.symmedia-trash/<journal id>/` on the
//! same volume (the trash lives per library root, so per volume), then the catalog. A failed
//! rename leaves the journal row `open` and the file where it was; nothing is ever deleted as a
//! fallback. Final deletion is its own job after the trash period; restore puts the file back
//! unless its place is taken. Cleanup rules plan with `symmedia_domain::retention` and run as
//! command `cleanup` (ADR 0003).

use std::path::{Path, PathBuf};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::{Libraries, Permission};
use symmedia_domain::playback::WATCHED_SHARE;
use symmedia_domain::retention::{self as plan, FileFacts, Plan, Rule, Source};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::library::{library_scope, replaced_on_disk};
use crate::remove::ProposedFile;
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const TRASH_DIR: &str = ".symmedia-trash";
/// Days a trashed file stays restorable before final deletion may happen.
pub const TRASH_DAYS: i64 = 7;

#[derive(Debug, thiserror::Error)]
pub enum TrashError {
    #[error("{0}")]
    Store(#[from] StoreError),
    /// The move failed; the journal row stays open and the file untouched.
    #[error("moving to the trash failed (journal {journal}): {error}")]
    Move { journal: i64, error: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct JournalEntry {
    pub id: i64,
    pub operation: String,
    pub source: String,
    pub target: String,
    pub state: String,
    pub reason: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// What a trashed file belonged to, for restore.
#[derive(Clone, Copy, Debug, Default)]
pub struct Origin {
    pub library_id: Option<i64>,
    pub title_id: Option<i64>,
}

impl Store {
    /// The entry for a move out of the trash. An earlier attempt that failed is taken up again,
    /// so a file that cannot be moved has one open entry, however often it is tried.
    fn journal_begin(
        &self,
        op: &str,
        source: &str,
        target: &str,
        reason: &str,
    ) -> Result<i64, StoreError> {
        let open: Option<i64> = self.conn().query_row(
            "SELECT MAX(id) FROM journal WHERE state = 'open' AND operation = ?1 AND source = ?2",
            [op, source],
            |r| r.get(0),
        )?;
        match open {
            Some(id) => Ok(id),
            None => self.journal_insert(op, source, target, reason),
        }
    }

    /// The file left the trash: this entry is done, and what failed before for it is settled.
    fn left_trash(&self, id: i64, trash_path: &str) -> Result<(), StoreError> {
        self.journal_state(id, "done", None)?;
        self.conn().execute(
            "UPDATE journal SET state = 'closed', updated_at = ?2
             WHERE state = 'open' AND operation IN ('restore', 'delete') AND source = ?1",
            params![trash_path, auth::now()],
        )?;
        Ok(())
    }

    fn journal_state(&self, id: i64, state: &str, error: Option<&str>) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE journal SET state = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, state, error, auth::now()],
        )?;
        Ok(())
    }

    pub fn journal(&self, state: Option<&str>) -> Result<Vec<JournalEntry>, StoreError> {
        self.journal_in(&Libraries::All, state)
    }

    /// The journal of these libraries: every move starts below the folder of one, the trash
    /// included.
    pub fn journal_in(
        &self,
        libraries: &Libraries,
        state: Option<&str>,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        let scope = match libraries {
            Libraries::All => String::new(),
            _ => format!(
                " AND EXISTS (SELECT 1 FROM library l WHERE substr(j.source, 1, length(rtrim(l.path, '/')) + 1)
                    = rtrim(l.path, '/') || '/'{})",
                library_scope(libraries, "l.id")
            ),
        };
        let mut stmt = self.conn().prepare(&format!(
            "SELECT id, operation, source, target, state, reason, error, created_at, updated_at
             FROM journal j WHERE (?1 IS NULL OR state = ?1){scope} ORDER BY id DESC LIMIT 500"
        ))?;
        let rows = stmt.query_map([state], |r| {
            Ok(JournalEntry {
                id: r.get(0)?,
                operation: r.get(1)?,
                source: r.get(2)?,
                target: r.get(3)?,
                state: r.get(4)?,
                reason: r.get(5)?,
                error: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Moves `file` (inside `root`) into the trash of `root`. Blocking file IO under the caller's
/// store access; the journal row is committed before the file moves.
pub fn trash(
    store: &Store,
    root: &Path,
    file: &Path,
    reason: &str,
    origin: Origin,
) -> Result<i64, TrashError> {
    let now = auth::now();
    let size = std::fs::metadata(file).map(|m| m.len() as i64).unwrap_or(0);
    let planned = store
        .conn()
        .unchecked_transaction()
        .map_err(StoreError::from)?;
    store
        .conn()
        .execute(
            "INSERT INTO journal (operation, source, target, reason, created_at, updated_at)
         VALUES ('trash', ?1, '', ?2, ?3, ?3)",
            params![file.to_string_lossy(), reason, now],
        )
        .map_err(StoreError::from)?;
    let id = store.conn().last_insert_rowid();
    let name = file
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_owned());
    let target: PathBuf = root.join(TRASH_DIR).join(id.to_string()).join(name);
    store
        .conn()
        .execute(
            "UPDATE journal SET target = ?2 WHERE id = ?1",
            params![id, target.to_string_lossy()],
        )
        .map_err(StoreError::from)?;
    store.conn().execute(
        "INSERT INTO trash_item (journal_id, origin, trash_path, library_id, title_id, size, deletable_after)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, file.to_string_lossy(), target.to_string_lossy(), origin.library_id,
            origin.title_id, size, now + TRASH_DAYS * 86_400],
    ).map_err(StoreError::from)?;
    // Keep the restore metadata even if the process stops right after the rename.
    planned.commit().map_err(StoreError::from)?;
    let moved = target
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::rename(file, &target));
    if let Err(e) = moved {
        let error = e.to_string();
        cancel_trash_plan(store, id, &error)?;
        let _ = symaira_core_log::default_logger()
            .warn(format!("journal {id}: trash failed, file kept: {error}"));
        return Err(TrashError::Move { journal: id, error });
    }
    store.journal_state(id, "done", None)?;
    // Earlier failed attempts for this file are settled now.
    store
        .conn()
        .execute(
            "UPDATE journal SET state = 'closed', updated_at = ?2
             WHERE state = 'open' AND operation = 'trash' AND source = ?1",
            params![file.to_string_lossy(), auth::now()],
        )
        .map_err(StoreError::from)?;
    Ok(id)
}

fn cancel_trash_plan(store: &Store, id: i64, error: &str) -> Result<(), StoreError> {
    let tx = store.conn().unchecked_transaction()?;
    tx.execute("DELETE FROM trash_item WHERE journal_id = ?1", [id])?;
    store.journal_state(id, "open", Some(error))?;
    tx.commit()?;
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct TrashEntry {
    pub journal_id: i64,
    pub origin: String,
    pub trash_path: String,
    pub library_id: Option<i64>,
    pub title_id: Option<i64>,
    pub title: Option<String>,
    pub size: i64,
    pub deletable_after: i64,
    pub state: String,
    pub trashed_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuleRow {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub library_id: Option<i64>,
    #[serde(default = "default_days")]
    pub watched_days: u32,
    #[serde(default = "default_max")]
    pub max_per_run: u32,
    #[serde(default = "default_fresh")]
    pub fresh_hours: u32,
    #[serde(default)]
    pub automatic: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub last_result: Option<Value>,
}

fn default_days() -> u32 {
    Rule::default().watched_days
}
fn default_max() -> u32 {
    Rule::default().max_per_run
}
fn default_fresh() -> u32 {
    Rule::default().fresh_hours
}
fn yes() -> bool {
    true
}

/// Whether an account may handle what belongs to this library (ADR 0011). `None` stands for all
/// libraries, or for one that is gone: that takes an account without a limit.
fn in_scope(libraries: &Libraries, library: Option<i64>) -> bool {
    *libraries == Libraries::All || library.is_some_and(|l| libraries.allows(l))
}

impl RuleRow {
    pub fn rule(&self) -> Rule {
        Rule {
            watched_days: self.watched_days,
            max_per_run: self.max_per_run,
            fresh_hours: self.fresh_hours,
        }
    }
}

const RULE_COLUMNS: &str =
    "id, name, library_id, watched_days, max_per_run, fresh_hours, automatic,
    enabled, last_run_at, last_result";

fn rule_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RuleRow> {
    Ok(RuleRow {
        id: r.get(0)?,
        name: r.get(1)?,
        library_id: r.get(2)?,
        watched_days: r.get(3)?,
        max_per_run: r.get(4)?,
        fresh_hours: r.get(5)?,
        automatic: r.get(6)?,
        enabled: r.get(7)?,
        last_run_at: r.get(8)?,
        last_result: r
            .get::<_, Option<String>>(9)?
            .and_then(|s| serde_json::from_str(&s).ok()),
    })
}

/// What a run did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct RunReport {
    pub trashed: Vec<i64>,
    pub failed: Vec<Value>,
    pub bytes: i64,
}

impl Store {
    pub fn retention_rules(&self) -> Result<Vec<RuleRow>, StoreError> {
        let mut st = self.conn().prepare(&format!(
            "SELECT {RULE_COLUMNS} FROM retention_rule ORDER BY id"
        ))?;
        let rows = st.query_map([], rule_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn retention_rule(&self, id: i64) -> Result<Option<RuleRow>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {RULE_COLUMNS} FROM retention_rule WHERE id = ?1"),
                [id],
                rule_from_row,
            )
            .optional()?)
    }

    /// `Err(())` when the name is taken.
    pub fn save_retention_rule(
        &self,
        id: Option<i64>,
        r: &RuleRow,
    ) -> Result<Result<i64, ()>, StoreError> {
        let taken: bool = self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM retention_rule WHERE name = ?1 AND id IS NOT ?2)",
            params![r.name, id],
            |row| row.get(0),
        )?;
        if taken {
            return Ok(Err(()));
        }
        Ok(Ok(match id {
            Some(id) => {
                self.conn().execute(
                    "UPDATE retention_rule SET name = ?1, library_id = ?2, watched_days = ?3,
                     max_per_run = ?4, fresh_hours = ?5, automatic = ?6, enabled = ?7 WHERE id = ?8",
                    params![r.name, r.library_id, r.watched_days, r.max_per_run, r.fresh_hours, r.automatic, r.enabled, id],
                )?;
                id
            }
            None => {
                self.conn().execute(
                    "INSERT INTO retention_rule (name, library_id, watched_days, max_per_run,
                     fresh_hours, automatic, enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![r.name, r.library_id, r.watched_days, r.max_per_run, r.fresh_hours, r.automatic, r.enabled, auth::now()],
                )?;
                self.conn().last_insert_rowid()
            }
        }))
    }

    pub fn delete_retention_rule(&self, id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .execute("DELETE FROM retention_rule WHERE id = ?1", [id])?
            == 1)
    }

    /// Movie files the rule covers with what decides about them.
    pub fn retention_facts(&self, library_id: Option<i64>) -> Result<Vec<FileFacts>, StoreError> {
        // `watched` stays once it is set: a position before the end is a second viewing.
        let mut st = self.conn().prepare(&format!(
            "SELECT m.id, m.title_id, m.size, t.keep,
                (SELECT MAX(p.updated_at) FROM progress p JOIN media_file pf ON pf.id = p.file_id
                 WHERE pf.title_id = t.id AND p.watched = 1 AND p.updated_at >= m.added_at),
                (SELECT MAX(fw.watched_at) FROM foreign_watched fw
                 JOIN foreign_server fs ON fs.id = fw.server_id AND fs.enabled = 1
                 WHERE t.imdb_id IS NOT NULL AND fw.imdb_id = t.imdb_id
                   AND fw.watched_at >= m.added_at),
                EXISTS (SELECT 1 FROM progress p JOIN media_file pf ON pf.id = p.file_id
                 WHERE pf.title_id = t.id AND p.position >= 10
                   AND (p.watched = 0 OR p.position < p.duration * {WATCHED_SHARE}))
             FROM media_file m JOIN title t ON t.id = m.title_id JOIN library l ON l.id = m.library_id
             WHERE l.kind = 'movie' AND (?1 IS NULL OR l.id = ?1) AND m.episode_id IS NULL
             ORDER BY m.id"
        ))?;
        let rows = st.query_map([library_id], |r| {
            let own: Option<i64> = r.get(4)?;
            let foreign: Option<i64> = r.get(5)?;
            Ok(FileFacts {
                file_id: r.get(0)?,
                title_id: r.get(1)?,
                size: r.get(2)?,
                keep: r.get(3)?,
                watched_at: own.max(foreign),
                in_progress: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn history_sources(&self) -> Result<Vec<Source>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT name, last_complete_at FROM foreign_server WHERE enabled = 1 ORDER BY id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Source {
                name: r.get(0)?,
                last_complete_at: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn retention_plan(&self, rule: &RuleRow) -> Result<Plan, StoreError> {
        let files = self.retention_facts(rule.library_id)?;
        let sources = self.history_sources()?;
        Ok(plan::plan(&rule.rule(), &files, &sources, auth::now()))
    }

    /// The rules an account may handle: those for its libraries only.
    pub fn retention_rules_in(&self, libraries: &Libraries) -> Result<Vec<RuleRow>, StoreError> {
        let mut rules = self.retention_rules()?;
        rules.retain(|r| in_scope(libraries, r.library_id));
        Ok(rules)
    }

    pub fn trash_items(&self, state: Option<&str>) -> Result<Vec<TrashEntry>, StoreError> {
        self.trash_items_in(&Libraries::All, state)
    }

    pub fn trash_items_in(
        &self,
        libraries: &Libraries,
        state: Option<&str>,
    ) -> Result<Vec<TrashEntry>, StoreError> {
        let mut st = self.conn().prepare(&format!(
            "SELECT i.journal_id, i.origin, i.trash_path, i.library_id, i.title_id, t.name, i.size,
                    i.deletable_after, i.state, j.created_at
             FROM trash_item i JOIN journal j ON j.id = i.journal_id
             LEFT JOIN title t ON t.id = i.title_id
             WHERE j.state = 'done' AND (?1 IS NULL OR i.state = ?1){}
             ORDER BY i.journal_id DESC LIMIT 500",
            library_scope(libraries, "i.library_id")
        ))?;
        let rows = st.query_map([state], |r| {
            Ok(TrashEntry {
                journal_id: r.get(0)?,
                origin: r.get(1)?,
                trash_path: r.get(2)?,
                library_id: r.get(3)?,
                title_id: r.get(4)?,
                title: r.get(5)?,
                size: r.get(6)?,
                deletable_after: r.get(7)?,
                state: r.get(8)?,
                trashed_at: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn journal_insert(
        &self,
        op: &str,
        source: &str,
        target: &str,
        reason: &str,
    ) -> Result<i64, StoreError> {
        let now = auth::now();
        self.conn().execute(
            "INSERT INTO journal (operation, source, target, reason, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![op, source, target, reason, now],
        )?;
        Ok(self.conn().last_insert_rowid())
    }
}

/// Why a file stays that is no longer the one the catalog knows.
pub(crate) const REPLACED: &str = "the file was replaced and is not scanned yet";

/// Moves the picked files to the trash, one journal entry each. A failure keeps that file and
/// goes on with the next; the open entry shows it. A file replaced since the last scan stays.
pub fn execute(store: &Store, picks: &[plan::Pick], reason: &str) -> Result<RunReport, StoreError> {
    let mut report = RunReport::default();
    for pick in picks {
        let row: Option<(i64, String, String, i64, i64)> = store
            .conn()
            .query_row(
                "SELECT l.id, l.path, m.rel_path, m.size, m.mtime
                 FROM media_file m JOIN library l ON l.id = m.library_id WHERE m.id = ?1",
                [pick.file_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((library_id, root, rel, size, mtime)) = row else {
            continue;
        };
        let root = PathBuf::from(root);
        if replaced_on_disk(&root.join(&rel), size, mtime) {
            report
                .failed
                .push(json!({ "file_id": pick.file_id, "error": REPLACED }));
            continue;
        }
        let origin = Origin {
            library_id: Some(library_id),
            title_id: Some(pick.title_id),
        };
        match trash(store, &root, &root.join(&rel), reason, origin) {
            Ok(_) => {
                store.remove_file_row(library_id, &rel)?;
                report.trashed.push(pick.file_id);
                report.bytes += pick.size;
            }
            Err(TrashError::Move { journal, error }) => report
                .failed
                .push(json!({ "file_id": pick.file_id, "journal": journal, "error": error })),
            Err(TrashError::Store(e)) => return Err(e),
        }
    }
    Ok(report)
}

/// Runs a rule now: plans again, refuses when blocked, and moves at most what was approved
/// (`allowed`: the file ids of the approved preview).
pub fn run_rule(
    store: &Store,
    rule_id: i64,
    allowed: Option<&[i64]>,
    reason: &str,
) -> Result<Value, String> {
    let rule = store
        .retention_rule(rule_id)
        .map_err(|e| e.to_string())?
        .ok_or("unknown cleanup rule")?;
    let plan = store.retention_plan(&rule).map_err(|e| e.to_string())?;
    let outcome = if plan.may_run() {
        let picks: Vec<plan::Pick> = plan
            .selected
            .iter()
            .filter(|p| allowed.is_none_or(|a| a.contains(&p.file_id)))
            .cloned()
            .collect();
        let report = execute(store, &picks, reason).map_err(|e| e.to_string())?;
        Ok(
            json!({ "rule": rule.name, "trashed": report.trashed.len(), "bytes": report.bytes,
                   "failed": report.failed, "over_limit": plan.over_limit }),
        )
    } else {
        Err(format!("blocked: {}", plan.blocked.join("; ")))
    };
    let recorded = match &outcome {
        Ok(v) => v.clone(),
        Err(e) => json!({ "rule": rule.name, "error": e }),
    };
    let _ = store.conn().execute(
        "UPDATE retention_rule SET last_run_at = ?2, last_result = ?3 WHERE id = ?1",
        params![rule_id, auth::now(), recorded.to_string()],
    );
    outcome
}

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("not in the trash")]
    NotFound,
    #[error("the original place is taken: {0}")]
    Occupied(String),
    #[error("moving back failed (journal {journal}): {error}")]
    Move { journal: i64, error: String },
}

/// Puts a trashed file back where it was. A taken place leaves it in the trash with an open
/// journal entry; nothing is overwritten.
pub fn restore(store: &Store, journal_id: i64) -> Result<(i64, Option<i64>), RestoreError> {
    let item: Option<(String, String, Option<i64>)> = store
        .conn()
        .query_row(
            "SELECT i.origin, i.trash_path, i.library_id FROM trash_item i
             JOIN journal j ON j.id = i.journal_id
             WHERE i.journal_id = ?1 AND i.state = 'trashed' AND j.state = 'done'",
            [journal_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(StoreError::from)?;
    let (origin, trash_path, library_id) = item.ok_or(RestoreError::NotFound)?;
    let id = store.journal_begin(
        "restore",
        &trash_path,
        &origin,
        &format!("restore of journal {journal_id}"),
    )?;
    let target = Path::new(&origin);
    if target.exists() {
        let error = format!("{origin} exists");
        store.journal_state(id, "open", Some(&error))?;
        return Err(RestoreError::Occupied(origin));
    }
    let moved = target
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::rename(&trash_path, target));
    if let Err(e) = moved {
        let error = e.to_string();
        store.journal_state(id, "open", Some(&error))?;
        return Err(RestoreError::Move { journal: id, error });
    }
    store.left_trash(id, &trash_path)?;
    store
        .conn()
        .execute(
            "UPDATE trash_item SET state = 'restored' WHERE journal_id = ?1",
            [journal_id],
        )
        .map_err(StoreError::from)?;
    if let Some(dir) = Path::new(&trash_path).parent() {
        let _ = std::fs::remove_dir(dir);
    }
    Ok((id, library_id))
}

/// Resolve each parent without following links and delete relative to the opened directory.
fn unlink_trash(path: &Path) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags, open, openat, unlinkat};
    use std::path::Component;

    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid trash path");
    let parent = path.parent().ok_or_else(invalid)?;
    let name = path.file_name().ok_or_else(invalid)?;
    let mut components = parent.components();
    if components.next() != Some(Component::RootDir) {
        return Err(invalid());
    }
    #[cfg(target_os = "linux")]
    let search = OFlags::PATH;
    #[cfg(target_os = "macos")]
    // Darwin <sys/fcntl.h>: O_SEARCH = O_EXEC (0x40000000) | O_DIRECTORY.
    let search = OFlags::from_bits_retain(0x4000_0000);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let search = OFlags::RDONLY;
    let flags = search | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = open("/", flags, Mode::empty())?;
    let mut previous = None;
    for component in components {
        let Component::Normal(part) = component else {
            return Err(invalid());
        };
        let next = openat(&dir, part, flags, Mode::empty())?;
        previous = Some((dir, part));
        dir = next;
    }
    unlinkat(&dir, name, AtFlags::empty())?;
    if let Some((parent, name)) = previous {
        let _ = unlinkat(&parent, name, AtFlags::REMOVEDIR);
    }
    Ok(())
}

/// Final deletion of trash items whose period ended. A failure leaves the entry open.
pub fn purge(store: &Store, now: i64) -> Result<Value, StoreError> {
    let due: Vec<(i64, String)> = {
        let mut st = store.conn().prepare(
            "SELECT i.journal_id, i.trash_path FROM trash_item i JOIN journal j ON j.id = i.journal_id
             WHERE i.state = 'trashed' AND j.state = 'done' AND i.deletable_after <= ?1",
        )?;
        let rows = st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let (mut deleted, mut failed) = (0, Vec::new());
    for (journal_id, path) in due {
        let id = store.journal_begin(
            "delete",
            &path,
            "",
            &format!("trash period of journal {journal_id} ended"),
        )?;
        match unlink_trash(Path::new(&path)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                store.journal_state(id, "open", Some(&e.to_string()))?;
                failed.push(json!({ "journal": journal_id, "error": e.to_string() }));
                continue;
            }
        }
        store.left_trash(id, &path)?;
        store.conn().execute(
            "UPDATE trash_item SET state = 'deleted' WHERE journal_id = ?1",
            [journal_id],
        )?;
        deleted += 1;
    }
    Ok(json!({ "deleted": deleted, "failed": failed }))
}

/// At start: a `planned` trash entry was interrupted between journal and rename. If the file
/// arrived in the trash, finish the entry; otherwise it is open (the file is still in place).
pub fn reconcile(store: &Store) -> Result<usize, StoreError> {
    let planned: Vec<(i64, String, String)> = {
        let mut st = store.conn().prepare(
            "SELECT id, source, target FROM journal WHERE state = 'planned' AND operation = 'trash'",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut settled = 0;
    for (id, source, target) in &planned {
        let source_exists = Path::new(source).try_exists();
        let target_exists = if target.is_empty() {
            Ok(false)
        } else {
            Path::new(target).try_exists()
        };
        if matches!((&source_exists, &target_exists), (Ok(false), Ok(true))) {
            // Do not turn an ambiguous path into a file that purge may delete.
            let target_path = Path::new(target);
            let Ok(metadata) = target_path.symlink_metadata() else {
                continue;
            };
            if !metadata.is_file() || !target_path.canonicalize().is_ok_and(|p| p == target_path) {
                continue;
            }
            let size = metadata.len() as i64;
            let tx = store.conn().unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO trash_item (journal_id, origin, trash_path, size, deletable_after)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, source, target, size, auth::now() + TRASH_DAYS * 86_400],
            )?;
            store.journal_state(*id, "done", None)?;
            tx.commit()?;
            settled += 1;
        } else if matches!((source_exists, target_exists), (Ok(true), Ok(false))) {
            cancel_trash_plan(store, *id, "interrupted before the move; the file stayed")?;
            settled += 1;
        }
    }
    // An unavailable volume or ambiguous pair must not discard its restore metadata.
    Ok(settled)
}

/// Keeps one `retention` job pending (purge and automatic rules, hourly).
pub fn enqueue(state: &AppState, delay: i64) {
    let run_at = auth::now() + delay;
    let _ = state.with_store(|s| -> Result<(), StoreError> {
        let moved = s.conn().execute(
            "UPDATE job SET run_after = MIN(run_after, ?1) WHERE kind = 'retention' AND state = 'pending'",
            [run_at],
        )?;
        if moved == 0 {
            s.enqueue_job("retention", &format!("retention:{run_at}"), &json!({}), run_at)?;
        }
        Ok(())
    });
    crate::jobs::wake(state);
}

/// The hourly job: final deletion, then every automatic rule.
pub fn hourly(state: &AppState) -> Result<Value, String> {
    let out = state
        .with_store(|s| -> Result<Value, StoreError> {
            let purged = purge(s, auth::now())?;
            let mut rules = Vec::new();
            for rule in s.retention_rules()?.into_iter().filter(|r| r.enabled && r.automatic) {
                let reason = format!("automatic rule {}", rule.name);
                let result = run_rule(s, rule.id, None, &reason);
                let result = result.unwrap_or_else(|e| json!({ "rule": rule.name, "error": e }));
                if result["trashed"].as_u64().unwrap_or(0) > 0 {
                    // The record of what the rule did, like an approved proposal (ADR 0003).
                    s.conn().execute(
                        "INSERT INTO command (kind, payload, reason, state, created_at, decided_at, result)
                         VALUES ('cleanup', ?1, ?2, 'executed', ?3, ?3, ?4)",
                        params![json!({ "rule_id": rule.id }).to_string(), reason, auth::now(), result.to_string()],
                    )?;
                }
                rules.push(result);
            }
            Ok(json!({ "purge": purged, "rules": rules }))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string());
    if let Ok(v) = &out
        && v["rules"]
            .as_array()
            .is_some_and(|r| r.iter().any(|x| x["trashed"].as_u64().unwrap_or(0) > 0))
    {
        crate::status::emit(state, "cleanup", v.clone());
    }
    enqueue(state, 3600);
    out
}

// HTTP --------------------------------------------------------------------------------------

fn validate_rule(state: &AppState, r: &mut RuleRow) -> Result<(), ApiError> {
    r.name = api::clean_name(&r.name, 80)?;
    if r.watched_days > 3650
        || !(1..=1000).contains(&r.max_per_run)
        || !(1..=720).contains(&r.fresh_hours)
    {
        return Err(ApiError::invalid(
            "watched_days 0 to 3650, max_per_run 1 to 1000, fresh_hours 1 to 720",
        ));
    }
    if let Some(l) = r.library_id {
        let kind: Option<String> = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT kind FROM library WHERE id = ?1", [l], |row| {
                        row.get(0)
                    })
                    .optional()
            })?
            .map_err(ApiError::internal)?;
        if kind.as_deref() != Some("movie") {
            return Err(ApiError::invalid("cleanup rules cover movie libraries"));
        }
    }
    Ok(())
}

/// A rule for the caller's libraries; any other is not there for this account.
fn existing_rule(state: &AppState, caller: &Caller, key: &str) -> Result<RuleRow, ApiError> {
    let id = api::parse_id(key)?;
    state
        .with_store(|s| s.retention_rule(id))?
        .map_err(ApiError::internal)?
        .filter(|r| in_scope(&caller.effective.libraries, r.library_id))
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn list_rules(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let rules = state
        .with_store(|s| s.retention_rules_in(&caller.effective.libraries))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "rules": rules })))
}

async fn save_rule(
    state: AppState,
    caller: &Caller,
    id: Option<i64>,
    mut body: RuleRow,
) -> Result<RuleRow, ApiError> {
    validate_rule(&state, &mut body)?;
    if !in_scope(&caller.effective.libraries, body.library_id) {
        return Err(ApiError::forbidden());
    }
    let saved = state
        .with_store(|s| s.save_retention_rule(id, &body))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("name_taken", "this name is already in use"))?;
    state
        .with_store(|s| s.retention_rule(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn create_rule(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<RuleRow>,
) -> Result<Response, ApiError> {
    let r = save_rule(state, &caller, None, body).await?;
    Ok((StatusCode::CREATED, api::ok(json!({ "rule": r }))).into_response())
}

pub(crate) async fn update_rule(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<RuleRow>,
) -> Result<Json<Value>, ApiError> {
    let id = existing_rule(&state, &caller, &key)?.id;
    let r = save_rule(state, &caller, Some(id), body).await?;
    Ok(api::ok(json!({ "rule": r })))
}

pub(crate) async fn delete_rule(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let id = existing_rule(&state, &caller, &key)?.id;
    state
        .with_store(|s| s.delete_retention_rule(id))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct PreviewQuery {
    rule: String,
}

/// The preview with titles and paths, for people and agents (`retention_preview`).
pub fn preview_json(s: &Store, rule: &RuleRow) -> Result<Value, StoreError> {
    let plan = s.retention_plan(rule)?;
    let mut files = Vec::new();
    let ids: Vec<i64> = plan.selected.iter().map(|p| p.file_id).collect();
    let now = s.proposed_files(&ids)?;
    for pick in &plan.selected {
        let row: Option<(String, String, Option<i32>)> = s
            .conn()
            .query_row(
                "SELECT m.rel_path, t.name, t.year FROM media_file m JOIN title t ON t.id = m.title_id WHERE m.id = ?1",
                [pick.file_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let file = now.iter().find(|f| f.id == pick.file_id);
        if let (Some((path, title, year)), Some(file)) = (row, file) {
            files.push(json!({ "file_id": pick.file_id, "file": file, "title_id": pick.title_id, "title": title,
                               "year": year, "path": path, "size": pick.size, "watched_at": pick.watched_at }));
        }
    }
    Ok(
        json!({ "rule": rule, "may_run": plan.may_run(), "blocked": plan.blocked, "files": files,
               "over_limit": plan.over_limit, "skipped": plan.skipped, "bytes": plan.bytes }),
    )
}

pub(crate) async fn preview(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<PreviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let rule = existing_rule(&state, &caller, &q.rule)?;
    let v = state
        .with_store(|s| preview_json(s, &rule))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "preview": v })))
}

#[derive(Deserialize)]
pub(crate) struct RunInput {
    /// The files of the preview the person confirmed (`file` in `GET /retention/preview`).
    files: Vec<ProposedFile>,
}

/// The numbers of the files that are still what they were when somebody saw or proposed them.
pub(crate) fn unchanged(s: &Store, seen: &[ProposedFile]) -> Result<Vec<i64>, StoreError> {
    let ids: Vec<i64> = seen.iter().map(|f| f.id).collect();
    let mut now = s.proposed_files(&ids)?;
    now.retain(|f| seen.contains(f));
    Ok(now.iter().map(|f| f.id).collect())
}

/// `POST /api/v1/retention/rules/{id}/run`: a person runs the rule now. Moves the files of the
/// preview that person saw, as far as they are still the same and due; without the list nothing
/// moves (400).
/// Recorded as an executed `cleanup` command (ADR 0003: manual confirmation path).
pub(crate) async fn run_now(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<RunInput>,
) -> Result<Json<Value>, ApiError> {
    let rule = existing_rule(&state, &caller, &key)?;
    let worker = state.clone();
    let account = caller.account.id;
    let result = tokio::task::spawn_blocking(move || {
        worker.with_store(|s| -> Result<Result<Value, String>, StoreError> {
            let plan = s.retention_plan(&rule)?;
            let seen = unchanged(s, &body.files)?;
            let due = plan.selected.iter().map(|p| p.file_id);
            let ids: Vec<i64> = due.filter(|id| seen.contains(id)).collect();
            let reason = format!("rule {} run by hand", rule.name);
            let command = s.propose(
                "cleanup",
                &json!({ "rule_id": rule.id, "file_ids": ids }),
                &reason,
                account,
                None,
            )?;
            let outcome = run_rule(s, rule.id, Some(&ids), &reason);
            let (st, value) = match &outcome {
                Ok(v) => ("executed", v.clone()),
                Err(e) => ("failed", json!({ "message": e })),
            };
            s.transition(command, "proposed", st, account, Some(&value))?;
            Ok(outcome)
        })
    })
    .await
    .map_err(ApiError::internal)??
    .map_err(ApiError::internal)?;
    match result {
        Ok(v) => {
            crate::status::emit(&state, "cleanup", v.clone());
            Ok(api::ok(json!({ "result": v })))
        }
        Err(e) => Err(ApiError::conflict("cleanup_blocked", e)),
    }
}

/// Approval of an agent's `cleanup` proposal (from `commands::approve`): needs `library.delete`.
pub fn approve_cleanup(
    state: &AppState,
    caller: &Caller,
    payload: &Value,
) -> Result<Value, ApiError> {
    if !caller.effective.has(Permission::LibraryDelete) {
        return Err(ApiError::forbidden());
    }
    let rule_id = payload["rule_id"]
        .as_i64()
        .ok_or_else(|| ApiError::invalid("rule_id missing"))?;
    let proposed: Vec<ProposedFile> = serde_json::from_value(payload["files"].clone())
        .map_err(|_| crate::commands::proposal_outdated())?;
    let v = state
        .with_store(|s| {
            let ids = unchanged(s, &proposed).map_err(|e| e.to_string())?;
            run_rule(s, rule_id, Some(&ids), "approved cleanup proposal")
        })?
        .map_err(|e| ApiError::conflict("cleanup_blocked", e))?;
    crate::status::emit(state, "cleanup", v.clone());
    Ok(v)
}

/// Whether a `cleanup` proposal is the account's to see and decide: its rule as well as the files
/// it names, which stay those of another library when the rule moves to this one.
pub fn proposal_in_scope(
    s: &Store,
    libraries: &Libraries,
    payload: &Value,
) -> Result<bool, StoreError> {
    if *libraries == Libraries::All {
        return Ok(true);
    }
    let rule = s.retention_rule(payload["rule_id"].as_i64().unwrap_or(-1))?;
    let files = payload["files"].as_array();
    Ok(rule.is_some_and(|r| in_scope(libraries, r.library_id))
        && files.is_none_or(|f| crate::remove::all_in_scope(libraries, f)))
}

/// The payload of a `cleanup` proposal: the rule and the files its preview shows now, as they are
/// now; an approval covers no others.
pub fn cleanup_payload(s: &Store, libraries: &Libraries, rule_id: i64) -> Result<Value, ApiError> {
    let rule = s
        .retention_rule(rule_id)
        .map_err(ApiError::internal)?
        .filter(|r| in_scope(libraries, r.library_id))
        .ok_or_else(ApiError::not_found)?;
    let plan = s.retention_plan(&rule).map_err(ApiError::internal)?;
    let ids: Vec<i64> = plan.selected.iter().map(|p| p.file_id).collect();
    let files = s.proposed_files(&ids).map_err(ApiError::internal)?;
    Ok(
        json!({ "rule_id": rule_id, "file_ids": ids, "files": files, "bytes": plan.bytes,
               "blocked": plan.blocked }),
    )
}

#[derive(Deserialize)]
pub(crate) struct StateQuery {
    state: Option<String>,
}

pub(crate) async fn list_trash(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<StateQuery>,
) -> Result<Json<Value>, ApiError> {
    let wanted = q.state.as_deref().or(Some("trashed"));
    let items = state
        .with_store(|s| s.trash_items_in(&caller.effective.libraries, wanted))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "trash": items })))
}

pub(crate) async fn list_journal(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<StateQuery>,
) -> Result<Json<Value>, ApiError> {
    let entries = state
        .with_store(|s| s.journal_in(&caller.effective.libraries, q.state.as_deref()))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "journal": entries })))
}

pub(crate) async fn restore_item(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let result = state.with_store(|s| {
        let library: Option<Option<i64>> = s
            .conn()
            .query_row(
                "SELECT library_id FROM trash_item WHERE journal_id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(StoreError::from)?;
        if !library.is_some_and(|l| in_scope(&caller.effective.libraries, l)) {
            return Err(RestoreError::NotFound);
        }
        restore(s, id)
    })?;
    match result {
        Ok((journal, library)) => {
            if let Some(l) = library {
                // The scan finds the file again and the match job assigns it.
                let _ = crate::jobs::enqueue_scan(&state, l);
            }
            Ok(api::ok(json!({ "restored": id, "journal": journal })))
        }
        Err(RestoreError::NotFound) => Err(ApiError::not_found()),
        Err(RestoreError::Occupied(p)) => Err(ApiError::conflict(
            "restore_target_occupied",
            format!("the original place is taken: {p}"),
        )),
        Err(e @ RestoreError::Move { .. }) => {
            Err(ApiError::conflict("restore_failed", e.to_string()))
        }
        Err(RestoreError::Store(e)) => Err(ApiError::internal(e)),
    }
}

#[derive(Deserialize)]
pub(crate) struct KeepBody {
    keep: bool,
}

/// `PUT /api/v1/titles/{id}/keep`: tag "behalten". It holds in every library, so an account that
/// sees only some of the files does not decide.
pub(crate) async fn set_keep(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<KeepBody>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let libraries = &caller.effective.libraries;
    let (changed, visible) = state
        .with_store(|s| -> Result<_, rusqlite::Error> {
            let files = |scope: &str| {
                let sql = format!("SELECT COUNT(*) FROM media_file m WHERE m.title_id = ?1{scope}");
                s.conn().query_row(&sql, [id], |r| r.get::<_, i64>(0))
            };
            if *libraries != Libraries::All {
                let own = files(&library_scope(libraries, "m.library_id"))?;
                if own == 0 || own < files("")? {
                    return Ok((0, own > 0));
                }
            }
            let sql = "UPDATE title SET keep = ?2 WHERE id = ?1";
            Ok((s.conn().execute(sql, params![id, body.keep])?, false))
        })?
        .map_err(ApiError::internal)?;
    match (changed, visible) {
        (0, true) => Err(ApiError::forbidden()),
        (0, false) => Err(ApiError::not_found()),
        _ => Ok(api::ok(json!({ "title_id": id, "keep": body.keep }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_moves_and_a_failed_move_keeps_the_file_and_an_open_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let root = dir.path().join("Filme");
        std::fs::create_dir_all(root.join("A (2020)")).unwrap();
        let file = root.join("A (2020)/A (2020).mkv");
        std::fs::write(&file, b"old").unwrap();
        let id = trash(&store, &root, &file, "upgrade", Origin::default()).unwrap();
        assert!(!file.exists());
        let moved = root
            .join(TRASH_DIR)
            .join(id.to_string())
            .join("A (2020).mkv");
        assert_eq!(std::fs::read(&moved).unwrap(), b"old");
        assert_eq!(store.journal(Some("done")).unwrap().len(), 1);

        // A file where the trash folder should be: the move fails, nothing is deleted.
        let root2 = dir.path().join("Serien");
        std::fs::create_dir_all(&root2).unwrap();
        std::fs::write(root2.join(TRASH_DIR), b"not a folder").unwrap();
        let file2 = root2.join("b.mkv");
        std::fs::write(&file2, b"keep").unwrap();
        match trash(&store, &root2, &file2, "upgrade", Origin::default()) {
            Err(TrashError::Move { journal, .. }) => {
                let open = store.journal(Some("open")).unwrap();
                assert_eq!(open[0].id, journal);
                assert!(open[0].error.is_some());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read(&file2).unwrap(), b"keep");
    }

    /// Two watched movies in a library; foreign history source optional.
    fn cleanup_env() -> (tempfile::TempDir, Store, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data).unwrap();
        let root = dir.path().join("Filme");
        for name in ["A (2001)", "B (2002)"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            crate::server::testing::write_old(root.join(name).join(format!("{name}.mkv")), name);
        }
        let long_ago = auth::now() - 10 * 86_400;
        store
            .conn()
            .execute_batch(&format!(
                "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                     VALUES (1, 'Daniel', 'owner', 'x', 'active', '{{}}', 0);
                 INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'Daniel');
                 INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{root}', 0);
                 INSERT INTO title (id, kind, name, year, imdb_id, created_at, updated_at) VALUES
                     (1, 'movie', 'A', 2001, 'tt0000001', 0, 0), (2, 'movie', 'B', 2002, 'tt0000002', 0, 0);
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, streams, match_state, title_id, scanned_at) VALUES
                     (1, 1, 'A (2001)/A (2001).mkv', 8, 0, '[]', 'matched', 1, 0),
                     (2, 1, 'B (2002)/B (2002).mkv', 8, 0, '[]', 'matched', 2, 0);
                 INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                     VALUES (1, 1, 100, 100, 1, {long_ago});
                 INSERT INTO retention_rule (id, name, created_at) VALUES (1, 'Gesehene Filme', 0);",
                root = root.display()
            ))
            .unwrap();
        (dir, store, root)
    }

    #[test]
    fn an_incomplete_foreign_history_blocks_and_a_complete_one_counts_as_watched() {
        let (_dir, store, root) = cleanup_env();
        store
            .conn()
            .execute_batch(
                "INSERT INTO foreign_server (id, name, kind, url, created_at)
                     VALUES (1, 'Plex', 'plex', 'http://plex', 0);
                 INSERT INTO foreign_watched (server_id, imdb_id, user_name, watched_at)
                     VALUES (1, 'tt0000002', 'plex', 1000);",
            )
            .unwrap();
        // Never fetched completely: blocked, nothing moves.
        let err = run_rule(&store, 1, None, "test").unwrap_err();
        assert_eq!(err, "blocked: Plex: history never fetched completely");
        assert!(root.join("A (2001)/A (2001).mkv").exists());
        assert!(store.journal(None).unwrap().is_empty());
        let rule = store.retention_rule(1).unwrap().unwrap();
        assert!(
            rule.last_result.unwrap()["error"]
                .as_str()
                .unwrap()
                .starts_with("blocked")
        );

        // Complete and fresh: A (watched here) and B (watched in Plex) go to the trash.
        store
            .conn()
            .execute(
                "UPDATE foreign_server SET last_complete_at = ?1",
                [auth::now()],
            )
            .unwrap();
        let out = run_rule(&store, 1, None, "test").unwrap();
        assert_eq!(out["trashed"], 2, "{out}");
        assert!(!root.join("A (2001)/A (2001).mkv").exists());
        assert_eq!(store.trash_items(Some("trashed")).unwrap().len(), 2);
        let files: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM media_file", [], |r| r.get(0))
            .unwrap();
        assert_eq!(files, 0);
    }

    /// Seen, started again and stopped in the middle: the film stays until somebody has seen the
    /// end again.
    #[test]
    fn a_film_in_its_second_viewing_stays() {
        let (_dir, store, _root) = cleanup_env();
        let rule = store.retention_rule(1).unwrap().unwrap();
        let plan_at = |position: f64| {
            store.save_progress(1, 1, position, Some(100.0)).unwrap();
            store
                .conn()
                .execute(
                    "UPDATE progress SET updated_at = ?1",
                    [auth::now() - 2 * 86_400],
                )
                .unwrap();
            store.retention_plan(&rule).unwrap()
        };
        let plan = plan_at(40.0);
        assert!(plan.selected.is_empty(), "{:?}", plan.selected);
        assert_eq!(plan.skipped[0].reason, "in_progress");
        assert_eq!(plan_at(95.0).selected.len(), 1);
    }

    /// A viewing counts for the copy that was there. One that comes later, because somebody
    /// wished the film again, wants it in better quality or took it out of the trash, waits for
    /// its own viewing.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_that_came_after_the_viewing_stays() {
        let (dir, store, root) = cleanup_env();
        store
            .conn()
            .execute_batch(&format!(
                "DELETE FROM media_file;
                 INSERT INTO foreign_server (id, name, kind, url, created_at, last_complete_at)
                     VALUES (1, 'Plex', 'plex', 'http://plex', 0, {now});
                 INSERT INTO foreign_watched (server_id, imdb_id, user_name, watched_at)
                     VALUES (1, 'tt0000002', 'plex', {long_ago});",
                now = auth::now(),
                long_ago = auth::now() - 10 * 86_400
            ))
            .unwrap();
        let state =
            AppState::new(store).with_ffprobe(crate::server::testing::fake_ffprobe(dir.path()));
        let library = state
            .with_store(|s| s.library(1, &symmedia_domain::permissions::Libraries::All))
            .unwrap()
            .unwrap()
            .unwrap();
        // Scans, names the files of B and returns those the rule would take.
        let due = async || -> Vec<String> {
            crate::library::scan(&state, &library, state.ffprobe().to_path_buf())
                .await
                .unwrap();
            state
                .with_store(|s| {
                    s.conn()
                        .execute(
                            "UPDATE media_file SET title_id = 2, match_state = 'matched' WHERE rel_path LIKE 'B%'",
                            [],
                        )
                        .unwrap();
                    let rule = s.retention_rule(1).unwrap().unwrap();
                    let path = |p: &plan::Pick| {
                        s.conn()
                            .query_row(
                                "SELECT rel_path FROM media_file WHERE id = ?1",
                                [p.file_id],
                                |r| r.get(0),
                            )
                            .unwrap()
                    };
                    let plan = s.retention_plan(&rule).unwrap();
                    plan.selected.iter().map(path).collect()
                })
                .unwrap()
        };
        let old = "B (2002)/B (2002).mkv";
        let better = "B (2002)/B (2002) 4K.mkv";
        // There at the first scan: it was seen in Plex before this server knew the folder.
        assert_eq!(due().await, [old]);
        // A better version under the same name is a new copy as well.
        std::fs::write(root.join(old), b"a better version").unwrap();
        assert!(due().await.is_empty());
        state
            .with_store(|s| s.conn().execute("UPDATE media_file SET added_at = 0", []))
            .unwrap()
            .unwrap();
        assert_eq!(due().await, [old]);
        std::fs::write(root.join(better), b"4k").unwrap();
        assert_eq!(due().await, [old]);
        state
            .with_store(|s| {
                assert_eq!(run_rule(s, 1, None, "test").unwrap()["trashed"], 1);
                let item = &s.trash_items(Some("trashed")).unwrap()[0];
                restore(s, item.journal_id).unwrap();
            })
            .unwrap();
        assert!(due().await.is_empty());
        // Seen again since they came: both go.
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "UPDATE media_file SET added_at = added_at - 5 * 86400;
                     UPDATE foreign_watched SET watched_at = {};",
                    auth::now() - 2 * 86_400
                ))
            })
            .unwrap()
            .unwrap();
        assert_eq!(due().await, [better, old]);
    }

    #[test]
    fn a_trash_failure_keeps_file_and_catalog_and_leaves_the_entry_open() {
        let (_dir, store, root) = cleanup_env();
        std::fs::write(root.join(TRASH_DIR), b"blocks the trash folder").unwrap();
        let out = run_rule(&store, 1, None, "test").unwrap();
        assert_eq!(out["trashed"], 0, "{out}");
        assert_eq!(out["failed"].as_array().unwrap().len(), 1);
        assert_eq!(
            std::fs::read(root.join("A (2001)/A (2001).mkv")).unwrap(),
            b"A (2001)"
        );
        let open = store.journal(Some("open")).unwrap();
        assert_eq!(open.len(), 1);
        let still: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM media_file WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(still, 1, "the catalog keeps the file it could not move");
        // Once the obstacle is gone the next run moves it and settles the open entry.
        std::fs::remove_file(root.join(TRASH_DIR)).unwrap();
        assert_eq!(run_rule(&store, 1, None, "test").unwrap()["trashed"], 1);
        assert!(store.journal(Some("open")).unwrap().is_empty());
        assert_eq!(store.journal(Some("closed")).unwrap().len(), 1);
    }

    #[test]
    fn keep_and_amount_limit_and_restore_and_final_deletion() {
        let (_dir, store, root) = cleanup_env();
        store
            .conn()
            .execute_batch(&format!(
                "UPDATE title SET keep = 1 WHERE id = 1;
                 INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                     VALUES (1, 2, 100, 100, 1, {});",
                auth::now() - 3 * 86_400
            ))
            .unwrap();
        let rule = store.retention_rule(1).unwrap().unwrap();
        let plan = store.retention_plan(&rule).unwrap();
        assert_eq!(
            plan.selected.iter().map(|p| p.file_id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(plan.skipped[0].reason, "keep");

        let out = run_rule(&store, 1, None, "test").unwrap();
        assert_eq!(out["trashed"], 1);
        let item = &store.trash_items(Some("trashed")).unwrap()[0];
        // The place got taken meanwhile: restore refuses and overwrites nothing.
        let origin = root.join("B (2002)/B (2002).mkv");
        std::fs::write(&origin, b"new file").unwrap();
        assert!(matches!(
            restore(&store, item.journal_id),
            Err(RestoreError::Occupied(_))
        ));
        assert_eq!(std::fs::read(&origin).unwrap(), b"new file");
        assert!(Path::new(&item.trash_path).exists());
        std::fs::remove_file(&origin).unwrap();
        restore(&store, item.journal_id).unwrap();
        assert_eq!(std::fs::read(&origin).unwrap(), b"B (2002)");

        // Trash again, then the period ends: the purge job deletes it for good.
        store
            .conn()
            .execute_batch(&format!(
                "INSERT INTO media_file (id, library_id, rel_path, size, mtime, streams, match_state, title_id, scanned_at)
                     VALUES (3, 1, 'B (2002)/B (2002).mkv', 8, 0, '[]', 'matched', 2, 0);
                 INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                     VALUES (1, 3, 100, 100, 1, {});",
                auth::now() - 3 * 86_400
            ))
            .unwrap();
        run_rule(&store, 1, None, "test").unwrap();
        let item = store.trash_items(Some("trashed")).unwrap().remove(0);
        assert_eq!(
            purge(&store, auth::now()).unwrap()["deleted"],
            0,
            "within the period"
        );
        assert!(Path::new(&item.trash_path).exists());
        assert_eq!(purge(&store, item.deletable_after).unwrap()["deleted"], 1);
        assert!(!Path::new(&item.trash_path).exists());
        assert!(store.trash_items(Some("trashed")).unwrap().is_empty());
        let ops: Vec<String> = store
            .journal(Some("done"))
            .unwrap()
            .into_iter()
            .map(|j| j.operation)
            .collect();
        assert_eq!(ops, vec!["delete", "trash", "restore", "trash"]);
    }

    /// #79: one open entry per file and operation, and none once the file has left the trash.
    #[test]
    fn a_restore_or_deletion_that_works_settles_the_failed_ones() {
        let (_dir, store, root) = cleanup_env();
        let open = || store.journal(Some("open")).unwrap().len();
        let trashed = |file: i64| {
            let sql = "SELECT rel_path FROM media_file WHERE id = ?1";
            let rel: String = store.conn().query_row(sql, [file], |r| r.get(0)).unwrap();
            let id = trash(&store, &root, &root.join(&rel), "test", Origin::default()).unwrap();
            let items = store.trash_items(Some("trashed")).unwrap();
            let item = items.into_iter().find(|i| i.journal_id == id).unwrap();
            (id, item, root.join(rel))
        };
        // An entry of an earlier version, which wrote a new one with every attempt.
        let old = |op: &str, path: &str| {
            let id = store.journal_insert(op, path, "", "test").unwrap();
            store.journal_state(id, "open", Some("test")).unwrap();
        };

        let (id, item, origin) = trashed(1);
        old("restore", &item.trash_path);
        old("restore", "/another/file.mkv");
        std::fs::write(&origin, b"in the way").unwrap();
        for _ in 0..2 {
            assert!(restore(&store, id).is_err());
            assert_eq!(open(), 2);
        }
        std::fs::remove_file(&origin).unwrap();
        old("restore", &item.trash_path);
        restore(&store, id).unwrap();
        assert_eq!(open(), 1, "only the one of the other file");

        // A folder in the place of the file cannot be unlinked.
        let (_, item, _) = trashed(2);
        let path = Path::new(&item.trash_path);
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
        for _ in 0..3 {
            let out = purge(&store, item.deletable_after).unwrap();
            assert_eq!(out["failed"].as_array().unwrap().len(), 1, "{out}");
            assert_eq!(open(), 2);
        }
        std::fs::remove_dir(path).unwrap();
        std::fs::write(path, b"film").unwrap();
        assert_eq!(purge(&store, item.deletable_after).unwrap()["deleted"], 1);
        assert_eq!(open(), 1, "only the one of the other file");
    }

    /// #79: a person confirms what the page showed. What became due since stays, what is no longer
    /// due as well.
    #[tokio::test]
    async fn run_now_moves_only_what_the_preview_showed() {
        use crate::server::router;
        use crate::server::testing::{owner_token, page, request, send, state};

        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let long_ago = auth::now() - 10 * 86_400;
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at)
                         VALUES (1, 'Filme', 'movie', '{}', 0);
                     INSERT INTO retention_rule (id, name, created_at) VALUES (1, 'Gesehen', 0);",
                    dir.path().display()
                ))
            })
            .unwrap()
            .unwrap();
        let film = |n: i64| dir.path().join(format!("{n}.mkv"));
        let watched = |n: i64| {
            crate::server::testing::write_old(film(n), b"film");
            state
                .with_store(|s| {
                    s.conn().execute_batch(&format!(
                        "INSERT INTO title (id, kind, name, created_at, updated_at)
                             VALUES ({n}, 'movie', 'Film {n}', 0, 0);
                         INSERT INTO media_file (id, library_id, rel_path, size, mtime, streams, match_state, title_id, scanned_at)
                             VALUES ({n}, 1, '{n}.mkv', 4, 0, '[]', 'matched', {n}, 0);
                         INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                             SELECT id, {n}, 100, 100, 1, {long_ago} FROM profile;"
                    ))
                })
                .unwrap()
                .unwrap();
        };
        for n in [1, 2, 4, 5, 6] {
            watched(n);
        }
        let (_, html) = page(&app, "/manage/cleanup", Some(&owner)).await;
        let shown = html
            .split_once(r#"name="files" data-type="json" value=""#)
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(value, _)| value.replace("&quot;", "\""))
            .expect("the form sends the files it shows");
        let shown: Value = serde_json::from_str(&shown).unwrap();
        assert_eq!(shown.as_array().unwrap().len(), 5, "{shown}");
        // While the page is open one more becomes due, one of the shown is to be kept, a better
        // version takes the place of another, and the number of a fourth goes to a new file. The
        // sixth is replaced as well, but no scan has seen that yet.
        std::fs::write(film(6), b"besser").unwrap();
        watched(3);
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "UPDATE title SET keep = 1 WHERE id = 2;
                     UPDATE media_file SET size = 5, mtime = 9 WHERE id = 4;
                     UPDATE media_file SET rel_path = 'neu.mkv' WHERE id = 5;",
                )
            })
            .unwrap()
            .unwrap();
        let run = async |body: Value| {
            let uri = "/api/v1/retention/rules/1/run";
            send(&app, request("POST", uri, Some(&owner), body)).await
        };
        for without in [json!(null), json!({})] {
            let (status, answer) = run(without).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        }
        assert!(film(1).exists() && film(2).exists() && film(3).exists());
        let (status, answer) = run(json!({ "files": shown })).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["result"]["trashed"], 1, "{answer}");
        assert!(!film(1).exists());
        assert!([2, 3, 4, 5, 6].iter().all(|n| film(*n).exists()));
        assert_eq!(answer["result"]["failed"][0]["file_id"], 6, "{answer}");
    }

    #[test]
    fn reconcile_settles_interrupted_moves() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let moved = dir.path().join(".symmedia-trash/1/a.mkv");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::write(&moved, b"a").unwrap();
        let stayed = dir.path().join("b.mkv");
        std::fs::write(&stayed, b"b").unwrap();
        store
            .conn()
            .execute_batch(&format!(
                "INSERT INTO journal (id, operation, source, target, reason, created_at, updated_at) VALUES
                    (1, 'trash', '{}', '{}', 't', 0, 0),
                    (2, 'trash', '{}', '{}', 't', 0, 0);",
                dir.path().join("a.mkv").display(),
                moved.display(),
                stayed.display(),
                dir.path().join(".symmedia-trash/2/b.mkv").display()
            ))
            .unwrap();
        assert_eq!(reconcile(&store).unwrap(), 2);
        assert_eq!(store.journal(Some("done")).unwrap()[0].id, 1);
        assert_eq!(store.journal(Some("open")).unwrap()[0].id, 2);
        assert_eq!(store.trash_items(Some("trashed")).unwrap().len(), 1);
        assert!(stayed.exists());
    }

    #[test]
    fn trash_purge_does_not_follow_directory_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ancestor = root.join("search-only");
        let media = ancestor.join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("file"), b"keep").unwrap();
        let alias = root.join("alias");
        symlink(&media, &alias).unwrap();
        assert!(unlink_trash(&alias.join("file")).is_err());
        assert_eq!(std::fs::read(media.join("file")).unwrap(), b"keep");

        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o300)).unwrap();
        let result = unlink_trash(&media.join("file"));
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o700)).unwrap();
        result.unwrap();
        assert!(!media.join("file").exists());
    }

    /// An approval covers the files its proposal was about, not what has taken their place since,
    /// and nothing at all when the proposal does not say what they were like.
    #[tokio::test]
    async fn an_approved_cleanup_leaves_what_took_the_place_of_a_proposed_file() {
        use crate::server::router;
        use crate::server::testing::{owner_token, request, send, state};

        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let root = dir.path().join("Filme");
        let film = root.join("a.mkv");
        std::fs::create_dir_all(&root).unwrap();
        crate::server::testing::write_old(&film, b"film");
        let sql = |statements: &str| {
            let done = state.with_store(|s| s.conn().execute_batch(statements));
            done.unwrap().unwrap();
        };
        sql(&format!(
            "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 0);
             INSERT INTO title (id, kind, name, created_at, updated_at) VALUES (1, 'movie', 'A', 0, 0);
             INSERT INTO media_file (id, library_id, rel_path, size, mtime, streams, match_state, title_id, scanned_at)
                 VALUES (1, 1, 'a.mkv', 4, 0, '[]', 'matched', 1, 0);
             INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                 SELECT id, 1, 100, 100, 1, {} FROM profile;
             INSERT INTO retention_rule (id, name, created_at) VALUES (1, 'Gesehene Filme', 0);",
            root.display(),
            auth::now() - 10 * 86_400
        ));
        let post = async |uri: &str, body: Value| {
            let (_, answer) = send(&app, request("POST", uri, Some(&owner), body)).await;
            answer["command"].clone()
        };
        let approve = async |id: &Value| {
            let uri = format!("/api/v1/commands/{id}/approve");
            post(&uri, json!(null)).await["result"].clone()
        };
        for (meanwhile, trashed) in [("UPDATE media_file SET size = 9", 0), ("", 1)] {
            let body = json!({"kind": "cleanup", "reason": "x", "rule_id": 1});
            let made = post("/api/v1/commands", body).await;
            if !meanwhile.is_empty() {
                // Scanned already: disk and catalog agree on the new file.
                crate::server::testing::write_old(&film, b"nine byte");
                sql(meanwhile);
            }
            let result = approve(&made["id"]).await;
            assert_eq!(result["trashed"], trashed, "{result}");
            assert_eq!(film.exists(), trashed == 0);
        }
        let old = json!({"rule_id": 1, "file_ids": [1]});
        let id = state.with_store(|s| s.propose("cleanup", &old, "x", 1, None));
        let result = approve(&json!(id.unwrap().unwrap())).await;
        assert_eq!(result["code"], "proposal_outdated", "{result}");
    }

    /// ADR 0011: `library.delete` reaches as far as the account's libraries. A co-admin for one
    /// library sees and moves nothing of the others.
    #[tokio::test]
    async fn library_delete_stays_inside_the_libraries_of_the_account() {
        use std::collections::BTreeSet;

        use symmedia_domain::permissions::{Libraries, PermissionSet, Template};

        use crate::accounts::AccountKind;
        use crate::server::router;
        use crate::server::testing::{owner_token, request, send, state};

        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let root = |n: i64| dir.path().join(format!("Filme {n}"));
        let long_ago = auth::now() - 10 * 86_400;
        let helper = state
            .with_store(|s| {
                for n in [1, 2] {
                    std::fs::create_dir_all(root(n)).unwrap();
                    for name in ["due.mkv", "gone.mkv"] {
                        crate::server::testing::write_old(root(n).join(name), b"film");
                    }
                    s.conn()
                        .execute_batch(&format!(
                            "INSERT INTO library (id, name, kind, path, created_at)
                                 VALUES ({n}, 'Filme {n}', 'movie', '{path}', 0);
                             INSERT INTO title (id, kind, name, created_at, updated_at)
                                 VALUES ({n}, 'movie', 'Film {n}', 0, 0);
                             INSERT INTO media_file (id, library_id, rel_path, size, mtime, streams, match_state, title_id, scanned_at)
                                 VALUES ({n}, {n}, 'due.mkv', 4, 0, '[]', 'matched', {n}, 0);
                             INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                                 VALUES (1, {n}, 100, 100, 1, {long_ago});
                             INSERT INTO retention_rule (id, name, library_id, created_at)
                                 VALUES ({n}, 'Regel {n}', {n}, 0);",
                            path = root(n).display()
                        ))
                        .unwrap();
                    let origin = Origin {
                        library_id: Some(n),
                        title_id: Some(n),
                    };
                    trash(s, &root(n), &root(n).join("gone.mkv"), "test", origin).unwrap();
                }
                s.conn()
                    .execute_batch(
                        "INSERT INTO retention_rule (id, name, created_at) VALUES (3, 'Alle', 0);",
                    )
                    .unwrap();
                let rights = PermissionSet {
                    libraries: Libraries::Only(BTreeSet::from([1])),
                    ..Template::CoAdmin.permission_set()
                };
                let id = s
                    .create_account("Helfer", AccountKind::Household, "x", &rights)
                    .unwrap();
                let token = auth::new_token().unwrap();
                s.create_session(id, &token).unwrap();
                token
            })
            .unwrap();
        let call = async |method: &str, uri: &str, token: &str, body: Value| {
            send(&app, request(method, uri, Some(token), body)).await
        };
        let ids = |list: &Value, key: &str| -> Vec<i64> {
            let mut ids: Vec<i64> = list
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v[key].as_i64().unwrap())
                .collect();
            ids.sort_unstable();
            ids
        };

        // What the helper sees: the own library only; the owner sees everything.
        for (token, rules, trash) in [(&owner, vec![1, 2, 3], 2), (&helper, vec![1], 1)] {
            let (_, body) = call("GET", "/api/v1/retention/rules", token, json!(null)).await;
            assert_eq!(ids(&body["rules"], "id"), rules);
            let (_, body) = call("GET", "/api/v1/trash", token, json!(null)).await;
            assert_eq!(body["trash"].as_array().unwrap().len(), trash);
            let (_, body) = call("GET", "/api/v1/journal", token, json!(null)).await;
            assert_eq!(body["journal"].as_array().unwrap().len(), trash);
        }
        let (_, body) = call("GET", "/api/v1/trash", &helper, json!(null)).await;
        assert_eq!(body["trash"][0]["library_id"], 1);
        let mine = body["trash"][0]["journal_id"].as_i64().unwrap();
        let (_, body) = call("GET", "/api/v1/trash", &owner, json!(null)).await;
        let foreign = ids(&body["trash"], "journal_id")
            .into_iter()
            .find(|j| *j != mine)
            .unwrap();
        let (_, page) = crate::server::testing::page(&app, "/manage/cleanup", Some(&helper)).await;
        assert!(page.contains("Regel 1") && page.contains("Film 1"));
        assert!(!page.contains("Regel 2") && !page.contains("Film 2") && !page.contains("Filme 2"));

        // Nothing of the other library, and no rule across all of them.
        let everywhere = json!({"name": "Neu", "library_id": null});
        let elsewhere = json!({"name": "Neu", "library_id": 2});
        let run = "/api/v1/retention/rules";
        for (method, uri, body) in [
            (
                "GET",
                "/api/v1/retention/preview?rule=2".to_owned(),
                json!(null),
            ),
            (
                "GET",
                "/api/v1/retention/preview?rule=3".to_owned(),
                json!(null),
            ),
            ("POST", format!("{run}/2/run"), json!({"files": []})),
            ("POST", format!("{run}/3/run"), json!({"files": []})),
            (
                "PUT",
                format!("{run}/2"),
                json!({"name": "Regel 2", "library_id": 1}),
            ),
            ("PUT", format!("{run}/1"), elsewhere.clone()),
            ("PUT", format!("{run}/1"), everywhere.clone()),
            ("DELETE", format!("{run}/3"), json!(null)),
            ("POST", run.to_owned(), everywhere),
            ("POST", run.to_owned(), elsewhere),
            (
                "POST",
                format!("/api/v1/trash/{foreign}/restore"),
                json!(null),
            ),
            (
                "PUT",
                "/api/v1/titles/2/keep".to_owned(),
                json!({"keep": true}),
            ),
            (
                "POST",
                "/api/v1/commands".to_owned(),
                json!({"kind": "cleanup", "reason": "x", "rule_id": 2}),
            ),
        ] {
            let (status, answer) = call(method, &uri, &helper, body).await;
            assert!(
                status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN,
                "{method} {uri}: {status} {answer}"
            );
        }
        // A proposal by the owner for the other library is not the helper's to approve.
        let (_, made) = call(
            "POST",
            "/api/v1/commands",
            &owner,
            json!({"kind": "cleanup", "reason": "x", "rule_id": 2}),
        )
        .await;
        let id = made["command"]["id"].as_i64().unwrap();
        let uri = format!("/api/v1/commands/{id}/approve");
        // Nor is it once the rule is one for the own library: it still names files of the other.
        for library in [1, 2] {
            let (status, _) = call("POST", &uri, &helper, json!(null)).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let (_, list) = call("GET", "/api/v1/commands", &helper, json!(null)).await;
            assert!(!ids(&list["commands"], "id").contains(&id), "{list}");
            let rule = json!({"name": "Regel 2", "library_id": library});
            let (status, _) = call("PUT", &format!("{run}/2"), &owner, rule).await;
            assert_eq!(status, StatusCode::OK);
        }
        assert!(root(2).join("due.mkv").exists() && !root(2).join("gone.mkv").exists());
        let kept: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT SUM(keep) FROM title", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(kept, 0);

        // A film in both libraries is not the helper's alone: neither to keep nor to let go, and
        // a proposal for both copies stays with somebody who sees both.
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO title (id, kind, name, keep, created_at, updated_at)
                         VALUES (4, 'movie', 'Doppelt', 1, 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, streams, match_state, title_id, scanned_at)
                         VALUES (1, 'doppelt.mkv', 4, 0, '[]', 'matched', 4, 0),
                                (2, 'doppelt.mkv', 4, 0, '[]', 'matched', 4, 0);",
                )
            })
            .unwrap()
            .unwrap();
        let (status, _) = call(
            "PUT",
            "/api/v1/titles/4/keep",
            &helper,
            json!({"keep": false}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        for (title, status) in [(4, StatusCode::NOT_FOUND), (1, StatusCode::OK)] {
            let body =
                json!({"kind": "remove", "reason": "x", "title_id": title, "scope": "files"});
            let (_, made) = call("POST", "/api/v1/commands", &owner, body).await;
            let uri = format!("/api/v1/commands/{}", made["command"]["id"]);
            let (seen, answer) = call("GET", &uri, &helper, json!(null)).await;
            assert_eq!(seen, status, "{answer}");
            let (_, list) = call("GET", "/api/v1/commands", &helper, json!(null)).await;
            let listed =
                ids(&list["commands"], "id").contains(&made["command"]["id"].as_i64().unwrap());
            assert_eq!(listed, status == StatusCode::OK);
        }

        // The own library works as before.
        let (status, _) = call(
            "PUT",
            "/api/v1/titles/1/keep",
            &helper,
            json!({"keep": true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            "PUT",
            "/api/v1/titles/1/keep",
            &helper,
            json!({"keep": false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let uri = "/api/v1/retention/preview?rule=1";
        let (_, shown) = call("GET", uri, &helper, json!(null)).await;
        let files = json!([shown["preview"]["files"][0]["file"]]);
        let uri = format!("{run}/1/run");
        let (status, body) = call("POST", &uri, &helper, json!({ "files": files })).await;
        assert_eq!(
            (status, &body["result"]["trashed"]),
            (StatusCode::OK, &json!(1))
        );
        assert!(!root(1).join("due.mkv").exists());
        let uri = format!("/api/v1/trash/{mine}/restore");
        let (status, _) = call("POST", &uri, &helper, json!(null)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(root(1).join("gone.mkv").exists());
        let body = json!({"name": "Eigene", "library_id": 1});
        let (status, _) = call("POST", run, &helper, body).await;
        assert_eq!(status, StatusCode::CREATED);
    }
}
