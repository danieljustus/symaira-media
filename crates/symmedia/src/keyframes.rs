//! Seekable keyframes of a file, the boundaries of its HLS segments (ADR 0002).
//!
//! Matroska: read the Cues element (a few kilobytes, milliseconds even on slow disks). ffmpeg seeks
//! to cue points, so segments starting there begin exactly where planned. MP4: the tables of its
//! index, a few megabytes. Other containers: one ffprobe packet scan.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use symmedia_domain::playback::SeekPoint;

use crate::fmp4;

pub(crate) const EBML: u32 = 0x1A45_DFA3;
pub(crate) const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const SEEK: u32 = 0x4DBB;
const SEEK_ID: u32 = 0x53AB;
const SEEK_POSITION: u32 = 0x53AC;
pub(crate) const INFO: u32 = 0x1549_A966;
pub(crate) const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
pub(crate) const TRACKS: u32 = 0x1654_AE6B;
pub(crate) const TRACK_ENTRY: u32 = 0xAE;
pub(crate) const TRACK_NUMBER: u32 = 0xD7;
pub(crate) const TRACK_TYPE: u32 = 0x83;
const CUES: u32 = 0x1C53_BB6B;
const CUE_POINT: u32 = 0xBB;
const CUE_TIME: u32 = 0xB3;
const CUE_TRACK_POSITIONS: u32 = 0xB7;
const CUE_TRACK: u32 = 0xF7;
const CUE_CLUSTER_POSITION: u32 = 0xF1;
const CUE_RELATIVE_POSITION: u32 = 0xF0;
const CUE_DURATION: u32 = 0xB2;
pub(crate) const CLUSTER: u32 = 0x1F43_B675;
pub(crate) const CLUSTER_TIME: u32 = 0xE7;

/// Cues larger than this are not trusted (corrupt sizes); real ones are kilobytes to a few megabytes.
const MAX_CUES: u64 = 64 << 20;
/// Subtitles of one track; a long film has 3,000, signs in animated ones ten times that.
const MAX_LINES: usize = 200_000;
/// Further seek heads followed from the first ones; real files link one, rarely two.
const MAX_SEEK_HEADS: usize = 8;
/// Largest MP4 index read; long films in high quality have about 10 MB.
const MAX_MOOV: u64 = 64 << 20;
/// Boxes passed on the way to the index of an MP4; real files have fewer than ten.
const MAX_BOXES: usize = 1000;

pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// EBML elements of a Matroska file; also reads its subtitles (`subtitles`).
pub(crate) struct Reader<R> {
    pub(crate) inner: R,
}

impl<R: Read + Seek> Reader<BufReader<R>> {
    /// Forward to `pos` without reading again what is already buffered.
    pub(crate) fn skip_to(&mut self, pos: u64) -> io::Result<()> {
        let here = self.inner.stream_position()?;
        let ahead = i64::try_from(i128::from(pos) - i128::from(here))
            .map_err(|_| invalid("bad element size"))?;
        self.inner.seek_relative(ahead)
    }
}

impl<R: Read + Seek> Reader<R> {
    pub(crate) fn byte(&mut self) -> io::Result<u8> {
        let mut b = [0u8; 1];
        self.inner.read_exact(&mut b)?;
        Ok(b[0])
    }

    /// Variable-length integer; `keep_marker` for element ids. `None` for unknown sizes.
    pub(crate) fn vint(&mut self, keep_marker: bool) -> io::Result<Option<u64>> {
        let first = self.byte()?;
        let len = first.leading_zeros() as usize + 1;
        if len > 8 {
            return Err(invalid("bad EBML length"));
        }
        let mut value = if keep_marker {
            u64::from(first)
        } else {
            u64::from(first) & (0xFF >> len)
        };
        for _ in 1..len {
            value = (value << 8) | u64::from(self.byte()?);
        }
        let all_ones = (1u64 << (7 * len)) - 1;
        Ok(if !keep_marker && value == all_ones {
            None
        } else {
            Some(value)
        })
    }

    pub(crate) fn header(&mut self) -> io::Result<(u32, Option<u64>, u64)> {
        let id = self.vint(true)?.ok_or_else(|| invalid("bad id"))?;
        let size = self.vint(false)?;
        let start = self.inner.stream_position()?;
        Ok((
            u32::try_from(id).map_err(|_| invalid("bad id"))?,
            size,
            start,
        ))
    }

    pub(crate) fn uint(&mut self, size: u64) -> io::Result<u64> {
        if size > 8 {
            return Err(invalid("integer too long"));
        }
        let mut value = 0u64;
        for _ in 0..size {
            value = (value << 8) | u64::from(self.byte()?);
        }
        Ok(value)
    }

    /// Stays in the buffer when it can. `BufReader::seek` throws it away every time: reading the
    /// index of a film went over it thousands of times (0.25 s on an Intel Mac mini, 2026-12-27).
    pub(crate) fn seek(&mut self, pos: u64) -> io::Result<()> {
        let here = self.inner.stream_position()?;
        let away = i128::from(pos) - i128::from(here);
        let away = i64::try_from(away).map_err(|_| invalid("position out of range"))?;
        self.inner.seek_relative(away)
    }

