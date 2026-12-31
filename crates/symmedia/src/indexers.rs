//! Indexers (M2a phase 4; R02, R21, R22). Newznab and Torznab behind one client: capabilities,
//! search by id and by text, RSS, grabs. Every query and grab passes a gate first: disabled,
//! paused (HTTP 429, a limit answer, a refused request, rejected credentials) and the daily query
//! and grab limits close it with a reason and an end. The API key comes from the secret store per request and is
//! replaced by `{apikey}` in every stored link and by `***` in every message (R22).

use std::collections::{BTreeMap, HashMap};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::books::BookFormat;
use symmedia_domain::decision::{Candidate, Target, Verdict};
use symmedia_domain::release;

use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::net::{Reply, Request};
use crate::newznab::{self, Answer, Caps, Item};
use crate::rules::{DecisionRow, ReleaseMeta};
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const DAY: i64 = 86_400;
const CAPS_MAX_AGE: i64 = 7 * DAY;
/// Pause after a 429 without `Retry-After`.
const DEFAULT_PAUSE: i64 = 3600;
/// Pause after an HTTP 401 or 403 that nothing else confirms (#48).
const REFUSAL_PAUSE: i64 = 15 * 60;
/// Refused calls in a row, without a successful search or grab between, that count as rejected
/// credentials although `t=caps` answers (#48).
const MAX_REFUSALS: u32 = 3;
const KEY_PLACEHOLDER: &str = "{apikey}";
/// Why an indexer was left out for a wish that is not the owner's (D141).
const OWNER_ONLY: &str = "owner_only";
/// Minutes between RSS runs.
pub const RSS_INTERVAL: i64 = 15 * 60;
/// A monitored wish without a download is searched again after this (issue #91).
pub const RESEARCH_INTERVAL: i64 = DAY;
/// How often the re-search looks for due wishes; every tick queues one bounded batch.
pub const RESEARCH_TICK: i64 = 6 * 3600;
/// Wishes one re-search tick queues at most, so a backlog trickles instead of flooding the
/// indexers and their daily limits.
pub const RESEARCH_BATCH: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Newznab,
    Torznab,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Newznab => "newznab",
            Self::Torznab => "torznab",
        }
    }

    fn parse(s: &str) -> Self {
        if s == "torznab" {
            Self::Torznab
        } else {
            Self::Newznab
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Indexer {
    pub id: i64,
    pub name: String,
    pub protocol: Protocol,
    pub url: String,
    pub api_path: String,
    pub enabled: bool,
    pub priority: i64,
    pub movie_categories: Vec<u32>,
    pub tv_categories: Vec<u32>,
    pub book_categories: Vec<u32>,
    pub audiobook_categories: Vec<u32>,
    pub daily_limit: Option<u32>,
    pub grab_limit: Option<u32>,
    /// Language of releases without a language tag (ISO 639-2/B, issue #100); `None`: guessed.
    pub default_language: Option<String>,
    /// Whether its releases may play while they download; some indexers forbid it (D136).
    pub streaming: bool,
    /// Asked and used for the owner's wishes only (D141): some indexers forbid fetching for others.
    pub owner_only: bool,
    pub paused_until: Option<i64>,
    pub pause_reason: Option<String>,
    pub caps: Option<Caps>,
    pub caps_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_ok_at: Option<i64>,
    pub has_api_key: bool,
    pub queries_today: u32,
    pub grabs_today: u32,
}

/// UTC day number; limits reset at 00:00 UTC.
pub fn day(now: i64) -> i64 {
    now.div_euclid(DAY)
}

fn next_day(now: i64) -> i64 {
    (day(now) + 1) * DAY
}

fn secret_name(id: i64) -> String {
    format!("indexer:{id}:api_key")
}

/// Replaces the key (plain and URL-encoded) in text that leaves the adapter.
pub fn redact(text: &str, key: Option<&str>, with: &str) -> String {
    match key.filter(|k| k.len() >= 4) {
        None => text.to_owned(),
        Some(k) => {
            let encoded: String = k
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        (b as char).to_string()
                    }
                    _ => format!("%{b:02X}"),
                })
                .collect();
            text.replace(k, with).replace(&encoded, with)
        }
    }
}

const COLUMNS: &str = "i.id, i.name, i.protocol, i.url, i.api_path, i.enabled, i.priority,
    i.movie_categories, i.tv_categories, i.daily_limit, i.grab_limit, i.paused_until,
    i.pause_reason, i.caps, i.caps_at, i.last_error, i.last_ok_at,
    EXISTS (SELECT 1 FROM secret s WHERE s.name = 'indexer:' || i.id || ':api_key'),
    COALESCE(u.queries, 0), COALESCE(u.grabs, 0), i.book_categories, i.audiobook_categories,
    i.default_language, i.streaming, i.owner_only";

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Indexer> {
    let list = |i: usize| -> rusqlite::Result<Vec<u32>> {
        Ok(serde_json::from_str(&r.get::<_, String>(i)?).unwrap_or_default())
    };
    Ok(Indexer {
        id: r.get(0)?,
        name: r.get(1)?,
        protocol: Protocol::parse(&r.get::<_, String>(2)?),
        url: r.get(3)?,
        api_path: r.get(4)?,
        enabled: r.get(5)?,
        priority: r.get(6)?,
        movie_categories: list(7)?,
        tv_categories: list(8)?,
        daily_limit: r.get(9)?,
        grab_limit: r.get(10)?,
        paused_until: r.get(11)?,
        pause_reason: r.get(12)?,
        caps: r
            .get::<_, Option<String>>(13)?
            .and_then(|c| serde_json::from_str(&c).ok()),
        caps_at: r.get(14)?,
        last_error: r.get(15)?,
        last_ok_at: r.get(16)?,
        has_api_key: r.get(17)?,
        queries_today: r.get(18)?,
        grabs_today: r.get(19)?,
        book_categories: list(20)?,
        audiobook_categories: list(21)?,
        default_language: r.get(22)?,
        streaming: r.get(23)?,
        owner_only: r.get(24)?,
    })
}

#[derive(Clone, Debug, Deserialize)]
pub struct IndexerInput {
    pub name: String,
    pub protocol: Protocol,
    pub url: String,
    #[serde(default = "default_api_path")]
    pub api_path: String,
    /// Absent: keep the stored key; empty: remove it.
    pub api_key: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default = "default_movie_categories")]
    pub movie_categories: Vec<u32>,
    #[serde(default = "default_tv_categories")]
    pub tv_categories: Vec<u32>,
    #[serde(default = "default_book_categories")]
    pub book_categories: Vec<u32>,
    #[serde(default = "default_audiobook_categories")]
    pub audiobook_categories: Vec<u32>,
    pub daily_limit: Option<u32>,
    pub grab_limit: Option<u32>,
    /// ISO 639-2/B code for releases without a language tag; absent or empty: none.
    #[serde(default)]
    pub default_language: Option<String>,
    /// Absent: keep the stored choice; a new indexer allows it.
    pub streaming: Option<bool>,
    /// Absent: keep the stored choice; a new indexer serves everybody's wishes.
    pub owner_only: Option<bool>,
}

fn default_api_path() -> String {
    "/api".into()
}
fn yes() -> bool {
    true
}
fn default_priority() -> i64 {
    25
}
fn default_movie_categories() -> Vec<u32> {
    vec![2000]
}
fn default_tv_categories() -> Vec<u32> {
    vec![5000]
}
pub(crate) fn default_book_categories() -> Vec<u32> {
    vec![7020]
}
pub(crate) fn default_audiobook_categories() -> Vec<u32> {
    vec![3030]
}

impl Store {
    fn indexer_query(&self, filter: &str, id: Option<i64>) -> Result<Vec<Indexer>, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM indexer i
             LEFT JOIN indexer_usage u ON u.indexer_id = i.id AND u.day = ?1
             WHERE {filter} ORDER BY i.priority, i.name"
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![day(auth::now()), id], from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn indexers(&self) -> Result<Vec<Indexer>, StoreError> {
        self.indexer_query("?2 IS NULL", None)
    }

    pub fn indexer(&self, id: i64) -> Result<Option<Indexer>, StoreError> {
        Ok(self
            .indexer_query("i.id = ?2", Some(id))?
            .into_iter()
            .next())
    }

    /// `Err(())` when the name is taken.
    pub fn save_indexer(
        &self,
        id: Option<i64>,
        i: &IndexerInput,
    ) -> Result<Result<i64, ()>, StoreError> {
        let movie = serde_json::to_string(&i.movie_categories)?;
        let tv = serde_json::to_string(&i.tv_categories)?;
        let books = serde_json::to_string(&i.book_categories)?;
        let audiobooks = serde_json::to_string(&i.audiobook_categories)?;
        let result = match id {
            None => self
                .conn()
                .execute(
                    "INSERT INTO indexer (name, protocol, url, api_path, enabled, priority,
                     movie_categories, tv_categories, daily_limit, grab_limit, created_at,
                     book_categories, audiobook_categories, default_language, streaming,
                     owner_only)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                             coalesce(?15, 1), coalesce(?16, 0))",
                    params![
                        i.name,
                        i.protocol.as_str(),
                        i.url,
                        i.api_path,
                        i.enabled,
                        i.priority,
                        movie,
                        tv,
                        i.daily_limit,
                        i.grab_limit,
                        auth::now(),
                        books,
                        audiobooks,
                        i.default_language,
                        i.streaming,
                        i.owner_only
                    ],
                )
                .map(|_| self.conn().last_insert_rowid()),
            Some(id) => self
                .conn()
                .execute(
                    // A changed address or protocol needs fresh capabilities.
                    "UPDATE indexer SET name = ?2, protocol = ?3, url = ?4, api_path = ?5,
                     enabled = ?6, priority = ?7, movie_categories = ?8, tv_categories = ?9,
                     daily_limit = ?10, grab_limit = ?11, book_categories = ?12,
                     audiobook_categories = ?13, default_language = ?14,
                     streaming = coalesce(?15, streaming),
                     owner_only = coalesce(?16, owner_only),
                     caps = CASE WHEN url = ?4 AND protocol = ?3 AND api_path = ?5 THEN caps END,
                     caps_at = CASE WHEN url = ?4 AND protocol = ?3 AND api_path = ?5 THEN caps_at END
                     WHERE id = ?1",
                    params![
                        id,
                        i.name,
                        i.protocol.as_str(),
                        i.url,
                        i.api_path,
                        i.enabled,
                        i.priority,
                        movie,
                        tv,
                        i.daily_limit,
                        i.grab_limit,
                        books,
                        audiobooks,
                        i.default_language,
                        i.streaming,
                        i.owner_only
                    ],
                )
                .map(|_| id),
        };
        let id = match result {
            Ok(id) => id,
            Err(e) if crate::invitations::is_unique_violation(&e) => return Ok(Err(())),
            Err(e) => return Err(e.into()),
        };
        match i.api_key.as_deref().map(str::trim) {
            Some("") => self.delete_secret(&secret_name(id))?,
            Some(key) => self.put_secret(&secret_name(id), key.as_bytes())?,
            None => {}
        }
        Ok(Ok(id))
    }

    pub fn delete_indexer(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_secret(&secret_name(id))?;
        Ok(self
            .conn()
            .execute("DELETE FROM indexer WHERE id = ?1", [id])?
            == 1)
    }

    pub fn indexer_key(&self, id: i64) -> Result<Option<String>, StoreError> {
        Ok(self
            .get_secret(&secret_name(id))?
            .map(|b| String::from_utf8_lossy(&b).into_owned()))
    }

    fn count_usage(&self, id: i64, column: &str, now: i64) -> Result<(), StoreError> {
        self.conn().execute(
            &format!(
                "INSERT INTO indexer_usage (indexer_id, day, {column}) VALUES (?1, ?2, 1)
                 ON CONFLICT (indexer_id, day) DO UPDATE SET {column} = {column} + 1"
            ),
            params![id, day(now)],
        )?;
        Ok(())
    }

    pub fn pause_indexer(&self, id: i64, until: i64, reason: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE indexer SET paused_until = ?2, pause_reason = ?3 WHERE id = ?1",
            params![id, until, reason],
        )?;
        Ok(())
    }

    pub fn resume_indexer(&self, id: i64) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "UPDATE indexer SET paused_until = NULL, pause_reason = NULL WHERE id = ?1",
            [id],
        )? == 1)
    }

    fn indexer_outcome(&self, id: i64, error: Option<&str>, now: i64) -> Result<(), StoreError> {
        match error {
            Some(e) => self.conn().execute(
                "UPDATE indexer SET last_error = ?2 WHERE id = ?1",
                params![id, e],
            )?,
            None => self.conn().execute(
                "UPDATE indexer SET last_error = NULL, last_ok_at = ?2 WHERE id = ?1",
                params![id, now],
            )?,
        };
        Ok(())
    }

    fn save_caps(&self, id: i64, caps: &Caps, now: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE indexer SET caps = ?2, caps_at = ?3 WHERE id = ?1",
            params![id, serde_json::to_string(caps)?, now],
        )?;
        Ok(())
    }
}

/// Why an indexer was not asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Closed {
    pub reason: String,
    pub until: Option<i64>,
}

pub fn gate(ix: &Indexer, now: i64, grab: bool) -> Result<(), Closed> {
    if !ix.enabled {
        return Err(Closed {
            reason: "disabled".into(),
            until: None,
        });
    }
    if let Some(until) = ix.paused_until.filter(|&u| u > now) {
        return Err(Closed {
            reason: ix.pause_reason.clone().unwrap_or_else(|| "paused".into()),
            until: Some(until),
        });
    }
    let (used, limit, what) = if grab {
        (ix.grabs_today, ix.grab_limit, "grab_limit_reached")
    } else {
        (ix.queries_today, ix.daily_limit, "daily_limit_reached")
    };
    if let Some(limit) = limit.filter(|&l| used >= l) {
        return Err(Closed {
            reason: format!("{what} ({used}/{limit})"),
            until: Some(next_day(now)),
        });
    }
    Ok(())
}

/// Whether what can wait has had its half of a daily query limit; the other one is for searches
/// people wait for. RSS every 15 minutes would spend a 45-query day by noon, and a wish added
/// later would never reach this indexer.
pub fn share_used(ix: &Indexer) -> bool {
    let used = ix.queries_today.saturating_mul(2);
    ix.daily_limit.is_some_and(|limit| used >= limit)
}

#[derive(Debug, PartialEq, Eq)]
pub enum CallError {
    /// Not asked: gate closed.
    Closed(Closed),
    /// Asked, and the answer paused the indexer.
    Paused(Closed),
    Failed(String),
}

impl CallError {
    fn report(&self) -> (&'static str, String, Option<i64>) {
        match self {
            Self::Closed(c) => ("skipped", c.reason.clone(), c.until),
            Self::Paused(c) => ("paused", c.reason.clone(), c.until),
            Self::Failed(e) => ("failed", e.clone(), None),
        }
    }
}

fn store_err(e: impl std::fmt::Display) -> CallError {
    CallError::Failed(e.to_string())
}

