//! Metadata adapters for TVmaze (series) and Wikidata (films, ids, German titles), ADR 0006.
//!
//! Only open sources: every stored field carries its source. The lookup order and request shapes
//! follow spike S7 (`research/spikes/s7/match.py`), so the measured match rate carries over.
//! All calls are blocking; callers run them on a blocking thread.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use symmedia_domain::matching::{self, Candidate, Decision, Parsed, SIM_SURE};

pub mod facts;

pub const WIKIDATA_API: &str = "https://www.wikidata.org/w/api.php";
pub const TVMAZE_API: &str = "https://api.tvmaze.com";
pub const OPENLIBRARY_API: &str = "https://openlibrary.org";
pub(crate) const USER_AGENT: &str = concat!(
    "symmedia/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/danieljustus/symaira-media)"
);

const FILM_CLASSES: &[&str] = &[
    "Q11424",
    "Q202866",
    "Q93204",
    "Q24869",
    "Q506240",
    "Q24862",
    "Q226730",
    "Q20650540",
    "Q229390",
    "Q1257444",
    "Q17123180",
    "Q28968511",
    "Q622548",
    "Q130232",
    "Q52162262",
    "Q112158242",
    "Q1361932",
    // Animated short and feature films: an animated short without a director in Wikidata was
    // not found by its title (TestFlight feedback AD-C-QHLDo2LM8NoC3AX5Vo).
    "Q17517379",
    "Q29168811",
];
const SERIES_CLASSES: &[&str] = &[
    "Q5398426",
    "Q1259759",
    "Q526877",
    "Q581714",
    "Q15416",
    "Q63952888",
    "Q117467246",
    "Q3464665",
    "Q21191270",
];

#[derive(Debug, thiserror::Error)]
pub enum MetaError {
    #[error("metadata source unreachable: {0}")]
    Unavailable(String),
    #[error("metadata source answered unexpectedly: {0}")]
    Invalid(String),
    /// The answer was larger than the body limit (Wikidata entities like the Bible).
    #[error("metadata answer too large")]
    TooLarge,
}

/// The error code of a Wikidata answer when it is one that is gone a little later. Such answers
/// come with HTTP 200 (#90).
fn passing_trouble(body: &Value) -> Option<&str> {
    let code = body["error"]["code"].as_str()?;
    (matches!(
        code,
        "maxlag"
            | "ratelimited"
            | "readonly"
            | "cirrussearch-too-busy-error"
            | "cirrussearch-backend-error"
    ) || code.starts_with("internal_api_error"))
    .then_some(code)
}

/// One JSON GET against a metadata source. `Ok(None)` means 404.
pub trait Http: Send + Sync {
    fn get_json(&self, url: &str, params: &[(&str, String)]) -> Result<Option<Value>, MetaError>;
}

/// Real HTTPS client with the polite pacing spike S7 used (TVmaze allows 20 calls per 10 s).
pub struct UreqHttp {
    agent: ureq::Agent,
    last_call: Mutex<HashMap<&'static str, Instant>>,
    /// Notes the last answer of every source (D103).
    recorder: Option<std::sync::Arc<crate::services::Recorder>>,
}

impl Default for UreqHttp {
    fn default() -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(USER_AGENT)
            .build()
            .new_agent();
        Self {
            agent,
            last_call: Mutex::new(HashMap::new()),
            recorder: None,
        }
    }
}

impl UreqHttp {
    pub fn recording(mut self, recorder: std::sync::Arc<crate::services::Recorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    fn note(&self, url: &str, status: Option<u16>) {
        if let Some(recorder) = &self.recorder {
            recorder.record(url, status);
        }
    }

    fn pace(&self, url: &str) {
        let (host, gap) = if url.starts_with(TVMAZE_API) {
            ("tvmaze", Duration::from_millis(550))
        } else if url.starts_with(OPENLIBRARY_API) {
            // Open Library allows about three requests per second with a contact user agent.
            ("openlibrary", Duration::from_millis(400))
        } else {
            ("wikidata", Duration::from_millis(100))
        };
        let wait = {
            let Ok(mut last) = self.last_call.lock() else {
                return;
            };
            let now = Instant::now();
            let next = last.get(host).map_or(now, |t| *t + gap).max(now);
            last.insert(host, next);
            next - now
        };
        std::thread::sleep(wait);
    }
}

impl Http for UreqHttp {
    fn get_json(&self, url: &str, params: &[(&str, String)]) -> Result<Option<Value>, MetaError> {
        let last = ATTEMPTS - 1;
        for attempt in 0..ATTEMPTS {
            self.pace(url);
            let mut request = self.agent.get(url).header("Accept", "application/json");
            for (key, value) in params {
                request = request.query(*key, value);
            }
            let mut response = match request.call() {
                Ok(r) => r,
                Err(e) if attempt < last => {
                    let _ = symaira_core_log::default_logger()
                        .warn(format!("metadata request failed, retrying: {e}"));
                    std::thread::sleep(backoff(attempt, None));
                    continue;
                }
                Err(e) => {
                    self.note(url, None);
                    return Err(MetaError::Unavailable(e.to_string()));
                }
            };
            let status = response.status().as_u16();
            if !matches!(status, 429 | 500..=504) || attempt == last {
                self.note(url, Some(status));
            }
            match status {
                200..=299 => {
                    let body = response.body_mut().read_to_string().map_err(|e| match e {
                        ureq::Error::BodyExceedsLimit(_) => MetaError::TooLarge,
                        e => MetaError::Unavailable(e.to_string()),
                    })?;
                    let body: Value = serde_json::from_str(&body)
                        .map_err(|e| MetaError::Invalid(e.to_string()))?;
                    let hint = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok());
                    let (Some(code), Some(wait)) =
                        (passing_trouble(&body), busy_wait(attempt, hint))
                    else {
                        return Ok(Some(body));
                    };
                    let _ = symaira_core_log::default_logger().warn(format!(
                        "{code} from {url}, retrying in {} s",
                        wait.as_secs()
                    ));
                    std::thread::sleep(wait);
                }
                404 => return Ok(None),
                429 | 500..=504 if attempt < last => {
                    let hint = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok());
                    let wait = backoff(attempt, hint);
                    let _ = symaira_core_log::default_logger().warn(format!(
                        "HTTP {status} from {url}, retrying in {} s",
                        wait.as_secs()
                    ));
                    std::thread::sleep(wait);
                }
                _ => return Err(MetaError::Unavailable(format!("HTTP {status} from {url}"))),
            }
        }
        Err(MetaError::Unavailable(format!("{url} kept failing")))
    }
}

/// Tries per request. Wikidata answers bursts with 429; one throttled request must not stop a
/// whole match run, so the waits add up to about a minute plus what the server asks for.
const ATTEMPTS: u32 = 6;

/// Wait before retry `attempt` (0-based): 2, 4, 8, 16, 32 s, or longer if the server's
/// `Retry-After` (seconds) says so, at most 120 s.
fn backoff(attempt: u32, retry_after: Option<&str>) -> Duration {
    let own = 2u64 << attempt.min(5);
    let asked = retry_after
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    Duration::from_secs(own.max(asked).min(120))
}

/// Wait before asking a busy source again that answered with HTTP 200. Two short tries only: a
/// person may be waiting for the search, and a match run is repeated as a whole.
fn busy_wait(attempt: u32, retry_after: Option<&str>) -> Option<Duration> {
    (attempt < 2).then(|| backoff(attempt, retry_after).min(Duration::from_secs(10)))
}

/// Source that is never reachable: the default in tests, so no test touches the network.
pub struct Offline;

impl Http for Offline {
    fn get_json(&self, url: &str, _: &[(&str, String)]) -> Result<Option<Value>, MetaError> {
        Err(MetaError::Unavailable(format!("offline: {url}")))
    }
}

/// What the catalog stores about a title, with the source of every field.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TitleInfo {
    pub kind: Kind,
    pub name: String,
    pub original_name: Option<String>,
    pub year: Option<i32>,
    pub wikidata_id: Option<String>,
    pub tvmaze_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub sources: Vec<(&'static str, &'static str)>,
    /// Age ratings from Wikidata (reliable systems only, spike S5).
    pub ratings: Vec<crate::ratings::Rating>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Movie,
    Series,
    Book,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Book => "book",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EpisodeInfo {
    pub season: u32,
    pub number: u32,
    pub name: Option<String>,
    pub airdate: Option<String>,
    pub tvmaze_id: Option<i64>,
    /// TVmaze rating average, 0 to 10; `None` while too few people rated the episode.
    pub score: Option<f64>,
}

/// A work from the open sources for books (Stufe 2): Wikidata for the work, its name in the
/// server language and its year; Open Library for the work id (Wikidata P648 or by ISBN).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct BookInfo {
    pub wikidata_id: Option<String>,
    pub openlibrary_id: Option<String>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub year: Option<i32>,
}

/// Wikidata classes of things with an author (P50) that nobody requests as a book (#57), taken
/// from real answers. Everything else with an author counts, also without a class: Wikidata has
/// too many classes of books for a list of those.
const NOT_BOOKS: &[&str] = &[
    "Q3331189",   // edition or translation: the work is wanted, not one printing
    "Q57933693",  // book edition
    "Q21112633",  // edition of a translation
    "Q13442814",  // scholarly article
    "Q191067",    // article
    "Q5707594",   // news article
    "Q30070590",  // magazine article
    "Q13433827",  // encyclopedia article
    "Q19389637",  // biographical article
    "Q7318358",   // review article
    "Q23927052",  // conference paper
    "Q58632367",  // conference abstract
    "Q580922",    // preprint
    "Q21481766",  // scholarly chapter
    "Q1980247",   // chapter
    "Q187685",    // doctoral thesis
    "Q1907875",   // master's thesis
    "Q111475835", // bachelor's thesis
    "Q1266946",   // thesis
    "Q1385450",   // dissertation
    "Q3099732",   // technical report
    "Q637866",    // book review
    "Q309481",    // obituary
    "Q2602337",   // op-ed
    "Q871232",    // editorial
    "Q1348305",   // erratum
    "Q17928402",  // blog post
    "Q838795",    // comic strip
    "Q604733",    // presentation
    "Q23011722",  // TED talks
    "Q23058950",
    "Q23058952",
    "Q23058953",
    "Q11900959", // online course
    "Q11424",    // film
    "Q7397",     // software
    "Q341",      // free software
    "Q188860",   // software library
    "Q29642950", // Python package
    "Q3943414",  // software license
    "Q1172284",  // data set
    "Q8513",     // database
    "Q35127",    // website
    "Q36774",    // web page
];

