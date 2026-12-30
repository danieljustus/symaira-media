//! What ffmpeg gets of a Matroska film for one segment: a single pass that the server makes.
//!
//! ffmpeg can enter such a film only at the pictures its index lists. A segment needs its sound
//! from a little before its first picture, so a second input read that from the listed picture
//! before: 4 to 10 s of film in a real library (2026-12-27), 25 to 60 MB in 4K, all of its sound
//! decoded and thrown away. That was most of the wait after a jump, and while a film downloads
//! the two inputs got in each other's way. The server finds the film's clusters itself: ffmpeg
//! gets the head of the film and then everything from the last cluster [`EARLY`] before the
//! segment on, through its standard input.
//!
//! It also sees the pictures before the first one this way. Entering at a picture it had to guess
//! how deep they refer to each other, and in HEVC films one picture at the start of each segment
//! stood at the time of its neighbour.
//!
//! How deep H.264 does, ffmpeg only knows once it has seen a picture, and it looks at 1 MB before
//! it begins. Some segments start with more sound than that (a real film has 33 tracks of it), and
//! half their pictures stood at wrong times. So the film's first picture comes ahead; it is dropped
//! with all others from before the segment.

use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write};

use symmedia_domain::playback::SeekPoint;

use crate::keyframes::{
    CLUSTER, CLUSTER_TIME, EBML, INFO, Reader, SEGMENT, TIMESTAMP_SCALE, TRACK_ENTRY, TRACK_NUMBER,
    TRACKS, invalid,
};
use crate::subtitles::{BLOCK_GROUP, CODEC_ID, SIMPLE_BLOCK};

/// Seconds of film before a segment that are read for its sound: a decoder needs up to 0.11 s to
/// find its footing (TrueHD), the encoder warms up on two packets (0.17 s of FLAC), and the sound
/// of a picture may lie before it in the file (0.22 s at most so far).
const EARLY: f64 = 0.6;
/// mkvmerge ends clusters at 1.5 MB, ffmpeg at 5 MB: a film's first one tells which it is.
const CLUSTER_SIZE: std::ops::RangeInclusive<u64> = 1_750_000..=6_000_000;
/// More than this is not searched for clusters, the film is read from the segment before.
const MOST: u64 = 32 << 20;
/// Largest head that is taken; real ones have a few KB. The same goes for the first picture.
const MAX_HEAD: u64 = 4 << 20;
/// The first picture is looked for in as many clusters.
const FIRST_CLUSTERS: usize = 4;
/// Elements looked at for the head, and for the first picture. Films from Usenet are foreign
/// input: one made of tiny elements would keep a thread busy for its whole length.
const MOST_ELEMENTS: usize = 10_000;
/// Marks of clusters looked at for one segment, and elements of a cluster until its time, which
/// comes first.
const MOST_MARKS: usize = 1 << 16;
const BEFORE_TIME: usize = 8;
const BLOCK: usize = 1 << 20;

/// The beginning of a Matroska film as a demuxer needs it: without index, attachments and tags.
pub(crate) struct Head {
    bytes: Vec<u8>,
    /// Where the first cluster begins.
    clusters: u64,
    /// Bytes a cluster of this film has at most, as far as the first one tells.
    cluster: u64,
    /// Nanoseconds in one unit of its times.
    scale: u64,
    /// The first picture of an H.264 film in a cluster of its own, empty for others.
    picture: Vec<u8>,
}