/// Counts, sends and classifies one API call. Blocking: run inside `spawn_blocking`.
fn call<T>(
    state: &AppState,
    id: i64,
    grab: bool,
    build: impl FnOnce(&Indexer, Option<&str>) -> Request,
    parse: impl FnOnce(&Reply) -> Result<Answer<T>, String>,
) -> Result<T, CallError> {
    let now = auth::now();
    // Gate and count under one lock, so parallel runs cannot overshoot a limit.
    let gated = state
        .with_store(
            |s| -> Result<Result<(Indexer, Option<String>), CallError>, StoreError> {
                let Some(ix) = s.indexer(id)? else {
                    return Ok(Err(CallError::Failed("indexer removed".into())));
                };
                if let Err(closed) = gate(&ix, now, grab) {
                    return Ok(Err(CallError::Closed(closed)));
                }
                s.count_usage(id, if grab { "grabs" } else { "queries" }, now)?;
                Ok(Ok((ix, s.indexer_key(id)?)))
            },
        )
        .map_err(|e| store_err(e.message()))?
        .map_err(store_err)?;
    let (ix, key) = gated?;
    let request = build(&ix, key.as_deref());
    let key = key.as_deref();
    // Many indexers answer caps without checking the key, so it never clears a refusal.
    let caps_call = request.param("t") == Some("caps");
    let pause = |until: i64, reason: String| -> CallError {
        let reason = redact(&reason, key, "***");
        let _ = state.with_store(|s| s.pause_indexer(id, until, &reason));
        let _ = symaira_core_log::default_logger().warn(format!(
            "indexer {} paused until {until}: {reason}",
            ix.name
        ));
        CallError::Paused(Closed {
            reason,
            until: Some(until),
        })
    };
    let fail = |message: String| -> CallError {
        let message = redact(&message, key, "***");
        let _ = state.with_store(|s| s.indexer_outcome(id, Some(&message), now));
        CallError::Failed(message)
    };
    let reply = state.net().send(request).map_err(|e| fail(e.to_string()))?;
    match reply.status {
        429 => return Err(pause(now + retry_after(&reply), "HTTP 429".into())),
        status @ (401 | 403) => {
            let refusals = count_refusal(state, id);
            // A Newznab error in the refusal says what is wrong; otherwise a repeat or a
            // refused `t=caps` does. One refusal alone may be a passing filter or proxy rule.
            let (until, reason) = explicit_pause(&reply, now)
                .or_else(|| {
                    (refusals >= MAX_REFUSALS).then(|| {
                        (
                            now + DAY,
                            format!("credentials rejected (HTTP {status}, {refusals} times)"),
                        )
                    })
                })
                .or_else(|| probe_caps(state, id, key))
                .unwrap_or_else(|| {
                    (
                        now + REFUSAL_PAUSE,
                        format!("request refused (HTTP {status})"),
                    )
                });
            return Err(pause(until, reason));
        }
        200..=399 => {}
        status => return Err(fail(format!("HTTP {status}"))),
    }
    match parse(&reply) {
        Ok(Answer::Ok(value)) => {
            if !caps_call {
                forget_refusals(state, id);
            }
            let _ = state.with_store(|s| s.indexer_outcome(id, None, now));
            Ok(value)
        }
        Ok(Answer::Error { code, description }) if newznab::is_limit_error(code) => Err(pause(
            next_day(now),
            format!("limit reached ({code}: {description})"),
        )),
        Ok(Answer::Error { code, description }) if newznab::is_credentials_error(code) => {
            Err(pause(
                now + DAY,
                format!("credentials rejected ({code}: {description})"),
            ))
        }
        Ok(Answer::Error { code, description }) => {
            Err(fail(format!("error {code}: {description}")))
        }
        Err(e) => Err(fail(e)),
    }
}

fn retry_after(reply: &Reply) -> i64 {
    reply
        .retry_after()
        .unwrap_or(DEFAULT_PAUSE)
        .clamp(60, 7 * DAY)
}

/// The pause a Newznab limit or credentials error demands, whatever the HTTP status.
fn explicit_pause(reply: &Reply, now: i64) -> Option<(i64, String)> {
    let Ok(Answer::Error { code, description }) = newznab::parse_items(&reply.body) else {
        return None;
    };
    if newznab::is_limit_error(code) {
        Some((
            next_day(now),
            format!("limit reached ({code}: {description})"),
        ))
    } else if newznab::is_credentials_error(code) {
        Some((
            now + DAY,
            format!("credentials rejected ({code}: {description})"),
        ))
    } else {
        None
    }
}

/// Asks `t=caps` after a refused call (#48) and returns the pause its answer demands. A good
/// answer proves nothing about the key. Counts as a query and keeps to the daily limit.
fn probe_caps(state: &AppState, id: i64, key: Option<&str>) -> Option<(i64, String)> {
    let now = auth::now();
    let ix = state
        .with_store(|s| -> Result<Option<Indexer>, StoreError> {
            let Some(ix) = s.indexer(id)?.filter(|ix| gate(ix, now, false).is_ok()) else {
                return Ok(None);
            };
            s.count_usage(id, "queries", now)?;
            Ok(Some(ix))
        })
        .ok()?
        .ok()??;
    let reply = state.net().send(api_request(&ix, key, "caps")).ok()?;
    match reply.status {
        401 | 403 => Some((
            now + DAY,
            format!("credentials rejected (HTTP {})", reply.status),
        )),
        429 => Some((now + retry_after(&reply), "HTTP 429".into())),
        _ => explicit_pause(&reply, now),
    }
}

fn count_refusal(state: &AppState, id: i64) -> u32 {
    let mut refusals = state
        .indexer_refusals()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let count = refusals.entry(id).or_insert(0);
    *count = count.saturating_add(1);
    *count
}

fn forget_refusals(state: &AppState, id: i64) {
    state
        .indexer_refusals()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id);
}

fn api_request(ix: &Indexer, key: Option<&str>, t: &str) -> Request {
    let mut r =
        Request::get(format!("{}{}", ix.url.trim_end_matches('/'), ix.api_path)).query("t", t);
    if let Some(k) = key {
        r = r.query("apikey", k);
    }
    r
}

/// Capabilities, from the cache while younger than a week.
pub fn caps(state: &AppState, ix: &Indexer, force: bool) -> Result<Caps, CallError> {
    let now = auth::now();
    if !force
        && let (Some(caps), Some(at)) = (&ix.caps, ix.caps_at)
        && now - at < CAPS_MAX_AGE
    {
        return Ok(caps.clone());
    }
    let caps = call(
        state,
        ix.id,
        false,
        |ix, key| api_request(ix, key, "caps"),
        |reply| newznab::parse_caps(&reply.body),
    )?;
    let _ = state.with_store(|s| s.save_caps(ix.id, &caps, now));
    Ok(caps)
}

/// What a wish is searched with.
#[derive(Clone, Debug)]
pub struct Wish {
    pub id: i64,
    pub series: bool,
    pub name: String,
    pub year: Option<i32>,
    pub imdb: Option<String>,
    pub tvmaze: Option<i64>,
    /// Book wishes: the format and the authors (Stufe 2 phase 6).
    pub book: Option<BookFormat>,
    pub authors: Vec<String>,
    pub quality_height: Option<u32>,
    pub(crate) scope: Option<crate::wanted_scope::SeriesScope>,
    pub(crate) replacement: Option<crate::replacement::Replacement>,
    /// ISO 639-2/B; read from TVmaze on the first search of a series.
    pub original_language: Option<String>,
    /// Made by the server to replace a film by a better version (`upgrades`).
    pub quality_rule: bool,
    /// Wished by the server's owner, whoever approved it; decides about `Indexer::owner_only`.
    pub by_owner: bool,
}

impl Wish {
    pub(crate) fn missing_episodes(&self, s: &Store) -> Result<Option<Vec<u32>>, StoreError> {
        self.scope
            .as_ref()
            .map(|scope| {
                if self.replacement.is_some() {
                    Ok(scope.episodes.clone())
                } else {
                    scope.missing(s, self.tvmaze)
                }
            })
            .transpose()
    }

    /// How many episodes the seasons have, as far as that is known: a wish for a season lists
    /// all of them, held ones too, and the catalog knows those of a series that is there.
    fn season_lengths(&self, s: &Store) -> Result<BTreeMap<u32, u32>, StoreError> {
        if let Some(scope) = &self.scope {
            let whole = scope.episode.is_none() && !scope.episodes.is_empty();
            let length = whole.then_some((scope.season, scope.episodes.len() as u32));
            return Ok(length.into_iter().collect());
        }
        let mut stmt = s.conn().prepare(
            "SELECT e.season, COUNT(DISTINCT e.number)
             FROM episode e JOIN title t ON t.id = e.title_id
             WHERE t.tvmaze_id = ?1 AND e.airdate <= date('now') GROUP BY e.season",
        )?;
        let rows = stmt.query_map([self.tvmaze], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn matches_scope(&self, name: &str, episodes: Option<&[u32]>) -> bool {
        if self.scope.is_none() && self.replacement.is_none() {
            return true;
        }
        let release = release::parse(name);
        if self.replacement.is_some()
            && (release.height.is_none()
                || release.height != self.quality_height
                || (!self.series && release.season.is_some()))
        {
            return false;
        }
        match &self.scope {
            Some(scope) => episodes.is_some_and(|e| scope.matches(&release, e)),
            None => true,
        }
    }
}

const WISH_COLUMNS: &str = "id, kind, name, year, imdb_id, tvmaze_id, format, authors,
    (SELECT json_extract(payload, '$.quality_height') FROM command WHERE id = wanted.command_id), scope, replacement,
    original_language, quality_rule,
     EXISTS (SELECT 1 FROM account WHERE id = wanted.account_id AND kind = 'owner')";

impl Store {
    pub fn wish_for_search(&self, wanted_id: i64) -> Result<Option<Wish>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {WISH_COLUMNS} FROM wanted WHERE id = ?1 AND state = 'monitored'"),
                [wanted_id],
                wish_from_row,
            )
            .optional()?)
    }

    /// Wishes that take what the indexers list as new. Not those of [`crate::upgrades`]: they are
    /// searched for once, with all indexers, and end with it.
    pub fn monitored_wishes(&self) -> Result<Vec<Wish>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {WISH_COLUMNS} FROM wanted WHERE state = 'monitored' AND NOT quality_rule
             ORDER BY id"
        ))?;
        let rows = stmt.query_map([], wish_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Gives wishes back to the search whose last download ended without telling them, as when
    /// the server stopped in between: they stood on "downloading" for good. A failure is being
    /// dealt with for a moment, and "Watch Now" keeps its wishes there between two versions.
    pub fn free_lost_wishes(&self, now: i64) -> Result<usize, StoreError> {
        Ok(self.conn().execute(
            "UPDATE wanted SET state = 'monitored', updated_at = ?1
             WHERE state = 'downloading' AND NOT watch_now
               AND NOT EXISTS (SELECT 1 FROM download d WHERE d.wanted_id = wanted.id
                               AND (d.state IN ('queued', 'downloading', 'completed')
                                    OR d.updated_at > ?1 - 600))",
            [now],
        )?)
    }

    /// Monitored wishes without a download whose last search (or, before the first one, their
    /// creation) is older than `interval`, oldest first, at most `limit` (#91). A wish with a
    /// search job still open is skipped, so the periodic tick never doubles a queued search.
    pub fn wishes_due_for_search(
        &self,
        now: i64,
        interval: i64,
        limit: usize,
    ) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT w.id FROM wanted w
             WHERE w.state = 'monitored'
               AND coalesce(w.last_search_at, w.created_at) <= ?1 - ?2
               AND NOT EXISTS (SELECT 1 FROM download d WHERE d.wanted_id = w.id
                               AND d.state IN ('queued', 'downloading', 'completed'))
               AND NOT EXISTS (SELECT 1 FROM job j WHERE j.key = 'search:' || w.id
                               AND j.state IN ('pending', 'leased'))
             ORDER BY coalesce(w.last_search_at, w.created_at), w.id
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![now, interval, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What the last search of a wish found (#91): when it ran, how many candidates came back
    /// and how many the rules accepted. `None` means unknown, as after a run that failed before
    /// deciding; the web then shows the time without a count.
    pub fn record_wish_search(
        &self,
        wanted_id: i64,
        at: i64,
        candidates: Option<usize>,
        accepted: Option<usize>,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE wanted SET last_search_at = ?2, last_search_candidates = ?3,
                last_search_accepted = ?4 WHERE id = ?1",
            params![
                wanted_id,
                at,
                candidates.map(|c| c as i64),
                accepted.map(|a| a as i64)
            ],
        )?;
        Ok(())
    }

    /// Fulfils wishes whose title reached the library some other way (another downloader, a
    /// copied file), so search and RSS never fetch it again (#83). Series subscriptions without a
    /// scope stay monitored; their releases are filtered per episode in `decide_and_record`.
    pub fn settle_present_wishes(&self) -> Result<usize, StoreError> {
        const HELD: &str = "FROM title t JOIN media_file f ON f.title_id = t.id
             WHERE (t.wikidata_id = wanted.wikidata_id OR t.tvmaze_id = wanted.tvmaze_id)
               AND f.stream_download_id IS NULL
               AND (wanted.format IS NULL OR json_extract(f.book, '$.format') = wanted.format)";
        let now = auth::now();
        let mut settled = self.conn().execute(
            &format!(
                "UPDATE wanted SET state = 'available', updated_at = ?1,
                   title_id = (SELECT t.id {HELD} ORDER BY t.id LIMIT 1)
                 WHERE state = 'monitored' AND kind IN ('movie', 'book') AND scope IS NULL
                   AND replacement IS NULL AND EXISTS (SELECT 1 {HELD})"
            ),
            [now],
        )?;
        // Books wished by title and authors (#47) have no id to join on.
        let manual: Vec<(i64, String, String, Option<String>)> = {
            let mut stmt = self.conn().prepare(
                "SELECT id, name, authors, format FROM wanted
                 WHERE state = 'monitored' AND kind = 'book' AND wikidata_id IS NULL
                   AND replacement IS NULL",
            )?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<Result<_, _>>()?
        };
        for (id, name, authors, format) in manual {
            let authors: Vec<String> = serde_json::from_str(&authors).unwrap_or_default();
            let format = format.as_deref().and_then(BookFormat::parse);
            if let Some(title) = self.held_book(&name, &authors, format, false)? {
                settled += self.conn().execute(
                    "UPDATE wanted SET state = 'available', updated_at = ?2, title_id = ?3
                     WHERE id = ?1",
                    params![id, now, title],
                )?;
            }
        }
        let scoped: Vec<Wish> = {
            let mut stmt = self.conn().prepare(&format!(
                "SELECT {WISH_COLUMNS} FROM wanted
                 WHERE state = 'monitored' AND scope IS NOT NULL AND replacement IS NULL"
            ))?;
            stmt.query_map([], wish_from_row)?
                .collect::<Result<_, _>>()?
        };
        for wish in scoped {
            let Some(scope) = &wish.scope else { continue };
            if scope.episodes.is_empty() || !scope.missing(self, wish.tvmaze)?.is_empty() {
                continue;
            }
            settled += self.conn().execute(
                "UPDATE wanted SET state = 'available', updated_at = ?2,
                   title_id = (SELECT id FROM title WHERE tvmaze_id = ?3 ORDER BY id LIMIT 1)
                 WHERE id = ?1",
                params![wish.id, now, wish.tvmaze],
            )?;
        }
        Ok(settled)
    }

    /// The episodes of a series that wishes of their own fetch right now, except wish `but`.
    fn episodes_coming(&self, tvmaze: i64, but: i64) -> Result<Vec<(u32, u32)>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT json_extract(scope, '$.season'), json_extract(scope, '$.episode') FROM wanted
             WHERE tvmaze_id = ?1 AND id <> ?2 AND state = 'downloading' AND replacement IS NULL
               AND json_extract(scope, '$.episode') IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![tvmaze, but], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every known episode of a series as (season, number), and those that have a file.
    pub(crate) fn series_episodes_held(&self, tvmaze: i64) -> Result<EpisodesHeld, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT e.season, e.number, EXISTS (SELECT 1 FROM media_file f WHERE f.episode_id = e.id
                    AND f.stream_download_id IS NULL),
                coalesce(e.airdate <= date('now'), 0)
             FROM episode e JOIN title t ON t.id = e.title_id WHERE t.tvmaze_id = ?1
             ORDER BY e.season, e.number",
        )?;
        let mut held = EpisodesHeld {
            unplaced: self.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM media_file f JOIN title t ON t.id = f.title_id
                 WHERE t.tvmaze_id = ?1 AND f.episode_id IS NULL
                   AND f.stream_download_id IS NULL)",
                [tvmaze],
                |r| r.get(0),
            )?,
            ..EpisodesHeld::default()
        };
        for row in stmt.query_map([tvmaze], |r| {
            Ok((
                r.get::<_, u32>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })? {
            let (season, number, present, aired) = row?;
            if season > 0 {
                held.order.push((season, number));
            }
            if aired {
                held.known.insert((season, number));
            }
            if present {
                held.present.insert((season, number));
            }
        }
        Ok(held)
    }
}