    /// Goes to the content of the file's segment; its start and end.
    pub(crate) fn segment(&mut self) -> io::Result<(u64, u64)> {
        let (id, size, start) = self.header()?;
        if id != EBML {
            return Err(invalid("not EBML"));
        }
        self.seek(start + size.ok_or_else(|| invalid("bad header"))?)?;
        let (id, size, start) = self.header()?;
        if id != SEGMENT {
            return Err(invalid("no segment"));
        }
        Ok((start, size.map_or(u64::MAX, |s| start + s)))
    }

    /// Calls `f` for each child element until `end`; `f` may leave the cursor anywhere.
    pub(crate) fn children(
        &mut self,
        end: u64,
        mut f: impl FnMut(&mut Self, u32, u64, u64) -> io::Result<bool>,
    ) -> io::Result<()> {
        loop {
            let here = self.inner.stream_position()?;
            if here >= end {
                return Ok(());
            }
            let (id, size, start) = match self.header() {
                Ok(h) => h,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(e),
            };
            let Some(size) = size else {
                f(self, id, u64::MAX, start)?;
                return Ok(());
            };
            if !f(self, id, size, start)? {
                return Ok(());
            }
            self.seek(start + size)?;
        }
    }
}

/// Cue points of the first video track of a Matroska file.
pub fn matroska_cues(path: &Path) -> io::Result<Vec<SeekPoint>> {
    matroska_cues_in(File::open(path)?)
}

/// [`matroska_cues`] from any source, such as a film that is still downloading (D99).
pub fn matroska_cues_in(source: impl Read + Seek) -> io::Result<Vec<SeekPoint>> {
    let mut r = Reader {
        inner: BufReader::new(source),
    };
    let sheet = cue_sheet(&mut r)?;
    r.seek(sheet.start)?;
    read_cues(&mut r, sheet.end, sheet.segment, sheet.scale, sheet.video)
}

/// The index of a Matroska file.
struct CueSheet {
    start: u64,
    end: u64,
    /// Where the positions in it count from.
    segment: u64,
    scale: u64,
    /// Number of the first video track.
    video: u64,
}

fn cue_sheet<R: Read + Seek>(r: &mut Reader<R>) -> io::Result<CueSheet> {
    let (segment, end) = r.segment()?;
    let (mut scale, mut video, mut inline) = (1_000_000u64, None, None);
    let mut seeks = Seeks::default();
    r.children(end, |r, id, size, start| {
        match id {
            SEEK_HEAD => seek_head(r, start + size, segment, &mut seeks)?,
            INFO => r.children(start + size, |r, id, size, _| {
                if id == TIMESTAMP_SCALE {
                    scale = r.uint(size)?;
                }
                Ok(true)
            })?,
            TRACKS => r.children(start + size, |r, id, size, start| {
                if id == TRACK_ENTRY {
                    let (mut number, mut kind) = (None, None);
                    r.children(start + size, |r, id, size, _| {
                        match id {
                            TRACK_NUMBER => number = Some(r.uint(size)?),
                            TRACK_TYPE => kind = Some(r.uint(size)?),
                            _ => {}
                        }
                        Ok(true)
                    })?;
                    if kind == Some(1) && video.is_none() {
                        video = number;
                    }
                }
                Ok(true)
            })?,
            CUES => inline = Some((start, size)),
            // Clusters follow; the cues are reached through the seek head.
            CLUSTER => return Ok(false),
            _ => {}
        }
        Ok(true)
    })?;
    let video = video.ok_or_else(|| invalid("no video track"))?;
    // mkvmerge may list only a second seek head at the end of the file, and the cues there
    // (seen in files written by mkvmerge v71); follow such links once.
    for at in std::mem::take(&mut seeks.heads) {
        if seeks.cues.is_some() || inline.is_some() {
            break;
        }
        r.seek(at)?;
        let (id, size, start) = r.header()?;
        if id == SEEK_HEAD {
            let size = size.ok_or_else(|| invalid("seek head without size"))?;
            seek_head(r, start + size, segment, &mut seeks)?;
        }
    }
    let (start, size) = match inline {
        Some(found) => found,
        None => {
            r.seek(seeks.cues.ok_or_else(|| invalid("no cues"))?)?;
            let (id, size, start) = r.header()?;
            if id != CUES {
                return Err(invalid("cues not at indicated position"));
            }
            (start, size.ok_or_else(|| invalid("cues without size"))?)
        }
    };
    if size > MAX_CUES {
        return Err(invalid("cues too large"));
    }
    Ok(CueSheet {
        start,
        end: start + size,
        segment,
        scale,
        video,
    })
}

/// A subtitle listed in the index of a Matroska file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Line {
    /// Seconds.
    pub(crate) start: f64,
    pub(crate) end: f64,
    /// Place of its cluster, and of its block behind the cluster's header.
    pub(crate) cluster: u64,
    pub(crate) block: u64,
}

