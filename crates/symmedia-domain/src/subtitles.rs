//! Text subtitles as WebVTT (R12), without IO: what SubRip and ASS lines look like on screen,
//! names of subtitle files beside a video, and which track to show without being asked.

use serde::{Deserialize, Serialize};

/// One subtitle, in seconds of the source file.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    /// WebVTT cue text, already escaped.
    pub text: String,
    /// Stands at the top of the picture (`{\an8}`), because something else is at the bottom.
    pub top: bool,
}

/// A subtitle track to choose in the player.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Track {
    /// Names the track in the addresses of one playback.
    pub id: u32,
    /// BCP 47 (`de`); `None` when the file does not say.
    pub language: Option<String>,
    /// Shown in the player's menu, unique within a file.
    pub name: String,
    /// Only what viewers of the dubbed film need: signs and foreign dialogue.
    pub forced: bool,
    /// For the deaf and hard of hearing: sounds and speakers too.
    pub sdh: bool,
}

/// Which subtitles a player wants listed. One that does not ask gets none: older apps store films
/// for the road without them, and a player stops at a listed track that was not stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wanted {
    #[default]
    None,
    /// Those in a language of the profile; a download takes every one of them along.
    Own,
    All,
    /// Named beside the playlist instead of in it: a web page loads the text itself.
    Apart,
}

/// The track that shows without being asked: subtitles in a language of the profile when the sound
/// is in none of them, otherwise the forced ones in the language of the sound. `languages` and
/// `audio` are the primary parts of BCP 47 tags.
pub fn initial(tracks: &[Track], audio: Option<&str>, languages: &[String]) -> Option<u32> {
    let audio = audio?;
    let of = |t: &&Track, language: &str| {
        t.language.as_deref().and_then(|l| l.split('-').next()) == Some(language)
    };
    if !languages.is_empty() && !languages.iter().any(|l| l == audio) {
        let full = languages.iter().find_map(|l| {
            let own = || tracks.iter().filter(|t| !t.forced && of(t, l));
            own().find(|t| !t.sdh).or_else(|| own().next())
        });
        if let Some(track) = full {
            return Some(track.id);
        }
    }
    tracks
        .iter()
        .find(|t| t.forced && of(t, audio))
        .map(|t| t.id)
}

fn push_escaped(out: &mut String, c: char) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '\r' => {}
        c => out.push(c),
    }
}

/// Lines without trailing blanks; an empty line would end the cue.
fn trimmed(text: &str) -> String {
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim_start().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `\an7` to `\an9` in the braces of a style override.
fn is_top(overrides: &str) -> bool {
    overrides
        .split('\\')
        .any(|t| matches!(t.trim(), "an7" | "an8" | "an9"))
}

/// References WebVTT knows; anything else after `&` is text.
const REFERENCES: [&str; 6] = ["&amp;", "&lt;", "&gt;", "&nbsp;", "&lrm;", "&rlm;"];

/// `i`, `/font`, `c.yellow` or a WebVTT time inside the text; not `3 a--` as in "I <3 you".
fn is_tag(inner: &str) -> bool {
    inner.starts_with(|c: char| c == '/' || c.is_ascii_alphabetic())
        || (inner.contains(':')
            && inner
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b':' | b'.')))
}

/// SubRip (and WebVTT) text as WebVTT cue text: italics, bold and underline stay, other tags and
/// style overrides go. The flag says whether the lines stand at the top.
pub fn srt_text(raw: &str) -> (String, bool) {
    let mut out = String::with_capacity(raw.len());
    let mut top = false;
    let mut rest = raw;
    // Beyond the last `}` no override block can close: searching the rest of the text for every
    // unclosed `{` would make the work grow with the square of the text's length.
    let last_close = raw.rfind('}').map(|i| i + 1).unwrap_or(0);
    while let Some(c) = rest.chars().next() {
        if c == '{'
            && raw.len() - rest.len() < last_close
            && rest[1..].starts_with('\\')
            && let Some(end) = rest.find('}')
        {
            top |= is_top(&rest[1..end]);
            rest = &rest[end + 1..];
            continue;
        }
        if c == '<'
            && let Some(end) = rest[1..].find(['<', '>']).map(|i| i + 1)
            && rest[end..].starts_with('>')
            && is_tag(&rest[1..end])
        {
            let tag = rest[1..end].trim().to_ascii_lowercase();
            if matches!(tag.as_str(), "i" | "b" | "u" | "/i" | "/b" | "/u") {
                out.push_str(&format!("<{tag}>"));
            }
            rest = &rest[end + 1..];
            continue;
        }
        if c == '&'
            && let Some(known) = REFERENCES.iter().find(|r| rest.starts_with(**r))
        {
            out.push_str(known);
            rest = &rest[known.len()..];
            continue;
        }
        push_escaped(&mut out, c);
        rest = &rest[c.len_utf8()..];
    }
    (trimmed(&out), top)
}