/// Episodes of a series as (season, number): those aired by today, and those with a file.
#[derive(Debug, Default)]
pub(crate) struct EpisodesHeld {
    known: std::collections::HashSet<(u32, u32)>,
    present: std::collections::HashSet<(u32, u32)>,
    /// Files of the series the catalog could not place on an episode (another numbering, such
    /// as absolute episodes against TVmaze's yearly seasons): what is held is then unknown.
    unplaced: bool,
    /// Regular episodes (no specials) in catalog order, for episodes counted through (#10).
    order: Vec<(u32, u32)>,
}

impl EpisodesHeld {
    /// Whether an aired episode still has no file. Unplaced files leave it open (`false`), so
    /// another numbering does not make a subscription search forever.
    pub(crate) fn lacks_aired(&self) -> bool {
        !self.unplaced && self.known.iter().any(|e| !self.present.contains(e))
    }

    /// Whether a release for a series subscription brings an episode the library lacks (#83):
    /// an episode release needs one missing episode, a season pack a season without any file
    /// (it would fetch the held ones again), a pack without a season an empty library. With
    /// unplaced files nothing is taken automatically; a request for a season still works.
    pub(crate) fn fills_gap(&self, release: &release::Release) -> bool {
        if self.unplaced {
            return false;
        }
        match (release.season, &release.episodes[..]) {
            // An episode counted through without seasons ("E41") is the 41st regular episode.
            (None, [number]) if *number > 0 && (*number as usize) <= self.order.len() => {
                !self.present.contains(&self.order[*number as usize - 1])
            }
            (None, _) => self.present.is_empty(),
            (Some(season), []) => !self.present.iter().any(|&(s, _)| s == season),
            (Some(season), episodes) => episodes
                .iter()
                .any(|&e| !self.present.contains(&(season, e))),
        }
    }
}

fn wish_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Wish> {
    Ok(Wish {
        id: r.get(0)?,
        series: r.get::<_, String>(1)? == "series",
        name: r.get(2)?,
        year: r.get(3)?,
        imdb: r.get(4)?,
        tvmaze: r.get(5)?,
        book: r
            .get::<_, Option<String>>(6)?
            .as_deref()
            .and_then(BookFormat::parse),
        authors: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        quality_height: r.get(8)?,
        scope: crate::wanted_scope::json_column(r, 9)?,
        replacement: crate::wanted_scope::json_column(r, 10)?,
        original_language: r.get(11)?,
        quality_rule: r.get(12)?,
        by_owner: r.get(13)?,
    })
}

/// The ids an indexer can be asked by for a wish, in order: TVmaze, then IMDb. Books have none.
fn id_params(caps: &Caps, wish: &Wish) -> Vec<(&'static str, String)> {
    let imdb = wish
        .imdb
        .as_deref()
        .map(|i| i.trim_start_matches("tt").to_owned());
    let mut ids = Vec::new();
    if wish.book.is_some() {
        return ids;
    }
    if wish.series {
        // A season the indexer cannot ask for goes by name anyway (see `search_request`).
        if wish.scope.as_ref().is_some_and(|scope| {
            !caps.tv_param("season") || (scope.episode.is_some() && !caps.tv_param("ep"))
        }) {
            return ids;
        }
        if let Some(id) = wish.tvmaze.filter(|_| caps.tv_param("tvmazeid")) {
            ids.push(("tvmazeid", id.to_string()));
        }
        if let Some(id) = imdb.filter(|_| caps.tv_param("imdbid")) {
            ids.push(("imdbid", id));
        }
    } else if let Some(id) = imdb.filter(|_| caps.movie_param("imdbid")) {
        ids.push(("imdbid", id));
    }
    ids
}

