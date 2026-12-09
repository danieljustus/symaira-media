//! Newznab and Torznab answers (M2a phase 4, R02). Both speak the same RSS dialect: `t=caps`
//! describes what an indexer can search, `t=search|movie|tvsearch` returns `<item>`s with
//! `newznab:attr` or `torznab:attr` elements, and failures come as `<error code=".."/>`.
//! Everything here is untrusted text; parsing never panics and caps sizes.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};

/// Largest answer we parse; a search page is far smaller.
pub const MAX_XML: usize = 8 * 1024 * 1024;
const MAX_ITEMS: usize = 1000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    pub search: bool,
    pub movie_search: Vec<String>,
    pub tv_search: Vec<String>,
    /// Category ids with names, top level and sub categories.
    pub categories: Vec<(u32, String)>,
    pub limit_max: Option<u32>,
}

impl Caps {
    pub fn movie_param(&self, p: &str) -> bool {
        self.movie_search.iter().any(|x| x == p)
    }

    pub fn tv_param(&self, p: &str) -> bool {
        self.tv_search.iter().any(|x| x == p)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Item {
    pub title: String,
    pub guid: String,
    /// NZB or torrent URL; may carry the API key, so it is redacted before storing.
    pub link: String,
    pub size: Option<u64>,
    pub pub_date: Option<String>,
    pub categories: Vec<u32>,
    pub imdb: Option<String>,
    pub tvdb: Option<i64>,
    pub tvmaze: Option<i64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub seeders: Option<u32>,
    pub peers: Option<u32>,
    pub grabs: Option<u32>,
    pub magnet: Option<String>,
    pub info_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer<T> {
    Ok(T),
    /// `<error code="..." description="..."/>`.
    Error {
        code: u32,
        description: String,
    },
}

/// Newznab error codes that mean "come back later" (request or download limit).
pub fn is_limit_error(code: u32) -> bool {
    matches!(code, 429 | 500 | 501 | 502)
}

/// Codes for wrong or missing credentials and suspended accounts.
pub fn is_credentials_error(code: u32) -> bool {
    matches!(code, 100..=102)
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        (a.key.as_ref() == name).then(|| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .map(|v| v.into_owned())
                .unwrap_or_default()
        })
    })
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn error_of(e: &BytesStart<'_>) -> Option<(u32, String)> {
    (local(e.name().as_ref()) == "error").then(|| {
        (
            attr(e, "code").and_then(|c| c.parse().ok()).unwrap_or(0),
            attr(e, "description").unwrap_or_default(),
        )
    })
}

fn reader(xml: &[u8]) -> Result<Reader<&[u8]>, String> {
    if xml.len() > MAX_XML {
        return Err(format!("answer larger than {MAX_XML} bytes"));
    }
    let mut r = Reader::from_reader(xml);
    r.config_mut().trim_text(true);
    Ok(r)
}

pub fn parse_caps(xml: &[u8]) -> Result<Answer<Caps>, String> {
    let mut r = reader(xml)?;
    let mut caps = Caps::default();
    let mut saw_caps = false;
    let mut buf = Vec::new();
    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => {
                if let Some((code, description)) = error_of(&e) {
                    return Ok(Answer::Error { code, description });
                }
                let available = attr(&e, "available").as_deref() == Some("yes");
                let params = || {
                    attr(&e, "supportedParams")
                        .unwrap_or_default()
                        .split(',')
                        .map(|p| p.trim().to_lowercase())
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                };
                match local(e.name().as_ref()) {
                    "caps" => saw_caps = true,
                    "search" => caps.search = available,
                    "movie-search" if available => caps.movie_search = params(),
                    "tv-search" if available => caps.tv_search = params(),
                    "limits" => caps.limit_max = attr(&e, "max").and_then(|m| m.parse().ok()),
                    "category" | "subcat" => {
                        if let (Some(id), Some(name)) = (
                            attr(&e, "id").and_then(|i| i.parse().ok()),
                            attr(&e, "name"),
                        ) && caps.categories.len() < 2000
                        {
                            caps.categories.push((id, name));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("invalid XML: {e}")),
            _ => {}
        }
        buf.clear();
    }
    if !saw_caps {
        return Err("no <caps> element".into());
    }
    Ok(Answer::Ok(caps))
}

pub fn parse_items(xml: &[u8]) -> Result<Answer<Vec<Item>>, String> {
    let mut r = reader(xml)?;
    let mut items = Vec::new();
    let mut current: Option<Item> = None;
    let mut field: Option<String> = None;
    let mut saw_rss = false;
    let mut buf = Vec::new();
    loop {
        match r.read_event_into(&mut buf) {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let is_start = matches!(event, Event::Start(_));
                let (Event::Start(e) | Event::Empty(e)) = event else {
                    unreachable!()
                };
                if let Some((code, description)) = error_of(&e) {
                    return Ok(Answer::Error { code, description });
                }
                let name = local(e.name().as_ref()).to_owned();
                match (name.as_str(), current.as_mut()) {
                    ("rss" | "channel", _) => saw_rss = true,
                    ("item", None) if is_start => current = Some(Item::default()),
                    ("enclosure", Some(item)) => {
                        if item.link.is_empty() {
                            item.link = attr(&e, "url").unwrap_or_default();
                        }
                        if item.size.is_none() {
                            item.size = attr(&e, "length").and_then(|l| l.parse().ok());
                        }
                    }
                    ("attr", Some(item)) => {
                        let value = attr(&e, "value").unwrap_or_default();
                        let num = || value.parse().ok();
                        match attr(&e, "name").unwrap_or_default().as_str() {
                            "size" => item.size = item.size.or_else(|| value.parse().ok()),
                            "category" => {
                                if let Some(c) = num() {
                                    item.categories.push(c);
                                }
                            }
                            "imdb" | "imdbid" => {
                                let digits: String =
                                    value.chars().filter(char::is_ascii_digit).collect();
                                if !digits.is_empty() {
                                    item.imdb = Some(format!("tt{digits:0>7}"));
                                }
                            }
                            "tvdbid" => item.tvdb = value.parse().ok(),
                            "tvmazeid" => item.tvmaze = value.parse().ok(),
                            "season" => {
                                item.season = value.trim_start_matches(['S', 's']).parse().ok();
                            }
                            "episode" => {
                                item.episode = value.trim_start_matches(['E', 'e']).parse().ok();
                            }
                            "seeders" => item.seeders = num(),
                            "peers" => item.peers = num(),
                            "grabs" => item.grabs = num(),
                            "magneturl" => item.magnet = Some(value),
                            "infohash" => item.info_hash = Some(value.to_lowercase()),
                            _ => {}
                        }
                    }
                    ("title" | "guid" | "link" | "size" | "pubDate", Some(_)) if is_start => {
                        field = Some(name);
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if let (Some(f), Some(item)) = (field.as_deref(), current.as_mut()) {
                    set_field(item, f, t.xml10_content().into_owned());
                }
            }
            Ok(Event::CData(t)) => {
                if let (Some(f), Some(item)) = (field.as_deref(), current.as_mut()) {
                    set_field(item, f, t.xml10_content().into_owned());
                }
            }
            Ok(Event::GeneralRef(g)) => {
                // `&amp;` inside a link arrives as its own event.
                if let (Some(f), Some(item)) = (field.as_deref(), current.as_mut()) {
                    let text = match g.resolve_char_ref() {
                        Ok(Some(c)) => c.to_string(),
                        _ => match &*g {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => "",
                        }
                        .to_owned(),
                    };
                    set_field(item, f, text);
                }
            }
            Ok(Event::End(e)) => {
                let name = local(e.name().as_ref()).to_owned();
                if name == "item" {
                    if let Some(item) = current.take()
                        && !item.title.is_empty()
                        && items.len() < MAX_ITEMS
                    {
                        items.push(item);
                    }
                } else if field.as_deref() == Some(name.as_str()) {
                    field = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("invalid XML: {e}")),
            _ => {}
        }
        buf.clear();
    }
    if !saw_rss {
        return Err("no <rss> element".into());
    }
    Ok(Answer::Ok(items))
}

/// Text arrives in pieces (entities split it), so fields append.
fn set_field(item: &mut Item, field: &str, text: String) {
    let target = match field {
        "title" => &mut item.title,
        "guid" => &mut item.guid,
        "link" => &mut item.link,
        "pubDate" => {
            item.pub_date
                .get_or_insert_with(String::new)
                .push_str(&text);
            return;
        }
        "size" => {
            if item.size.is_none() {
                item.size = text.trim().parse().ok();
            }
            return;
        }
        _ => return,
    };
    if target.len() < 2048 {
        target.push_str(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<caps>
  <server version="1.0" title="Test"/>
  <limits max="100" default="50"/>
  <searching>
    <search available="yes" supportedParams="q"/>
    <tv-search available="yes" supportedParams="q,season,ep,tvdbid,tvmazeid"/>
    <movie-search available="yes" supportedParams="q,imdbid"/>
  </searching>
  <categories>
    <category id="2000" name="Movies"><subcat id="2040" name="Movies/HD"/></category>
    <category id="5000" name="TV"/>
  </categories>
</caps>"#;

    const ITEMS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/">
<channel>
  <item>
    <title>Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST</title>
    <guid isPermaLink="false">abc123</guid>
    <link>http://idx.test/api?t=get&amp;id=abc123&amp;apikey=SECRET</link>
    <pubDate>Mon, 09 Nov 2026 10:00:00 +0000</pubDate>
    <enclosure url="http://idx.test/api?t=get&amp;id=abc123&amp;apikey=SECRET" length="1234" type="application/x-nzb"/>
    <newznab:attr name="category" value="2000"/>
    <newznab:attr name="category" value="2040"/>
    <newznab:attr name="imdb" value="1254207"/>
  </item>
  <item>
    <title><![CDATA[Show.S01E02.German.720p.WEB.h264-SYMTEST]]></title>
    <guid>def</guid>
    <link>magnet:?xt=urn:btih:ABCDEF</link>
    <torznab:attr name="seeders" value="12"/>
    <torznab:attr name="season" value="1"/>
    <torznab:attr name="episode" value="2"/>
    <torznab:attr name="size" value="999"/>
  </item>
</channel>
</rss>"#;

    #[test]
    fn caps_and_items() {
        let Answer::Ok(caps) = parse_caps(CAPS.as_bytes()).unwrap() else {
            panic!()
        };
        assert!(caps.search && caps.movie_param("imdbid") && caps.tv_param("tvmazeid"));
        assert_eq!(caps.limit_max, Some(100));
        assert_eq!(caps.categories.len(), 3);
        let Answer::Ok(items) = parse_items(ITEMS.as_bytes()).unwrap() else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].link,
            "http://idx.test/api?t=get&id=abc123&apikey=SECRET"
        );
        assert_eq!(items[0].size, Some(1234));
        assert_eq!(items[0].imdb.as_deref(), Some("tt1254207"));
        assert_eq!(items[0].categories, vec![2000, 2040]);
        assert_eq!(items[1].title, "Show.S01E02.German.720p.WEB.h264-SYMTEST");
        assert_eq!(
            (items[1].season, items[1].episode, items[1].seeders),
            (Some(1), Some(2), Some(12))
        );
        assert_eq!(items[1].size, Some(999));
    }

    #[test]
    fn errors_and_garbage() {
        let err = r#"<?xml version="1.0"?><error code="500" description="Request limit reached"/>"#;
        assert_eq!(
            parse_items(err.as_bytes()).unwrap(),
            Answer::Error {
                code: 500,
                description: "Request limit reached".into()
            }
        );
        assert!(is_limit_error(500) && is_credentials_error(100));
        assert!(parse_items(b"<html>nope</html>").is_err());
        assert!(parse_caps(b"not xml <<<").is_err());
    }
}
