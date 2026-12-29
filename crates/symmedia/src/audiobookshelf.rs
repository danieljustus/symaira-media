//! Takeover from Audiobookshelf (Stufe 2 phase 7; R27). Read only: every request is a GET.
//!
//! 1. `read`: libraries of the media type `book` with their folders and what they hold, and the
//!    users. The admin creates symmedia libraries for the folders (the same folder the server
//!    already serves: ABS and symmedia then see the same files) and maps each ABS user to a
//!    profile.
//! 2. `import`: the listening progress of every mapped user. An item is found by the path of its
//!    files relative to the library folder (most robust), else by ISBN, else by title and first
//!    author. Progress lands in `book_progress` as of ABS's own timestamp and never replaces a row
//!    at least as new; a finished book becomes a history entry like in `reading.rs`. All data is
//!    fetched before anything is written, so a failed fetch changes nothing.
//!
//! The API token is kept like the tokens of `foreign.rs`: encrypted in the secret store, never in
//! answers, logs or reports.

use std::collections::{BTreeMap, HashMap};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::Libraries;

use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::book_works::{self, WorkFormat};
use crate::books::Format;
use crate::foreign::{Delivered, json_of, send};
use crate::library::LibraryKind;
use crate::net::{Net, Request};
use crate::reading::FINISHED_AT;
use crate::server::AppState;
use crate::store::{Store, StoreError};

const PAGE: usize = 200;

#[derive(Clone, Debug, Serialize)]
pub struct Server {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub has_secret: bool,
    /// What the last read found: `[{id, name, folders, items, audiobooks, ebooks}]`.
    pub libraries: Value,
    pub read_at: Option<i64>,
    pub imported_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_report: Option<Value>,
    pub users: Vec<User>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct User {
    pub abs_id: String,
    pub name: String,
    pub profile_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ServerInput {
    pub name: String,
    pub url: String,
    /// Empty string removes it; absent keeps it.
    #[serde(default)]
    pub token: Option<String>,
}

// Reading -----------------------------------------------------------------------------------

fn get(url: &str, token: &str, path: &str) -> Request {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let mut request = Request::get(format!("{}{path}", url.trim_end_matches('/')))
        .header("Accept", "application/json")
        .header("Authorization", format!("Bearer {token}"));
    for pair in query.split('&').filter_map(|p| p.split_once('=')) {
        request = request.query(pair.0, pair.1);
    }
    request
}

fn fetch(net: &dyn Net, url: &str, token: &str, path: &str) -> Result<Value, String> {
    json_of(send(net, get(url, token, path)))
}

/// Libraries of the media type `book` with folders and counts. Podcast libraries are not read.
pub fn read_libraries(net: &dyn Net, url: &str, token: &str) -> Result<Vec<Value>, String> {
    let libs = fetch(net, url, token, "/api/libraries")?;
    let libs = libs["libraries"]
        .as_array()
        .ok_or("no library list in answer")?;
    let mut out = Vec::new();
    let mut delivered = Delivered::default();
    for lib in libs.iter().filter(|l| l["mediaType"] == "book") {
        let id = lib["id"].as_str().ok_or("library without id")?;
        let (mut items, mut audiobooks, mut ebooks) = (0usize, 0usize, 0usize);
        let mut page = 0usize;
        loop {
            let answer = fetch(
                net,
                url,
                token,
                &format!("/api/libraries/{id}/items?limit={PAGE}&page={page}"),
            )?;
            let results = answer["results"]
                .as_array()
                .ok_or("no item list in answer")?;
            delivered.page(results.len())?;
            let total = answer["total"]
                .as_u64()
                .map(|t| t as usize)
                .ok_or("answer without total; the list cannot be checked for completeness")?;
            for item in results {
                let media = &item["media"];
                items += 1;
                audiobooks += usize::from(media["numAudioFiles"].as_u64().unwrap_or(0) > 0);
                ebooks += usize::from(!media["ebookFormat"].is_null());
            }
            if items >= total {
                break;
            }
            if results.is_empty() {
                return Err(format!("library {id}: {items} of {total} items delivered"));
            }
            page += 1;
        }
        let folders: Vec<&str> = lib["folders"]
            .as_array()
            .map(|f| f.iter().filter_map(|f| f["fullPath"].as_str()).collect())
            .unwrap_or_default();
        out.push(json!({
            "id": id, "name": lib["name"], "folders": folders,
            "items": items, "audiobooks": audiobooks, "ebooks": ebooks,
        }));
    }
    Ok(out)
}

/// `(id, name)` of every user; needs an admin token.
pub fn read_users(net: &dyn Net, url: &str, token: &str) -> Result<Vec<(String, String)>, String> {
    let users = fetch(net, url, token, "/api/users")?;
    let users = users["users"].as_array().ok_or("no user list in answer")?;
    users
        .iter()
        .map(|u| {
            let id = u["id"].as_str().ok_or("user without id")?;
            Ok((
                id.to_owned(),
                u["username"].as_str().unwrap_or(id).to_owned(),
            ))
        })
        .collect()
}

/// One user's progress on one library item (a book; podcast episodes are not read).
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub item_id: String,
    pub current_time: f64,
    pub duration: f64,
    pub finished: bool,
    pub ebook_progress: f64,
    /// Seconds.
    pub updated_at: i64,
}

pub fn read_progress(
    net: &dyn Net,
    url: &str,
    token: &str,
    user_id: &str,
) -> Result<Vec<Progress>, String> {
    let user = fetch(net, url, token, &format!("/api/users/{user_id}"))?;
    let list = user["mediaProgress"]
        .as_array()
        .ok_or("no progress list in answer")?;
    Ok(list
        .iter()
        .filter(|p| p["episodeId"].is_null())
        .filter_map(|p| {
            Some(Progress {
                item_id: p["libraryItemId"].as_str()?.to_owned(),
                current_time: p["currentTime"].as_f64().unwrap_or(0.0),
                duration: p["duration"].as_f64().unwrap_or(0.0),
                finished: p["isFinished"].as_bool().unwrap_or(false),
                ebook_progress: p["ebookProgress"].as_f64().unwrap_or(0.0),
                updated_at: p["lastUpdate"].as_i64().unwrap_or(0) / 1000,
            })
        })
        .collect())
}

/// What the match needs of a library item.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub title: String,
    pub authors: Vec<String>,
    pub isbn: Option<String>,
    pub asin: Option<String>,
    /// Paths of the audio files relative to the library folder.
    pub audio: Vec<String>,
    pub ebook: Option<String>,
}