/// The search for a wish and whether it asks by id; `id` None asks by the name.
fn search_request(
    ix: &Indexer,
    key: Option<&str>,
    caps: &Caps,
    wish: &Wish,
    id: Option<&(&'static str, String)>,
) -> (Request, bool) {
    let cats = |c: &[u32]| c.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let text = match wish.year.filter(|_| !wish.series) {
        Some(y) => format!("{} {y}", wish.name),
        None => wish.name.clone(),
    };
    if let Some(format) = wish.book {
        // shortcut: free text over `t=search` works on every indexer; `t=book` with `title` and
        // `author` would narrow it where the caps offer it.
        let book_cats = match format {
            BookFormat::Ebook => &ix.book_categories,
            BookFormat::Audiobook => &ix.audiobook_categories,
        };
        let surname = wish
            .authors
            .first()
            .and_then(|a| a.split(',').next())
            .and_then(|a| a.split_whitespace().last())
            .unwrap_or_default();
        let q = format!("{surname} {}", wish.name).trim().to_owned();
        return (
            api_request(ix, key, "search")
                .query("cat", cats(book_cats))
                .query("q", q),
            false,
        );
    }
    if wish.series {
        let base = if caps.tv_search.is_empty() {
            api_request(ix, key, "search")
        } else {
            api_request(ix, key, "tvsearch")
        }
        .query("cat", cats(&ix.tv_categories));
        let mut base = base;
        if let Some(scope) = &wish.scope {
            if !caps.tv_param("season") || (scope.episode.is_some() && !caps.tv_param("ep")) {
                return (
                    base.query("q", format!("{} {}", wish.name, scope.label())),
                    false,
                );
            }
            base = base.query("season", scope.season.to_string());
            if let Some(episode) = scope.episode {
                base = base.query("ep", episode.to_string());
            }
        }
        match id {
            Some((param, value)) => (base.query(param, value.clone()), true),
            None => (base.query("q", wish.name.clone()), false),
        }
    } else {
        let base = if caps.movie_search.is_empty() {
            api_request(ix, key, "search")
        } else {
            api_request(ix, key, "movie")
        }
        .query("cat", cats(&ix.movie_categories));
        match id {
            Some((param, value)) => (base.query(param, value.clone()), true),
            None => (base.query("q", text), false),
        }
    }
}

/// The candidate and where it came from; the link loses the key here.
fn candidate(
    ix: &Indexer,
    key: Option<&str>,
    item: &Item,
    id_match: bool,
) -> (Candidate, ReleaseMeta) {
    let link = if item.link.is_empty() {
        item.magnet.clone().unwrap_or_default()
    } else {
        item.link.clone()
    };
    (
        Candidate {
            name: item.title.clone(),
            indexer: ix.name.clone(),
            size_mb: item.size.map(|s| s / (1024 * 1024)),
            id_match,
            default_language: ix.default_language.clone(),
        },
        ReleaseMeta {
            indexer_id: Some(ix.id),
            eapi_source_id: None,
            protocol: Some(ix.protocol.as_str().into()),
            guid: (!item.guid.is_empty()).then(|| item.guid.clone()),
            link: Some(redact(&link, key, KEY_PLACEHOLDER)),
        },
    )
}

#[derive(Clone, Debug, Serialize)]
pub struct IndexerRun {
    pub indexer_id: i64,
    pub name: String,
    pub outcome: &'static str,
    pub reason: Option<String>,
    pub until: Option<i64>,
    pub items: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchReport {
    pub run_id: String,
    pub wanted_id: i64,
    pub indexers: Vec<IndexerRun>,
    /// Direct book sources of this run (D93); empty for everything else.
    pub direct: Vec<crate::eapi::SourceRun>,
    pub candidates: usize,
    pub accepted: usize,
    pub chosen: Vec<String>,
}

fn run_id(prefix: &str) -> String {
    let token = auth::new_token().unwrap_or_default();
    format!("{prefix}-{}", &token[..token.len().min(12)])
}

/// Decides, marks one choice per movie or per episode group, and stores the run.
fn decide_and_record(
    state: &AppState,
    wish: &Wish,
    run: &str,
    found: Vec<(Candidate, ReleaseMeta)>,
) -> Result<(usize, Vec<String>), String> {
    let (season_episodes, held_languages) = state
        .with_store(|s| -> Result<_, StoreError> {
            let raised = wish.replacement.as_ref().filter(|_| wish.quality_rule);
            let held = match raised {
                Some(original) => crate::upgrades::held_languages(s, original.file_id)?,
                None => Vec::new(),
            };
            Ok((wish.season_lengths(s)?, held))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let target = Target {
        names: vec![wish.name.clone()],
        year: wish.year,
        series: wish.series,
        season: wish.scope.as_ref().map(|scope| scope.season),
        episode: wish.scope.as_ref().and_then(|scope| scope.episode),
        season_episodes,
        unattended: wish.quality_rule,
        held_languages,
        original_language: wish.original_language.clone(),
    };
    let kind = if wish.series { "series" } else { "movie" };
    let missing = state
        .with_store(|s| wish.missing_episodes(s))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let held = match wish.tvmaze {
        Some(tvmaze) if wish.series && wish.scope.is_none() && wish.replacement.is_none() => Some(
            state
                .with_store(|s| s.series_episodes_held(tvmaze))
                .map_err(|e| e.message().to_owned())?
                .map_err(|e| e.to_string())?,
        ),
        _ => None,
    };
    // Somebody watches these now: another wish of the series is fetching them.
    let coming = match wish.tvmaze {
        Some(tvmaze) if wish.series && wish.replacement.is_none() => state
            .with_store(|s| s.episodes_coming(tvmaze, wish.id))
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())?,
        _ => Vec::new(),
    };
    let comes = |name: &str| {
        let r = release::parse(name);
        let there = |season| r.episodes.iter().all(|&e| coming.contains(&(season, e)));
        !r.episodes.is_empty() && r.season.is_some_and(there)
    };
    let mut meta: HashMap<(String, String), std::collections::VecDeque<ReleaseMeta>> =
        HashMap::new();
    let candidates: Vec<Candidate> = found
        .into_iter()
        .filter(|(c, _)| wish.matches_scope(&c.name, missing.as_deref()))
        .filter(|(c, _)| {
            held.as_ref()
                .is_none_or(|h| h.fills_gap(&release::parse(&c.name)))
        })
        .filter(|(c, _)| coming.is_empty() || !comes(&c.name))
        .map(|(c, m)| {
            meta.entry((c.indexer.clone(), c.name.clone()))
                .or_default()
                .push_back(m);
            c
        })
        .collect();
    let verdicts = match wish.book {
        Some(format) => state
            .with_store(|s| crate::rules::decide_book(s, format, wish, candidates))
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())?,
        None => state
            .with_store(|s| -> Result<_, StoreError> {
                let library = wish
                    .replacement
                    .as_ref()
                    .map(|r| r.library_id)
                    .or_else(|| wish.scope.as_ref().and_then(|s| s.library_id));
                let Some((_, mut rules)) = s.rules_for(kind, library)? else {
                    return Ok(None);
                };
                crate::rules::requested_quality(&mut rules, wish.quality_height);
                if wish.quality_rule {
                    // The room for it was measured with this limit.
                    let max = crate::upgrades::DEFAULT_MAX_MB;
                    rules.profile.max_size_mb.get_or_insert(max);
                }
                crate::rules::decide_with_rules(s, &rules, &target, None, candidates).map(Some)
            })
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())?,
    }
    .ok_or("there is no library of this kind yet")?;
    let mut groups_done = std::collections::HashSet::new();
    let mut chosen = Vec::new();
    let rows: Vec<DecisionRow<'_>> = verdicts
        .iter()
        .map(|v: &Verdict| {
            let group = if wish.scope.is_some() {
                (None, Vec::new())
            } else {
                (v.release.season, v.release.episodes.clone())
            };
            let pick = v.accepted() && groups_done.insert(group);
            if pick {
                chosen.push(v.candidate.name.clone());
            }
            DecisionRow {
                verdict: v,
                chosen: pick,
                meta: meta
                    .get_mut(&(v.candidate.indexer.clone(), v.candidate.name.clone()))
                    .and_then(std::collections::VecDeque::pop_front)
                    .unwrap_or_default(),
            }
        })
        .collect();
    let accepted = verdicts.iter().filter(|v| v.accepted()).count();
    state
        .with_store(|s| s.record_decisions(Some(wish.id), run, &rows))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    Ok((accepted, chosen))
}

/// One indexer's answer to a wish: what happened and what it offers.
fn ask(
    state: &AppState,
    ix: &Indexer,
    wish: &Wish,
    torrent_on: bool,
) -> (IndexerRun, Vec<(Candidate, ReleaseMeta)>) {
    let run = |outcome, reason, until, items| IndexerRun {
        indexer_id: ix.id,
        name: ix.name.clone(),
        outcome,
        reason,
        until,
        items,
    };
    if ix.protocol == Protocol::Torznab && !torrent_on {
        let skipped = run("skipped", Some("torrent_disabled".into()), None, 0);
        return (skipped, Vec::new());
    }
    if ix.owner_only && !wish.by_owner {
        return (run("skipped", Some(OWNER_ONLY.into()), None, 0), Vec::new());
    }
    let result = caps(state, ix, false).and_then(|caps| {
        let fetch = |id: Option<&(&'static str, String)>| {
            let mut id_search = false;
            let items = call(
                state,
                ix.id,
                false,
                |ix, key| {
                    let (r, by_id) = search_request(ix, key, &caps, wish, id);
                    id_search = by_id;
                    r
                },
                |reply| newznab::parse_items(&reply.body),
            )?;
            Ok::<_, CallError>((items, id_search))
        };
        // An indexer can offer an id parameter yet not know the title under it (one answered
        // `tvmazeid` for a German series with nothing, `imdbid` with season 1 under its
        // English title); the next id and finally the name still find it.
        for id in &id_params(&caps, wish) {
            let (items, by_id) = fetch(Some(id))?;
            if !items.is_empty() {
                return Ok((items, by_id));
            }
        }
        fetch(None)
    });
    match result {
        Ok((items, by_id)) => {
            let key = state
                .with_store(|s| s.indexer_key(ix.id))
                .ok()
                .and_then(Result::ok)
                .flatten();
            let found = items
                .iter()
                .map(|item| {
                    // An id search counts as a match unless the item names another id.
                    let id_match = by_id
                        && match (&wish.imdb, &item.imdb, wish.tvmaze, item.tvmaze) {
                            (Some(a), Some(b), _, _) => a == b,
                            (_, _, Some(a), Some(b)) => a == b,
                            _ => true,
                        };
                    candidate(ix, key.as_deref(), item, id_match)
                })
                .collect();
            (run("ok", None, None, items.len()), found)
        }
        Err(e) => {
            let (outcome, reason, until) = e.report();
            (run(outcome, Some(reason), until, 0), Vec::new())
        }
    }
}

/// Searches every enabled indexer for one wish. Blocking: run inside `spawn_blocking`.
pub fn search_wanted(state: &AppState, wanted_id: i64) -> Result<SearchReport, String> {
    let (wish, indexers) = state
        .with_store(|s| -> Result<_, StoreError> {
            s.settle_present_wishes()?;
            Ok((s.wish_for_search(wanted_id)?, s.indexers()?))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let mut wish = wish.ok_or("the wish is not monitored")?;
    fill_original_language(state, &mut wish);
    let torrent_on = state
        .with_store(|s| s.torrent_enabled())
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false);
    // Somebody who only wants to watch now takes nothing from an indexer that forbids it (D136)
    // and does not wait for its answer.
    let only_watched = crate::watch_now::marks(state, wanted_id) == (true, false);
    // All at the same time, each within its own limits and pauses; the answers keep the
    // indexers' order.
    let answers: Vec<(IndexerRun, Vec<(Candidate, ReleaseMeta)>)> = std::thread::scope(|scope| {
        let wish = &wish;
        let asked: Vec<_> = indexers
            .iter()
            .filter(|i| i.enabled && (i.streaming || !only_watched))
            .map(|ix| scope.spawn(move || ask(state, ix, wish, torrent_on)))
            .collect();
        asked
            .into_iter()
            .map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    });
    let mut runs = Vec::new();
    let mut found = Vec::new();
    for (run, hits) in answers {
        runs.push(run);
        found.extend(hits);
    }
    // Book wishes also ask the operator's direct sources (D93); audiobooks stay with the indexers.
    let mut direct = Vec::new();
    if wish.book == Some(BookFormat::Ebook) {
        let (source_runs, hits) = crate::eapi::candidates(state, &wish);
        direct = source_runs;
        found.extend(hits);
    }
    let run = run_id("search");
    let candidates = found.len();
    let decided = if found.is_empty() {
        Ok((0, Vec::new()))
    } else {
        decide_and_record(state, &wish, &run, found)
    };
    // The re-search and the web need when the last search ran and what it found, also when the
    // run failed before deciding (#91).
    let _ = state.with_store(|s| {
        s.record_wish_search(
            wanted_id,
            auth::now(),
            Some(candidates),
            decided.as_ref().ok().map(|(accepted, _)| *accepted),
        )
    });
    let (accepted, chosen) = decided?;
    Ok(SearchReport {
        run_id: run,
        wanted_id,
        indexers: runs,
        direct,
        candidates,
        accepted,
        chosen,
    })
}

/// Reads a series' original language from TVmaze once, or from another wish for the series, and
/// keeps it on the wish. Without it (no TVmaze id, source unreachable, a language without a code
/// here) untagged releases stay English.
/// ponytail: movies have no source yet; Wikidata P364 would give theirs.
fn fill_original_language(state: &AppState, wish: &mut Wish) {
    if wish.original_language.is_some() || !wish.series || wish.book.is_some() {
        return;
    }
    let Some(id) = wish.tvmaze else {
        return;
    };
    let known = state.with_store(|s| {
        let sql = "SELECT max(original_language) FROM wanted WHERE tvmaze_id = ?1";
        s.conn().query_row(sql, [id], |r| r.get(0))
    });
    let known: Option<String> = known.ok().and_then(Result::ok).flatten();
    let code = known.or_else(|| {
        let url = format!("{}/shows/{id}", crate::metadata::TVMAZE_API);
        let show = state.metadata().get_json(&url, &[]).ok()??;
        let code = symmedia_domain::release::language_code(show["language"].as_str()?)?;
        Some(code.to_owned())
    });
    let Some(code) = code else {
        return;
    };
    let _ = state.with_store(|s| {
        s.conn().execute(
            "UPDATE wanted SET original_language = ?2 WHERE id = ?1",
            params![wish.id, code],
        )
    });
    wish.original_language = Some(code);
}

/// Latest releases of every enabled indexer, matched against the monitored wishes.
pub fn rss_sync(state: &AppState) -> Result<Value, String> {
    let (wishes, indexers) = state
        .with_store(|s| -> Result<_, StoreError> {
            s.settle_present_wishes()?;
            Ok((s.monitored_wishes()?, s.indexers()?))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if wishes.is_empty() {
        return Ok(json!({ "indexers": [], "decided": [] }));
    }
    let torrent_on = state
        .with_store(|s| s.torrent_enabled())
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false);
    let mut runs = Vec::new();
    let mut per_wish: HashMap<i64, Vec<(Candidate, ReleaseMeta)>> = HashMap::new();
    for ix in indexers
        .iter()
        .filter(|i| i.enabled && (torrent_on || i.protocol == Protocol::Newznab))
    {
        let mine = |w: &&Wish| w.by_owner || !ix.owner_only;
        if !wishes.iter().any(|w| mine(&w)) {
            runs.push(json!({ "indexer": ix.name, "outcome": "skipped", "reason": OWNER_ONLY }));
            continue;
        }
        if let Some(limit) = ix.daily_limit.filter(|_| share_used(ix)) {
            runs.push(json!({
                "indexer": ix.name, "outcome": "skipped",
                "reason": format!("rss_share_used ({}/{limit})", ix.queries_today),
                "until": next_day(auth::now()),
            }));
            continue;
        }
        let books = wishes.iter().filter(mine).any(|w| w.book.is_some());
        let cats: Vec<String> = ix
            .movie_categories
            .iter()
            .chain(&ix.tv_categories)
            .chain(books.then_some(&ix.book_categories).into_iter().flatten())
            .chain(
                books
                    .then_some(&ix.audiobook_categories)
                    .into_iter()
                    .flatten(),
            )
            .map(u32::to_string)
            .collect();
        let items = call(
            state,
            ix.id,
            false,
            |ix, key| api_request(ix, key, "search").query("cat", cats.join(",")),
            |reply| newznab::parse_items(&reply.body),
        );
        let items = match items {
            Ok(items) => items,
            Err(e) => {
                let (outcome, reason, until) = e.report();
                runs.push(json!({"indexer": ix.name, "outcome": outcome, "reason": reason, "until": until}));
                continue;
            }
        };
        runs.push(json!({"indexer": ix.name, "outcome": "ok", "items": items.len()}));
        let key = state
            .with_store(|s| s.indexer_key(ix.id))
            .ok()
            .and_then(Result::ok)
            .flatten();
        for item in &items {
            let parsed_key = release::title_key(&release::parse(&item.title).title);
            for wish in wishes.iter().filter(mine) {
                let by_id = match (&wish.imdb, &item.imdb, wish.tvmaze, item.tvmaze) {
                    (Some(a), Some(b), _, _) => Some(a == b),
                    (_, _, Some(a), Some(b)) => Some(a == b),
                    _ => None,
                };
                let matches = match wish.book {
                    Some(format) => symmedia_domain::books::names_match(
                        &crate::rules::book_target(wish, format, Vec::new(), Vec::new()),
                        &item.title,
                    ),
                    None => by_id.unwrap_or_else(|| {
                        !parsed_key.is_empty() && parsed_key == release::title_key(&wish.name)
                    }),
                };
                if matches {
                    per_wish.entry(wish.id).or_default().push(candidate(
                        ix,
                        key.as_deref(),
                        item,
                        by_id == Some(true),
                    ));
                }
            }
        }
    }
    let mut decided = Vec::new();
    for wish in &wishes {
        if let Some(found) = per_wish.remove(&wish.id) {
            let run = run_id("rss");
            let (accepted, chosen) = match decide_and_record(state, wish, &run, found) {
                Ok(decision) => decision,
                Err(error) => {
                    decided.push(json!({ "wanted_id": wish.id, "error": error }));
                    continue;
                }
            };
            let handed = crate::downloads::send_chosen(state, wish.id, &run);
            decided.push(json!({
                "wanted_id": wish.id, "accepted": accepted, "chosen": chosen,
                "download": handed.as_ref().ok().copied().flatten(), "handover_error": handed.err()
            }));
        }
    }
    Ok(json!({ "indexers": runs, "decided": decided }))
}

/// What a grab returns: the file for the download client, or a magnet link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Grabbed {
    Nzb { name: String, data: Vec<u8> },
    Torrent { name: String, data: Vec<u8> },
    Magnet { name: String, uri: String },
}

/// The NZB files fetched last, by indexer and link. Indexers count every fetch and lock the key
/// of somebody who takes the same release again and again (it happened, 2026-12-27): "watch now"
/// pressed again or a second try after a failure must not ask them again.
// ponytail: in memory, so a restart may ask once more. Upgrade: a table, when that ever counts.
#[derive(Default)]
pub struct Taken(std::collections::VecDeque<((i64, String), Vec<u8>)>);

/// Together they take at most this much memory; the NZB of a 40 GB film has about 5 MB.
const TAKEN_MAX: usize = 64 << 20;

impl Taken {
    fn get(&self, indexer: i64, link: &str) -> Option<Vec<u8>> {
        let same = |((i, l), _): &&((i64, String), Vec<u8>)| *i == indexer && l == link;
        self.0.iter().find(same).map(|(_, nzb)| nzb.clone())
    }

    fn keep(&mut self, indexer: i64, link: String, nzb: &[u8]) {
        self.0.push_back(((indexer, link), nzb.to_vec()));
        while self.0.iter().map(|(_, nzb)| nzb.len()).sum::<usize>() > TAKEN_MAX {
            self.0.pop_front();
        }
    }
}

/// Indexer, name, protocol and redacted link of a stored decision.
type GrabSource = (Option<i64>, String, Option<String>, Option<String>);

/// Fetches the chosen release of a decision (grab limit applies). Blocking.
pub fn grab(state: &AppState, decision_id: i64) -> Result<Grabbed, CallError> {
    let row: Option<GrabSource> = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT indexer_id, name, protocol, link FROM release_decision WHERE id = ?1",
                    [decision_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
        })
        .map_err(|e| store_err(e.message()))?
        .map_err(store_err)?;
    let (Some(indexer_id), name, protocol, Some(link)) =
        row.ok_or_else(|| CallError::Failed("unknown decision".into()))?
    else {
        return Err(CallError::Failed("decision without indexer link".into()));
    };
    // The last gate for every way to a release: also a decision from before the choice was made.
    let allowed = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT NOT owner_only OR EXISTS (
                     SELECT 1 FROM release_decision d JOIN wanted w ON w.id = d.wanted_id
                     JOIN account a ON a.id = w.account_id
                     WHERE d.id = ?2 AND a.kind = 'owner')
                 FROM indexer WHERE id = ?1",
                    [indexer_id, decision_id],
                    |r| r.get::<_, bool>(0),
                )
                .optional()
        })
        .map_err(|e| store_err(e.message()))?
        .map_err(store_err)?;
    if allowed == Some(false) {
        return Err(CallError::Closed(Closed {
            reason: OWNER_ONLY.into(),
            until: None,
        }));
    }
    let torrent = protocol.as_deref() == Some("torznab");
    let mark = || {
        let _ = state.with_store(|s| {
            s.conn().execute(
                "UPDATE release_decision SET grabbed_at = ?2 WHERE id = ?1",
                params![decision_id, auth::now()],
            )
        });
    };
    if link.starts_with("magnet:") {
        // Counts against the grab limit like any other grab, without a request.
        let now = auth::now();
        state
            .with_store(|s| -> Result<Result<(), CallError>, StoreError> {
                let Some(ix) = s.indexer(indexer_id)? else {
                    return Ok(Err(CallError::Failed("indexer removed".into())));
                };
                if let Err(closed) = gate(&ix, now, true) {
                    return Ok(Err(CallError::Closed(closed)));
                }
                s.count_usage(indexer_id, "grabs", now)?;
                Ok(Ok(()))
            })
            .map_err(|e| store_err(e.message()))?
            .map_err(store_err)??;
        mark();
        return Ok(Grabbed::Magnet { name, uri: link });
    }
    let taken = || state.taken.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(data) = taken().get(indexer_id, &link).filter(|_| !torrent) {
        mark();
        return Ok(Grabbed::Nzb { name, data });
    }
    let reply = call(
        state,
        indexer_id,
        true,
        |_, key| Request::get(link.replace(KEY_PLACEHOLDER, key.unwrap_or(""))),
        |reply| Ok(Answer::Ok(reply.clone())),
    )?;
    if (300..400).contains(&reply.status) {
        let location = reply.header("location").unwrap_or("").to_owned();
        if location.starts_with("magnet:") {
            mark();
            return Ok(Grabbed::Magnet {
                name,
                uri: location,
            });
        }
        return Err(CallError::Failed(format!(
            "grab redirected (HTTP {})",
            reply.status
        )));
    }
    let head = String::from_utf8_lossy(&reply.body[..reply.body.len().min(4096)]).to_lowercase();
    if torrent {
        if !reply.body.starts_with(b"d") {
            return Err(CallError::Failed("answer is not a torrent file".into()));
        }
        mark();
        return Ok(Grabbed::Torrent {
            name,
            data: reply.body,
        });
    }
    if head.contains("<error")
        && let Ok(Answer::Error { code, description }) = newznab::parse_items(&reply.body)
    {
        return Err(CallError::Failed(format!("error {code}: {description}")));
    }
    if !head.contains("<nzb") {
        return Err(CallError::Failed("answer is not an NZB file".into()));
    }
    taken().keep(indexer_id, link, &reply.body);
    mark();
    Ok(Grabbed::Nzb {
        name,
        data: reply.body,
    })
}

// Jobs -----------------------------------------------------------------------------------

pub fn search_key(wanted_id: i64) -> String {
    format!("search:{wanted_id}")
}

/// Queues a search for a newly monitored wish.
pub fn enqueue_search(state: &AppState, wanted_id: i64) {
    let _ = state.with_store(|s| {
        s.enqueue_job(
            "search",
            &search_key(wanted_id),
            &json!({ "wanted_id": wanted_id }),
            auth::now(),
        )
    });
    crate::jobs::wake(state);
}

/// The same for a wish that takes more than before: a search on its way asked too few (D136).
pub fn search_again(state: &AppState, wanted_id: i64) {
    let _ = state.with_store(|s| {
        s.enqueue_job_again(
            "search",
            &search_key(wanted_id),
            &json!({ "wanted_id": wanted_id }),
            auth::now(),
        )
    });
    crate::jobs::wake(state);
}

/// Keeps exactly one RSS job pending while enabled indexers exist; an earlier wish moves it up.
pub fn enqueue_rss(state: &AppState, delay: i64) {
    let run_at = auth::now() + delay;
    let queued = state.with_store(|s| -> Result<bool, StoreError> {
        let any = s.indexers()?.iter().any(|i| i.enabled);
        if !any {
            return Ok(false);
        }
        let moved = s.conn().execute(
            "UPDATE job SET run_after = MIN(run_after, ?1) WHERE kind = 'rss' AND state = 'pending'",
            [run_at],
        )?;
        if moved == 0 {
            s.enqueue_job("rss", &format!("rss:{run_at}"), &json!({}), run_at)?;
        }
        Ok(true)
    });
    if matches!(queued, Ok(Ok(true))) {
        crate::jobs::wake(state);
    }
}

