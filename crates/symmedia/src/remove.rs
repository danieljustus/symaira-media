//! Removing a title (or one episode) from the disk, from the app (TestFlight feedback).
//!
//! Two scopes: `files` moves the media files into the trash with a journal entry each (ADR 0004,
//! restorable); the title row stays, so history, stars and the "seen" state survive and the title
//! drops out of the library listing only because it has no files left. `forget` does the same and
//! then clears the traces of the caller's *own active profile*: views (local and manual; provider
//! entries are set to "ignored" so the next import does not bring them back), progress, and for a
//! whole title also stars, watchlist and reading position. Other profiles keep theirs.
//!
//! Everything is a command of kind `remove` (ADR 0003). A person with `library.delete` runs it
//! directly through `POST /api/v1/titles/{key}/remove`: the command is recorded and executed in the
//! same request, like a cleanup run by hand. Agent keys can only propose a `files` removal through
//! `POST /api/v1/commands`; it stays `proposed` until a person with `library.delete` approves it.

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::{Libraries, Permission, PermissionSet};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::library::library_scope;
use crate::retention::{Origin, TrashError, trash};
use crate::server::AppState;
use crate::store::{Store, StoreError};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Files to the trash; history, stars and progress of the title stay.
    Files,
    /// Files to the trash and the own profile's traces gone.
    Forget,
}

/// Payload of a `remove` command.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RemovePayload {
    pub title_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_id: Option<i64>,
    pub scope: Scope,
    /// The profile to forget for; set for `forget` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<i64>,
    /// The files it is about; an approval covers no others. Missing in proposals from before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ProposedFile>>,
}

/// A file as it was when its removal was proposed. An approval covers it as long as nothing has
/// changed: SQLite gives the number of a deleted row to the next file, a better version takes the
/// place of an old one, and somebody may have taken a copy back out of the trash.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ProposedFile {
    pub id: i64,
    pub library_id: i64,
    pub rel_path: String,
    pub size: i64,
    pub mtime: i64,
    pub added_at: i64,
}

impl ProposedFile {
    const COLUMNS: &str = "m.id, m.library_id, m.rel_path, m.size, m.mtime, m.added_at";

    fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            library_id: r.get(1)?,
            rel_path: r.get(2)?,
            size: r.get(3)?,
            mtime: r.get(4)?,
            added_at: r.get(5)?,
        })
    }
}