impl Head {
    pub(crate) fn read(film: impl Read + Seek) -> io::Result<Self> {
        let mut r = Reader {
            inner: BufReader::new(film),
        };
        let (id, size, start) = r.header()?;
        let size = size.filter(|size| id == EBML && *size <= MAX_HEAD);
        let ebml = start + size.ok_or_else(|| invalid("no EBML header"))?;
        r.seek(0)?;
        let (segment, end) = r.segment()?;
        let (mut parts, mut scale) = (vec![(0, ebml)], 1_000_000);
        let (mut next, mut first, mut video) = (segment, None, None);
        let (mut seen, mut taken) = (0, ebml);
        r.children(end, |r, id, size, start| {
            let element = next;
            next = start.saturating_add(size);
            seen += 1;
            if [INFO, TRACKS].contains(&id) {
                taken = taken.saturating_add(next - element);
            }
            if seen > MOST_ELEMENTS || taken > MAX_HEAD {
                return Err(invalid("no usable head"));
            }
            match id {
                CLUSTER => {
                    first = Some((element, size));
                    return Ok(false);
                }
                INFO => {
                    parts.push((element, next));
                    r.children(next, |r, id, size, _| {
                        if id == TIMESTAMP_SCALE {
                            scale = r.uint(size)?;
                        }
                        Ok(true)
                    })?;
                }
                TRACKS => {
                    parts.push((element, next));
                    r.children(next, |r, id, size, start| {
                        if id == TRACK_ENTRY && video.is_none() {
                            video = h264(r, start.saturating_add(size))?;
                        }
                        Ok(true)
                    })?;
                }
                _ => {}
            }
            Ok(true)
        })?;
        let (clusters, size) = first.ok_or_else(|| invalid("no clusters"))?;
        if parts.len() < 3 {
            return Err(invalid("no usable head"));
        }
        let mut bytes = Vec::new();
        for (i, (from, to)) in parts.into_iter().enumerate() {
            r.seek(from)?;
            r.inner.by_ref().take(to - from).read_to_end(&mut bytes)?;
            if i == 0 {
                // A segment of unknown size: what follows is not all of it.
                bytes.extend(SEGMENT.to_be_bytes());
                bytes.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
            }
        }
        let picture = match video {
            Some(video) => first_picture(&mut r, (clusters, end), video)?,
            None => Vec::new(),
        };
        let (least, most) = CLUSTER_SIZE.into_inner();
        Ok(Self {
            bytes,
            clusters,
            cluster: size.saturating_add(size / 8).clamp(least, most),
            scale,
            picture,
        })
    }

    /// Where to begin for the segment at `at`, and the bytes from there up to it when they had to
    /// be read for that. `before` is a place in the index further ahead, the last resort.
    fn start(
        &self,
        film: &mut (impl Read + Seek),
        before: SeekPoint,
        at: SeekPoint,
    ) -> io::Result<(u64, Vec<u8>)> {
        let span = at.pos.checked_sub(before.pos);
        let span = span.ok_or_else(|| invalid("index out of order"))?;
        let early = span as f64 / (at.time - before.time).max(0.1) * EARLY;
        let near = early as u64 + self.cluster;
        let mut bytes = Vec::new();
        for wanted in [near, 3 * near] {
            let back = wanted.min(span).min(MOST);
            film.seek(SeekFrom::Start(at.pos - back))?;
            let mut more = Vec::with_capacity(back as usize);
            let missing = back - bytes.len() as u64;
            film.by_ref().take(missing).read_to_end(&mut more)?;
            more.append(&mut bytes);
            bytes = more;
            let clusters = clusters(&bytes, self.scale);
            let early = clusters.iter().rev().find(|c| c.time <= at.time - EARLY);
            if let Some(first) = early {
                bytes.drain(..first.at);
                return Ok((at.pos - bytes.len() as u64, bytes));
            }
            if back < wanted {
                break;
            }
        }
        Ok((before.pos, Vec::new()))
    }
}

/// Number of the track described up to `end` when it is H.264.
fn h264<R: Read + Seek>(r: &mut Reader<R>, end: u64) -> io::Result<Option<u64>> {
    let (mut number, mut codec) = (None, Vec::new());
    r.children(end, |r, id, size, _| {
        match id {
            TRACK_NUMBER => number = Some(r.uint(size)?),
            CODEC_ID => {
                r.inner
                    .by_ref()
                    .take(size.min(64))
                    .read_to_end(&mut codec)?;
            }
            _ => {}
        }
        Ok(true)
    })?;
    Ok(number.filter(|_| codec.starts_with(b"V_MPEG4/ISO/AVC")))
}

