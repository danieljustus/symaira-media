//! Title facts for the title page (TestFlight feedback AHi1pFYaVGBzld1zsBqCc-U): genres, review
//! scores, cast with their roles, directors, book authors, studios, countries and the trailer, all
//! from the Wikidata item of the title (open source, so agents may see them; ADR 0006).
//!
//! ponytail: TMDB credits (`/movie/{id}/credits`, `/videos`) would fill the roles Wikidata often
//! lacks and add portraits for actors without a Commons image. They are display only, so they
//! must be stored per field with source `tmdb` and dropped for agent keys (like the overview in
//! `artwork.rs`); add them as a second pass in `title_facts::refresh` when the owner's key is set.
//!
//! The reception passage comes from the title's Wikipedia article (TestFlight feedback
//! AAvoZyzW1eUtS8MLUigxqK0): open text (CC BY-SA, so the page names and links the article), cached
//! with the facts, so it is there as soon as the page opens. No LLM summary: running models is a
//! non-goal of the product (`docs/02-produktbrief.md`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Catalog, Kind, MetaError, claim_vals, review_scores};

/// Most people listed: the page shows a row, not the whole credits.
const MAX_CAST: usize = 20;
const MAX_GENRES: usize = 6;
const MAX_NAMES: usize = 5;
/// The reception passage stays a blurb: whole paragraphs until about this many characters...
const RECEPTION_MIN: usize = 200;
/// ...and never more than this, cut after a sentence.
const RECEPTION_MAX: usize = 450;
/// Shape of the cached facts; facts cached in an older shape are fetched again once.
/// 2: people carry their Wikidata id, the reception passage.
/// 3: book authors with their Wikidata id.
/// 4: only trailers count as the trailer, not every YouTube video of the title.
pub const FACTS_VERSION: u32 = 4;
/// "Object of statement has role" values that mark a YouTube video as a trailer: trailer, teaser
/// trailer.
const TRAILER_ROLES: &[&str] = &["Q622550", "Q110996780"];
/// A YouTube video without a role counts as a trailer up to this length: Wikidata mostly lists
/// whole films (TestFlight feedback AAvFPyM6zPIlbqu-Z_bUFQY: a 82-minute documentary showed as
/// the trailer), trailers run one to three minutes.
const TRAILER_MAX_SECS: f64 = 300.0;

/// What the title page shows besides the overview. Empty lists mean "not known".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub genres: Vec<String>,
    pub scores: Vec<StoredScore>,
    pub cast: Vec<CastMember>,
    pub directors: Vec<String>,
    /// The directors with their Wikidata id, for the person page; `directors` keeps the names
    /// for the information block and older apps.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub directed_by: Vec<CastMember>,
    /// Books only: the authors (P50) with their Wikidata id, for the person page.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub written_by: Vec<CastMember>,
    pub studios: Vec<String>,
    pub countries: Vec<String>,
    pub trailer: Option<Trailer>,
    /// How critics received the title, from its Wikipedia article.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reception: Option<Reception>,
    /// [`FACTS_VERSION`] when fetched; 0 for facts cached before it existed.
    pub version: u32,
}

/// A few sentences on how critics received a title, with the article they come from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reception {
    pub text: String,
    /// The Wikipedia article (CC BY-SA asks to name and link it).
    pub url: String,
    /// The wiki's language: the server language's, else English.
    pub language: String,
}

/// A review score as it was stored: same fields as [`super::Score`], owned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredScore {
    pub source: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CastMember {
    pub name: String,
    /// The character, when Wikidata says which one (qualifier P453 or P4633).
    pub role: Option<String>,
    /// Server path of the portrait (`/api/v1/people/{qid}/photo`); only for actors with an image.
    pub photo: Option<String>,
    /// The person's Wikidata id: the app opens their titles with it (TestFlight feedback
    /// ABcddT7BFrSbirVp6eVVtIs). Facts cached before it existed have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trailer {
    pub youtube_id: String,
    pub url: String,
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        Self {
            version: 0,
            ..self.clone()
        } == Self::default()
    }

    /// Cached in an older shape (people without their Wikidata id, no reception): fetch again.
    pub fn outdated(&self) -> bool {
        self.version < FACTS_VERSION
    }

    /// Agents get no images (ADR 0006: the agent contract carries no artwork).
    pub fn for_agent(&mut self) {
        self.cast.iter_mut().for_each(|c| c.photo = None);
        self.directed_by.iter_mut().for_each(|c| c.photo = None);
        self.written_by.iter_mut().for_each(|c| c.photo = None);
    }
}

/// Facts plus the Commons image file of each actor that has one, `(qid, file name)`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    pub facts: Facts,
    pub photos: Vec<(String, String)>,
}

pub fn photo_path(qid: &str) -> String {
    format!("/api/v1/people/{qid}/photo")
}

fn item_id(value: &Value) -> Option<&str> {
    value["id"].as_str()
}

/// The ids of the items a property points to, best rank first, deprecated ones left out.
fn item_ids(e: &Value, property: &str) -> Vec<String> {
    ranked(e, property)
        .into_iter()
        .filter_map(|c| item_id(&c["mainsnak"]["datavalue"]["value"]).map(str::to_owned))
        .collect()
}

