//! Outside services at a glance (D103): what each is for, what is missing without it and the
//! last real answer it gave. No call is made for this page; the state comes from the lookups
//! the server makes anyway.
//!
//! The open sources and TMDB are recorded where the server talks to them
//! (`metadata::UreqHttp`, `net::UreqNet`) into a process-wide list, which goes into the
//! `service_status` table on the next read and by the job runner. Acquisition adapters keep
//! their own state (`last_error`, `last_ok_at`); this module only reads it.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::Json;
use axum::extract::State;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::api::{self, ApiError};
use crate::auth;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// An unreachable source only needs a look after this long; short outages heal themselves.
pub const UNREACHABLE_GRACE_SECS: i64 = 3600;

/// The outside sources of metadata and pictures, in the order the page lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Tmdb,
    Wikidata,
    Tvmaze,
    OpenLibrary,
    Wikipedia,
    Commons,
}

impl Source {
    pub const ALL: [Source; 6] = [
        Source::Tmdb,
        Source::Wikidata,
        Source::Tvmaze,
        Source::OpenLibrary,
        Source::Wikipedia,
        Source::Commons,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::Wikidata => "wikidata",
            Self::Tvmaze => "tvmaze",
            Self::OpenLibrary => "openlibrary",
            Self::Wikipedia => "wikipedia",
            Self::Commons => "commons",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Tmdb => "TMDB",
            Self::Wikidata => "Wikidata",
            Self::Tvmaze => "TVmaze",
            Self::OpenLibrary => "Open Library",
            Self::Wikipedia => "Wikipedia",
            Self::Commons => "Wikimedia Commons",
        }
    }

    /// Whether the source needs a key of the owner's own.
    pub fn needs_key(self) -> bool {
        self == Self::Tmdb
    }

    /// The source behind a URL, by its host; `None` for everything else (indexers, clients).
    pub fn of_url(url: &str) -> Option<Self> {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))?;
        let host = rest
            .split(['/', '?', '#', ':'])
            .next()?
            .to_ascii_lowercase();
        Some(match host.as_str() {
            "api.themoviedb.org" | "image.tmdb.org" => Self::Tmdb,
            "www.wikidata.org" | "query.wikidata.org" => Self::Wikidata,
            "api.tvmaze.com" | "static.tvmaze.com" => Self::Tvmaze,
            "openlibrary.org" | "covers.openlibrary.org" => Self::OpenLibrary,
            "commons.wikimedia.org" | "upload.wikimedia.org" => Self::Commons,
            h if h.ends_with(".wikipedia.org") => Self::Wikipedia,
            _ => return None,
        })
    }
}

/// What an answer says about the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// 401 or 403: the key is refused.
    Rejected,
    /// No connection or a server error.
    Unreachable,
}

impl Health {
    /// `None` is no answer at all. A 429 counts as reachable: the source is there and paced.
    pub fn of(status: Option<u16>) -> Self {
        match status {
            None | Some(500..=599) => Self::Unreachable,
            Some(401 | 403) => Self::Rejected,
            Some(_) => Self::Ok,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Rejected => "rejected",
            Self::Unreachable => "unreachable",
        }
    }
}

type Pending = HashMap<Source, (Health, Option<u16>, i64)>;
/// A `service_status` row: health, HTTP status, since, last answer.
type StoredStatus = (String, Option<u16>, i64, i64);

/// Answers of the real network clients since the last write, newest per source. One per server
/// (`AppState`); writing never blocks a lookup on the database.
// ponytail: answers noted after the last read are lost when the server stops; pages, the
// sidebar and the apps read often, and the next lookup notes the state again.
#[derive(Default)]
pub struct Recorder(Mutex<Pending>);

impl Recorder {
    /// Notes an answer (`Some(status)`) or a failed connection (`None`); URLs of other hosts
    /// (indexers, download clients) are ignored.
    pub fn record(&self, url: &str, status: Option<u16>) {
        let Some(source) = Source::of_url(url) else {
            return;
        };
        if let Ok(mut p) = self.0.lock() {
            p.insert(source, (Health::of(status), status, auth::now()));
        }
    }

    /// Drops what was noted for a source, e.g. after its key changed.
    pub fn forget(&self, source: Source) {
        if let Ok(mut p) = self.0.lock() {
            p.remove(&source);
        }
    }

