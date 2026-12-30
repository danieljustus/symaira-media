//! Subtitles during playback (R12): text tracks inside the file and `.srt` or `.vtt` files beside
//! it, as WebVTT cut like the video segments.
//!
//! Nothing is extracted ahead: for one text track ffmpeg reads the whole film. The index of a
//! Matroska file names the place of every subtitle, so a segment reads just its own, and nothing
//! at all when it has none. Files whose index lacks them (13 of 497 in a real library) get the
//! block headers of the segment's clusters read, hundreds of places that kept a USB disk busy for
//! up to 1.7 s while the player waited for the picture (2026-12-27). Picture subtitles (PGS,
//! VobSub) carry no text and are not offered.
//!
//! The index of an MP4 file names every sample of a `mov_text` track, so a segment reads just its
//! own there too. ffmpeg over the whole track is still the measure: whatever this reader does not
//! know takes that way (from a hard disk the first segment waited 9 s for it, #70).

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use symmedia_domain::playback::{Renditions, SeekPoint, Segment};
use symmedia_domain::subtitles::{self as text, Cue, Track, Wanted};

use crate::keyframes::{
    self, CLUSTER, CLUSTER_TIME, INFO, Line, Reader, TIMESTAMP_SCALE, TRACK_ENTRY, TRACK_NUMBER,
    TRACK_TYPE, TRACKS, TextSample, invalid,
};
use crate::languages;
use crate::playback::{PlayableFile, TS_OFFSET, run_ffmpeg};
use crate::probe::{Stream, StreamKind};

const SUBTITLE_TRACK: u64 = 0x11;
pub(crate) const CODEC_ID: u32 = 0x86;
const LANGUAGE: u32 = 0x22_B59C;
const LANGUAGE_BCP47: u32 = 0x22_B59D;
const NAME: u32 = 0x536E;
const FLAG_FORCED: u32 = 0x55AA;
const FLAG_HEARING_IMPAIRED: u32 = 0x55AB;
const CONTENT_ENCODINGS: u32 = 0x6D80;
pub(crate) const SIMPLE_BLOCK: u32 = 0xA3;
pub(crate) const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BLOCK_DURATION: u32 = 0x9B;

/// One subtitle text is never longer; a larger block belongs to something else.
const MAX_TEXT: u64 = 64 << 10;
/// Text read for one segment: a film's whole subtitles are a tenth of it. Files come from
/// anywhere, and one made of nothing but subtitles must not fill the memory.
const MAX_SEGMENT: usize = 1 << 20;
/// Tracks offered of one file, for the same reason.
const MAX_TRACKS: usize = 200;
/// A subtitle file for a whole film has a few hundred kilobytes.
const MAX_FILE: u64 = 8 << 20;
/// Read size between the blocks: a block header is about ten bytes, a subtitle about a hundred.
const HEADER_READ: usize = 128;
/// Ids of files beside the video start here, those of the file's own tracks at 0.
const BESIDE: u32 = 1000;
/// Seconds a subtitle without a duration stays.
const DEFAULT_SECONDS: f64 = 5.0;

/// A track to choose and where its text comes from.
#[derive(Clone, Debug)]
pub struct Subtitle {
    pub track: Track,
    source: Source,
}

#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// Track of a Matroska file; `scale` is its time unit in nanoseconds.
    Matroska {
        number: u64,
        ass: bool,
        scale: u64,
    },
    /// Stream of an MP4 file, read through its index, by ffmpeg where that does not do.
    Stream(u32),
    Beside(PathBuf),
}

/// The subtitles of one playback and what decides which of them show.
#[derive(Debug, Default)]
pub struct Choice {
    pub found: Vec<Subtitle>,
    initial: Option<u32>,
    audio: Option<String>,
    known: Vec<String>,
}

impl Choice {
    /// `audio` is the language of the chosen sound, `known` those of the profile, all as media
    /// files write them.
    pub fn new(found: Vec<Subtitle>, audio: Option<&str>, known: &[String]) -> Self {
        let known: Vec<String> = known.iter().filter_map(|l| primary(l)).collect();
        let tracks: Vec<Track> = found.iter().map(|s| s.track.clone()).collect();
        let audio = audio.and_then(primary);
        Self {
            initial: text::initial(&tracks, audio.as_deref(), &known),
            found,
            audio,
            known,
        }
    }

    /// What the playlist and the answer to the player list.
    pub fn listed(&self, wanted: Wanted) -> Renditions {
        let own = |t: &Track| {
            let language = t.language.as_deref().and_then(primary);
            self.initial == Some(t.id) || language.is_some_and(|l| self.known.contains(&l))
        };
        let tracks = self.found.iter().map(|s| &s.track);
        Renditions {
            subtitles: tracks
                .filter(|t| match wanted {
                    Wanted::None => false,
                    Wanted::Own => own(t),
                    Wanted::All | Wanted::Apart => true,
                })
                .cloned()
                .collect(),
            initial: self.initial,
            audio: self.audio.clone(),
            channels: None,
            apart: wanted == Wanted::Apart,
        }
    }
}

/// `de` for `ger`, `de-AT` and `de`.
fn primary(code: &str) -> Option<String> {
    let tag = languages::tag(code)?;
    tag.split('-').next().map(str::to_owned)
}

/// What a file says about a track, before it gets its name for the menu.
#[derive(Debug)]
struct Found {
    language: Option<String>,
    title: Option<String>,
    forced: bool,
    sdh: bool,
    source: Source,
}

/// A subtitle stream the player can show, from the file inventory.
pub fn is_text(stream: &Stream) -> bool {
    stream.kind == StreamKind::Subtitle
        && matches!(
            stream.codec.as_str(),
            "subrip" | "ass" | "ssa" | "webvtt" | "mov_text" | "text"
        )
}

/// Every text subtitle of a file. A film that still downloads (D99) has none before its import.
pub fn find(file: &PlayableFile, german: bool) -> Vec<Subtitle> {
    if file.stream.is_some() {
        return Vec::new();
    }
    let mut own = Vec::new();
    if file.container.contains("matroska") {
        match File::open(&file.path).and_then(matroska_tracks) {
            Ok(tracks) => own = tracks,
            Err(e) => warn(format!("subtitles of file {}: {e}", file.id)),
        }
    } else if file.container.contains("mp4") || file.container.contains("mov") {
        own.extend(file.streams.iter().filter(|s| is_text(s)).map(|s| Found {
            language: s.language.clone(),
            title: s.title.clone(),
            forced: false,
            sdh: false,
            source: Source::Stream(s.index),
        }));
    }
    let mut out = Vec::new();
    for (first, group) in [(0, own), (BESIDE, files_beside(&file.path))] {
        for (i, found) in group.into_iter().enumerate() {
            let language = found.language.as_deref().and_then(languages::tag);
            let name = unique_name(&out, &found, language.as_deref(), german);
            out.push(Subtitle {
                track: Track {
                    id: first + i as u32,
                    language,
                    name,
                    forced: found.forced,
                    sdh: found.sdh,
                },
                source: found.source,
            });
        }
    }
    out
}

fn warn(message: String) {
    let _ = symaira_core_log::default_logger().warn(message);
}