/// Text field of an ASS or SSA dialogue line as WebVTT cue text: line breaks and italics stay,
/// drawings and every other style go.
pub fn ass_text(raw: &str) -> (String, bool) {
    let mut out = String::with_capacity(raw.len());
    let (mut top, mut italic, mut drawing) = (false, false, false);
    let mut rest = raw;
    // As in `srt_text`: no closing brace left means no more blocks, without searching again.
    let last_close = raw.rfind('}').map(|i| i + 1).unwrap_or(0);
    while let Some(c) = rest.chars().next() {
        if c == '{'
            && raw.len() - rest.len() < last_close
            && let Some(end) = rest.find('}')
        {
            let overrides = &rest[1..end];
            top |= is_top(overrides);
            for tag in overrides.split('\\').skip(1).map(str::trim) {
                let want = match tag {
                    "i1" => true,
                    "i0" | "i" | "r" => false,
                    _ => {
                        if let Some(n) = tag.strip_prefix('p').and_then(|n| n.parse::<u8>().ok()) {
                            drawing = n > 0;
                        }
                        continue;
                    }
                };
                if want != italic {
                    out.push_str(if want { "<i>" } else { "</i>" });
                    italic = want;
                }
            }
            rest = &rest[end + 1..];
            continue;
        }
        if c == '\\'
            && let Some(next) = rest[1..].chars().next()
            && matches!(next, 'N' | 'n' | 'h')
        {
            out.push(if next == 'h' { ' ' } else { '\n' });
            rest = &rest[2..];
            continue;
        }
        if !drawing {
            push_escaped(&mut out, c);
        }
        rest = &rest[c.len_utf8()..];
    }
    if italic {
        out.push_str("</i>");
    }
    (trimmed(&out), top)
}

/// The text field of an ASS line as Matroska stores it: after `ReadOrder, Layer, Style, Name,
/// MarginL, MarginR, MarginV, Effect`.
pub fn ass_field(block: &str) -> Option<&str> {
    block.splitn(9, ',').nth(8)
}

/// `01:02:03,456`, `02:03.456`: seconds.
fn clock(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let mut seconds = 0.0;
    for (i, part) in parts.iter().enumerate() {
        let value: f64 = part.trim().replace(',', ".").parse().ok()?;
        let last = i + 1 == parts.len();
        if !value.is_finite() || value < 0.0 || (!last && value.fract() != 0.0) {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    Some(seconds)
}

/// Start and end of a cue's timing line; settings behind the end are left out.
fn timing(line: &str) -> Option<(f64, f64)> {
    let (start, end) = line.split_once("-->")?;
    let (start, end) = (clock(start.trim())?, clock(end.split_whitespace().next()?)?);
    (end > start).then_some((start, end))
}

/// Cues of a SubRip or WebVTT file, in order of their start.
pub fn parse(text: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((start, end)) = timing(line) else {
            continue;
        };
        let mut body: Vec<&str> = Vec::new();
        while let Some(next) = lines.peek() {
            if next.trim().is_empty() {
                break;
            }
            if next.contains("-->") {
                // No blank line before the next cue: its number is the last line here.
                body.pop_if(|l| l.trim().bytes().all(|b| b.is_ascii_digit()));
                break;
            }
            body.push(next);
            lines.next();
        }
        let (text, top) = srt_text(&body.join("\n"));
        if !text.is_empty() {
            cues.push(Cue {
                start,
                end,
                text,
                top,
            });
        }
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    cues
}

/// Characters of Windows-1252 between 0x80 and 0x9F; the rest equals Latin-1.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// Text of a subtitle file: UTF-8, UTF-16 with a byte order mark, otherwise Windows-1252, which
/// older Western files use.
pub fn decode(bytes: &[u8]) -> String {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => String::from_utf16le_lossy(rest),
        [0xFE, 0xFF, rest @ ..] => String::from_utf16be_lossy(rest),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes
                .iter()
                .map(|b| match b {
                    0x80..=0x9F => WINDOWS_1252[usize::from(b - 0x80)],
                    b => char::from(*b),
                })
                .collect(),
        },
    }
}

