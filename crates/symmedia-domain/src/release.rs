//! Reading scene release names (M2a phase 3; R04, R37, D29). IO-free.
//!
//! Release names are untrusted text from indexers. The parser never fails: it extracts what the
//! name states and leaves the rest unknown. The decision treats unknown values explicitly, and the
//! import later checks the real file (ffprobe), so a name is a claim, never proof.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vvc,
    Vc1,
    Mpeg2,
    /// MPEG-4 Part 2 (XviD, DivX).
    Mpeg4,
}

impl VideoCodec {
    pub const ALL: [VideoCodec; 7] = [
        Self::H264,
        Self::Hevc,
        Self::Av1,
        Self::Vvc,
        Self::Vc1,
        Self::Mpeg2,
        Self::Mpeg4,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
            Self::Vvc => "vvc",
            Self::Vc1 => "vc1",
            Self::Mpeg2 => "mpeg2",
            Self::Mpeg4 => "mpeg4",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// Where the video comes from, ordered from worst to best.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Cam,
    Telesync,
    Telecine,
    Screener,
    Dvd,
    Tv,
    #[serde(rename = "webrip")]
    WebRip,
    Web,
    #[serde(rename = "bluray")]
    BluRay,
    Remux,
}

impl Source {
    pub const ALL: [Source; 10] = [
        Self::Cam,
        Self::Telesync,
        Self::Telecine,
        Self::Screener,
        Self::Dvd,
        Self::Tv,
        Self::WebRip,
        Self::Web,
        Self::BluRay,
        Self::Remux,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cam => "cam",
            Self::Telesync => "telesync",
            Self::Telecine => "telecine",
            Self::Screener => "screener",
            Self::Dvd => "dvd",
            Self::Tv => "tv",
            Self::WebRip => "webrip",
            Self::Web => "web",
            Self::BluRay => "bluray",
            Self::Remux => "remux",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }

    /// Recorded in the cinema or leaked before release; never wanted by default.
    pub fn is_pre_release(self) -> bool {
        matches!(
            self,
            Self::Cam | Self::Telesync | Self::Telecine | Self::Screener
        )
    }
}

/// The sound format a name states, ordered from worst to best. A claim, like every tag: it may
/// describe the original track only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioFormat {
    /// MP3 or AAC.
    Aac,
    /// Dolby Digital (AC-3).
    Ac3,
    Dts,
    /// Dolby Digital Plus (E-AC-3).
    Eac3,
    /// DTS-HD High Resolution, or "DTS-HD" without a word on which one.
    DtsHd,
    /// DTS-HD Master Audio, DTS:X, TrueHD, FLAC, PCM.
    Lossless,
}

impl AudioFormat {
    pub const ALL: [AudioFormat; 6] = [
        Self::Aac,
        Self::Ac3,
        Self::Dts,
        Self::Eac3,
        Self::DtsHd,
        Self::Lossless,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Ac3 => "ac3",
            Self::Dts => "dts",
            Self::Eac3 => "eac3",
            Self::DtsHd => "dts_hd",
            Self::Lossless => "lossless",
        }
    }
}

/// A dub made from the cinema sound (line) or a microphone (mic); poor quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoorDub {
    Line,
    Mic,
}

/// How the audio languages were found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageEvidence {
    /// The name states the languages.
    Tagged,
    /// No language in the name; international scene names are English then.
    Assumed,
    /// "MULTi": several languages, which ones is unknown until the file is checked.
    Multi,
    /// No language in the name; the indexer serves one language and names it (issue #100).
    Indexer,
    /// No language in the name; the episode title is German (`episode_title_language`), alone
    /// or together with other episodes of the same series from the same indexer.
    EpisodeTitle,
    /// No language in the name, but the wish's German title and "DL": the German scene's mark
    /// for the German dub plus the original (issue #13).
    GermanTitleDl,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub name: String,
    /// Title as written in the name, words separated by single spaces.
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<u32>,
    /// Empty for movies and season packs.
    pub episodes: Vec<u32>,
    /// Vertical resolution stated by the name.
    pub height: Option<u32>,
    pub source: Option<Source>,
    pub video: Option<VideoCodec>,
    pub hdr: bool,
    pub dolby_vision: bool,
    #[serde(default)]
    pub hdr10_plus: bool,
    /// An HDR10, HDR10+ or HLG picture is named, not only Dolby Vision.
    #[serde(default)]
    pub hdr_base: bool,
    /// The best sound the name states.
    #[serde(default)]
    pub audio: Option<AudioFormat>,
    #[serde(default)]
    pub atmos: bool,
    /// Channels when stated: 2 (2.0), 6 (5.1) or 8 (7.1).
    #[serde(default)]
    pub channels: Option<u8>,
    /// Scaled up from a lower resolution, so the stated one is not real.
    #[serde(default)]
    pub upscaled: bool,
    /// Audio languages, ISO 639-2/B.
    pub languages: Vec<String>,
    pub language_evidence: LanguageEvidence,
    /// "DL": the local dub plus the original language.
    pub dual_language: bool,
    /// "DL" as its own tag (not "WEB.DL"); the German scene writes it, "DUAL" and "ML" are
    /// international.
    #[serde(default)]
    pub dl_tag: bool,
    /// Subtitle languages named before "SUBBED"; they say nothing about the audio.
    pub subtitles: Vec<String>,
    pub poor_dub: Option<PoorDub>,
    /// DVD or Blu-ray image, VCD or SVCD: not a playable file.
    pub disc_image: bool,
    /// A 3D tag after the title: both eyes share one frame (side by side or over under).
    #[serde(default)]
    pub stereo_3d: bool,
    /// PROPER, REPACK or RERIP: a fixed release.
    pub fixed: bool,
    pub group: Option<String>,
    /// Words after the episode number up to the first tag, lowercase: the episode's title.
    #[serde(default)]
    pub episode_title: Vec<String>,
}

impl Release {
    /// The height used for rules: stated, else what the source implies.
    pub fn effective_height(&self) -> Option<u32> {
        self.height.or(match self.source {
            Some(Source::Dvd | Source::Tv) => Some(576),
            Some(s) if s.is_pre_release() => Some(480),
            _ => None,
        })
    }

