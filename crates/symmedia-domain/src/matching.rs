//! Folder and file name matching rules (R08), ported from spike S7 (`research/spikes/s7/match.py`).
//!
//! IO-free: parsing names, comparing titles and deciding whether a match is sure. Network lookups
//! live in the server's metadata adapters. "Sure" means the server assigns without asking; everything
//! else stays unmatched until a person confirms (R08).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::{canonical_combining_class, is_combining_mark};

/// Title similarity from which a candidate counts as a strong match.
pub const SIM_SURE: f64 = 0.92;

const TAGS: &[&str] = &[
    "480p", "576p", "720p", "1080p", "1080i", "2160p", "4k", "uhd", "bluray", "blu", "ray",
    "bdrip", "brrip", "bdremux", "web", "webrip", "webdl", "dl", "hdtv", "dvdrip", "dvd", "dvdr",
    "xvid", "divx", "x264", "x265", "h264", "h265", "hevc", "avc", "remux", "german", "ger", "deu",
    "dubbed", "ac3", "ac3d", "dts", "dtshd", "eac3", "eac3d", "dd", "dd5", "ddp", "ddp5", "atmos",
    "hdr", "hdr10", "sdr", "dv", "10bit", "8bit", "multi", "proper", "repack", "internal",
    "complete", "subbed", "english", "eng", "mpeg2", "truehd", "aac", "flac", "ld", "md",
];

macro_rules! re {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("valid regex"));
    };
}

re!(VIDEO_EXT, r"(?i)\.(mkv|mp4|m4v|mov|avi|ts|m2ts|webm)$");
re!(IMDB, r"\b(tt\d{7,9})\b");
re!(TVDB, r"(?i)tvdb(?:id)?[-= ](\d+)");
re!(BRACKET_GROUP, r"[\[{][^\]}]*[\]}]");
re!(BRACKET_YEAR, r"^[\[{](19|20)\d\d[\]}]");
re!(PAREN_GROUP, r"\([^)]*\)");
re!(PAREN_YEAR, r"^\((19|20)\d\d\)");
re!(EPISODE_TAIL, r"\b[Ss](\d{1,2})[Ee](\d{1,3})\b.*$");
re!(CROSS_TAIL, r"\b\d{1,2}x\d{2}\b.*$");
re!(
    SEASON_TAIL,
    r"(?i)(\s-\s|\s)(Season|Staffel|S)\s?\d{1,2}\s*$"
);
re!(SPLIT, r"[\s\[\]()]+");
re!(YEAR, r"^(19[0-9]\d|20[0-3]\d)$");
re!(DD_TAG, r"^(dd|ddp)\d");
re!(TRAILING_ARTICLE, r"^(.*), (The|A|An|Der|Die|Das)$");
re!(DASH, r"\s*-\s+|\s+-\s*");
re!(QUOTES, r"['’`´]");
re!(UND, r"\bund\b");
re!(EPISODE, r"(?i)\bS(\d{1,2})\s?E(\d{1,3})\b");
re!(EPISODE_CROSS, r"\b(\d{1,2})x(\d{2,3})\b");
re!(SEASON_DIR, r"(?i)^(?:season|staffel|s)\s?(\d{1,2})$");

/// What a folder or file name says, before any lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub title: String,
    pub year: Option<i32>,
    pub imdb: Option<String>,
    pub tvdb: Option<i64>,
}