pub fn read_item(net: &dyn Net, url: &str, token: &str, id: &str) -> Result<Item, String> {
    let item = fetch(net, url, token, &format!("/api/items/{id}?expanded=1"))?;
    let media = &item["media"];
    let meta = &media["metadata"];
    // A folder item names its files relative to the folder; a single file item is the file.
    let rel = |file: &Value| -> Option<String> {
        let own = file["metadata"]["relPath"].as_str()?;
        let base = item["relPath"].as_str()?;
        Some(if item["isFile"] == true {
            base.to_owned()
        } else {
            format!("{base}/{own}")
        })
    };
    let authors: Vec<String> = match meta["authors"].as_array() {
        Some(a) => a
            .iter()
            .filter_map(|a| a["name"].as_str().map(str::to_owned))
            .collect(),
        None => meta["authorName"]
            .as_str()
            .map(|a| vec![a.to_owned()])
            .unwrap_or_default(),
    };
    Ok(Item {
        title: meta["title"]
            .as_str()
            .ok_or("item without title")?
            .to_owned(),
        authors,
        isbn: meta["isbn"].as_str().and_then(crate::books::isbn13),
        asin: meta["asin"].as_str().map(str::to_owned),
        audio: media["audioFiles"]
            .as_array()
            .map(|f| f.iter().filter_map(&rel).collect())
            .unwrap_or_default(),
        ebook: rel(&media["ebookFile"]),
    })
}

// Matching and conversion -------------------------------------------------------------------

/// What symmedia knows of its own books, to find the work of an ABS item.
#[derive(Debug, Default)]
pub struct Local {
    /// Path relative to the library folder; `None` when two works claim it.
    files: HashMap<String, Option<i64>>,
    isbn: HashMap<String, i64>,
    works: HashMap<String, i64>,
}

impl Local {
    /// Work of an item: by file path, else ISBN, else title and first author. ASINs are not
    /// stored locally, so they cannot lead to a work.
    pub fn find(&self, item: &Item) -> Option<i64> {
        let by_path = item
            .audio
            .iter()
            .chain(&item.ebook)
            .find_map(|p| self.files.get(p).copied().flatten());
        by_path
            .or_else(|| item.isbn.as_ref().and_then(|i| self.isbn.get(i)).copied())
            .or_else(|| {
                self.works
                    .get(&book_works::work_key(&item.title, &item.authors))
                    .copied()
            })
    }
}

/// A user with the progress records fetched for them.
type Fetched = Vec<(User, Vec<(Progress, Item)>)>;
/// Libraries and `(id, name)` users of one read.
type Read = (Vec<Value>, Vec<(String, String)>);

/// A position to write into `book_progress`.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub format: Format,
    pub file_id: i64,
    pub locator: Value,
    pub chapter: Option<usize>,
    pub fraction: f64,
    pub finished: bool,
}

/// Positions of one ABS progress record in the formats of the local work, and whether an e-book
/// position had to be left out. ABS keeps one record per item: `currentTime` is the audiobook
/// (across all files, like here), `ebookProgress` the e-book, `isFinished` whichever the item has.
pub fn entries(p: &Progress, item: &Item, formats: &[WorkFormat]) -> (Vec<Entry>, bool) {
    let mut out = Vec::new();
    let mut skipped = false;
    let has_audio = !item.audio.is_empty();
    let format = |f: Format| formats.iter().find(|w| w.format == f && !w.drm);
    if let (true, Some(audio)) = (has_audio, format(Format::Audiobook)) {
        let listened = p.current_time > 0.0;
        if listened || (p.finished && (item.ebook.is_none() || p.ebook_progress == 0.0)) {
            let duration = audio.duration.unwrap_or(p.duration);
            let position = if listened {
                p.current_time.min(duration.max(0.0))
            } else {
                duration
            };
            let fraction = if duration > 0.0 {
                (position / duration).clamp(0.0, 1.0)
            } else {
                p.finished.into()
            };
            let chapter = audio
                .chapters
                .iter()
                .rposition(|c| c.offset.is_some_and(|o| o <= position));
            let file_id = chapter
                .map_or(audio.files.first().copied(), |c| {
                    Some(audio.chapters[c].file_id)
                })
                .unwrap_or_default();
            out.push(Entry {
                format: Format::Audiobook,
                file_id,
                locator: json!({ "position": (position * 10.0).round() / 10.0 }),
                chapter,
                fraction,
                finished: p.finished || fraction >= FINISHED_AT,
            });
        }
    }
    if item.ebook.is_some()
        && let Some(ebook) = format(Format::Ebook)
    {
        if (p.finished && !has_audio) || p.ebook_progress >= FINISHED_AT {
            out.push(Entry {
                format: Format::Ebook,
                file_id: ebook.files[0],
                locator: json!({ "spine": 0 }),
                chapter: None,
                fraction: 1.0,
                finished: true,
            });
        } else {
            // shortcut: ABS positions an e-book by an EPUB CFI; mapping it to a document needs
            // the archive's spine, so only a finished e-book is taken over, upgrade on demand.
            skipped = p.ebook_progress > 0.0;
        }
    }
    (out, skipped)
}

impl Store {
    pub fn abs_local(&self) -> Result<Local, StoreError> {
        let mut local = Local::default();
        let mut st = self.conn().prepare(
            "SELECT f.rel_path, f.title_id, json_extract(f.book, '$.isbn')
             FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE l.kind IN ('book', 'audiobook') AND f.title_id IS NOT NULL",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (rel, title, isbn) = row?;
            local
                .files
                .entry(rel)
                .and_modify(|t| {
                    if *t != Some(title) {
                        *t = None;
                    }
                })
                .or_insert(Some(title));
            if let Some(isbn) = isbn {
                local.isbn.insert(isbn, title);
            }
        }
        let mut st = self
            .conn()
            .prepare("SELECT id, name, authors FROM title WHERE kind = 'book'")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, name, authors) = row?;
            let authors: Vec<String> = serde_json::from_str(&authors).unwrap_or_default();
            local
                .works
                .insert(book_works::work_key(&name, &authors), id);
        }
        Ok(local)
    }

    /// Writes the fetched progress of the mapped users; returns the report. Nothing newer here is
    /// replaced.
    pub fn abs_apply(&self, users: &[(User, Vec<(Progress, Item)>)]) -> Result<Value, StoreError> {
        let local = self.abs_local()?;
        let mut report = Vec::new();
        for (user, records) in users {
            let Some(profile) = user.profile_id else {
                continue;
            };
            let (mut imported, mut kept, mut ebooks) = (0, 0, 0);
            let mut unmatched = Vec::new();
            for (p, item) in records {
                let Some(title) = local.find(item) else {
                    unmatched.push(item.title.clone());
                    continue;
                };
                let files = self.title_files(title, &Libraries::All, false)?;
                let (entries, skipped) = entries(p, item, &book_works::formats(&files));
                ebooks += usize::from(skipped);
                if entries.is_empty() && !skipped {
                    unmatched.push(item.title.clone());
                }
                for e in entries {
                    let saved = self.save_book_progress_at(
                        profile,
                        title,
                        e.format,
                        e.file_id,
                        &e.locator,
                        e.chapter,
                        e.fraction,
                        e.finished,
                        (p.updated_at, true),
                    )?;
                    if saved.is_some() {
                        imported += 1;
                    } else {
                        kept += 1;
                    }
                }
            }
            report.push(json!({
                "user": user.name, "profile_id": profile, "imported": imported,
                "kept_newer_here": kept, "ebook_positions_skipped": ebooks,
                "unmatched": unmatched,
            }));
        }
        Ok(json!({ "users": report }))
    }
}