/// The first picture of the track `video` in a cluster of its own; empty when the first clusters
/// have none.
fn first_picture<R: Read + Seek>(
    r: &mut Reader<R>,
    (from, end): (u64, u64),
    video: u64,
) -> io::Result<Vec<u8>> {
    let (mut picture, mut clusters, mut seen) = (Vec::new(), 0, 0);
    r.seek(from)?;
    r.children(end, |r, id, size, start| {
        seen += 1;
        if id != CLUSTER {
            return Ok(seen < MOST_ELEMENTS);
        }
        clusters += 1;
        let mut time = 0;
        r.children(start.saturating_add(size), |r, id, size, start| {
            let track = match id {
                CLUSTER_TIME => {
                    time = r.uint(size)?;
                    None
                }
                SIMPLE_BLOCK => r.vint(false)?,
                // The block comes first in its group.
                BLOCK_GROUP => {
                    r.header()?;
                    r.vint(false)?
                }
                _ => None,
            };
            seen += 1;
            if track != Some(video) || size > MAX_HEAD {
                return Ok(seen < MOST_ELEMENTS);
            }
            let mut block = Vec::new();
            r.seek(start)?;
            r.inner.by_ref().take(size).read_to_end(&mut block)?;
            let time = element(CLUSTER_TIME, &time.to_be_bytes());
            picture = element(CLUSTER, &[time, element(id, &block)].concat());
            Ok(false)
        })?;
        Ok(picture.is_empty() && clusters < FIRST_CLUSTERS && seen < MOST_ELEMENTS)
    })?;
    Ok(picture)
}

/// An EBML element with its size in eight bytes.
fn element(id: u32, body: &[u8]) -> Vec<u8> {
    let id = id.to_be_bytes();
    let id = &id[id.iter().take_while(|b| **b == 0).count()..];
    let size = (body.len() as u64 | 1 << 56).to_be_bytes();
    [id, &size, body].concat()
}

struct Cluster {
    at: usize,
    /// Seconds.
    time: f64,
}

/// The clusters in `bytes`, which end with one: that tells them from pictures that happen to
/// contain the mark of a cluster.
fn clusters(bytes: &[u8], scale: u64) -> Vec<Cluster> {
    let mark = CLUSTER.to_be_bytes();
    let (mut from, mut left) = (0, MOST_MARKS);
    while let Some(i) = bytes[from..].windows(4).position(|w| w == mark) {
        let (mut found, mut at) = (Vec::new(), from + i);
        loop {
            left -= 1;
            if left == 0 {
                return Vec::new();
            }
            let Some((size, time)) = bytes.get(at..).and_then(cluster) else {
                break;
            };
            let time = time as f64 * scale as f64 / 1e9;
            found.push(Cluster { at, time });
            at = at.saturating_add(size);
            if at == bytes.len() {
                return found;
            }
        }
        from += i + 1;
    }
    Vec::new()
}

/// Size and time of the cluster at the beginning of `bytes`.
fn cluster(bytes: &[u8]) -> Option<(usize, u64)> {
    let mut r = Reader {
        inner: Cursor::new(bytes),
    };
    let (id, size, start) = r.header().ok()?;
    let end = start.checked_add(size.filter(|_| id == CLUSTER)?)?;
    let (mut time, mut seen) = (None, 0);
    let first = |r: &mut Reader<Cursor<&[u8]>>, id, size, _| {
        if id == CLUSTER_TIME {
            time = Some(r.uint(size)?);
        }
        seen += 1;
        Ok(time.is_none() && seen < BEFORE_TIME)
    };
    r.children(end, first).ok()?;
    Some((usize::try_from(end).ok()?, time?))
}