/// Search conditions for works with an author, of `person` if given, without `NOT_BOOKS`: those
/// would use up the hits a search returns. `wbsearchentities` cannot filter, so `is_book` still
/// looks at every item.
fn book_filter(person: Option<&str>) -> String {
    let person = person.map_or(String::new(), |p| format!("={p}"));
    let not: Vec<String> = NOT_BOOKS.iter().map(|c| format!("P31={c}")).collect();
    format!(
        "haswbstatement:P50{person} -haswbstatement:{}",
        not.join("|")
    )
}

/// Share of the query's words a book hit must name (`matching::word_share`). In recorded answers
/// of both sources, wanted books start at 0.5 and unrelated ones end at 0.25.
const BOOK_WORDS: f64 = 0.5;

/// Notes whether the search names this book's title or its authors, and returns whether both
/// together name enough of it. `by_person`: the search found the author, who may be named
/// differently on the work.
fn name_the_match(query: &str, found: &mut Found, names: &[String], by_person: bool) -> bool {
    let named = |names: &[String]| matching::word_share(query, names) >= BOOK_WORDS;
    found.extra.by_title = named(names);
    found.extra.by_author = by_person || named(&found.authors);
    found.extra.by_title || found.extra.by_author || named(&[names, &found.authors[..]].concat())
}

/// Original languages of an item from `property` (P364 of films, P407 of books).
fn languages_of(e: &Value, property: &str) -> Vec<&'static str> {
    let mut codes = Vec::new();
    for value in claim_vals(e, property) {
        for code in value["id"]
            .as_str()
            .into_iter()
            .flat_map(crate::languages::of_wikidata)
        {
            if !codes.contains(&code) {
                codes.push(code);
            }
        }
    }
    codes
}

/// Whether an item is a written work somebody may want as a book: the one rule for search,
/// wishes, a person's titles and matching (#57).
fn is_book(e: &Value) -> bool {
    e["claims"].get("P50").is_some() && !classes(e).iter().any(|c| NOT_BOOKS.contains(&c.as_str()))
}

/// Same person by name: one token set inside the other (`Kafka, Franz` and `Franz Kafka`),
/// with a surname of at least three letters in common.
pub(crate) fn same_person(a: &str, b: &str) -> bool {
    let tokens = |s: &str| -> BTreeSet<String> {
        matching::norm(s)
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let (a, b) = (tokens(a), tokens(b));
    let (small, large) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    !small.is_empty() && small.is_subset(large) && small.iter().any(|t| t.chars().count() >= 3)
}

/// Two book hits of different sources (or Open Library duplicates) that name one work.
fn same_work(a: &Found, b: &Found) -> bool {
    let id = |f: &Found| f.extra.openlibrary_id.clone();
    (id(a).is_some() && id(a) == id(b))
        || (matching::norm(&a.name) == matching::norm(&b.name)
            && a.authors
                .iter()
                .any(|x| b.authors.iter().any(|y| same_person(x, y))))
}

/// How many hits the "Entdecken" search shows.
pub const DISCOVER_LIMIT: usize = 20;

/// One hit of the "Entdecken" search; it may or may not be in the library.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Found {
    pub kind: Kind,
    pub name: String,
    pub year: Option<i32>,
    pub wikidata_id: Option<String>,
    pub tvmaze_id: Option<i64>,
    /// Books only: author names in the server language.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Discover only, for display; the discover answer picks what it shows from this.
    #[serde(skip)]
    pub extra: Extra,
}

/// What the "Entdecken" search reads besides the ids, for display: review scores and age
/// ratings from Wikidata and TVmaze, and the Open Library id of a book for its cover; plus what
/// the search filters by (#58).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    pub scores: Vec<Score>,
    pub ratings: Vec<crate::ratings::Rating>,
    pub openlibrary_id: Option<String>,
    /// Films: for a wish made from the hit, never shown.
    pub imdb_id: Option<String>,
    /// Original language (ISO 639-1; several for a film shot in several); empty when unknown.
    pub languages: Vec<&'static str>,
    /// Sitelinks in Wikidata or the TVmaze weight; comparable within one kind only.
    pub popularity: u32,
    /// Books: whether the search named the title, and whether it named the author.
    pub by_title: bool,
    pub by_author: bool,
}

/// A review score as the source writes it (`80%`, `73/100`, `8.7/10`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Score {
    /// `rotten_tomatoes`, `metacritic`, `imdb` or `tvmaze`.
    pub source: &'static str,
    pub value: String,
}

/// Review scores (P444) worth showing: per source the critics' or users' score named by the
/// method qualifier (P459), the newest by date (P585). Audience scores and other critics stay out.
const SCORE_SOURCES: &[(&str, &str, &str)] = &[
    // (review score by P447, determination method P459, source)
    ("Q105584", "Q108403393", "rotten_tomatoes"),
    ("Q150248", "Q106515043", "metacritic"),
    ("Q37312", "Q107218751", "imdb"),
];

fn review_scores(e: &Value) -> Vec<Score> {
    let qualifier = |c: &Value, p: &str| -> Option<String> {
        c["qualifiers"][p][0]["datavalue"]["value"]["id"]
            .as_str()
            .map(str::to_owned)
    };
    let mut out = Vec::new();
    for (by, method, source) in SCORE_SOURCES {
        let best = e["claims"]["P444"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["rank"].as_str() != Some("deprecated"))
            .filter(|c| qualifier(c, "P447").as_deref() == Some(by))
            .filter(|c| qualifier(c, "P459").is_none_or(|m| m == *method))
            .max_by_key(|c| {
                c["qualifiers"]["P585"][0]["datavalue"]["value"]["time"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned()
            });
        if let Some(value) = best.and_then(|c| c["mainsnak"]["datavalue"]["value"].as_str()) {
            out.push(Score {
                source,
                value: value.to_owned(),
            });
        }
    }
    out
}

/// Result of matching one name: the decision plus the strongest candidates for the review list.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub decision: Decision,
    pub top: Vec<Candidate>,
}

pub struct Catalog<'a> {
    http: &'a dyn Http,
    /// Preferred label language (`de`, `en`).
    language: String,
}

impl<'a> Catalog<'a> {
    pub fn new(http: &'a dyn Http, language: &str) -> Self {
        Self {
            http,
            language: language.to_owned(),
        }
    }

    fn wd(&self, params: &[(&str, String)]) -> Result<Value, MetaError> {
        let mut all = params.to_vec();
        all.push(("format", "json".to_owned()));
        let body = self
            .http
            .get_json(WIKIDATA_API, &all)?
            .unwrap_or(Value::Null);
        // An unknown id or a search text that is too long stays an answer without hits.
        match passing_trouble(&body) {
            Some(code) => Err(MetaError::Unavailable(format!("Wikidata: {code}"))),
            None => Ok(body),
        }
    }

    fn tvmaze(&self, path: &str, params: &[(&str, String)]) -> Result<Value, MetaError> {
        Ok(self
            .http
            .get_json(&format!("{TVMAZE_API}{path}"), params)?
            .unwrap_or(Value::Null))
    }

    fn entities(&self, ids: &[String]) -> Result<HashMap<String, Value>, MetaError> {
        self.fetch_entities(ids, &[("props", "labels|aliases|claims|sitelinks".into())])
    }

    /// wbgetentities in batches of 50, sorted like S7; `what` narrows the answer.
    fn fetch_entities(
        &self,
        ids: &[String],
        what: &[(&str, String)],
    ) -> Result<HashMap<String, Value>, MetaError> {
        let sorted: Vec<String> = ids
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut out = HashMap::new();
        for batch in sorted.chunks(50) {
            self.entity_batch(batch, what, &mut out)?;
        }
        Ok(out)
    }

    /// A batch whose answer exceeds the body limit is split in halves; one entity that is still
    /// too large (the Bible has thousands of claims) is left out like a missing one, so a single
    /// giant does not stop a whole match run.
    fn entity_batch(
        &self,
        batch: &[String],
        what: &[(&str, String)],
        out: &mut HashMap<String, Value>,
    ) -> Result<(), MetaError> {
        let mut params = vec![("action", "wbgetentities".into()), ("ids", batch.join("|"))];
        params.extend_from_slice(what);
        let body = match self.wd(&params) {
            Ok(body) => body,
            Err(MetaError::TooLarge) if batch.len() > 1 => {
                let (a, b) = batch.split_at(batch.len() / 2);
                self.entity_batch(a, what, out)?;
                return self.entity_batch(b, what, out);
            }
            Err(MetaError::TooLarge) => return Ok(()),
            Err(e) => return Err(e),
        };
        if let Some(map) = body["entities"].as_object() {
            for (id, entity) in map {
                out.insert(id.clone(), entity.clone());
            }
        }
        Ok(())
    }

    /// Items by name (German and English) and by full text narrowed with `filter`.
    fn wd_candidates(&self, titles: &[String], filter: &str) -> Result<Vec<String>, MetaError> {
        let mut ids = Vec::new();
        for title in titles {
            for lang in ["de", "en"] {
                let body = self.wd(&[
                    ("action", "wbsearchentities".into()),
                    ("search", title.clone()),
                    ("language", lang.into()),
                    ("uselang", lang.into()),
                    ("type", "item".into()),
                    ("limit", "50".into()),
                ])?;
                ids.extend(strings(&body["search"], "id"));
            }
            let body = self.wd(&[
                ("action", "query".into()),
                ("list", "search".into()),
                ("srsearch", format!("{title} {filter}")),
                ("srlimit", "50".into()),
                ("srnamespace", "0".into()),
            ])?;
            ids.extend(strings(&body["query"]["search"], "title"));
        }
        Ok(unique(ids))
    }