/// The subtitles of one track as the index lists them, in the order of their start. mkvmerge and
/// ffmpeg write every one of them with its place and duration (484 of the 497 files with text
/// subtitles in a real library, 2026-12-27); an error when anything is missing.
pub(crate) fn matroska_lines(source: impl Read + Seek, track: u64) -> io::Result<Vec<Line>> {
    let mut r = Reader {
        inner: BufReader::with_capacity(1 << 16, source),
    };
    let sheet = cue_sheet(&mut r)?;
    r.seek(sheet.start)?;
    let seconds = |t: u64| t as f64 * sheet.scale as f64 / 1e9;
    let mut lines = Vec::new();
    r.children(sheet.end, |r, id, size, start| {
        if id != CUE_POINT {
            return Ok(true);
        }
        let mut time = None;
        r.children(start + size, |r, id, size, start| {
            if id == CUE_TIME {
                time = Some(r.uint(size)?);
            }
            if id != CUE_TRACK_POSITIONS {
                return Ok(true);
            }
            let (mut number, mut cluster, mut block, mut duration) = (None, None, None, None);
            r.children(start + size, |r, id, size, _| {
                match id {
                    CUE_TRACK => number = Some(r.uint(size)?),
                    CUE_CLUSTER_POSITION => cluster = Some(r.uint(size)?),
                    CUE_RELATIVE_POSITION => block = Some(r.uint(size)?),
                    CUE_DURATION => duration = Some(r.uint(size)?),
                    _ => {}
                }
                Ok(true)
            })?;
            if number != Some(track) {
                return Ok(true);
            }
            let (Some(time), Some(cluster), Some(block), Some(duration)) =
                (time, cluster, block, duration)
            else {
                return Err(invalid("a subtitle without place or duration in the index"));
            };
            lines.push(Line {
                start: seconds(time),
                end: seconds(time.saturating_add(duration)),
                cluster: sheet.segment.saturating_add(cluster),
                block,
            });
            Ok(true)
        })?;
        Ok(lines.len() <= MAX_LINES)
    })?;
    if lines.is_empty() || lines.len() > MAX_LINES {
        return Err(invalid("no usable list of subtitles in the index"));
    }
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(lines)
}

/// Where a seek head says the cues and further seek heads are (absolute positions).
#[derive(Default)]
struct Seeks {
    cues: Option<u64>,
    heads: Vec<u64>,
}

fn seek_head<R: Read + Seek>(
    r: &mut Reader<R>,
    end: u64,
    segment: u64,
    seeks: &mut Seeks,
) -> io::Result<()> {
    r.children(end, |r, id, size, start| {
        if id == SEEK {
            let (mut sid, mut pos) = (None, None);
            r.children(start + size, |r, id, size, _| {
                match id {
                    SEEK_ID => sid = Some(r.uint(size)?),
                    SEEK_POSITION => pos = Some(r.uint(size)?),
                    _ => {}
                }
                Ok(true)
            })?;
            match (sid, pos) {
                (Some(sid), Some(p)) if sid == u64::from(CUES) => seeks.cues = Some(segment + p),
                // Each place once and only a few: a crafted file listing one head thousands of
                // times would otherwise be read again for every entry.
                (Some(sid), Some(p)) if sid == u64::from(SEEK_HEAD) => {
                    let at = segment + p;
                    if seeks.heads.len() < MAX_SEEK_HEADS && !seeks.heads.contains(&at) {
                        seeks.heads.push(at);
                    }
                }
                _ => {}
            }
        }
        Ok(true)
    })
}

fn read_cues<R: Read + Seek>(
    r: &mut Reader<R>,
    end: u64,
    segment: u64,
    scale: u64,
    video: u64,
) -> io::Result<Vec<SeekPoint>> {
    let mut points = Vec::new();
    r.children(end, |r, id, size, start| {
        if id != CUE_POINT {
            return Ok(true);
        }
        let (mut time, mut pos) = (None, None);
        r.children(start + size, |r, id, size, start| {
            match id {
                CUE_TIME => time = Some(r.uint(size)?),
                CUE_TRACK_POSITIONS => {
                    let (mut track, mut cluster) = (None, None);
                    r.children(start + size, |r, id, size, _| {
                        match id {
                            CUE_TRACK => track = Some(r.uint(size)?),
                            CUE_CLUSTER_POSITION => cluster = Some(r.uint(size)?),
                            _ => {}
                        }
                        Ok(true)
                    })?;
                    if track == Some(video) && pos.is_none() {
                        pos = cluster;
                    }
                }
                _ => {}
            }
            Ok(true)
        })?;
        if let (Some(t), Some(p)) = (time, pos) {
            points.push(SeekPoint {
                time: t as f64 * scale as f64 / 1e9,
                pos: segment + p,
            });
        }
        Ok(true)
    })?;
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    points.dedup_by(|b, a| (b.time - a.time).abs() < 1e-6);
    if points.is_empty() {
        return Err(invalid("cues without video points"));
    }
    Ok(points)
}