/// Statements of a property without the deprecated ones, preferred rank first (stable).
fn ranked<'a>(e: &'a Value, property: &str) -> Vec<&'a Value> {
    let mut claims: Vec<&Value> = e["claims"][property]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["rank"].as_str() != Some("deprecated"))
        .collect();
    claims.sort_by_key(|c| c["rank"].as_str() != Some("preferred"));
    claims
}

/// The trailer among a title's YouTube videos (P1651): one marked as trailer or teaser (P3831),
/// else a short one without a role. Whole films, clips and excerpts are no trailer.
fn trailer(e: &Value) -> Option<Trailer> {
    let videos: Vec<(&str, &Value)> = ranked(e, "P1651")
        .into_iter()
        .filter_map(|c| {
            Some((
                c["mainsnak"]["datavalue"]["value"].as_str()?,
                &c["qualifiers"],
            ))
        })
        .filter(|(id, _)| youtube_id(id))
        .collect();
    let roles = |q: &Value| -> Vec<String> {
        q["P3831"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| item_id(&r["datavalue"]["value"]).map(str::to_owned))
            .collect()
    };
    let marked = videos
        .iter()
        .find(|(_, q)| roles(q).iter().any(|r| TRAILER_ROLES.contains(&r.as_str())));
    let short = || {
        videos
            .iter()
            .find(|(_, q)| roles(q).is_empty() && seconds(q).is_some_and(|s| s <= TRAILER_MAX_SECS))
    };
    marked.or_else(short).map(|(id, _)| Trailer {
        youtube_id: (*id).to_owned(),
        url: format!("https://www.youtube.com/watch?v={id}"),
    })
}

/// The duration qualifier (P2047) in seconds; `None` without one or in an unknown unit.
fn seconds(qualifiers: &Value) -> Option<f64> {
    let value = &qualifiers["P2047"].as_array()?.first()?["datavalue"]["value"];
    let amount: f64 = value["amount"]
        .as_str()?
        .trim_start_matches('+')
        .parse()
        .ok()?;
    match value["unit"].as_str()?.rsplit('/').next()? {
        "Q11574" => Some(amount),
        "Q7727" => Some(amount * 60.0),
        _ => None,
    }
}

/// A YouTube video id is 11 characters of letters, digits, `-` and `_`.
fn youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Wikidata names genres like their class ("drama film"); the page shows "drama".
fn genre_name(label: &str) -> String {
    let lower = label.to_lowercase();
    match lower.strip_suffix(" film") {
        Some(rest) if rest.chars().count() >= 3 => label[..rest.len()].to_owned(),
        _ => label.to_owned(),
    }
}

fn push_unique(into: &mut Vec<String>, value: String, max: usize) {
    if into.len() < max && !into.contains(&value) {
        into.push(value);
    }
}

/// The server path of a person's portrait, with the Commons file it comes from; none without an
/// image (P18).
fn portrait(
    id: &str,
    people: &HashMap<String, Value>,
    photos: &mut Vec<(String, String)>,
) -> Option<String> {
    let file = people.get(id).and_then(|p| {
        claim_vals(p, "P18")
            .iter()
            .find_map(|v| v.as_str().map(str::to_owned))
    })?;
    photos.push((id.to_owned(), file));
    Some(photo_path(id))
}

/// A heading of an article's plain text (`exsectionformat=wiki`): its level and lowercased name.
fn wiki_heading(line: &str) -> Option<(usize, String)> {
    let t = line.trim();
    let level = t.bytes().take_while(|b| *b == b'=').count();
    (level >= 2 && t.len() > 2 * level && t.ends_with(&"=".repeat(level)))
        .then(|| (level, t[level..t.len() - level].trim().to_lowercase()))
}

/// The reception passage of an article's plain text: the section on the critics ("Kritiken",
/// "Critical response"), else the reception section ("Rezeption", "Reception"), its first
/// paragraphs (subsections included) up to [`RECEPTION_MIN`] characters, cut after a sentence at
/// [`RECEPTION_MAX`]. Lines that end in a colon introduce a quote the plain text leaves out.
///
/// ponytail: headings are matched in German and English only; articles in other server languages
/// fall back to the English wiki. Add the language's words here when a server needs them.
pub(crate) fn reception_passage(extract: &str) -> Option<String> {
    let lines: Vec<&str> = extract.lines().collect();
    let find = |words: &[&str]| {
        lines.iter().position(|l| {
            wiki_heading(l).is_some_and(|(_, name)| words.iter().any(|w| name.contains(w)))
        })
    };
    let start =
        find(&["kritik", "critical", "critics"]).or_else(|| find(&["rezeption", "reception"]))?;
    let (level, _) = wiki_heading(lines[start])?;
    let mut paragraphs: Vec<&str> = Vec::new();
    let mut length = 0;
    for line in &lines[start + 1..] {
        if let Some((sub, _)) = wiki_heading(line) {
            if sub <= level {
                break;
            }
            continue;
        }
        let paragraph = line.trim();
        if paragraph.is_empty() || paragraph.ends_with(':') {
            continue;
        }
        paragraphs.push(paragraph);
        length += paragraph.chars().count();
        if length >= RECEPTION_MIN {
            break;
        }
    }
    let text = paragraphs.join(" ");
    (!text.is_empty()).then(|| shorten(&text, RECEPTION_MAX))
}