    pub fn is_season_pack(&self) -> bool {
        self.season.is_some() && self.episodes.is_empty()
    }

    /// Whether this is a 3D release of a title known by `names`: a 3D tag, or a title ending
    /// in "3D" or "HOU" that none of the names carries ("Film.3D.German" without a year).
    pub fn is_3d(&self, names: &[String]) -> bool {
        let unnamed = |tag: &str| {
            !names.iter().any(|n| {
                n.split(|c: char| !c.is_alphanumeric())
                    .any(|w| w.eq_ignore_ascii_case(tag))
            })
        };
        self.stereo_3d
            || self.title.rsplit_once(' ').is_some_and(|(_, last)| {
                ["3d", "hou"]
                    .iter()
                    .any(|tag| last.eq_ignore_ascii_case(tag) && unnamed(tag))
            })
    }
}

/// ISO 639-2/B code of one language named in English ("German" from TVmaze), if known here.
pub fn language_code(name: &str) -> Option<&'static str> {
    match language(&name.trim().to_ascii_lowercase())? {
        [one] => Some(one),
        _ => None,
    }
}

fn language(token: &str) -> Option<&'static [&'static str]> {
    Some(match token {
        "german" | "ger" | "deutsch" => &["ger"],
        "english" | "eng" => &["eng"],
        "french" | "truefrench" | "vff" | "vfq" | "vf2" => &["fre"],
        "dutch" | "flemish" => &["dut"],
        "nordic" => &["dan", "nor", "swe", "fin"],
        "danish" => &["dan"],
        "swedish" => &["swe"],
        "norwegian" => &["nor"],
        "finnish" => &["fin"],
        "polish" => &["pol"],
        "czech" => &["cze"],
        "slovak" => &["slo"],
        "hungarian" => &["hun"],
        "spanish" | "castellano" => &["spa"],
        "italian" | "ita" => &["ita"],
        "portuguese" => &["por"],
        "russian" => &["rus"],
        "turkish" => &["tur"],
        "japanese" => &["jpn"],
        "korean" => &["kor"],
        "chinese" => &["chi"],
        _ => return None,
    })
}

fn source(token: &str) -> Option<Source> {
    Some(match token {
        "cam" | "hdcam" | "camrip" => Source::Cam,
        "ts" | "telesync" | "hdts" | "tsrip" => Source::Telesync,
        "tc" | "telecine" => Source::Telecine,
        "scr" | "screener" | "dvdscr" | "dvdscreener" | "bdscr" | "webscreener" => Source::Screener,
        "hdtv" | "pdtv" | "sdtv" | "dsr" | "tvrip" | "hdtvrip" => Source::Tv,
        "dvdrip" | "dvd" | "dvdr" | "dvd5" | "dvd9" | "svcd" | "vcd" => Source::Dvd,
        "webrip" => Source::WebRip,
        "web" | "webdl" | "webhd" => Source::Web,
        "bluray" | "blueray" | "bdrip" | "brrip" | "bdr" | "bd25" | "bd50" | "uhdbd" | "hddvd" => {
            Source::BluRay
        }
        "remux" => Source::Remux,
        _ => return None,
    })
}

fn codec(token: &str) -> Option<VideoCodec> {
    Some(match token {
        "x264" | "h264" | "avc" => VideoCodec::H264,
        "x265" | "h265" | "hevc" => VideoCodec::Hevc,
        "av1" => VideoCodec::Av1,
        "x266" | "h266" | "vvc" | "vvenc" => VideoCodec::Vvc,
        "vc1" => VideoCodec::Vc1,
        "mpeg2" | "svcd" | "vcd" => VideoCodec::Mpeg2,
        "xvid" | "divx" => VideoCodec::Mpeg4,
        _ => return None,
    })
}

fn height(token: &str) -> Option<u32> {
    Some(match token {
        "4320p" => 4320,
        "2160p" | "4k" | "uhd" => 2160,
        "1440p" => 1440,
        "1080p" | "1080i" => 1080,
        "720p" => 720,
        "576p" | "576i" => 576,
        "480p" | "480i" => 480,
        _ => return None,
    })
}

fn year(token: &str) -> Option<i32> {
    if token.len() != 4 {
        return None;
    }
    let y: i32 = token.parse().ok()?;
    (1900..=2099).contains(&y).then_some(y)
}

/// A sound tag of one word, with the channel digits glued to it ("DDP51", or the "DD5" that
/// the separators leave of "DD5.1"). A trailing "D" is the German scene's "dubbed".
fn audio_tag(token: &str) -> Option<(AudioFormat, &str)> {
    use AudioFormat::{Aac, Ac3, Dts, DtsHd, Eac3, Lossless};
    [
        ("dtshdmaster", Lossless),
        ("dtshdma", Lossless),
        ("dtshdhra", DtsHd),
        ("dtshdhr", DtsHd),
        ("dtshd", DtsHd),
        ("dtshr", DtsHd),
        ("dtsma", Lossless),
        ("dtsx", Lossless),
        ("dts:x", Lossless),
        ("dts", Dts),
        ("truehd", Lossless),
        ("flac", Lossless),
        ("lpcm", Lossless),
        ("pcm", Lossless),
        ("mp3", Aac),
        ("eac3", Eac3),
        ("ddplus", Eac3),
        // "DDPA": Dolby Digital Plus with Atmos.
        ("ddpa", Eac3),
        ("ddp", Eac3),
        ("dd", Ac3),
        ("ac3", Ac3),
        ("aac", Aac),
    ]
    .into_iter()
    .find_map(|(prefix, format)| {
        let rest = token.strip_prefix(prefix)?;
        let channels = rest.strip_suffix('d').unwrap_or(rest);
        matches!(channels, "" | "2" | "5" | "7" | "20" | "51" | "71").then_some((format, channels))
    })
}