/// Parses a folder or file name into title, year and explicit ids. Pure string work.
pub fn parse(name: &str) -> Parsed {
    let mut n = VIDEO_EXT.replace(name.trim(), "").into_owned();
    let imdb = IMDB.captures(&n).map(|c| c[1].to_owned());
    let tvdb = TVDB.captures(&n).and_then(|c| c[1].parse().ok());
    // [1080p], {tmdb-1}, [imdbid-tt..] go; [2019] stays.
    n = BRACKET_GROUP
        .replace_all(&n, |c: &regex::Captures<'_>| keep_if(&c[0], &BRACKET_YEAR))
        .into_owned();
    // (1080p BluRay ...) goes; (2019) stays.
    n = PAREN_GROUP
        .replace_all(&n, |c: &regex::Captures<'_>| keep_if(&c[0], &PAREN_YEAR))
        .into_owned();
    if (n.matches('.').count() >= 2 && n.matches(' ').count() <= 1) || n.contains('_') {
        n = n.replace(['.', '_'], " ");
    }
    n = EPISODE_TAIL.replace(&n, "").into_owned();
    n = CROSS_TAIL.replace(&n, "").into_owned();
    n = SEASON_TAIL.replace(&n, "").into_owned();
    let tokens: Vec<&str> = SPLIT.split(&n).filter(|t| !t.is_empty()).collect();
    let mut title: &[&str] = &tokens;
    let mut year = None;
    for i in (1..tokens.len()).rev() {
        if YEAR.is_match(tokens[i]) {
            year = tokens[i].parse().ok();
            title = &tokens[..i];
            break;
        }
    }
    let mut cut = title.len();
    for (i, token) in title.iter().enumerate().skip(1) {
        let base: String = token
            .to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            .collect();
        if TAGS.contains(&base.as_str()) || DD_TAG.is_match(&base) {
            cut = i;
            break;
        }
    }
    let mut title = title[..cut]
        .join(" ")
        .trim_matches(|c| c == ' ' || c == '-')
        .to_owned();
    if let Some(c) = TRAILING_ARTICLE.captures(&title) {
        title = format!("{} {}", &c[2], &c[1]);
    }
    Parsed {
        title,
        year,
        imdb,
        tvdb,
    }
}

fn keep_if(group: &str, keep: &Regex) -> String {
    if keep.is_match(group) {
        group.to_owned()
    } else {
        " ".to_owned()
    }
}

/// Season and episode number from a file path (`S01E02`, `1x02`), else `None`.
/// A season folder (`Staffel 2`, `Season 2`) supplies the season when the name has only an episode.
pub fn parse_episode(rel_path: &str) -> Option<(u32, u32)> {
    let file = rel_path.rsplit('/').next().unwrap_or(rel_path);
    if let Some(c) = EPISODE
        .captures(file)
        .or_else(|| EPISODE_CROSS.captures(file))
    {
        return Some((c[1].parse().ok()?, c[2].parse().ok()?));
    }
    let season = rel_path
        .split('/')
        .rev()
        .skip(1)
        .find_map(|dir| SEASON_DIR.captures(dir.trim()))
        .and_then(|c| c[1].parse().ok())?;
    let digits: String = VIDEO_EXT
        .replace(file, "")
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    Some((season, digits.parse().ok()?))
}

/// Search variants: " - " also tried as ": " and as plain space.
pub fn query_variants(title: &str) -> Vec<String> {
    let mut variants = vec![title.to_owned()];
    let colon = DASH.replace_all(title, ": ").into_owned();
    if colon != title {
        variants.push(colon);
        variants.push(DASH.replace_all(title, " ").into_owned());
    }
    dedup(variants)
}

/// Subtitle without colon (S7 error class 4): "The Croods A New Age" also as "The Croods: A New Age".
/// Only used when the plain search found no strong candidate, to keep request counts low.
pub fn colon_variants(title: &str) -> Vec<String> {
    let words: Vec<&str> = title.split_whitespace().collect();
    if words.len() < 4 || title.contains(':') {
        return Vec::new();
    }
    // Title and subtitle both keep at least two words.
    (2..=(words.len() - 2).min(4))
        .map(|i| format!("{}: {}", words[..i].join(" "), words[i..].join(" ")))
        .collect()
}

fn dedup(items: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|v| seen.insert(v.clone()))
        .collect()
}

/// Lowercase, strip Latin accents, unify `&`, drop punctuation. Non-Latin letters keep their marks.
pub fn norm(s: &str) -> String {
    let mut lowered = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        match c {
            'ß' => lowered.push_str("ss"),
            'æ' => lowered.push_str("ae"),
            'ø' => lowered.push('o'),
            'œ' => lowered.push_str("oe"),
            'ł' => lowered.push('l'),
            'đ' => lowered.push('d'),
            '&' | '+' => lowered.push_str(" and "),
            other => lowered.push(other),
        }
    }
    let mut kept: Vec<char> = Vec::with_capacity(lowered.len());
    for c in lowered.nfkd() {
        if canonical_combining_class(c) != 0 && kept.last().is_some_and(char::is_ascii) {
            continue; // accent on a Latin letter
        }
        kept.push(c);
    }
    let recomposed: String = kept.into_iter().nfc().collect();
    let unquoted = QUOTES.replace_all(&recomposed, "");
    let cleaned: String = unquoted
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || is_combining_mark(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let und = UND.replace_all(&cleaned, "and");
    und.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// German transliteration (ä to ae) so both spellings meet.
pub fn fold_umlauts(s: &str) -> String {
    s.replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('Ä', "Ae")
        .replace('Ö', "Oe")
        .replace('Ü', "Ue")
}

pub fn keys(s: &str) -> BTreeSet<String> {
    [norm(s), norm(&fold_umlauts(s))].into()
}

/// Best similarity of `query` against any of `names` (difflib ratio over normalized keys).
pub fn sim<S: AsRef<str>>(query: &str, names: &[S]) -> f64 {
    let query_keys = keys(query);
    let mut best: f64 = 0.0;
    for name in names {
        for b in keys(name.as_ref()) {
            for a in &query_keys {
                if a.is_empty() || b.is_empty() {
                    continue;
                }
                let r = if *a == b { 1.0 } else { ratio(a, &b) };
                best = best.max(r);
            }
        }
    }
    best
}

/// The share of the words of `query` that occur in any of `names`; words of four letters or more
/// forgive a typo. Tells a search hit from one the source only found in its full text. A query
/// without words fits everything.
pub fn word_share<S: AsRef<str>>(query: &str, names: &[S]) -> f64 {
    let query = norm(query);
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return 1.0;
    }
    let named: BTreeSet<String> = names
        .iter()
        .flat_map(|n| keys(n.as_ref()))
        .flat_map(|n| n.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .collect();
    let found = words
        .iter()
        .filter(|w| {
            named.contains(**w)
                || (w.chars().count() > 3 && named.iter().any(|n| ratio(w, n) >= 0.8))
        })
        .count();
    found as f64 / words.len() as f64
}

/// `difflib.SequenceMatcher(None, a, b).ratio()` for strings shorter than difflib's autojunk limit.
pub fn ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    2.0 * matches(&a, &b) as f64 / total as f64
}

fn matches(a: &[char], b: &[char]) -> usize {
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut sum = 0;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(a, b, alo, ahi, blo, bhi);
        if k > 0 {
            sum += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    sum
}

/// difflib's find_longest_match without junk: earliest longest block in `a`, then in `b`.
fn longest_match(
    a: &[char],
    b: &[char],
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
    let mut prev = vec![0usize; bhi - blo + 1];
    for (i, ca) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut cur = vec![0usize; bhi - blo + 1];
        for (j, cb) in b.iter().enumerate().take(bhi).skip(blo) {
            if ca == cb {
                let k = prev[j - blo] + 1;
                cur[j - blo + 1] = k;
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
        }
        prev = cur;
    }
    (besti, bestj, bestsize)
}

/// One lookup candidate: id at the source, title similarity, known years, popularity.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub sim: f64,
    pub years: Vec<i32>,
    /// Wikidata sitelinks or TVmaze weight.
    pub pop: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub best: Option<String>,
    pub sure: bool,
    pub reason: &'static str,
}

impl Decision {
    fn new(best: Option<&Candidate>, sure: bool, reason: &'static str) -> Self {
        Self {
            best: best.map(|c| c.id.clone()),
            sure,
            reason,
        }
    }
}

/// S7 decision rules. Sure needs a strong title and either a unique exact year, a dominant
/// candidate, or (without year) an exact and popular title. ±1 year is sure only when unique.
pub fn decide(cands: &[Candidate], year: Option<i32>) -> Decision {
    if cands.is_empty() {
        return Decision::new(None, false, "no_candidate");
    }
    let dy = |c: &Candidate| -> i32 {
        match year {
            Some(y) => c.years.iter().map(|cy| (cy - y).abs()).min().unwrap_or(99),
            None => 0,
        }
    };
    let strong = |c: &&Candidate| c.sim >= SIM_SURE;
    let mut good: Vec<&Candidate> = cands
        .iter()
        .filter(strong)
        .filter(|c| year.is_none() || dy(c) <= 1)
        .collect();
    let mut ranked: Vec<&Candidate> = cands.iter().collect();
    // Python sorts descending by (strong, -dy, sim, pop) and keeps the first of equals (stable).
    ranked.sort_by(|x, y| {
        let kx = (x.sim >= SIM_SURE, -dy(x), x.sim, x.pop);
        let ky = (y.sim >= SIM_SURE, -dy(y), y.sim, y.pop);
        ky.partial_cmp(&kx).unwrap_or(std::cmp::Ordering::Equal)
    });
    let best = ranked[0];
    if good.is_empty() {
        let reason = if best.sim < SIM_SURE {
            "weak"
        } else {
            "year_mismatch"
        };
        return Decision::new(Some(best), false, reason);
    }
    if year.is_some() {
        let mut exact: Vec<&Candidate> = good.iter().copied().filter(|c| dy(c) == 0).collect();
        if exact.is_empty() {
            let strong_count = cands.iter().filter(strong).count();
            if good.len() == 1 && strong_count == 1 {
                return Decision::new(Some(good[0]), true, "title_year_pm1_unique");
            }
            return Decision::new(Some(good[0]), false, "year_pm1_ambiguous");
        }
        if exact.len() == 1 {
            return Decision::new(Some(exact[0]), true, "title_year");
        }
        sort_by_sim_pop(&mut exact);
        let (a, b) = (exact[0], exact[1]);
        if a.sim - b.sim >= 0.05 || a.pop >= 3 * b.pop.max(1) {
            return Decision::new(Some(a), true, "title_year_dominant");
        }
        return Decision::new(Some(a), false, "ambiguous_same_year");
    }
    sort_by_sim_pop(&mut good);
    let exact: Vec<&Candidate> = {
        let e: Vec<&Candidate> = good.iter().copied().filter(|c| c.sim >= 0.99).collect();
        if e.is_empty() { good.clone() } else { e }
    };
    let a = exact[0];
    if exact.len() == 1 && a.sim >= 0.99 && a.pop >= 5 {
        return Decision::new(Some(a), true, "title_unique");
    }
    if exact.len() > 1 && a.pop >= 3 * exact[1].pop.max(1) && a.pop >= 20 {
        return Decision::new(Some(a), true, "title_dominant");
    }
    Decision::new(Some(a), false, "no_year_ambiguous")
}

fn sort_by_sim_pop(list: &mut [&Candidate]) {
    list.sort_by(|x, y| {
        (y.sim, y.pop)
            .partial_cmp(&(x.sim, x.pop))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, sim: f64, years: &[i32], pop: u32) -> Candidate {
        Candidate {
            id: id.into(),
            sim,
            years: years.to_vec(),
            pop,
        }
    }

    #[test]
    fn word_share_tells_named_hits_from_full_text_ones() {
        let share = |q: &str, names: &[&str]| word_share(q, names);
        assert_eq!(share("Harry Poter", &["Harry Potter"]), 1.0, "typo");
        assert_eq!(share("Goethe Faust", &["Faust", "J. W. von Goethe"]), 1.0);
        assert_eq!(share("Über Bücher", &["Ueber Buecher"]), 1.0);
        assert_eq!(share("Sapiens Harari", &["Sapiens"]), 0.5);
        assert_eq!(share("machine learning", &["The Alignment Problem"]), 0.0);
        assert_eq!(share("1984", &["1985"]), 0.0, "a year is no typo");
        assert_eq!(share("???", &["Faust"]), 1.0, "nothing to compare");
    }

    #[test]
    fn parses_scene_and_folder_names() {
        let p = parse("Die.Witwen.von.Widows.Peak.1994.German.AC3.DL.720p.WEB.h264-DETAiLS");
        assert_eq!(p.title, "Die Witwen von Widows Peak");
        assert_eq!(p.year, Some(1994));
        let p = parse("Blunder Boys (1955) [imdbid-tt0047890]");
        assert_eq!(
            (p.title.as_str(), p.year, p.imdb.as_deref()),
            ("Blunder Boys", Some(1955), Some("tt0047890"))
        );
        assert_eq!(parse("Matrix, The (1999)").title, "The Matrix");
        let p = parse("Dark.S01E02.German.1080p.mkv");
        assert_eq!((p.title.as_str(), p.year), ("Dark", None));
        assert_eq!(parse("Show [tvdbid-12345]").tvdb, Some(12345));
    }

    #[test]
    fn episodes_from_names_and_season_folders() {
        assert_eq!(
            parse_episode("Dark/Staffel 1/Dark.S01E02.mkv"),
            Some((1, 2))
        );
        assert_eq!(parse_episode("Show/show 2x05 title.mp4"), Some((2, 5)));
        assert_eq!(parse_episode("Show/Season 3/07 - Title.mkv"), Some((3, 7)));
        assert_eq!(parse_episode("Film (2020)/Film.mkv"), None);
    }

    #[test]
    fn similarity_handles_accents_umlauts_and_ampersand() {
        assert_eq!(sim("Amélie", &["Amelie"]), 1.0);
        assert_eq!(sim("Rotkaeppchen", &["Rotkäppchen"]), 1.0);
        assert_eq!(sim("Tom & Jerry", &["Tom and Jerry"]), 1.0);
        assert_eq!(norm("Москва слезам не верит"), "москва слезам не верит");
        assert!(sim("Furious 6", &["Fast & Furious 6"]) < SIM_SURE);
    }

    #[test]
    fn colon_variants_for_subtitles() {
        assert_eq!(
            colon_variants("The Croods A New Age"),
            vec!["The Croods: A New Age", "The Croods A: New Age"]
        );
        assert!(colon_variants("Two Words").is_empty());
    }

    #[test]
    fn decide_unique_exact_year_is_sure() {
        let d = decide(
            &[cand("Q1", 1.0, &[1999], 10), cand("Q2", 1.0, &[2003], 50)],
            Some(1999),
        );
        assert_eq!(
            (d.best.as_deref(), d.sure, d.reason),
            (Some("Q1"), true, "title_year")
        );
    }

    #[test]
    fn decide_pm1_year_needs_unique_title() {
        // S7 error class 2: Die drei Musketiere 1993 vs a 1992 entry.
        let d = decide(&[cand("Q92", 1.0, &[1992], 5)], Some(1993));
        assert!(d.sure);
        assert_eq!(d.reason, "title_year_pm1_unique");
        let d = decide(
            &[cand("Q92", 1.0, &[1992], 5), cand("Q11", 0.95, &[2011], 40)],
            Some(1993),
        );
        assert!(!d.sure);
        assert_eq!(d.reason, "year_pm1_ambiguous");
    }

    #[test]
    fn decide_same_year_needs_dominance() {
        let d = decide(
            &[cand("A", 1.0, &[2000], 30), cand("B", 1.0, &[2000], 5)],
            Some(2000),
        );
        assert_eq!((d.best.as_deref(), d.sure), (Some("A"), true));
        let d = decide(
            &[cand("A", 1.0, &[2000], 6), cand("B", 1.0, &[2000], 5)],
            Some(2000),
        );
        assert_eq!((d.sure, d.reason), (false, "ambiguous_same_year"));
    }

    #[test]
    fn decide_without_year() {
        assert!(decide(&[cand("A", 1.0, &[], 5)], None).sure);
        assert!(!decide(&[cand("A", 1.0, &[], 4)], None).sure);
        let d = decide(&[cand("A", 1.0, &[], 60), cand("B", 1.0, &[], 10)], None);
        assert_eq!((d.sure, d.reason), (true, "title_dominant"));
        let d = decide(&[cand("A", 0.5, &[], 60)], None);
        assert_eq!((d.sure, d.reason), (false, "weak"));
        assert_eq!(decide(&[], None).reason, "no_candidate");
    }
}
