//! Release decision for book wishes (Stufe 2 phase 6; D64, R21). IO-free.
//!
//! Book releases carry no ids and no video tags, so the decision reads words: the title of the
//! work as a contiguous run of words, the surname of one of its authors, the container (EPUB,
//! PDF, M4B, MP3, ...) and language and abridgement tags. Hard rules reject, preferences rank,
//! and every verdict keeps the values it compared, like the video decision.

use serde::{Deserialize, Serialize};

use crate::decision::{Candidate, Finding, Verdict};
use crate::release::{self, title_key};

/// The format a book wish asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookFormat {
    Ebook,
    Audiobook,
}

impl BookFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ebook => "ebook",
            Self::Audiobook => "audiobook",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ebook" => Some(Self::Ebook),
            "audiobook" => Some(Self::Audiobook),
            _ => None,
        }
    }
}

/// What a book wish searches for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookTarget {
    pub title: String,
    pub authors: Vec<String>,
    pub format: BookFormat,
    /// ISO 639-2/B; checked only when the release names its language.
    pub required_languages: Vec<String>,
    pub preferred_languages: Vec<String>,
}

/// Containers the libraries read (EPUB and PDF, audio through ffprobe), best first.
const EBOOK_POINTS: [(&str, i64); 2] = [("epub", 300), ("pdf", 100)];
/// E-book containers the reader cannot open.
const EBOOK_UNSUPPORTED: [&str; 6] = ["mobi", "azw3", "azw", "kf8", "lit", "djvu"];
const AUDIO_POINTS: [(&str, i64); 6] = [
    ("m4b", 300),
    ("mp3", 200),
    ("flac", 150),
    ("m4a", 150),
    ("aac", 150),
    ("opus", 150),
];
/// Words that say "audiobook" without naming a container (`hoerbuch` is `Hörbuch`).
const AUDIO_WORDS: [&str; 5] = ["hoerbuch", "audiobook", "abook", "hoerspiel", "ogg"];
const LANGUAGE_WORDS: [(&str, &str); 5] = [
    ("german", "ger"),
    ("ger", "ger"),
    ("deutsch", "ger"),
    ("english", "eng"),
    ("eng", "eng"),
];

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .map(title_key)
        .filter(|w| !w.is_empty())
        .collect()
}