    fn search_by_statement(&self, statement: &str) -> Result<Vec<String>, MetaError> {
        let body = self.wd(&[
            ("action", "query".into()),
            ("list", "search".into()),
            ("srsearch", format!("haswbstatement:{statement}")),
            ("srlimit", "2".into()),
        ])?;
        Ok(strings(&body["query"]["search"], "title"))
    }

    /// Wikidata id of a film by its IMDb or TMDb id (importers, M2a phase 8); only a single
    /// hit counts.
    pub fn movie_by_ids(
        &self,
        imdb: Option<&str>,
        tmdb: Option<i64>,
    ) -> Result<Option<String>, MetaError> {
        let statements = imdb
            .map(|i| format!("P345={i}"))
            .into_iter()
            .chain(tmdb.map(|t| format!("P4947={t}")));
        for statement in statements {
            let hits = self.search_by_statement(&statement)?;
            if hits.len() == 1 {
                return Ok(Some(hits[0].clone()));
            }
        }
        Ok(None)
    }

    /// TVmaze id of a series by its TVmaze, TVDB, IMDb or TMDb id (importers).
    pub fn series_by_ids(
        &self,
        tvmaze: Option<i64>,
        tvdb: Option<i64>,
        imdb: Option<&str>,
        tmdb: Option<i64>,
    ) -> Result<Option<i64>, MetaError> {
        if tvmaze.is_some() {
            return Ok(tvmaze);
        }
        let lookups = tvdb
            .map(|t| ("thetvdb", t.to_string()))
            .into_iter()
            .chain(imdb.map(|i| ("imdb", i.to_owned())));
        for (key, value) in lookups {
            let show = self.tvmaze("/lookup/shows", &[(key, value)])?;
            if let Some(id) = show["id"].as_i64() {
                return Ok(Some(id));
            }
        }
        if let Some(t) = tmdb {
            let hits = self.search_by_statement(&format!("P4983={t}"))?;
            if hits.len() == 1 {
                let entities = self.entities(&hits)?;
                if let Some(e) = entities.get(&hits[0]) {
                    for v in claim_vals(e, "P8600") {
                        if let Some(id) = v.as_str().and_then(|v| v.parse::<i64>().ok()) {
                            return Ok(Some(id));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    /// Source ids (Wikidata QID for a film, TVmaze id for a series) of a title by the ids a Kodi
    /// NFO carries, best first (issue #47). A Wikidata id from the NFO is not checked here;
    /// `import_title` finds out whether the entity exists.
    pub fn sources_by_ids(
        &self,
        kind: Kind,
        wikidata: Option<&str>,
        imdb: Option<&str>,
        tmdb: Option<i64>,
        tvdb: Option<i64>,
    ) -> Result<Vec<String>, MetaError> {
        let mut ids: Vec<String> = Vec::new();
        match kind {
            Kind::Movie => {
                ids.extend(wikidata.map(str::to_owned));
                ids.extend(self.movie_by_ids(imdb, tmdb)?);
            }
            Kind::Series => {
                let id = self.series_by_ids(None, tvdb, imdb, tmdb)?;
                ids.extend(id.map(|i| i.to_string()));
            }
            Kind::Book => {}
        }
        Ok(unique(ids))
    }

    pub fn match_movie(&self, parsed: &Parsed) -> Result<Outcome, MetaError> {
        if let Some(imdb) = &parsed.imdb {
            let hits = self.search_by_statement(&format!("P345={imdb}"))?;
            if hits.len() == 1 {
                return Ok(sure(&hits[0], "imdb_id"));
            }
        }
        if parsed.title.is_empty() {
            return Ok(unmatched("no_title"));
        }
        let mut cands = self.movie_candidates(&matching::query_variants(&parsed.title), parsed)?;
        if !cands.iter().any(|c| c.sim >= SIM_SURE) {
            let variants = matching::colon_variants(&parsed.title);
            if !variants.is_empty() {
                merge(&mut cands, self.movie_candidates(&variants, parsed)?);
            }
        }
        Ok(outcome(cands, parsed.year))
    }

    fn movie_candidates(
        &self,
        titles: &[String],
        parsed: &Parsed,
    ) -> Result<Vec<Candidate>, MetaError> {
        let ids = self.wd_candidates(titles, "haswbstatement:P31=Q11424")?;
        let entities = self.entities(&ids)?;
        let mut cands = Vec::new();
        for id in &ids {
            let Some(e) = entities.get(id) else { continue };
            if e.get("missing").is_some() {
                continue;
            }
            if !is_film(e) {
                continue;
            }
            cands.push(Candidate {
                id: id.clone(),
                sim: matching::sim(&parsed.title, &names_of(e)),
                years: years_of(e),
                pop: sitelinks(e),
            });
        }
        Ok(cands)
    }

    pub fn match_series(&self, parsed: &Parsed) -> Result<Outcome, MetaError> {
        if let Some(tvdb) = parsed.tvdb {
            let show = self.tvmaze("/lookup/shows", &[("thetvdb", tvdb.to_string())])?;
            if let Some(id) = show["id"].as_i64() {
                return Ok(sure(&id.to_string(), "tvdb_id"));
            }
        }
        if parsed.title.is_empty() {
            return Ok(unmatched("no_title"));
        }
        let title = &parsed.title;
        let mut cands = self.series_candidates(
            title,
            &matching::query_variants(title),
            std::slice::from_ref(title),
        )?;
        if !cands.iter().any(|c| c.sim >= SIM_SURE) {
            let variants = matching::colon_variants(title);
            if !variants.is_empty() {
                merge(
                    &mut cands,
                    self.series_candidates(title, &variants, &variants)?,
                );
            }
        }
        Ok(outcome(cands, parsed.year))
    }

    fn series_candidates(
        &self,
        title: &str,
        wikidata_queries: &[String],
        tvmaze_queries: &[String],
    ) -> Result<Vec<Candidate>, MetaError> {
        struct Show {
            id: i64,
            names: Vec<String>,
            years: Vec<i32>,
            pop: u32,
            sim: f64,
        }
        let mut shows: Vec<Show> = Vec::new();
        let index = |shows: &Vec<Show>, id: i64| shows.iter().position(|s| s.id == id);
        for query in tvmaze_queries {
            let results = self.tvmaze("/search/shows", &[("q", query.clone())])?;
            for r in results.as_array().into_iter().flatten() {
                let s = &r["show"];
                let Some(id) = s["id"].as_i64() else { continue };
                let show = Show {
                    id,
                    names: s["name"].as_str().map(str::to_owned).into_iter().collect(),
                    years: premiered(s),
                    pop: s["weight"].as_u64().unwrap_or(0) as u32,
                    sim: 0.0,
                };
                match index(&shows, id) {
                    Some(i) => shows[i] = show,
                    None => shows.push(show),
                }
            }
        }
        // German or alternative titles: Wikidata series with a TVmaze id (P8600).
        let ids = self.wd_candidates(wikidata_queries, "haswbstatement:P8600")?;
        let entities = self.entities(&ids)?;
        for id in &ids {
            let Some(e) = entities.get(id) else { continue };
            for value in claim_vals(e, "P8600") {
                let Some(mz) = value.as_str().and_then(|v| v.parse::<i64>().ok()) else {
                    continue;
                };
                let i = match index(&shows, mz) {
                    Some(i) => i,
                    None => {
                        shows.push(Show {
                            id: mz,
                            names: Vec::new(),
                            years: years_of(e),
                            pop: 0,
                            sim: 0.0,
                        });
                        shows.len() - 1
                    }
                };
                shows[i].names.extend(names_of(e));
                if shows[i].years.is_empty() {
                    shows[i].years = years_of(e);
                }
            }
        }
        for show in &mut shows {
            show.sim = matching::sim(title, &show.names);
        }
        let mut order: Vec<usize> = (0..shows.len()).collect();
        order.sort_by(|a, b| {
            shows[*b]
                .sim
                .partial_cmp(&shows[*a].sim)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // TVmaze akas for the strongest few, in case Wikidata lacks the German title.
        for &i in order.iter().take(3) {
            let id = shows[i].id;
            if shows[i].sim < 0.99 {
                let akas = self.tvmaze(&format!("/shows/{id}/akas"), &[])?;
                let names: Vec<String> = strings(&akas, "name");
                shows[i].sim = shows[i].sim.max(matching::sim(title, &names));
            }
            if shows[i].pop == 0 {
                let s = self.tvmaze(&format!("/shows/{id}"), &[])?;
                shows[i].pop = s["weight"].as_u64().unwrap_or(0) as u32;
                if shows[i].years.is_empty() {
                    shows[i].years = premiered(&s);
                }
            }
        }
        Ok(shows
            .into_iter()
            .map(|s| Candidate {
                id: s.id.to_string(),
                sim: s.sim,
                years: s.years,
                pop: s.pop,
            })
            .collect())
    }

    /// "Entdecken" search (R01, D63): titles from open sources by free text, best first.
    /// Films come from Wikidata, series from TVmaze.
    pub fn discover(&self, query: &str, kind: Kind) -> Result<Vec<Found>, MetaError> {
        let mut found = self.discover_all(query, kind)?;
        found.truncate(DISCOVER_LIMIT);
        Ok(found)
    }

    /// `discover` before the cut: every candidate the sources gave, for filters and other orders.
    pub fn discover_all(&self, query: &str, kind: Kind) -> Result<Vec<Found>, MetaError> {
        let mut hits: Vec<(f64, u32, Found)> = Vec::new();
        match kind {
            Kind::Movie => {
                let ids = self.wd_candidates(&[query.to_owned()], "haswbstatement:P31=Q11424")?;
                let entities = self.entities(&ids)?;
                for id in &ids {
                    let Some(e) = entities.get(id).filter(|e| e.get("missing").is_none()) else {
                        continue;
                    };
                    if !is_film(e) {
                        continue;
                    }
                    hits.push((
                        matching::sim(query, &names_of(e)),
                        sitelinks(e),
                        Found {
                            kind,
                            name: self.label(e).unwrap_or_else(|| id.clone()),
                            year: years_of(e).first().copied(),
                            wikidata_id: Some(id.clone()),
                            tvmaze_id: None,
                            authors: Vec::new(),
                            extra: Extra {
                                scores: review_scores(e),
                                ratings: crate::ratings::from_entity(e),
                                languages: languages_of(e, "P364"),
                                imdb_id: imdb_of(e),
                                ..Extra::default()
                            },
                        },
                    ));
                }
            }
            Kind::Book => {
                let mut ids = self.wd_candidates(&[query.to_owned()], &book_filter(None))?;
                // An author's name finds the author, not the works: add the works of the first
                // few people among the hits (P50 = author).
                let entities = self.entities(&ids)?;
                let people: Vec<String> = ids
                    .iter()
                    .filter(|id| entities.get(*id).is_some_and(|e| classes(e).contains("Q5")))
                    .take(3)
                    .cloned()
                    .collect();
                let mut by_person = Vec::new();
                for person in &people {
                    by_person.extend(self.works_by(person)?);
                }
                ids.extend(by_person.iter().cloned());
                for (mut found, links, names) in self.works(&unique(ids))? {
                    // The person may be named differently on the work than in the query.
                    let theirs = found
                        .wikidata_id
                        .as_ref()
                        .is_some_and(|q| by_person.contains(q));
                    if !name_the_match(query, &mut found, &names, theirs) {
                        continue;
                    }
                    let title = matching::sim(query, std::slice::from_ref(&found.name));
                    let author = matching::sim(query, &found.authors);
                    hits.push((title.max(author), links, found));
                }
                // Works Wikidata has no item for (#47). Optional: when Open Library does not
                // answer, the Wikidata hits stay.
                for mut found in self.openlibrary_books(query).unwrap_or_default() {
                    let names = [found.name.clone()];
                    if name_the_match(query, &mut found, &names, false)
                        && !hits.iter().any(|(_, _, known)| same_work(known, &found))
                    {
                        let title = matching::sim(query, std::slice::from_ref(&found.name));
                        let author = matching::sim(query, &found.authors);
                        hits.push((title.max(author), 0, found));
                    }
                }
            }
            Kind::Series => {
                let results = self.tvmaze("/search/shows", &[("q", query.to_owned())])?;
                for r in results.as_array().into_iter().flatten() {
                    let s = &r["show"];
                    let Some(name) = s["name"].as_str() else {
                        continue;
                    };
                    if let Some(hit) = tvmaze_hit(s, name.to_owned()) {
                        hits.push((matching::sim(query, &[name]), hit.0, hit.1));
                    }
                }
                // TVmaze mostly knows the original title only ("Pokémon Concierge" for "Die
                // Pokémon-Concierge", TestFlight feedback AE14KPNqvmJH0f5WP460hKs). Display
                // only: a Wikidata failure leaves the TVmaze hits.
                if !hits.iter().any(|h| h.0 >= SIM_SURE) {
                    let _ = self.series_from_wikidata(query, &mut hits);
                }
                self.series_extra(&mut hits);
            }
        }
        hits.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.cmp(&a.1))
        });
        Ok(hits
            .into_iter()
            .map(|(_, popularity, mut found)| {
                found.extra.popularity = popularity;
                found
            })
            .collect())
    }

    /// Works with this author (P50), best known first.
    fn works_by(&self, person: &str) -> Result<Vec<String>, MetaError> {
        let body = self.wd(&[
            ("action", "query".into()),
            ("list", "search".into()),
            ("srsearch", book_filter(Some(person))),
            ("srlimit", "50".into()),
            ("srnamespace", "0".into()),
        ])?;
        Ok(strings(&body["query"]["search"], "title"))
    }

    /// The person's name and the films and series they acted in (P161) or directed (P57), and the
    /// books they wrote (P50), newest first (TestFlight feedback ABcddT7BFrSbirVp6eVVtIs). Series
    /// need their TVmaze id (P8600): without it they can neither be matched nor requested.
    /// `Ok(None)` when Wikidata has no such person.
    ///
    /// ponytail: one search per property with at most 100 hits each; prolific actors with more
    /// credits lose their least known ones. Page with `sroffset` if that ever matters.
    pub fn person_titles(&self, person: &str) -> Result<Option<(String, Vec<Found>)>, MetaError> {
        let mut ids = Vec::new();
        for statement in [
            format!("haswbstatement:P161={person}"),
            format!("haswbstatement:P57={person}"),
            book_filter(Some(person)),
        ] {
            let body = self.wd(&[
                ("action", "query".into()),
                ("list", "search".into()),
                ("srsearch", statement),
                ("srlimit", "100".into()),
                ("srnamespace", "0".into()),
            ])?;
            ids.extend(strings(&body["query"]["search"], "title"));
        }
        let ids = unique(ids);
        let mut wanted = ids.clone();
        wanted.push(person.to_owned());
        // Labels in the server language only and no sitelinks: a hundred full items take
        // seconds, the sheet waits for them.
        let entities = self.lite_entities(&wanted, "labels|claims")?;
        let Some(name) = entities
            .get(person)
            .filter(|e| e.get("missing").is_none())
            .and_then(|e| self.label(e))
        else {
            return Ok(None);
        };
        let mut works: Vec<Found> = Vec::new();
        for id in &ids {
            let Some(e) = entities.get(id).filter(|e| e.get("missing").is_none()) else {
                continue;
            };
            let (kind, tvmaze_id) = if is_film(e) {
                (Kind::Movie, None)
            } else if classes(e)
                .iter()
                .any(|c| SERIES_CLASSES.contains(&c.as_str()))
            {
                let Some(tvmaze) = claim_vals(e, "P8600")
                    .iter()
                    .find_map(|v| v.as_str().and_then(|v| v.parse().ok()))
                else {
                    continue;
                };
                (Kind::Series, Some(tvmaze))
            } else if is_book(e) {
                (Kind::Book, None)
            } else {
                continue;
            };
            let book = kind == Kind::Book;
            works.push(Found {
                kind,
                name: self.label(e).unwrap_or_else(|| id.clone()),
                year: years_of(e).first().copied(),
                wikidata_id: Some(id.clone()),
                tvmaze_id,
                // The sheet groups a person's books under the person who wrote them.
                authors: if book { vec![name.clone()] } else { Vec::new() },
                extra: Extra {
                    scores: review_scores(e),
                    ratings: crate::ratings::from_entity(e),
                    openlibrary_id: book
                        .then(|| {
                            claim_vals(e, "P648")
                                .first()
                                .and_then(|v| v.as_str().map(str::to_owned))
                        })
                        .flatten(),
                    ..Extra::default()
                },
            });
        }
        // Newest first; the search's relevance order stays within a year (stable sort).
        works.sort_by_key(|w| std::cmp::Reverse(w.year));
        Ok(Some((name, works)))
    }

    /// Series found by their German or alternative title on Wikidata items with a TVmaze id
    /// (P8600): raises the similarity of hits TVmaze already returned and adds the strongest
    /// few it missed, named by their label and completed from TVmaze.
    fn series_from_wikidata(
        &self,
        query: &str,
        hits: &mut Vec<(f64, u32, Found)>,
    ) -> Result<(), MetaError> {
        let ids = self.wd_candidates(&[query.to_owned()], "haswbstatement:P8600")?;
        let entities = self.entities(&ids)?;
        let mut missing: Vec<(f64, i64, String)> = Vec::new();
        for id in &ids {
            let Some(e) = entities.get(id) else { continue };
            let sim = matching::sim(query, &names_of(e));
            for value in claim_vals(e, "P8600") {
                let Some(mz) = value.as_str().and_then(|v| v.parse::<i64>().ok()) else {
                    continue;
                };
                if let Some(hit) = hits.iter_mut().find(|h| h.2.tvmaze_id == Some(mz)) {
                    hit.0 = hit.0.max(sim);
                } else if let Some(name) = self.label(e)
                    && !missing.iter().any(|m| m.1 == mz)
                {
                    missing.push((sim, mz, name));
                }
            }
        }
        missing.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        for (sim, mz, name) in missing.into_iter().take(3) {
            let show = self.tvmaze(&format!("/shows/{mz}"), &[])?;
            if let Some((weight, found)) = tvmaze_hit(&show, name) {
                hits.push((sim, weight, found));
            }
        }
        Ok(())
    }

    /// Age ratings and critics' scores of series hits from the Wikidata items that carry their
    /// TVmaze id (P8600), in one search and one entity batch. Display only: a failure leaves
    /// the hits as they are.
    fn series_extra(&self, hits: &mut [(f64, u32, Found)]) {
        let statements: Vec<String> = hits
            .iter()
            .filter_map(|(_, _, f)| f.tvmaze_id)
            .map(|id| format!("P8600={id}"))
            .collect();
        if statements.is_empty() {
            return;
        }
        let Ok(body) = self.wd(&[
            ("action", "query".into()),
            ("list", "search".into()),
            (
                "srsearch",
                format!("haswbstatement:{}", statements.join("|")),
            ),
            ("srlimit", "50".into()),
            ("srnamespace", "0".into()),
        ]) else {
            return;
        };
        let Ok(entities) = self.entities(&strings(&body["query"]["search"], "title")) else {
            return;
        };
        for e in entities.values() {
            let ids: Vec<i64> = claim_vals(e, "P8600")
                .iter()
                .filter_map(|v| v.as_str().and_then(|v| v.parse().ok()))
                .collect();
            for (_, _, found) in hits.iter_mut() {
                if found.tvmaze_id.is_some_and(|id| ids.contains(&id)) {
                    found.extra.ratings = crate::ratings::from_entity(e);
                    let known: Vec<&str> = found.extra.scores.iter().map(|s| s.source).collect();
                    let more: Vec<Score> = review_scores(e)
                        .into_iter()
                        .filter(|s| !known.contains(&s.source))
                        .collect();
                    found.extra.scores.extend(more);
                }
            }
        }
    }

    /// Ratings of titles by Wikidata id, for titles imported before ratings existed.
    pub fn ratings_for(
        &self,
        qids: &[String],
    ) -> Result<HashMap<String, Vec<crate::ratings::Rating>>, MetaError> {
        Ok(self
            .entities(qids)?
            .into_iter()
            .filter(|(_, e)| e.get("missing").is_none())
            .map(|(qid, e)| (qid, crate::ratings::from_entity(&e)))
            .collect())
    }

    /// Details of a film by Wikidata id.
    pub fn movie_details(&self, qid: &str) -> Result<Option<TitleInfo>, MetaError> {
        let entities = self.entities(&[qid.to_owned()])?;
        let Some(e) = entities.get(qid).filter(|e| e.get("missing").is_none()) else {
            return Ok(None);
        };
        let original = claim_vals(e, "P1476")
            .first()
            .and_then(|v| v["text"].as_str())
            .map(str::to_owned);
        let name = self
            .label(e)
            .or_else(|| original.clone())
            .unwrap_or_else(|| qid.to_owned());
        Ok(Some(TitleInfo {
            kind: Kind::Movie,
            original_name: original.filter(|o| *o != name),
            name,
            year: years_of(e).first().copied(),
            wikidata_id: Some(qid.to_owned()),
            tvmaze_id: None,
            imdb_id: imdb_of(e),
            sources: vec![
                ("name", "wikidata"),
                ("year", "wikidata"),
                ("wikidata_id", "wikidata"),
                ("imdb_id", "wikidata"),
                ("ratings", "wikidata"),
            ],
            ratings: crate::ratings::from_entity(e),
        }))
    }

    /// Details and episode list of a series by TVmaze id; the Wikidata id comes from P8600.
    pub fn series_details(
        &self,
        tvmaze_id: i64,
    ) -> Result<Option<(TitleInfo, Vec<EpisodeInfo>)>, MetaError> {
        let show = self.tvmaze(&format!("/shows/{tvmaze_id}"), &[])?;
        let Some(original) = show["name"].as_str().map(str::to_owned) else {
            return Ok(None);
        };
        let qids = self.search_by_statement(&format!("P8600={tvmaze_id}"))?;
        let qid = (qids.len() == 1).then(|| qids[0].clone());
        let mut sources = vec![
            ("name", "tvmaze"),
            ("year", "tvmaze"),
            ("tvmaze_id", "tvmaze"),
            ("imdb_id", "tvmaze"),
        ];
        let mut name = original.clone();
        let mut ratings = Vec::new();
        if let Some(qid) = &qid {
            sources.push(("wikidata_id", "wikidata"));
            sources.push(("ratings", "wikidata"));
            let entities = self.entities(std::slice::from_ref(qid))?;
            if let Some(e) = entities.get(qid) {
                ratings = crate::ratings::from_entity(e);
                if self.language != "en"
                    && let Some(label) = e["labels"][&self.language]["value"].as_str()
                {
                    name = label.to_owned();
                    sources[0] = ("name", "wikidata");
                }
            }
        }
        let episodes = self.episodes(tvmaze_id)?;
        Ok(Some((
            TitleInfo {
                kind: Kind::Series,
                original_name: Some(original).filter(|o| *o != name),
                name,
                year: premiered(&show).first().copied(),
                wikidata_id: qid,
                tvmaze_id: Some(tvmaze_id),
                imdb_id: show["externals"]["imdb"].as_str().map(str::to_owned),
                sources,
                ratings,
            },
            episodes,
        )))
    }

    /// The episode list of a series by TVmaze id, with each episode's score.
    pub fn episodes(&self, tvmaze_id: i64) -> Result<Vec<EpisodeInfo>, MetaError> {
        Ok(self
            .tvmaze(&format!("/shows/{tvmaze_id}/episodes"), &[])?
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                Some(EpisodeInfo {
                    season: u32::try_from(e["season"].as_u64()?).ok()?,
                    number: u32::try_from(e["number"].as_u64()?).ok()?,
                    name: e["name"].as_str().map(str::to_owned),
                    airdate: e["airdate"]
                        .as_str()
                        .filter(|d| !d.is_empty())
                        .map(str::to_owned),
                    tvmaze_id: e["id"].as_i64(),
                    score: e["rating"]["average"].as_f64(),
                })
            })
            .collect())
    }

    /// The work a book file belongs to (Stufe 2). An ISBN goes through Open Library to the work
    /// and from there to Wikidata (P648); without one, Wikidata works with an author (P50) whose
    /// name fits and an author who is one of the file's. Only a single fitting work counts;
    /// everything else leaves the local work as it is (`None`).
    pub fn match_book(
        &self,
        title: &str,
        authors: &[String],
        isbn: Option<&str>,
    ) -> Result<Option<BookInfo>, MetaError> {
        if let Some(isbn) = isbn {
            let edition = self
                .http
                .get_json(&format!("{OPENLIBRARY_API}/isbn/{isbn}.json"), &[])?
                .unwrap_or(Value::Null);
            if let Some(work) = edition["works"][0]["key"]
                .as_str()
                .and_then(|k| k.strip_prefix("/works/"))
            {
                let hits = self.search_by_statement(&format!("P648={work}"))?;
                let mut info = match hits.as_slice() {
                    [qid] => self.book_details(qid)?.unwrap_or_default(),
                    _ => BookInfo::default(),
                };
                info.openlibrary_id = Some(work.to_owned());
                return Ok(Some(info));
            }
        }
        if title.trim().is_empty() || authors.is_empty() {
            return Ok(None);
        }
        let ids = self.wd_candidates(&[title.to_owned()], &book_filter(None))?;
        let entities = self.entities(&ids)?;
        let fitting: Vec<(&String, &Value)> = ids
            .iter()
            .filter_map(|id| {
                entities
                    .get(id)
                    .filter(|e| e.get("missing").is_none())
                    .map(|e| (id, e))
            })
            .filter(|(_, e)| is_book(e) && matching::sim(title, &names_of(e)) >= SIM_SURE)
            .collect();
        let author_of = |e: &Value| -> Vec<String> {
            claim_vals(e, "P50")
                .iter()
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect()
        };
        let people_ids: Vec<String> = fitting.iter().flat_map(|(_, e)| author_of(e)).collect();
        let people = self.entities(&people_ids)?;
        let sure: Vec<&String> = fitting
            .iter()
            .filter(|(_, e)| {
                author_of(e).iter().filter_map(|q| people.get(q)).any(|p| {
                    let names = names_of(p);
                    authors
                        .iter()
                        .any(|a| names.iter().any(|n| same_person(a, n)))
                })
            })
            .map(|(id, _)| *id)
            .collect();
        match sure.as_slice() {
            [qid] => Ok(entities.get(*qid).map(|e| self.book_info(qid, e))),
            _ => Ok(None),
        }
    }

    fn book_details(&self, qid: &str) -> Result<Option<BookInfo>, MetaError> {
        let entities = self.entities(&[qid.to_owned()])?;
        Ok(entities
            .get(qid)
            .filter(|e| e.get("missing").is_none())
            .map(|e| self.book_info(qid, e)))
    }

    /// Written works among these Wikidata ids (an author, not an edition), with their authors'
    /// names, their sitelink count and every name of the work; the order of `ids` is kept.
    fn works(&self, ids: &[String]) -> Result<Vec<(Found, u32, Vec<String>)>, MetaError> {
        let entities = self.entities(ids)?;
        let works: Vec<(&String, &Value)> = ids
            .iter()
            .filter_map(|id| {
                entities
                    .get(id)
                    .filter(|e| e.get("missing").is_none())
                    .map(|e| (id, e))
            })
            .filter(|(_, e)| is_book(e))
            .collect();
        let author_ids = |e: &Value| -> Vec<String> {
            claim_vals(e, "P50")
                .iter()
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect()
        };
        let people_ids: Vec<String> = works.iter().flat_map(|(_, e)| author_ids(e)).collect();
        let people = self.entities(&people_ids)?;
        Ok(works
            .into_iter()
            .map(|(id, e)| {
                let found = Found {
                    kind: Kind::Book,
                    name: self.label(e).unwrap_or_else(|| id.clone()),
                    year: years_of(e).first().copied(),
                    wikidata_id: Some(id.clone()),
                    tvmaze_id: None,
                    authors: author_ids(e)
                        .iter()
                        .filter_map(|q| people.get(q).and_then(|p| self.label(p)))
                        .collect(),
                    extra: Extra {
                        openlibrary_id: claim_vals(e, "P648")
                            .first()
                            .and_then(|v| v.as_str())
                            .map(str::to_owned),
                        languages: languages_of(e, "P407"),
                        ..Extra::default()
                    },
                };
                (found, sitelinks(e), names_of(e))
            })
            .collect())
    }

    /// A written work by Wikidata id, for a book wish; `None` if it is no work with an author.
    pub fn book_work(&self, qid: &str) -> Result<Option<Found>, MetaError> {
        Ok(self
            .works(&[qid.to_owned()])?
            .into_iter()
            .next()
            .map(|(found, ..)| found))
    }

    /// Works Open Library finds for this text (#47, ADR 0006). One without an author is left
    /// out: a wish for it could not be told from other books with the same title.
    fn openlibrary_books(&self, query: &str) -> Result<Vec<Found>, MetaError> {
        let body = self
            .http
            .get_json(
                &format!("{OPENLIBRARY_API}/search.json"),
                &[
                    ("q", query.to_owned()),
                    ("limit", "20".to_owned()),
                    (
                        "fields",
                        "key,title,first_publish_year,author_name".to_owned(),
                    ),
                ],
            )?
            .unwrap_or(Value::Null);
        Ok(body["docs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|doc| {
                let name = doc["title"].as_str()?.trim();
                let authors: Vec<String> = doc["author_name"]
                    .as_array()?
                    .iter()
                    .filter_map(|a| a.as_str())
                    .take(5)
                    .map(str::to_owned)
                    .collect();
                if name.is_empty() || authors.is_empty() {
                    return None;
                }
                Some(Found {
                    kind: Kind::Book,
                    name: name.to_owned(),
                    year: doc["first_publish_year"]
                        .as_i64()
                        .and_then(|y| i32::try_from(y).ok()),
                    wikidata_id: None,
                    tvmaze_id: None,
                    authors,
                    extra: Extra {
                        openlibrary_id: doc["key"]
                            .as_str()
                            .and_then(|k| k.strip_prefix("/works/"))
                            .map(str::to_owned),
                        ..Extra::default()
                    },
                })
            })
            .collect())
    }

    fn book_info(&self, qid: &str, e: &Value) -> BookInfo {
        let name = self.label(e);
        let original = claim_vals(e, "P1476")
            .first()
            .and_then(|v| v["text"].as_str())
            .map(str::to_owned);
        BookInfo {
            wikidata_id: Some(qid.to_owned()),
            openlibrary_id: claim_vals(e, "P648")
                .iter()
                .filter_map(|v| v.as_str())
                .find(|v| v.ends_with('W'))
                .map(str::to_owned),
            original_name: original.filter(|o| Some(o) != name.as_ref()),
            name,
            year: years_of(e).first().copied(),
        }
    }

    fn label(&self, e: &Value) -> Option<String> {
        let labels = &e["labels"];
        // `mul` is Wikidata's label for all languages (2024); many entities carry only that
        // plus a few local ones, and the first key of the map would be some other script.
        [self.language.as_str(), "mul", "en", "de"]
            .iter()
            .find_map(|l| labels[*l]["value"].as_str())
            .or_else(|| {
                labels
                    .as_object()
                    .and_then(|m| m.values().find_map(|v| v["value"].as_str()))
            })
            .map(str::to_owned)
    }
}

fn sure(id: &str, reason: &'static str) -> Outcome {
    Outcome {
        decision: Decision {
            best: Some(id.to_owned()),
            sure: true,
            reason,
        },
        top: Vec::new(),
    }
}

fn unmatched(reason: &'static str) -> Outcome {
    Outcome {
        decision: Decision {
            best: None,
            sure: false,
            reason,
        },
        top: Vec::new(),
    }
}

fn outcome(cands: Vec<Candidate>, year: Option<i32>) -> Outcome {
    let decision = matching::decide(&cands, year);
    let mut top = cands;
    top.sort_by(|a, b| {
        b.sim
            .partial_cmp(&a.sim)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    top.truncate(5);
    Outcome { decision, top }
}

fn merge(into: &mut Vec<Candidate>, more: Vec<Candidate>) {
    for c in more {
        match into.iter_mut().find(|x| x.id == c.id) {
            Some(x) if c.sim > x.sim => *x = c,
            Some(_) => {}
            None => into.push(c),
        }
    }
}

fn unique(items: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|i| seen.insert(i.clone()))
        .collect()
}

fn strings(list: &Value, field: &str) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v[field].as_str().map(str::to_owned))
        .collect()
}

fn claim_vals(e: &Value, property: &str) -> Vec<Value> {
    e["claims"][property]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["mainsnak"].get("datavalue").map(|d| d["value"].clone()))
        .collect()
}