/// The sound that starts at `i`, also where the separators split it: "AC-3", "E-AC-3",
/// "DTS.HD.MA", "DTS-X".
fn audio_at(tokens: &[&str], i: usize) -> Option<AudioFormat> {
    let next = |n: usize| tokens.get(i + n).copied().unwrap_or("");
    // "MA5.1" glues the channels to "MA".
    let master = |n: usize| matches!(next(n), "ma" | "master" | "x" | "ma2" | "ma5" | "ma7");
    match tokens[i] {
        "ac" if next(1) == "3" => Some(if i > 0 && tokens[i - 1] == "e" {
            AudioFormat::Eac3
        } else {
            AudioFormat::Ac3
        }),
        "dts" if next(1) == "hd" => Some(if master(2) {
            AudioFormat::Lossless
        } else {
            AudioFormat::DtsHd
        }),
        "dts" | "dtshd" if master(1) => Some(AudioFormat::Lossless),
        t => audio_tag(t).map(|(format, _)| format),
    }
}

/// The channel count stated at `i`: "5.1", "7.1", "2.0" (split in two), "DDP5.1" or "6CH".
fn channels_at(tokens: &[&str], i: usize) -> Option<u8> {
    let t = tokens[i];
    let split = |major: &str| match (major, tokens.get(i + 1).copied()) {
        ("2", Some("0")) => Some(2),
        ("5", Some("1")) => Some(6),
        ("7", Some("1")) => Some(8),
        _ => None,
    };
    match t {
        "2ch" => Some(2),
        "6ch" => Some(6),
        "8ch" => Some(8),
        "2" | "5" | "7" => split(t),
        "ma2" | "ma5" | "ma7" => split(&t[2..]),
        _ => match audio_tag(t)?.1 {
            "20" => Some(2),
            "51" => Some(6),
            "71" => Some(8),
            // The separators cut "5.1" after the first digit.
            major => split(major),
        },
    }
}