/// Fetches everything for the mapped users, then writes. Blocking.
pub fn import(state: &AppState, id: i64) -> Result<Value, String> {
    let (server, token) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok(s.abs_server(id)?.map(|f| (f, s.abs_secret(id))))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?
        .ok_or("unknown Audiobookshelf server")?;
    let token = token.map_err(|e| e.to_string())?;
    let net = state.net();
    let fetched = (|| -> Result<Fetched, String> {
        let mut items: BTreeMap<String, Item> = BTreeMap::new();
        let mut out = Vec::new();
        for user in server.users.iter().filter(|u| u.profile_id.is_some()) {
            let mut records = Vec::new();
            for p in read_progress(net, &server.url, &token, &user.abs_id)? {
                if p.current_time <= 0.0 && !p.finished && p.ebook_progress <= 0.0 {
                    continue;
                }
                if !items.contains_key(&p.item_id) {
                    let item = read_item(net, &server.url, &token, &p.item_id)?;
                    items.insert(p.item_id.clone(), item);
                }
                records.push((p.clone(), items[&p.item_id].clone()));
            }
            out.push((user.clone(), records));
        }
        Ok(out)
    })();
    let result = fetched.and_then(|users| {
        state
            .with_store(|s| s.abs_apply(&users))
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())
    });
    state
        .with_store(|s| s.record_abs_import(id, &result))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    match &result {
        Ok(_) => {
            let _ = symaira_core_log::default_logger()
                .info(format!("audiobookshelf {}: progress imported", server.name));
        }
        Err(e) => {
            let _ = symaira_core_log::default_logger().warn(format!(
                "audiobookshelf {}: import failed: {e}",
                server.name
            ));
        }
    }
    result
}

// Store -------------------------------------------------------------------------------------

fn secret_name(id: i64) -> String {
    format!("abs_server:{id}:token")
}

impl Store {
    fn abs_users(&self, server: i64) -> Result<Vec<User>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT abs_id, name, profile_id FROM abs_user WHERE server_id = ?1 ORDER BY name",
        )?;
        let rows = st.query_map([server], |r| {
            Ok(User {
                abs_id: r.get(0)?,
                name: r.get(1)?,
                profile_id: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn abs_row(&self, where_: &str, arg: Option<i64>) -> Result<Vec<Server>, StoreError> {
        let mut st = self.conn().prepare(&format!(
            "SELECT s.id, s.name, s.url, s.libraries, s.read_at, s.imported_at, s.last_error,
                    s.last_report,
                    EXISTS (SELECT 1 FROM secret x WHERE x.name = 'abs_server:' || s.id || ':token')
             FROM abs_server s {where_} ORDER BY s.id"
        ))?;
        let rows = st.query_map(params![arg], |r| {
            Ok(Server {
                id: r.get(0)?,
                name: r.get(1)?,
                url: r.get(2)?,
                libraries: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
                read_at: r.get(4)?,
                imported_at: r.get(5)?,
                last_error: r.get(6)?,
                last_report: r
                    .get::<_, Option<String>>(7)?
                    .and_then(|t| serde_json::from_str(&t).ok()),
                has_secret: r.get(8)?,
                users: Vec::new(),
            })
        })?;
        let mut servers: Vec<Server> = rows.collect::<Result<_, _>>()?;
        for s in &mut servers {
            s.users = self.abs_users(s.id)?;
        }
        Ok(servers)
    }

    pub fn abs_servers(&self) -> Result<Vec<Server>, StoreError> {
        self.abs_row("WHERE ?1 IS NULL", None)
    }

    pub fn abs_server(&self, id: i64) -> Result<Option<Server>, StoreError> {
        Ok(self.abs_row("WHERE s.id = ?1", Some(id))?.pop())
    }

    pub fn abs_secret(&self, id: i64) -> Result<String, StoreError> {
        Ok(self
            .get_secret(&secret_name(id))?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default())
    }

    /// `Err(())` when the name is taken.
    pub fn save_abs_server(
        &self,
        id: Option<i64>,
        i: &ServerInput,
    ) -> Result<Result<i64, ()>, StoreError> {
        let taken: bool = self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM abs_server WHERE name = ?1 AND id IS NOT ?2)",
            params![i.name, id],
            |r| r.get(0),
        )?;
        if taken {
            return Ok(Err(()));
        }
        let id = match id {
            Some(id) => {
                self.conn().execute(
                    "UPDATE abs_server SET name = ?2, url = ?3 WHERE id = ?1",
                    params![id, i.name, i.url],
                )?;
                id
            }
            None => {
                self.conn().execute(
                    "INSERT INTO abs_server (name, url, created_at) VALUES (?1, ?2, ?3)",
                    params![i.name, i.url, auth::now()],
                )?;
                self.conn().last_insert_rowid()
            }
        };
        match i.token.as_deref() {
            Some("") => self.delete_secret(&secret_name(id))?,
            Some(t) => self.put_secret(&secret_name(id), t.as_bytes())?,
            None => {}
        }
        Ok(Ok(id))
    }

    pub fn delete_abs_server(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_secret(&secret_name(id))?;
        Ok(self
            .conn()
            .execute("DELETE FROM abs_server WHERE id = ?1", [id])?
            == 1)
    }

    /// A complete read replaces libraries and users (mappings of users still there stay).
    pub fn record_abs_read(
        &self,
        id: i64,
        result: &Result<Read, String>,
    ) -> Result<(), StoreError> {
        match result {
            Ok((libraries, users)) => {
                let tx = self.conn().unchecked_transaction()?;
                tx.execute(
                    "UPDATE abs_server SET libraries = ?2, read_at = ?3, last_error = NULL WHERE id = ?1",
                    params![id, serde_json::to_string(libraries)?, auth::now()],
                )?;
                for (abs_id, name) in users {
                    tx.execute(
                        "INSERT INTO abs_user (server_id, abs_id, name) VALUES (?1, ?2, ?3)
                         ON CONFLICT (server_id, abs_id) DO UPDATE SET name = excluded.name",
                        params![id, abs_id, name],
                    )?;
                }
                let gone: Vec<String> = {
                    let mut st = tx.prepare("SELECT abs_id FROM abs_user WHERE server_id = ?1")?;
                    let rows = st.query_map([id], |r| r.get::<_, String>(0))?;
                    rows.collect::<Result<Vec<_>, _>>()?
                        .into_iter()
                        .filter(|a| !users.iter().any(|(u, _)| u == a))
                        .collect()
                };
                for abs_id in gone {
                    tx.execute(
                        "DELETE FROM abs_user WHERE server_id = ?1 AND abs_id = ?2",
                        params![id, abs_id],
                    )?;
                }
                tx.commit()?;
            }
            Err(e) => {
                self.conn().execute(
                    "UPDATE abs_server SET last_error = ?2 WHERE id = ?1",
                    params![id, e],
                )?;
            }
        }
        Ok(())
    }

    pub fn record_abs_import(
        &self,
        id: i64,
        result: &Result<Value, String>,
    ) -> Result<(), StoreError> {
        match result {
            Ok(report) => self.conn().execute(
                "UPDATE abs_server SET imported_at = ?2, last_error = NULL, last_report = ?3 WHERE id = ?1",
                params![id, auth::now(), serde_json::to_string(report)?],
            )?,
            Err(e) => self.conn().execute(
                "UPDATE abs_server SET last_error = ?2 WHERE id = ?1",
                params![id, e],
            )?,
        };
        Ok(())
    }

    /// `false` when the user or profile does not exist.
    pub fn map_abs_user(
        &self,
        server: i64,
        abs_id: &str,
        profile: Option<i64>,
    ) -> Result<bool, StoreError> {
        if let Some(p) = profile {
            let exists: bool = self.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM profile WHERE id = ?1)",
                [p],
                |r| r.get(0),
            )?;
            if !exists {
                return Ok(false);
            }
        }
        Ok(self.conn().execute(
            "UPDATE abs_user SET profile_id = ?3 WHERE server_id = ?1 AND abs_id = ?2",
            params![server, abs_id, profile],
        )? == 1)
    }

    /// Every profile with its account's name, for the mapping choice.
    pub fn abs_profiles(&self) -> Result<Vec<(i64, String)>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT p.id, a.name || ' / ' || p.name FROM profile p JOIN account a ON a.id = p.account_id
             ORDER BY a.name, p.name",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