/// `01:02:03.456` for WebVTT.
fn stamp(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// WebVTT with every cue that shows between `from` and `to`. `offset` is how far the time in the
/// media segments runs ahead of the source's; players line both up by the header.
pub fn webvtt(cues: &[Cue], from: f64, to: f64, offset: f64) -> String {
    let mut out = format!(
        "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:{},LOCAL:00:00:00.000\n",
        (offset * 90_000.0).round() as u64
    );
    for cue in cues.iter().filter(|c| c.end > from && c.start < to) {
        out.push_str(&format!(
            "\n{} --> {}{}\n{}\n",
            stamp(cue.start),
            stamp(cue.end),
            if cue.top { " line:0" } else { "" },
            cue.text
        ));
    }
    out
}

/// What the name of a subtitle file beside a video says (`Film.de.forced.srt`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beside<'a> {
    /// Language as written: `de`, `ger`, `pt-BR`.
    pub language: Option<&'a str>,
    pub forced: bool,
    pub sdh: bool,
}

/// Reads the name of a file next to the video `stem`: the same name, then language and flags
/// between dots, the convention Jellyfin, Plex and Bazarr share. `None` for any other file.
pub fn beside<'a>(stem: &str, name: &'a str) -> Option<Beside<'a>> {
    let (own, extension) = name.rsplit_once('.')?;
    if !["srt", "vtt"]
        .iter()
        .any(|e| extension.eq_ignore_ascii_case(e))
    {
        return None;
    }
    let marks = match own.strip_prefix(stem)? {
        "" => "",
        rest => rest.strip_prefix('.')?,
    };
    let is = |mark: &str, words: &[&str]| words.iter().any(|w| mark.eq_ignore_ascii_case(w));
    let language = |mark: &str| {
        let code = mark.split(['-', '_']).next().unwrap_or(mark);
        (2..=3).contains(&code.len())
            && code.bytes().all(|b| b.is_ascii_alphabetic())
            && !is(mark, &["cc", "sdh"])
    };
    let mut found = Beside {
        language: None,
        forced: false,
        sdh: false,
    };
    // `hi` is Hindi on its own and "hearing impaired" next to another language.
    let hindi = !marks
        .split('.')
        .any(|m| language(m) && !m.eq_ignore_ascii_case("hi"));
    for mark in marks.split('.').filter(|m| !m.is_empty()) {
        if is(mark, &["forced", "foreign"]) {
            found.forced = true;
        } else if is(mark, &["sdh", "cc"]) || (!hindi && is(mark, &["hi"])) {
            found.sdh = true;
        } else if found.language.is_none() && language(mark) {
            found.language = Some(mark);
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u32, language: &str, forced: bool, sdh: bool) -> Track {
        Track {
            id,
            language: Some(language.into()),
            name: format!("{language} {id}"),
            forced,
            sdh,
        }
    }

    #[test]
    fn subtitles_show_by_themselves_only_for_foreign_sound_or_when_forced() {
        let tracks = [
            track(0, "de", true, false),
            track(1, "de", false, true),
            track(2, "de", false, false),
            track(3, "en", false, false),
        ];
        let own = ["de".to_owned(), "en".to_owned()];
        // Understood sound: only what the dub leaves untranslated.
        assert_eq!(initial(&tracks, Some("de"), &own), Some(0));
        assert_eq!(initial(&tracks, Some("en"), &own), None);
        // Foreign sound: the first language of the profile, plain before SDH.
        assert_eq!(initial(&tracks, Some("ja"), &own), Some(2));
        assert_eq!(initial(&tracks[..2], Some("ja"), &own), Some(1));
        assert_eq!(initial(&tracks, Some("ja"), &["fr".to_owned()]), None);
        let brazilian = [track(5, "pt-BR", false, false)];
        assert_eq!(initial(&brazilian, Some("en"), &["pt".to_owned()]), Some(5));
        // Nothing is known about the sound or the person: nothing appears.
        assert_eq!(initial(&tracks, None, &own), None);
        assert_eq!(initial(&tracks, Some("en"), &[]), None);
    }

    #[test]
    fn subrip_text_keeps_simple_tags_and_escapes_the_rest() {
        let (text, top) = srt_text(
            "<i>Größe</i> & <font color=\"#fff\">Übermut</font>\r\n\r\n1 < 2 <3 a --> b &amp; <B>x</B><00:01.5>",
        );
        assert_eq!(
            text,
            "<i>Größe</i> &amp; Übermut\n1 &lt; 2 &lt;3 a --&gt; b &amp; <b>x</b>"
        );
        assert!(!top);
        assert_eq!(srt_text(r"{\an8}Oben {y}"), ("Oben {y}".into(), true));
        assert_eq!(srt_text("{offen").0, "{offen");
    }

    #[test]
    fn ass_text_keeps_breaks_and_italics_only() {
        let line = r"3,0,Default,,0,0,0,,{\i1\b1}Hallo,{\i0} du\NZeile\h2{\p1}m 0 0 l 10 10{\p0}!";
        assert_eq!(
            ass_text(ass_field(line).unwrap()),
            ("<i>Hallo,</i> du\nZeile 2!".into(), false)
        );
        assert_eq!(
            ass_text(r"{\an8\i1}Schild"),
            ("<i>Schild</i>".into(), true),
            "an open italic closes"
        );
        assert_eq!(ass_field("3,0,Default"), None);
    }

    #[test]
    fn subtitle_files_become_cues() {
        let cues = parse(
            "\u{feff}1\r\n00:00:01,500 --> 00:00:03,000 X1:10\r\nEins\r\nZwei\r\n\r\n\
             3\n01:00:00,000 --> 01:00:01,000\nohne Leerzeile\n4\n00:10.250 --> 00:12.000 line:0\nWebVTT\n\n\
             5\n00:00:09,000 --> 00:00:08,000\nrückwärts\n\n6\n00:00:20,000 --> 00:00:21,000\n\n",
        );
        let short: Vec<_> = cues
            .iter()
            .map(|c| (c.start, c.end, c.text.as_str()))
            .collect();
        assert_eq!(
            short,
            vec![
                (1.5, 3.0, "Eins\nZwei"),
                (10.25, 12.0, "WebVTT"),
                (3600.0, 3601.0, "ohne Leerzeile"),
            ]
        );
    }

    #[test]
    fn segments_hold_every_cue_on_screen() {
        let cue = |start, end, top| Cue {
            start,
            end,
            text: format!("ab {start}"),
            top,
        };
        let cues = [
            cue(1.0, 5.9, false),
            cue(5.0, 7.0, false),
            cue(11.0, 13.5, true),
            cue(12.0, 14.0, false),
        ];
        assert_eq!(
            webvtt(&cues, 6.0, 12.0, 10.0),
            "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\
             \n00:00:05.000 --> 00:00:07.000\nab 5\n\
             \n00:00:11.000 --> 00:00:13.500 line:0\nab 11\n"
        );
        assert_eq!(
            webvtt(&[], 0.0, 6.0, 0.0),
            "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n"
        );
        assert_eq!(stamp(3723.4567), "01:02:03.457");
    }

    #[test]
    fn old_files_are_read_in_their_encoding() {
        assert_eq!(decode("Größe".as_bytes()), "Größe");
        assert_eq!(decode(b"\xef\xbb\xbfGr\xc3\xb6\xc3\x9fe"), "Größe");
        assert_eq!(decode(b"Gr\xf6\xdfe \x84ja\x93"), "Größe „ja“");
        assert_eq!(decode(b"\xff\xfeG\0\xf6\0"), "Gö");
    }

    #[test]
    fn names_beside_a_video_tell_language_and_kind() {
        let read = |name| beside("Film (2010)", name).map(|b| (b.language, b.forced, b.sdh));
        assert_eq!(read("Film (2010).srt"), Some((None, false, false)));
        assert_eq!(read("Film (2010).de.srt"), Some((Some("de"), false, false)));
        assert_eq!(
            read("Film (2010).ger.forced.SRT"),
            Some((Some("ger"), true, false))
        );
        assert_eq!(
            read("Film (2010).en.sdh.srt"),
            Some((Some("en"), false, true))
        );
        assert_eq!(
            read("Film (2010).pt-BR.hi.vtt"),
            Some((Some("pt-BR"), false, true))
        );
        assert_eq!(
            read("Film (2010).hi.srt"),
            Some((Some("hi"), false, false)),
            "Hindi"
        );
        for other in [
            "Film (2010) Extended.de.srt",
            "Film (2010).de.sub",
            "Film (2010).mkv",
            "Anderer Film.de.srt",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }

    /// Unclosed override blocks must not be searched for their end again and again: the work
    /// stays linear in the text's length instead of growing with its square.
    #[test]
    fn unclosed_overrides_cost_linear_time() {
        let raw = "{\\".repeat(400_000);
        for clean in [srt_text, ass_text] {
            let started = std::time::Instant::now();
            let (text, top) = clean(&raw);
            assert!(!top && text == raw, "unclosed blocks stay text, as before");
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "800 KB of unclosed blocks took {:?}",
                started.elapsed()
            );
        }
    }
}