/// `s01e02`, `s01e02e03`, `s01` and `1x02`.
fn season_episode(token: &str) -> Option<(u32, Vec<u32>)> {
    if let Some(rest) = token.strip_prefix('s') {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() || digits.len() > 3 {
            return None;
        }
        let season = digits.parse().ok()?;
        let mut tail = &rest[digits.len()..];
        let mut episodes = Vec::new();
        while let Some(t) = tail.strip_prefix('e') {
            let d: String = t.chars().take_while(char::is_ascii_digit).collect();
            if d.is_empty() {
                return None;
            }
            episodes.push(d.parse().ok()?);
            tail = &t[d.len()..];
        }
        return tail.is_empty().then_some((season, episodes));
    }
    let (s, e) = token.split_once('x')?;
    if s.is_empty() || s.len() > 2 || e.len() < 2 || e.len() > 3 {
        return None;
    }
    if !s.chars().chain(e.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((s.parse().ok()?, vec![e.parse().ok()?]))
}

/// `e1342`: an episode number without season (daily shows, anime).
fn absolute_episode(token: &str) -> Option<u32> {
    let d = token.strip_prefix('e')?;
    (d.len() >= 2 && d.len() <= 4 && d.chars().all(|c| c.is_ascii_digit()))
        .then(|| d.parse().ok())
        .flatten()
}

/// The 3D layouts that are also ordinary words or names; they count only in context.
fn short_3d(token: &str) -> bool {
    matches!(token, "ou" | "sbs" | "tab")
}

/// Whether a 3D layout starts at `i`: "HSBS", or "H-OU" and "Half-SBS", which the separators
/// split in two. "HOU" is also a name, so like "3D" it never ends a title on its own.
fn layout_3d(tokens: &[&str], i: usize) -> bool {
    match tokens.get(i) {
        Some(&("hsbs" | "halfsbs" | "halfou")) => true,
        Some(&("h" | "half")) => matches!(tokens.get(i + 1), Some(&("ou" | "sbs"))),
        _ => false,
    }
}

/// Whether the token at `i` is a 3D tag that needs no context.
fn tag_3d(tokens: &[&str], i: usize) -> bool {
    matches!(tokens.get(i), Some(&("3d" | "hou"))) || layout_3d(tokens, i)
}

/// A token that only appears among release tags, never as a title word in practice.
fn is_tag(token: &str) -> bool {
    language(token).is_some()
        || source(token).is_some()
        || codec(token).is_some()
        || height(token).is_some()
        || year(token).is_some()
        || season_episode(token).is_some()
        || absolute_episode(token).is_some()
        || audio_tag(token).is_some()
        || matches!(
            token,
            "dl" | "ml"
                | "multi"
                | "dubbed"
                | "subbed"
                | "doku"
                | "uncut"
                | "proper"
                | "repack"
                | "rerip"
                | "internal"
                | "complete"
                | "pal"
                | "ntsc"
                | "hdr"
                | "hdr10"
                | "dv"
                | "ld"
                | "md"
                | "read"
                | "nfo"
                | "limited"
                | "extended"
                | "remastered"
                | "unrated"
                | "retail"
                | "atmos"
                | "dual"
                | "10bit"
                | "hq"
                | "fs"
                | "ws"
                | "dirfix"
                | "nfofix"
                | "final"
                | "redux"
                | "cut"
                | "hlg"
                | "dovi"
                | "hdr10plus"
                | "hdr10p"
                | "upscale"
                | "upscaled"
                | "regraded"
        )
}

const EXTENSIONS: [&str; 6] = [".mkv", ".mp4", ".avi", ".nzb", ".torrent", ".m4v"];

/// Joins tokens that the separators split apart: `h.264`, `web-dl`, `dts-hd`, `blu-ray`.
fn normalize(name: &str) -> String {
    let mut s = name.to_lowercase();
    for (from, to) in [
        ("h.264", "h264"),
        ("h.265", "h265"),
        ("h.266", "h266"),
        ("web-dl", "webdl"),
        ("web-rip", "webrip"),
        ("blu-ray", "bluray"),
        ("dts-hd", "dtshd"),
        ("dd+", "ddp"),
        ("hdr10+", "hdr10plus"),
        ("vc-1", "vc1"),
        ("mpeg-2", "mpeg2"),
    ] {
        s = s.replace(from, to);
    }
    s
}

pub fn parse(name: &str) -> Release {
    let name = name.trim();
    let mut base = name;
    for ext in EXTENSIONS {
        if base.len() > ext.len() && base.to_lowercase().ends_with(ext) {
            base = &base[..base.len() - ext.len()];
        }
    }
    // Fansub style (anime): "[Group] Title 73 [480p]...". The group leads in brackets, the
    // episode is a bare number and the tags follow in brackets, so a trailing "-" ("AC-3") is
    // no group.
    let mut group = None;
    let fansub = base
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .filter(|(g, rest)| !g.trim().is_empty() && g.len() <= 32 && !rest.trim().is_empty());
    if let Some((g, rest)) = fansub {
        group = Some(g.trim().to_owned());
        base = rest.trim_start();
    } else if let Some(i) = base.rfind('-') {
        let tail = &base[i + 1..];
        let lower = tail.to_lowercase();
        // "H-OU" or "3D-SBS" at the end is a tag, not a group.
        let split_3d = short_3d(&lower)
            && base[..i]
                .rsplit(['.', ' ', '_', '-', '[', '('])
                .next()
                .is_some_and(|w| {
                    ["h", "half", "3d"]
                        .iter()
                        .any(|t| w.eq_ignore_ascii_case(t))
                });
        // "AC-3" or "DTS-X" at the very end of a name is the sound, not a group.
        let before = base[..i].to_ascii_lowercase();
        let split_audio =
            (lower == "3" && before.ends_with("ac")) || (lower == "x" && before.ends_with("dts"));
        if !tail.is_empty()
            && !split_audio
            && !split_3d
            && tail.len() <= 32
            && !tail.contains(['.', ' ', '_'])
            && !matches!(lower.as_str(), "dl" | "hd" | "rip" | "ma")
        {
            group = Some(tail.to_owned());
            base = &base[..i];
        }
    }
    let normalized = normalize(base);
    let tokens: Vec<&str> = normalized
        .split(['.', ' ', '_', '-', '[', ']', '(', ')', '+'])
        .filter(|t| !t.is_empty())
        .collect();
    let original: Vec<&str> = {
        // Title words keep their case: split the base the same way, positions match `tokens`
        // because normalization only shortens tag tokens, never title words.
        base.split(['.', ' ', '_', '-', '[', ']', '(', ')', '+'])
            .filter(|t| !t.is_empty())
            .collect()
    };

    // Sound tags the separators split ("AC-3", "E-AC-3", "7.1") are tags as a whole.
    let sound = |i: usize| {
        i < tokens.len() && (audio_at(&tokens, i).is_some() || channels_at(&tokens, i).is_some())
    };
    let next_is_tag = |i: usize| {
        tokens.get(i + 1).is_none_or(|next| {
            is_tag(next) || tag_3d(&tokens, i + 1) || sound(i + 1) || (*next == "e" && sound(i + 2))
        })
    };
    // In a fansub name the first bare number after the title is the absolute episode.
    let bare_episode = |i: usize| {
        let t = tokens[i];
        fansub.is_some()
            && i > 0
            && t.len() <= 4
            && t.chars().all(|c| c.is_ascii_digit())
            && year(t).is_none()
            && next_is_tag(i)
    };
    // A language word is a tag only when another tag follows or it ends the name, so titles
    // like "German.Horror.Story" or episode names like "A.Very.English.Scandal" stay words.
    let is_language_tag = |i: usize| i > 0 && language(tokens[i]).is_some() && next_is_tag(i);
    // Strong markers end the title wherever they are.
    let strong = |i: usize| {
        let t = tokens[i];
        i > 0
            && (is_language_tag(i)
                || season_episode(t).is_some()
                || absolute_episode(t).is_some()
                || bare_episode(i)
                || height(t).is_some()
                || codec(t).is_some()
                || layout_3d(&tokens, i)
                // "3D" alone may belong to the title; next to a layout it is a tag.
                || (t == "3d"
                    && (layout_3d(&tokens, i + 1)
                        || tokens.get(i + 1).is_some_and(|n| short_3d(n) || *n == "hou")))
                || (short_3d(t) && tokens.get(i + 1) == Some(&"3d")))
    };
    // Weak markers are tag words that are also ordinary words ("Web", "Complete", "Dubbed");
    // they end the title only when another tag follows ("Dark.Web.Exposed" stays a title).
    let weak = |i: usize| {
        let t = tokens[i];
        i > 0 && is_tag(t) && year(t).is_none() && language(t).is_none() && next_is_tag(i)
    };
    let first_strong = (0..tokens.len())
        .find(|&i| strong(i))
        .unwrap_or(tokens.len());
    // A year before the first strong marker ends the title; in a run of years the last one is
    // the release year ("Blade.Runner.2049.2017").
    let mut boundary_year = None;
    for i in 1..first_strong {
        if year(tokens[i]).is_some() {
            let mut j = i;
            while j + 1 < first_strong && year(tokens[j + 1]).is_some() {
                j += 1;
            }
            boundary_year = Some(j);
            break;
        }
    }
    let title_end = match boundary_year {
        Some(i) => i,
        None => (0..first_strong).find(|&i| weak(i)).unwrap_or(first_strong),
    };
    let release_year = tokens.iter().skip(title_end.max(1)).find_map(|t| year(t));
    let title_words = original.get(..title_end.min(original.len())).unwrap_or(&[]);
    let title = title_words.join(" ");

    let mut release = Release {
        name: name.to_owned(),
        title,
        year: release_year,
        season: None,
        episodes: Vec::new(),
        height: None,
        source: None,
        video: None,
        hdr: false,
        dolby_vision: false,
        hdr10_plus: false,
        hdr_base: false,
        audio: None,
        atmos: false,
        channels: None,
        upscaled: false,
        languages: Vec::new(),
        language_evidence: LanguageEvidence::Assumed,
        dual_language: false,
        dl_tag: false,
        subtitles: Vec::new(),
        poor_dub: None,
        disc_image: false,
        stereo_3d: false,
        fixed: false,
        group,
        episode_title: Vec::new(),
    };
    let mut multi = false;
    let mut pending_languages: Vec<&'static str> = Vec::new();
    let mut complete = false;
    // 0: before the episode number, 1: in the episode title, 2: past it.
    let mut episode_title = 0;
    for (i, &t) in tokens.iter().enumerate().skip(title_end) {
        if episode_title == 1 {
            if is_tag(t) {
                episode_title = 2;
            } else {
                release.episode_title.push(t.to_owned());
                continue;
            }
        }
        if let Some(langs) = is_language_tag(i).then(|| language(t)).flatten() {
            pending_languages.extend_from_slice(langs);
            continue;
        }
        if matches!(t, "subbed" | "subs" | "multisubs") {
            release
                .subtitles
                .extend(pending_languages.drain(..).map(str::to_owned));
            continue;
        }
        release
            .languages
            .extend(pending_languages.drain(..).map(str::to_owned));
        if let Some((s, e)) = season_episode(t).filter(|_| release.season.is_none()) {
            release.season = Some(s);
            release.episodes = e;
            episode_title = episode_title.max(1);
        } else if let Some(e) = absolute_episode(t).filter(|_| release.episodes.is_empty()) {
            release.episodes.push(e);
            episode_title = episode_title.max(1);
        } else if i == title_end && bare_episode(i) && release.episodes.is_empty() {
            release.episodes.push(t.parse().unwrap_or_default());
            episode_title = episode_title.max(1);
        } else if let Some(ep) = t
            .strip_prefix('e')
            .filter(|_| release.season.is_some() && !release.episodes.is_empty())
            .and_then(|d| d.parse::<u32>().ok())
        {
            release.episodes.push(ep);
        }
        // "OU", "SBS" and "TAB" count next to a 3D tag or after the year or resolution.
        if i > 0
            && (tag_3d(&tokens, i)
                || short_3d(t)
                    && (tag_3d(&tokens, i - 1)
                        || tag_3d(&tokens, i + 1)
                        || (title_end.max(1)..i)
                            .any(|j| year(tokens[j]).is_some() || height(tokens[j]).is_some())))
        {
            release.stereo_3d = true;
        }
        // "UHD" next to an explicit height adds nothing.
        if let Some(h) = height(t)
            && (t != "uhd" || release.height.is_none())
        {
            release.height = Some(h);
        }
        if let Some(s) = source(t) {
            release.source = Some(match release.source {
                Some(Source::Remux) => Source::Remux,
                _ => s,
            });
        }
        if let Some(c) = codec(t)
            && release.video.is_none()
        {
            release.video = Some(c);
        }
        release.audio = release.audio.max(audio_at(&tokens, i));
        release.channels = release.channels.max(channels_at(&tokens, i));
        match t {
            "hdr" | "hdr10" | "hlg" => {
                release.hdr = true;
                release.hdr_base = true;
            }
            "hdr10plus" | "hdr10p" => {
                release.hdr = true;
                release.hdr_base = true;
                release.hdr10_plus = true;
            }
            "atmos" => release.atmos = true,
            _ if t.starts_with("ddpa") && audio_tag(t).is_some() => release.atmos = true,
            "upscale" | "upscaled" => release.upscaled = true,
            "dv" | "dovi" | "dolbyvision" => {
                release.hdr = true;
                release.dolby_vision = true;
            }
            "dl" | "ml" | "dual" => {
                release.dual_language = true;
                release.dl_tag |= t == "dl" && (i == 0 || tokens[i - 1] != "web");
            }
            "multi" => multi = true,
            "ld" | "linedubbed" => release.poor_dub = Some(PoorDub::Line),
            "md" | "micdubbed" => release.poor_dub = Some(PoorDub::Mic),
            "dvdr" | "dvd5" | "dvd9" | "bdr" | "bd25" | "bd50" | "iso" | "svcd" | "vcd" => {
                release.disc_image = true;
            }
            "complete" => complete = true,
            "bluray" | "pal" | "ntsc" if complete => release.disc_image = true,
            "proper" | "repack" | "rerip" => release.fixed = true,
            _ => {}
        }
    }
    release
        .languages
        .extend(pending_languages.drain(..).map(str::to_owned));
    release.languages.dedup();
    release.language_evidence = if multi {
        LanguageEvidence::Multi
    } else if !release.languages.is_empty() {
        LanguageEvidence::Tagged
    } else if german_signals(&release.episode_title) >= 2 {
        release.languages.push("ger".into());
        LanguageEvidence::EpisodeTitle
    } else {
        release.languages.push("eng".into());
        LanguageEvidence::Assumed
    };
    release
}

/// German words that are no English (or French) words; one alone proves little ("Das Boot").
const GERMAN_WORDS: &[&str] = &[
    "der", "das", "dem", "ein", "eine", "einen", "einem", "einer", "eines", "und", "mit", "im",
    "aus", "nach", "fuer", "für", "gegen", "wo", "ist", "bist", "nicht", "zum", "zur", "vom",
    "beim", "auf", "ueber", "über", "unter", "wer", "ich", "wir", "ihr", "sein", "seine", "seinen",
    "mein", "meine", "dein", "deine", "kein", "keine", "keinen", "haben", "sind", "wird", "oder",
    "aber", "auch", "noch", "schon", "nur", "sich", "uns", "euch", "dich", "mich", "zwischen",
    "ohne", "durch", "bei", "bis",
];

const ENGLISH_WORDS: &[&str] = &[
    "the", "of", "and", "a", "an", "to", "is", "my", "your", "with", "for", "from", "on", "at",
    "it", "you", "me", "we", "our", "his", "her", "this", "that", "are", "was", "be",
];

/// German marks in an episode title: German function words, umlauts and German word endings.
/// Any English function word makes it zero, so mixed or English titles never count.
///
/// ponytail: a word list, not a language model; it reads German episode titles of a dubbed
/// series, nothing else. A real detector or German episode titles from open sources would
/// replace it.
pub fn german_signals(words: &[String]) -> usize {
    if words.iter().any(|w| ENGLISH_WORDS.contains(&w.as_str())) {
        return 0;
    }
    words
        .iter()
        .filter(|w| {
            let long = w.chars().count() >= 6;
            GERMAN_WORDS.contains(&w.as_str())
                || w.contains(['ß', 'ä', 'ö', 'ü'])
                || (long
                    && ["ung", "ungen", "heit", "keit", "schaft"]
                        .iter()
                        .any(|e| w.ends_with(e)))
                || ["schl", "schm", "schn", "schr", "schw"]
                    .iter()
                    .any(|p| w.starts_with(p))
        })
        .count()
}

/// Whether an episode title has an English function word.
pub fn english_episode_title(words: &[String]) -> bool {
    words.iter().any(|w| ENGLISH_WORDS.contains(&w.as_str()))
}

/// Lowercase letters and digits only, umlauts transliterated; for comparing titles.
pub fn title_key(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            '&' => out.push_str("and"),
            c => out.extend(c.to_string().nfd().filter(|c| c.is_ascii_alphanumeric())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_dual_language_movie() {
        let r = parse("German.Horror.Story.2025.German.DL.1080p.BluRay.x264-TM");
        assert_eq!(r.title, "German Horror Story");
        assert_eq!(r.year, Some(2025));
        assert_eq!(r.languages, vec!["ger"]);
        assert_eq!(r.language_evidence, LanguageEvidence::Tagged);
        assert!(r.dual_language);
        assert_eq!(
            (r.height, r.source, r.video),
            (Some(1080), Some(Source::BluRay), Some(VideoCodec::H264))
        );
        assert_eq!(r.group.as_deref(), Some("TM"));
    }

    #[test]
    fn episode_title_words_are_not_languages() {
        let r = parse("American.Housewife.S04E14.A.Very.English.Scandal.CZECH.1080p.WEB.H264-SDTV");
        assert_eq!(r.title, "American Housewife");
        assert_eq!((r.season, r.episodes.clone()), (Some(4), vec![14]));
        assert_eq!(r.languages, vec!["cze"]);
    }

    #[test]
    fn subbed_languages_are_subtitles() {
        let r = parse("Irreversibel.GERMAN.SUBBED.2002.COMPLETE.PAL.DVDR-SiECHTUM");
        assert_eq!(r.subtitles, vec!["ger"]);
        assert_eq!(r.language_evidence, LanguageEvidence::Assumed);
        assert!(r.disc_image);
        assert_eq!(r.year, Some(2002));
    }

    #[test]
    fn typo_codec_stays_unknown_and_year_in_title() {
        let r = parse("H.P.ovecrafts.Dagon.2001.German.DL.1080p.BluRay.x2664.iNTERNAL-VhV");
        assert_eq!(r.video, None);
        let r = parse("1983.S01E06.Subversion.POLISH.720p.10bit.WEBRip.2CH.x265.HEVC-PSA");
        assert_eq!(r.title, "1983");
        assert_eq!(r.year, None);
        assert_eq!(r.video, Some(VideoCodec::Hevc));
        let r = parse("Blade.Runner.2049.2017.German.DL.2160p.UHD.BluRay.x265-X");
        assert_eq!(
            (r.title.as_str(), r.year),
            ("Blade Runner 2049", Some(2017))
        );
        assert_eq!(r.height, Some(2160));
    }

    #[test]
    fn vvc_av1_and_poor_dubs() {
        let r = parse("The.Last.of.Us.S02E01.German.1080p.HDR.UHD.WEBRip.h266-266ers");
        assert_eq!(r.video, Some(VideoCodec::Vvc));
        assert_eq!(r.height, Some(1080), "UHD next to 1080p keeps 1080");
        assert!(r.hdr);
        let r = parse("BHZ.Uncut.3.0.2023.German.2160p.WEB.AV1-RAiNDEER");
        assert_eq!(r.video, Some(VideoCodec::Av1));
        let r = parse("Hulk.German.TS.LD.XViD-PDD");
        assert_eq!(r.poor_dub, Some(PoorDub::Line));
        assert_eq!(r.source, Some(Source::Telesync));
        assert_eq!(r.effective_height(), Some(480));
    }

    #[test]
    fn fansub_group_in_front_and_bare_absolute_episode() {
        let r = parse("[UsifRenegade] Monster Rancher 73 [480p][DVD][10bit x265 HEVC][AC-3]");
        assert_eq!(r.title, "Monster Rancher");
        assert_eq!(r.group.as_deref(), Some("UsifRenegade"));
        assert_eq!((r.season, r.episodes.clone()), (None, vec![73]));
        assert_eq!(r.height, Some(480));
        assert_eq!(r.video, Some(VideoCodec::Hevc));
        let r = parse("[SubsPlease] One Piece - 1071 (1080p) [ABCD1234].mkv");
        assert_eq!(
            (r.title.as_str(), r.episodes.clone()),
            ("One Piece", vec![1071])
        );
        assert_eq!(r.height, Some(1080));
        // Without a leading group a number stays part of the title.
        assert_eq!(
            parse("Ocean's 11 2001 1080p BluRay x264-GRP").title,
            "Ocean's 11"
        );
    }

    /// Issue #10: a dubbed series counted through without seasons and without a language tag;
    /// two German marks in the episode title make it German, one or an English word do not.
    #[test]
    fn german_episode_titles_count_as_german() {
        let r = parse("Zauberwald.-.E41.-.Wo.ist.der.Schatz");
        assert_eq!(
            (r.title.as_str(), r.season, r.episodes.clone()),
            ("Zauberwald", None, vec![41])
        );
        assert_eq!(r.episode_title, ["wo", "ist", "der", "schatz"]);
        assert_eq!(
            (r.language_evidence, r.languages.clone()),
            (LanguageEvidence::EpisodeTitle, vec!["ger".to_owned()])
        );
        let one = parse("Zauberwald.-.E49.-.Heimkehr");
        assert_eq!(
            (one.language_evidence, one.episode_title.clone()),
            (LanguageEvidence::Assumed, vec!["heimkehr".to_owned()])
        );
        for name in [
            "Show.S01E02.Wo.Hu.Cang.Long.720p.WEB.x264-GRP",
            "Show.S01E02.Le.Secret.du.Chateau.des.Rois.720p.WEB.x264-GRP",
            "Show.S01E03.Schmuck.of.the.Year.der.Woche.720p.WEB.x264-GRP",
        ] {
            assert_eq!(
                parse(name).language_evidence,
                LanguageEvidence::Assumed,
                "{name}"
            );
        }
        // The title ends at the first tag; a tagged name keeps its tag.
        let tagged = parse("Show.S01E02.Der.Tag.der.Rache.GERMAN.720p.WEB.x264-GRP");
        assert_eq!(tagged.episode_title, ["der", "tag", "der", "rache"]);
        assert_eq!(tagged.language_evidence, LanguageEvidence::Tagged);
        assert_eq!(
            parse("Film.2020.1080p.BluRay.x264-GRP").episode_title,
            Vec::<String>::new()
        );
    }

    #[test]
    fn season_packs_and_multi_episode() {
        let r = parse("Tuerkisch.fuer.Anfaenger.2006.S02.DVD4.GERMAN.COMPLETE.PAL.DVD9-iNRi");
        assert!(r.is_season_pack());
        assert!(r.disc_image);
        let r = parse("Show.S01E01E02.German.DL.720p.WEB.h264-X");
        assert_eq!(r.episodes, vec![1, 2]);
        let r = parse("Show.S01E01-E02.German.DL.720p.WEB.h264-X");
        assert_eq!(r.episodes, vec![1, 2]);
    }

    #[test]
    fn serde_names_match_as_str() {
        for s in Source::ALL {
            assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
            assert_eq!(Source::parse(s.as_str()), Some(s));
        }
        for c in VideoCodec::ALL {
            assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
        }
    }

    #[test]
    fn three_d_tags() {
        for tag in [
            "3D", "H-OU", "HOU", "Half-OU", "H-SBS", "HSBS", "Half-SBS", "3D.SBS", "OU.3D",
        ] {
            for name in [
                format!("Harbor.Lights.2019.German.DL.{tag}.1080p.BluRay.x264-GRP"),
                format!("Harbor.Lights.2019.German.DL.1080p.BluRay.x264.{tag}"),
            ] {
                let r = parse(&name);
                assert!(r.stereo_3d, "{name}");
                assert_eq!(r.title, "Harbor Lights", "{name}");
                assert_eq!(r.year, Some(2019), "{name}");
            }
        }
        // The short layouts count after the year or the resolution.
        for name in [
            "Harbor.Lights.2019.OU.German.x264-GRP",
            "Harbor.Lights.German.1080p.SBS.x264-GRP",
            "Harbor Lights (2019) [1080p] TAB",
        ] {
            assert!(parse(name).stereo_3d, "{name}");
        }
        // Without a year, a 3D tag still ends the title when a layout follows or precedes it.
        for name in [
            "Harbor.Lights.3D.H-OU.German.1080p.BluRay.x264-GRP",
            "Harbor.Lights.H-SBS.German.1080p.BluRay.x264-GRP",
            "Harbor.Lights.German.3D.1080p.BluRay.x264-GRP",
        ] {
            let r = parse(name);
            assert_eq!(
                (r.title.as_str(), r.stereo_3d),
                ("Harbor Lights", true),
                "{name}"
            );
            assert_eq!(r.languages, ["ger"], "{name}");
        }
        assert_eq!(parse("Harbor.Lights.2019.1080p.Half-OU").group, None);
    }

    #[test]
    fn title_words_are_no_3d_tags() {
        for (name, title) in [
            (
                "Step.Forward.3D.2010.German.1080p.BluRay.x264-GRP",
                "Step Forward 3D",
            ),
            (
                "Ou.est.la.Maison.2010.1080p.WEB.h264-GRP",
                "Ou est la Maison",
            ),
            ("The.Tab.2017.German.720p.WEB.h264-GRP", "The Tab"),
            (
                "SBS.and.the.City.2019.1080p.WEB.h264-GRP",
                "SBS and the City",
            ),
            ("Hou.Yi.2015.1080p.BluRay.x264-GRP", "Hou Yi"),
            (
                "A.Thousand.Tables.German.1080p.WEB.h264-GRP",
                "A Thousand Tables",
            ),
            // No 3D tag, year or resolution before it: "OU" alone says nothing.
            ("Harbor.Lights.German.DL.OU.x264-GRP", "Harbor Lights"),
        ] {
            let r = parse(name);
            assert_eq!((r.title.as_str(), r.stereo_3d), (title, false), "{name}");
        }
        let episode = parse("Show.S01E02.The.Tab.German.720p.WEB.h264-GRP");
        assert!(!episode.stereo_3d);
        // A title ending in "3D" counts only for a wish that does not name it.
        for tag in ["3D", "HOU"] {
            let r = parse(&format!("Harbor.Lights.{tag}.German.1080p.BluRay.x264-GRP"));
            assert!(r.is_3d(&["Harbor Lights".into()]), "{tag}");
            assert!(!r.is_3d(&[format!("Harbor Lights {tag}")]), "{tag}");
        }
    }

    #[test]
    fn sound_picture_and_upscale_tags() {
        use AudioFormat::{Aac, Ac3, Dts, DtsHd, Eac3, Lossless};
        // tags -> (audio, atmos, channels)
        for (tags, audio, atmos, channels) in [
            ("AAC", Some(Aac), false, None),
            ("AAC2.0", Some(Aac), false, Some(2)),
            ("MP3", Some(Aac), false, None),
            ("AC3", Some(Ac3), false, None),
            ("AC-3", Some(Ac3), false, None),
            ("AC.3.7.1", Some(Ac3), false, Some(8)),
            ("AC3D", Some(Ac3), false, None),
            ("DD51", Some(Ac3), false, Some(6)),
            ("DD.5.1", Some(Ac3), false, Some(6)),
            ("DTS", Some(Dts), false, None),
            ("DTSD", Some(Dts), false, None),
            ("DL.DTS.5.1", Some(Dts), false, Some(6)),
            ("DDP51", Some(Eac3), false, Some(6)),
            ("DDP5.1.Atmos", Some(Eac3), true, Some(6)),
            ("DDPA", Some(Eac3), true, None),
            ("DDPA5.1", Some(Eac3), true, Some(6)),
            ("TrueHD7.1", Some(Lossless), false, Some(8)),
            ("FLAC2.0", Some(Lossless), false, Some(2)),
            ("DTS5.1", Some(Dts), false, Some(6)),
            ("DTS-HD.MA5.1", Some(Lossless), false, Some(6)),
            ("AAC51D", Some(Aac), false, Some(6)),
            ("DD+5.1", Some(Eac3), false, Some(6)),
            ("EAC3", Some(Eac3), false, None),
            ("EAC3D", Some(Eac3), false, None),
            ("E-AC-3", Some(Eac3), false, None),
            ("DTSHD", Some(DtsHd), false, None),
            ("DTS-HD.HRA", Some(DtsHd), false, None),
            ("DTS-HD.MA.5.1", Some(Lossless), false, Some(6)),
            ("DTS.HD.MA.7.1", Some(Lossless), false, Some(8)),
            ("DTSHD.MA", Some(Lossless), false, None),
            ("DTSMA", Some(Lossless), false, None),
            ("DTS-X", Some(Lossless), false, None),
            ("DTS:X.7.1", Some(Lossless), false, Some(8)),
            ("TrueHD.7.1.Atmos", Some(Lossless), true, Some(8)),
            ("FLAC.2.0", Some(Lossless), false, Some(2)),
            ("LPCM", Some(Lossless), false, None),
            ("PCM", Some(Lossless), false, None),
            // The best of several.
            ("AC3.DL.TrueHD", Some(Lossless), false, None),
            ("6CH", None, false, Some(6)),
            ("7.1", None, false, Some(8)),
            ("DL", None, false, None),
        ] {
            for name in [
                format!("Beispielfilm.2020.German.{tags}.1080p.BluRay.x264-GRP"),
                format!("Beispielfilm.2020.1080p.BluRay.German.{tags}.x264-GRP"),
            ] {
                let r = parse(&name);
                assert_eq!(
                    (r.audio, r.atmos, r.channels),
                    (audio, atmos, channels),
                    "{name}"
                );
                assert_eq!(r.title, "Beispielfilm", "{name}");
                assert_eq!(r.languages, ["ger"], "{name}");
            }
        }
        // A split tag at the very end is not taken for a release group.
        for (tags, audio) in [("AC-3", Ac3), ("E-AC-3", Eac3), ("DTS-X", Lossless)] {
            let r = parse(&format!("Beispielfilm.2020.German.1080p.BluRay.{tags}"));
            assert_eq!((r.audio, r.group.as_deref()), (Some(audio), None), "{tags}");
        }
        // Glued or split sound tags keep a language before them a tag, also without a year.
        for tags in ["DD51", "DDP5.1", "DD+5.1", "DTSD", "EAC3D"] {
            let r = parse(&format!("Beispielfilm.German.{tags}.1080p.WEB.h264-GRP"));
            assert_eq!(
                (r.title.as_str(), r.language_evidence),
                ("Beispielfilm", LanguageEvidence::Tagged),
                "{tags}"
            );
        }

        for (tags, hdr, plus, vision, base) in [
            ("HDR", true, false, false, true),
            ("HDR10", true, false, false, true),
            ("HLG", true, false, false, true),
            ("HDR10+", true, true, false, true),
            ("HDR10Plus", true, true, false, true),
            ("HDR10P", true, true, false, true),
            ("DV.HDR10+", true, true, true, true),
            ("DV.HDR", true, false, true, true),
            ("DV", true, false, true, false),
            ("DoVi", true, false, true, false),
            ("SDR", false, false, false, false),
        ] {
            let r = parse(&format!("Beispielfilm.2020.2160p.WEB.{tags}.x265-GRP"));
            assert_eq!(
                (r.hdr, r.hdr10_plus, r.dolby_vision, r.hdr_base),
                (hdr, plus, vision, base),
                "{tags}"
            );
        }

        for (tags, upscaled) in [
            ("UPSCALE", true),
            ("UPSCALED", true),
            ("Upscaled", true),
            ("AI.UPSCALE", true),
            ("UPSCALE+REGRADED", true),
            ("REGRADED", false),
            ("UHD.BluRay", false),
        ] {
            let r = parse(&format!(
                "Beispielfilm.2020.German.DL.2160p.{tags}.x265-GRP"
            ));
            assert_eq!(r.upscaled, upscaled, "{tags}");
            assert_eq!(r.height, Some(2160), "{tags}");
            assert_eq!(r.title, "Beispielfilm", "{tags}");
        }
    }

    /// The new tags are also ordinary words; alone they stay part of the title.
    #[test]
    fn sound_words_in_titles_stay_title_words() {
        for (name, title) in [
            ("Upscale.Living.2019.1080p.WEB.h264-GRP", "Upscale Living"),
            (
                "Master.and.Atmos.Ma.2019.1080p.WEB.h264-GRP",
                "Master and Atmos Ma",
            ),
            ("Die.DD.Bande.German.1080p.WEB.h264-GRP", "Die DD Bande"),
            ("Ocean's 5 1 2001 1080p BluRay x264-GRP", "Ocean's 5 1"),
        ] {
            let r = parse(name);
            assert_eq!(r.title, title, "{name}");
            assert_eq!(
                (r.audio, r.atmos, r.channels, r.upscaled),
                (None, false, None, false),
                "{name}"
            );
        }
    }

    /// Decisions stored before these fields existed still parse.
    #[test]
    fn releases_stored_before_the_new_fields_still_parse() {
        let mut old = serde_json::to_value(parse("Beispielfilm.2020.1080p.WEB.h264-GRP")).unwrap();
        for field in [
            "hdr10_plus",
            "hdr_base",
            "audio",
            "atmos",
            "channels",
            "upscaled",
        ] {
            old.as_object_mut().unwrap().remove(field).unwrap();
        }
        let r: Release = serde_json::from_value(old).unwrap();
        assert_eq!(
            (r.audio, r.channels, r.atmos, r.upscaled, r.hdr10_plus),
            (None, None, false, false, false)
        );
        for f in AudioFormat::ALL {
            assert_eq!(serde_json::to_value(f).unwrap(), f.as_str());
        }
    }

    #[test]
    fn title_keys() {
        assert_eq!(title_key("Türkisch für Anfänger"), "tuerkischfueranfaenger");
        assert_eq!(
            title_key("Tuerkisch.fuer.Anfaenger"),
            "tuerkischfueranfaenger"
        );
        assert_eq!(title_key("Amélie"), "amelie");
    }
}