/// "Deutsch", "Englisch (SDH)", "Deutsch (erzwungen)"; a second track of the same kind adds its
/// title from the file or a number.
fn unique_name(taken: &[Subtitle], found: &Found, language: Option<&str>, german: bool) -> String {
    let title = found
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let mut name = match language {
        Some(tag) => {
            let (primary, region) = tag.split_once('-').unwrap_or((tag, ""));
            let mut name = languages::name(primary, german)
                .unwrap_or(primary)
                .to_owned();
            if !region.is_empty() {
                name.push_str(&format!(" ({region})"));
            }
            name
        }
        None => title
            .unwrap_or(if german { "Untertitel" } else { "Subtitles" })
            .to_owned(),
    };
    if found.sdh {
        name.push_str(" (SDH)");
    }
    if found.forced {
        name.push_str(if german { " (erzwungen)" } else { " (forced)" });
    }
    let free = |name: &str| taken.iter().all(|s| s.track.name != name);
    if free(&name) {
        return name;
    }
    if let Some(title) = title {
        let named = format!("{name} · {title}");
        if free(&named) {
            return named;
        }
    }
    (2..)
        .map(|n| format!("{name} {n}"))
        .find(|n| free(n))
        .unwrap_or(name)
}

/// Whether a subtitle file lies next to the video.
pub fn has_beside(video: &Path) -> bool {
    !files_beside(video).is_empty()
}

/// Subtitle files that carry the video's name. Links are left out: a library folder must not lead
/// to files outside of it.
fn files_beside(video: &Path) -> Vec<Found> {
    let (Some(folder), Some(stem)) = (video.parent(), video.file_stem().and_then(|s| s.to_str()))
    else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
        .iter()
        .filter_map(|name| {
            let marks = text::beside(stem, name)?;
            Some(Found {
                language: marks.language.map(str::to_owned),
                title: None,
                forced: marks.forced,
                sdh: marks.sdh,
                source: Source::Beside(folder.join(name)),
            })
        })
        .collect()
}

/// Text tracks of a Matroska file, from the head of the file.
fn matroska_tracks(source: impl Read + Seek) -> io::Result<Vec<Found>> {
    let mut r = Reader {
        inner: BufReader::new(source),
    };
    let (_, end) = r.segment()?;
    let (mut scale, mut found) = (1_000_000u64, Vec::new());
    r.children(end, |r, id, size, start| {
        match id {
            INFO => r.children(start + size, |r, id, size, _| {
                if id == TIMESTAMP_SCALE {
                    scale = r.uint(size)?;
                }
                Ok(true)
            })?,
            TRACKS => r.children(start + size, |r, id, size, start| {
                if id == TRACK_ENTRY {
                    found.extend(matroska_track(r, start + size)?);
                }
                Ok(found.len() < MAX_TRACKS)
            })?,
            CLUSTER => return Ok(false),
            _ => {}
        }
        Ok(true)
    })?;
    // The time unit may stand behind the tracks.
    for track in &mut found {
        if let Source::Matroska { scale: unit, .. } = &mut track.source {
            *unit = scale;
        }
    }
    Ok(found)
}

fn matroska_track<R: Read + Seek>(r: &mut Reader<R>, end: u64) -> io::Result<Option<Found>> {
    let (mut number, mut kind, mut codec) = (None, None, String::new());
    let (mut language, mut tag, mut title) = (None, None, None);
    let (mut forced, mut sdh, mut encoded) = (false, false, false);
    r.children(end, |r, id, size, _| {
        match id {
            TRACK_NUMBER => number = Some(r.uint(size)?),
            TRACK_TYPE => kind = Some(r.uint(size)?),
            CODEC_ID => codec = string(r, size)?,
            LANGUAGE => language = Some(string(r, size)?),
            LANGUAGE_BCP47 => tag = Some(string(r, size)?),
            NAME => title = Some(string(r, size)?),
            FLAG_FORCED => forced = r.uint(size)? == 1,
            FLAG_HEARING_IMPAIRED => sdh = r.uint(size)? == 1,
            CONTENT_ENCODINGS => encoded = true,
            _ => {}
        }
        Ok(true)
    })?;
    let ass = match codec.as_str() {
        "S_TEXT/UTF8" | "S_TEXT/ASCII" | "S_TEXT/WEBVTT" => false,
        "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => true,
        _ => return Ok(None),
    };
    // ponytail: text tracks compressed by an old mkvmerge are left out (none in 771 files of a
    // real library); inflate their blocks here once somebody has some.
    if kind != Some(SUBTITLE_TRACK) || encoded {
        return Ok(None);
    }
    Ok(number.map(|number| Found {
        // Without the element the language is English, as the format says.
        language: tag
            .filter(|t| t != "und")
            .or(language)
            .or_else(|| Some("eng".into())),
        title,
        forced,
        sdh,
        source: Source::Matroska {
            number,
            ass,
            scale: 0,
        },
    }))
}

fn string<R: Read + Seek>(r: &mut Reader<R>, size: u64) -> io::Result<String> {
    // Names of tracks are short; what is longer is not needed to tell them apart.
    let mut bytes = vec![0u8; size.min(256) as usize];
    r.inner.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes)
        .trim_end_matches(['\0', char::REPLACEMENT_CHARACTER])
        .to_owned())
}