fn contains_run(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn title_ok(tokens: &[String], target: &BookTarget) -> bool {
    contains_run(tokens, &words(&target.title))
}

/// A surname of at least three letters; first names alone match far too much. Catalogues
/// write `Kafka, Franz`, everyone else `Franz Kafka`.
fn author_ok(tokens: &[String], target: &BookTarget) -> bool {
    let surnames: Vec<String> = target
        .authors
        .iter()
        .filter_map(|a| words(a.split(',').next().unwrap_or(a)).pop())
        .filter(|s| s.chars().count() >= 3)
        .collect();
    surnames.is_empty() || surnames.iter().any(|s| tokens.contains(s))
}

/// Whether a release name is about this work at all (title and author), for the RSS feed.
pub fn names_match(target: &BookTarget, name: &str) -> bool {
    let tokens = words(name);
    title_ok(&tokens, target) && author_ok(&tokens, target)
}

pub fn evaluate(target: &BookTarget, blocked: Option<&str>, candidate: Candidate) -> Verdict {
    let release = release::parse(&candidate.name);
    let tokens = words(&candidate.name);
    let has = |w: &str| tokens.iter().any(|t| t == w);
    let mut no = Vec::new();
    let mut prefs = Vec::new();
    let mut to_verify = Vec::new();

    if let Some(reason) = blocked {
        no.push(Finding::new(
            "blocklisted",
            &[("reason", reason.to_owned())],
        ));
    }
    if !title_ok(&tokens, target) {
        no.push(Finding::new(
            "title_mismatch",
            &[
                ("release", candidate.name.clone()),
                ("expected", target.title.clone()),
            ],
        ));
    }
    if !author_ok(&tokens, target) {
        no.push(Finding::new(
            "author_missing",
            &[("expected", target.authors.join(","))],
        ));
    }

    let ebook = EBOOK_POINTS.iter().find(|(c, _)| has(c));
    let unsupported = EBOOK_UNSUPPORTED.iter().find(|c| has(c));
    let audio = AUDIO_POINTS.iter().find(|(c, _)| has(c));
    let audio_word = AUDIO_WORDS.iter().any(|w| has(w));
    let is_audio = audio.is_some() || audio_word;
    let is_ebook = ebook.is_some() || unsupported.is_some();
    match target.format {
        BookFormat::Ebook => {
            if is_audio && !is_ebook {
                no.push(Finding::new(
                    "format_mismatch",
                    &[
                        ("release", "audiobook".into()),
                        ("expected", "ebook".into()),
                    ],
                ));
            } else if let Some((container, points)) = ebook {
                prefs.push(Finding::points(
                    "format",
                    *points,
                    &[("container", (*container).into())],
                ));
            } else if let Some(container) = unsupported {
                no.push(Finding::new(
                    "format_unsupported",
                    &[("container", (*container).into())],
                ));
            } else {
                to_verify.push("format".into());
            }
        }
        BookFormat::Audiobook => {
            if is_ebook && !is_audio {
                no.push(Finding::new(
                    "format_mismatch",
                    &[
                        ("release", "ebook".into()),
                        ("expected", "audiobook".into()),
                    ],
                ));
            } else if let Some((container, points)) = audio {
                prefs.push(Finding::points(
                    "format",
                    *points,
                    &[("container", (*container).into())],
                ));
            } else {
                prefs.push(Finding::points("format", 100, &[]));
                to_verify.push("format".into());
            }
        }
    }

    let mut tagged: Vec<String> = LANGUAGE_WORDS
        .iter()
        .filter(|(w, _)| has(w))
        .map(|(_, code)| (*code).to_owned())
        .collect();
    tagged.dedup();
    if !tagged.is_empty() {
        let missing: Vec<String> = target
            .required_languages
            .iter()
            .filter(|l| !tagged.contains(l))
            .cloned()
            .collect();
        if !missing.is_empty() {
            no.push(Finding::new(
                "language_missing",
                &[
                    ("missing", missing.join(",")),
                    ("release", tagged.join(",")),
                ],
            ));
        }
        let preferred: Vec<String> = target
            .preferred_languages
            .iter()
            .filter(|l| tagged.contains(l))
            .cloned()
            .collect();
        if !preferred.is_empty() {
            prefs.push(Finding::points(
                "preferred_languages",
                25 * preferred.len() as i64,
                &[("languages", preferred.join(","))],
            ));
        }
    }
    if target.format == BookFormat::Audiobook {
        if has("ungekuerzt") || has("unabridged") {
            prefs.push(Finding::points("unabridged", 50, &[]));
        } else if has("gekuerzt") || has("abridged") {
            prefs.push(Finding::points("abridged", -50, &[]));
        }
    }
    let score = prefs.iter().filter_map(|f| f.points).sum();
    Verdict {
        candidate,
        release,
        rejections: no,
        score,
        preferences: prefs,
        to_verify,
    }
}

/// Like `decision::choose`: accepted verdicts first by score, then the rejected.
pub fn choose(
    target: &BookTarget,
    candidates: Vec<Candidate>,
    blocked: impl Fn(&str) -> Option<String>,
) -> Vec<Verdict> {
    let mut verdicts: Vec<Verdict> = candidates
        .into_iter()
        .map(|c| {
            let reason = blocked(&c.name);
            evaluate(target, reason.as_deref(), c)
        })
        .collect();
    verdicts.sort_by_key(|v| (!v.accepted(), -v.score));
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(format: BookFormat) -> BookTarget {
        BookTarget {
            title: "Die Verwandlung".into(),
            authors: vec!["Franz Kafka".into()],
            format,
            required_languages: vec!["ger".into()],
            preferred_languages: vec!["ger".into()],
        }
    }

    fn cand(name: &str) -> Candidate {
        Candidate {
            name: name.into(),
            indexer: "test".into(),
            size_mb: Some(1),
            id_match: false,
            default_language: None,
        }
    }

    fn rules(v: &Verdict) -> Vec<&str> {
        v.rejections.iter().map(|f| f.rule.as_str()).collect()
    }

    #[test]
    fn title_and_author_must_be_in_the_name() {
        let t = target(BookFormat::Ebook);
        let ok = evaluate(
            &t,
            None,
            cand("Franz.Kafka.-.Die.Verwandlung.German.EPUB-SYMTEST"),
        );
        assert!(ok.accepted(), "{:?}", ok.rejections);
        assert_eq!(ok.score, 325);
        let other = evaluate(&t, None, cand("Die.Verwandlung.der.Welt.Mueller.EPUB"));
        assert_eq!(rules(&other), ["author_missing"]);
        let broken = evaluate(&t, None, cand("Kafka.Die.grosse.Verwandlung.EPUB"));
        assert_eq!(rules(&broken), ["title_mismatch"]);
    }

    #[test]
    fn umlauts_and_case_do_not_matter() {
        let t = BookTarget {
            title: "Der Prozeß".into(),
            authors: vec!["Kafka, Franz".into()],
            ..target(BookFormat::Audiobook)
        };
        let v = evaluate(&t, None, cand("KAFKA_DER_PROZESS_Hörbuch_ungekürzt_M4B"));
        assert!(v.accepted(), "{:?}", v.rejections);
        assert_eq!(v.score, 350);
    }

    #[test]
    fn format_decides_and_ranks() {
        let e = target(BookFormat::Ebook);
        let a = target(BookFormat::Audiobook);
        let audio = cand("Franz.Kafka.Die.Verwandlung.Hoerbuch.MP3-SYMTEST");
        assert_eq!(
            rules(&evaluate(&e, None, audio.clone())),
            ["format_mismatch"]
        );
        assert!(evaluate(&a, None, audio).accepted());
        let mobi = cand("Kafka.Die.Verwandlung.MOBI");
        assert_eq!(rules(&evaluate(&e, None, mobi)), ["format_unsupported"]);
        let epub = cand("Kafka.Die.Verwandlung.EPUB");
        assert_eq!(rules(&evaluate(&a, None, epub)), ["format_mismatch"]);
        let plain = evaluate(&e, None, cand("Kafka.Die.Verwandlung"));
        assert!(plain.accepted() && plain.to_verify == ["format"]);
        let order = choose(
            &e,
            vec![
                cand("Kafka.Die.Verwandlung.PDF"),
                cand("Kafka.Die.Verwandlung.EPUB"),
                cand("Kafka.Die.Verwandlung.MOBI"),
            ],
            |_| None,
        );
        let names: Vec<&str> = order.iter().map(|v| v.candidate.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Kafka.Die.Verwandlung.EPUB",
                "Kafka.Die.Verwandlung.PDF",
                "Kafka.Die.Verwandlung.MOBI"
            ]
        );
    }

    #[test]
    fn tagged_language_must_be_required_one_and_blocklist_wins() {
        let t = target(BookFormat::Ebook);
        let english = evaluate(&t, None, cand("Kafka.Die.Verwandlung.English.EPUB"));
        assert_eq!(rules(&english), ["language_missing"]);
        let blocked = evaluate(&t, Some("bad file"), cand("Kafka.Die.Verwandlung.EPUB"));
        assert_eq!(rules(&blocked), ["blocklisted"]);
        let abridged = evaluate(
            &target(BookFormat::Audiobook),
            None,
            cand("Kafka.Die.Verwandlung.gekuerzt.M4B"),
        );
        assert_eq!(abridged.score, 250);
    }
}