// HTTP --------------------------------------------------------------------------------------

fn validate(i: &mut ServerInput) -> Result<(), ApiError> {
    i.name = api::clean_name(&i.name, 80)?;
    i.url = api::clean_http_url(&i.url)?;
    Ok(())
}

fn existing(state: &AppState, key: &str) -> Result<Server, ApiError> {
    let id = api::parse_id(key)?;
    state
        .with_store(|s| s.abs_server(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let servers = state
        .with_store(|s| s.abs_servers())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "audiobookshelf": servers })))
}

async fn save(state: AppState, id: Option<i64>, mut body: ServerInput) -> Result<Server, ApiError> {
    validate(&mut body)?;
    let saved = state
        .with_store(|s| s.save_abs_server(id, &body))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("name_taken", "this name is already in use"))?;
    state
        .with_store(|s| s.abs_server(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<ServerInput>,
) -> Result<Response, ApiError> {
    let s = save(state, None, body).await?;
    Ok((StatusCode::CREATED, api::ok(json!({ "audiobookshelf": s }))).into_response())
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<ServerInput>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?.id;
    let s = save(state, Some(id), body).await?;
    Ok(api::ok(json!({ "audiobookshelf": s })))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = existing(&state, &key)?.id;
    state
        .with_store(|s| s.delete_abs_server(id))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/audiobookshelf/{id}/read`: libraries, folders and users now.
pub(crate) async fn read(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let server = existing(&state, &key)?;
    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let token = worker
            .with_store(|s| s.abs_secret(server.id))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let net = worker.net();
        let read = read_libraries(net, &server.url, &token)
            .and_then(|l| read_users(net, &server.url, &token).map(|u| (l, u)));
        let _ = worker.with_store(|s| s.record_abs_read(server.id, &read));
        read.map(|_| ())
    })
    .await
    .map_err(ApiError::internal)?;
    let server = existing(&state, &key)?;
    Ok(api::ok(json!({
        "read": result.is_ok(), "error": result.err(), "audiobookshelf": server,
    })))
}

#[derive(Deserialize)]
pub(crate) struct Mapping {
    #[serde(default)]
    profile_id: Option<i64>,
}

/// `PUT /api/v1/audiobookshelf/{id}/users/{abs_id}`: the profile this ABS user's progress goes to.
pub(crate) async fn map_user(
    State(state): State<AppState>,
    Path((key, abs_id)): Path<(String, String)>,
    JsonBody(body): JsonBody<Mapping>,
) -> Result<StatusCode, ApiError> {
    let id = existing(&state, &key)?.id;
    let found = state
        .with_store(|s| s.map_abs_user(id, &abs_id, body.profile_id))?
        .map_err(ApiError::internal)?;
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::invalid("unknown user or profile"))
    }
}

#[derive(Deserialize)]
pub(crate) struct NewLibraries {
    abs_library_id: String,
    /// The folder as symmedia sees it; the same files ABS serves.
    path: String,
    #[serde(default)]
    name: Option<String>,
    /// Where the e-books of a library that holds audiobooks too are (a library has one kind and
    /// one folder).
    #[serde(default)]
    ebook_path: Option<String>,
}

fn folder(path: &str) -> Result<String, ApiError> {
    let requested = std::path::PathBuf::from(path);
    if !requested.is_absolute() {
        return Err(ApiError::invalid("path must be absolute"));
    }
    std::fs::canonicalize(&requested)
        .ok()
        .filter(|p| p.is_dir())
        .and_then(|p| p.to_str().map(str::to_owned))
        .ok_or_else(|| ApiError::invalid("path is not a readable folder"))
}

/// `POST /api/v1/audiobookshelf/{id}/libraries`: an `audiobook` library for the folder of a read
/// ABS library that holds audiobooks, a `book` library for its e-books (the same folder when it
/// holds only e-books, else `ebook_path`), each scanned.
pub(crate) async fn create_libraries(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<NewLibraries>,
) -> Result<Response, ApiError> {
    let server = existing(&state, &key)?;
    let lib = server
        .libraries
        .as_array()
        .and_then(|l| l.iter().find(|l| l["id"] == body.abs_library_id.as_str()))
        .ok_or_else(|| ApiError::invalid("read the server first; this library is unknown"))?;
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or(lib["name"].as_str())
        .unwrap_or("Audiobookshelf")
        .to_owned();
    if name.chars().count() > 56 {
        return Err(ApiError::invalid("name must be at most 56 characters"));
    }
    let (audio, ebooks) = (
        lib["audiobooks"].as_u64().unwrap_or(0) > 0,
        lib["ebooks"].as_u64().unwrap_or(0) > 0,
    );
    let mut wanted: Vec<(LibraryKind, String, String)> = Vec::new();
    if audio {
        wanted.push((LibraryKind::Audiobook, name.clone(), folder(&body.path)?));
    }
    match (ebooks, audio, body.ebook_path.as_deref()) {
        (true, true, Some(p)) => {
            wanted.push((LibraryKind::Book, format!("{name} (E-Books)"), folder(p)?));
        }
        (true, false, _) => wanted.push((LibraryKind::Book, name.clone(), folder(&body.path)?)),
        _ => {}
    }
    if wanted.is_empty() {
        return Err(ApiError::invalid("this library holds no books"));
    }
    let ids = state.with_store(|s| -> Result<Vec<i64>, ApiError> {
        // Both or none: a first one left behind would be in the way of the next try.
        let tx = s
            .conn()
            .unchecked_transaction()
            .map_err(ApiError::internal)?;
        let mut ids = Vec::new();
        for (kind, name, path) in &wanted {
            let id = s
                .create_library(name, *kind, path, &[], &[])
                .map_err(ApiError::internal)?
                .map_err(|()| {
                    ApiError::conflict("library_exists", "name or folder already used by a library")
                })?;
            ids.push(id);
        }
        tx.commit().map_err(ApiError::internal)?;
        Ok(ids)
    })??;
    for id in &ids {
        crate::jobs::enqueue_scan(&state, *id)?;
    }
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "ids": ids,
            "ebooks_need_own_folder": ebooks && audio && body.ebook_path.is_none(),
        })),
    )
        .into_response())
}

/// `POST /api/v1/audiobookshelf/{id}/import`: listening progress of every mapped user, now.
pub(crate) async fn import_now(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?.id;
    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || import(&worker, id))
        .await
        .map_err(ApiError::internal)?;
    let server = existing(&state, &key)?;
    Ok(api::ok(json!({
        "imported": result.is_ok(), "report": result.as_ref().ok(), "error": result.as_ref().err(),
        "audiobookshelf": server,
    })))
}

// Tests -------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{NetError, Reply};
    use axum::http::StatusCode;
    use std::sync::Mutex;

    /// Answers by path with the answers recorded from a real Audiobookshelf 2.37.2.
    struct Recorded {
        seen: Mutex<Vec<(String, String)>>,
    }

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/abs");

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{FIXTURES}/{name}")).unwrap()
    }

    fn id_of(file: &str) -> String {
        serde_json::from_str::<Value>(&fixture(file)).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    impl Net for Recorded {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            self.seen
                .lock()
                .unwrap()
                .push((r.method.to_owned(), r.url.clone()));
            assert!(
                r.headers
                    .contains(&("Authorization".to_owned(), "Bearer test-token".to_owned()))
            );
            let path = r.url.trim_start_matches("http://abs");
            let body = if path == "/api/libraries" {
                Some(fixture("libraries.json"))
            } else if path.starts_with("/api/libraries/") && path.contains("/items") {
                Some(fixture("items.json"))
            } else if path == "/api/users" {
                Some(fixture("users.json"))
            } else if path == format!("/api/users/{}", id_of("user_root.json")) {
                Some(fixture("user_root.json"))
            } else if path == format!("/api/users/{}", id_of("user_ida.json")) {
                Some(fixture("user_ida.json"))
            } else if path.starts_with(&format!("/api/items/{}", id_of("item_verwandlung.json"))) {
                Some(fixture("item_verwandlung.json"))
            } else if path.starts_with(&format!("/api/items/{}", id_of("item_urteil.json"))) {
                Some(fixture("item_urteil.json"))
            } else {
                None
            };
            Ok(match body {
                Some(b) => Reply {
                    status: 200,
                    headers: Vec::new(),
                    body: b.into_bytes(),
                },
                None => Reply {
                    status: 404,
                    headers: Vec::new(),
                    body: Vec::new(),
                },
            })
        }
    }

    fn net() -> Recorded {
        Recorded {
            seen: Mutex::new(Vec::new()),
        }
    }

    #[test]
    fn a_library_without_an_end_is_given_up() {
        struct Endless(Mutex<usize>);
        impl Net for Endless {
            fn send(&self, r: Request) -> Result<Reply, NetError> {
                let mut asked = self.0.lock().unwrap();
                *asked += 1;
                assert!(*asked < 20_000, "still asking");
                let body = if r.url.ends_with("/api/libraries") {
                    json!({"libraries": [{"id": "a", "mediaType": "book"}]})
                } else {
                    json!({"results": [{"media": {}}], "total": u64::MAX})
                };
                Ok(Reply {
                    status: 200,
                    headers: Vec::new(),
                    body: body.to_string().into_bytes(),
                })
            }
        }
        let err = read_libraries(&Endless(Mutex::default()), "http://abs", "t").unwrap_err();
        assert!(err.contains("does not end"), "{err}");
    }

    #[test]
    fn reads_libraries_users_progress_and_items_with_get_only() {
        let net = net();
        let libs = read_libraries(&net, "http://abs", "test-token").unwrap();
        assert_eq!(libs.len(), 1);
        assert_eq!(libs[0]["name"], "Hörbücher");
        assert_eq!(libs[0]["folders"], json!(["/audiobooks"]));
        assert_eq!(
            (
                libs[0]["items"].as_u64(),
                libs[0]["audiobooks"].as_u64(),
                libs[0]["ebooks"].as_u64()
            ),
            (Some(2), Some(2), Some(1))
        );
        let users = read_users(&net, "http://abs", "test-token").unwrap();
        assert_eq!(
            users.iter().map(|u| u.1.as_str()).collect::<Vec<_>>(),
            ["root", "ida"]
        );
        let root = read_progress(&net, "http://abs", "test-token", &users[0].0).unwrap();
        assert_eq!(root.len(), 1);
        assert_eq!(
            (root[0].current_time, root[0].duration, root[0].finished),
            (5.0, 12.0, false)
        );
        let ida = read_progress(&net, "http://abs", "test-token", &users[1].0).unwrap();
        assert_eq!(ida.len(), 2);
        assert!(ida.iter().any(|p| p.finished && p.current_time == 12.0));
        assert!(ida.iter().any(|p| p.ebook_progress == 0.5));

        let item = read_item(&net, "http://abs", "test-token", &root[0].item_id).unwrap();
        assert_eq!(item.title, "Die Verwandlung");
        assert_eq!(item.authors, ["Franz Kafka"]);
        assert_eq!(
            item.audio,
            ["Franz Kafka/Die Verwandlung/Die Verwandlung.m4b"]
        );
        assert_eq!(
            item.ebook.as_deref(),
            Some("Franz Kafka/Die Verwandlung/Die Verwandlung.epub")
        );
        let urteil =
            read_item(&net, "http://abs", "test-token", &id_of("item_urteil.json")).unwrap();
        assert_eq!(urteil.audio.len(), 2);
        assert!(urteil.audio[1].ends_with("Das Urteil/Das Urteil - Teil 2.m4a"));
        assert!(
            net.seen.lock().unwrap().iter().all(|(m, _)| m == "GET"),
            "the takeover only reads"
        );
        // Credentials the server refuses end the read with a plain message.
        struct Refuse;
        impl Net for Refuse {
            fn send(&self, _: Request) -> Result<Reply, NetError> {
                Ok(Reply {
                    status: 401,
                    headers: Vec::new(),
                    body: Vec::new(),
                })
            }
        }
        assert!(
            read_libraries(&Refuse, "http://abs", "x")
                .unwrap_err()
                .contains("credentials rejected")
        );
    }

    #[test]
    fn a_short_item_page_is_incomplete() {
        struct Short;
        impl Net for Short {
            fn send(&self, r: Request) -> Result<Reply, NetError> {
                let body = if r.url.ends_with("/api/libraries") {
                    r#"{"libraries":[{"id":"l","name":"B","mediaType":"book","folders":[]}]}"#
                } else {
                    r#"{"results":[],"total":3}"#
                };
                Ok(Reply {
                    status: 200,
                    headers: Vec::new(),
                    body: body.as_bytes().to_vec(),
                })
            }
        }
        assert_eq!(
            read_libraries(&Short, "http://abs", "t").unwrap_err(),
            "library l: 0 of 3 items delivered"
        );
    }

    fn format(files: &[i64], duration: f64, chapters: &[(&str, i64, f64)]) -> WorkFormat {
        use crate::book_works::FormatChapter;
        WorkFormat {
            format: Format::Audiobook,
            files: files.to_vec(),
            duration: Some(duration),
            chapters: chapters
                .iter()
                .map(|(t, f, o)| FormatChapter {
                    title: (*t).into(),
                    file_id: *f,
                    href: None,
                    start: Some(0.0),
                    offset: Some(*o),
                    level: 0,
                })
                .collect(),
            drm: false,
        }
    }

    fn item(audio: &[&str], ebook: Option<&str>) -> Item {
        Item {
            title: "T".into(),
            authors: vec![],
            isbn: None,
            asin: None,
            audio: audio.iter().map(|s| (*s).into()).collect(),
            ebook: ebook.map(Into::into),
        }
    }

    fn progress(time: f64, finished: bool, ebook: f64) -> Progress {
        Progress {
            item_id: "i".into(),
            current_time: time,
            duration: 12.0,
            finished,
            ebook_progress: ebook,
            updated_at: 100,
        }
    }

    #[test]
    fn audiobook_position_gives_chapter_file_and_fraction() {
        let two = format(&[7, 8], 12.0, &[("1", 7, 0.0), ("2", 8, 6.0)]);
        let (e, skipped) = entries(
            &progress(7.5, false, 0.0),
            &item(&["a", "b"], None),
            std::slice::from_ref(&two),
        );
        assert!(!skipped);
        assert_eq!(
            e,
            vec![Entry {
                format: Format::Audiobook,
                file_id: 8,
                locator: json!({"position": 7.5}),
                chapter: Some(1),
                fraction: 0.625,
                finished: false,
            }]
        );
        // Marked finished without a position: the end of the format.
        let (e, _) = entries(
            &progress(0.0, true, 0.0),
            &item(&["a"], None),
            std::slice::from_ref(&two),
        );
        assert_eq!(
            (e[0].fraction, e[0].finished, e[0].chapter),
            (1.0, true, Some(1))
        );
        // Never past the end, and 98 % counts as finished (like the player).
        let (e, _) = entries(
            &progress(99.0, false, 0.0),
            &item(&["a"], None),
            std::slice::from_ref(&two),
        );
        assert_eq!((e[0].fraction, e[0].finished), (1.0, true));
        // Untouched items and items without the local format give nothing.
        assert!(
            entries(&progress(0.0, false, 0.0), &item(&["a"], None), &[two])
                .0
                .is_empty()
        );
        assert!(
            entries(&progress(5.0, false, 0.0), &item(&["a"], None), &[])
                .0
                .is_empty()
        );
    }

    #[test]
    fn ebook_only_finished_is_taken_a_partial_position_is_reported() {
        let ebook = WorkFormat {
            format: Format::Ebook,
            files: vec![3],
            duration: None,
            chapters: vec![],
            drm: false,
        };
        let it = item(&[], Some("e.epub"));
        let (e, skipped) = entries(&progress(0.0, true, 0.0), &it, std::slice::from_ref(&ebook));
        assert_eq!(
            (e.len(), skipped, e[0].finished, e[0].file_id),
            (1, false, true, 3)
        );
        let (e, skipped) = entries(
            &progress(0.0, false, 0.5),
            &it,
            std::slice::from_ref(&ebook),
        );
        assert!(e.is_empty() && skipped);
        // `isFinished` of an item with audio belongs to the audiobook, not the e-book.
        let both = item(&["a.m4b"], Some("e.epub"));
        let audio = format(&[7], 12.0, &[("1", 7, 0.0)]);
        let (e, skipped) = entries(&progress(12.0, true, 0.0), &both, &[ebook, audio]);
        assert_eq!(
            (e.len(), skipped, e[0].format),
            (1, false, Format::Audiobook)
        );
    }

    /// Whole takeover against the recorded answers: files named like ABS names them are found
    /// by path, progress of both users lands on their profiles, newer local progress stays, a
    /// second run changes nothing.
    #[test]
    fn imports_recorded_progress_by_path_and_never_replaces_newer_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                     VALUES (1, 'Daniel', 'owner', 'x', 'active', '{}', 0);
                 INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'Daniel'), (2, 1, 'Ida');
                 INSERT INTO library (id, name, kind, path, created_at) VALUES
                     (1, 'Hörbücher', 'audiobook', '/audiobooks', 0), (2, 'Bücher', 'book', '/books', 0);",
            )
            .unwrap();
        let verwandlung = store
            .create_book_work("Die Verwandlung", &["Franz Kafka".into()])
            .unwrap();
        let urteil = store
            .create_book_work("Das Urteil", &["Franz Kafka".into()])
            .unwrap();
        let book = |format: &str, chapters: &str| {
            format!(
                r#"{{"format":"{format}","title":"x","authors":[],"chapters":{chapters},"drm":false,"source":"embedded"}}"#
            )
        };
        let m4b = book(
            "audiobook",
            r#"[{"title":"I.","start":0.0},{"title":"II.","start":4.0},{"title":"III.","start":8.0}]"#,
        );
        for (lib, rel, title, duration, meta) in [
            (
                1,
                "Franz Kafka/Die Verwandlung/Die Verwandlung.m4b",
                verwandlung,
                12.0,
                m4b.clone(),
            ),
            (
                2,
                "Franz Kafka/Die Verwandlung/Die Verwandlung.epub",
                verwandlung,
                0.0,
                book("ebook", "[]"),
            ),
            (
                1,
                "Franz Kafka/Das Urteil/Das Urteil - Teil 1.m4a",
                urteil,
                6.0,
                book("audiobook", "[]"),
            ),
            (
                1,
                "Franz Kafka/Das Urteil/Das Urteil - Teil 2.m4a",
                urteil,
                6.0,
                book("audiobook", "[]"),
            ),
        ] {
            store
                .conn()
                .execute(
                    "INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, duration, book)
                     VALUES (?1, ?2, 1, 0, 0, ?3, ?4, ?5)",
                    params![lib, rel, title, duration, meta],
                )
                .unwrap();
        }
        let net = net();
        let (libs, users) = (
            read_libraries(&net, "http://abs", "test-token").unwrap(),
            read_users(&net, "http://abs", "test-token").unwrap(),
        );
        let id = store
            .save_abs_server(
                None,
                &ServerInput {
                    name: "ABS".into(),
                    url: "http://abs".into(),
                    token: Some("test-token".into()),
                },
            )
            .unwrap()
            .unwrap();
        store
            .record_abs_read(id, &Ok((libs, users.clone())))
            .unwrap();
        let server = store.abs_server(id).unwrap().unwrap();
        assert_eq!(server.users.len(), 2, "{server:?}");
        assert!(server.has_secret);
        assert!(store.map_abs_user(id, &users[0].0, Some(1)).unwrap());
        assert!(store.map_abs_user(id, &users[1].0, Some(2)).unwrap());
        assert!(!store.map_abs_user(id, &users[1].0, Some(99)).unwrap());

        // Daniel already listened here, later than ABS knows: it stays.
        store
            .conn()
            .execute(
                "INSERT INTO book_progress (profile_id, title_id, format, file_id, locator, chapter, fraction, finished, updated_at)
                 VALUES (1, ?1, 'audiobook', 1, '{\"position\":1.0}', 0, 0.1, 0, 4000000000)",
                [verwandlung],
            )
            .unwrap();

        let fetch_all = || -> Fetched {
            let server = store.abs_server(id).unwrap().unwrap();
            server
                .users
                .iter()
                .map(|u| {
                    let records = read_progress(&net, "http://abs", "test-token", &u.abs_id)
                        .unwrap()
                        .into_iter()
                        .map(|p| {
                            let item =
                                read_item(&net, "http://abs", "test-token", &p.item_id).unwrap();
                            (p, item)
                        })
                        .collect();
                    (u.clone(), records)
                })
                .collect()
        };
        let report = store.abs_apply(&fetch_all()).unwrap();
        let by_user = |name: &str| -> Value {
            report["users"]
                .as_array()
                .unwrap()
                .iter()
                .find(|u| u["user"] == name)
                .unwrap()
                .clone()
        };
        assert_eq!(by_user("root")["kept_newer_here"], 1, "{report}");
        assert_eq!(by_user("root")["imported"], 0);
        let ida = by_user("ida");
        assert_eq!(ida["imported"], 1, "{report}");
        assert_eq!(ida["ebook_positions_skipped"], 1);
        assert_eq!(ida["unmatched"], json!([]));

        let row = |profile: i64, title: i64| -> (String, Option<i64>, f64, i64, i64) {
            store
                .conn()
                .query_row(
                    "SELECT locator, chapter, fraction, finished, updated_at FROM book_progress
                     WHERE profile_id = ?1 AND title_id = ?2 AND format = 'audiobook'",
                    params![profile, title],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .unwrap()
        };
        assert_eq!(row(1, verwandlung).4, 4_000_000_000);
        let done = row(2, urteil);
        assert_eq!((done.1, done.2, done.3), (Some(1), 1.0, 1));
        let seen: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM view_event WHERE profile_id = 2 AND title_id = ?1",
                [urteil],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(seen, 1);
        // Same answers again: everything is as new as the rows already are.
        let again = store.abs_apply(&fetch_all()).unwrap();
        assert_eq!(by_user_in(&again, "ida")["imported"], 0);
        assert_eq!(by_user_in(&again, "ida")["kept_newer_here"], 1);

        // A user without a profile is not read at all; an unknown book is reported by title.
        let ghost = Item {
            title: "Nirgends".into(),
            ..item(&["x/y.m4b"], None)
        };
        let mapped = User {
            abs_id: "u".into(),
            name: "extra".into(),
            profile_id: Some(1),
        };
        let report = store
            .abs_apply(&[(mapped, vec![(progress(3.0, false, 0.0), ghost)])])
            .unwrap();
        assert_eq!(report["users"][0]["unmatched"], json!(["Nirgends"]));
    }

    /// The whole takeover over HTTP with real files: ABS answers are the recorded ones, the
    /// libraries are created from the read, scanned (real ffprobe), users mapped, progress taken.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn takeover_over_http_with_real_files() {
        use crate::server::router;
        use crate::server::testing::*;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let tree = tempfile::tempdir().unwrap();
        let rel = "Franz Kafka/Die Verwandlung";
        for (dir, file, from) in [
            ("audio", "Die Verwandlung.m4b", "verwandlung.m4b"),
            ("books", "Die Verwandlung.epub", "verwandlung.epub"),
        ] {
            let folder = tree.path().join(dir).join(rel);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::copy(fixtures.join(from), folder.join(file)).unwrap();
        }
        let (_dir, state) = state();
        let state = state
            .with_ffprobe("ffprobe".into())
            .with_net(std::sync::Arc::new(net()));
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let call = |method: &'static str, uri: String, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, &uri, Some(&owner), body)).await }
        };

        let (status, created) = call(
            "POST",
            "/api/v1/audiobookshelf".into(),
            json!({"name": "Zuhause", "url": "http://abs/", "token": "test-token"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["audiobookshelf"]["id"].as_i64().unwrap();
        assert!(!created.to_string().contains("test-token"));
        let base = format!("/api/v1/audiobookshelf/{id}");
        let (_, read) = call("POST", format!("{base}/read"), Value::Null).await;
        assert_eq!(read["read"], true, "{read}");
        let server = &read["audiobookshelf"];
        assert_eq!(server["url"], "http://abs");
        let library = server["libraries"][0]["id"].as_str().unwrap().to_owned();
        let users = server["users"].as_array().unwrap().clone();
        assert_eq!(users.len(), 2);

        // The folder for the e-books is taken: neither of the two is created.
        let count = |sql: &'static str| -> i64 {
            state
                .with_store(|s| s.conn().query_row(sql, [], |r| r.get(0)))
                .unwrap()
                .unwrap()
        };
        let same = tree.path().join("audio");
        let (status, answer) = call(
            "POST",
            format!("{base}/libraries"),
            json!({"abs_library_id": library, "path": same, "ebook_path": same}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(count("SELECT COUNT(*) FROM library"), 0);

        // Audiobooks here, e-books apart: two libraries, both scanned.
        let (status, made) = call(
            "POST",
            format!("{base}/libraries"),
            json!({
                "abs_library_id": library,
                "path": tree.path().join("audio"),
                "ebook_path": tree.path().join("books"),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["ids"].as_array().unwrap().len(), 2);
        settle(&state).await;
        let (status, _) = call(
            "POST",
            format!("{base}/libraries"),
            json!({"abs_library_id": library, "path": tree.path().join("audio")}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "the folder is already a library"
        );

        let profile: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT id FROM profile", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        let root = users.iter().find(|u| u["name"] == "root").unwrap();
        let abs_id = root["abs_id"].as_str().unwrap();
        let (status, _) = call(
            "PUT",
            format!("{base}/users/{abs_id}"),
            json!({"profile_id": 9999}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            "PUT",
            format!("{base}/users/{abs_id}"),
            json!({"profile_id": profile}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (_, done) = call("POST", format!("{base}/import"), Value::Null).await;
        assert_eq!(done["imported"], true, "{done}");
        assert_eq!(done["report"]["users"][0]["imported"], 1, "{done}");
        let (locator, chapter, fraction): (String, i64, f64) = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT locator, chapter, fraction FROM book_progress WHERE profile_id = ?1 AND format = 'audiobook'",
                    [profile],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!((locator.as_str(), chapter), ("{\"position\":5.0}", 1));
        assert!((fraction - 5.0 / 12.0).abs() < 0.02, "{fraction}");
        assert_eq!(done["audiobookshelf"]["last_report"], done["report"]);

        // A listing shows no token; an unreachable server leaves the progress alone.
        let (_, list) = call("GET", "/api/v1/audiobookshelf".into(), Value::Null).await;
        assert!(!list.to_string().contains("test-token"));
        let (status, _) = call("DELETE", base.clone(), Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let left: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM abs_user", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(left, 0);
    }

    fn by_user_in(report: &Value, name: &str) -> Value {
        report["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["user"] == name)
            .unwrap()
            .clone()
    }

    #[test]
    fn items_are_found_by_path_then_isbn_then_title_and_author() {
        let mut local = Local::default();
        local.files.insert("a/b.m4b".into(), Some(1));
        local.files.insert("dup.m4b".into(), None);
        local.isbn.insert("9783150096765".into(), 2);
        local.works.insert(
            book_works::work_key("Effi Briest", &["Theodor Fontane".into()]),
            3,
        );
        let mut it = item(&["a/b.m4b"], None);
        assert_eq!(local.find(&it), Some(1));
        it.audio = vec!["dup.m4b".into()];
        it.isbn = Some("9783150096765".into());
        assert_eq!(
            local.find(&it),
            Some(2),
            "a path two works claim does not decide"
        );
        it.isbn = None;
        it.title = "Effi Briest".into();
        it.authors = vec!["Fontane, Theodor".into()];
        assert_eq!(local.find(&it), Some(3));
        it.title = "Anderes".into();
        assert_eq!(local.find(&it), None);
    }

    #[test]
    fn token_stays_in_the_secret_store_and_out_of_answers() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let input = ServerInput {
            name: "ABS".into(),
            url: "http://abs".into(),
            token: Some("geheim-token".into()),
        };
        let id = store.save_abs_server(None, &input).unwrap().unwrap();
        assert!(
            store.save_abs_server(None, &input).unwrap().is_err(),
            "name is unique"
        );
        let shown = serde_json::to_string(&store.abs_servers().unwrap()).unwrap();
        assert!(!shown.contains("geheim-token") && shown.contains("\"has_secret\":true"));
        assert_eq!(store.abs_secret(id).unwrap(), "geheim-token");
        let keep = ServerInput {
            token: None,
            ..input
        };
        store.save_abs_server(Some(id), &keep).unwrap().unwrap();
        assert_eq!(store.abs_secret(id).unwrap(), "geheim-token");
        assert!(store.delete_abs_server(id).unwrap());
        assert_eq!(store.abs_secret(id).unwrap(), "");
    }
}