/// Searches again for monitored wishes whose last search found nothing (#91): a bounded batch,
/// oldest first, so a wish does not stay unsearched after the first empty run. Blocking: run
/// inside `spawn_blocking`.
pub fn research_sweep(state: &AppState) -> Result<Value, String> {
    let now = auth::now();
    let (due, usable) = state
        .with_store(|s| -> Result<_, StoreError> {
            s.settle_present_wishes()?;
            s.free_lost_wishes(now)?;
            let indexers = s.indexers()?;
            // A wish search asks every enabled indexer, so it is pointless while all of them are
            // closed (limits, pause, disabled): the wishes stay due for the next day.
            let usable = indexers
                .iter()
                .any(|ix| ix.enabled && gate(ix, now, false).is_ok());
            let due = if usable {
                s.wishes_due_for_search(now, RESEARCH_INTERVAL, RESEARCH_BATCH)?
            } else {
                Vec::new()
            };
            Ok((due, usable))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if !usable {
        return Ok(json!({ "searched": [], "skipped": "no indexer can be asked" }));
    }
    for wanted_id in &due {
        enqueue_search(state, *wanted_id);
    }
    Ok(json!({ "searched": due }))
}

/// Keeps one re-search tick pending while enabled indexers exist, like `enqueue_rss`.
pub fn enqueue_research(state: &AppState, delay: i64) {
    let run_at = auth::now() + delay;
    let queued = state.with_store(|s| -> Result<bool, StoreError> {
        let any = s.indexers()?.iter().any(|i| i.enabled);
        if !any {
            return Ok(false);
        }
        let moved = s.conn().execute(
            "UPDATE job SET run_after = MIN(run_after, ?1)
             WHERE kind = 'research' AND state = 'pending'",
            [run_at],
        )?;
        if moved == 0 {
            s.enqueue_job(
                "research",
                &format!("research:{run_at}"),
                &json!({}),
                run_at,
            )?;
        }
        Ok(true)
    });
    if matches!(queued, Ok(Ok(true))) {
        crate::jobs::wake(state);
    }
}

// HTTP -----------------------------------------------------------------------------------

fn validate(i: &mut IndexerInput) -> Result<(), ApiError> {
    i.name = api::clean_name(&i.name, 80)?;
    i.url = api::clean_http_url(&i.url)?;
    if !i.api_path.starts_with('/') || i.api_path.len() > 100 {
        return Err(ApiError::invalid("api_path must start with /"));
    }
    if i.api_key.as_ref().is_some_and(|k| k.len() > 500) {
        return Err(ApiError::invalid("api_key is too long"));
    }
    if i.movie_categories.len() > 50 || i.tv_categories.len() > 50 {
        return Err(ApiError::invalid("at most 50 categories"));
    }
    i.default_language = i
        .default_language
        .take()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty());
    if i.default_language
        .as_ref()
        .is_some_and(|l| l.len() != 3 || !l.bytes().all(|b| b.is_ascii_lowercase()))
    {
        return Err(ApiError::invalid(
            "default_language must be an ISO 639-2 code such as ger",
        ));
    }
    Ok(())
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let indexers = state
        .with_store(|s| s.indexers())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "indexers": indexers })))
}

async fn save(
    state: AppState,
    id: Option<i64>,
    mut body: IndexerInput,
) -> Result<Indexer, ApiError> {
    validate(&mut body)?;
    let saved = state
        .with_store(|s| s.save_indexer(id, &body))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("name_taken", "this name is already in use"))?;
    // What it no longer lets play while it downloads stops now (D136).
    crate::usenet_stream::sweep(&state);
    enqueue_rss(&state, 0);
    // A server set up without indexers has no re-search tick yet (#91): the first saved
    // indexer starts it, an existing tick only moves earlier.
    enqueue_research(&state, 60);
    state
        .with_store(|s| s.indexer(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<IndexerInput>,
) -> Result<Response, ApiError> {
    let ix = save(state, None, body).await?;
    Ok((StatusCode::CREATED, api::ok(json!({ "indexer": ix }))).into_response())
}

fn existing(state: &AppState, key: &str) -> Result<i64, ApiError> {
    let id = api::parse_id(key)?;
    state
        .with_store(|s| s.indexer(id))?
        .map_err(ApiError::internal)?
        .map(|i| i.id)
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<IndexerInput>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?;
    // A corrected key or address starts over.
    forget_refusals(&state, id);
    let ix = save(state, Some(id), body).await?;
    Ok(api::ok(json!({ "indexer": ix })))
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = existing(&state, &key)?;
    state
        .with_store(|s| s.delete_indexer(id))?
        .map_err(ApiError::internal)?;
    crate::usenet_stream::sweep(&state);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn resume(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?;
    forget_refusals(&state, id);
    state
        .with_store(|s| s.resume_indexer(id))?
        .map_err(ApiError::internal)?;
    let ix = state
        .with_store(|s| s.indexer(id))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "indexer": ix })))
}

