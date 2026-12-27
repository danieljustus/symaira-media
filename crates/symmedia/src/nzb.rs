//! NZB files (M2b; NZB 1.1 DTD): which articles make up which file. Parsed once when a release
//! is handed to the built-in Usenet engine; errors are messages for the download's error line.

use quick_xml::events::Event;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// 1-based position in the file.
    pub number: u32,
    /// Size of the article as posted (encoded), for progress.
    pub bytes: u64,
    /// Without angle brackets.
    pub message_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub subject: String,
    pub groups: Vec<String>,
    /// Sorted by number, one per number.
    pub segments: Vec<Segment>,
}

impl File {
    /// The file name: the quoted part of the subject (`[1/9] - "a.rar" yEnc (1/14)`), else the
    /// subject without the trailing `yEnc (x/y)` or `(x/y)`.
    pub fn name(&self) -> String {
        if let Some(quoted) = self.quoted_name() {
            return quoted.to_owned();
        }
        let s = self.subject.as_str();
        let s = s.find(" yEnc").map_or(s, |at| &s[..at]).trim();
        let number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        let counter = |c: &str| {
            c.split_once('/')
                .is_some_and(|(x, y)| number(x) && number(y))
        };
        let bare = s.strip_suffix(')').and_then(|s| s.rsplit_once('('));
        let name = bare.filter(|(_, c)| counter(c)).map_or(s, |(name, _)| name);
        name.trim().to_owned()
    }

