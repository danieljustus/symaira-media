//! Ids and names from Kodi NFO files next to the media (issues #47, #48).
//!
//! Kodi, Radarr, Sonarr and Mediarium write them. The ids make a match certain before any name
//! search runs; an episode NFO gives the episode its name in the language the person chose when
//! scraping. Reading is tolerant like the plot reader in `artwork` (CDATA, entities, scrapers
//! that write no well formed XML). Nothing here touches the network or writes a file.

use std::path::{Path, PathBuf};

use crate::artwork::{listing, nfo_tag, read_nfo, spots, xml_text};
use crate::library::LibraryKind;

/// What an NFO says about the title it belongs to. TMDB's id is only a search key for the open
/// sources, never stored (ADR 0006).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NfoIds {
    pub imdb: Option<String>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub wikidata: Option<String>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<i32>,
}

impl NfoIds {
    pub fn has_ids(&self) -> bool {
        self.imdb.is_some() || self.tmdb.is_some() || self.tvdb.is_some() || self.wikidata.is_some()
    }
}

/// Titles longer than this are no title (a scraper gone wrong must not fill the catalog).
const MAX_TITLE_CHARS: usize = 200;

fn is_imdb(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|d| (7..=9).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}

fn is_qid(id: &str) -> bool {
    id.strip_prefix('Q')
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

fn number(value: &str) -> Option<i64> {
    value.trim().parse().ok().filter(|n| *n > 0)
}

/// `<uniqueid type="imdb" default="true">tt0123456</uniqueid>` as (lower case type, text).
fn unique_ids(xml: &str) -> Vec<(String, String)> {
    const OPEN: &str = "<uniqueid";
    const CLOSE: &str = "</uniqueid>";
    let lower = xml.to_ascii_lowercase(); // same byte offsets as `xml`
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(OPEN) {
        let attrs_start = from + at + OPEN.len();
        let Some(gt) = lower[attrs_start..].find('>') else {
            break;
        };
        let attrs = &lower[attrs_start..attrs_start + gt];
        let body = attrs_start + gt + 1;
        from = body;
        // `<uniqueidx>` is another tag; `<uniqueid …/>` has no text.
        let same_tag = attrs.is_empty() || attrs.starts_with(|c: char| c.is_ascii_whitespace());
        if !same_tag || attrs.ends_with('/') {
            continue;
        }
        let Some(end) = lower[body..].find(CLOSE).map(|e| body + e) else {
            break;
        };
        from = end + CLOSE.len();
        let Some(kind) = attr(attrs, "type") else {
            continue;
        };
        let text = xml_text(&xml[body..end]);
        if !text.is_empty() {
            out.push((kind, text));
        }
    }
    out
}

/// Value of `name="…"` (or `'…'`) in the attributes of a tag, lower case.
fn attr(attrs: &str, name: &str) -> Option<String> {
    let at = attrs.find(&format!("{name}="))?;
    let rest = &attrs[at + name.len() + 1..];
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let inner = &rest[1..];
    Some(inner[..inner.find(quote)?].trim().to_owned())
}

fn title_text(xml: &str, tag: &str) -> Option<String> {
    nfo_tag(xml, tag).filter(|t| t.chars().count() <= MAX_TITLE_CHARS)
}

fn year_of(xml: &str) -> Option<i32> {
    ["year", "premiered", "releasedate"].iter().find_map(|tag| {
        let text = nfo_tag(xml, tag)?;
        let year: i32 = text.get(..4)?.parse().ok()?;
        (1850..=2100).contains(&year).then_some(year)
    })
}

/// Ids, title and year of an NFO. Ids of the current form (`<uniqueid type=…>`) win over the
/// old ones (`<imdbid>`, `<tmdbid>`, `<tvdbid>`, `<id>`); an id of a wrong shape is ignored,
/// never repaired.
pub fn parse(xml: &str, kind: LibraryKind) -> NfoIds {
    let mut ids = NfoIds::default();
    for (ty, value) in unique_ids(xml) {
        match ty.as_str() {
            "imdb" if is_imdb(&value) => ids.imdb = ids.imdb.take().or(Some(value)),
            "tmdb" => ids.tmdb = ids.tmdb.or(number(&value)),
            "tvdb" | "thetvdb" => ids.tvdb = ids.tvdb.or(number(&value)),
            "wikidata" if is_qid(&value) => ids.wikidata = ids.wikidata.take().or(Some(value)),
            _ => {}
        }
    }
    let old = |tag: &str| nfo_tag(xml, tag);
    if ids.imdb.is_none() {
        ids.imdb = ["imdbid", "imdb"]
            .iter()
            .filter_map(|t| old(t))
            .chain(old("id"))
            .find(|v| is_imdb(v));
    }
    if ids.tmdb.is_none() {
        ids.tmdb = old("tmdbid").and_then(|v| number(&v));
    }
    if ids.tvdb.is_none() {
        ids.tvdb = old("tvdbid")
            .or_else(|| old("id").filter(|_| kind == LibraryKind::Series))
            .and_then(|v| number(&v));
    }
    if ids.wikidata.is_none() {
        ids.wikidata = old("wikidataid").filter(|v| is_qid(v));
    }
    ids.title = title_text(xml, "title");
    ids.original_title = title_text(xml, "originaltitle");
    ids.year = year_of(xml);
    ids
}

/// The existing NFO files that may describe a file's title (a film) or its episode: a film's
/// `movie.nfo` in its folder, then `<file name>.nfo`; a series' `tvshow.nfo` in its top
/// folder; for an episode only `<file name>.nfo`. File names compare in lower case.
fn candidates(root: &Path, kind: LibraryKind, rel_path: &str, episode: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for spot in spots(root, kind, rel_path) {
        let names = listing(&spot.dir);
        let mut wanted: Vec<String> = Vec::new();
        if spot.generic && !episode {
            wanted.push(match kind {
                LibraryKind::Series => "tvshow.nfo".to_owned(),
                _ => "movie.nfo".to_owned(),
            });
        }
        if let Some(stem) = &spot.stem
            && (episode || kind == LibraryKind::Movie)
        {
            wanted.push(format!("{}.nfo", stem.to_lowercase()));
        }
        found.extend(wanted.iter().filter_map(|n| names.get(n).cloned()));
    }
    found
}

/// The ids of the first NFO of a title's files that carries any. A series has one `tvshow.nfo`,
/// so its first file is enough.
pub fn group_ids(root: &Path, kind: LibraryKind, rel_paths: &[&str]) -> Option<NfoIds> {
    let limit = if kind == LibraryKind::Series { 1 } else { 8 };
    rel_paths
        .iter()
        .take(limit)
        .flat_map(|rel| candidates(root, kind, rel, false))
        .filter_map(|path| read_nfo(&path))
        .map(|xml| parse(&xml, kind))
        .find(NfoIds::has_ids)
}

/// The name an episode NFO gives (`<episodedetails><title>`), from `<file name>.nfo` next to
/// the episode file.
pub fn episode_title(root: &Path, rel_path: &str) -> Option<String> {
    candidates(root, LibraryKind::Series, rel_path, true)
        .iter()
        .filter_map(|path| read_nfo(path))
        .filter(|xml| xml.to_ascii_lowercase().contains("<episodedetails"))
        .find_map(|xml| title_text(&xml, "title"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_and_old_style_ids() {
        let movie = parse(
            r#"<?xml version="1.0"?><movie><title>More Beautiful</title><year>2025</year>
               <uniqueid type="imdb" default="true">tt1234567</uniqueid>
               <uniqueid type='TMDB'>98765</uniqueid>
               <uniqueid type="wikidata">Q4242</uniqueid></movie>"#,
            LibraryKind::Movie,
        );
        assert_eq!(movie.imdb.as_deref(), Some("tt1234567"));
        assert_eq!((movie.tmdb, movie.tvdb), (Some(98765), None));
        assert_eq!(movie.wikidata.as_deref(), Some("Q4242"));
        assert_eq!(movie.title.as_deref(), Some("More Beautiful"));
        assert_eq!(movie.year, Some(2025));

        let old = parse(
            "<movie><id>tt7654321</id><tmdbid>11</tmdbid><premiered>1999-12-31</premiered></movie>",
            LibraryKind::Movie,
        );
        assert_eq!(old.imdb.as_deref(), Some("tt7654321"));
        assert_eq!((old.tmdb, old.year), (Some(11), Some(1999)));
        let imdbid = parse(
            "<movie><imdbid>tt0047890</imdbid></movie>",
            LibraryKind::Movie,
        );
        assert_eq!(imdbid.imdb.as_deref(), Some("tt0047890"));

        // A series' old `<id>` is its TVDB id, a film's is never read as one.
        let show = "<tvshow><id>81189</id><uniqueid type=\"tvdb\">1</uniqueid></tvshow>";
        assert_eq!(parse(show, LibraryKind::Series).tvdb, Some(1));
        let show = "<tvshow><id>81189</id></tvshow>";
        assert_eq!(parse(show, LibraryKind::Series).tvdb, Some(81189));
        assert_eq!(parse(show, LibraryKind::Movie).tvdb, None);
    }

    #[test]
    fn malformed_ids_are_ignored_not_repaired() {
        let xml = "<movie><uniqueid type=\"imdb\">TT123</uniqueid><imdbid>1234567</imdbid>\
                   <uniqueid type=\"tmdb\">abc</uniqueid><uniqueid type=\"wikidata\">42</uniqueid>\
                   <uniqueidx type=\"imdb\">tt1234567</uniqueidx><uniqueid type=\"imdb\"/></movie>";
        let ids = parse(xml, LibraryKind::Movie);
        assert!(!ids.has_ids(), "{ids:?}");
        assert_eq!(parse("", LibraryKind::Movie), NfoIds::default());
    }

    #[test]
    fn id_text_takes_cdata_and_entities() {
        let ids = parse(
            "<movie><title>Tom &amp; Jerry</title><uniqueid type=\"imdb\"><![CDATA[tt1234567]]></uniqueid></movie>",
            LibraryKind::Movie,
        );
        assert_eq!(ids.imdb.as_deref(), Some("tt1234567"));
        assert_eq!(ids.title.as_deref(), Some("Tom & Jerry"));
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn finds_the_nfo_of_a_film_a_series_and_an_episode() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "More Beautiful (2025)/movie.nfo",
            "<movie><uniqueid type=\"imdb\">tt1234567</uniqueid></movie>",
        );
        let ids = group_ids(root, LibraryKind::Movie, &["More Beautiful (2025)/a.mkv"]).unwrap();
        assert_eq!(ids.imdb.as_deref(), Some("tt1234567"));
        // `<file name>.nfo` of a loose film, found case-insensitively.
        write(
            root,
            "Loose (2001).NFO",
            "<movie><id>tt7654321</id></movie>",
        );
        let ids = group_ids(root, LibraryKind::Movie, &["Loose (2001).mkv"]).unwrap();
        assert_eq!(ids.imdb.as_deref(), Some("tt7654321"));
        // A shared movie.nfo in the library folder belongs to nobody; no NFO, no ids.
        write(root, "movie.nfo", "<movie><id>tt1111111</id></movie>");
        assert_eq!(
            group_ids(root, LibraryKind::Movie, &["Other (2002).mkv"]),
            None
        );
        assert_eq!(
            group_ids(root, LibraryKind::Movie, &["Nothing/a.mkv"]),
            None
        );

        write(
            root,
            "In Her Car/tvshow.nfo",
            "<tvshow><uniqueid type=\"tvdb\">99</uniqueid></tvshow>",
        );
        write(
            root,
            "In Her Car/Season 01/In Her Car S01E01.nfo",
            "<episodedetails><title>Two Sisters</title><season>1</season></episodedetails>",
        );
        let show = group_ids(
            root,
            LibraryKind::Series,
            &["In Her Car/Season 01/In Her Car S01E01.mkv"],
        )
        .unwrap();
        assert_eq!(show.tvdb, Some(99));
        let ep = "In Her Car/Season 01/In Her Car S01E01.mkv";
        assert_eq!(episode_title(root, ep).as_deref(), Some("Two Sisters"));
        assert_eq!(
            episode_title(root, "In Her Car/Season 01/In Her Car S01E02.mkv"),
            None
        );
        // `tvshow.nfo` is no episode NFO, and an NFO of another shape is no episode NFO either.
        write(
            root,
            "X/S01E01.nfo",
            "<movie><title>Not an episode</title></movie>",
        );
        assert_eq!(episode_title(root, "X/S01E01.mkv"), None);
    }
}