/// At most `max` characters, cut after the last sentence that fits (or at a word with "…").
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut = text.char_indices().nth(max).map_or(text.len(), |(i, _)| i);
    let head = &text[..cut];
    let chars: Vec<(usize, char)> = head.char_indices().collect();
    let sentence_end = chars.iter().enumerate().rev().find_map(|(n, &(i, c))| {
        if !matches!(c, '.' | '!' | '?') {
            return None;
        }
        // The end of a quote belongs to the sentence: „…“. or "…" stay whole.
        let mut end = n + 1;
        while chars
            .get(end)
            .is_some_and(|(_, q)| matches!(q, '“' | '”' | '"' | '«' | '»' | '’' | ')'))
        {
            end += 1;
        }
        let next = chars.get(end).map(|(_, c)| *c);
        (next.is_none_or(char::is_whitespace) && i >= max / 3)
            .then(|| chars.get(end).map_or(head.len(), |(j, _)| *j))
    });
    match sentence_end {
        Some(end) => close_quote(head[..end].trim_end()),
        None => {
            let word = head.rfind(char::is_whitespace).unwrap_or(head.len());
            close_quote(&format!("{}…", head[..word].trim_end()))
        }
    }
}

/// A cut inside a quote closes it and marks the gap: „… einschreibt. […]“.
fn close_quote(text: &str) -> String {
    let count = |c: char| text.chars().filter(|x| *x == c).count();
    let close = if text.contains('„') {
        (count('„') > count('“')).then_some('“')
    } else if count('“') > count('”') {
        Some('”')
    } else {
        (count('"') % 2 == 1).then_some('"')
    };
    match close {
        Some(q) => format!("{text} […]{q}"),
        None => text.to_owned(),
    }
}