/// Keyframes of an MP4 or QuickTime file from the tables of its index, with the times ffmpeg gives
/// the packets. A packet scan reads the whole film for the same answer, over a minute on a hard
/// disk. What ffmpeg would read differently is an error: fragments, cuts, open-GOP lists.
pub fn mp4_keyframes(path: &Path) -> io::Result<Vec<SeekPoint>> {
    mp4_keyframes_in(File::open(path)?)
}

/// [`mp4_keyframes`] from any source, such as a film that is still downloading (D99). Only
/// the box headers and the index are read.
pub fn mp4_keyframes_in(source: impl Read + Seek) -> io::Result<Vec<SeekPoint>> {
    mp4_points(&mp4_index(source)?).map_err(|e| invalid(&e))
}

/// Kind, size and size of the header of the MP4 box at `at` of a file that ends at `end`.
fn mp4_box(source: &mut (impl Read + Seek), at: u64, end: u64) -> io::Result<([u8; 4], u64, u64)> {
    source.seek(SeekFrom::Start(at))?;
    let (mut size, mut kind) = ([0u8; 4], [0u8; 4]);
    source.read_exact(&mut size)?;
    source.read_exact(&mut kind)?;
    let (size, header) = match u32::from_be_bytes(size) {
        0 => (end - at, 8),
        1 => {
            let mut size = [0u8; 8];
            source.read_exact(&mut size)?;
            (u64::from_be_bytes(size), 16)
        }
        size => (u64::from(size), 8),
    };
    if size < header || size > end - at {
        return Err(invalid("truncated MP4 box"));
    }
    Ok((kind, size, header))
}

/// Content of the `moov` box, which lies before or after the pictures.
fn mp4_index(mut source: impl Read + Seek) -> io::Result<Vec<u8>> {
    let end = source.seek(SeekFrom::End(0))?;
    let mut at = 0;
    for _ in 0..MAX_BOXES {
        let (kind, size, header) = mp4_box(&mut source, at, end)?;
        match &kind {
            b"moov" if size - header <= MAX_MOOV => {
                let mut index = vec![0u8; (size - header) as usize];
                source.read_exact(&mut index)?;
                return Ok(index);
            }
            b"moov" | b"moof" => break,
            _ => at += size,
        }
    }
    Err(invalid("no MP4 index"))
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<&'a [u8], String> {
    let found = fmp4::children(data, kind)?.first().copied();
    found.ok_or_else(|| format!("no {} box", kind.escape_ascii()))
}

fn word(data: &[u8], at: usize) -> Result<u32, String> {
    let bytes = data.get(at..at + 4).ok_or("short MP4 box")?;
    Ok(u32::from_be_bytes(bytes.try_into().unwrap_or_default()))
}

/// Rows of an MP4 table, `N` words each: version and flags, the number of rows, the rows.
fn rows<const N: usize>(table: &[u8]) -> Result<impl Iterator<Item = [u32; N]>, String> {
    let bytes = (word(table, 4)? as usize)
        .checked_mul(4 * N)
        .and_then(|len| table[8..].get(..len))
        .ok_or("short MP4 table")?;
    Ok(bytes.chunks_exact(4 * N).map(|row| {
        std::array::from_fn(|i| {
            u32::from_be_bytes(row[4 * i..4 * i + 4].try_into().unwrap_or_default())
        })
    }))
}