    /// The file name when the subject tells it for sure: quoted, or nothing else is in it.
    pub fn told_name(&self) -> Option<String> {
        let name = self.name();
        let extension = |n: &str| {
            n.rsplit_once('.').is_some_and(|(_, e)| {
                (2..=4).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        };
        let alone = !name.contains(char::is_whitespace) && extension(&name);
        (alone || self.quoted_name().is_some()).then_some(name)
    }

    /// The last quoted part of the subject: posters that quote the release first name the
    /// file second (`"Name" - "Name.part35.rar" yEnc (1/66)`; TestFlight feedback
    /// ANf5IXZJo2SGtXLhXHL3gIU). With the first one, every file of the post had one name.
    pub fn quoted_name(&self) -> Option<&str> {
        let parts: Vec<&str> = self.subject.split('"').collect();
        // Odd parts are quoted; the last part has no closing quote.
        parts[..parts.len() - 1]
            .iter()
            .skip(1)
            .step_by(2)
            .map(|q| q.trim())
            .rfind(|q| !q.is_empty())
    }

    pub fn bytes(&self) -> u64 {
        self.segments.iter().map(|s| s.bytes).sum()
    }

    /// PAR2 files; repair volumes (`.volNN+NN.par2`) are only fetched when needed.
    pub fn is_par2(&self) -> bool {
        self.name().to_ascii_lowercase().ends_with(".par2")
    }

    pub fn is_repair_volume(&self) -> bool {
        let n = self.name().to_ascii_lowercase();
        n.ends_with(".par2") && n.contains(".vol")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Nzb {
    pub files: Vec<File>,
    /// `<meta type="password">`, in the order given: what may open an encrypted archive.
    pub passwords: Vec<String>,
}

impl Nzb {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(File::bytes).sum()
    }
}

const MAX_FILES: usize = 10_000;
const MAX_PASSWORDS: usize = 8;
const MAX_PASSWORD: usize = 256;
const MAX_SEGMENTS: usize = 2_000_000;

#[derive(PartialEq)]
enum In {
    Nothing,
    Group,
    Segment,
    Password,
}

/// Adds a password to those to try: once each, bounded.
pub fn add_password(passwords: &mut Vec<String>, password: &str) {
    let password = password.trim();
    if !password.is_empty()
        && password.len() <= MAX_PASSWORD
        && passwords.len() < MAX_PASSWORDS
        && passwords.iter().all(|p| p != password)
    {
        passwords.push(password.to_owned());
    }
}

/// A release name without the `{{password}}` posters append to it, and that password.
pub fn split_password(name: &str) -> (String, Option<&str>) {
    let Some((open, close)) = name.find("{{").zip(name.rfind("}}")) else {
        return (name.to_owned(), None);
    };
    if close < open + 2 {
        return (name.to_owned(), None);
    }
    let rest = format!("{}{}", &name[..open], &name[close + 2..]);
    (rest.trim().to_owned(), Some(&name[open + 2..close]))
}

fn attr(e: &quick_xml::events::BytesStart<'_>, key: &str) -> Result<Option<String>, String> {
    for a in e.attributes() {
        let a = a.map_err(|e| format!("NZB: {e}"))?;
        if a.key.as_ref() == key {
            let v = a
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|e| format!("NZB: {e}"))?;
            return Ok(Some(v.into_owned()));
        }
    }
    Ok(None)
}

pub fn parse(xml: &[u8]) -> Result<Nzb, String> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut nzb = Nzb::default();
    let mut text = String::new();
    let mut inside = In::Nothing;
    let mut pending: Option<(u32, u64)> = None;
    let mut seen_root = false;
    let mut segments = 0usize;
    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("NZB is not valid XML: {e}"))?;
        match event {
            Event::Start(e) => match e.local_name().as_ref() {
                "nzb" => seen_root = true,
                "file" => {
                    if nzb.files.len() >= MAX_FILES {
                        return Err("NZB has too many files".into());
                    }
                    nzb.files.push(File {
                        subject: attr(&e, "subject")?.unwrap_or_default(),
                        groups: Vec::new(),
                        segments: Vec::new(),
                    });
                }
                "group" => (inside, text) = (In::Group, String::new()),
                "segment" => {
                    let number = attr(&e, "number")?
                        .and_then(|n| n.trim().parse().ok())
                        .filter(|n| *n > 0)
                        .ok_or("NZB segment without a number")?;
                    let bytes = attr(&e, "bytes")?
                        .and_then(|n| n.trim().parse().ok())
                        .unwrap_or(0);
                    pending = Some((number, bytes));
                    (inside, text) = (In::Segment, String::new());
                }
                "meta" if attr(&e, "type")?.as_deref() == Some("password") => {
                    (inside, text) = (In::Password, String::new());
                }
                _ => {}
            },
            Event::Text(t) if inside != In::Nothing => {
                text.push_str(&t.xml10_content());
            }
            Event::GeneralRef(r) if inside != In::Nothing => {
                // Entities split the text (`&amp;` in a message id).
                let resolved = match r.resolve_char_ref() {
                    Ok(Some(c)) => c.to_string(),
                    _ => match &*r {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        other => return Err(format!("NZB: unknown entity &{other:.20};")),
                    }
                    .to_owned(),
                };
                text.push_str(&resolved);
            }
            Event::End(e) => match e.local_name().as_ref() {
                "group" if inside == In::Group => {
                    if let Some(f) = nzb.files.last_mut() {
                        f.groups.push(text.trim().to_owned());
                    }
                    inside = In::Nothing;
                }
                "segment" if inside == In::Segment => {
                    let (number, bytes) = pending.take().unwrap_or((0, 0));
                    let id = text.trim().trim_start_matches('<').trim_end_matches('>');
                    if id.is_empty() || id.contains(['\r', '\n', ' ']) || !id.contains('@') {
                        return Err(format!("NZB has a bad message id: {id:.80}"));
                    }
                    let file = nzb.files.last_mut().ok_or("NZB segment outside a file")?;
                    segments += 1;
                    if segments > MAX_SEGMENTS {
                        return Err("NZB has too many segments".into());
                    }
                    file.segments.push(Segment {
                        number,
                        bytes,
                        message_id: id.to_owned(),
                    });
                    inside = In::Nothing;
                }
                "meta" if inside == In::Password => {
                    add_password(&mut nzb.passwords, &text);
                    inside = In::Nothing;
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !seen_root {
        return Err("not an NZB file".into());
    }
    for f in &mut nzb.files {
        f.segments.sort_by_key(|s| s.number);
        // Reposts list a number twice; the first one wins.
        f.segments.dedup_by_key(|s| s.number);
    }
    nzb.files.retain(|f| !f.segments.is_empty());
    if nzb.files.is_empty() {
        return Err("NZB lists no articles".into());
    }
    Ok(nzb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_segments_names_and_password() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE nzb PUBLIC "-//newzBin//DTD NZB 1.1//EN" "http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd">
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
 <head><meta type="title">Film</meta><meta type="password">geheim &amp; mehr</meta>
   <meta type="password">zweites</meta><meta type="password">zweites</meta></head>
 <file poster="p" date="1" subject="[1/3] - &quot;Film.part1.rar&quot; yEnc (1/2)">
  <groups><group>alt.binaries.test</group></groups>
  <segments>
   <segment bytes="200" number="2">b@x</segment>
   <segment bytes="100" number="1">&lt;a&amp;1@x&gt;</segment>
   <segment bytes="100" number="1">dup@x</segment>
  </segments>
 </file>
 <file subject="Film.vol00+01.par2 yEnc (1/1)"><groups/><segments>
   <segment bytes="5" number="1">c@x</segment></segments></file>
 <file subject="leer"><segments/></file>
</nzb>"#;
        let nzb = parse(xml).unwrap();
        assert_eq!(nzb.passwords, ["geheim & mehr", "zweites"]);
        assert_eq!(nzb.files.len(), 2, "empty files are dropped");
        let f = &nzb.files[0];
        assert_eq!(f.name(), "Film.part1.rar");
        assert_eq!(f.groups, ["alt.binaries.test"]);
        let ids: Vec<_> = f
            .segments
            .iter()
            .map(|s| (s.number, s.message_id.as_str()))
            .collect();
        assert_eq!(ids, [(1, "a&1@x"), (2, "b@x")]);
        assert_eq!(nzb.bytes(), 305);
        assert_eq!(nzb.files[1].name(), "Film.vol00+01.par2");
        assert!(nzb.files[1].is_repair_volume() && !f.is_par2());
    }

    #[test]
    fn release_then_file_in_quotes_names_the_file() {
        let file = |subject: &str| File {
            subject: subject.into(),
            groups: Vec::new(),
            segments: Vec::new(),
        };
        let f = file(r#"[12/82] - "Film.2022.German" - "Film.2022.German.part35.rar" yEnc (1/66)"#);
        assert_eq!(f.name(), "Film.2022.German.part35.rar");
        let par = file(r#""Film.2022.German" - "Film.2022.German.vol015+016.par2" yEnc (1/65)"#);
        assert!(par.is_repair_volume());
        assert_eq!(file(r#""a.rar" - "" yEnc"#).name(), "a.rar");
        assert_eq!(file(r#"x "a.rar" "unclosed yEnc"#).name(), "a.rar");
        assert_eq!(file("plain.mkv yEnc (1/2)").quoted_name(), None);
    }

    /// Without quotes a counter at the end hid the extension: the server fetched all repair
    /// volumes of such posts and took them for data.
    #[test]
    fn a_name_without_quotes_ends_before_its_counter() {
        let file = |subject: &str| File {
            subject: subject.into(),
            groups: Vec::new(),
            segments: Vec::new(),
        };
        let told = |subject: &str| file(subject).told_name();
        assert_eq!(
            told("film.2010-hd.mkv (1/0)").as_deref(),
            Some("film.2010-hd.mkv")
        );
        assert_eq!(told("film.mkv yEnc (1/550)").as_deref(), Some("film.mkv"));
        assert_eq!(
            told(r#""My film.mkv" (1/9)"#).as_deref(),
            Some("My film.mkv")
        );
        assert!(file("film.mkv.vol003+004.par2 (1/0)").is_repair_volume());
        assert!(file("film.mkv.par2 (1/0)").is_par2());
        // Nothing sure: the yEnc header says it.
        for unsure in [
            "a1b2c3 (1/7)",
            "[1/9] My film.mkv (1/7)",
            "Film (2010)",
            "(1/2)",
            "",
        ] {
            assert_eq!(told(unsure), None, "{unsure}");
        }
        assert_eq!(file("Film (2010)").name(), "Film (2010)");
        assert_eq!(file("Film (1/a)").name(), "Film (1/a)");
    }

    #[test]
    fn contract_fixture_parses() {
        // Written by tests/contract/make_fixtures.py (same shape as the contract NZBs).
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="symaira" date="0" subject="[Sintel] - &quot;Sintel.mkv&quot; yEnc (1/2)"><groups><group>alt.binaries.symaira.test</group></groups><segments><segment bytes="65000" number="1">0a@symaira.test</segment><segment bytes="300" number="2">0b@symaira.test</segment></segments></file></nzb>"#;
        let nzb = parse(xml).unwrap();
        assert_eq!(nzb.files[0].name(), "Sintel.mkv");
        assert_eq!(nzb.files[0].segments.len(), 2);
    }

    #[test]
    fn a_password_in_the_release_name_is_split_off() {
        assert_eq!(
            split_password("Film.2026.1080p{{ge{}heim}}"),
            ("Film.2026.1080p".to_owned(), Some("ge{}heim"))
        );
        for plain in ["Film.2026", "Film{{", "}}{{x", "Film}"] {
            assert_eq!(split_password(plain), (plain.to_owned(), None));
        }
        let mut all = Vec::new();
        for p in ["a", " a ", "", "b", &"x".repeat(MAX_PASSWORD + 1)] {
            add_password(&mut all, p);
        }
        assert_eq!(all, ["a", "b"]);
        (0..20).for_each(|i| add_password(&mut all, &i.to_string()));
        assert_eq!(all.len(), MAX_PASSWORDS);
    }

    #[test]
    fn rejects_junk() {
        assert!(parse(b"<html><body>Not found</body></html>").is_err());
        assert!(parse(b"<nzb><file subject=\"x\"><segments><segment number=\"1\">no-at</segment></segments></file></nzb>").is_err());
        assert!(parse(b"<nzb><file subject=\"x\"><segments><segment>a@b</segment></segments></file></nzb>").is_err());
        assert!(parse(b"<nzb></nzb>").is_err());
        assert!(parse(b"<nzb><file").is_err());
    }
}