impl Store {
    /// These files as they are now, for a proposal and for its approval.
    pub(crate) fn proposed_files(&self, ids: &[i64]) -> Result<Vec<ProposedFile>, StoreError> {
        let list: Vec<String> = ids.iter().map(i64::to_string).collect();
        let sql = format!(
            "SELECT {} FROM media_file m WHERE m.id IN ({})",
            ProposedFile::COLUMNS,
            list.join(", ")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], ProposedFile::from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// The title must be visible to the caller; an episode must belong to it; removing files needs
/// at least one file in the caller's libraries.
fn validate(
    s: &Store,
    rights: &PermissionSet,
    title_id: i64,
    episode_id: Option<i64>,
    scope: Scope,
) -> Result<(), ApiError> {
    if !s
        .title_visible(title_id, rights)
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::not_found());
    }
    if let Some(episode) = episode_id {
        let belongs = s
            .conn()
            .query_row(
                "SELECT 1 FROM episode WHERE id = ?1 AND title_id = ?2",
                params![episode, title_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(ApiError::internal)?
            .is_some();
        if !belongs {
            return Err(ApiError::invalid(
                "episode_id does not belong to this title",
            ));
        }
    }
    if scope == Scope::Files
        && files_in_scope(s, &rights.libraries, title_id, episode_id)?.is_empty()
    {
        return Err(ApiError::not_found());
    }
    Ok(())
}

struct FileRow {
    file: ProposedFile,
    root: PathBuf,
}

/// The media files of the title (or episode) inside the libraries the caller may see.
fn files_in_scope(
    s: &Store,
    libraries: &Libraries,
    title_id: i64,
    episode_id: Option<i64>,
) -> Result<Vec<FileRow>, ApiError> {
    let sql = format!(
        "SELECT {}, l.path FROM media_file m JOIN library l ON l.id = m.library_id
         WHERE m.title_id = ?1 AND (?2 IS NULL OR m.episode_id = ?2)
           AND m.stream_download_id IS NULL{}
         ORDER BY m.id",
        ProposedFile::COLUMNS,
        library_scope(libraries, "m.library_id")
    );
    let mut stmt = s.conn().prepare(&sql).map_err(ApiError::internal)?;
    let rows = stmt
        .query_map(params![title_id, episode_id], |r| {
            Ok(FileRow {
                file: ProposedFile::from_row(r)?,
                root: PathBuf::from(r.get::<_, String>(6)?),
            })
        })
        .map_err(ApiError::internal)?;
    rows.collect::<Result<_, _>>().map_err(ApiError::internal)
}

/// Whether every file of a `remove` proposal is in a library of the account: an approval takes
/// all or none, and nobody learns of copies elsewhere. Proposals from before name no files; only
/// who sees every library sees them.
pub(crate) fn proposal_in_scope(libraries: &Libraries, payload: &Value) -> bool {
    *libraries == Libraries::All
        || payload["files"]
            .as_array()
            .is_some_and(|files| !files.is_empty() && all_in_scope(libraries, files))
}

/// Whether the files a proposal names ([`ProposedFile`]) are all in libraries of the account.
pub(crate) fn all_in_scope(libraries: &Libraries, files: &[Value]) -> bool {
    let library = |f: &Value| f["library_id"].as_i64();
    files
        .iter()
        .all(|f| library(f).is_some_and(|l| libraries.allows(l)))
}

/// Clears what the profile has on the title (or on one episode of it). Provider entries stay as
/// "ignored" rows so that a later import does not insert them again.
pub fn forget(
    s: &Store,
    profile: i64,
    title_id: i64,
    episode_id: Option<i64>,
) -> Result<(), StoreError> {
    let conn = s.conn();
    conn.execute(
        "DELETE FROM view_event WHERE profile_id = ?1 AND title_id = ?2
         AND (?3 IS NULL OR episode_id = ?3) AND source IN ('local', 'manual')",
        params![profile, title_id, episode_id],
    )?;
    conn.execute(
        "UPDATE view_event SET title_id = NULL, episode_id = NULL, match_state = 'ignored'
         WHERE profile_id = ?1 AND title_id = ?2
         AND (?3 IS NULL OR episode_id = ?3) AND source NOT IN ('local', 'manual')",
        params![profile, title_id, episode_id],
    )?;
    conn.execute(
        "DELETE FROM progress WHERE profile_id = ?1 AND file_id IN
         (SELECT id FROM media_file WHERE title_id = ?2 AND (?3 IS NULL OR episode_id = ?3))",
        params![profile, title_id, episode_id],
    )?;
    conn.execute(
        "DELETE FROM together_member WHERE profile_id = ?1 AND view_id IN
         (SELECT id FROM together_view WHERE title_id = ?2 AND (?3 IS NULL OR episode_id = ?3))",
        params![profile, title_id, episode_id],
    )?;
    conn.execute(
        "DELETE FROM foreign_view WHERE profile_id = ?1 AND title_id = ?2
         AND (?3 IS NULL OR episode_id = ?3)",
        params![profile, title_id, episode_id],
    )?;
    if episode_id.is_none() {
        // Reading position and the reader's marks, notes and bookmarks go with it (D85, D91).
        for table in [
            "title_stars",
            "title_review",
            "watchlist",
            "book_progress",
            "book_annotation",
        ] {
            conn.execute(
                &format!("DELETE FROM {table} WHERE profile_id = ?1 AND title_id = ?2"),
                params![profile, title_id],
            )?;
        }
    }
    Ok(())
}

/// Moves the files to the trash (one journal entry each) and, for `forget`, clears the profile's
/// traces. A file that cannot be moved stays where it is with an open journal entry, one that was
/// replaced since the last scan stays as well, and then nothing is forgotten. Blocking file IO. Returns what happened for the command's record.
pub fn execute(
    s: &Store,
    libraries: &Libraries,
    payload: &RemovePayload,
    reason: &str,
) -> Result<Value, ApiError> {
    let proposed = payload
        .files
        .as_deref()
        .ok_or_else(crate::commands::proposal_outdated)?;
    let mut files = files_in_scope(s, libraries, payload.title_id, payload.episode_id)?;
    files.retain(|f| proposed.contains(&f.file));
    let mut trashed: Vec<i64> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    let mut missing = 0;
    let mut bytes = 0;
    for FileRow { file, root } in files {
        let path = root.join(&file.rel_path);
        if !path.exists() {
            // Gone from the disk already: only the catalog row is stale.
            s.remove_file_row(file.library_id, &file.rel_path)
                .map_err(ApiError::internal)?;
            missing += 1;
            continue;
        }
        if crate::library::replaced_on_disk(&path, file.size, file.mtime) {
            failed.push(json!({ "file_id": file.id, "error": crate::retention::REPLACED }));
            continue;
        }
        let origin = Origin {
            library_id: Some(file.library_id),
            title_id: Some(payload.title_id),
        };
        match trash(s, &root, &path, reason, origin) {
            Ok(journal) => {
                s.remove_file_row(file.library_id, &file.rel_path)
                    .map_err(ApiError::internal)?;
                trashed.push(journal);
                bytes += file.size;
            }
            Err(TrashError::Move { journal, error }) => {
                failed.push(json!({ "file_id": file.id, "journal": journal, "error": error }));
            }
            Err(TrashError::Store(e)) => return Err(ApiError::internal(e)),
        }
    }
    let mut forgotten = false;
    if payload.scope == Scope::Forget && failed.is_empty() {
        let profile = payload
            .profile_id
            .ok_or_else(|| ApiError::invalid("forget needs a profile"))?;
        forget(s, profile, payload.title_id, payload.episode_id).map_err(ApiError::internal)?;
        forgotten = true;
    }
    Ok(json!({
        "trashed": trashed, "bytes": bytes, "failed": failed, "missing": missing,
        "forgotten": forgotten,
    }))
}

/// Claims the proposal exactly once, executes it on a blocking thread in a task of its own (a
/// client that disconnects must not leave a half-done command) and records the outcome.
pub(crate) async fn claim_and_run(
    state: &AppState,
    command_id: i64,
    by: i64,
    libraries: Libraries,
    payload: Value,
) -> Result<(), ApiError> {
    let payload: RemovePayload = serde_json::from_value(payload).map_err(ApiError::internal)?;
    let claimed = state
        .with_store(|s| s.transition(command_id, "proposed", "running", by, None))?
        .map_err(ApiError::internal)?;
    if !claimed {
        return Err(crate::commands::already_decided());
    }
    let worker = state.clone();
    tokio::task::spawn_blocking(move || {
        let outcome =
            worker.with_store(|s| execute(s, &libraries, &payload, "removed from the app"));
        let (final_state, result) = match outcome {
            Ok(Ok(value)) if value["failed"].as_array().is_some_and(Vec::is_empty) => {
                ("executed", value)
            }
            Ok(Ok(value)) => ("failed", value),
            Ok(Err(e)) | Err(e) => (
                "failed",
                json!({ "code": e.code(), "message": e.message() }),
            ),
        };
        let _ = worker
            .with_store(|s| s.transition(command_id, "running", final_state, by, Some(&result)));
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(())
}

/// A `files` proposal through `POST /api/v1/commands` (agents and people); it waits for approval.
/// Forgetting is personal and only goes through the direct route.
pub(crate) fn propose(
    state: &AppState,
    caller: &Caller,
    payload: Value,
    reason: &str,
) -> Result<i64, ApiError> {
    #[derive(Deserialize)]
    struct Proposal {
        title_id: i64,
        episode_id: Option<i64>,
        scope: Scope,
    }
    let p: Proposal =
        serde_json::from_value(payload).map_err(|e| ApiError::invalid(e.to_string()))?;
    if p.scope != Scope::Files {
        return Err(ApiError::invalid(
            "only scope files can be proposed; forget is done by the person in the app",
        ));
    }
    state.with_store(|s| -> Result<i64, ApiError> {
        validate(s, &caller.effective, p.title_id, p.episode_id, p.scope)?;
        let files = files_in_scope(s, &caller.effective.libraries, p.title_id, p.episode_id)?;
        let payload = RemovePayload {
            title_id: p.title_id,
            episode_id: p.episode_id,
            scope: Scope::Files,
            profile_id: None,
            files: Some(files.into_iter().map(|f| f.file).collect()),
        };
        s.propose(
            "remove",
            &serde_json::to_value(payload).map_err(ApiError::internal)?,
            reason,
            caller.account.id,
            caller.agent_key,
        )
        .map_err(ApiError::internal)
    })?
}

#[derive(Deserialize)]
pub(crate) struct RemoveBody {
    scope: String,
    #[serde(default)]
    episode_id: Option<i64>,
}

/// `POST /api/v1/titles/{key}/remove`: a person with `library.delete` removes the files of a
/// title or one episode, optionally forgetting the own profile's history of it.
pub(crate) async fn remove_title(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<RemoveBody>,
) -> Result<Json<Value>, ApiError> {
    // The route already needs the right and rejects agent keys; both are checked again here
    // because this is the one place that deletes.
    if caller.agent_key.is_some() || !caller.effective.has(Permission::LibraryDelete) {
        return Err(ApiError::forbidden());
    }
    let title_id = api::parse_id(&key)?;
    let scope = match body.scope.as_str() {
        "files" => Scope::Files,
        "forget" => Scope::Forget,
        _ => return Err(ApiError::invalid("scope must be files or forget")),
    };
    let profile_id = match scope {
        Scope::Forget => Some(caller.need_profile()?),
        Scope::Files => None,
    };
    let reason = match scope {
        Scope::Files => "removed from the disk in the app",
        Scope::Forget => "removed from the disk and forgotten in the app",
    };
    let by = caller.account.id;
    let libraries = caller.effective.libraries.clone();
    let (id, payload) = state.with_store(|s| -> Result<_, ApiError> {
        validate(s, &caller.effective, title_id, body.episode_id, scope)?;
        let files = files_in_scope(s, &libraries, title_id, body.episode_id)?;
        let payload = serde_json::to_value(RemovePayload {
            title_id,
            episode_id: body.episode_id,
            scope,
            profile_id,
            files: Some(files.into_iter().map(|f| f.file).collect()),
        })
        .map_err(ApiError::internal)?;
        let id = s.propose("remove", &payload, reason, by, None);
        Ok((id.map_err(ApiError::internal)?, payload))
    })??;
    claim_and_run(&state, id, by, libraries, payload).await?;
    let command = state
        .with_store(|s| s.command(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    crate::status::emit(
        &state,
        "proposal",
        json!({ "command_id": id, "kind": "remove", "state": command.state }),
    );
    let result = command.result.unwrap_or(Value::Null);
    Ok(api::ok(json!({
        "command_id": id,
        "state": command.state,
        "trashed": result["trashed"],
        "bytes": result["bytes"],
        "failed": result["failed"],
    })))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use symmedia_domain::permissions::Template;

    use crate::accounts::AccountKind;
    use crate::server::testing::*;
    use crate::server::{AppState, router};

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(app, request(method, uri, Some(token), body)).await
    }

    fn sql(state: &AppState, statements: &str) {
        state
            .with_store(|s| s.conn().execute_batch(statements))
            .unwrap()
            .unwrap();
    }

    fn urmel() -> Value {
        json!({"kind": "remove", "reason": "space needed", "title_id": 1, "scope": "files"})
    }

    fn count(state: &AppState, query: &str) -> i64 {
        state
            .with_store(|s| s.conn().query_row(query, [], |r| r.get(0)))
            .unwrap()
            .unwrap()
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        media: tempfile::TempDir,
        state: AppState,
        app: Router,
        owner: String,
        profile: i64,
        other_profile: i64,
    }

    /// Movie 1 `Urmel` (file 1), series 2 `Serie` with episodes 1 and 2 (files 2 and 3) and
    /// episode 3 of the other series 4; the owner has a second profile.
    async fn fixture() -> Fixture {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let root = media.path();
        std::fs::create_dir_all(root.join("Urmel")).unwrap();
        crate::server::testing::write_old(root.join("Urmel/u.mkv"), b"urmel");
        std::fs::create_dir_all(root.join("Serie")).unwrap();
        crate::server::testing::write_old(root.join("Serie/s01e01.mkv"), b"eins");
        crate::server::testing::write_old(root.join("Serie/s01e02.mkv"), b"zwei!");
        sql(
            &state,
            &format!(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 0);
                 INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                   (1, 'movie', 'Urmel', 1996, 0, 0), (2, 'series', 'Serie', 2001, 0, 0),
                   (4, 'series', 'Andere', 2002, 0, 0);
                 INSERT INTO episode (id, title_id, season, number) VALUES
                   (1, 2, 1, 1), (2, 2, 1, 2), (3, 4, 1, 1);
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, episode_id, match_state) VALUES
                   (1, 1, 'Urmel/u.mkv', 5, 0, 0, 1, NULL, 'matched'),
                   (2, 1, 'Serie/s01e01.mkv', 4, 0, 0, 2, 1, 'matched'),
                   (3, 1, 'Serie/s01e02.mkv', 5, 0, 0, 2, 2, 'matched');",
                root.display()
            ),
        );
        let (_, me) = call(&app, "GET", "/api/v1/me", &owner, json!(null)).await;
        let profile = me["profile_id"].as_i64().unwrap();
        sql(
            &state,
            &format!(
                "INSERT INTO profile (account_id, name) SELECT account_id, 'Zweit' FROM profile WHERE id = {profile};"
            ),
        );
        let other_profile = count(&state, "SELECT MAX(id) FROM profile");
        assert_ne!(profile, other_profile);
        Fixture {
            _dir: dir,
            media,
            state,
            app,
            owner,
            profile,
            other_profile,
        }
    }

    /// Views, stars, watchlist, reading position and progress of both profiles on title 1,
    /// plus a provider view and a view of each episode of title 2.
    fn seed_traces(f: &Fixture) {
        let (p, o) = (f.profile, f.other_profile);
        sql(
            &f.state,
            &format!(
                "INSERT INTO view_event (profile_id, title_id, episode_id, source, item_key, watched_at) VALUES
                   ({p}, 1, NULL, 'local', 'file:1', 1000), ({o}, 1, NULL, 'local', 'file:1', 1001),
                   ({p}, 1, NULL, 'manual', 'title:1', 1002), ({o}, 1, NULL, 'manual', 'title:1', 1003),
                   ({p}, 1, NULL, 'trakt', 'tr:1', 1004), ({o}, 1, NULL, 'trakt', 'tr:1', 1005),
                   ({p}, 2, 1, 'local', 'file:2', 1006), ({p}, 2, 2, 'local', 'file:3', 1007);
                 INSERT INTO title_stars (profile_id, title_id, stars, updated_at) VALUES
                   ({p}, 1, 5, 0), ({o}, 1, 4, 0), ({p}, 2, 3, 0);
                 INSERT INTO title_review (profile_id, title_id, aspects, note, updated_at) VALUES
                   ({p}, 1, '{{}}', 'x', 0), ({o}, 1, '{{}}', 'x', 0);
                 INSERT INTO watchlist (profile_id, title_id, added_at) VALUES ({p}, 1, 0), ({o}, 1, 0);
                 INSERT INTO book_progress (profile_id, title_id, format, locator, fraction, updated_at) VALUES
                   ({p}, 1, 'ebook', 'x', 0.5, 0), ({o}, 1, 'ebook', 'x', 0.25, 0);
                 INSERT INTO book_annotation (profile_id, id, title_id, kind, locator, created_at, updated_at) VALUES
                   ({p}, '3f2504e0-4f89-11d3-9a0c-0305e82c3301', 1, 'highlight', '{{}}', 0, 0),
                   ({o}, '3f2504e0-4f89-11d3-9a0c-0305e82c3301', 1, 'highlight', '{{}}', 0, 0);
                 INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at) VALUES
                   ({p}, 1, 10, 100, 0, 0), ({o}, 1, 20, 100, 0, 0);"
            ),
        );
    }

    fn rows(f: &Fixture, table: &str, profile: i64, title: i64) -> i64 {
        count(
            &f.state,
            &format!(
                "SELECT COUNT(*) FROM {table} WHERE profile_id = {profile} AND title_id = {title}"
            ),
        )
    }

    fn remove_uri(title: i64) -> String {
        format!("/api/v1/titles/{title}/remove")
    }

    #[tokio::test]
    async fn files_scope_trashes_with_journal_and_keeps_history_and_stars() {
        let f = fixture().await;
        seed_traces(&f);
        let (status, body) = call(
            &f.app,
            "POST",
            &remove_uri(1),
            &f.owner,
            json!({"scope": "files"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // The app learns from /me that this account may delete.
        let (_, me) = call(&f.app, "GET", "/api/v1/me", &f.owner, json!(null)).await;
        assert!(
            me["permissions"]["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("library.delete"))
        );
        assert_eq!(body["state"], "executed");
        assert_eq!(body["bytes"], 5);
        let trashed = body["trashed"].as_array().unwrap();
        assert_eq!(trashed.len(), 1);
        let journal = trashed[0].as_i64().unwrap();

        // The file is in the trash, journalled and restorable; the catalog row is gone.
        assert!(!f.media.path().join("Urmel/u.mkv").exists());
        assert!(
            f.media
                .path()
                .join(format!(".symmedia-trash/{journal}/u.mkv"))
                .exists()
        );
        let (ops, state): (String, String) = f
            .state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT operation, state FROM journal WHERE id = ?1",
                    [journal],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!((ops.as_str(), state.as_str()), ("trash", "done"));
        assert_eq!(
            count(
                &f.state,
                &format!(
                    "SELECT COUNT(*) FROM trash_item WHERE journal_id = {journal} AND state = 'trashed' AND title_id = 1"
                )
            ),
            1
        );
        assert_eq!(
            count(&f.state, "SELECT COUNT(*) FROM media_file WHERE id = 1"),
            0
        );
        assert_eq!(
            count(
                &f.state,
                "SELECT COUNT(*) FROM command WHERE kind = 'remove' AND state = 'executed'"
            ),
            1
        );

        // Gone from the library, still in the history with its stars.
        let (_, titles) = call(&f.app, "GET", "/api/v1/titles", &f.owner, json!(null)).await;
        let names: Vec<&str> = titles["titles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(!names.contains(&"Urmel"), "{names:?}");
        let (_, history) = call(&f.app, "GET", "/api/v1/history", &f.owner, json!(null)).await;
        let item = history["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["title_id"] == 1)
            .unwrap_or_else(|| panic!("title 1 stays in the history: {history}"));
        assert_eq!(item["name"], "Urmel");
        assert_eq!(item["in_library"], false);
        assert_eq!(item["stars"], 5);
        assert_eq!(item["on_watchlist"], true);
        assert_eq!(rows(&f, "view_event", f.profile, 1), 3);

        // The trash restores it like any other.
        let (status, body) = call(
            &f.app,
            "POST",
            &format!("/api/v1/trash/{journal}/restore"),
            &f.owner,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(f.media.path().join("Urmel/u.mkv").exists());
    }

    #[tokio::test]
    async fn forget_clears_only_the_callers_profile() {
        let f = fixture().await;
        seed_traces(&f);
        let (status, body) = call(
            &f.app,
            "POST",
            &remove_uri(1),
            &f.owner,
            json!({"scope": "forget"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "executed");
        assert_eq!(body["trashed"].as_array().unwrap().len(), 1);

        // Nothing of the caller's profile is left on the title ...
        for table in [
            "view_event",
            "title_stars",
            "title_review",
            "watchlist",
            "book_progress",
            "book_annotation",
        ] {
            assert_eq!(rows(&f, table, f.profile, 1), 0, "{table}");
        }
        assert_eq!(
            count(
                &f.state,
                &format!(
                    "SELECT COUNT(*) FROM progress WHERE profile_id = {}",
                    f.profile
                )
            ),
            0
        );
        let (_, history) = call(&f.app, "GET", "/api/v1/history", &f.owner, json!(null)).await;
        assert!(
            history["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| i["title_id"] != 1),
            "{history}"
        );
        // ... the provider entry stays as an ignored row, so a re-import does not revive it ...
        assert_eq!(
            count(
                &f.state,
                &format!(
                    "SELECT COUNT(*) FROM view_event WHERE profile_id = {} AND source = 'trakt' AND match_state = 'ignored' AND title_id IS NULL",
                    f.profile
                )
            ),
            1
        );
        // ... and the other profile keeps its history, stars, list, reading position and marks.
        assert_eq!(rows(&f, "view_event", f.other_profile, 1), 3);
        assert_eq!(rows(&f, "title_stars", f.other_profile, 1), 1);
        assert_eq!(rows(&f, "title_review", f.other_profile, 1), 1);
        assert_eq!(rows(&f, "watchlist", f.other_profile, 1), 1);
        assert_eq!(rows(&f, "book_progress", f.other_profile, 1), 1);
        assert_eq!(rows(&f, "book_annotation", f.other_profile, 1), 1);
        // The stars of the caller on another title are untouched.
        assert_eq!(rows(&f, "title_stars", f.profile, 2), 1);
    }

    #[tokio::test]
    async fn without_library_delete_it_is_forbidden_and_nothing_moves() {
        let f = fixture().await;
        let guest = f
            .state
            .with_store(|s| {
                s.create_account(
                    "Gast",
                    AccountKind::Guest,
                    "x",
                    &Template::WatchAndRequest.permission_set(),
                )
            })
            .unwrap()
            .unwrap();
        let token = crate::auth::new_token().unwrap();
        f.state
            .with_store(|s| s.create_session(guest, &token))
            .unwrap()
            .unwrap();
        let (status, _) = call(
            &f.app,
            "POST",
            &remove_uri(1),
            &token,
            json!({"scope": "files"}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(f.media.path().join("Urmel/u.mkv").exists());
        assert_eq!(
            count(
                &f.state,
                "SELECT COUNT(*) FROM command WHERE kind = 'remove'"
            ),
            0
        );
        assert_eq!(count(&f.state, "SELECT COUNT(*) FROM journal"), 0);
    }

    #[tokio::test]
    async fn an_agent_key_can_only_propose_and_only_a_person_approves() {
        let f = fixture().await;
        let (_, agent) = f
            .state
            .with_store(|s| s.create_agent_key(1, "bot"))
            .unwrap()
            .unwrap()
            .unwrap();
        // The direct route is closed to agent keys.
        let (status, body) = call(
            &f.app,
            "POST",
            &remove_uri(1),
            &agent,
            json!({"scope": "files"}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        // A proposal stays proposed; forgetting cannot be proposed at all.
        let (status, body) = call(
            &f.app,
            "POST",
            "/api/v1/commands",
            &agent,
            json!({"kind": "remove", "reason": "watched, space needed", "title_id": 1, "scope": "files"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["command"]["state"], "proposed");
        assert_eq!(body["command"]["via_agent"], true);
        let id = body["command"]["id"].as_i64().unwrap();
        assert!(f.media.path().join("Urmel/u.mkv").exists());
        let (status, _) = call(
            &f.app,
            "POST",
            "/api/v1/commands",
            &agent,
            json!({"kind": "remove", "reason": "x", "title_id": 1, "scope": "forget"}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // The agent cannot approve; the owner can, and then the file goes to the trash.
        let uri = format!("/api/v1/commands/{id}/approve");
        let (status, _) = call(&f.app, "POST", &uri, &agent, json!(null)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(f.media.path().join("Urmel/u.mkv").exists());
        let (status, body) = call(&f.app, "POST", &uri, &f.owner, json!(null)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["command"]["state"], "executed");
        assert!(!f.media.path().join("Urmel/u.mkv").exists());
        assert_eq!(
            count(
                &f.state,
                "SELECT COUNT(*) FROM trash_item WHERE state = 'trashed'"
            ),
            1
        );
    }

    /// The approval covers the files the proposal was about: a copy that arrived in between is
    /// nothing anybody has agreed to.
    #[tokio::test]
    async fn an_approval_leaves_files_added_after_the_proposal() {
        let f = fixture().await;
        let (status, body) = call(&f.app, "POST", "/api/v1/commands", &f.owner, urmel()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["command"]["id"].as_i64().unwrap();
        std::fs::write(f.media.path().join("Urmel/4k.mkv"), b"urmel 4k").unwrap();
        sql(
            &f.state,
            "INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state)
                 VALUES (9, 1, 'Urmel/4k.mkv', 8, 0, 0, 1, 'matched');",
        );
        let uri = format!("/api/v1/commands/{id}/approve");
        let (status, body) = call(&f.app, "POST", &uri, &f.owner, json!(null)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["command"]["state"], "executed");
        assert!(!f.media.path().join("Urmel/u.mkv").exists());
        assert!(f.media.path().join("Urmel/4k.mkv").exists());
        assert_eq!(
            count(
                &f.state,
                "SELECT COUNT(*) FROM media_file WHERE title_id = 1"
            ),
            1
        );
    }

    /// Nor does it cover what has taken the place of a proposed file: SQLite gives the number of
    /// the last row to the next one, a better version may have the same path, and a copy taken out
    /// of the trash is the same file, but one somebody wants.
    #[tokio::test]
    async fn an_approval_leaves_what_took_the_place_of_a_proposed_file() {
        for replaced in [
            "DELETE FROM media_file WHERE id >= 1;
             INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, match_state)
                 VALUES (1, 'Urmel/4k.mkv', 8, 5, 0, 1, 'matched');",
            "DELETE FROM media_file WHERE id >= 1;
             INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, match_state)
                 VALUES (1, 'Urmel/4k.mkv', 5, 0, 0, 1, 'matched');",
            "UPDATE media_file SET size = 8, mtime = 5 WHERE id = 1;",
            "UPDATE media_file SET added_at = 7 WHERE id = 1;",
        ] {
            let f = fixture().await;
            let (_, body) = call(&f.app, "POST", "/api/v1/commands", &f.owner, urmel()).await;
            let id = body["command"]["id"].as_i64().unwrap();
            std::fs::write(f.media.path().join("Urmel/4k.mkv"), b"urmel 4k").unwrap();
            sql(&f.state, replaced);
            assert_eq!(count(&f.state, "SELECT id FROM media_file WHERE title_id = 1"), 1);
            let uri = format!("/api/v1/commands/{id}/approve");
            let (status, body) = call(&f.app, "POST", &uri, &f.owner, json!(null)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["command"]["result"]["trashed"], json!([]), "{body}");
            assert_eq!(count(&f.state, "SELECT id FROM media_file WHERE title_id = 1"), 1);
        }
    }

    /// The better version is there already, but no scan has seen it.
    #[tokio::test]
    async fn an_approval_leaves_a_file_replaced_since_the_last_scan() {
        let f = fixture().await;
        let (_, body) = call(&f.app, "POST", "/api/v1/commands", &f.owner, urmel()).await;
        let id = body["command"]["id"].as_i64().unwrap();
        let film = f.media.path().join("Urmel/u.mkv");
        std::fs::write(&film, b"besser").unwrap();
        let uri = format!("/api/v1/commands/{id}/approve");
        let (_, body) = call(&f.app, "POST", &uri, &f.owner, json!(null)).await;
        assert_eq!(body["command"]["state"], "failed", "{body}");
        assert_eq!(body["command"]["result"]["failed"][0]["file_id"], 1);
        assert_eq!(std::fs::read(&film).unwrap(), b"besser");
    }

    /// A proposal of a version that did not write down the files says too little to delete by.
    #[tokio::test]
    async fn a_proposal_without_files_removes_nothing() {
        let f = fixture().await;
        let old = json!({"title_id": 1, "scope": "files"});
        let id = f
            .state
            .with_store(|s| s.propose("remove", &old, "x", 1, None));
        let uri = format!("/api/v1/commands/{}/approve", id.unwrap().unwrap());
        let (_, body) = call(&f.app, "POST", &uri, &f.owner, json!(null)).await;
        assert_eq!(body["command"]["state"], "failed", "{body}");
        assert_eq!(body["command"]["result"]["code"], "proposal_outdated");
        assert!(f.media.path().join("Urmel/u.mkv").exists());
    }

    #[tokio::test]
    async fn an_episode_removes_only_its_own_files() {
        let f = fixture().await;
        seed_traces(&f);
        let (status, body) = call(
            &f.app,
            "POST",
            &remove_uri(2),
            &f.owner,
            json!({"scope": "forget", "episode_id": 1}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["trashed"].as_array().unwrap().len(), 1);
        assert_eq!(body["bytes"], 4);
        assert!(!f.media.path().join("Serie/s01e01.mkv").exists());
        assert!(f.media.path().join("Serie/s01e02.mkv").exists());
        // The series is still in the library with the other episode.
        let (_, titles) = call(&f.app, "GET", "/api/v1/titles", &f.owner, json!(null)).await;
        assert!(
            titles["titles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "Serie")
        );
        // Only the views of that episode are gone; the stars of the series stay.
        assert_eq!(
            count(
                &f.state,
                &format!(
                    "SELECT COUNT(*) FROM view_event WHERE profile_id = {} AND title_id = 2",
                    f.profile
                )
            ),
            1
        );
        assert_eq!(rows(&f, "title_stars", f.profile, 2), 1);
    }

    #[tokio::test]
    async fn bad_requests_are_rejected_before_anything_moves() {
        let f = fixture().await;
        let post = |uri: String, body: Value| {
            let (app, owner) = (f.app.clone(), f.owner.clone());
            async move { call(&app, "POST", &uri, &owner, body).await }
        };
        assert_eq!(
            post(remove_uri(1), json!({"scope": "everything"})).await.0,
            StatusCode::BAD_REQUEST
        );
        assert!(post(remove_uri(1), json!({})).await.0.is_client_error());
        // An episode of another title, and an episode of a movie.
        assert_eq!(
            post(remove_uri(2), json!({"scope": "files", "episode_id": 3}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post(remove_uri(1), json!({"scope": "files", "episode_id": 1}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        // Unknown title, and a title without files in the libraries.
        assert_eq!(
            post(remove_uri(99), json!({"scope": "files"})).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post(remove_uri(4), json!({"scope": "files"})).await.0,
            StatusCode::NOT_FOUND
        );
        assert!(f.media.path().join("Urmel/u.mkv").exists());
        assert_eq!(count(&f.state, "SELECT COUNT(*) FROM journal"), 0);
    }
}