fn mp4_points(moov: &[u8]) -> Result<Vec<SeekPoint>, String> {
    const NO_ROWS: &[u8] = &[0; 8];
    let wide = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
    let scale = |header: &[u8]| {
        let scale = word(header, if header.first() == Some(&1) { 20 } else { 12 })?;
        (scale > 0)
            .then_some(i64::from(scale))
            .ok_or("no time scale".to_owned())
    };
    let mut video = None;
    for track in fmp4::children(moov, b"trak")? {
        let media = child(track, b"mdia")?;
        if child(media, b"hdlr")?.get(8..12) == Some(b"vide") {
            video = Some((track, media));
            break;
        }
    }
    let (track, media) = video.ok_or("no video track")?;
    let film_scale = scale(child(moov, b"mvhd")?)?;
    let scale = scale(child(media, b"mdhd")?)?;
    let tables = child(child(media, b"minf")?, b"stbl")?;
    let optional = |kind| Ok::<_, String>(fmp4::children(tables, kind)?.first().copied());

    // ponytail: pictures inside an open GOP that a player can also start from are listed apart;
    // read those lists here once such files turn up, until then they take the packet scan.
    let groups = fmp4::children(tables, b"sbgp")?;
    if optional(b"stps")?.is_some()
        || groups
            .iter()
            .any(|g| matches!(g.get(4..8), Some(b"rap " | b"sync")))
    {
        return Err("keyframes in several lists".into());
    }

    let sizes = child(tables, b"stsz")?;
    if word(sizes, 4)? != 0 {
        return Err("pictures of one size".into());
    }
    let mut sizes = rows::<1>(&sizes[4..])?;
    let mut steps = rows::<2>(child(tables, b"stts")?)?
        .flat_map(|[count, step]| std::iter::repeat_n(step, count as usize));
    let mut offsets = rows::<2>(optional(b"ctts")?.unwrap_or(NO_ROWS))?
        .flat_map(|[count, offset]| std::iter::repeat_n(offset as i32, count as usize));
    // Without the list every picture is a keyframe.
    let listed = optional(b"stss")?;
    let mut listed_keys = rows::<1>(listed.unwrap_or(NO_ROWS))?.peekable();
    let chunks: Vec<u64> = match optional(b"co64")? {
        Some(table) => rows::<2>(table)?
            .map(|[high, low]| wide(high, low))
            .collect(),
        None => rows::<1>(child(tables, b"stco")?)?
            .map(|[at]| at.into())
            .collect(),
    };
    let mut runs = rows::<3>(child(tables, b"stsc")?)?.peekable();

    let (mut keys, mut first) = (Vec::new(), i64::MAX);
    let (mut per_chunk, mut number, mut decoded) = (0, 0u32, 0i64);
    for (chunk, mut pos) in chunks.into_iter().enumerate() {
        while let Some([_, count, _]) = runs.next_if(|[from, ..]| *from as usize <= chunk + 1) {
            per_chunk = count;
        }
        for _ in 0..per_chunk {
            let Some([size]) = sizes.next() else { break };
            let shown = decoded + i64::from(offsets.next().unwrap_or(0));
            number += 1;
            first = first.min(shown);
            if listed_keys.next_if_eq(&[number]).is_some() || listed.is_none() {
                keys.push((shown, pos));
            }
            let step = steps.next().and_then(|step| i32::try_from(step).ok());
            decoded += i64::from(step.ok_or("bad picture length")?);
            pos = pos.saturating_add(size.into());
        }
    }

    // The edit list: a wait at the start, then the film. ffmpeg shows the first picture at zero or
    // after the wait and drops what lies behind the end.
    let (mut shift, mut end) = (0, i64::MAX);
    if let Some(edits) = fmp4::children(track, b"edts")?.first() {
        let list = child(edits, b"elst")?;
        let edits: Vec<(u64, i64, u32)> = if list.first() == Some(&1) {
            rows::<5>(list)?
                .map(|[a, b, c, d, rate]| (wide(a, b), wide(c, d) as i64, rate))
                .collect()
        } else {
            rows::<3>(list)?
                .map(|[length, from, rate]| (length.into(), (from as i32).into(), rate))
                .collect()
        };
        let ticks = |length: u64| (length as f64 * scale as f64 / film_scale as f64).round() as i64;
        let waits = edits.iter().take_while(|(_, from, _)| *from == -1).count();
        match edits[waits..] {
            [] if waits == 0 => {}
            [(length, from, 0x1_0000)] if (0..=first).contains(&from) => {
                let wait = edits[..waits]
                    .iter()
                    .fold(0u64, |sum, (length, ..)| sum.saturating_add(*length));
                shift = first.saturating_sub(ticks(wait));
                end = from.saturating_add(ticks(length));
            }
            _ => return Err("cut by an edit list".into()),
        }
    }
    let mut points: Vec<SeekPoint> = keys
        .into_iter()
        .filter(|(shown, _)| *shown < end)
        .map(|(shown, pos)| SeekPoint {
            // Microseconds, as ffprobe prints them.
            time: ((shown.saturating_sub(shift)) as f64 / scale as f64 * 1e6).round() / 1e6,
            pos,
        })
        .collect();
    if points.is_empty() {
        return Err("no keyframes in the index".into());
    }
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(points)
}

/// Largest packet listing read from ffprobe: two hours of video are a few megabytes. A crafted
/// index can list millions of packets; only the keyframes are kept, never the whole listing.
const MAX_PACKET_SCAN: u64 = 64 << 20;

/// Keyframes from ffprobe's packet lines, streaming: the listing itself is never collected.
fn packet_points(source: impl Read, limit: u64) -> io::Result<Vec<SeekPoint>> {
    let mut input = BufReader::new(source.take(limit + 1));
    let mut points = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let mut parts = line.trim_end().split(',');
        let Some(point) = (|| {
            let time = parts.next()?.parse().ok()?;
            let pos = parts.next()?.parse().ok()?;
            parts
                .next()?
                .starts_with('K')
                .then_some(SeekPoint { time, pos })
        })() else {
            continue;
        };
        points.push(point);
    }
    if input.get_ref().limit() == 0 {
        return Err(invalid("packet scan too long"));
    }
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(points)
}

/// Keyframes by packet scan; for containers without an index. Reads the whole file once.
pub fn ffprobe_keyframes(ffprobe: &Path, path: &Path) -> io::Result<Vec<SeekPoint>> {
    let mut child = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time,pos,flags",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| invalid("no stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| invalid("no stderr"))?;
    let reader = std::thread::spawn(move || packet_points(stdout, MAX_PACKET_SCAN));
    let errors = std::thread::spawn(move || crate::playback::error_text(stderr));
    let status = child.wait()?;
    let points = reader
        .join()
        .map_err(|_| invalid("packet reader panicked"))??;
    if !status.success() {
        return Err(io::Error::other(errors.join().unwrap_or_default()));
    }
    Ok(points)
}