/// Hands `out` what ffmpeg needs for one segment, and on until ffmpeg has enough and closes it.
/// `places`: a listed picture before the segment and its own; none for the film's beginning.
pub(crate) fn feed(
    mut film: impl Read + Seek,
    head: &Head,
    places: Option<(SeekPoint, SeekPoint)>,
    out: &mut impl Write,
) -> io::Result<()> {
    out.write_all(&head.bytes)?;
    let (mut from, mut bytes) = (head.clusters, Vec::new());
    if let Some((before, at)) = places {
        out.write_all(&head.picture)?;
        (from, bytes) = head.start(&mut film, before, at)?;
    }
    out.write_all(&bytes)?;
    film.seek(SeekFrom::Start(from + bytes.len() as u64))?;
    let mut mark = [0; 4];
    film.read_exact(&mut mark)?;
    if mark != CLUSTER.to_be_bytes() {
        return Err(invalid("no cluster where the index says"));
    }
    out.write_all(&mark)?;
    let mut block = vec![0; BLOCK];
    loop {
        match film.read(&mut block)? {
            0 => return Ok(()),
            n => out.write_all(&block[..n])?,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::*;

    const FILM: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/keyframes_2s.mkv"
    );

    /// ffmpeg gets the head, then whole clusters from the one before the segment's sound on.
    #[test]
    fn a_segment_is_fed_from_the_cluster_before_its_sound() {
        let film = std::fs::read(FILM).unwrap();
        let points = crate::keyframes::matroska_cues(FILM.as_ref()).unwrap();
        let head = Head::read(File::open(FILM).unwrap()).unwrap();
        let fed = |places| {
            let mut out = Vec::new();
            feed(File::open(FILM).unwrap(), &head, places, &mut out).unwrap();
            let picture = if places.is_some() {
                &head.picture[..]
            } else {
                &[]
            };
            let ahead = [&head.bytes, picture].concat();
            assert!(out.starts_with(&ahead));
            out.split_off(ahead.len())
        };
        assert_eq!(fed(None), film[head.clusters as usize..]);
        // The first picture of the film, a whole one, in a cluster that begins with it.
        assert_eq!(cluster(&head.picture), Some((head.picture.len(), 0)));
        let block = &head.picture[4 + 8 + 1 + 8 + 8..];
        assert_eq!((block[0], &block[9..13]), (0xA3, &[0x81, 0, 0, 0x80][..]));
        let at = film.windows(block.len() - 9).position(|w| *w == block[9..]);
        assert!(at.is_some_and(|at| at as u64 > head.clusters));
        // Other films need none.
        let hevc = FILM.replace("keyframes_2s", "hevc_open_gop");
        assert!(
            Head::read(File::open(hevc).unwrap())
                .unwrap()
                .picture
                .is_empty()
        );
        let (before, at) = (points[1], points[2]);
        let out = fed(Some((before, at)));
        let from = film.len() - out.len();
        assert!((before.pos..at.pos).contains(&(from as u64)));
        let time = cluster(&out).unwrap().1 as f64 / 1e3;
        assert!(time <= at.time - EARLY, "{time} for {}", at.time);
        assert_eq!(out, film[from..]);
        // The index leads elsewhere: from the place before it, and when that is wrong, too,
        // better no segment than one from anywhere.
        let wrong = |p: SeekPoint| SeekPoint {
            pos: p.pos + 1,
            ..p
        };
        let from_before = fed(Some((before, wrong(at))));
        assert_eq!(from_before, film[before.pos as usize..]);
        let places = Some((wrong(before), wrong(at)));
        let film = File::open(FILM).unwrap();
        assert!(feed(film, &head, places, &mut Vec::new()).is_err());
    }

    /// Real films: clusters far shorter than the distance between two listed pictures, and
    /// pictures that contain the mark of a cluster.
    #[test]
    fn the_last_early_cluster_is_found_between_two_pictures() {
        let element = |id: &[u8], body: &[u8]| {
            let size = (body.len() as u32 | 0x1000_0000).to_be_bytes();
            [id, &size, body].concat()
        };
        let mark = CLUSTER.to_be_bytes();
        let block = [&[0x81, 0, 0, 0x80][..], &mark, &[0x12, 0x34]].concat();
        let made = |ms: u16| {
            let time = element(&[0xE7], &ms.to_be_bytes());
            element(&mark, &[time, element(&[0xA3], &block)].concat())
        };
        let film: Vec<Vec<u8>> = (0..20).map(|i| made(10_000 + i * 200)).collect();
        let size = film[0].len();
        let whole = film.concat();
        let mut head = Head {
            bytes: Vec::new(),
            clusters: 0,
            cluster: 100,
            scale: 1_000_000,
            picture: Vec::new(),
        };
        let place = |i: usize| SeekPoint {
            time: 10.0 + i as f64 * 0.2,
            pos: (i * size) as u64,
        };
        let start = |before, at| {
            let mut film = Cursor::new(&whole);
            head.start(&mut film, place(before), place(at)).unwrap()
        };
        // 0.6 s are three clusters.
        let found = (12 * size as u64, film[12..15].concat());
        assert_eq!(start(0, 15), found);
        // In the middle of a cluster: the first whole one counts.
        assert_eq!(clusters(&whole[size + 3..], 1_000_000).len(), 18);
        assert!(clusters(&whole[..size - 1], 1_000_000).is_empty());
        // None is early enough: from the listed picture on.
        assert_eq!(start(14, 15), (14 * size as u64, Vec::new()));
        // Clusters larger than expected take a second look.
        head.cluster = 1;
        let mut whole = Cursor::new(&whole);
        assert_eq!(head.start(&mut whole, place(0), place(15)).unwrap(), found);
    }

    /// Films from Usenet are foreign input: neither tiny clusters without end nor marks inside
    /// other elements may keep a thread busy, and a head with more than it needs is no head.
    #[test]
    fn a_crafted_film_takes_neither_long_nor_much() {
        let mark = CLUSTER.to_be_bytes();
        // Clusters of eight bytes, one after the other; the last one is cut off.
        let tiny = [&mark[..], &[0x83, 0xE7, 0x81, 0]].concat().repeat(1 << 17);
        // Marks in elements nobody knows, each of a cluster to the end of the film without a time.
        let voids = [&[0xEC, 0x88][..], &mark, &[0x1F, 0xFF, 0xFF, 0xFE]].concat();
        let (sent, done) = std::sync::mpsc::channel();
        for film in [tiny[..tiny.len() - 1].to_vec(), voids.repeat(100_000)] {
            let sent = sent.clone();
            std::thread::spawn(move || sent.send(clusters(&film, 1_000_000).len()));
            let found = done.recv_timeout(std::time::Duration::from_secs(5));
            assert_eq!(found, Ok(0));
        }

        let film = std::fs::read(FILM).unwrap();
        let (mut r, mut info) = (
            Reader {
                inner: Cursor::new(&film[..]),
            },
            None,
        );
        let (segment, end) = r.segment().unwrap();
        r.children(end, |_, id, size, start| {
            info = (id == INFO).then_some(start as usize..(start + size) as usize);
            Ok(info.is_none())
        })
        .unwrap();
        let info = element(INFO, &film[info.unwrap()]);
        let padded = element(
            INFO,
            &[&info[12..], &element(0xEC, &vec![0; 1 << 20])].concat(),
        );
        let made = |infos: usize| {
            let mut made = film[..segment as usize].to_vec();
            // Its size is no longer known.
            made.truncate(segment as usize - 8);
            made.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
            made.extend(padded.repeat(infos));
            made.extend(&film[segment as usize..]);
            Head::read(Cursor::new(made)).map(|head| head.bytes.len())
        };
        assert!(made(1).unwrap() > 1 << 20);
        assert!(made(20).is_err());
        let tiny = [
            &film[..segment as usize],
            &[0xEC, 0x80].repeat(MOST_ELEMENTS),
        ]
        .concat();
        assert!(Head::read(Cursor::new([&tiny, &film[segment as usize..]].concat())).is_err());
    }
}