    /// Writes the noted answers; `since` stays while the state stays.
    pub fn flush(&self, store: &Store) -> Result<(), StoreError> {
        let noted: Vec<_> = match self.0.lock() {
            Ok(mut p) => p.drain().collect(),
            Err(_) => return Ok(()),
        };
        for (source, (health, status, at)) in noted {
            store.conn().execute(
                "INSERT INTO service_status (service, health, http_status, since, checked_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT (service) DO UPDATE SET
                     since = CASE WHEN health = excluded.health THEN since ELSE excluded.since END,
                     health = excluded.health, http_status = excluded.http_status,
                     checked_at = excluded.checked_at",
                params![source.id(), health.as_str(), status, at],
            )?;
        }
        Ok(())
    }
}

impl Store {
    /// Forgets the stored state of a source: an old refusal says nothing about a new key.
    pub fn forget_service_status(&self, source: Source) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM service_status WHERE service = ?1",
            [source.id()],
        )?;
        Ok(())
    }

    fn service_row(&self, source: Source) -> Result<Option<StoredStatus>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT health, http_status, since, checked_at FROM service_status WHERE service = ?1",
                [source.id()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    }

    /// Every service with its state, the open sources first, then the configured acquisition
    /// adapters and outside media servers.
    pub fn services(&self) -> Result<Vec<Entry>, StoreError> {
        let now = auth::now();
        let key_set = self.tmdb_key_set()?;
        let posters_missing = self.posters_need_tmdb_key()?;
        let mut out = Vec::new();
        for source in Source::ALL {
            let row = self.service_row(source)?;
            let (state, http_status, since, checked_at) = match (source, &row) {
                (Source::Tmdb, _) if !key_set => (Condition::MissingKey, None, None, None),
                (_, None) => (Condition::Unknown, None, None, None),
                (_, Some((health, status, since, at))) => {
                    let state = match health.as_str() {
                        "rejected" => Condition::Rejected,
                        "unreachable" => Condition::Unreachable,
                        _ => Condition::Ok,
                    };
                    (state, *status, Some(*since), Some(*at))
                }
            };
            let attention = match state {
                Condition::MissingKey => posters_missing,
                Condition::Rejected => true,
                Condition::Unreachable => since.is_some_and(|s| now - s >= UNREACHABLE_GRACE_SECS),
                _ => false,
            };
            out.push(Entry {
                id: source.id().to_owned(),
                name: source.name().to_owned(),
                group: Group::Metadata,
                state,
                attention,
                since,
                checked_at,
                detail: http_status.map(|s| format!("HTTP {s}")),
                key: source.needs_key().then_some(key_set),
                storage: None,
            });
        }
        let adapter = |id: String,
                       name: &str,
                       group: Group,
                       enabled: bool,
                       error: &Option<String>,
                       ok_at: Option<i64>| {
            let state = match (enabled, error, ok_at) {
                (false, _, _) => Condition::Disabled,
                (true, Some(_), _) => Condition::Error,
                (true, None, Some(_)) => Condition::Ok,
                (true, None, None) => Condition::Unknown,
            };
            Entry {
                id,
                name: name.to_owned(),
                group,
                state,
                attention: state == Condition::Error,
                since: None,
                checked_at: ok_at,
                detail: error.clone().filter(|_| enabled),
                key: None,
                storage: None,
            }
        };
        for ix in self.indexers()? {
            out.push(adapter(
                format!("indexer:{}", ix.id),
                &ix.name,
                Group::Indexers,
                ix.enabled,
                &ix.last_error,
                ix.last_ok_at,
            ));
        }
        for c in self.download_clients()? {
            out.push(adapter(
                format!("client:{}", c.id),
                &c.name,
                Group::Downloads,
                c.enabled,
                &c.last_error,
                c.last_ok_at,
            ));
        }
        for s in self.usenet_servers()? {
            out.push(adapter(
                format!("news:{}", s.id),
                &s.name,
                Group::Downloads,
                s.enabled,
                &s.last_error,
                s.last_ok_at,
            ));
        }
        for (i, v) in self.volumes()?.into_iter().enumerate() {
            let low = v.below_reserve();
            out.push(Entry {
                id: format!("storage:{i}"),
                name: v.folders.join(", "),
                group: Group::Storage,
                state: if low {
                    Condition::LowSpace
                } else {
                    Condition::Ok
                },
                attention: low,
                since: None,
                checked_at: Some(now),
                detail: None,
                key: None,
                storage: Some(v),
            });
        }
        for f in self.foreign_servers()? {
            out.push(adapter(
                format!("foreign:{}", f.id),
                &f.name,
                Group::Foreign,
                f.enabled,
                &f.last_error,
                f.last_complete_at,
            ));
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// Pictures, descriptions and facts.
    Metadata,
    Indexers,
    /// Download clients, the built-in engines and their news servers.
    Downloads,
    /// Outside media servers the history comes from.
    Foreign,
    /// The drives the server writes to, with the disk reserve (D104).
    Storage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Ok,
    /// Not asked since the server knows about this source.
    Unknown,
    MissingKey,
    Rejected,
    Unreachable,
    /// The adapter's last call failed.
    Error,
    Disabled,
    /// Less free space than the disk reserve: the built-in downloads wait.
    LowSpace,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub group: Group,
    pub state: Condition,
    /// Whether the owner should look: the sidebar marks "Services", the apps show a notice.
    pub attention: bool,
    pub since: Option<i64>,
    pub checked_at: Option<i64>,
    pub detail: Option<String>,
    /// For sources with a key: whether one is stored (never the key).
    pub key: Option<bool>,
    /// For drives: free, total and reserve in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<crate::storage::Volume>,
}

/// Writes what the network clients noted, then reads every service.
pub fn current(state: &AppState, store: &Store) -> Result<Vec<Entry>, StoreError> {
    state.services().flush(store)?;
    store.services()
}

/// Whether any service needs a look (sidebar mark).
pub fn needs_attention(state: &AppState, store: &Store) -> bool {
    current(state, store).is_ok_and(|all| all.iter().any(|e| e.attention))
}

/// `GET /api/v1/services`: the list for the owner's apps (notice on Home).
pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let services = state
        .with_store(|s| current(&state, s))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "services": services })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_map_to_their_source_and_others_are_ignored() {
        let cases = [
            (
                "https://api.themoviedb.org/3/find/tt1?api_key=x",
                Some(Source::Tmdb),
            ),
            ("https://image.tmdb.org/t/p/w780/a.jpg", Some(Source::Tmdb)),
            ("https://www.wikidata.org/w/api.php", Some(Source::Wikidata)),
            (
                "https://de.wikipedia.org/w/api.php",
                Some(Source::Wikipedia),
            ),
            ("https://api.tvmaze.com/shows/1", Some(Source::Tvmaze)),
            (
                "https://covers.openlibrary.org/b/olid/OL1M-L.jpg",
                Some(Source::OpenLibrary),
            ),
            ("https://upload.wikimedia.org/x.jpg", Some(Source::Commons)),
            ("http://192.168.1.2:8080/api", None),
            ("https://indexer.example/api?t=search", None),
            ("https://evilwikipedia.org/", None),
        ];
        for (url, want) in cases {
            assert_eq!(Source::of_url(url), want, "{url}");
        }
        assert_eq!(Health::of(None), Health::Unreachable);
        assert_eq!(Health::of(Some(503)), Health::Unreachable);
        assert_eq!(Health::of(Some(401)), Health::Rejected);
        assert_eq!(Health::of(Some(429)), Health::Ok);
        assert_eq!(Health::of(Some(404)), Health::Ok);
    }

    /// A refused TMDB key needs a look and survives in the table; a new key clears it. A short
    /// outage of an open source does not.
    #[test]
    fn a_refused_key_needs_a_look_until_the_key_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let rec = Recorder::default();
        let record = |url: &str, status: Option<u16>| {
            rec.record(url, status);
            rec.flush(&store).unwrap();
        };
        let tmdb = |store: &Store| {
            store
                .services()
                .unwrap()
                .into_iter()
                .find(|e| e.id == "tmdb")
                .unwrap()
        };
        assert_eq!(tmdb(&store).state, Condition::MissingKey);
        assert!(!tmdb(&store).attention, "no movie lacks a poster");

        store.set_tmdb_key(Some("key")).unwrap();
        record("https://api.themoviedb.org/3/find/x", Some(401));
        let e = tmdb(&store);
        assert_eq!(
            (e.state, e.attention, e.key),
            (Condition::Rejected, true, Some(true))
        );
        assert_eq!(e.detail.as_deref(), Some("HTTP 401"));

        store.set_tmdb_key(Some("other key")).unwrap();
        assert_eq!(tmdb(&store).state, Condition::Unknown);

        record("https://www.wikidata.org/w/api.php", None);
        let wikidata = store
            .services()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "wikidata")
            .unwrap();
        assert_eq!(wikidata.state, Condition::Unreachable);
        assert!(
            !wikidata.attention,
            "a fresh outage is no reason to look yet"
        );
        store
            .conn()
            .execute(
                "UPDATE service_status SET since = since - 7200 WHERE service = 'wikidata'",
                [],
            )
            .unwrap();
        record("https://www.wikidata.org/w/api.php", Some(502));
        let wikidata = store
            .services()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "wikidata")
            .unwrap();
        assert!(wikidata.attention, "still unreachable after two hours");
        record("https://www.wikidata.org/w/api.php", Some(200));
        let wikidata = store
            .services()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "wikidata")
            .unwrap();
        assert_eq!((wikidata.state, wikidata.attention), (Condition::Ok, false));
    }
}