/// Seek points from the index of a file: Matroska cues or the tables of an MP4. Without one only
/// [`ffprobe_keyframes`] knows them.
pub fn index(path: &Path) -> io::Result<Vec<SeekPoint>> {
    matroska_cues(path).or_else(|_| mp4_keyframes(path))
}

/// Whether a film of this length is there to its end. The head tells the full length also when
/// the rest is missing; then the container reaches beyond the file, or its index ends early.
pub(crate) fn is_whole(path: &Path, seconds: f64) -> bool {
    let whole = || -> io::Result<bool> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let points = index(path)?;
        // The last picture one can start from: seconds before the end, with long credits more.
        let near = |p: &SeekPoint| p.pos < size && p.time + (seconds * 0.02).max(15.0) >= seconds;
        Ok(points.last().is_some_and(near) && is_closed(&file, size)?)
    };
    whole().unwrap_or(false)
}

/// Whether every part of the container lies inside the file, by the sizes it tells itself.
fn is_closed(mut file: &File, size: u64) -> io::Result<bool> {
    file.seek(SeekFrom::Start(0))?;
    let mut matroska = Reader {
        inner: BufReader::new(file),
    };
    if let Ok((_, end)) = matroska.segment() {
        // Written in one go, a segment does not know its size.
        return Ok(end <= size || end == u64::MAX);
    }
    let mut at = 0;
    for _ in 0..MAX_BOXES {
        if at == size {
            return Ok(true);
        }
        at += mp4_box(&mut file, at, size)?.1;
    }
    Ok(false)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/keyframes_2s.mkv"
    );

    #[test]
    fn reads_cues_of_a_real_ffmpeg_matroska_file() {
        let points = matroska_cues(Path::new(SAMPLE)).unwrap();
        let times: Vec<f64> = points
            .iter()
            .map(|p| (p.time * 1000.0).round() / 1000.0)
            .collect();
        assert_eq!(times, vec![0.0, 2.0, 4.0, 6.0, 8.0]);
        assert!(points.windows(2).all(|w| w[0].pos < w[1].pos));
    }

    /// mkvmerge output whose first seek head names only a second one at the end, which names the
    /// cues (see the fixture README).
    #[test]
    fn follows_a_second_seek_head_to_the_cues() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/keyframes_2s_meta_seek.mkv"
        );
        let points = matroska_cues(Path::new(path)).unwrap();
        let times: Vec<f64> = points
            .iter()
            .map(|p| (p.time * 1000.0).round() / 1000.0)
            .collect();
        assert_eq!(times, vec![0.0, 2.0, 4.0, 6.0, 8.0]);
    }

    const SAMPLE_MP4: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/keyframes_2s.mp4"
    );

    /// A film cut off somewhere still tells its full length. Its index is gone when it was at the
    /// end, and names pictures that are not there when it is at the beginning.
    #[test]
    fn a_film_without_its_end_is_not_whole() {
        let dir = tempfile::tempdir().unwrap();
        let whole_for = |name: &str, bytes: &[u8], seconds: f64| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            is_whole(&path, seconds)
        };
        let whole = |name: &str, bytes: &[u8]| whole_for(name, bytes, 10.0);
        for sample in [SAMPLE, SAMPLE_MP4] {
            let film = std::fs::read(sample).unwrap();
            assert!(whole("ganz", &film), "{sample}");
            assert!(!whole("halb", &film[..film.len() / 2]), "{sample}");
            assert!(!whole("fast", &film[..film.len() - 1]), "{sample}");
            // The pictures end long before the film does.
            assert!(!whole_for("kurz", &film, 60.0), "{sample}");
        }
        // The index of a film made for the web is at the front, the pictures behind it.
        let film = std::fs::read(SAMPLE_MP4).unwrap();
        let (mut front, mut rest, mut at) = (Vec::new(), Vec::new(), 0);
        while at < film.len() {
            let size = u32::from_be_bytes(film[at..at + 4].try_into().unwrap()) as usize;
            let part = if &film[at + 4..at + 8] == b"mdat" {
                &mut rest
            } else {
                &mut front
            };
            part.extend_from_slice(&film[at..at + size]);
            at += size;
        }
        let web = [front, rest].concat();
        assert!(whole("web", &web));
        assert!(!whole("web fast", &web[..web.len() - 1]));
        let cue = |time: u8, cluster: usize| {
            let at = el(CUE_CLUSTER_POSITION, &[cluster as u8]);
            let place = el(CUE_TRACK_POSITIONS, &[el(CUE_TRACK, &[1]), at].concat());
            el(CUE_POINT, &[el(CUE_TIME, &[time]), place].concat())
        };
        let video = [el(TRACK_NUMBER, &[1]), el(TRACK_TYPE, &[1])].concat();
        let head = |first: usize, second: usize| {
            let cues = el(CUES, &[cue(0, first), cue(2, second)].concat());
            [el(TRACKS, &el(TRACK_ENTRY, &video)), cues].concat()
        };
        let (first, cluster) = (head(0, 0).len(), el(CLUSTER, &[0; 20]));
        let head = head(first, first + cluster.len());
        let film = el(SEGMENT, &[head, cluster.clone(), cluster.clone()].concat());
        let film = [el(EBML, &[]), film].concat();
        assert!(whole("vorn", &film));
        assert!(!whole("vorn halb", &film[..film.len() - cluster.len()]));
        assert!(!whole("vorn fast", &film[..film.len() - 1]));
        assert!(!whole("leer", b""));
        assert!(!is_whole(&dir.path().join("weg"), 10.0));
    }

    /// Times and places as `ffprobe -show_entries packet=pts_time,pos,flags` lists them; the file
    /// has B-frames, so its first picture is stored later than it is shown.
    #[test]
    fn reads_the_index_of_a_real_ffmpeg_mp4() {
        let points = mp4_keyframes(Path::new(SAMPLE_MP4)).unwrap();
        let expected = [
            (0.0, 48),
            (2.0, 77_029),
            (4.0, 163_045),
            (6.0, 245_432),
            (8.0, 331_437),
        ];
        assert_eq!(
            points.iter().map(|p| (p.time, p.pos)).collect::<Vec<_>>(),
            expected
        );
        // No ffprobe is needed: a scan of a whole film takes over a minute on a hard disk.
        assert_eq!(index(Path::new(SAMPLE_MP4)).unwrap(), points);
        assert!(mp4_keyframes(Path::new(SAMPLE)).is_err(), "not an MP4");
    }

    fn mp4_box(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat()
    }

    fn table(kind: &[u8; 4], version: u8, rows: u32, words: &[u32]) -> Vec<u8> {
        let words: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        mp4_box(kind, &[&[version, 0, 0, 0], &rows.to_be_bytes(), &words])
    }

    /// Four pictures of half a second in two chunks, the second one beyond 4 GB, as large films
    /// have them: 64-bit times and places. The edit list is given.
    fn large_film(edits: &[u32], extra: &[u8]) -> Vec<u8> {
        let header = |scale: u32| {
            [
                [1 << 24, 0, 0, 0, 0, scale].map(u32::to_be_bytes).concat(),
                vec![0; 12],
            ]
            .concat()
        };
        let tables = [
            table(b"stts", 0, 1, &[4, 500]),
            table(b"stss", 0, 2, &[1, 3]),
            table(b"stsc", 0, 1, &[1, 2, 1]),
            mp4_box(
                b"stsz",
                &[&[0; 8], &4u32.to_be_bytes(), &[0, 0, 0, 9].repeat(4)],
            ),
            table(b"co64", 0, 2, &[0, 100, 1, 200]),
            extra.to_vec(),
        ]
        .concat();
        let media = [
            mp4_box(b"mdhd", &[&header(1000)]),
            mp4_box(b"hdlr", &[&[0; 8], b"vide", &[0; 13]]),
            mp4_box(b"minf", &[&mp4_box(b"stbl", &[&tables])]),
        ]
        .concat();
        let edits = table(b"elst", 1, edits.len() as u32 / 5, edits);
        [
            mp4_box(b"mvhd", &[&header(600)]),
            mp4_box(
                b"trak",
                &[&mp4_box(b"edts", &[&edits]), &mp4_box(b"mdia", &[&media])],
            ),
        ]
        .concat()
    }

    const RATE: u32 = 0x1_0000;
    /// An edit without pictures, before the film: 300 of 600 ticks, half a second.
    const WAIT: [u32; 5] = [0, 300, u32::MAX, u32::MAX, RATE];
    const WHOLE: [u32; 5] = [0, 1200, 0, 0, RATE];

    #[test]
    fn reads_large_mp4_files_and_leaves_what_ffmpeg_reads_differently() {
        let points = |edits: &[[u32; 5]], extra: &[u8]| {
            mp4_points(&large_film(&edits.concat(), extra))
                .map(|p| p.iter().map(|p| (p.time, p.pos)).collect::<Vec<_>>())
        };
        let far = (1 << 32) + 200;
        assert_eq!(points(&[], &[]).unwrap(), [(0.0, 100), (1.0, far)]);
        assert_eq!(points(&[WHOLE], &[]).unwrap(), [(0.0, 100), (1.0, far)]);
        assert_eq!(
            points(&[WAIT, WHOLE], &[]).unwrap(),
            [(0.5, 100), (1.5, far)]
        );
        // The film ends after 0.9 s: the second keyframe is never shown.
        assert_eq!(points(&[[0, 540, 0, 0, RATE]], &[]).unwrap(), [(0.0, 100)]);
        for (refused, edits, extra) in [
            ("a cut at the start", vec![[0, 600, 0, 700, RATE]], vec![]),
            ("two parts", vec![WHOLE, WHOLE], vec![]),
            ("half speed", vec![[0, 1200, 0, 0, RATE / 2]], vec![]),
            ("only a wait", vec![WAIT], vec![]),
            ("open GOPs", vec![], table(b"stps", 0, 1, &[2])),
            (
                "open GOPs",
                vec![],
                mp4_box(b"sbgp", &[&[0; 4], b"rap ", &[0; 4]]),
            ),
        ] {
            assert!(points(&edits, &extra).is_err(), "{refused}");
        }
    }

    /// Files come from anywhere: a damaged index is an error or other times, never a panic and
    /// never more work than the tables have rows.
    #[test]
    fn a_damaged_mp4_index_does_not_stop_the_server() {
        let film = std::fs::read(SAMPLE_MP4).unwrap();
        let real = mp4_index(io::Cursor::new(&film)).unwrap();
        for index in [real, large_film(&[WAIT, WHOLE].concat(), &[])] {
            // The first track is the picture; the sound behind it is not read.
            for at in 0..index.len().min(4200) {
                for value in [0, 0xFF] {
                    let mut damaged = index.clone();
                    damaged[at] = value;
                    let _ = mp4_points(&damaged);
                }
                let _ = mp4_points(&index[..at]);
            }
        }
        for at in (0..48).chain(film.len() - 8367..film.len() - 8351) {
            for value in [0, 1, 0xFF] {
                let mut damaged = film.clone();
                damaged[at] = value;
                let _ = mp4_index(io::Cursor::new(damaged));
            }
        }
        let boxes = mp4_box(b"free", &[]).repeat(100_000);
        assert!(mp4_index(io::Cursor::new(boxes)).is_err(), "no index");
    }

    /// An element with an 8-byte size, as a muxer may write it.
    pub(crate) fn el(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = id
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x01);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes()[1..]);
        out.extend_from_slice(payload);
        out
    }

    /// Counts the reads and seeks that reach the file.
    struct Counting<R> {
        inner: R,
        ops: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.ops.set(self.ops.get() + 1);
            self.inner.read(buf)
        }
    }

    impl<R: Seek> Seek for Counting<R> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.ops.set(self.ops.get() + 1);
            self.inner.seek(pos)
        }
    }

    /// A file can list the same seek head many times, or itself: each is followed once, so the
    /// work stays linear in the file size instead of growing with the square of the entries.
    #[test]
    fn repeated_seek_head_links_are_followed_once() {
        const LINKS: usize = 200;
        let link = el(
            SEEK,
            &[
                el(SEEK_ID, &SEEK_HEAD.to_be_bytes()),
                // Relative position 0: the seek head itself.
                el(SEEK_POSITION, &[0]),
            ]
            .concat(),
        );
        let seek_head = el(SEEK_HEAD, &link.repeat(LINKS));
        let tracks = el(
            TRACKS,
            &el(
                TRACK_ENTRY,
                &[el(TRACK_NUMBER, &[1]), el(TRACK_TYPE, &[1])].concat(),
            ),
        );
        // A segment of unknown size: an EBML id, then the all-ones size.
        let mut file = el(EBML, &el(0x4282, b"matroska"));
        file.extend_from_slice(&SEGMENT.to_be_bytes());
        file.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        file.extend_from_slice(&seek_head);
        file.extend_from_slice(&tracks);
        let ops = std::rc::Rc::new(std::cell::Cell::new(0));
        let result = matroska_cues_in(Counting {
            inner: io::Cursor::new(file),
            ops: ops.clone(),
        });
        assert!(result.is_err(), "the file has no cues");
        // One pass over the head plus one follow-up read it again: about 20 operations per link.
        // Following every link re-reads the whole head per link (LINKS times as much).
        assert!(
            ops.get() < 50 * LINKS,
            "{} file operations for {LINKS} links",
            ops.get()
        );
    }

    #[test]
    fn non_matroska_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.mkv");
        std::fs::write(&path, b"not a matroska file at all").unwrap();
        assert!(matroska_cues(&path).is_err());
    }

    #[test]
    fn a_packet_scan_keeps_only_keyframes_and_stops_at_its_limit() {
        let listing = b"0.000000,48,K_\n0.041667,1000,__\n2.000000,77029,K_\n";
        let points = packet_points(&listing[..], 1024).unwrap();
        assert_eq!(
            points.iter().map(|p| (p.time, p.pos)).collect::<Vec<_>>(),
            [(0.0, 48), (2.0, 77_029)]
        );
        // A listing of millions of packets is an error, not a gigabyte in memory.
        let endless = b"0.041667,1000,__\n".repeat(1000);
        assert!(packet_points(&endless[..], 100).is_err());
        assert!(packet_points(&endless[..], 100_000).is_ok());
        // Exactly at the limit nothing is missing.
        let all = endless.len() as u64;
        assert!(packet_points(&endless[..], all).is_ok());
        assert!(packet_points(&endless[..], all - 1).is_err());
    }
}
