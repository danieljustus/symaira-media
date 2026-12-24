//! Seekable keyframes of a file, the boundaries of its HLS segments (ADR 0002).
//!
//! Matroska: read the Cues element (a few kilobytes, milliseconds even on slow disks). ffmpeg seeks
//! to cue points, so segments starting there begin exactly where planned. Other containers: one
//! ffprobe packet scan.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use symmedia_domain::playback::SeekPoint;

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
pub(crate) const CLUSTER: u32 = 0x1F43_B675;

/// Cues larger than this are not trusted (corrupt sizes); real ones are kilobytes to a few megabytes.
const MAX_CUES: u64 = 64 << 20;
/// Further seek heads followed from the first ones; real files link one, rarely two.
const MAX_SEEK_HEADS: usize = 8;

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

    pub(crate) fn seek(&mut self, pos: u64) -> io::Result<()> {
        self.inner.seek(SeekFrom::Start(pos)).map(|_| ())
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
            seek_head(&mut r, start + size, segment, &mut seeks)?;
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
    r.seek(start)?;
    read_cues(&mut r, start + size, segment, scale, video)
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

/// Keyframes by packet scan; for containers without cues. Reads the whole file once.
pub fn ffprobe_keyframes(ffprobe: &Path, path: &Path) -> io::Result<Vec<SeekPoint>> {
    let output = Command::new(ffprobe)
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
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let mut points: Vec<SeekPoint> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(',');
            let time = parts.next()?.parse().ok()?;
            let pos = parts.next()?.parse().ok()?;
            parts
                .next()?
                .starts_with('K')
                .then_some(SeekPoint { time, pos })
        })
        .collect();
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(points)
}

/// Seek points of any supported file: Matroska cues first, packet scan otherwise.
pub fn seek_points(ffprobe: &Path, path: &Path) -> io::Result<Vec<SeekPoint>> {
    match matroska_cues(path) {
        Ok(points) => Ok(points),
        Err(_) => ffprobe_keyframes(ffprobe, path),
    }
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
}