impl Catalog<'_> {
    /// Labels (and, for actors, claims) of items in as few calls as possible: batches of 50,
    /// answers restricted to the server language, the all-languages label and English. A batch
    /// that is too large is halved; one item that still is too large is left out.
    pub(super) fn lite_entities(
        &self,
        ids: &[String],
        props: &str,
    ) -> Result<HashMap<String, Value>, MetaError> {
        let mut sorted: Vec<String> = ids.to_vec();
        sorted.sort();
        sorted.dedup();
        let mut out = HashMap::new();
        for batch in sorted.chunks(50) {
            self.lite_batch(batch, props, &mut out)?;
        }
        Ok(out)
    }

    fn lite_batch(
        &self,
        batch: &[String],
        props: &str,
        out: &mut HashMap<String, Value>,
    ) -> Result<(), MetaError> {
        let body = match self.wd(&[
            ("action", "wbgetentities".into()),
            ("ids", batch.join("|")),
            ("props", props.into()),
            ("languages", format!("{}|mul|en", self.language)),
        ]) {
            Ok(body) => body,
            Err(MetaError::TooLarge) if batch.len() > 1 => {
                let (a, b) = batch.split_at(batch.len() / 2);
                self.lite_batch(a, props, out)?;
                return self.lite_batch(b, props, out);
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

    /// The facts of a film, series or book by its Wikidata id: the item, then one call for the
    /// labels of genres, crew, studios, countries and characters, one for the cast (labels and
    /// image). `Ok(None)` when Wikidata has no such item. Books get their genres and authors.
    pub fn title_facts(&self, qid: &str, kind: Kind) -> Result<Option<Fetched>, MetaError> {
        let entities = self.entities(&[qid.to_owned()])?;
        let Some(e) = entities.get(qid).filter(|e| e.get("missing").is_none()) else {
            return Ok(None);
        };
        let book = kind == Kind::Book;
        let cast_claims: Vec<&Value> = if book { Vec::new() } else { ranked(e, "P161") };
        let mut actors: Vec<String> = cast_claims
            .iter()
            .filter_map(|c| item_id(&c["mainsnak"]["datavalue"]["value"]))
            .take(MAX_CAST * 2)
            .map(str::to_owned)
            .collect();
        // Directors and book authors get their portrait too; their labels also come with the
        // other items.
        actors.extend(
            item_ids(e, if book { "P50" } else { "P57" })
                .into_iter()
                .take(MAX_NAMES),
        );
        let mut others: Vec<String> = item_ids(e, "P136");
        if book {
            others.extend(item_ids(e, "P50"));
        } else {
            for p in ["P57", "P272", "P495"] {
                others.extend(item_ids(e, p));
            }
            for c in &cast_claims {
                others.extend(
                    c["qualifiers"]["P453"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|q| item_id(&q["datavalue"]["value"]).map(str::to_owned)),
                );
            }
        }
        let labelled = if others.is_empty() {
            HashMap::new()
        } else {
            self.lite_entities(&others, "labels")?
        };
        let people = if actors.is_empty() {
            HashMap::new()
        } else {
            self.lite_entities(&actors, "labels|claims")?
        };
        let mut fetched = self.facts_from(e, &labelled, &people, book);
        fetched.facts.reception = self.reception(e);
        fetched.facts.version = FACTS_VERSION;
        Ok(Some(fetched))
    }

    /// The reception passage of the title's Wikipedia article in the server language, else in
    /// English. A wiki that cannot be reached leaves the page without it; it is no error.
    fn reception(&self, e: &Value) -> Option<Reception> {
        let mut languages = vec![self.language.as_str()];
        if self.language != "en" {
            languages.push("en");
        }
        for language in languages {
            let Some(title) = e["sitelinks"][format!("{language}wiki")]["title"].as_str() else {
                continue;
            };
            let body = match self.http.get_json(
                &format!("https://{language}.wikipedia.org/w/api.php"),
                &[
                    ("action", "query".into()),
                    ("prop", "extracts|info".into()),
                    ("inprop", "url".into()),
                    ("explaintext", "1".into()),
                    ("exsectionformat", "wiki".into()),
                    ("redirects", "1".into()),
                    ("titles", title.to_owned()),
                    ("format", "json".into()),
                    ("formatversion", "2".into()),
                ],
            ) {
                Ok(Some(body)) => body,
                Ok(None) => continue,
                Err(err) => {
                    let _ = symaira_core_log::default_logger()
                        .warn(format!("wikipedia {language}: {title}: {err}"));
                    return None;
                }
            };
            let page = &body["query"]["pages"][0];
            if let (Some(extract), Some(url)) = (page["extract"].as_str(), page["fullurl"].as_str())
                && let Some(text) = reception_passage(extract)
            {
                return Some(Reception {
                    text,
                    url: url.to_owned(),
                    language: language.to_owned(),
                });
            }
        }
        None
    }

    /// The pure part of [`Self::title_facts`]: `labelled` holds the items of genres, crew,
    /// studios, countries and characters, `people` the actors with their claims.
    pub(super) fn facts_from(
        &self,
        e: &Value,
        labelled: &HashMap<String, Value>,
        people: &HashMap<String, Value>,
        book: bool,
    ) -> Fetched {
        let names = |property: &str, max: usize| -> Vec<String> {
            let mut out = Vec::new();
            for id in item_ids(e, property) {
                if let Some(name) = labelled.get(&id).and_then(|l| self.label(l)) {
                    push_unique(&mut out, name, max);
                }
            }
            out
        };
        let mut genres = Vec::new();
        for id in item_ids(e, "P136") {
            if let Some(name) = labelled.get(&id).and_then(|l| self.label(l)) {
                push_unique(&mut genres, genre_name(&name), MAX_GENRES);
            }
        }
        if book {
            let mut photos = Vec::new();
            let mut written_by: Vec<CastMember> = Vec::new();
            for id in item_ids(e, "P50") {
                if written_by.len() >= MAX_NAMES {
                    break;
                }
                let Some(name) = labelled.get(&id).and_then(|l| self.label(l)) else {
                    continue;
                };
                if written_by.iter().any(|w| w.name == name) {
                    continue;
                }
                let photo = portrait(&id, people, &mut photos);
                written_by.push(CastMember {
                    name,
                    role: None,
                    photo,
                    qid: Some(id),
                });
            }
            return Fetched {
                facts: Facts {
                    genres,
                    written_by,
                    ..Facts::default()
                },
                photos,
            };
        }
        let mut cast: Vec<CastMember> = Vec::new();
        let mut photos = Vec::new();
        for claim in ranked(e, "P161") {
            if cast.len() >= MAX_CAST {
                break;
            }
            let Some(id) = item_id(&claim["mainsnak"]["datavalue"]["value"]) else {
                continue;
            };
            let Some(person) = people.get(id) else {
                continue;
            };
            let Some(name) = self.label(person) else {
                continue;
            };
            if cast.iter().any(|c| c.name == name) {
                continue;
            }
            // The character: an item (P453) in the server language, else the written name (P4633).
            let role = claim["qualifiers"]["P453"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|q| item_id(&q["datavalue"]["value"]))
                .find_map(|c| labelled.get(c).and_then(|l| self.label(l)))
                .or_else(|| {
                    claim["qualifiers"]["P4633"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find_map(|q| q["datavalue"]["value"].as_str().map(str::to_owned))
                })
                .filter(|r| !r.trim().is_empty());
            let photo = portrait(id, people, &mut photos);
            cast.push(CastMember {
                name,
                role,
                photo,
                qid: Some(id.to_owned()),
            });
        }
        let mut directed_by: Vec<CastMember> = Vec::new();
        for id in item_ids(e, "P57") {
            let Some(name) = labelled.get(&id).and_then(|l| self.label(l)) else {
                continue;
            };
            if directed_by.len() >= MAX_NAMES || directed_by.iter().any(|d| d.name == name) {
                continue;
            }
            let photo = portrait(&id, people, &mut photos);
            directed_by.push(CastMember {
                name,
                role: None,
                photo,
                qid: Some(id),
            });
        }
        let trailer = trailer(e);
        Fetched {
            facts: Facts {
                genres,
                scores: review_scores(e)
                    .into_iter()
                    .map(|s| StoredScore {
                        source: s.source.to_owned(),
                        value: s.value,
                    })
                    .collect(),
                cast,
                directors: names("P57", MAX_NAMES),
                directed_by,
                studios: names("P272", MAX_NAMES),
                countries: names("P495", MAX_NAMES),
                trailer,
                ..Facts::default()
            },
            photos,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::metadata::Offline;

    fn item(id: &str) -> Value {
        json!({"mainsnak": {"datavalue": {"value": {"id": id}}}, "rank": "normal"})
    }

    /// Qualifier "object of statement has role" (P3831).
    fn role(id: &str) -> Value {
        json!({"datavalue": {"value": {"id": id}}})
    }

    /// Qualifier "duration" (P2047) in seconds.
    fn seconds(secs: u32) -> Value {
        json!({"datavalue": {"value": {"amount": format!("+{secs}"),
            "unit": "http://www.wikidata.org/entity/Q11574"}}})
    }

    fn named(label: &str) -> Value {
        json!({"labels": {"de": {"value": label}}})
    }

    /// Shape of Wikidata's answer for a film: genres, cast in order with character roles (one
    /// as item P453, one as text P4633, one without), director, studios, country, trailer.
    fn film() -> Value {
        let cast = |actor: &str, qualifiers: Value| {
            let mut c = item(actor);
            c["qualifiers"] = qualifiers;
            c
        };
        json!({"claims": {
            "P136": [item("Q130232"), item("Q471839"), item("Q130232")],
            "P161": [
                cast("Q1", json!({"P453": [{"datavalue": {"value": {"id": "Q10"}}}]})),
                cast("Q2", json!({"P4633": [{"datavalue": {"value": "Kaneda"}}]})),
                cast("Q3", json!({})),
                cast("Q4", json!({})),
                {"mainsnak": {"snaktype": "somevalue"}, "rank": "normal"},
            ],
            "P57": [item("Q20")],
            "P272": [item("Q30"), item("Q31")],
            "P495": [item("Q183"), item("Q145")],
            "P1651": [
                {"rank": "deprecated", "mainsnak": {"datavalue": {"value": "AAAAAAAAAAA"}},
                    "qualifiers": {"P3831": [role("Q622550")]}},
                {"rank": "normal", "mainsnak": {"datavalue": {"value": "not a video id"}},
                    "qualifiers": {"P3831": [role("Q622550")]}},
                {"rank": "normal", "mainsnak": {"datavalue": {"value": "FullFilm001"}},
                    "qualifiers": {"P2047": [seconds(6154)]}},
                {"rank": "normal", "mainsnak": {"datavalue": {"value": "AClipClip01"}},
                    "qualifiers": {"P3831": [role("Q128696755")], "P2047": [seconds(120)]}},
                {"rank": "normal", "mainsnak": {"datavalue": {"value": "KDiNiQQaUnU"}},
                    "qualifiers": {"P3831": [role("Q622550")], "P2047": [seconds(161)]}},
            ],
            "P444": [{"rank": "normal",
                "qualifiers": {
                    "P447": [{"datavalue": {"value": {"id": "Q105584"}}}],
                    "P459": [{"datavalue": {"value": {"id": "Q108403393"}}}],
                    "P585": [{"datavalue": {"value": {"time": "+2026-01-16T00:00:00Z"}}}],
                },
                "mainsnak": {"datavalue": {"value": "76%"}}}],
        }})
    }

    /// Shape of Wikidata's answer for a book: a genre and two authors, one of them twice.
    fn book() -> Value {
        json!({"claims": {
            "P136": [item("Q130232")],
            "P50": [item("Q40"), item("Q41"), item("Q40")],
        }})
    }

    /// The two authors of [`book()`], the first with a Commons portrait.
    fn authors() -> HashMap<String, Value> {
        let mut with_image = named("Franz Kafka");
        with_image["claims"] = json!({"P18": [
            {"mainsnak": {"datavalue": {"value": "Franz Kafka 1923.jpg"}}, "rank": "normal"}]});
        [("Q40", with_image), ("Q41", named("Max Brod"))]
            .into_iter()
            .map(|(id, e)| (id.to_owned(), e))
            .collect()
    }

    fn labelled() -> HashMap<String, Value> {
        [
            ("Q130232", "drama film"),
            ("Q471839", "Science-Fiction"),
            ("Q10", "Capa"),
            ("Q20", "Danny Boyle"),
            ("Q30", "DNA Films"),
            ("Q31", "UK Film Council"),
            ("Q183", "Deutschland"),
            ("Q145", "Vereinigtes Königreich"),
            ("Q40", "Franz Kafka"),
            ("Q41", "Max Brod"),
        ]
        .into_iter()
        .map(|(id, l)| (id.to_owned(), named(l)))
        .collect()
    }

    fn people() -> HashMap<String, Value> {
        let mut with_image = named("Cillian Murphy");
        with_image["claims"] = json!({"P18": [
            {"mainsnak": {"datavalue": {"value": "Cillian Murphy 2014.jpg"}}, "rank": "normal"}]});
        [
            ("Q1", with_image),
            ("Q2", named("Chris Evans")),
            ("Q3", json!({"labels": {}})),
            ("Q4", named("Rose Byrne")),
        ]
        .into_iter()
        .map(|(id, e)| (id.to_owned(), e))
        .collect()
    }

    #[test]
    fn facts_are_read_in_the_listed_order_with_roles_and_photos() {
        let got = Catalog::new(&Offline, "de").facts_from(&film(), &labelled(), &people(), false);
        let f = &got.facts;
        assert_eq!(
            f.genres,
            ["drama", "Science-Fiction"],
            "class suffix trimmed"
        );
        let cast: Vec<(&str, Option<&str>, Option<&str>)> = f
            .cast
            .iter()
            .map(|c| (c.name.as_str(), c.role.as_deref(), c.photo.as_deref()))
            .collect();
        assert_eq!(
            cast,
            [
                (
                    "Cillian Murphy",
                    Some("Capa"),
                    Some("/api/v1/people/Q1/photo")
                ),
                ("Chris Evans", Some("Kaneda"), None),
                ("Rose Byrne", None, None),
            ],
            "unlabelled and unknown-value actors are left out"
        );
        assert_eq!(
            got.photos,
            [("Q1".to_owned(), "Cillian Murphy 2014.jpg".to_owned())]
        );
        assert_eq!(f.directors, ["Danny Boyle"]);
        assert_eq!(f.studios, ["DNA Films", "UK Film Council"]);
        assert_eq!(f.countries, ["Deutschland", "Vereinigtes Königreich"]);
        assert_eq!(
            f.trailer,
            Some(Trailer {
                youtube_id: "KDiNiQQaUnU".into(),
                url: "https://www.youtube.com/watch?v=KDiNiQQaUnU".into()
            }),
            "deprecated and malformed ids, whole films and clips are skipped"
        );
        assert_eq!(
            f.scores,
            [StoredScore {
                source: "rotten_tomatoes".into(),
                value: "76%".into()
            }]
        );
    }

    /// TestFlight feedback AAvFPyM6zPIlbqu-Z_bUFQY: the only YouTube video of a film was an
    /// 82-minute documentary and showed as its trailer. Without a role only a short video counts.
    #[test]
    fn only_short_videos_without_a_role_count_as_trailer() {
        let film = |videos: Value| json!({"claims": {"P1651": videos}});
        let video = |id: &str, qualifiers: Value| json!({"rank": "normal", "mainsnak": {"datavalue": {"value": id}}, "qualifiers": qualifiers});
        let documentary = video("nnM3ruIubWo", json!({"P2047": [seconds(4909)]}));
        let unknown_length = video("NoLength001", json!({}));
        let short = video("ShortVid001", json!({"P2047": [seconds(150)]}));
        assert_eq!(
            trailer(&film(json!([documentary.clone(), unknown_length]))),
            None
        );
        assert_eq!(
            trailer(&film(json!([documentary, short]))).map(|t| t.youtube_id),
            Some("ShortVid001".to_owned())
        );
        let minutes = video(
            "TwoMinutes1",
            json!({"P2047": [{"datavalue": {"value": {"amount": "+2",
                "unit": "http://www.wikidata.org/entity/Q7727"}}}]}),
        );
        assert!(trailer(&film(json!([minutes]))).is_some());
    }

    #[test]
    fn books_carry_their_authors_and_agents_lose_the_portraits() {
        let got = Catalog::new(&Offline, "de").facts_from(&book(), &labelled(), &authors(), true);
        let f = &got.facts;
        assert_eq!(f.genres, ["drama"]);
        assert!(f.cast.is_empty() && f.trailer.is_none() && f.directed_by.is_empty());
        let written: Vec<(&str, Option<&str>, Option<&str>)> = f
            .written_by
            .iter()
            .map(|w| (w.name.as_str(), w.qid.as_deref(), w.photo.as_deref()))
            .collect();
        assert_eq!(
            written,
            [
                ("Franz Kafka", Some("Q40"), Some("/api/v1/people/Q40/photo")),
                ("Max Brod", Some("Q41"), None),
            ],
            "the same author twice is listed once"
        );
        assert_eq!(
            got.photos,
            [("Q40".to_owned(), "Franz Kafka 1923.jpg".to_owned())]
        );
        let mut f = Catalog::new(&Offline, "de")
            .facts_from(&film(), &labelled(), &people(), false)
            .facts;
        f.for_agent();
        assert!(f.cast.iter().all(|c| c.photo.is_none()));
        assert_eq!(f.cast.len(), 3, "names stay");
        let mut book = got.facts;
        book.for_agent();
        assert!(book.written_by.iter().all(|w| w.photo.is_none()));
    }

    /// A book's authors come with their labels and portraits in one call of their own.
    #[test]
    fn title_facts_ask_wikidata_for_the_authors_of_a_book() {
        struct Wikidata;
        impl crate::metadata::Http for Wikidata {
            fn get_json(
                &self,
                _: &str,
                params: &[(&str, String)],
            ) -> Result<Option<Value>, MetaError> {
                let param = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                let mut entities = serde_json::Map::new();
                for id in param("ids").split('|') {
                    let e = match id {
                        "Q123" => book(),
                        "Q130232" => named("drama film"),
                        other => authors().remove(other).unwrap_or(json!({"missing": ""})),
                    };
                    entities.insert(id.to_owned(), e);
                }
                Ok(Some(json!({"entities": entities})))
            }
        }
        let got = Catalog::new(&Wikidata, "de")
            .title_facts("Q123", Kind::Book)
            .unwrap()
            .unwrap();
        assert_eq!(got.facts.written_by.len(), 2);
        assert!(got.facts.cast.is_empty());
        assert_eq!(got.photos.len(), 1);
        assert_eq!(got.facts.version, FACTS_VERSION);
    }

    #[test]
    fn the_cast_is_capped_and_an_empty_item_has_no_facts() {
        let mut e = json!({"claims": {"P161": []}});
        let mut people = HashMap::new();
        for n in 0..30 {
            e["claims"]["P161"]
                .as_array_mut()
                .unwrap()
                .push(item(&format!("Q{}", 100 + n)));
            people.insert(format!("Q{}", 100 + n), named(&format!("Actor {n}")));
        }
        let got = Catalog::new(&Offline, "de").facts_from(&e, &HashMap::new(), &people, false);
        assert_eq!(got.facts.cast.len(), MAX_CAST);
        assert_eq!(got.facts.cast[0].name, "Actor 0");
        let none = Catalog::new(&Offline, "de").facts_from(
            &json!({}),
            &HashMap::new(),
            &HashMap::new(),
            false,
        );
        assert!(none.facts.is_empty());
    }

    #[test]
    fn genre_names_lose_the_film_suffix_only_when_something_is_left() {
        assert_eq!(genre_name("science fiction film"), "science fiction");
        assert_eq!(genre_name("Drama film"), "Drama");
        assert_eq!(genre_name("film"), "film");
        assert_eq!(genre_name("Komödie"), "Komödie");
    }

    /// Answers `wbgetentities` like Wikidata: the film itself, then labels, then actors.
    #[test]
    fn title_facts_makes_three_calls_for_a_film() {
        struct Wikidata(std::sync::Mutex<Vec<(String, String)>>);
        impl crate::metadata::Http for Wikidata {
            fn get_json(
                &self,
                _: &str,
                params: &[(&str, String)],
            ) -> Result<Option<Value>, MetaError> {
                let param = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                self.0.lock().unwrap().push((param("ids"), param("props")));
                let mut entities = serde_json::Map::new();
                for id in param("ids").split('|') {
                    let e = match id {
                        "Q478212" => film(),
                        "Q1" | "Q2" | "Q3" | "Q4" => people()[id].clone(),
                        other => labelled().remove(other).unwrap_or(json!({"missing": ""})),
                    };
                    entities.insert(id.to_owned(), e);
                }
                Ok(Some(json!({"entities": entities})))
            }
        }
        let http = Wikidata(Default::default());
        let got = Catalog::new(&http, "de")
            .title_facts("Q478212", Kind::Movie)
            .unwrap()
            .unwrap();
        assert_eq!(got.facts.cast.len(), 3);
        assert_eq!(got.facts.studios.len(), 2);
        let calls = http.0.lock().unwrap().clone();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[1].1, "labels");
        assert_eq!(
            calls[2],
            // The cast and the director (Q20), for their portraits.
            ("Q1|Q2|Q20|Q3|Q4".to_owned(), "labels|claims".to_owned())
        );
        assert!(
            Catalog::new(&Offline, "de")
                .title_facts("Q1", Kind::Movie)
                .is_err(),
            "offline is an error the caller turns into no facts"
        );
    }

    /// TestFlight feedback AAvoZyzW1eUtS8MLUigxqK0: the critics' section wins over the general
    /// reception section, subsections count, quote intros are left out, the blurb ends after a
    /// sentence.
    #[test]
    fn the_reception_passage_is_the_start_of_the_critics_section() {
        let article = "Intro.\n\n\n== Handlung ==\nEine Crew fliegt zur Sonne.\n\n\n\
            == Rezeption ==\nDer Film lief gut an den Kassen.\n\n\n\
            === Kritiken ===\n\n\
            Die Kritik nahm den Film überwiegend freundlich auf.\n\
            Ein Kritiker schrieb:\n\n\
            Andere lobten die Bilder und fanden das Ende schwach.\n\n\n\
            == Auszeichnungen ==\nEin Preis.";
        assert_eq!(
            reception_passage(article).as_deref(),
            Some(
                "Die Kritik nahm den Film überwiegend freundlich auf. \
                 Andere lobten die Bilder und fanden das Ende schwach."
            )
        );
        // Without a critics' section the reception section, its subsections included.
        let english =
            "== Reception ==\n\n\n=== Box office ===\nIt made money.\n\n\n== See also ==\nMore.";
        assert_eq!(
            reception_passage(english).as_deref(),
            Some("It made money.")
        );
        assert_eq!(reception_passage("== Plot ==\nNo reception here."), None);
        assert_eq!(reception_passage("== Reception ==\n\n== See also =="), None);
    }

    #[test]
    fn a_long_passage_is_cut_after_a_sentence_or_a_word() {
        let sentence = "Die Kritiker lobten den Film sehr. ";
        let long = sentence.repeat(20);
        let cut = shorten(long.trim(), RECEPTION_MAX);
        assert!(
            cut.chars().count() <= RECEPTION_MAX && cut.ends_with("sehr."),
            "{cut}"
        );
        // A closing quote stays with its sentence.
        let quoted = format!(
            "{}Er schrieb: „Großartig.“ {}",
            "a ".repeat(200),
            "b ".repeat(100)
        );
        let cut = shorten(&quoted, RECEPTION_MAX);
        assert!(cut.ends_with("„Großartig.“"), "{cut}");
        // No sentence end that fits: cut at a word.
        let words = "wort ".repeat(200);
        let cut = shorten(words.trim(), RECEPTION_MAX);
        assert!(
            cut.ends_with("wort…") && cut.chars().count() <= RECEPTION_MAX + 1,
            "{cut}"
        );
        assert_eq!(shorten("Kurz.", RECEPTION_MAX), "Kurz.");
        // A cut inside a quote closes it.
        let open = format!("Er urteilt: „{}", "Das ist gut. ".repeat(50));
        let cut = shorten(&open, RECEPTION_MAX);
        assert!(cut.ends_with("gut. […]“"), "{cut}");
        let english = format!("He wrote: \"{}", "It is good. ".repeat(50));
        assert!(shorten(&english, RECEPTION_MAX).ends_with("good. […]\""));
    }

    /// The reception comes from the server language's wiki, else the English one; a wiki that
    /// cannot be reached leaves the facts without it.
    #[test]
    fn title_facts_read_the_reception_from_wikipedia() {
        struct Sources(std::sync::Mutex<Vec<String>>, bool);
        impl crate::metadata::Http for Sources {
            fn get_json(
                &self,
                url: &str,
                params: &[(&str, String)],
            ) -> Result<Option<Value>, MetaError> {
                let param = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                if url.contains("wikipedia") {
                    self.0
                        .lock()
                        .unwrap()
                        .push(format!("{url} {}", param("titles")));
                    if !self.1 {
                        return Err(MetaError::Unavailable("down".into()));
                    }
                    let extract = if url.starts_with("https://de.") {
                        "== Handlung ==\nNichts zu Kritiken."
                    } else {
                        "== Reception ==\n=== Critical response ===\nCritics liked it."
                    };
                    return Ok(Some(json!({"query": {"pages": [{
                        "extract": extract,
                        "fullurl": format!("{}/wiki/X", url.trim_end_matches("/w/api.php")),
                    }]}})));
                }
                let mut film = film();
                film["sitelinks"] = json!({
                    "dewiki": {"title": "Sunshine (2007)"},
                    "enwiki": {"title": "Sunshine (2007 film)"},
                });
                let mut entities = serde_json::Map::new();
                for id in param("ids").split('|') {
                    let e = match id {
                        "Q478212" => film.clone(),
                        "Q1" | "Q2" | "Q3" | "Q4" => people()[id].clone(),
                        other => labelled().remove(other).unwrap_or(json!({"missing": ""})),
                    };
                    entities.insert(id.to_owned(), e);
                }
                Ok(Some(json!({"entities": entities})))
            }
        }
        let http = Sources(Default::default(), true);
        let got = Catalog::new(&http, "de")
            .title_facts("Q478212", Kind::Movie)
            .unwrap()
            .unwrap();
        assert_eq!(
            got.facts.reception,
            Some(Reception {
                text: "Critics liked it.".into(),
                url: "https://en.wikipedia.org/wiki/X".into(),
                language: "en".into(),
            }),
            "the German article has no critics' section"
        );
        assert_eq!(got.facts.version, FACTS_VERSION);
        assert_eq!(
            *http.0.lock().unwrap(),
            [
                "https://de.wikipedia.org/w/api.php Sunshine (2007)",
                "https://en.wikipedia.org/w/api.php Sunshine (2007 film)",
            ]
        );
        let down = Sources(Default::default(), false);
        let got = Catalog::new(&down, "de")
            .title_facts("Q478212", Kind::Movie)
            .unwrap()
            .unwrap();
        assert_eq!(got.facts.reception, None);
        assert_eq!(got.facts.cast.len(), 3, "the other facts stay");
        assert_eq!(
            down.0.lock().unwrap().len(),
            1,
            "a wiki down is not asked twice"
        );
    }

    #[test]
    fn facts_of_an_older_shape_are_outdated_and_the_version_alone_is_empty() {
        let old: Facts = serde_json::from_value(json!({"genres": ["Drama"]})).unwrap();
        assert!(old.outdated());
        let new = Facts {
            version: FACTS_VERSION,
            ..Facts::default()
        };
        assert!(!new.outdated() && new.is_empty());
    }

    /// Live smoke against Wikidata; run by hand:
    /// `cargo test -p symmedia live_sunshine -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs network"]
    fn live_sunshine() {
        let http = crate::metadata::UreqHttp::default();
        let got = Catalog::new(&http, "en")
            .title_facts("Q478212", Kind::Movie)
            .unwrap()
            .unwrap();
        println!("{}", serde_json::to_string_pretty(&got.facts).unwrap());
        println!("photos: {:?}", got.photos);
        assert!(!got.facts.cast.is_empty());
        assert!(got.facts.trailer.is_some());
    }
}