/// `POST /api/v1/indexers/{id}/test`: fetches the capabilities now (counts as a query).
pub(crate) async fn test(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?;
    let ix = state
        .with_store(|s| s.indexer(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || caps(&worker, &ix, true))
        .await
        .map_err(ApiError::internal)?;
    match result {
        Ok(caps) => Ok(api::ok(json!({ "ok": true, "caps": caps }))),
        Err(e) => {
            let (outcome, reason, until) = e.report();
            Ok(api::ok(
                json!({ "ok": false, "outcome": outcome, "reason": reason, "until": until }),
            ))
        }
    }
}

/// `POST /api/v1/wanted/{id}/search`: searches now and stores the decisions.
pub(crate) async fn search_now(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let monitored = state
        .with_store(|s| s.wish_for_search(id))?
        .map_err(ApiError::internal)?
        .is_some();
    if !monitored {
        return Err(ApiError::conflict(
            "not_monitored",
            "only monitored wishes are searched",
        ));
    }
    let worker = state.clone();
    let (report, handed) = tokio::task::spawn_blocking(move || {
        let report = search_wanted(&worker, id)?;
        let handed = crate::downloads::send_chosen(&worker, id, &report.run_id);
        Ok::<_, String>((report, handed))
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(|e| ApiError::conflict("search_failed", e))?;
    Ok(api::ok(json!({
        "search": report,
        "download": handed.as_ref().ok(),
        "handover_error": handed.err(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Net, NetError};
    #[allow(unused_imports)]
    use crate::server::testing::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CAPS: &str = r#"<caps><searching><search available="yes" supportedParams="q"/>
        <movie-search available="yes" supportedParams="q,imdbid"/>
        <tv-search available="yes" supportedParams="q,season,ep,tvmazeid,imdbid"/></searching>
        <categories><category id="2000" name="Movies"/></categories></caps>"#;

    /// A test indexer in memory: answers caps and searches, counts calls, and after `limit`
    /// searches answers 429 (or a Newznab limit error).
    struct FakeIndexer {
        searches: AtomicUsize,
        added: AtomicUsize,
        limit: usize,
        newznab_limit: bool,
        seen: Mutex<Vec<Request>>,
    }

    impl FakeIndexer {
        fn new(limit: usize, newznab_limit: bool) -> Self {
            Self {
                searches: AtomicUsize::new(0),
                added: AtomicUsize::new(0),
                limit,
                newznab_limit,
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            headers: vec![("Retry-After".into(), "120".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    impl Net for FakeIndexer {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            self.seen.lock().unwrap().push(r.clone());
            if r.url.contains("unreachable") {
                return Err(NetError::Connect(format!(
                    "{}?apikey={} refused",
                    r.url,
                    r.param("apikey").unwrap_or("")
                )));
            }
            if r.param("mode") == Some("addfile") {
                let n = self.added.fetch_add(1, Ordering::SeqCst);
                let id = if n == 0 {
                    "rss-test".to_owned()
                } else {
                    format!("rss-test-{n}")
                };
                return Ok(reply(
                    200,
                    &format!(r#"{{"status":true,"nzo_ids":["{id}"]}}"#),
                ));
            }
            if r.param("t") == Some("caps") {
                return Ok(reply(200, CAPS));
            }
            if r.param("t") == Some("get") || r.url.contains("t=get") {
                return Ok(reply(
                    200,
                    "<?xml version=\"1.0\"?><nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"></nzb>",
                ));
            }
            let n = self.searches.fetch_add(1, Ordering::SeqCst);
            if n >= self.limit {
                return Ok(if self.newznab_limit {
                    reply(
                        200,
                        r#"<error code="500" description="Request limit reached"/>"#,
                    )
                } else {
                    reply(429, "slow down")
                });
            }
            let key = r.param("apikey").unwrap_or("");
            if r.url.contains("noid.test")
                && (r.param("tvmazeid").is_some()
                    || (r.param("imdbid").is_some() && !r.url.contains("imdb.noid.test")))
            {
                return Ok(reply(200, "<rss><channel></channel></rss>"));
            }
            if r.url.contains("untagged.test") {
                return Ok(reply(
                    200,
                    &format!(
                        "<rss><channel><item><title>Serie.42.S01E01.1080p.WEB.h264-SYMTEST</title>\
                         <guid>u1</guid><link>http://untagged.test/api?t=get&amp;id=u1&amp;apikey={key}</link>\
                         </item></channel></rss>"
                    ),
                ));
            }
            if r.url.contains("series.test") || r.url.contains("noid.test") {
                let items: String = ["S01", "S01E01", "S01E02", "S02E02"]
                    .into_iter()
                    .map(|scope| format!(
                        "<item><title>Serie.42.{scope}.German.1080p.WEB.h264-SYMTEST</title><guid>{scope}</guid>\
                         <link>http://series.test/api?t=get&amp;id={scope}&amp;apikey={key}</link></item>"
                    ))
                    .collect();
                return Ok(reply(
                    200,
                    &format!("<rss><channel>{items}</channel></rss>"),
                ));
            }
            Ok(reply(
                200,
                &format!(
                    r#"<rss><channel>
                <item><title>Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST</title><guid>g1</guid>
                  <link>http://idx.test/api?t=get&amp;id=g1&amp;apikey={key}</link><size>1048576000</size></item>
                <item><title>Big.Buck.Bunny.2008.1080p.WEB.h264-ENG</title><guid>g2</guid>
                  <link>http://idx.test/api?t=get&amp;id=g2&amp;apikey={key}</link></item>
                <item><title>Big.Buck.Bunny.2008.German.2160p.WEB.AV1-X</title><guid>g3</guid>
                  <link>http://idx.test/api?t=get&amp;id=g3&amp;apikey={key}</link></item>
                </channel></rss>"#
                ),
            ))
        }
    }

    fn setup(net: Arc<dyn Net>) -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let films = dir.path().join("Filme");
        std::fs::create_dir_all(&films).unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let state = AppState::new(Store::open(&data).unwrap())
            .with_net(net)
            .with_metadata(Arc::new(crate::metadata::Offline));
        state
            .with_store(|s| {
                s.create_library("Filme", crate::library::LibraryKind::Movie, films.to_str().unwrap(), &["ger".into()], &["ger".into()])
                    .unwrap()
                    .unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO wanted (kind, name, year, imdb_id, wikidata_id, state, created_at, updated_at)
                         VALUES ('movie', 'Big Buck Bunny', 2008, 'tt1254207', 'Q36778', 'monitored', 0, 0)",
                        [],
                    )
                    .unwrap();
            })
            .unwrap();
        (dir, state)
    }

    use std::sync::Arc;

    fn input(name: &str, url: &str, daily: Option<u32>, grabs: Option<u32>) -> IndexerInput {
        IndexerInput {
            name: name.into(),
            protocol: Protocol::Newznab,
            url: url.into(),
            api_path: "/api".into(),
            api_key: Some("sekret-key-123".into()),
            enabled: true,
            priority: 25,
            movie_categories: vec![2000],
            tv_categories: vec![5000],
            book_categories: vec![7020],
            audiobook_categories: vec![3030],
            daily_limit: daily,
            grab_limit: grabs,
            default_language: None,
            streaming: None,
            owner_only: None,
        }
    }

    /// Phase 4 acceptance in memory: the daily limit stops queries before they are sent, a 429
    /// pauses with reason and end, the grab limit stops grabs, and the key never reaches a
    /// stored link, a message or the API.
    #[test]
    fn limits_pause_and_redaction() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake.clone());
        let id = state
            .with_store(|s| {
                s.save_indexer(None, &input("Test", "http://idx.test", Some(3), Some(1)))
            })
            .unwrap()
            .unwrap()
            .unwrap();

        // caps (1) + search (2) count; the third query is the second search, then the gate.
        let r1 = search_wanted(&state, 1).unwrap();
        assert_eq!(r1.indexers[0].outcome, "ok");
        assert_eq!(
            r1.chosen,
            vec!["Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST"]
        );
        assert_eq!((r1.candidates, r1.accepted), (3, 1));
        let r2 = search_wanted(&state, 1).unwrap();
        assert_eq!(r2.indexers[0].outcome, "ok", "caps cached, 3rd query");
        let r3 = search_wanted(&state, 1).unwrap();
        assert_eq!(r3.indexers[0].outcome, "skipped");
        assert!(
            r3.indexers[0]
                .reason
                .as_deref()
                .unwrap()
                .starts_with("daily_limit_reached (3/3)")
        );
        assert_eq!(r3.indexers[0].until, Some(next_day(auth::now())));
        assert_eq!(
            fake.searches.load(Ordering::SeqCst),
            2,
            "the gate stops before sending"
        );
        let sent = fake.seen.lock().unwrap().clone();
        assert_eq!(sent[1].param("t"), Some("movie"));
        assert_eq!(sent[1].param("imdbid"), Some("1254207"), "search by id");

        // Stored links carry the placeholder, never the key.
        let links: Vec<String> = state
            .with_store(|s| {
                let mut st = s
                    .conn()
                    .prepare("SELECT link FROM release_decision")
                    .unwrap();
                st.query_map([], |r| r.get(0))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            })
            .unwrap();
        assert!(
            !links.is_empty()
                && links
                    .iter()
                    .all(|l| l.contains("{apikey}") && !l.contains("sekret"))
        );

        // Grab: the key goes back in for the request; the next one hits the grab limit.
        let chosen: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row(
                        "SELECT id FROM release_decision WHERE outcome = 'chosen' LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap()
            })
            .unwrap();
        let g = grab(&state, chosen).unwrap();
        assert!(matches!(g, Grabbed::Nzb { .. }));
        let last = fake.seen.lock().unwrap().last().unwrap().clone();
        assert!(last.url.contains("apikey=sekret-key-123"));
        // The same release again comes from memory: the indexer is not asked.
        let asked = fake.seen.lock().unwrap().len();
        assert_eq!(grab(&state, chosen).unwrap(), g);
        assert_eq!(fake.seen.lock().unwrap().len(), asked);
        *state.taken.lock().unwrap() = Taken::default();
        match grab(&state, chosen) {
            Err(CallError::Closed(c)) => assert!(c.reason.starts_with("grab_limit_reached (1/1)")),
            other => panic!("{other:?}"),
        }

        // API output has no key.
        let ix = state
            .with_store(|s| s.indexer(id))
            .unwrap()
            .unwrap()
            .unwrap();
        let json = serde_json::to_string(&ix).unwrap();
        assert!(ix.has_api_key && !json.contains("sekret"));
        assert_eq!((ix.queries_today, ix.grabs_today), (3, 1));
    }

    #[test]
    fn the_oldest_nzb_makes_room() {
        let mut taken = Taken::default();
        let big = vec![b'x'; TAKEN_MAX / 2];
        taken.keep(1, "a".into(), &big);
        taken.keep(2, "a".into(), &big);
        assert!(taken.get(1, "a").is_some() && taken.get(2, "a").is_some());
        assert!(taken.get(1, "b").is_none());
        taken.keep(1, "b".into(), b"small");
        assert!(taken.get(1, "a").is_none() && taken.get(1, "b").is_some());
        taken.keep(1, "c".into(), &vec![b'x'; TAKEN_MAX + 1]);
        assert!(taken.get(1, "c").is_none(), "one too big is not kept");
    }

    #[test]
    fn http_429_and_limit_answers_pause_with_reason_and_end() {
        let fake = Arc::new(FakeIndexer::new(1, false));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| s.save_indexer(None, &input("A", "http://idx.test", None, None)))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(search_wanted(&state, 1).unwrap().indexers[0].outcome, "ok");
        let r = search_wanted(&state, 1).unwrap();
        assert_eq!(r.indexers[0].outcome, "paused");
        assert_eq!(r.indexers[0].reason.as_deref(), Some("HTTP 429"));
        let until = r.indexers[0].until.unwrap();
        assert!(
            (until - auth::now() - 120).abs() <= 2,
            "Retry-After honoured"
        );
        let r = search_wanted(&state, 1).unwrap();
        assert_eq!(r.indexers[0].outcome, "skipped", "no request while paused");
        assert_eq!(fake.searches.load(Ordering::SeqCst), 2);

        let fake = Arc::new(FakeIndexer::new(0, true));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| s.save_indexer(None, &input("B", "http://idx.test", None, None)))
            .unwrap()
            .unwrap()
            .unwrap();
        let r = search_wanted(&state, 1).unwrap();
        assert_eq!(r.indexers[0].outcome, "paused");
        assert_eq!(
            r.indexers[0].reason.as_deref(),
            Some("limit reached (500: Request limit reached)")
        );
        assert_eq!(r.indexers[0].until, Some(next_day(auth::now())));
    }

    /// The indexers are asked at the same time; the report keeps their order.
    #[test]
    fn indexers_are_asked_at_the_same_time() {
        struct Slow {
            fake: FakeIndexer,
            open: AtomicUsize,
            most: AtomicUsize,
        }
        impl Net for Slow {
            fn send(&self, r: Request) -> Result<Reply, NetError> {
                let open = self.open.fetch_add(1, Ordering::SeqCst) + 1;
                self.most.fetch_max(open, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(200));
                let reply = self.fake.send(r);
                self.open.fetch_sub(1, Ordering::SeqCst);
                reply
            }
        }
        let net = Arc::new(Slow {
            fake: FakeIndexer::new(100, false),
            open: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        });
        let (_dir, state) = setup(net.clone());
        for name in ["A", "B", "C"] {
            let url = format!("http://{name}.idx.test");
            state
                .with_store(|s| s.save_indexer(None, &input(name, &url, None, None)))
                .unwrap()
                .unwrap()
                .unwrap();
        }
        let report = search_wanted(&state, 1).unwrap();
        let names: Vec<&str> = report.indexers.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["A", "B", "C"]);
        assert_eq!(net.most.load(Ordering::SeqCst), 3);
    }

    /// Answers searches with HTTP 403 while `refuse` is above zero and `t=caps` with
    /// `caps_status`; counts both.
    struct Refusing {
        refuse: AtomicUsize,
        caps_status: u16,
        error_body: &'static str,
        caps_calls: AtomicUsize,
        searches: AtomicUsize,
    }

    impl Refusing {
        fn new(refuse: usize, caps_status: u16, error_body: &'static str) -> Arc<Self> {
            Arc::new(Self {
                refuse: AtomicUsize::new(refuse),
                caps_status,
                error_body,
                caps_calls: AtomicUsize::new(0),
                searches: AtomicUsize::new(0),
            })
        }
    }

    impl Net for Refusing {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            if r.param("t") == Some("caps") {
                // The first call fills the cache; `caps_status` is for the confirmation.
                let first = self.caps_calls.fetch_add(1, Ordering::SeqCst) == 0;
                return Ok(reply(if first { 200 } else { self.caps_status }, CAPS));
            }
            self.searches.fetch_add(1, Ordering::SeqCst);
            let refused = self.refuse.load(Ordering::SeqCst) > 0;
            if refused {
                self.refuse.fetch_sub(1, Ordering::SeqCst);
            }
            Ok(if refused {
                reply(403, self.error_body)
            } else {
                reply(200, "<rss><channel></channel></rss>")
            })
        }
    }

    fn refusing_setup(net: Arc<Refusing>) -> (tempfile::TempDir, AppState, i64) {
        let (dir, state) = setup(net);
        let id = state
            .with_store(|s| s.save_indexer(None, &input("F", "http://idx.test", None, None)))
            .unwrap()
            .unwrap()
            .unwrap();
        (dir, state, id)
    }

    /// Searches once and returns the outcome and how long the indexer is paused from now.
    fn search_once(state: &AppState) -> (&'static str, Option<String>, i64) {
        let run = search_wanted(state, 1).unwrap().indexers.remove(0);
        let pause = run.until.map_or(0, |until| until - auth::now());
        (run.outcome, run.reason, pause)
    }

    fn end_pause(state: &AppState) {
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch("UPDATE indexer SET paused_until = 0")
            })
            .unwrap()
            .unwrap();
    }

    fn about(pause: i64, expected: i64) -> bool {
        (pause - expected).abs() <= 2
    }

    #[test]
    fn a_single_refused_search_pauses_only_briefly() {
        let fake = Refusing::new(1, 200, "blocked");
        let (_dir, state, id) = refusing_setup(fake.clone());

        let (outcome, reason, pause) = search_once(&state);
        assert_eq!(outcome, "paused");
        assert_eq!(reason.as_deref(), Some("request refused (HTTP 403)"));
        assert!(about(pause, REFUSAL_PAUSE), "{pause}");
        assert_eq!(fake.caps_calls.load(Ordering::SeqCst), 2, "confirmed");
        let used = state
            .with_store(|s| s.indexer(id).unwrap().unwrap().queries_today)
            .unwrap();
        assert_eq!(used, 3, "caps, search and confirmation all count");

        end_pause(&state);
        assert_eq!(search_once(&state).0, "ok");
    }

    #[test]
    fn the_third_refusal_in_a_row_pauses_for_a_day() {
        let fake = Refusing::new(2, 200, "blocked");
        let (_dir, state, _) = refusing_setup(fake.clone());
        for _ in 0..2 {
            assert!(about(search_once(&state).2, REFUSAL_PAUSE));
            end_pause(&state);
        }
        // A success between starts the count over.
        assert_eq!(search_once(&state).0, "ok");
        fake.refuse.store(3, Ordering::SeqCst);
        for _ in 0..2 {
            assert!(about(search_once(&state).2, REFUSAL_PAUSE));
            end_pause(&state);
        }
        let (_, reason, pause) = search_once(&state);
        assert_eq!(
            reason.as_deref(),
            Some("credentials rejected (HTTP 403, 3 times)")
        );
        assert!(about(pause, DAY), "{pause}");
    }

    #[test]
    fn a_refused_caps_confirmation_pauses_for_a_day() {
        let (_dir, state, _) = refusing_setup(Refusing::new(1, 403, "blocked"));
        let (_, reason, pause) = search_once(&state);
        assert_eq!(reason.as_deref(), Some("credentials rejected (HTTP 403)"));
        assert!(about(pause, DAY), "{pause}");
    }

    #[test]
    fn a_refusal_with_a_newznab_error_pauses_at_once() {
        let body = r#"<error code="100" description="Incorrect user credentials"/>"#;
        let fake = Refusing::new(1, 200, body);
        let (_dir, state, _) = refusing_setup(fake.clone());
        let (_, reason, pause) = search_once(&state);
        assert_eq!(
            reason.as_deref(),
            Some("credentials rejected (100: Incorrect user credentials)")
        );
        assert!(about(pause, DAY), "{pause}");
        assert_eq!(fake.caps_calls.load(Ordering::SeqCst), 1, "no confirmation");
    }

    #[test]
    fn connection_errors_never_show_the_key() {
        let fake = Arc::new(FakeIndexer::new(10, false));
        let (_dir, state) = setup(fake);
        let id = state
            .with_store(|s| {
                s.save_indexer(None, &input("C", "http://unreachable.test", None, None))
            })
            .unwrap()
            .unwrap()
            .unwrap();
        let r = search_wanted(&state, 1).unwrap();
        assert_eq!(r.indexers[0].outcome, "failed");
        let reason = r.indexers[0].reason.clone().unwrap();
        assert!(
            reason.contains("apikey=***") && !reason.contains("sekret"),
            "{reason}"
        );
        let ix = state
            .with_store(|s| s.indexer(id))
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!ix.last_error.unwrap().contains("sekret"));
    }

    /// The daily limit holds under parallel searches: gate and count share one lock.
    #[test]
    fn parallel_searches_never_overshoot_the_daily_limit() {
        let fake = Arc::new(FakeIndexer::new(1000, false));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| s.save_indexer(None, &input("P", "http://idx.test", Some(4), None)))
            .unwrap()
            .unwrap()
            .unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let state = state.clone();
                scope.spawn(move || search_wanted(&state, 1).unwrap());
            }
        });
        let sent = fake.seen.lock().unwrap().len();
        assert_eq!(sent, 4, "caps and searches together stay at the limit");
    }

    #[test]
    fn series_search_and_rss_only_enqueue_one_missing_episode_or_pack() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake.clone());
        state.with_store(|s| {
            s.conn().execute_batch(
                "UPDATE library SET kind = 'series';
                 UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                   imdb_id = NULL, wikidata_id = NULL, year = NULL,
                   scope = '{\"season\":1,\"episode\":null,\"episodes\":[1,2]}';
                 INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                   VALUES (1, 'series', 'Serie 42', 42, 0, 0);
                 INSERT INTO episode (id, title_id, season, number) VALUES (1,1,1,1), (2,1,1,2);
                 INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, episode_id)
                   VALUES (1, 'S01E01.mkv', 1, 0, 0, 1, 1);"
            ).unwrap();
            s.save_indexer(None, &input("Series", "http://series.test", None, None)).unwrap().unwrap();
            s.save_download_client(None, &serde_json::from_value(json!({
                "kind": "sabnzbd", "name": "Test client", "url": "http://sab.test"
            })).unwrap()).unwrap().unwrap();
        }).unwrap();

        let result = search_wanted(&state, 1).unwrap();
        assert_eq!(
            (result.candidates, result.accepted, result.chosen.len()),
            (4, 2, 1),
            "{result:?}"
        );
        assert!(result.chosen[0].contains(".S01.") || result.chosen[0].contains(".S01E02."));
        let sent = fake.seen.lock().unwrap();
        let search = sent
            .iter()
            .find(|r| r.param("t") == Some("tvsearch"))
            .unwrap();
        assert_eq!(search.param("season"), Some("1"));
        assert_eq!(search.param("tvmazeid"), Some("42"));
        drop(sent);

        let rss = rss_sync(&state).unwrap();
        assert_eq!(rss["decided"][0]["chosen"], json!(result.chosen), "{rss}");
        assert!(rss["decided"][0]["download"].is_i64(), "{rss}");
        let decisions = state.with_store(|s| s.decisions(1).unwrap()).unwrap();
        assert_eq!(decisions.len(), 4);
        assert!(
            decisions
                .iter()
                .all(|d| d.season == Some(1) && (d.episodes.is_null() || d.episodes == json!([2])))
        );
        // The older search decision must not hand over a duplicate after RSS has sent a job.
        let _ = crate::downloads::send_chosen(&state, 1, &result.run_id);
        let downloads = state.with_store(|s| s.downloads(&[]).unwrap()).unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].name, result.chosen[0]);
    }

    /// Issue #100: an indexer with a language makes its untagged releases count as that language.
    #[test]
    fn an_indexer_language_counts_for_untagged_releases() {
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        let mut ix = input("German", "http://idx.test", None, None);
        ix.default_language = Some("ger".into());
        state
            .with_store(|s| s.save_indexer(None, &ix))
            .unwrap()
            .unwrap()
            .unwrap();
        search_wanted(&state, 1).unwrap();
        let decisions = state.with_store(|s| s.decisions(1)).unwrap().unwrap();
        let untagged = decisions.iter().find(|d| d.name.ends_with("-ENG")).unwrap();
        assert_ne!(untagged.outcome, "rejected", "{untagged:?}");
        let saved = state
            .with_store(|s| s.indexer(1))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(saved.default_language.as_deref(), Some("ger"));
    }

    /// D136: a new indexer allows streaming; saved without the field it keeps the choice.
    #[test]
    fn the_choice_on_streaming_stays() {
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        let mut ix = input("Test", "http://idx.test", None, None);
        let mut id = None;
        for (streaming, saved) in [(None, true), (Some(false), false), (None, false)] {
            ix.streaming = streaming;
            let (stored, now) = state
                .with_store(|s| {
                    let stored = s.save_indexer(id, &ix).unwrap().unwrap();
                    (stored, s.indexer(stored).unwrap().unwrap().streaming)
                })
                .unwrap();
            assert_eq!(now, saved);
            id = Some(stored);
        }
    }

    /// D136: whoever only wants to watch now does not ask an indexer that forbids it; a title
    /// that is wished as well does.
    #[test]
    fn watch_now_asks_who_allows_it() {
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        state
            .with_store(|s| {
                for (name, streaming) in [("Yes", true), ("No", false)] {
                    let mut ix = input(name, &format!("http://{name}.test"), None, None);
                    ix.streaming = Some(streaming);
                    s.save_indexer(None, &ix).unwrap().unwrap();
                }
            })
            .unwrap();
        for (marks, asked) in [
            ("watch_now = 1, watch_keep = 0", &["Yes"][..]),
            ("watch_now = 1, watch_keep = 1", &["No", "Yes"]),
            ("watch_now = 0, watch_keep = 0", &["No", "Yes"]),
        ] {
            let sql = format!("UPDATE wanted SET state = 'monitored', {marks}");
            let marked = state.with_store(|s| s.conn().execute(&sql, []));
            marked.unwrap().unwrap();
            let report = search_wanted(&state, 1).unwrap();
            let names: Vec<&str> = report.indexers.iter().map(|r| r.name.as_str()).collect();
            assert_eq!(names, asked, "{marks}");
        }
    }

    /// D136: a film kept while the server looks for something to watch now is looked for once
    /// more, then also where streaming is forbidden.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keeping_a_film_while_it_is_searched_asks_everybody() {
        use crate::server::testing::{owner_token, request, send};
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        crate::jobs::hold(&state);
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let marked = state.with_store(|s| s.conn().execute("UPDATE wanted SET watch_now = 1", []));
        marked.unwrap().unwrap();
        enqueue_search(&state, 1);
        let search = || {
            state
                .with_store(|s| {
                    loop {
                        let job = s.claim_job(auth::now() + 10).unwrap()?;
                        if job.key == search_key(1) {
                            return Some(job);
                        }
                    }
                })
                .unwrap()
        };
        let running = search().unwrap();
        let keep = request("POST", "/api/v1/watch-now/1/keep", Some(&owner), json!({}));
        assert_eq!(send(&app, keep).await.0, StatusCode::OK);
        assert!(search().is_none());
        let done = state.with_store(|s| s.finish_job(&running, &json!({})));
        assert!(done.unwrap().unwrap());
        assert_eq!(search().unwrap().payload, running.payload);
    }

    /// D141: an indexer for the owner's wishes only is neither searched nor read nor grabbed from
    /// for anybody else's wish, also when the owner approved it; the others serve everybody.
    #[test]
    fn an_owner_only_indexer_serves_the_owners_wishes() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake.clone());
        let mut ix = input("Mine", "http://idx.test", None, None);
        let mut id = None;
        // Saved without the field an indexer keeps the choice; a new one serves everybody.
        for (choice, saved) in [(None, false), (Some(true), true), (None, true)] {
            ix.owner_only = choice;
            let stored = state
                .with_store(|s| s.save_indexer(id, &ix))
                .unwrap()
                .unwrap()
                .unwrap();
            id = Some(stored);
            let now = state.with_store(|s| s.indexer(stored)).unwrap().unwrap();
            assert_eq!(now.unwrap().owner_only, saved);
        }
        let wished_by = |account: &str| {
            state
                .with_store(|s| {
                    s.conn().execute_batch(&format!(
                        "INSERT OR IGNORE INTO account (id, name, kind, password_hash, permissions, created_at)
                           VALUES (1, 'Owner', 'owner', '', '{{}}', 0), (2, 'Other', 'household', '', '{{}}', 0);
                         UPDATE wanted SET account_id = {account}, state = 'monitored';"
                    ))
                })
                .unwrap()
                .unwrap();
        };
        let asked = || fake.seen.lock().unwrap().len();

        // Another account's wish, and one whose account is gone: not a single request.
        for account in ["2", "NULL"] {
            wished_by(account);
            let run = search_wanted(&state, 1).unwrap().indexers.remove(0);
            assert_eq!(
                (run.outcome, run.reason.as_deref()),
                ("skipped", Some("owner_only"))
            );
            assert_eq!(
                rss_sync(&state).unwrap()["indexers"][0]["reason"],
                "owner_only"
            );
            assert_eq!(asked(), 0);
        }

        wished_by("1");
        let found = search_wanted(&state, 1).unwrap();
        assert_eq!(found.indexers[0].outcome, "ok");
        // Another account's book beside it does not make RSS ask for books.
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO wanted (kind, format, name, account_id, state, created_at, updated_at)
                     VALUES ('book', 'ebook', 'Book', 2, 'monitored', 0, 0)",
                    [],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(rss_sync(&state).unwrap()["indexers"][0]["outcome"], "ok");
        let cats = |r: &Request| r.param("cat").unwrap_or_default().to_owned();
        let asked_for = cats(fake.seen.lock().unwrap().last().unwrap());
        assert!(
            !asked_for.is_empty() && !asked_for.contains("7020"),
            "{asked_for}"
        );
        state
            .with_store(|s| {
                s.conn()
                    .execute("DELETE FROM wanted WHERE kind = 'book'", [])
            })
            .unwrap()
            .unwrap();
        let decision: i64 = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT id FROM release_decision WHERE outcome = 'chosen' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap();
        assert!(matches!(grab(&state, decision), Ok(Grabbed::Nzb { .. })));

        // A release found before the wish or the choice changed does not slip through.
        wished_by("2");
        let before = asked();
        match grab(&state, decision) {
            Err(CallError::Closed(c)) => assert_eq!(c.reason, "owner_only"),
            other => panic!("{other:?}"),
        }
        assert_eq!(asked(), before);

        // With a second indexer the other account's wish is searched there, and only there.
        state
            .with_store(|s| s.save_indexer(None, &input("Open", "http://open.test", None, None)))
            .unwrap()
            .unwrap()
            .unwrap();
        let runs = search_wanted(&state, 1).unwrap().indexers;
        let outcome = |name: &str| runs.iter().find(|r| r.name == name).unwrap().outcome;
        assert_eq!((outcome("Mine"), outcome("Open")), ("skipped", "ok"));
        rss_sync(&state).unwrap();
        let seen = fake.seen.lock().unwrap();
        assert!(seen[before..].iter().all(|r| r.url.contains("open.test")));
    }

    /// Issue #100: a rejected release is grabbed only by a person, as an approved `grab`
    /// command; the decision records who overrode which rules. Agents can only propose.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rejected_release_is_grabbed_only_through_an_approved_override() {
        use crate::server::testing::{owner_token, request, send};
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/indexers",
                Some(&owner),
                json!({"name": "Bad", "protocol": "newznab", "url": "http://idx.test",
                       "api_key": "k", "default_language": "deutsch"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        state
            .with_store(|s| {
                s.save_indexer(None, &input("Test", "http://idx.test", None, None))
                    .unwrap()
                    .unwrap();
                s.save_download_client(
                    None,
                    &serde_json::from_value(json!({
                        "kind": "sabnzbd", "name": "Test client", "url": "http://sab.test"
                    }))
                    .unwrap(),
                )
                .unwrap()
                .unwrap();
            })
            .unwrap();
        let worker = state.clone();
        tokio::task::spawn_blocking(move || search_wanted(&worker, 1).unwrap())
            .await
            .unwrap();
        // The chosen release went out; free the wish again so only the override is tested.
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "DELETE FROM download; UPDATE wanted SET state = 'monitored';
                     UPDATE release_decision SET grabbed_at = NULL;",
                )
            })
            .unwrap()
            .unwrap();
        let decisions = state.with_store(|s| s.decisions(1)).unwrap().unwrap();
        let rejected = decisions.iter().find(|d| d.name.ends_with("-ENG")).unwrap();
        assert_eq!(rejected.outcome, "rejected");
        let accepted = decisions.iter().find(|d| d.outcome != "rejected").unwrap();
        let uri = |id: i64| format!("/api/v1/decisions/{id}/override");

        let (_, agent) = state
            .with_store(|s| s.create_agent_key(1, "bot"))
            .unwrap()
            .unwrap()
            .unwrap();
        let (status, body) = send(
            &app,
            request("POST", &uri(rejected.id), Some(&agent), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/commands",
                Some(&agent),
                json!({"kind": "grab", "reason": "German indexer, no tag", "decision_id": rejected.id}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["command"]["state"], "proposed");
        assert_eq!(
            body["command"]["payload"]["rules"],
            json!(["language_missing"])
        );
        let proposal = body["command"]["id"].as_i64().unwrap();

        let (status, body) = send(
            &app,
            request("POST", &uri(accepted.id), Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, body) = send(
            &app,
            request("POST", &uri(rejected.id), Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["command"]["state"], "executed");
        assert!(body["command"]["result"]["download_id"].is_i64(), "{body}");
        let decisions = state.with_store(|s| s.decisions(1)).unwrap().unwrap();
        let done = decisions.iter().find(|d| d.id == rejected.id).unwrap();
        assert_eq!(done.override_by.as_deref(), Some("Daniel"));
        assert_eq!(done.override_rules, Some(json!(["language_missing"])));
        assert!(done.grabbed_at.is_some());

        // Grabbed once: a second override and the agent's late proposal both fail cleanly.
        let (status, body) = send(
            &app,
            request("POST", &uri(rejected.id), Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let (status, body) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/commands/{proposal}/approve"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["command"]["state"], "failed");
        let downloads = state.with_store(|s| s.downloads(&[])).unwrap().unwrap();
        assert_eq!(downloads.len(), 1);
    }

    #[test]
    fn empty_id_search_falls_back_to_the_name() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "UPDATE library SET kind = 'series';
                         UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                           imdb_id = NULL, wikidata_id = NULL, year = NULL;",
                    )
                    .unwrap();
                s.save_indexer(None, &input("NoId", "http://noid.test", None, None))
                    .unwrap()
                    .unwrap();
            })
            .unwrap();

        let result = search_wanted(&state, 1).unwrap();
        assert_eq!(result.candidates, 4, "{result:?}");
        let sent = fake.seen.lock().unwrap();
        let searches: Vec<_> = sent
            .iter()
            .filter(|r| r.param("t") == Some("tvsearch"))
            .collect();
        assert_eq!(searches.len(), 2);
        assert_eq!(searches[0].param("tvmazeid"), Some("42"));
        assert_eq!(searches[1].param("tvmazeid"), None);
        assert_eq!(searches[1].param("q"), Some("Serie 42"));
    }

    struct Shows;

    impl crate::metadata::Http for Shows {
        fn get_json(
            &self,
            url: &str,
            _: &[(&str, String)],
        ) -> Result<Option<Value>, crate::metadata::MetaError> {
            Ok(url
                .ends_with("/shows/42")
                .then(|| json!({ "id": 42, "language": "German" })))
        }
    }

    #[test]
    fn untagged_releases_of_a_german_series_count_as_german() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        let state = state.with_metadata(Arc::new(Shows));
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "UPDATE library SET kind = 'series';
                         UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                           imdb_id = NULL, wikidata_id = NULL, year = NULL;",
                    )
                    .unwrap();
                s.save_indexer(None, &input("Untagged", "http://untagged.test", None, None))
                    .unwrap()
                    .unwrap();
            })
            .unwrap();

        let result = search_wanted(&state, 1).unwrap();
        assert_eq!((result.candidates, result.accepted), (1, 1), "{result:?}");
        let stored: Option<String> = state
            .with_store(|s| {
                s.conn()
                    .query_row(
                        "SELECT original_language FROM wanted WHERE id = 1",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!(stored.as_deref(), Some("ger"));
    }

    #[test]
    fn empty_tvmaze_search_tries_imdb_before_the_name() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "UPDATE library SET kind = 'series';
                         UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                           imdb_id = 'tt0042', wikidata_id = NULL, year = NULL;",
                    )
                    .unwrap();
                s.save_indexer(None, &input("NoId", "http://imdb.noid.test", None, None))
                    .unwrap()
                    .unwrap();
            })
            .unwrap();

        let result = search_wanted(&state, 1).unwrap();
        assert_eq!(result.candidates, 4, "{result:?}");
        let sent = fake.seen.lock().unwrap();
        let searches: Vec<_> = sent
            .iter()
            .filter(|r| r.param("t") == Some("tvsearch"))
            .collect();
        assert_eq!(searches.len(), 2);
        assert_eq!(searches[0].param("tvmazeid"), Some("42"));
        assert_eq!(searches[1].param("imdbid"), Some("0042"));
        assert_eq!(searches[1].param("q"), None);
    }

    #[test]
    fn rss_leaves_half_the_daily_limit_to_searches() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        let id = state
            .with_store(|s| {
                let id = s
                    .save_indexer(None, &input("Limited", "http://idx.test", Some(4), None))
                    .unwrap()
                    .unwrap();
                s.count_usage(id, "queries", auth::now()).unwrap();
                id
            })
            .unwrap();
        // One of four used: RSS may still ask, then its half is spent.
        let rss = rss_sync(&state).unwrap();
        assert_eq!(rss["indexers"][0]["outcome"], "ok", "{rss}");
        let rss = rss_sync(&state).unwrap();
        assert_eq!(rss["indexers"][0]["outcome"], "skipped", "{rss}");
        assert!(
            rss["indexers"][0]["reason"]
                .as_str()
                .unwrap()
                .starts_with("rss_share_used")
        );
        // A search still gets its share.
        let result = search_wanted(&state, 1).unwrap();
        assert_eq!(result.indexers[0].outcome, "ok", "{result:?}");
        let used = state
            .with_store(|s| s.indexer(id).unwrap().unwrap().queries_today)
            .unwrap();
        // Seeded + RSS + the search's caps and query.
        assert_eq!(used, 4);
    }

    #[test]
    fn rss_matches_monitored_wishes() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        state
            .with_store(|s| {
                s.save_indexer(None, &input("R", "http://idx.test", None, None))
                    .unwrap()
                    .unwrap();
                s.save_download_client(
                    None,
                    &serde_json::from_value(json!({
                        "kind": "sabnzbd", "name": "Test client", "url": "http://sab.test"
                    }))
                    .unwrap(),
                )
                .unwrap()
                .unwrap();
                s.set_setting(crate::importer::SHADOW_SETTING, "1").unwrap();
            })
            .unwrap();
        let out = rss_sync(&state).unwrap();
        assert_eq!(out["decided"][0]["wanted_id"], 1);
        assert_eq!(
            out["decided"][0]["chosen"][0],
            "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST"
        );
        assert!(
            state
                .with_store(|s| s.downloads(&[]).unwrap().is_empty())
                .unwrap()
        );
        assert!(
            out["decided"][0]["handover_error"]
                .as_str()
                .unwrap()
                .contains("shadow mode")
        );
        state
            .with_store(|s| s.set_setting(crate::importer::SHADOW_SETTING, "0").unwrap())
            .unwrap();
        rss_sync(&state).unwrap();
        rss_sync(&state).unwrap();
        let queue = state.with_store(|s| s.downloads(&[]).unwrap()).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].client_ref, "rss-test");
    }

    /// #83: a title another downloader brought in fulfils its wish; nothing searches it again.
    #[test]
    fn present_movie_is_fulfilled_and_never_searched_again() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "INSERT INTO title (id, kind, name, wikidata_id, created_at, updated_at)
                           VALUES (7, 'movie', 'Big Buck Bunny', 'Q36778', 0, 0);
                         INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id)
                           VALUES (1, 'Big Buck Bunny (2008)/bbb.mkv', 1, 0, 0, 7);",
                    )
                    .unwrap();
                s.save_indexer(None, &input("R", "http://idx.test", None, None))
                    .unwrap()
                    .unwrap();
            })
            .unwrap();
        let out = rss_sync(&state).unwrap();
        assert_eq!(out["decided"], json!([]), "{out}");
        assert!(
            fake.seen.lock().unwrap().is_empty(),
            "no indexer call for a present title"
        );
        let (wish_state, title): (String, Option<i64>) = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT state, title_id FROM wanted WHERE id = 1", [], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .unwrap()
            })
            .unwrap();
        assert_eq!((wish_state.as_str(), title), ("available", Some(7)));
        assert!(search_wanted(&state, 1).is_err());
    }

    /// #83: a series subscription without a scope only takes releases with a missing episode.
    #[test]
    fn series_subscription_skips_episodes_already_held() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        state.with_store(|s| {
            s.conn().execute_batch(
                "UPDATE library SET kind = 'series';
                 UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                   imdb_id = NULL, wikidata_id = NULL, year = NULL;
                 INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                   VALUES (1, 'series', 'Serie 42', 42, 0, 0);
                 INSERT INTO episode (id, title_id, season, number) VALUES (1,1,1,1), (2,1,1,2);
                 INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, episode_id)
                   VALUES (1, 'S01E01.mkv', 1, 0, 0, 1, 1);"
            ).unwrap();
            s.save_indexer(None, &input("Series", "http://series.test", None, None)).unwrap().unwrap();
        }).unwrap();
        let names = || {
            search_wanted(&state, 1).unwrap();
            let decisions = state.with_store(|s| s.decisions(1).unwrap()).unwrap();
            let mut names: Vec<String> = decisions.into_iter().map(|d| d.name).collect();
            names.sort();
            names
        };
        assert_eq!(
            names(),
            [
                "Serie.42.S01E02.German.1080p.WEB.h264-SYMTEST",
                "Serie.42.S02E02.German.1080p.WEB.h264-SYMTEST",
            ]
        );
        // Nor one that a wish of its own fetches right now for somebody who watches.
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    r#"DELETE FROM release_decision;
                       INSERT INTO wanted (kind, name, tvmaze_id, state, scope, created_at, updated_at)
                       VALUES ('series', 'Serie 42', 42, 'downloading',
                               '{"season":2,"episode":2,"episodes":[2]}', 0, 0);"#,
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(names(), ["Serie.42.S01E02.German.1080p.WEB.h264-SYMTEST"]);
        let wish_state: String = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT state FROM wanted WHERE id = 1", [], |r| r.get(0))
                    .unwrap()
            })
            .unwrap();
        assert_eq!(
            wish_state, "monitored",
            "a subscription stays open for new episodes"
        );
    }

    /// #83: a season wish settles once every episode it asked for has a file.
    #[test]
    fn scoped_wish_settles_when_all_its_episodes_arrive() {
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        let settled = state
            .with_store(|s| {
                s.conn().execute_batch(
                    "UPDATE library SET kind = 'series';
                     UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                       imdb_id = NULL, wikidata_id = NULL, year = NULL,
                       scope = '{\"season\":1,\"episode\":null,\"episodes\":[1,2]}';
                     INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                       VALUES (1, 'series', 'Serie 42', 42, 0, 0);
                     INSERT INTO episode (id, title_id, season, number) VALUES (1,1,1,1), (2,1,1,2);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, episode_id)
                       VALUES (1, 'S01E01.mkv', 1, 0, 0, 1, 1);",
                ).unwrap();
                let partly = s.settle_present_wishes().unwrap();
                s.conn().execute(
                    "INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, episode_id)
                     VALUES (1, 'S01E02.mkv', 1, 0, 0, 1, 2)",
                    [],
                ).unwrap();
                (partly, s.settle_present_wishes().unwrap())
            })
            .unwrap();
        assert_eq!(settled, (0, 1));
    }

    /// How large a season pack may be depends on how many episodes it can hold: those the wish
    /// names, else those of the catalog that have aired.
    #[test]
    fn season_lengths_come_from_the_wish_or_the_catalog() {
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        let lengths = |scope: Value| {
            let read = state.with_store(|s| {
                let mut wish = s.wish_for_search(1).unwrap().unwrap();
                wish.tvmaze = Some(42);
                wish.scope = serde_json::from_value(scope).unwrap();
                wish.season_lengths(s).unwrap()
            });
            read.unwrap().into_iter().collect::<Vec<_>>()
        };
        assert_eq!(lengths(json!(null)), []);
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                             VALUES (9, 'series', 'Serie 42', 42, 0, 0);
                         INSERT INTO episode (title_id, season, number, airdate) VALUES
                             (9, 1, 1, '2020-01-01'), (9, 1, 2, '2020-01-08'),
                             (9, 2, 1, '2021-01-01'), (9, 2, 2, '2999-01-01'), (9, 3, 1, NULL);",
                    )
                    .unwrap();
            })
            .unwrap();
        assert_eq!(lengths(json!(null)), [(1, 2), (2, 1)]);
        let season = json!({ "season": 2, "episode": null, "episodes": [1, 2, 3] });
        assert_eq!(lengths(season), [(2, 3)]);
        let episode = json!({ "season": 2, "episode": 1, "episodes": [1] });
        assert_eq!(lengths(episode), []);
    }

    /// Issue #10: an episode counted through without seasons is the nth regular episode.
    #[test]
    fn fills_gap_maps_episodes_counted_through() {
        let mut held = EpisodesHeld {
            order: vec![(1, 1), (1, 2), (2, 1), (2, 2)],
            ..EpisodesHeld::default()
        };
        held.known.extend(held.order.iter().copied());
        held.present.extend([(1, 1), (2, 1)]);
        let gap = |name: &str| held.fills_gap(&release::parse(name));
        assert!(
            !gap("Zauberwald.-.E03.-.Wo.ist.der.Schatz"),
            "E03 is S02E01, held"
        );
        assert!(
            gap("Zauberwald.-.E04.-.Die.Nacht.der.Entscheidung"),
            "E04 is S02E02, missing"
        );
        assert!(
            !gap("Zauberwald.-.E09.-.Heimkehr"),
            "past the known episodes"
        );
    }

    #[test]
    fn fills_gap_needs_an_episode_the_library_lacks() {
        let mut held = EpisodesHeld::default();
        held.known.extend([(1, 1), (1, 2), (2, 1)]);
        held.present.extend([(1, 1), (1, 2)]);
        let gap = |name: &str| held.fills_gap(&release::parse(name));
        assert!(!gap("Show.S01E01.German.1080p.WEB.h264-X"));
        assert!(
            !gap("Show.S01.German.1080p.WEB.h264-X"),
            "season 1 is complete"
        );
        let partly = EpisodesHeld {
            known: [(1, 1), (1, 2)].into(),
            present: [(1, 1)].into(),
            unplaced: false,
            order: vec![(1, 1), (1, 2)],
        };
        assert!(!partly.fills_gap(&release::parse("Show.S01.German.1080p.WEB.h264-X")));
        assert!(partly.fills_gap(&release::parse("Show.S01E02.German.1080p.WEB.h264-X")));
        assert!(gap("Show.S02.German.1080p.WEB.h264-X"));
        assert!(gap("Show.S02E01.German.1080p.WEB.h264-X"));
        assert!(
            gap("Show.S03.German.1080p.WEB.h264-X"),
            "a season without any file"
        );
        assert!(
            !gap("Show.German.1080p.WEB.h264-X"),
            "no complete pack over held episodes"
        );
        assert!(EpisodesHeld::default().fills_gap(&release::parse("Show.German.1080p.WEB.h264-X")));
        held.unplaced = true;
        assert!(
            !held.fills_gap(&release::parse("Show.S03E01.German.1080p.WEB.h264-X")),
            "files on another numbering: nothing automatic"
        );
    }

    /// #83: a subscription sends a season pack instead of that season's single episodes.
    #[test]
    fn series_subscription_sends_a_pack_instead_of_its_episodes() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "UPDATE library SET kind = 'series';
                 UPDATE wanted SET kind = 'series', name = 'Serie 42', tvmaze_id = 42,
                   imdb_id = NULL, wikidata_id = NULL, year = NULL;",
                    )
                    .unwrap();
                s.save_indexer(None, &input("Series", "http://series.test", None, None))
                    .unwrap()
                    .unwrap();
                s.save_download_client(
                    None,
                    &serde_json::from_value(json!({
                        "kind": "sabnzbd", "name": "Test client", "url": "http://sab.test"
                    }))
                    .unwrap(),
                )
                .unwrap()
                .unwrap();
            })
            .unwrap();
        let out = rss_sync(&state).unwrap();
        assert!(out["decided"][0]["download"].is_i64(), "{out}");
        let mut names: Vec<String> = state
            .with_store(|s| s.downloads(&[]).unwrap())
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "Serie.42.S01.German.1080p.WEB.h264-SYMTEST",
                "Serie.42.S02E02.German.1080p.WEB.h264-SYMTEST",
            ]
        );
    }

    /// A wish whose first search found nothing is picked again after a day (#91): never or
    /// recently searched, a running download, a settled wish and a queued first search all
    /// decide correctly, and the pick is oldest first and bounded.
    #[test]
    fn due_wishes_are_oldest_first_and_skip_recent_downloaded_or_settled() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        let now = 10 * DAY;
        state
            .with_store(|s| {
                let add = |name: &str, state: &str, created_at: i64, last: Option<i64>| -> i64 {
                    s.conn()
                        .execute(
                            "INSERT INTO wanted (kind, name, year, wikidata_id, state, created_at,
                                updated_at, last_search_at)
                             VALUES ('movie', ?1, 2008, ?1, ?2, ?3, ?3, ?4)",
                            params![name, state, created_at, last],
                        )
                        .unwrap();
                    s.conn().last_insert_rowid()
                };
                // 1: never searched, created long ago -> due.
                let never = add("Nie gesucht", "monitored", 0, None);
                // 2: searched two days ago -> due.
                let old = add("Alt", "monitored", 0, Some(now - 2 * DAY));
                // 3: searched an hour ago -> not yet.
                add("Frisch", "monitored", 0, Some(now - 3600));
                // 4: due by age, but a download is running.
                let running = add("Laeuft", "monitored", 0, Some(now - 2 * DAY));
                s.conn()
                    .execute(
                        "INSERT INTO download (wanted_id, client_ref, name, protocol, state,
                            created_at, updated_at)
                         VALUES (?1, 'r1', 'Laeuft.2008.1080p', 'usenet', 'queued', 0, 0)",
                        [running],
                    )
                    .unwrap();
                // 5: settled -> not searched again.
                add("Vorhanden", "available", 0, Some(now - 2 * DAY));
                // 6: new and never searched; the first search is queued by its creation.
                add("Neu", "monitored", now, None);
                // 7: searched five days ago -> due before everything younger.
                let oldest = add("Aeltester", "monitored", 0, Some(now - 5 * DAY));
                // 8: due by age, but a search job is still open.
                let queued = add("In Arbeit", "monitored", 0, Some(now - 2 * DAY));
                s.enqueue_job(
                    "search",
                    &search_key(queued),
                    &json!({ "wanted_id": queued }),
                    now,
                )
                .unwrap();
                assert_eq!((never, old, oldest), (2, 3, 8));
            })
            .unwrap();

        let due = state
            .with_store(|s| s.wishes_due_for_search(now, RESEARCH_INTERVAL, 10))
            .unwrap()
            .unwrap();
        assert_eq!(due, vec![1, 2, 8, 3], "never searched first, then oldest");
        let bounded = state
            .with_store(|s| s.wishes_due_for_search(now, RESEARCH_INTERVAL, 2))
            .unwrap()
            .unwrap();
        assert_eq!(bounded, vec![1, 2]);
    }

    /// A server that stopped while a download failed left its wish on "downloading".
    #[test]
    fn a_wish_whose_download_ended_unnoticed_is_searched_again() {
        let (_dir, state) = setup(Arc::new(FakeIndexer::new(100, false)));
        let now = 10 * DAY;
        let due = |sql: &str| {
            let due = state.with_store(|s| {
                s.conn().execute_batch(sql).unwrap();
                s.free_lost_wishes(now).unwrap();
                s.wishes_due_for_search(now, RESEARCH_INTERVAL, 10)
            });
            due.unwrap().unwrap()
        };
        let running = "UPDATE wanted SET state = 'downloading';
             INSERT INTO download (wanted_id, client_ref, name, protocol, state, created_at,
                 updated_at)
             VALUES (1, 'r', 'Big.Buck.Bunny.2008.1080p', 'usenet', 'downloading', 0, 0);";
        assert!(due(running).is_empty(), "still running");
        let failed = format!("UPDATE download SET state = 'failed', updated_at = {now} - 5");
        assert!(due(&failed).is_empty(), "being dealt with");
        let watched = "UPDATE download SET updated_at = 0; UPDATE wanted SET watch_now = 1";
        assert!(due(watched).is_empty(), "between two versions");
        assert_eq!(due("UPDATE wanted SET watch_now = 0"), [1]);
    }

    /// The search itself keeps when it ran and what it found, so the web can show it (#91).
    #[test]
    fn a_search_records_when_it_ran_and_what_it_found() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        state
            .with_store(|s| {
                s.save_indexer(None, &input("T", "http://idx.test", None, None))
                    .unwrap()
                    .unwrap()
            })
            .unwrap();
        let report = search_wanted(&state, 1).unwrap();
        let (at, candidates, accepted) = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT last_search_at, last_search_candidates, last_search_accepted
                     FROM wanted WHERE id = 1",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    },
                )
            })
            .unwrap()
            .unwrap();
        assert!((at - auth::now()).abs() < 5, "{at}");
        assert_eq!(candidates, report.candidates as i64);
        assert_eq!(accepted, report.accepted as i64);
    }

    /// Runs the queued searches the way the job runner would, in order.
    fn run_search_jobs(state: &AppState) {
        while let Some(job) = state
            .with_store(|s| s.claim_job(auth::now()))
            .unwrap()
            .unwrap()
        {
            assert_eq!(job.kind, "search", "only searches are queued here");
            let wanted_id = job.payload["wanted_id"].as_i64().unwrap();
            let _ = search_wanted(state, wanted_id);
            let _ = state.with_store(|s| s.finish_job(&job, &json!({})));
        }
    }

    /// A tick queues a bounded batch, oldest first, and never pushes an indexer past its daily
    /// limit; with no indexer left to ask the wishes stay due instead of burning the tick (#91).
    #[test]
    fn research_sweep_trickles_due_wishes_within_the_daily_limit() {
        let fake = Arc::new(FakeIndexer::new(1000, false));
        let (_dir, state) = setup(fake.clone());
        state
            .with_store(|s| {
                for i in 0..5 {
                    s.conn()
                        .execute(
                            "INSERT INTO wanted (kind, name, year, wikidata_id, state, created_at,
                                updated_at)
                             VALUES ('movie', ?1, 2008, ?2, 'monitored', 0, 0)",
                            params![format!("Alt {i}"), format!("Q{i}")],
                        )
                        .unwrap();
                }
                s.save_indexer(None, &input("R", "http://idx.test", Some(4), None))
                    .unwrap()
                    .unwrap()
            })
            .unwrap();

        // Six wishes are due (the fixture and the five above); a tick takes three.
        let tick = research_sweep(&state).unwrap();
        assert_eq!(
            tick["searched"].as_array().unwrap().len(),
            RESEARCH_BATCH,
            "{tick}"
        );
        run_search_jobs(&state);
        // Caps plus three searches spend exactly the four queries of the day.
        assert_eq!(fake.searches.load(Ordering::SeqCst), RESEARCH_BATCH);
        let used = state
            .with_store(|s| s.indexer(1).unwrap().unwrap().queries_today)
            .unwrap();
        assert_eq!(used, 4);

        // The next tick finds every indexer closed: nothing is queued, nothing is sent.
        let tick = research_sweep(&state).unwrap();
        assert_eq!(tick["searched"], json!([]), "{tick}");
        assert!(tick["skipped"].is_string(), "{tick}");
        assert!(
            !state
                .with_store(|s| s.job_open(&search_key(4)))
                .unwrap()
                .unwrap(),
            "no search queued while the limit is spent"
        );
        run_search_jobs(&state);
        assert_eq!(
            fake.searches.load(Ordering::SeqCst),
            RESEARCH_BATCH,
            "the gate stops before sending"
        );
        let used = state
            .with_store(|s| s.indexer(1).unwrap().unwrap().queries_today)
            .unwrap();
        assert_eq!(used, 4, "never past the daily limit");
    }

    /// The sweep leaves a wish alone while its search is still queued, so a tick never doubles
    /// a run and the queue stays bounded.
    #[test]
    fn research_sweep_does_not_double_a_queued_search() {
        let fake = Arc::new(FakeIndexer::new(100, false));
        let (_dir, state) = setup(fake);
        state
            .with_store(|s| {
                s.save_indexer(None, &input("D", "http://idx.test", None, None))
                    .unwrap()
                    .unwrap()
            })
            .unwrap();
        enqueue_search(&state, 1);
        let tick = research_sweep(&state).unwrap();
        assert_eq!(tick["searched"], json!([]), "{tick}");
        assert!(
            state
                .with_store(|s| s.job_open(&search_key(1)))
                .unwrap()
                .unwrap()
        );
    }
}