fn names_of(e: &Value) -> Vec<String> {
    let mut names: Vec<String> = e["labels"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(|v| v["value"].as_str().map(str::to_owned))
        .collect();
    names.extend(
        e["aliases"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .flat_map(|list| list.as_array().into_iter().flatten())
            .filter_map(|v| v["value"].as_str().map(str::to_owned)),
    );
    names.extend(
        claim_vals(e, "P1476")
            .iter()
            .filter_map(|v| v["text"].as_str().map(str::to_owned)),
    );
    names
}

fn years_of(e: &Value) -> Vec<i32> {
    let mut years: BTreeSet<i32> = BTreeSet::new();
    for v in claim_vals(e, "P577")
        .iter()
        .chain(claim_vals(e, "P580").iter())
    {
        if let Some(year) = v["time"]
            .as_str()
            .and_then(|t| t.get(1..5))
            .filter(|y| y.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|y| y.parse().ok())
        {
            years.insert(year);
        }
    }
    years.into_iter().collect()
}

/// Film by class, or by director plus IMDb id when the class is unusual (S7 rule).
fn is_film(e: &Value) -> bool {
    let cl = classes(e);
    cl.iter().any(|c| FILM_CLASSES.contains(&c.as_str()))
        || (e["claims"].get("P57").is_some()
            && !claim_vals(e, "P345").is_empty()
            && !cl.iter().any(|c| SERIES_CLASSES.contains(&c.as_str())))
}

fn classes(e: &Value) -> BTreeSet<String> {
    claim_vals(e, "P31")
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .collect()
}

fn imdb_of(e: &Value) -> Option<String> {
    let ids = claim_vals(e, "P345");
    ids.first().and_then(|v| v.as_str()).map(str::to_owned)
}

fn sitelinks(e: &Value) -> u32 {
    e["sitelinks"].as_object().map_or(0, |m| m.len() as u32)
}

/// A series hit from a TVmaze show under the given name, with its TVmaze weight.
fn tvmaze_hit(show: &Value, name: String) -> Option<(u32, Found)> {
    Some((
        show["weight"].as_u64().unwrap_or(0) as u32,
        Found {
            kind: Kind::Series,
            name,
            year: premiered(show).first().copied(),
            wikidata_id: None,
            tvmaze_id: Some(show["id"].as_i64()?),
            authors: Vec::new(),
            extra: Extra {
                scores: show["rating"]["average"]
                    .as_f64()
                    .map(|a| Score {
                        source: "tvmaze",
                        value: format!("{a:.1}/10"),
                    })
                    .into_iter()
                    .collect(),
                languages: show["language"]
                    .as_str()
                    .and_then(crate::languages::of_english_name)
                    .into_iter()
                    .collect(),
                ..Extra::default()
            },
        },
    ))
}

fn premiered(show: &Value) -> Vec<i32> {
    show["premiered"]
        .as_str()
        .and_then(|p| p.get(..4))
        .and_then(|y| y.parse().ok())
        .into_iter()
        .collect()
}

/// Test double: answers from recorded real responses and fails loudly on any unrecorded request.
#[cfg(test)]
pub mod recorded {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use serde_json::Value;

    use super::{Http, MetaError};

    pub struct Recorded {
        responses: Vec<(String, BTreeMap<String, String>, Value)>,
        pub misses: Mutex<Vec<String>>,
        pub calls: Mutex<usize>,
    }

    impl Recorded {
        pub fn from_fixture(json: &str) -> Self {
            let fixture: Value = serde_json::from_str(json).unwrap();
            let responses = fixture["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    let params: BTreeMap<String, String> =
                        serde_json::from_value(r["params"].clone()).unwrap();
                    (
                        r["url"].as_str().unwrap().to_owned(),
                        params,
                        r["body"].clone(),
                    )
                })
                .collect();
            Self {
                responses,
                misses: Mutex::new(Vec::new()),
                calls: Mutex::new(0),
            }
        }
    }

    /// Records real answers into the fixture format of `Recorded` (run once with network by an
    /// ignored test). Wikidata entities keep labels, aliases and the claims the matchers read.
    pub struct Recording {
        inner: super::UreqHttp,
        log: Mutex<Vec<Value>>,
    }

    impl Default for Recording {
        fn default() -> Self {
            Self {
                inner: super::UreqHttp::default(),
                log: Mutex::new(Vec::new()),
            }
        }
    }

    const KEPT_CLAIMS: &[&str] = &["P31", "P50", "P577", "P580", "P648", "P1476"];

    fn reduce(mut body: Value) -> Value {
        if let Some(entities) = body.get_mut("entities").and_then(Value::as_object_mut) {
            for e in entities.values_mut() {
                if let Some(claims) = e.get_mut("claims").and_then(Value::as_object_mut) {
                    claims.retain(|k, _| KEPT_CLAIMS.contains(&k.as_str()));
                }
                if let Some(links) = e.get_mut("sitelinks").and_then(Value::as_object_mut) {
                    for v in links.values_mut() {
                        *v = Value::Object(Default::default());
                    }
                }
            }
        }
        body
    }

    impl Recording {
        pub fn write(&self, path: &std::path::Path, source: &str) {
            let log = self.log.lock().unwrap().clone();
            let fixture = serde_json::json!({ "source": source, "requests": log });
            std::fs::write(path, serde_json::to_string_pretty(&fixture).unwrap()).unwrap();
        }
    }

    impl Http for Recording {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<Value>, MetaError> {
            let answer = self.inner.get_json(url, params)?;
            let wanted: BTreeMap<String, String> = params
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect();
            let body = answer.clone().map(reduce).unwrap_or(Value::Null);
            let mut log = self.log.lock().unwrap();
            if !log
                .iter()
                .any(|r| r["url"] == url && r["params"] == serde_json::json!(wanted))
            {
                log.push(serde_json::json!({ "url": url, "params": wanted, "body": body }));
            }
            Ok(answer)
        }
    }

    impl Http for Recorded {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<Value>, MetaError> {
            *self.calls.lock().unwrap() += 1;
            let wanted: BTreeMap<String, String> = params
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect();
            match self
                .responses
                .iter()
                .find(|(u, p, _)| u == url && *p == wanted)
            {
                Some((_, _, body)) if body.is_null() => Ok(None),
                Some((_, _, body)) => Ok(Some(body.clone())),
                None => {
                    self.misses
                        .lock()
                        .unwrap()
                        .push(format!("{url} {}", serde_json::to_string(&wanted).unwrap()));
                    Err(MetaError::Unavailable("not recorded".into()))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, Http, MetaError, Offline, backoff};

    /// Wikidata whose answer is too large as soon as Q1 (a giant) is in the batch.
    struct Giant;

    impl Http for Giant {
        fn get_json(
            &self,
            _url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            let ids = &params.iter().find(|(k, _)| *k == "ids").unwrap().1;
            if ids.split('|').any(|id| id == "Q1") {
                return Err(MetaError::TooLarge);
            }
            let entities: serde_json::Map<_, _> = ids
                .split('|')
                .map(|id| (id.to_owned(), serde_json::json!({"id": id})))
                .collect();
            Ok(Some(serde_json::json!({"entities": entities})))
        }
    }

    #[test]
    fn a_giant_entity_is_left_out_instead_of_stopping_the_run() {
        let ids: Vec<String> = ["Q1", "Q2", "Q3", "Q4", "Q5"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let got = Catalog::new(&Giant, "de").entities(&ids).unwrap();
        let mut keys: Vec<&str> = got.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["Q2", "Q3", "Q4", "Q5"]);
    }

    /// Wikidata with one author (Q9204), one work by them (Q100) and a film with scores.
    struct Library;

    impl Http for Library {
        fn get_json(
            &self,
            _url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            use serde_json::json;
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            let claim = |id: &str| json!({"mainsnak": {"datavalue": {"value": {"id": id}}}});
            match param("action").as_deref() {
                Some("wbsearchentities") => Ok(Some(json!({"search": [{"id": "Q9204"}]}))),
                Some("query") => {
                    let hits = if param("srsearch")
                        .is_some_and(|s| s.starts_with("haswbstatement:P50=Q9204 "))
                    {
                        json!([{"title": "Q100"}])
                    } else {
                        json!([])
                    };
                    Ok(Some(json!({"query": {"search": hits}})))
                }
                _ => {
                    let mut entities = serde_json::Map::new();
                    for id in param("ids").unwrap_or_default().split('|') {
                        let e = match id {
                            "Q9204" => json!({"labels": {"de": {"value": "C. S. Lewis"}},
                                "claims": {"P31": [claim("Q5")]}}),
                            "Q100" => json!({"labels": {"de": {"value": "Narnia"}},
                                "claims": {"P50": [claim("Q9204")],
                                    "P648": [{"mainsnak": {"datavalue": {"value": "OL1W"}}}]}}),
                            _ => json!({"missing": ""}),
                        };
                        entities.insert(id.to_owned(), e);
                    }
                    Ok(Some(json!({"entities": entities})))
                }
            }
        }
    }

    /// TestFlight feedback: an author's name finds their works, with the Open Library id for
    /// the cover; the author ranks as high as a matching title.
    #[test]
    fn discover_finds_books_by_their_author() {
        let found = Catalog::new(&Library, "de")
            .discover("C. S. Lewis", super::Kind::Book)
            .unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "Narnia");
        assert_eq!(found[0].authors, ["C. S. Lewis"]);
        assert_eq!(found[0].extra.openlibrary_id.as_deref(), Some("OL1W"));
    }

    /// Wikidata with one work, Open Library with that work under two records, one more work and
    /// one record without an author (#47).
    struct TwoBookSources {
        openlibrary: bool,
    }

    impl Http for TwoBookSources {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            use serde_json::json;
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            if url.ends_with("/search.json") {
                if !self.openlibrary {
                    return Err(MetaError::Unavailable("offline".into()));
                }
                return Ok(Some(json!({"docs": [
                    {"key": "/works/OL1W", "title": "Beispielbuch", "author_name": ["Erika Muster"]},
                    {"key": "/works/OL2W", "title": "beispielbuch", "author_name": ["Muster, Erika"]},
                    {"key": "/works/OL3W", "title": "Beispielbuch für Fortgeschrittene",
                     "first_publish_year": 2017, "author_name": ["Max Beispiel"]},
                    {"key": "/works/OL4W", "title": "Beispielbuch ohne Autor"}
                ]})));
            }
            Ok(Some(match param("action").as_deref() {
                Some("wbsearchentities") => json!({"search": [{"id": "Q1"}]}),
                Some("query") => json!({"query": {"search": []}}),
                _ => json!({"entities": {
                    "Q1": {"labels": {"de": {"value": "Beispielbuch"}}, "claims": {
                        "P50": [{"mainsnak": {"datavalue": {"value": {"id": "Q2"}}}}]}},
                    "Q2": {"labels": {"de": {"value": "Erika Muster"}}, "claims": {}}
                }}),
            }))
        }
    }

    #[test]
    fn discover_adds_books_only_open_library_knows() {
        let found = Catalog::new(&TwoBookSources { openlibrary: true }, "de")
            .discover("Beispielbuch", super::Kind::Book)
            .unwrap();
        let ids: Vec<_> = found
            .iter()
            .map(|f| (f.wikidata_id.as_deref(), f.extra.openlibrary_id.as_deref()))
            .collect();
        assert_eq!(ids, [(Some("Q1"), None), (None, Some("OL3W"))]);
        assert_eq!(found[1].authors, ["Max Beispiel"]);
        assert_eq!(found[1].year, Some(2017));

        let found = Catalog::new(&TwoBookSources { openlibrary: false }, "de")
            .discover("Beispielbuch", super::Kind::Book)
            .unwrap();
        assert_eq!(found.len(), 1, "the Wikidata hit stays: {found:?}");
    }

    /// Real Wikidata items (#57); as in `wbsearchentities`, the search itself filters nothing.
    struct BookSearch(serde_json::Value);

    impl BookSearch {
        fn load() -> Self {
            Self(
                serde_json::from_str(include_str!("../tests/fixtures/book_search_recorded.json"))
                    .unwrap(),
            )
        }
    }

    impl Http for BookSearch {
        fn get_json(
            &self,
            _url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            use serde_json::json;
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            Ok(Some(match param("action").as_deref() {
                Some("wbsearchentities") => {
                    let hits = self.0["hits"][param("search").unwrap()].as_array();
                    let ids = hits.into_iter().flatten().map(|id| json!({ "id": id }));
                    json!({ "search": ids.collect::<Vec<_>>() })
                }
                Some("wbgetentities") => {
                    let ids = param("ids").unwrap();
                    let entities = ids
                        .split('|')
                        .map(|id| (id.to_owned(), self.0["entities"][id].clone()));
                    json!({ "entities": entities.collect::<serde_json::Map<_, _>>() })
                }
                _ => json!({ "query": { "search": [] }, "docs": [] }),
            }))
        }
    }

    #[test]
    fn the_book_search_returns_books_only() {
        let http = BookSearch::load();
        let catalog = Catalog::new(&http, "de");
        let names = |query: &str| -> Vec<String> {
            let mut names: Vec<String> = catalog
                .discover(query, super::Kind::Book)
                .unwrap()
                .into_iter()
                .map(|f| f.name)
                .collect();
            names.sort();
            names
        };
        // No articles, theses, papers, posts, comic strips or editions, and no book of another
        // name; books of the classes "written work" and "literary work" stay.
        assert_eq!(
            names("machine learning"),
            [
                "Machine Learning",
                "Machine Learning: A Probabilistic Perspective",
                "Probabilistic Machine Learning",
                "The Machine is Learning"
            ]
        );
        // A novel, and one item with two classes; the obituary of a dune buggy maker goes.
        assert_eq!(names("Dune").len(), 2);
        assert_eq!(names("Lectures on Quantum Mechanics").len(), 1, "no class");
        assert!(names("Support-vector networks").is_empty());

        assert!(catalog.book_work("Q55922708").unwrap().is_none(), "article");
        assert!(catalog.book_work("Q190192").unwrap().is_some(), "novel");
    }

    #[test]
    fn a_book_filter_names_every_class_it_excludes() {
        let filter = super::book_filter(Some("Q1"));
        assert!(filter.starts_with("haswbstatement:P50=Q1 -haswbstatement:P31=Q"));
        assert_eq!(filter.matches("P31=").count(), super::NOT_BOOKS.len());
    }

    /// TVmaze that knows a series only by its original title, and Wikidata whose item for it
    /// carries the German title and the TVmaze id (P8600).
    struct GermanSeries;

    impl Http for GermanSeries {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            use serde_json::json;
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            if url.ends_with("/search/shows") {
                return Ok(Some(json!([])));
            }
            if url.ends_with("/shows/67218") {
                return Ok(Some(json!({"id": 67218, "name": "Pokémon Concierge",
                    "premiered": "2023-12-28", "weight": 80, "rating": {"average": 7.9}})));
            }
            Ok(Some(match param("action").as_deref() {
                Some("wbsearchentities") => json!({"search": [{"id": "Q7"}]}),
                Some("query") => json!({"query": {"search": []}}),
                _ => json!({"entities": {"Q7": {
                    "labels": {"de": {"value": "Die Pokémon-Concierge"},
                        "en": {"value": "Pokémon Concierge"}},
                    "claims": {"P8600": [{"mainsnak": {"datavalue": {"value": "67218"}}}]}}}}),
            }))
        }
    }

    /// TestFlight feedback AE14KPNqvmJH0f5WP460hKs: the German title of a series finds it.
    #[test]
    fn discover_finds_series_by_their_german_title() {
        let found = Catalog::new(&GermanSeries, "de")
            .discover("Die Pokémon-Concierge", super::Kind::Series)
            .unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "Die Pokémon-Concierge");
        assert_eq!(found[0].tvmaze_id, Some(67218));
        assert_eq!(found[0].year, Some(2023));
    }

    /// TestFlight feedback AD-C-QHLDo2LM8NoC3AX5Vo: an animated short film without a director
    /// in Wikidata counts as a film.
    #[test]
    fn animated_short_films_are_films() {
        use serde_json::json;
        let of = |class: &str| json!({"claims": {"P31": [{"mainsnak": {"datavalue": {"value": {"id": class}}}}]}});
        assert!(super::is_film(&of("Q17517379")));
        assert!(super::is_film(&of("Q29168811")));
        assert!(!super::is_film(&of("Q5")));
    }

    /// Wikidata with an actor (Q5) who played in a film (Q10), a series with a TVmaze id (Q11)
    /// and one without (Q12), and directed a newer film (Q13); Q14 is an episode.
    struct Filmography;

    impl Http for Filmography {
        fn get_json(
            &self,
            _url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            use serde_json::json;
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            let class =
                |id: &str| json!({"P31": [{"mainsnak": {"datavalue": {"value": {"id": id}}}}]});
            let year = |y: &str| json!([{"mainsnak": {"datavalue": {"value": {"time": format!("+{y}-01-01T00:00:00Z")}}}}]);
            match param("action").as_deref() {
                Some("query") => {
                    let hits = match param("srsearch").as_deref() {
                        Some("haswbstatement:P161=Q5") => {
                            json!([{"title": "Q10"}, {"title": "Q11"}, {"title": "Q12"}, {"title": "Q14"}])
                        }
                        Some("haswbstatement:P57=Q5") => {
                            json!([{"title": "Q13"}, {"title": "Q10"}])
                        }
                        // An author's works: one book and one edition of it.
                        Some(s) if s.starts_with("haswbstatement:P50=Q5 ") => {
                            json!([{"title": "Q20"}, {"title": "Q21"}])
                        }
                        _ => json!([]),
                    };
                    Ok(Some(json!({"query": {"search": hits}})))
                }
                _ => {
                    let mut entities = serde_json::Map::new();
                    for id in param("ids").unwrap_or_default().split('|') {
                        let mut e = match id {
                            "Q5" => {
                                json!({"labels": {"de": {"value": "Ana Actor"}}, "claims": class("Q5")})
                            }
                            "Q10" => {
                                json!({"labels": {"de": {"value": "Film"}}, "claims": class("Q11424")})
                            }
                            "Q11" => {
                                json!({"labels": {"de": {"value": "Serie"}}, "claims": class("Q5398426")})
                            }
                            "Q12" => {
                                json!({"labels": {"de": {"value": "Ohne TVmaze"}}, "claims": class("Q5398426")})
                            }
                            "Q13" => {
                                json!({"labels": {"de": {"value": "Regie"}}, "claims": class("Q11424")})
                            }
                            "Q14" => {
                                json!({"labels": {"de": {"value": "Folge"}}, "claims": class("Q21191270")})
                            }
                            "Q20" => json!({
                                "labels": {"de": {"value": "Buch"}},
                                "claims": {"P50": [{"mainsnak": {"datavalue": {"value": {"id": "Q5"}}}}],
                                           "P648": [{"mainsnak": {"datavalue": {"value": "OL1W"}}}]},
                            }),
                            "Q21" => json!({
                                "labels": {"de": {"value": "Ausgabe"}},
                                "claims": {"P31": [{"mainsnak": {"datavalue": {"value": {"id": "Q3331189"}}}}],
                                           "P50": [{"mainsnak": {"datavalue": {"value": {"id": "Q5"}}}}]},
                            }),
                            _ => json!({"missing": ""}),
                        };
                        match id {
                            "Q10" => e["claims"]["P577"] = year("2001"),
                            "Q11" => {
                                e["claims"]["P580"] = year("2010");
                                e["claims"]["P8600"] =
                                    json!([{"mainsnak": {"datavalue": {"value": "77"}}}]);
                            }
                            "Q13" => e["claims"]["P577"] = year("2020"),
                            "Q20" => e["claims"]["P577"] = year("2015"),
                            _ => {}
                        }
                        entities.insert(id.to_owned(), e);
                    }
                    Ok(Some(json!({"entities": entities})))
                }
            }
        }
    }

    /// #90: one busy answer must not stop a whole match run; it is asked again like a 429.
    #[test]
    fn a_busy_answer_with_200_is_asked_again() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/w/api.php", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            for body in [
                r#"{"error":{"code":"cirrussearch-too-busy-error"}}"#,
                r#"{"query":{"search":[{"title":"Q1"}]}}"#,
                r#"{"error":{"code":"no-such-entity"}}"#,
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 4096]).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                     connection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let http = super::UreqHttp::default();
        let found = http.get_json(&url, &[]).unwrap().unwrap();
        assert_eq!(found["query"]["search"][0]["title"], "Q1");
        // What stays wrong is not asked again.
        let missing = http.get_json(&url, &[]).unwrap().unwrap();
        assert_eq!(missing["error"]["code"], "no-such-entity");
        served.join().unwrap();
        // Somebody may be waiting for the search: the pauses add up to 20 seconds at most.
        let waits = [0, 1, 2].map(|n| super::busy_wait(n, Some("120")).map(|w| w.as_secs()));
        assert_eq!(waits, [Some(10), Some(10), None]);
    }

    /// Wikidata that answers everything with HTTP 200 and this error.
    struct Trouble(&'static str);

    impl Http for Trouble {
        fn get_json(
            &self,
            _url: &str,
            _params: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, MetaError> {
            Ok(Some(
                serde_json::json!({"error": {"code": self.0, "info": "x"}}),
            ))
        }
    }

    /// #90: a short outage is not "nothing found"; what stays wrong is.
    #[test]
    fn trouble_answered_with_200_is_not_an_empty_answer() {
        for code in ["maxlag", "ratelimited", "internal_api_error_DBQueryError"] {
            let http = Trouble(code);
            let catalog = Catalog::new(&http, "de");
            let person = catalog.person_titles("Q5");
            assert!(matches!(person, Err(MetaError::Unavailable(_))), "{code}");
            let search = catalog.wd_candidates(&["Film".into()], "");
            assert!(matches!(search, Err(MetaError::Unavailable(_))), "{code}");
        }
        for code in ["no-such-entity", "cirrussearch-query-too-long"] {
            let http = Trouble(code);
            let catalog = Catalog::new(&http, "de");
            assert!(catalog.person_titles("Q5").unwrap().is_none(), "{code}");
            assert!(
                catalog
                    .wd_candidates(&["Film".into()], "")
                    .unwrap()
                    .is_empty()
            );
        }
    }

    /// TestFlight feedback ABcddT7BFrSbirVp6eVVtIs: a person's films and series, acted in or
    /// directed, and the books they wrote, newest first, each once; series only with a TVmaze id,
    /// an edition instead of the work left out.
    #[test]
    fn person_titles_lists_films_series_and_books_newest_first() {
        let (name, found) = Catalog::new(&Filmography, "de")
            .person_titles("Q5")
            .unwrap()
            .unwrap();
        assert_eq!(name, "Ana Actor");
        let got: Vec<(&str, Option<i32>, Option<i64>)> = found
            .iter()
            .map(|f| (f.name.as_str(), f.year, f.tvmaze_id))
            .collect();
        assert_eq!(
            got,
            [
                ("Regie", Some(2020), None),
                ("Buch", Some(2015), None),
                ("Serie", Some(2010), Some(77)),
                ("Film", Some(2001), None)
            ]
        );
        assert_eq!(found[1].kind, super::Kind::Book);
        assert_eq!(found[1].authors, ["Ana Actor"]);
        assert_eq!(found[1].extra.openlibrary_id.as_deref(), Some("OL1W"));
        assert_eq!(found[2].kind, super::Kind::Series);
        assert!(
            Catalog::new(&Filmography, "de")
                .person_titles("Q6")
                .unwrap()
                .is_none()
        );
    }

    /// Critics' and users' scores by source, the newest each; audience scores and other
    /// critics stay out (real claims of The Matrix, Q83495).
    #[test]
    fn review_scores_pick_one_per_source() {
        let score = |value: &str, by: &str, method: Option<&str>, time: &str| {
            let mut qualifiers = serde_json::json!({
                "P447": [{"datavalue": {"value": {"id": by}}}],
                "P585": [{"datavalue": {"value": {"time": time}}}],
            });
            if let Some(m) = method {
                qualifiers["P459"] = serde_json::json!([{"datavalue": {"value": {"id": m}}}]);
            }
            serde_json::json!({"rank": "normal", "qualifiers": qualifiers,
                "mainsnak": {"datavalue": {"value": value}}})
        };
        let e = serde_json::json!({"claims": {"P444": [
            score("7.8/10", "Q105584", Some("Q108403540"), "+2021-09-11T00:00:00Z"),
            score("3/4", "Q212173", None, "+1999-03-31T00:00:00Z"),
            score("73/100", "Q150248", Some("Q106515043"), "+2026-01-16T00:00:00Z"),
            score("88%", "Q105584", Some("Q108403393"), "+2020-01-01T00:00:00Z"),
            score("83%", "Q105584", Some("Q108403393"), "+2026-01-16T00:00:00Z"),
            score("8.7/10", "Q37312", Some("Q107218751"), "+2026-02-20T00:00:00Z"),
        ]}});
        let got: Vec<(&str, String)> = super::review_scores(&e)
            .into_iter()
            .map(|s| (s.source, s.value))
            .collect();
        assert_eq!(
            got,
            [
                ("rotten_tomatoes", "83%".to_owned()),
                ("metacritic", "73/100".to_owned()),
                ("imdb", "8.7/10".to_owned()),
            ]
        );
    }

    #[test]
    fn label_prefers_the_language_then_the_all_languages_label() {
        let memento = serde_json::json!({"labels": {
            "ar": {"value": "تذكار"}, "mul": {"value": "Memento"}}});
        let de = Catalog::new(&Offline, "de");
        assert_eq!(de.label(&memento).as_deref(), Some("Memento"));
        let local = serde_json::json!({"labels": {
            "de": {"value": "Der Pate"}, "mul": {"value": "The Godfather"}}});
        assert_eq!(de.label(&local).as_deref(), Some("Der Pate"));
        let only_other = serde_json::json!({"labels": {"ar": {"value": "صمت"}}});
        assert_eq!(
            de.label(&only_other).as_deref(),
            Some("صمت"),
            "last resort stays"
        );
    }

    #[test]
    fn backoff_grows_honours_retry_after_and_is_capped() {
        let secs = |a, h| backoff(a, h).as_secs();
        assert_eq!((secs(0, None), secs(4, None)), (2, 32));
        assert_eq!(secs(0, Some("30")), 30);
        assert_eq!(secs(3, Some("5")), 16, "never shorter than our own wait");
        assert_eq!(
            secs(0, Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            2,
            "date form ignored"
        );
        assert_eq!(secs(0, Some("900")), 120);
    }
}