/// Subtitles of one Matroska track from the cluster at `start` until the clusters begin at
/// `until` seconds.
fn matroska_cues<R: Read + Seek>(
    source: R,
    start: u64,
    until: f64,
    (number, ass, scale): (u64, bool, u64),
) -> io::Result<Vec<Cue>> {
    let mut r = Reader {
        inner: BufReader::with_capacity(HEADER_READ, source),
    };
    r.seek(start)?;
    let seconds = |t: i64| t as f64 * scale as f64 / 1e9;
    let (mut cluster, mut found, mut bytes_left) = (None, Vec::new(), MAX_SEGMENT);
    loop {
        let (id, size, at) = match r.header() {
            Ok(header) => header,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        // Clusters are entered, so files written with clusters of unknown size work the same.
        if id == CLUSTER {
            cluster = Some(0);
            continue;
        }
        let Some(time) = cluster.as_mut() else {
            return Err(invalid("no cluster at the seek point"));
        };
        let Some(size) = size else { break };
        if id == CLUSTER_TIME {
            *time = r.uint(size)?.min(i64::MAX as u64) as i64;
            if seconds(*time) >= until {
                break;
            }
        }
        if let Some((relative, bytes, duration)) = block(&mut r, (id, size, at), number)? {
            let Some(left) = bytes_left.checked_sub(bytes.len()) else {
                break;
            };
            bytes_left = left;
            let (text, top) = plain(&bytes, ass);
            if !text.is_empty() {
                let start = seconds(time.saturating_add(relative));
                found.push(Cue {
                    start,
                    end: duration.map_or(f64::NAN, |d| start + seconds(d.min(1 << 40) as i64)),
                    text,
                    top,
                });
            }
        }
        r.skip_to(at + size)?;
    }
    found.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Without a duration a subtitle stays until the next one.
    for i in 0..found.len() {
        if found[i].end.is_nan() {
            let next = found.get(i + 1).map_or(f64::INFINITY, |n| n.start);
            found[i].end = next.min(found[i].start + DEFAULT_SECONDS);
        }
    }
    Ok(found)
}

/// Time in the cluster, content and duration of a block element of track `number`; `None` for any
/// other track or element.
type Block = (i64, Vec<u8>, Option<u64>);

fn block<R: Read + Seek>(
    r: &mut Reader<R>,
    (id, size, at): (u32, u64, u64),
    number: u64,
) -> io::Result<Option<Block>> {
    let (mut found, mut duration) = (None, None);
    match id {
        SIMPLE_BLOCK => found = payload(r, at, size, number)?,
        BLOCK_GROUP => r.children(at + size, |r, id, size, at| {
            match id {
                BLOCK => found = payload(r, at, size, number)?,
                BLOCK_DURATION => duration = Some(r.uint(size)?),
                _ => {}
            }
            // The first child is the block: a group of another track is done.
            Ok(id != BLOCK || found.is_some())
        })?,
        _ => {}
    }
    Ok(found.map(|(time, bytes)| (time, bytes, duration)))
}

/// Text of a subtitle block, and whether it belongs to the top of the picture.
fn plain(bytes: &[u8], ass: bool) -> (String, bool) {
    let raw = String::from_utf8_lossy(bytes);
    if ass {
        text::ass_text(text::ass_field(&raw).unwrap_or_default())
    } else {
        text::srt_text(&raw)
    }
}

/// The subtitles of one track that show between `from` and `to`, from the places in the index.
fn indexed_cues(
    source: impl Read + Seek,
    lines: &[Line],
    (from, to): (f64, f64),
    (number, ass): (u64, bool),
) -> io::Result<Vec<Cue>> {
    let mut r = Reader {
        inner: BufReader::with_capacity(HEADER_READ, source),
    };
    let (mut found, mut bytes_left) = (Vec::new(), MAX_SEGMENT);
    let mut cluster = None;
    for line in lines.iter().filter(|l| l.start < to && l.end > from) {
        let start = match cluster {
            Some((at, start)) if at == line.cluster => start,
            _ => {
                r.seek(line.cluster)?;
                let (id, _, start) = r.header()?;
                if id != CLUSTER {
                    return Err(invalid("no cluster where the index says"));
                }
                cluster = Some((line.cluster, start));
                start
            }
        };
        r.seek(start.saturating_add(line.block))?;
        let (id, size, at) = r.header()?;
        let size = size.ok_or_else(|| invalid("block without size"))?;
        let (_, bytes, _) = block(&mut r, (id, size, at), number)?
            .ok_or_else(|| invalid("no subtitle where the index says"))?;
        let Some(left) = bytes_left.checked_sub(bytes.len()) else {
            break;
        };
        bytes_left = left;
        let (text, top) = plain(&bytes, ass);
        if !text.is_empty() {
            found.push(Cue {
                start: line.start,
                end: line.end,
                text,
                top,
            });
        }
    }
    found.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(found)
}

/// What the index of a file says about its tracks, `None` where it does not do, for the last few
/// tracks of the files as they are now.
type Indexes<T> = Mutex<VecDeque<((i64, u64, i64, u64), Option<Arc<Vec<T>>>)>>;

/// Read once per playback: every segment asks.
fn indexed<T>(
    cache: &Indexes<T>,
    file: &PlayableFile,
    track: u64,
    read: impl FnOnce(File) -> io::Result<Vec<T>>,
) -> Option<Arc<Vec<T>>> {
    let key = (file.id, file.size, file.mtime, track);
    // Held while reading: the segments a player asks for at once shall not all read the index.
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((_, found)) = cache.iter().find(|(k, _)| *k == key) {
        return found.clone();
    }
    let found = File::open(&file.path).and_then(read).ok().map(Arc::new);
    if cache.len() == CACHED_TRACKS {
        cache.pop_front();
    }
    cache.push_back((key, found.clone()));
    found
}

/// Where the index of a Matroska file says the subtitles of a track are.
fn lines(file: &PlayableFile, number: u64) -> Option<Arc<Vec<Line>>> {
    static LINES: Indexes<Line> = Mutex::new(VecDeque::new());
    indexed(&LINES, file, number, |f| {
        keyframes::matroska_lines(f, number)
    })
}

/// Where the index of an MP4 file says the texts of a `mov_text` stream are.
fn samples(file: &PlayableFile, stream: u32) -> Option<Arc<Vec<TextSample>>> {
    static SAMPLES: Indexes<TextSample> = Mutex::new(VecDeque::new());
    let tx3g = |s: &&Stream| s.kind == StreamKind::Subtitle && s.codec == "mov_text";
    file.streams
        .iter()
        .filter(tx3g)
        .find(|s| s.index == stream)?;
    let before = file.streams.iter().filter(tx3g);
    let before = before.filter(|s| s.index < stream).count();
    indexed(&SAMPLES, file, stream.into(), |f| {
        keyframes::mp4_texts(f, stream as usize, before)
    })
}

/// The WebVTT cue text ffmpeg makes of a `tx3g` sample; empty when nothing shows. `None` for
/// whatever it might read in another way: markup of ASS, styles other than plain ranges of bold,
/// italic and underline, other boxes.
fn tx3g_text(sample: &[u8]) -> Option<String> {
    let word = |at: usize| {
        let bytes = sample.get(at..at + 2)?;
        Some(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
    };
    let length = word(0)?;
    let text = std::str::from_utf8(sample.get(2..2 + length)?).ok()?;
    if length == 0 {
        return Some(String::new());
    }
    if text.contains(['\\', '{', '\0']) || text.contains("-->") {
        return None;
    }
    // Behind the text stands nothing, or one box of styles: size, name, number, 12 bytes each.
    let at = 2 + length;
    let mut styles = Vec::new();
    if at < sample.len() {
        let size = sample.get(at..at + 4)?;
        let size = u32::from_be_bytes(size.try_into().ok()?) as usize;
        if size != sample.len() - at || sample.get(at + 4..at + 8)? != b"styl" {
            return None;
        }
        let count = word(at + 8)?;
        if size != 10 + 12 * count {
            return None;
        }
        let mut behind = 0;
        for record in sample[at + 10..].as_chunks::<12>().0 {
            let start = usize::from(u16::from_be_bytes([record[0], record[1]]));
            let end = usize::from(u16::from_be_bytes([record[2], record[3]]));
            // ffmpeg drops all styles when the ranges are not in order.
            if start < behind || end <= start {
                return None;
            }
            behind = end;
            styles.push((start, end, record[6] & 7));
        }
    }
    const TAGS: [(u8, char); 3] = [(1, 'b'), (2, 'i'), (4, 'u')];
    let mut out = String::with_capacity(text.len());
    let close = |out: &mut String, face: u8| {
        for (_, tag) in TAGS.iter().rev().filter(|(bit, _)| face & bit != 0) {
            out.push_str(&format!("</{tag}>"));
        }
    };
    let mut styles = styles.into_iter().peekable();
    let mut open: Option<(usize, u8)> = None;
    // Ranges count characters, a `\r` too, which is not shown.
    for (position, c) in text.chars().enumerate() {
        if let Some((_, face)) = open.filter(|(end, _)| *end == position) {
            close(&mut out, face);
            open = None;
        }
        if let Some((_, end, face)) = styles.next_if(|(start, ..)| *start == position) {
            for (_, tag) in TAGS.iter().filter(|(bit, _)| face & bit != 0) {
                out.push_str(&format!("<{tag}>"));
            }
            open = Some((end, face));
        }
        if c != '\r' {
            out.push(c);
        }
    }
    if let Some((_, face)) = open {
        close(&mut out, face);
    }
    // Blanks before the first tag or word go.
    Some(out.trim_start_matches(' ').to_owned())
}

/// The subtitles of a `mov_text` track that show between `from` and `to`, each read where the
/// index says it is. They are written as ffmpeg writes WebVTT and read back the same way.
fn sampled_cues(
    mut source: impl Read + Seek,
    samples: &[TextSample],
    (from, to): (f64, f64),
) -> io::Result<Vec<Cue>> {
    let seconds = |ms: i64| ms as f64 / 1000.0;
    let stamp = |ms: i64| {
        let (seconds, ms) = (ms / 1000, ms % 1000);
        let (minutes, seconds) = (seconds / 60, seconds % 60);
        format!(
            "{:02}:{:02}:{seconds:02}.{ms:03}",
            minutes / 60,
            minutes % 60
        )
    };
    let (mut vtt, mut bytes_left) = (String::from("WEBVTT\n"), MAX_SEGMENT);
    let shown = samples
        .iter()
        .filter(|s| seconds(s.start) < to && seconds(s.end) > from);
    for sample in shown {
        let size = sample.size as usize;
        let left = bytes_left.checked_sub(size);
        let (Some(left), true) = (left, u64::from(sample.size) <= MAX_TEXT) else {
            return Err(invalid("more text than a segment holds"));
        };
        bytes_left = left;
        let mut bytes = vec![0u8; size];
        source.seek(io::SeekFrom::Start(sample.at))?;
        source.read_exact(&mut bytes)?;
        let text = tx3g_text(&bytes).ok_or_else(|| invalid("a sample only ffmpeg reads"))?;
        if !text.is_empty() {
            let (start, end) = (stamp(sample.start), stamp(sample.end));
            vtt.push_str(&format!("\n{start} --> {end}\n{text}\n"));
        }
    }
    Ok(text::parse(&vtt))
}

/// Time in the cluster and content of a block of track `number`; `None` for any other track.
fn payload<R: Read + Seek>(
    r: &mut Reader<R>,
    at: u64,
    size: u64,
    number: u64,
) -> io::Result<Option<(i64, Vec<u8>)>> {
    if r.vint(false)? != Some(number) || size > MAX_TEXT {
        return Ok(None);
    }
    let relative = i16::from_be_bytes([r.byte()?, r.byte()?]);
    let flags = r.byte()?;
    let left = (at + size).saturating_sub(r.inner.stream_position()?);
    // Text is never laced.
    if flags & 0x06 != 0 {
        return Ok(None);
    }
    let mut bytes = vec![0u8; left.min(MAX_TEXT) as usize];
    r.inner.read_exact(&mut bytes)?;
    Ok(Some((i64::from(relative), bytes)))
}

/// Every cue of a track that is not in a Matroska file.
/// A sidecar is read again whenever its size or mtime changes, an MP4 track whenever the file's
/// inventory changes. Parsing and, for MP4, a whole ffmpeg run otherwise repeats per segment.
fn all_cues(file: &PlayableFile, source: &Source, ffmpeg: &Path) -> Result<Arc<Vec<Cue>>, String> {
    let key = match source {
        Source::Beside(path) => {
            let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
            let modified = meta.modified().map_err(|e| e.to_string())?;
            Key::Beside(path.clone(), meta.len(), modified)
        }
        Source::Stream(index) => Key::Stream(file.id, *index, file.size, file.mtime),
        Source::Matroska { .. } => return Err("a Matroska track is read by segment".into()),
    };
    {
        let mut cache = CUES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(at) = cache.iter().position(|(k, _)| *k == key) {
            let found = cache.remove(at).expect("position exists").1;
            cache.push_back((key.clone(), found.clone()));
            return Ok(found);
        }
    }
    // Outside the lock: an ffmpeg run or a large file must not stop other readers. Two callers
    // may parse the same new track at once; both answers are identical.
    let cues = Arc::new(read_cues(file, source, ffmpeg)?);
    let mut cache = CUES.lock().unwrap_or_else(|p| p.into_inner());
    if cache.len() == CACHED_TRACKS {
        cache.pop_front();
    }
    cache.push_back((key, cues.clone()));
    Ok(cues)
}

/// What identifies a parsed track: a sidecar by path, size and mtime, an MP4 track by the file's
/// id, stream and inventory. Eight entries at most; the oldest is forgotten first.
const CACHED_TRACKS: usize = 8;
static CUES: Mutex<VecDeque<(Key, Arc<Vec<Cue>>)>> = Mutex::new(VecDeque::new());

#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Beside(PathBuf, u64, SystemTime),
    Stream(i64, u32, u64, i64),
}

fn read_cues(file: &PlayableFile, source: &Source, ffmpeg: &Path) -> Result<Vec<Cue>, String> {
    match source {
        Source::Beside(path) => {
            let mut bytes = Vec::new();
            File::open(path)
                .and_then(|f| f.take(MAX_FILE).read_to_end(&mut bytes))
                .map_err(|e| e.to_string())?;
            Ok(text::parse(&text::decode(&bytes)))
        }
        // One ffmpeg run over the whole track; `all_cues` keeps the result.
        Source::Stream(index) => {
            let map = format!("0:{index}");
            let args = [
                "-nostdin",
                "-v",
                "error",
                "-i",
                &file.path.to_string_lossy(),
                "-map",
                &map,
                "-c:s",
                "webvtt",
                "-f",
                "webvtt",
                "pipe:1",
            ]
            .map(str::to_owned);
            let out = run_ffmpeg(ffmpeg, &args, &AtomicBool::new(false), MAX_FILE)?;
            Ok(text::parse(&String::from_utf8_lossy(&out)))
        }
        Source::Matroska { .. } => Err("a Matroska track is read by segment".into()),
    }
}

/// WebVTT of one segment. It starts reading a segment early, because a subtitle that shows at
/// its beginning may have started before.
pub fn segment(
    file: &PlayableFile,
    subtitle: &Subtitle,
    points: &[SeekPoint],
    segments: &[Segment],
    index: usize,
    ffmpeg: &Path,
) -> Result<String, String> {
    let segment = segments.get(index).ok_or("no such segment")?;
    let (from, to) = (segment.start, segment.start + segment.duration);
    let cues = match &subtitle.source {
        Source::Matroska { number, ass, scale } => {
            if let Some(lines) = lines(file, *number) {
                let found = File::open(&file.path)
                    .and_then(|f| indexed_cues(f, &lines, (from, to), (*number, *ass)));
                if let Ok(cues) = found {
                    return Ok(text::webvtt(&cues, from, to, TS_OFFSET));
                }
            }
            let before = segments[index.saturating_sub(1)].start;
            // The first place may be later than the film's start.
            let start = points
                .iter()
                .rfind(|p| p.time <= before)
                .or(points.first())
                .ok_or("no seek point")?;
            let source = File::open(&file.path).map_err(|e| e.to_string())?;
            Arc::new(
                matroska_cues(source, start.pos, to, (*number, *ass, *scale))
                    .map_err(|e| e.to_string())?,
            )
        }
        Source::Stream(stream) => {
            if let Some(samples) = samples(file, *stream) {
                let found =
                    File::open(&file.path).and_then(|f| sampled_cues(f, &samples, (from, to)));
                if let Ok(cues) = found {
                    return Ok(text::webvtt(&cues, from, to, TS_OFFSET));
                }
            }
            all_cues(file, &subtitle.source, ffmpeg)?
        }
        source => all_cues(file, source, ffmpeg)?,
    };
    Ok(text::webvtt(&cues, from, to, TS_OFFSET))
}

/// The whole track in one file, for a video that plays directly.
pub fn whole(file: &PlayableFile, subtitle: &Subtitle, ffmpeg: &Path) -> Result<String, String> {
    let cues = all_cues(file, &subtitle.source, ffmpeg)?;
    Ok(text::webvtt(&cues, 0.0, f64::INFINITY, 0.0))
}

/// What an address below a playback asks for: `s2.m3u8`, `s2-14.vtt` or `s2.vtt`.
#[derive(Debug, PartialEq)]
pub enum Part {
    Playlist,
    Segment(usize),
    Whole,
}

pub fn address(name: &str) -> Option<(u32, Part)> {
    let rest = name.strip_prefix('s')?;
    if let Some(track) = rest.strip_suffix(".m3u8") {
        return Some((track.parse().ok()?, Part::Playlist));
    }
    let rest = rest.strip_suffix(".vtt")?;
    Some(match rest.split_once('-') {
        Some((track, index)) => (track.parse().ok()?, Part::Segment(index.parse().ok()?)),
        None => (rest.parse().ok()?, Part::Whole),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyframes::tests::el;
    use crate::keyframes::{EBML, SEGMENT};

    fn uint(id: u32, value: u64) -> Vec<u8> {
        el(id, &value.to_be_bytes())
    }

    fn track(number: u64, kind: u64, codec: &str, more: &[Vec<u8>]) -> Vec<u8> {
        let mut body = [
            uint(TRACK_NUMBER, number),
            uint(TRACK_TYPE, kind),
            el(CODEC_ID, codec.as_bytes()),
        ]
        .concat();
        body.extend(more.concat());
        el(TRACK_ENTRY, &body)
    }

    fn block(track: u8, time: i16, text: &str) -> Vec<u8> {
        let mut body = vec![0x80 | track];
        body.extend(time.to_be_bytes());
        body.push(0);
        body.extend(text.as_bytes());
        body
    }

    fn group(track: u8, time: i16, duration: Option<u64>, text: &str) -> Vec<u8> {
        let mut body = el(BLOCK, &block(track, time, text));
        body.extend(
            duration
                .map(|d| uint(BLOCK_DURATION, d))
                .unwrap_or_default(),
        );
        el(BLOCK_GROUP, &body)
    }

    /// A film of three clusters at 0, 6 and 12 s with large video blocks between the texts; the
    /// last cluster has no size, as live recordings write them. Returns the clusters' places too.
    fn film() -> (Vec<u8>, Vec<u64>) {
        let video = el(SIMPLE_BLOCK, &block(1, 0, &"x".repeat(200_000)));
        let clusters = [
            [
                uint(CLUSTER_TIME, 0),
                video.clone(),
                group(3, 1000, Some(2000), "Eins"),
                group(4, 1500, Some(500), "0,0,Default,,0,0,0,,{\\i1}One"),
                group(3, 5500, Some(1500), "Zwei & <font color=red>rot</font>"),
            ]
            .concat(),
            [
                uint(CLUSTER_TIME, 6000),
                video.clone(),
                group(3, 2000, None, "Drei"),
                el(SIMPLE_BLOCK, &block(3, 3500, "{\\an8}Vier")),
            ]
            .concat(),
            [
                uint(CLUSTER_TIME, 12_000),
                video,
                group(3, 0, Some(1000), "Fünf"),
            ]
            .concat(),
        ];
        let info = el(INFO, &uint(TIMESTAMP_SCALE, 1_000_000));
        let tracks = el(
            TRACKS,
            &[
                track(1, 1, "V_MPEG4/ISO/AVC", &[]),
                track(2, SUBTITLE_TRACK, "S_HDMV/PGS", &[]),
                track(
                    3,
                    SUBTITLE_TRACK,
                    "S_TEXT/UTF8",
                    &[el(LANGUAGE, b"ger"), el(NAME, "Voll".as_bytes())],
                ),
                track(4, SUBTITLE_TRACK, "S_TEXT/ASS", &[]),
                track(
                    5,
                    SUBTITLE_TRACK,
                    "S_TEXT/UTF8",
                    &[
                        el(LANGUAGE, b"ger"),
                        el(LANGUAGE_BCP47, b"de"),
                        uint(FLAG_FORCED, 1),
                    ],
                ),
                track(
                    6,
                    SUBTITLE_TRACK,
                    "S_TEXT/UTF8",
                    &[el(LANGUAGE, b"por"), el(LANGUAGE_BCP47, b"pt-BR")],
                ),
                track(
                    7,
                    SUBTITLE_TRACK,
                    "S_TEXT/UTF8",
                    &[el(CONTENT_ENCODINGS, &[])],
                ),
                track(
                    8,
                    SUBTITLE_TRACK,
                    "S_TEXT/UTF8",
                    &[el(LANGUAGE, b"und"), uint(FLAG_HEARING_IMPAIRED, 1)],
                ),
            ]
            .concat(),
        );
        let mut out = el(EBML, &el(0x4282, b"matroska"));
        out.extend(SEGMENT.to_be_bytes());
        out.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        out.extend(tracks);
        out.extend(info);
        let mut places = Vec::new();
        for (i, cluster) in clusters.iter().enumerate() {
            places.push(out.len() as u64);
            if i == 2 {
                out.extend(CLUSTER.to_be_bytes());
                out.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
                out.extend(cluster);
            } else {
                out.extend(el(CLUSTER, cluster));
            }
        }
        (out, places)
    }

    fn playable(path: PathBuf, container: &str) -> PlayableFile {
        PlayableFile {
            id: 1,
            library_id: 1,
            path,
            size: 0,
            mtime: 0,
            container: container.into(),
            duration: 14.0,
            streams: Vec::new(),
            languages: Vec::new(),
            stream: None,
        }
    }

    /// Counts the bytes read from the file.
    struct Counting<R>(R, std::rc::Rc<std::cell::Cell<usize>>);

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.set(self.1.get() + n);
            Ok(n)
        }
    }

    impl<R: Seek> Seek for Counting<R> {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            self.0.seek(pos)
        }
    }

    #[test]
    fn a_film_offers_its_text_tracks_and_the_files_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film (2010).mkv");
        std::fs::write(&path, film().0).unwrap();
        for name in [
            "Film (2010).de.srt",
            "Film (2010).en.sdh.srt",
            "Film (2010).nfo",
            "Film.de.srt",
        ] {
            std::fs::write(
                dir.path().join(name),
                "1\n00:00:01,000 --> 00:00:02,000\nx\n",
            )
            .unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("Film (2010).fr.srt")).unwrap();
        let file = playable(path, "matroska,webm");
        let found = find(&file, true);
        let short: Vec<_> = found
            .iter()
            .map(|s| {
                let t = &s.track;
                (
                    t.id,
                    t.language.as_deref(),
                    t.name.as_str(),
                    t.forced,
                    t.sdh,
                )
            })
            .collect();
        assert_eq!(
            short,
            vec![
                (0, Some("de"), "Deutsch", false, false),
                (1, Some("en"), "Englisch", false, false),
                (2, Some("de"), "Deutsch (erzwungen)", true, false),
                (3, Some("pt-BR"), "Portugiesisch (BR)", false, false),
                (4, None, "Untertitel (SDH)", false, true),
                (1000, Some("de"), "Deutsch 2", false, false),
                (1001, Some("en"), "Englisch (SDH)", false, true),
            ]
        );
        assert_eq!(find(&file, false)[2].track.name, "German (forced)");

        // A person who knows German and Portuguese watches it with Japanese sound.
        let languages = ["ger".to_owned(), "por".to_owned()];
        let choice = Choice::new(found, Some("jpn"), &languages);
        let ids = |wanted| -> Vec<u32> {
            let listed = choice.listed(wanted);
            assert_eq!(
                (listed.initial, listed.audio.as_deref()),
                (Some(0), Some("ja"))
            );
            listed.subtitles.iter().map(|t| t.id).collect()
        };
        assert_eq!(ids(Wanted::None), Vec::<u32>::new());
        assert_eq!(ids(Wanted::Own), vec![0, 2, 3, 1000]);
        assert_eq!(ids(Wanted::All).len(), 7);
        assert_eq!(ids(Wanted::Apart).len(), 7);
        let downloading = PlayableFile {
            stream: Some(7),
            ..file
        };
        assert!(find(&downloading, true).is_empty());
    }

    #[test]
    fn a_segment_reads_only_its_part_of_the_film() {
        let (bytes, places) = film();
        let total = bytes.len();
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let german = (3, false, 1_000_000);
        let cues = matroska_cues(
            Counting(io::Cursor::new(&bytes), read.clone()),
            places[0],
            6.0,
            german,
        )
        .unwrap();
        let short: Vec<_> = cues
            .iter()
            .map(|c| (c.start, c.end, c.text.as_str(), c.top))
            .collect();
        assert_eq!(
            short,
            vec![
                (1.0, 3.0, "Eins", false),
                (5.5, 7.0, "Zwei &amp; rot", false)
            ]
        );
        assert!(read.get() < 5_000, "{} of {total} bytes", read.get());

        // The next one, with a missing duration and a cluster without a size behind it.
        let cues =
            matroska_cues(io::Cursor::new(&bytes), places[1], f64::INFINITY, german).unwrap();
        let short: Vec<_> = cues
            .iter()
            .map(|c| (c.start, c.end, c.text.as_str(), c.top))
            .collect();
        assert_eq!(
            short,
            vec![
                (8.0, 9.5, "Drei", false),
                (9.5, 12.0, "Vier", true),
                (12.0, 13.0, "Fünf", false)
            ]
        );
        let ass = matroska_cues(
            io::Cursor::new(&bytes),
            places[0],
            6.0,
            (4, true, 1_000_000),
        )
        .unwrap();
        assert_eq!(ass[0].text, "<i>One</i>");
        assert!(matroska_cues(io::Cursor::new(&bytes), 3, 6.0, german).is_err());
    }

    /// A real file (see the fixture README): two subtitle tracks, every line in the index. The
    /// quick way finds what reading the clusters finds, and reads nothing where nothing shows.
    #[test]
    fn a_segment_reads_just_its_subtitles_with_the_help_of_the_index() {
        const SAMPLE: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/subtitles_indexed.mkv"
        );
        let bytes = std::fs::read(SAMPLE).unwrap();
        let points = keyframes::matroska_cues(Path::new(SAMPLE)).unwrap();
        for (number, ass, count) in [(2, false, 5), (3, true, 3)] {
            let lines = keyframes::matroska_lines(io::Cursor::new(&bytes), number).unwrap();
            assert_eq!(lines.len(), count);
            let unit = (number, ass, 1_000_000);
            let all = matroska_cues(io::Cursor::new(&bytes), points[0].pos, 60.0, unit).unwrap();
            assert_eq!(all.len(), count);
            for (from, to) in [(0.0, 6.0), (6.0, 12.0), (12.0, 18.0), (18.0, 24.0)] {
                let found =
                    indexed_cues(io::Cursor::new(&bytes), &lines, (from, to), (number, ass));
                let shown = |cues: &[Cue]| text::webvtt(cues, from, to, TS_OFFSET);
                assert_eq!(
                    shown(&found.unwrap()),
                    shown(&all),
                    "track {number}, {from} s"
                );
            }
        }
        let lines = keyframes::matroska_lines(io::Cursor::new(&bytes), 2).unwrap();
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let source = || Counting(io::Cursor::new(&bytes), read.clone());
        assert!(
            indexed_cues(source(), &lines, (13.0, 18.0), (2, false))
                .unwrap()
                .is_empty()
        );
        assert_eq!(read.get(), 0);
        // No list for the pictures, and an index that lies is none: the caller reads the clusters.
        assert!(keyframes::matroska_lines(io::Cursor::new(&bytes), 7).is_err());
        let wrong = [Line {
            block: 1,
            ..lines[0]
        }];
        assert!(indexed_cues(source(), &wrong, (0.0, 6.0), (2, false)).is_err());
    }

    #[test]
    fn a_file_made_of_subtitles_does_not_fill_the_memory() {
        let mut cluster = uint(CLUSTER_TIME, 0);
        let text = "x".repeat(60_000);
        for _ in 0..40 {
            cluster.extend(el(SIMPLE_BLOCK, &block(3, 0, &text)));
        }
        let bytes = el(CLUSTER, &cluster);
        let cues = matroska_cues(io::Cursor::new(&bytes), 0, 6.0, (3, false, 1_000_000)).unwrap();
        let kept: usize = cues.iter().map(|c| c.text.len()).sum();
        assert!(kept > 0 && kept <= MAX_SEGMENT, "{kept} of {}", bytes.len());
    }

    #[test]
    fn segments_repeat_what_still_shows_at_their_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film.mkv");
        let (bytes, places) = film();
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(
            dir.path().join("Film.de.srt"),
            b"1\n00:00:05,000 --> 00:00:07,000\nGr\xf6\xdfe\n",
        )
        .unwrap();
        let file = playable(path, "matroska,webm");
        let points: Vec<SeekPoint> = places
            .iter()
            .zip([0.0, 6.0, 12.0])
            .map(|(pos, time)| SeekPoint { time, pos: *pos })
            .collect();
        let segments = symmedia_domain::playback::plan_segments(&points, 14.0, 0);
        assert_eq!(segments.len(), 3);
        let found = find(&file, true);
        let none = Path::new("/nonexistent");
        let vtt = |track: usize, index| {
            segment(&file, &found[track], &points, &segments, index, none).unwrap()
        };
        let second = vtt(0, 1);
        assert!(second.contains("00:00:05.500 --> 00:00:07.000\nZwei"));
        // Its duration is unknown and the next one lies behind the segment.
        assert!(second.contains("00:00:09.500 --> 00:00:14.500 line:0\nVier"));
        assert!(!second.contains("Eins") && !second.contains("Fünf"));
        let beside = found.len() - 1;
        for index in [0, 1] {
            assert!(vtt(beside, index).contains("Größe"), "segment {index}");
        }
        assert!(!vtt(beside, 2).contains("-->"));
        assert!(segment(&file, &found[0], &points, &segments, 3, none).is_err());
        // A film that begins with pictures from before its first place.
        let mut late = points.clone();
        late[0].time = 0.96;
        let read = |index| segment(&file, &found[0], &late, &segments, index, none).unwrap();
        assert_eq!([read(0), read(1)], [vtt(0, 0), vtt(0, 1)]);
        assert!(read(0).contains("Eins"));
        assert!(
            whole(&file, &found[beside], none)
                .unwrap()
                .contains("MPEGTS:0,")
        );
    }

    #[test]
    fn a_sidecar_is_parsed_once_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film.de.srt");
        let file = playable(dir.path().join("Film.mkv"), "matroska,webm");
        let source = Source::Beside(path.clone());
        let ffmpeg = Path::new("/nonexistent");
        let write = |text: &str| {
            std::fs::write(&path, format!("1\n00:00:01,000 --> 00:00:02,000\n{text}\n")).unwrap();
        };
        write("Eins");
        assert_eq!(all_cues(&file, &source, ffmpeg).unwrap()[0].text, "Eins");
        // Same size and mtime: the parsed cues are reused, the file is not read again.
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        write("Zwei");
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(all_cues(&file, &source, ffmpeg).unwrap()[0].text, "Eins");
        // A correction of the same length a moment later, in the same second, is read again.
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified + std::time::Duration::from_micros(1))
            .unwrap();
        assert_eq!(all_cues(&file, &source, ffmpeg).unwrap()[0].text, "Zwei");
        // So is any other change.
        write("Drei und mehr");
        assert_eq!(
            all_cues(&file, &source, ffmpeg).unwrap()[0].text,
            "Drei und mehr"
        );
    }

    /// The bytes of a `tx3g` sample: the text's length, the text, and what stands behind it.
    fn tx3g(text: &str, behind: &[u8]) -> Vec<u8> {
        let length = (text.len() as u16).to_be_bytes();
        [&length[..], text.as_bytes(), behind].concat()
    }

    /// A box of styles: ranges of characters and their faces (1 bold, 2 italic, 4 underline).
    fn styl(ranges: &[(u16, u16, u8)]) -> Vec<u8> {
        let mut body = (ranges.len() as u16).to_be_bytes().to_vec();
        for (start, end, face) in ranges {
            body.extend(start.to_be_bytes());
            body.extend(end.to_be_bytes());
            body.extend([0, 1, *face, 18, 255, 0, 0, 255]);
        }
        let size = (body.len() as u32 + 8).to_be_bytes();
        [&size[..], b"styl", &body].concat()
    }

    /// Cues from the first to the last minute: times in seconds and the sample. The ones from 48 s
    /// on hold what only ffmpeg reads.
    fn script() -> Vec<(f64, f64, Vec<u8>)> {
        let plain = |text| tx3g(text, &[]);
        let styled = |text, ranges: &[_]| tx3g(text, &styl(ranges));
        vec![
            (1.0, 3.0, plain("Grüße aus Köln – „schön“ 😀")),
            // Overlaps the one before, which then ends here.
            (2.5, 4.5, plain("zweite Zeile\nund, mit, Kommas")),
            (
                4.5,
                5.0,
                styled("abcdefghij", &[(0, 3, 7), (3, 5, 2), (8, 50, 4)]),
            ),
            (9.0, 10.0, styled("ab😀cdefg", &[(3, 5, 2)])),
            (10.0, 10.0, plain("ohne Dauer")),
            (13.0, 14.0, styled("ab\r\ncdefg", &[(4, 6, 1)])),
            (16.0, 18.0, plain("  <i>Tags</i> & <Zeichen> &amp; 3 < 4  ")),
            (19.0, 20.0, plain("\n\nnach Leerzeilen")),
            (21.0, 22.0, plain("eins\n\nzwei")),
            (23.0, 23.5, plain("   ")),
            (25.0, 26.0, styled("  ab", &[(2, 4, 2)])),
            (26.0, 27.0, styled("  ab  cd", &[(0, 4, 2)])),
            (28.0, 29.0, styled("nur Farbe", &[(0, 3, 0)])),
            (31.0, 32.0, tx3g("", &styl(&[(0, 1, 2)]))),
            (35.0, 37.0, styled("über die\nSegmentgrenze", &[(0, 22, 2)])),
            (38.0, 39.0, plain("Ende")),
            (48.0, 49.0, plain("{\\i1}schräg")),
            (52.0, 53.0, plain("a\\Nb")),
            (55.0, 56.0, styled("abcdefghij", &[(2, 6, 1), (4, 8, 2)])),
        ]
    }

    fn ffmpeg(args: &[&str]) {
        let status = std::process::Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-y"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg {args:?}");
    }

    /// An MP4 of one minute with the script as its `mov_text` track. ffmpeg muxes placeholders of
    /// the right length, the samples are put in afterwards.
    fn mp4(dir: &Path, name: &str, more: &[&str]) -> PathBuf {
        let time = |t: f64| format!("00:00:{:06.3}", t).replace('.', ",");
        let srt: String = script()
            .iter()
            .enumerate()
            .map(|(i, (from, to, sample))| {
                let filler = "x".repeat(sample.len() - 2);
                format!("{}\n{} --> {}\n{filler}\n\n", i + 1, time(*from), time(*to))
            })
            .collect();
        let (lines, path) = (dir.join("lines.srt"), dir.join(name));
        std::fs::write(&lines, srt).unwrap();
        let mut args = vec![
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=10:d=60",
            "-f",
            "lavfi",
            "-i",
            "sine=r=48000:d=60",
            "-i",
            lines.to_str().unwrap(),
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "mpeg4",
            "-bf",
            "2",
            "-g",
            "20",
            "-c:a",
            "aac",
            "-c:s",
            "mov_text",
        ];
        args.extend(more);
        args.push(path.to_str().unwrap());
        ffmpeg(&args);
        let mut bytes = std::fs::read(&path).unwrap();
        let mut at = 0;
        for (_, _, sample) in script() {
            let length = sample.len() - 2;
            let mut wanted = (length as u16).to_be_bytes().to_vec();
            wanted.resize(sample.len(), b'x');
            let found = bytes[at..].windows(wanted.len()).position(|w| w == wanted);
            at += found.expect("the placeholder");
            bytes[at..at + sample.len()].copy_from_slice(&sample);
            at += sample.len();
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// The file as the inventory has it; `id` keeps the tests apart in the caches.
    fn probed(path: PathBuf, id: i64) -> PlayableFile {
        let probe = crate::probe::run(Path::new("ffprobe"), &path).unwrap();
        PlayableFile {
            id,
            size: std::fs::metadata(&path).unwrap().len(),
            streams: probe.streams,
            ..playable(path, probe.container.as_deref().unwrap())
        }
    }

    fn six_seconds() -> Vec<Segment> {
        (0..12)
            .map(|i| Segment {
                start: f64::from(i) * 6.0,
                duration: 6.0,
                pos: 0,
                bytes: None,
            })
            .collect()
    }

    fn tools_present() -> bool {
        ["ffmpeg", "ffprobe"].iter().all(|t| {
            std::process::Command::new(t)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
    }

    /// #70: a segment of a `mov_text` track comes out of the index, without a run of ffmpeg over
    /// the whole track, and says what that run says, also after a jump. Whatever the index does
    /// not settle goes the old way.
    #[test]
    fn the_texts_of_an_mp4_are_what_ffmpeg_makes_of_them() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let plain = mp4(dir.path(), "plain.mp4", &[]);
        let (cut, late) = (dir.path().join("cut.mp4"), dir.path().join("late.mp4"));
        let from = plain.to_str().unwrap();
        // Chapters, as films have them, are a text track of their own.
        let (marks, chapters) = (
            dir.path().join("marks.txt"),
            dir.path().join("chapters.mp4"),
        );
        let mark = "[CHAPTER]\nTIMEBASE=1/1\nSTART=0\nEND=30\ntitle=Eins\n";
        std::fs::write(&marks, format!(";FFMETADATA1\n{mark}")).unwrap();
        ffmpeg(&[
            "-i",
            from,
            "-i",
            marks.to_str().unwrap(),
            "-map",
            "0",
            "-map_chapters",
            "1",
            "-c",
            "copy",
            chapters.to_str().unwrap(),
        ]);
        ffmpeg(&[
            "-ss",
            "3",
            "-i",
            from,
            "-map",
            "0",
            "-c",
            "copy",
            cut.to_str().unwrap(),
        ]);
        // The pictures and the sound begin three seconds after the texts.
        ffmpeg(&[
            "-itsoffset",
            "3",
            "-i",
            from,
            "-i",
            from,
            "-map",
            "0:v",
            "-map",
            "0:a",
            "-map",
            "1:s",
            "-c",
            "copy",
            late.to_str().unwrap(),
        ]);
        // Whether the index settles the track, and the file.
        let files = [
            (true, plain.clone()),
            // Everything begins late: the file's start is not zero, the tracks wait for it.
            (
                true,
                mp4(dir.path(), "offset.mp4", &["-output_ts_offset", "5"]),
            ),
            // The pictures wait less than a second: ffmpeg counts from the texts then.
            (
                true,
                mp4(dir.path(), "half.mp4", &["-output_ts_offset", "0.5"]),
            ),
            (
                true,
                mp4(dir.path(), "noedits.mp4", &["-use_editlist", "0"]),
            ),
            (true, chapters),
            // QuickTime text, a cut by an edit list, and texts from before the film.
            (false, mp4(dir.path(), "quicktime.mov", &[])),
            (false, cut),
            (false, late),
        ];
        let segments = six_seconds();
        let none = Path::new("/nonexistent");
        for (id, (by_index, path)) in (100..).zip(files) {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let file = probed(path, id);
            let subtitle = find(&file, true).remove(0);
            let whole = read_cues(&file, &subtitle.source, Path::new("ffmpeg")).unwrap();
            assert!(whole.len() > 8, "{name}: {whole:#?}");
            let expected = |i: usize| {
                let from = segments[i].start;
                text::webvtt(&whole, from, from + 6.0, TS_OFFSET)
            };
            let read = |i, ffmpeg| segment(&file, &subtitle, &[], &segments, i, ffmpeg);
            // A jump first, then from the start; none of it may start ffmpeg.
            let order = [6, 3].into_iter().chain(0..segments.len());
            let mut left = Vec::new();
            for i in order {
                match read(i, none) {
                    Ok(vtt) => assert_eq!(vtt, expected(i), "{name}, segment {i}"),
                    Err(_) => left.push(i),
                }
            }
            if by_index {
                // Only the segments with ASS markup and crossed styles.
                assert_eq!(left, [8, 9], "{name}");
            } else {
                assert_eq!(left.len(), segments.len() + 2, "{name}");
            }
            for i in 0..segments.len() {
                let vtt = read(i, Path::new("ffmpeg")).unwrap();
                assert_eq!(vtt, expected(i), "{name}, segment {i}");
            }
            if by_index {
                // The whole track, cue by cue, up to the samples only ffmpeg reads.
                let listed = samples(&file, 2).unwrap();
                let source = File::open(&file.path).unwrap();
                let found = sampled_cues(source, &listed, (0.0, 47.0)).unwrap();
                let before: Vec<Cue> = whole.iter().filter(|c| c.start < 47.0).cloned().collect();
                assert_eq!(found, before, "{name}");
            }
        }
    }

    /// #70: the index and the segment's own samples are all that is read, and a damaged index is
    /// an error or other samples, never a panic.
    #[test]
    fn a_segment_of_an_mp4_reads_only_its_own_texts() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let bytes = std::fs::read(mp4(dir.path(), "film.mp4", &[])).unwrap();
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let source = || Counting(io::Cursor::new(&bytes), read.clone());
        let listed = keyframes::mp4_texts(source(), 2, 0).unwrap();
        let index = read.replace(0);
        assert!(index < bytes.len() / 4, "{index} of {}", bytes.len());
        let found = sampled_cues(source(), &listed, (6.0, 12.0)).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        let shown: u32 = listed
            .iter()
            .filter(|s| s.start < 12_000 && s.end > 6_000)
            .map(|s| s.size)
            .sum();
        assert_eq!(read.get(), shown as usize);
        assert!(keyframes::mp4_texts(source(), 0, 0).is_err(), "pictures");
        assert!(
            keyframes::mp4_texts(source(), 2, 1).is_err(),
            "another track"
        );
        assert!(keyframes::mp4_texts(source(), 9, 0).is_err(), "no track");
        // A sample cut off by the end of the file, and places that are not there.
        let cut = io::Cursor::new(&bytes[..listed[0].at as usize + 1]);
        assert!(sampled_cues(cut, &listed, (0.0, 6.0)).is_err());
        let huge = [TextSample {
            size: u32::MAX,
            ..listed[0]
        }];
        assert!(sampled_cues(source(), &huge, (0.0, 6.0)).is_err());

        let moov = bytes.windows(4).rposition(|w| w == b"moov").unwrap();
        let mut damaged = bytes.clone();
        for at in moov - 4..bytes.len() {
            for value in [0, 1, 0xFF] {
                damaged[at] = value;
                if let Ok(listed) = keyframes::mp4_texts(io::Cursor::new(&damaged), 2, 0) {
                    let _ = sampled_cues(io::Cursor::new(&damaged), &listed, (0.0, 60.0));
                }
                damaged[at] = bytes[at];
            }
        }
        for end in (0..bytes.len()).step_by(997) {
            assert!(keyframes::mp4_texts(io::Cursor::new(&bytes[..end]), 2, 0).is_err());
        }
    }

    #[test]
    fn a_sample_only_ffmpeg_reads_is_left_to_it() {
        let text = |sample: &[u8]| tx3g_text(sample);
        assert_eq!(
            text(&tx3g("abc", &styl(&[(0, 1, 7)]))).as_deref(),
            Some("<b><i><u>a</u></i></b>bc")
        );
        assert_eq!(text(&tx3g("", b"junk")).as_deref(), Some(""));
        let unknown = [
            tx3g("{x}", &[]),
            tx3g("a\\hb", &[]),
            tx3g("a\0b", &[]),
            tx3g("a --> b", &[]),
            tx3g("abc", b"\0\0\0\x08blnk"),
            tx3g("abc", b"junk"),
            tx3g("abc", &styl(&[(0, 2, 1)])[..15]),
            tx3g("abc", &[styl(&[(0, 2, 1)]), styl(&[(0, 2, 1)])].concat()),
            tx3g("abc", &styl(&[(2, 3, 1), (0, 1, 1)])),
            tx3g("abc", &styl(&[(1, 1, 1)])),
            vec![0, 9, b'a'],
            vec![0, 2, 0xFF, 0xFE],
            vec![0],
        ];
        for sample in unknown {
            assert_eq!(text(&sample), None, "{sample:?}");
        }
    }

    #[test]
    fn addresses_name_track_and_part() {
        assert_eq!(address("s2.m3u8"), Some((2, Part::Playlist)));
        assert_eq!(address("s1000-14.vtt"), Some((1000, Part::Segment(14))));
        assert_eq!(address("s0.vtt"), Some((0, Part::Whole)));
        for other in [
            "2.m3u8",
            "s.vtt",
            "s1-.vtt",
            "s-1.vtt",
            "0.m4s",
            "master.m3u8",
        ] {
            assert_eq!(address(other), None, "{other}");
        }
    }
}
