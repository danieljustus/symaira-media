//! Intro and credits of video files (D96), so the players can offer "Skip intro" and "Next
//! episode".
//!
//! Two sources; the chapter wins over the sound for its kind. Chapter names in the file
//! ("Intro", "Opening", "Credits", "Abspann"). And for series the audio itself: the episodes of
//! a season share their opening and often their closing music. The server decodes the start and
//! the end of every episode (ffmpeg as a separate process, ADR 0002), turns the sound into 32
//! bits per 1/16 s (signs of energy differences between neighbouring frequency bands and frames,
//! after Haitsma and Kalker 2002) and looks for the longest stretch two neighbouring episodes
//! have in common. Films have no partner to compare with and get chapter marks only.
//!
//! The results live in `file_markers`, tied to size and modification time of the file; a
//! changed file or a new [`VERSION`] of the analysis is looked at again. One sweep job works
//! through the titles one after the other, so the analysis never takes more than one worker.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth;
use crate::library::library_scope;
use crate::probe::{self, ProbeChapter, Stream, StreamKind};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use symmedia_domain::permissions::PermissionSet;

/// Raised whenever the analysis changes, so every file is looked at again.
pub const VERSION: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    Intro,
    Credits,
}

/// A stretch of a file in seconds from its start.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub kind: MarkerKind,
    pub start: f64,
    pub end: f64,
}

// ---------------------------------------------------------------------------------------
// Chapters
// ---------------------------------------------------------------------------------------

/// Words of chapter names that mean the opening; checked before the credit words, so
/// "Opening Credits" is an intro.
const INTRO_WORDS: &[&str] = &[
    "intro",
    "opening",
    "op",
    "vorspann",
    "titelsequenz",
    "title sequence",
    "main title",
    "main titles",
];
const CREDIT_WORDS: &[&str] = &[
    "credits",
    "credit",
    "ending",
    "ed",
    "outro",
    "abspann",
    "end titles",
    "closing",
];

/// `name` contains `word` as a whole word ("op" in "OP 1", not in "Operation").
fn has_word(name: &str, word: &str) -> bool {
    name.match_indices(word).any(|(at, _)| {
        let before = name[..at].chars().next_back();
        let after = name[at + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Intro and credits from named chapters; the first chapter of each kind counts.
pub fn from_chapters(chapters: &[ProbeChapter], duration: f64) -> Vec<Marker> {
    let mut out: Vec<Marker> = Vec::new();
    for chapter in chapters {
        let Some(name) = chapter.title.as_deref().map(str::to_lowercase) else {
            continue;
        };
        let kind = if INTRO_WORDS.iter().any(|w| has_word(&name, w)) {
            MarkerKind::Intro
        } else if CREDIT_WORDS.iter().any(|w| has_word(&name, w)) {
            MarkerKind::Credits
        } else {
            continue;
        };
        let length = chapter.end - chapter.start;
        // An "intro" of half the film is a mislabelled chapter, not something to skip.
        let plausible = match kind {
            MarkerKind::Intro => (3.0..=300.0).contains(&length) && chapter.start < duration * 0.5,
            MarkerKind::Credits => length >= 3.0 && chapter.start > duration * 0.5,
        };
        if plausible && !out.iter().any(|m| m.kind == kind) {
            out.push(Marker {
                kind,
                start: chapter.start,
                end: chapter.end,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Fingerprints
// ---------------------------------------------------------------------------------------

/// Samples per second of the decoded audio; speech and music below 2 kHz is all it needs.
pub const RATE: u32 = 8000;
/// Samples of one frame (0.256 s) and the step between frames (1/16 s).
const FRAME: usize = 2048;
const HOP: usize = 500;
/// 33 bands between 300 Hz and 2 kHz give 32 bits per frame.
const BANDS: usize = 33;
const LOW_HZ: f64 = 300.0;
const HIGH_HZ: f64 = 2000.0;
/// Frames quieter than this (RMS of 16-bit samples) never match: digital silence would make
/// every pause look shared.
const SILENCE_RMS: f64 = 60.0;

pub const fn frame_secs() -> f64 {
    HOP as f64 / RATE as f64
}

/// The fingerprint of a stretch of audio: 32 bits per frame and whether the frame is loud
/// enough to count.
#[derive(Clone, Debug, Default)]
pub struct Print {
    pub bits: Vec<u32>,
    pub loud: Vec<bool>,
}

/// In-place radix-2 FFT of one length (a power of two). The bit reversal and the twiddles
/// are worked out once, not again for every frame of a fingerprint.
struct Fft {
    swaps: Vec<(usize, usize)>,
    /// The twiddles of stage `len` at `len / 2 - 1..len - 1`.
    twiddles: Vec<(f64, f64)>,
}

impl Fft {
    fn new(n: usize) -> Self {
        let mut swaps = Vec::new();
        let mut j = 0;
        for i in 1..n {
            let mut bit = n >> 1;
            while j & bit != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j |= bit;
            if i < j {
                swaps.push((i, j));
            }
        }
        let mut twiddles = Vec::with_capacity(n);
        let mut len = 2;
        while len <= n {
            let angle = -2.0 * std::f64::consts::PI / len as f64;
            let (w_re, w_im) = (angle.cos(), angle.sin());
            // The rotation each frame used to repeat, so every print stays the same bit for bit.
            let (mut c_re, mut c_im) = (1.0, 0.0);
            for _ in 0..len / 2 {
                twiddles.push((c_re, c_im));
                (c_re, c_im) = (c_re * w_re - c_im * w_im, c_re * w_im + c_im * w_re);
            }
            len <<= 1;
        }
        Self { swaps, twiddles }
    }

    /// Transforms `re`/`im` of the length given to [`Fft::new`].
    fn run(&self, re: &mut [f64], im: &mut [f64]) {
        for &(i, j) in &self.swaps {
            re.swap(i, j);
            im.swap(i, j);
        }
        let n = re.len();
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let twiddles = &self.twiddles[half - 1..len - 1];
            for (re, im) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
                let (a_re, b_re) = re.split_at_mut(half);
                let (a_im, b_im) = im.split_at_mut(half);
                let pairs = a_re.iter_mut().zip(a_im).zip(b_re.iter_mut().zip(b_im));
                for (((a_re, a_im), (b_re, b_im)), &(c_re, c_im)) in pairs.zip(twiddles) {
                    let t_re = *b_re * c_re - *b_im * c_im;
                    let t_im = *b_re * c_im + *b_im * c_re;
                    *b_re = *a_re - t_re;
                    *b_im = *a_im - t_im;
                    *a_re += t_re;
                    *a_im += t_im;
                }
            }
            len <<= 1;
        }
    }
}

/// Fingerprint of mono 16-bit samples at [`RATE`].
pub fn fingerprint(samples: &[i16]) -> Print {
    if samples.len() < FRAME {
        return Print::default();
    }
    let window: Vec<f64> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FRAME as f64).cos())
        .collect();
    let ratio = (HIGH_HZ / LOW_HZ).powf(1.0 / BANDS as f64);
    let edges: Vec<usize> = (0..=BANDS)
        .map(|b| (LOW_HZ * ratio.powi(b as i32) * FRAME as f64 / f64::from(RATE)).round() as usize)
        .collect();
    let frames = (samples.len() - FRAME) / HOP + 1;
    let mut print = Print {
        bits: Vec::with_capacity(frames),
        loud: Vec::with_capacity(frames),
    };
    let fft = Fft::new(FRAME);
    let (mut re, mut im) = (vec![0.0; FRAME], vec![0.0; FRAME]);
    let mut previous = [0.0f64; BANDS];
    for n in 0..frames {
        let chunk = &samples[n * HOP..n * HOP + FRAME];
        let mut power = 0.0;
        for (i, &s) in chunk.iter().enumerate() {
            let s = f64::from(s);
            power += s * s;
            re[i] = s * window[i];
            im[i] = 0.0;
        }
        fft.run(&mut re, &mut im);
        let mut energy = [0.0f64; BANDS];
        for (b, e) in energy.iter_mut().enumerate() {
            *e = (edges[b]..edges[b + 1].max(edges[b] + 1))
                .map(|k| re[k] * re[k] + im[k] * im[k])
                .sum();
        }
        let mut bits = 0u32;
        for m in 0..BANDS - 1 {
            let now = energy[m] - energy[m + 1];
            let before = previous[m] - previous[m + 1];
            if now - before > 0.0 {
                bits |= 1 << m;
            }
        }
        let rms = (power / FRAME as f64).sqrt();
        print.bits.push(bits);
        // The first frame has nothing to differ from.
        print.loud.push(n > 0 && rms >= SILENCE_RMS);
        previous = energy;
    }
    print
}

// ---------------------------------------------------------------------------------------
// Matching
// ---------------------------------------------------------------------------------------

/// Bit errors a frame pair may have to count as a hit, both when offsets are voted for and
/// while a shared stretch is followed. Random frames differ in at most 8 of 32 bits in 0.35 %
/// of the cases. Two encodes of the same opening hit in 18 to 23 % of the frames (The Last of
/// Us, measured); the rest of their bits flip, because the frames of two files never line up
/// exactly, so an average of the bit errors cannot tell them from chance but the hits can.
const VOTE_BITS: u32 = 8;
/// Frames around each frame in which hits are counted (3 s), and the hits a shared stretch
/// needs in them: chance gets there in 0.07 % of the windows, a shared opening in 99 %.
const WINDOW: usize = 48;
const WINDOW_HITS: usize = 3;
/// Offsets looked at more closely, best votes first.
const CANDIDATES: usize = 5;

/// Frames `a_start..a_start + len` of `a` sound like `b_start..b_start + len` of `b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shared {
    pub a_start: usize,
    pub b_start: usize,
    pub len: usize,
}

/// The longest stretch both prints share, at least `min` and at most `max` frames long.
pub fn longest_shared(a: &Print, b: &Print, min: usize, max: usize) -> Option<Shared> {
    let (na, nb) = (a.bits.len(), b.bits.len());
    if na == 0 || nb == 0 {
        return None;
    }
    // Offset `d` pairs frame i of `a` with frame i - d of `b`. Votes above what chance gives
    // for that overlap, so long overlaps do not win on size alone.
    let chance = 0.0035;
    let mut scored: Vec<(f64, isize)> = Vec::new();
    for d in -(nb as isize - 1)..na as isize {
        let i0 = d.max(0) as usize;
        let i1 = na.min((nb as isize + d) as usize);
        if i1 <= i0 + min {
            continue;
        }
        // Counted without branches over zipped slices: this loop runs for every offset of
        // every pair and is most of the matching time.
        let j0 = (i0 as isize - d) as usize;
        let j1 = j0 + (i1 - i0);
        let (mut votes, mut loud) = (0u32, 0u32);
        let frames = a.bits[i0..i1].iter().zip(&a.loud[i0..i1]);
        for ((x, x_loud), (y, y_loud)) in frames.zip(b.bits[j0..j1].iter().zip(&b.loud[j0..j1])) {
            let both = u32::from(*x_loud & *y_loud);
            loud += both;
            votes += both & u32::from((x ^ y).count_ones() <= VOTE_BITS);
        }
        scored.push((f64::from(votes) - chance * f64::from(loud), d));
    }
    scored.sort_by(|x, y| y.0.total_cmp(&x.0));
    let mut picked: Vec<isize> = Vec::new();
    for (_, d) in scored {
        if picked.len() == CANDIDATES {
            break;
        }
        // Neighbouring offsets are the same match a frame off.
        if picked.iter().all(|p| (p - d).abs() > 16) {
            picked.push(d);
        }
    }
    let mut best: Option<Shared> = None;
    for d in picked {
        let i0 = d.max(0) as usize;
        let i1 = na.min((nb as isize + d) as usize);
        // Quiet frames never hit, so shared silence never makes a stretch.
        let hits: Vec<bool> = (i0..i1)
            .map(|i| {
                let j = (i as isize - d) as usize;
                a.loud[i] && b.loud[j] && (a.bits[i] ^ b.bits[j]).count_ones() <= VOTE_BITS
            })
            .collect();
        for (start, end) in runs(&hits) {
            let len = end - start;
            if (min..=max).contains(&len) && best.is_none_or(|b| len > b.len) {
                best = Some(Shared {
                    a_start: i0 + start,
                    b_start: (i0 as isize + start as isize - d) as usize,
                    len,
                });
            }
        }
    }
    best
}

/// Dips shorter than this (2 s) inside one stretch do not split it.
const MERGE_GAP: usize = 32;
/// An edge needs [`EDGE_HITS`] hits within this many frames (1 s), so a lone chance hit next
/// to the stretch does not stretch it.
const EDGE: usize = 16;
const EDGE_HITS: usize = 3;

/// Stretches `start..end` in which every frame has at least [`WINDOW_HITS`] hits within
/// [`WINDOW`] frames around it, short dips bridged; the edges move inwards to the first and
/// the last hit with more hits close by, so they sit on the shared sound itself.
fn runs(hits: &[bool]) -> Vec<(usize, usize)> {
    let n = hits.len();
    let mut sum = vec![0usize; n + 1];
    for (i, &hit) in hits.iter().enumerate() {
        sum[i + 1] = sum[i] + usize::from(hit);
    }
    let count = |from: usize, to: usize| sum[to.min(n)] - sum[from.min(n)];
    let half = WINDOW / 2;
    let shared = |c: usize| count(c.saturating_sub(half), c + half) >= WINDOW_HITS;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut c = 0;
    while c < n {
        if !shared(c) {
            c += 1;
            continue;
        }
        let start = c;
        while c < n && shared(c) {
            c += 1;
        }
        match spans.last_mut() {
            Some(last) if start - last.1 <= MERGE_GAP => last.1 = c,
            _ => spans.push((start, c)),
        }
    }
    spans
        .into_iter()
        .filter_map(|(start, end)| {
            let first = (start..end).find(|&i| hits[i] && count(i, i + EDGE) >= EDGE_HITS)?;
            let last = (start..end)
                .rev()
                .find(|&i| hits[i] && count((i + 1).saturating_sub(EDGE), i + 1) >= EDGE_HITS)?;
            (last >= first).then_some((first, last + 1))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// Analysis of a title
// ---------------------------------------------------------------------------------------

/// Audio windows: the opening is looked for in the first 40 % (at most 15 minutes, cold opens
/// of hour-long dramas run long), the credits in the last 25 % (at most 7 minutes).
const INTRO_SHARE: f64 = 0.4;
const INTRO_MAX_SECS: f64 = 900.0;
const CREDITS_SHARE: f64 = 0.25;
const CREDITS_MAX_SECS: f64 = 420.0;
/// Lengths a shared stretch may have. Shorter is a jingle or a logo; an "intro" longer than
/// 2.5 minutes is more likely a scene both parts of a double episode share.
const INTRO_MIN_SECS: f64 = 15.0;
const INTRO_LONGEST_SECS: f64 = 150.0;
const CREDITS_MIN_SECS: f64 = 15.0;

/// One file as the analysis needs it.
#[derive(Clone, Debug)]
pub struct AnalysisFile {
    pub id: i64,
    pub path: PathBuf,
    pub size: i64,
    pub mtime: i64,
    pub duration: f64,
    /// Stream index of the default (else first) audio track.
    pub audio: Option<u32>,
    /// Season and episode for series; films and unknown episodes have none.
    pub episode: Option<(u32, u32)>,
}

/// Where a window of a file starts and how long it is, in seconds.
fn intro_window(duration: f64) -> (f64, f64) {
    (0.0, (duration * INTRO_SHARE).min(INTRO_MAX_SECS))
}

fn credits_window(duration: f64) -> (f64, f64) {
    let len = (duration * CREDITS_SHARE).min(CREDITS_MAX_SECS);
    ((duration - len).max(0.0), len)
}

/// Decodes `len` seconds from `start` of one audio stream as mono 16-bit samples at [`RATE`].
pub type Decode<'a> = dyn Fn(&Path, Option<u32>, f64, f64) -> Result<Vec<i16>, String> + 'a;

/// Markers of every file of a title. `chapters` reads the chapter list of a file.
pub fn analyse(
    files: &[AnalysisFile],
    chapters: &dyn Fn(&Path) -> Vec<ProbeChapter>,
    decode: &Decode<'_>,
) -> Vec<(i64, Vec<Marker>)> {
    let mut found: HashMap<i64, Vec<Marker>> = files
        .iter()
        .map(|f| (f.id, from_chapters(&chapters(&f.path), f.duration)))
        .collect();
    let mut seasons: BTreeMap<u32, Vec<&AnalysisFile>> = BTreeMap::new();
    for file in files {
        if let Some((season, _)) = file.episode
            && file.duration > 0.0
        {
            seasons.entry(season).or_default().push(file);
        }
    }
    let secs = frame_secs();
    for (_, mut episodes) in seasons {
        if episodes.len() < 2 {
            continue;
        }
        episodes.sort_by_key(|f| (f.episode, f.id));
        for (kind, window, min_secs, max_secs) in [
            (
                MarkerKind::Intro,
                intro_window as fn(f64) -> (f64, f64),
                INTRO_MIN_SECS,
                INTRO_LONGEST_SECS,
            ),
            (
                MarkerKind::Credits,
                credits_window,
                CREDITS_MIN_SECS,
                f64::INFINITY,
            ),
        ] {
            // Nothing to find when every episode has the chapter already.
            if episodes
                .iter()
                .all(|f| found[&f.id].iter().any(|m| m.kind == kind))
            {
                continue;
            }
            let prints: Vec<Option<(f64, Print)>> = episodes
                .iter()
                .map(|f| {
                    let (start, len) = window(f.duration);
                    match decode(&f.path, f.audio, start, len) {
                        Ok(samples) => Some((start, fingerprint(&samples))),
                        Err(e) => {
                            let _ = symaira_core_log::default_logger()
                                .warn(format!("markers: file {} not decoded: {e}", f.id));
                            None
                        }
                    }
                })
                .collect();
            let min = (min_secs / secs).ceil() as usize;
            let max = if max_secs.is_finite() {
                (max_secs / secs) as usize
            } else {
                usize::MAX
            };
            let mut best: HashMap<i64, Marker> = HashMap::new();
            let mut offer = |id: i64, marker: Marker| {
                let longer = best
                    .get(&id)
                    .is_none_or(|b| marker.end - marker.start > b.end - b.start);
                if longer {
                    best.insert(id, marker);
                }
            };
            // Each episode against the next two: one partner may lack the opening (a double
            // episode, a special cold open) or have a poorer encode. Another version of the
            // same episode is no partner: it shares all of its sound, so the whole window
            // would pass for the opening.
            let list = &episodes;
            let pairs = (0..list.len()).flat_map(|k| {
                (k + 1..list.len())
                    .filter(move |&l| list[l].episode != list[k].episode)
                    .take(2)
                    .map(move |l| (k, l))
            });
            for (k, l) in pairs {
                let (Some((a_at, a)), Some((b_at, b))) = (&prints[k], &prints[l]) else {
                    continue;
                };
                let Some(shared) = longest_shared(a, b, min, max) else {
                    continue;
                };
                let span = |at: f64, start: usize| Marker {
                    kind,
                    start: at + start as f64 * secs,
                    end: at
                        + (start + shared.len) as f64 * secs
                        + (FRAME - HOP) as f64 / f64::from(RATE),
                };
                offer(episodes[k].id, span(*a_at, shared.a_start));
                offer(episodes[l].id, span(*b_at, shared.b_start));
            }
            for file in &episodes {
                let markers = found.get_mut(&file.id).expect("every file");
                if markers.iter().any(|m| m.kind == kind) {
                    continue;
                }
                if let Some(mut marker) = best.remove(&file.id) {
                    marker.end = marker.end.min(file.duration);
                    markers.push(marker);
                }
            }
        }
    }
    let mut out: Vec<(i64, Vec<Marker>)> = found.into_iter().collect();
    for (_, markers) in &mut out {
        markers.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    out.sort_by_key(|(id, _)| *id);
    out
}

/// A decode that takes longer is killed; a hang (dead network share) must not stop the sweep.
const DECODE_TIMEOUT: Duration = Duration::from_secs(300);

/// ffmpeg reads one audio stream of a window and writes raw samples to a pipe.
pub fn ffmpeg_decode(
    ffmpeg: &Path,
    file: &Path,
    audio: Option<u32>,
    start: f64,
    len: f64,
) -> Result<Vec<i16>, String> {
    let map = audio.map_or_else(|| "0:a:0".to_owned(), |i| format!("0:{i}"));
    let mut child = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-threads", "1", "-ss"])
        .arg(format!("{start:.3}"))
        .arg("-t")
        .arg(format!("{len:.3}"))
        .arg("-i")
        .arg(file)
        .args(["-map", &map, "-vn", "-sn", "-dn", "-ac", "1", "-ar"])
        .arg(RATE.to_string())
        .args(["-f", "s16le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg could not be started: {e}"))?;
    let out = child.stdout.take().expect("piped");
    let err = child.stderr.take().expect("piped");
    // The answer is raw PCM of the requested length; anything more belongs to a broken file.
    let limit = (len.max(0.0) as u64 * u64::from(RATE) * 2) + (1 << 16);
    let reader = std::thread::spawn(move || crate::playback::bounded_read(out, limit));
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err.take(64 << 10).read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if started.elapsed() >= DECODE_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("ffmpeg timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let bytes = reader
        .join()
        .map_err(|_| "reader panicked".to_owned())?
        .map_err(|e| e.to_string())?
        .ok_or("more audio than asked for")?;
    let stderr = err_reader.join().unwrap_or_default();
    if !status.success() {
        return Err(String::from_utf8_lossy(&stderr).trim().to_owned());
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect())
}

/// The audio track the analysis listens to: the default one, else the first.
pub fn audio_stream(streams: &[Stream]) -> Option<u32> {
    let audio = || streams.iter().filter(|s| s.kind == StreamKind::Audio);
    audio()
        .find(|s| s.default)
        .or_else(|| audio().next())
        .map(|s| s.index)
}

// ---------------------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------------------

/// The next episode after a file, as the players offer it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NextEpisode {
    pub file_id: i64,
    pub season: u32,
    pub episode: u32,
}

impl Store {
    /// Current markers of files; files never analysed or changed since are missing.
    pub fn file_markers(&self, file_ids: &[i64]) -> Result<HashMap<i64, Vec<Marker>>, StoreError> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let list: Vec<String> = file_ids.iter().map(i64::to_string).collect();
        let sql = format!(
            "SELECT m.file_id, m.markers FROM file_markers m JOIN media_file f ON f.id = m.file_id
             WHERE m.file_id IN ({}) AND m.size = f.size AND m.mtime = f.mtime",
            list.join(", ")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, json) = row?;
            out.insert(id, serde_json::from_str(&json).unwrap_or_default());
        }
        Ok(out)
    }

    /// Titles with a video file that was never analysed, changed since, or analysed by an
    /// older version.
    fn markers_due(&self, limit: usize) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT DISTINCT f.title_id FROM media_file f
             JOIN library l ON l.id = f.library_id
             LEFT JOIN file_markers m ON m.file_id = f.id
             WHERE f.title_id IS NOT NULL AND f.probe_error IS NULL AND l.kind IN ('movie', 'series')
               AND f.stream_download_id IS NULL
               AND (m.file_id IS NULL OR m.size != f.size OR m.mtime != f.mtime OR m.version != ?1)
             ORDER BY f.title_id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![VERSION, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The video files of a title with what the analysis needs.
    fn analysis_files(&self, title_id: i64) -> Result<Vec<AnalysisFile>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT f.id, l.path, f.rel_path, f.size, f.mtime, f.duration, f.streams, e.season, e.number
             FROM media_file f JOIN library l ON l.id = f.library_id
             LEFT JOIN episode e ON e.id = f.episode_id
             WHERE f.title_id = ?1 AND f.probe_error IS NULL AND l.kind IN ('movie', 'series')
               AND f.stream_download_id IS NULL
             ORDER BY f.id",
        )?;
        let rows = stmt.query_map([title_id], |r| {
            let root: String = r.get(1)?;
            let rel: String = r.get(2)?;
            let streams: Vec<Stream> =
                serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default();
            let season: Option<u32> = r.get(7)?;
            let number: Option<u32> = r.get(8)?;
            Ok(AnalysisFile {
                id: r.get(0)?,
                path: Path::new(&root).join(rel),
                size: r.get(3)?,
                mtime: r.get(4)?,
                duration: r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                audio: audio_stream(&streams),
                episode: season.zip(number),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn put_markers(&self, file: &AnalysisFile, markers: &[Marker]) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO file_markers (file_id, size, mtime, version, markers, analysed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (file_id) DO UPDATE SET size = excluded.size, mtime = excluded.mtime,
                version = excluded.version, markers = excluded.markers,
                analysed_at = excluded.analysed_at",
            params![
                file.id,
                file.size,
                file.mtime,
                VERSION,
                serde_json::to_string(markers)?,
                auth::now()
            ],
        )?;
        Ok(())
    }

    /// The first playable file of the following episode of the same series, inside the
    /// caller's libraries. Specials (season 0) only follow specials.
    pub fn next_episode(
        &self,
        file_id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<NextEpisode>, StoreError> {
        let sql = format!(
            "SELECT f.id, e.season, e.number
             FROM media_file cf
             JOIN episode ce ON ce.id = cf.episode_id
             JOIN media_file f ON f.title_id = cf.title_id
             JOIN episode e ON e.id = f.episode_id
             JOIN library l ON l.id = f.library_id
             WHERE cf.id = ?1 AND f.probe_error IS NULL AND l.kind = 'series'
               AND (e.season, e.number) > (ce.season, ce.number)
               AND (e.season > 0 OR ce.season = 0){}{}
             ORDER BY e.season, e.number, f.id LIMIT 1",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "f.title_id")
        );
        Ok(self
            .conn()
            .query_row(&sql, [file_id], |r| {
                Ok(NextEpisode {
                    file_id: r.get(0)?,
                    season: r.get(1)?,
                    episode: r.get(2)?,
                })
            })
            .optional()?)
    }
}

// ---------------------------------------------------------------------------------------
// Job
// ---------------------------------------------------------------------------------------

const SWEEP_KEY: &str = "markers";
/// Work of one sweep run before it hands the worker back and queues the rest.
const SWEEP_BUDGET: Duration = Duration::from_secs(600);

/// Queues the sweep over every title whose files need a look (server start, after a match or
/// an import).
pub fn enqueue(state: &AppState) {
    enqueue_at(state, auth::now());
}

fn enqueue_at(state: &AppState, at: i64) {
    crate::jobs::enqueue(state, SWEEP_KEY, SWEEP_KEY, &json!({}), at);
}

/// One sweep run (blocking): analyses titles until the budget is spent, then queues itself
/// again for the rest.
pub fn sweep(state: &AppState) -> Result<Value, String> {
    let ffprobe = state.ffprobe().to_path_buf();
    let ffmpeg = state.transcoding().ffmpeg.clone();
    // Without ffmpeg every episode would be stored as analysed without a result and never be
    // looked at again; the job fails instead and runs again later.
    let runs = Command::new(&ffmpeg)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !runs {
        return Err(format!("ffmpeg ({}) does not run", ffmpeg.display()));
    }
    let started = Instant::now();
    let mut titles = 0usize;
    let mut files = 0usize;
    let mut found = 0usize;
    // A title that fails to store would come back forever; it is skipped for this run.
    let mut skipped: Vec<i64> = Vec::new();
    loop {
        let due = state.db(|s| s.markers_due(skipped.len() + 1))?;
        let Some(title) = due.into_iter().find(|t| !skipped.contains(t)) else {
            return Ok(json!({ "titles": titles, "files": files, "markers": found }));
        };
        if started.elapsed() >= SWEEP_BUDGET {
            enqueue_at(state, auth::now() + 5);
            return Ok(json!({ "titles": titles, "files": files, "markers": found, "more": true }));
        }
        let list = state.db(|s| s.analysis_files(title))?;
        let results = analyse(
            &list,
            &|path| {
                probe::run(&ffprobe, path)
                    .map(|p| p.chapters)
                    .unwrap_or_default()
            },
            &|path, audio, start, len| ffmpeg_decode(&ffmpeg, path, audio, start, len),
        );
        let stored = state.db(|s| {
            for (id, markers) in &results {
                if let Some(file) = list.iter().find(|f| f.id == *id) {
                    s.put_markers(file, markers)?;
                }
            }
            Ok(())
        });
        if let Err(e) = stored {
            let _ = symaira_core_log::default_logger()
                .warn(format!("markers: title {title} not stored: {e}"));
            skipped.push(title);
            continue;
        }
        titles += 1;
        files += results.len();
        found += results.iter().map(|(_, m)| m.len()).sum::<usize>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic stand-in for music or speech: noise plus three tones that change every
    /// quarter second, so the bands have something to differ in.
    fn noise(seed: u64, secs: f64) -> Vec<i16> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = move || {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 11) as f64 / (1u64 << 53) as f64
        };
        let n = (secs * f64::from(RATE)) as usize;
        let block = RATE as usize / 4;
        let mut out = Vec::with_capacity(n);
        let mut tones = [(0.0f64, 0.0f64); 3];
        let mut low = 0.0f64;
        for i in 0..n {
            if i % block == 0 {
                for tone in &mut tones {
                    *tone = (300.0 + next() * 1700.0, next() * 7000.0);
                }
            }
            let white = next() - 0.5;
            low = 0.9 * low + 0.1 * white;
            let t = i as f64 / f64::from(RATE);
            let sound: f64 = tones
                .iter()
                .map(|(f, a)| a * (2.0 * std::f64::consts::PI * f * t).sin())
                .sum();
            let v = 3000.0 * white + 8000.0 * low + sound;
            out.push(v.clamp(-32000.0, 32000.0) as i16);
        }
        out
    }

    /// The same sound encoded differently: a bit quieter, with some hiss.
    fn degraded(samples: &[i16], seed: u64) -> Vec<i16> {
        let hiss = noise(seed ^ 0xABCD, samples.len() as f64 / f64::from(RATE));
        samples
            .iter()
            .zip(hiss)
            .map(|(&s, h)| (f64::from(s) * 0.8 + f64::from(h) * 0.05) as i16)
            .collect()
    }

    #[test]
    fn fft_finds_a_tone() {
        let n = 1024;
        let mut re: Vec<f64> = (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * 37.0 * i as f64 / n as f64).sin())
            .collect();
        let mut im = vec![0.0; n];
        Fft::new(n).run(&mut re, &mut im);
        let peak = (0..n / 2)
            .max_by(|&a, &b| (re[a].hypot(im[a])).total_cmp(&re[b].hypot(im[b])))
            .unwrap();
        assert_eq!(peak, 37);
    }

    /// Two episodes share a 40 s opening at different places, with different scenes around
    /// it; the match finds it in both, to within a frame or two.
    #[test]
    fn finds_the_shared_opening() {
        let intro = noise(7, 40.0);
        let a: Vec<i16> = [noise(1, 95.0), intro.clone(), noise(2, 30.0)].concat();
        let b: Vec<i16> = [noise(3, 31.5), degraded(&intro, 9), noise(4, 60.0)].concat();
        let (pa, pb) = (fingerprint(&a), fingerprint(&b));
        let secs = frame_secs();
        let shared = longest_shared(&pa, &pb, (15.0 / secs) as usize, (150.0 / secs) as usize)
            .expect("shared opening");
        let a_at = shared.a_start as f64 * secs;
        let b_at = shared.b_start as f64 * secs;
        let len = shared.len as f64 * secs;
        assert!((a_at - 95.0).abs() < 0.6, "a starts at {a_at}");
        assert!((b_at - 31.5).abs() < 0.6, "b starts at {b_at}");
        assert!((len - 40.0).abs() < 1.5, "length {len}");
    }

    #[test]
    fn unrelated_audio_and_silence_share_nothing() {
        let secs = frame_secs();
        let min = (15.0 / secs) as usize;
        let a = fingerprint(&noise(11, 120.0));
        let b = fingerprint(&noise(12, 120.0));
        assert_eq!(longest_shared(&a, &b, min, usize::MAX), None);
        let quiet = fingerprint(&vec![0i16; 60 * RATE as usize]);
        assert_eq!(longest_shared(&quiet, &quiet, min, usize::MAX), None);
    }

    #[test]
    fn chapter_names() {
        let ch = |title: &str, start: f64, end: f64| ProbeChapter {
            title: Some(title.into()),
            start,
            end,
        };
        let chapters = [
            ch("Prologue", 0.0, 120.0),
            ch("Opening Credits", 120.0, 210.0),
            ch("Operation", 210.0, 1200.0),
            ch("Abspann", 2500.0, 2640.0),
        ];
        assert_eq!(
            from_chapters(&chapters, 2640.0),
            vec![
                Marker {
                    kind: MarkerKind::Intro,
                    start: 120.0,
                    end: 210.0
                },
                Marker {
                    kind: MarkerKind::Credits,
                    start: 2500.0,
                    end: 2640.0
                },
            ]
        );
        // Numbered chapters and implausible ones say nothing.
        assert!(
            from_chapters(
                &[ch("Chapter 1", 0.0, 60.0), ch("Intro", 0.0, 1500.0)],
                2640.0
            )
            .is_empty()
        );
        assert!(from_chapters(&[ch("Credits", 100.0, 200.0)], 2640.0).is_empty());
    }

    /// Three episodes of a season: openings and credits found from the sound; a chapter wins
    /// over the sound; the film gets nothing without chapters.
    #[test]
    fn analysis_of_a_season() {
        let intro = noise(21, 30.0);
        let credits = noise(22, 25.0);
        // Episode audio, 300 s each, opening after a cold open of different length, credits at
        // the end; every episode has its own scenes.
        let episode = |n: u64, cold: f64| -> Vec<i16> {
            let body = 300.0 - cold - 30.0 - 25.0;
            [
                noise(100 + n, cold),
                degraded(&intro, n),
                noise(200 + n, body),
                degraded(&credits, n + 50),
            ]
            .concat()
        };
        let audio: HashMap<i64, Vec<i16>> = [
            (1, episode(1, 20.0)),
            (2, episode(2, 75.0)),
            (3, episode(3, 5.0)),
        ]
        .into_iter()
        .collect();
        let file = |id: i64, episode: Option<(u32, u32)>| AnalysisFile {
            id,
            path: PathBuf::from(format!("/media/{id}.mkv")),
            size: 1,
            mtime: 1,
            duration: 300.0,
            audio: Some(1),
            episode,
        };
        let files = [
            file(1, Some((1, 1))),
            file(2, Some((1, 2))),
            file(3, Some((1, 3))),
            file(4, None),
        ];
        let chapters = |path: &Path| -> Vec<ProbeChapter> {
            if path.ends_with("3.mkv") {
                vec![ProbeChapter {
                    title: Some("Intro".into()),
                    start: 5.0,
                    end: 35.0,
                }]
            } else {
                Vec::new()
            }
        };
        let decode =
            |path: &Path, _: Option<u32>, start: f64, len: f64| -> Result<Vec<i16>, String> {
                let id: i64 = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
                let samples = audio.get(&id).ok_or("no audio")?;
                let from = (start * f64::from(RATE)) as usize;
                let to = ((start + len) * f64::from(RATE)) as usize;
                Ok(samples[from.min(samples.len())..to.min(samples.len())].to_vec())
            };
        let result: HashMap<i64, Vec<Marker>> =
            analyse(&files, &chapters, &decode).into_iter().collect();
        let near = |m: &Marker, kind: MarkerKind, start: f64, end: f64| {
            m.kind == kind && (m.start - start).abs() < 1.0 && (m.end - end).abs() < 1.5
        };
        let one = &result[&1];
        assert!(near(&one[0], MarkerKind::Intro, 20.0, 50.0), "{one:?}");
        assert!(near(&one[1], MarkerKind::Credits, 275.0, 300.0), "{one:?}");
        let two = &result[&2];
        assert!(near(&two[0], MarkerKind::Intro, 75.0, 105.0), "{two:?}");
        assert!(near(&two[1], MarkerKind::Credits, 275.0, 300.0), "{two:?}");
        let three = &result[&3];
        assert_eq!(
            three[0],
            Marker {
                kind: MarkerKind::Intro,
                start: 5.0,
                end: 35.0
            },
            "chapter wins"
        );
        assert!(
            near(&three[1], MarkerKind::Credits, 275.0, 300.0),
            "{three:?}"
        );
        assert!(result[&4].is_empty(), "no episode, no partner");
    }

    /// Two versions of one episode (another encode) share all of their sound: they are never
    /// each other's partner, or the whole window would pass for the opening and the credits.
    #[test]
    fn two_versions_of_an_episode_are_not_partners() {
        let intro = noise(21, 30.0);
        let credits = noise(22, 25.0);
        let episode = |n: u64| -> Vec<i16> {
            [
                noise(100 + n, 20.0),
                degraded(&intro, n),
                noise(200 + n, 225.0),
                degraded(&credits, n + 50),
            ]
            .concat()
        };
        let first = episode(1);
        let audio: HashMap<i64, Vec<i16>> = [
            (1, first.clone()),
            (5, degraded(&first, 9)),
            (2, episode(2)),
            (3, episode(3)),
        ]
        .into_iter()
        .collect();
        let file = |id: i64, episode: (u32, u32)| AnalysisFile {
            id,
            path: PathBuf::from(format!("/media/{id}.mkv")),
            size: 1,
            mtime: 1,
            duration: 300.0,
            audio: Some(1),
            episode: Some(episode),
        };
        let files = [
            file(1, (1, 1)),
            file(5, (1, 1)),
            file(2, (1, 2)),
            file(3, (1, 3)),
        ];
        let decode =
            |path: &Path, _: Option<u32>, start: f64, len: f64| -> Result<Vec<i16>, String> {
                let id: i64 = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
                let samples = audio.get(&id).ok_or("no audio")?;
                let from = (start * f64::from(RATE)) as usize;
                let to = ((start + len) * f64::from(RATE)) as usize;
                Ok(samples[from.min(samples.len())..to.min(samples.len())].to_vec())
            };
        let result: HashMap<i64, Vec<Marker>> = analyse(&files, &|_| Vec::new(), &decode)
            .into_iter()
            .collect();
        let near = |m: &Marker, kind: MarkerKind, start: f64, end: f64| {
            m.kind == kind && (m.start - start).abs() < 1.0 && (m.end - end).abs() < 1.5
        };
        for id in [1, 5, 2, 3] {
            let markers = &result[&id];
            assert!(
                near(&markers[0], MarkerKind::Intro, 20.0, 50.0),
                "{id}: {markers:?}"
            );
            assert!(
                near(&markers[1], MarkerKind::Credits, 275.0, 300.0),
                "{id}: {markers:?}"
            );
        }
    }

    /// The API: markers on the title page and in the playback answer, stale ones left out,
    /// the next episode in order with specials only after specials, the sweep's work list.
    #[tokio::test]
    async fn api_carries_markers_and_the_next_episode() {
        use crate::accounts::AccountKind;
        use crate::server::router;
        use crate::server::testing::*;
        use symmedia_domain::permissions::Template;

        const TOKEN: &str = "owner-session-token-markers";
        let (dir, state) = state();
        let hash = auth::hash_password("geheim123").unwrap();
        state
            .with_store(|s| {
                let id = s.create_account("Daniel", AccountKind::Owner, &hash, &Template::Owner.permission_set())?;
                s.create_session(id, TOKEN)?;
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES
                        (1, 'Serien', 'series', '{base}', 1), (2, 'Filme', 'movie', '{base}/f', 1);
                     INSERT INTO title (id, kind, name, created_at, updated_at, authors) VALUES
                        (1, 'series', 'Serie', 1, 1, '[]'), (2, 'movie', 'Film', 1, 1, '[]');
                     INSERT INTO episode (id, title_id, season, number) VALUES
                        (1, 1, 1, 1), (2, 1, 1, 2), (3, 1, 2, 1), (4, 1, 0, 1);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, container, duration,
                        streams, scanned_at, title_id, episode_id, match_state) VALUES
                        (11, 1, 's1e1.mkv', 10, 5, 'matroska,webm', 600, '{streams}', 1, 1, 1, 'matched'),
                        (12, 1, 's1e2.mkv', 10, 5, 'matroska,webm', 600, '{streams}', 1, 1, 2, 'matched'),
                        (13, 1, 's2e1.mkv', 10, 5, 'matroska,webm', 600, '{streams}', 1, 1, 3, 'matched'),
                        (14, 1, 's0e1.mkv', 10, 5, 'matroska,webm', 600, '{streams}', 1, 1, 4, 'matched'),
                        (21, 2, 'film.mkv', 10, 5, 'matroska,webm', 600, '{streams}', 1, 2, NULL, 'matched');
                     INSERT INTO file_markers (file_id, size, mtime, version, markers, analysed_at) VALUES
                        (11, 10, 5, {VERSION}, '[{{\"kind\":\"intro\",\"start\":30.0,\"end\":75.0}}]', 1),
                        (12, 10, 4, {VERSION}, '[{{\"kind\":\"intro\",\"start\":1.0,\"end\":40.0}}]', 1);",
                    base = dir.path().display(),
                    streams = r#"[{"index":0,"kind":"video","codec":"h264","width":1280,"height":720,"frame_rate":25.0,"default":true},{"index":1,"kind":"audio","codec":"aac","language":"ger","channels":2,"sample_rate":48000,"default":true}]"#,
                ))?;
                Ok::<_, StoreError>(())
            })
            .unwrap()
            .unwrap();
        let app = router(state.clone());
        let (status, detail) = send(
            &app,
            request("GET", "/api/v1/titles/1", Some(TOKEN), Value::Null),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{detail}");
        let markers = |id: i64| {
            detail["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["id"] == id)
                .unwrap()
                .get("markers")
                .cloned()
        };
        assert_eq!(
            markers(11),
            Some(json!([{"kind": "intro", "start": 30.0, "end": 75.0}]))
        );
        assert_eq!(markers(12), None, "the file changed since it was analysed");

        let play = |file: i64| {
            let app = app.clone();
            async move {
                let body = json!({ "file_id": file, "capabilities": {
                    "containers": ["mp4"], "video": ["h264"], "audio": ["aac"], "hls": true, "hdr": false } });
                send(&app, request("POST", "/api/v1/playback", Some(TOKEN), body)).await
            }
        };
        let (status, first) = play(11).await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{first}");
        assert_eq!(
            first["markers"],
            json!([{"kind": "intro", "start": 30.0, "end": 75.0}])
        );
        assert_eq!(
            first["next"],
            json!({"file_id": 12, "season": 1, "episode": 2})
        );
        assert_eq!(
            play(12).await.1["next"]["file_id"],
            13,
            "into the next season"
        );
        assert_eq!(play(13).await.1["next"], Value::Null, "the last episode");
        assert_eq!(
            play(14).await.1["next"]["file_id"],
            11,
            "after a special comes the first episode"
        );
        let film = play(21).await.1;
        assert_eq!(
            (film["next"].clone(), film["markers"].clone()),
            (Value::Null, json!([]))
        );

        // Everything except the analysed first episode is due: the series and the film.
        assert_eq!(
            state.with_store(|s| s.markers_due(10)).unwrap().unwrap(),
            vec![1, 2]
        );
        state
            .with_store(|s| {
                for file in s.analysis_files(1)? {
                    s.put_markers(&file, &[])?;
                }
                s.markers_due(10)
            })
            .unwrap()
            .unwrap()
            .iter()
            .for_each(|t| assert_eq!(*t, 2, "only the film is left"));
    }

    /// Markers come from the episodes next to a file: a file that moves to another title or
    /// episode (a match corrected by hand, a file linked to its episode later) is analysed
    /// again, while a match run that keeps its place leaves the result alone.
    #[test]
    fn a_file_that_moves_is_analysed_again() {
        let (_dir, state) = crate::server::testing::state();
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES
                        (1, 'Serien', 'series', '/nowhere', 1);
                     INSERT INTO title (id, kind, name, created_at, updated_at, authors) VALUES
                        (1, 'series', 'Wrong', 1, 1, '[]'), (2, 'series', 'Right', 1, 1, '[]');
                     INSERT INTO episode (id, title_id, season, number) VALUES
                        (1, 1, 1, 1), (2, 2, 1, 6), (3, 2, 1, 7), (4, 2, 1, 8);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, container,
                        duration, streams, scanned_at, title_id, episode_id, match_state) VALUES
                        (11, 1, 'x - S01E06.mkv', 10, 5, 'matroska,webm', 600, '[]', 1, 1, 1, 'matched'),
                        (12, 1, 'x - S01E07.mkv', 10, 5, 'matroska,webm', 600, '[]', 1, 2, 3, 'matched'),
                        (13, 1, 'x - S01E08.mkv', 10, 5, 'matroska,webm', 600, '[]', 1, 2, NULL, 'matched');",
                )?;
                let analyse_all = |s: &Store| -> Result<(), StoreError> {
                    for title in [1, 2] {
                        for file in s.analysis_files(title)? {
                            s.put_markers(&file, &[])?;
                        }
                    }
                    Ok(())
                };
                analyse_all(s)?;
                assert!(s.markers_due(10)?.is_empty());
                s.assign_file(12, 2, Some(3), "auto")?;
                assert!(s.markers_due(10)?.is_empty(), "same place, nothing to do");
                s.assign_file(11, 2, Some(2), "manual")?;
                assert_eq!(s.markers_due(10)?, vec![2], "moved to the other series");
                analyse_all(s)?;
                assert_eq!(s.relink_episodes(2)?, 1);
                assert_eq!(s.markers_due(10)?, vec![2], "linked to its episode later");
                Ok::<_, StoreError>(())
            })
            .unwrap()
            .unwrap();
    }

    /// Real episodes, when a folder with them is named (not in `make check`):
    /// `SYMMEDIA_MARKER_SAMPLES=<dir> cargo test -p symmedia --lib markers::tests::real -- --ignored --nocapture`.
    /// Files sorted by name count as consecutive episodes of one season per name prefix.
    #[test]
    #[ignore = "needs real episodes"]
    fn real_episodes() {
        let Some(dir) = std::env::var_os("SYMMEDIA_MARKER_SAMPLES") else {
            return;
        };
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "mkv" || e == "mp4"))
            .collect();
        paths.sort();
        let mut by_show: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for p in paths {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let show = name.split(" - ").next().unwrap().to_owned();
            by_show.entry(show).or_default().push(p);
        }
        let ffprobe = Path::new("ffprobe");
        let ffmpeg = Path::new("ffmpeg");
        for (show, paths) in by_show {
            let files: Vec<AnalysisFile> = paths
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let probe = probe::run(ffprobe, p).unwrap();
                    AnalysisFile {
                        id: i as i64 + 1,
                        path: p.clone(),
                        size: 1,
                        mtime: 1,
                        duration: probe.duration.unwrap_or(0.0),
                        audio: audio_stream(&probe.streams),
                        episode: Some((1, i as u32 + 1)),
                    }
                })
                .collect();
            let started = Instant::now();
            let result = analyse(
                &files,
                &|p| {
                    probe::run(ffprobe, p)
                        .map(|p| p.chapters)
                        .unwrap_or_default()
                },
                &|p, a, s, l| ffmpeg_decode(ffmpeg, p, a, s, l),
            );
            println!("== {show} ({:.1} s)", started.elapsed().as_secs_f64());
            for (id, markers) in result {
                let name = files[id as usize - 1]
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                let text: Vec<String> = markers
                    .iter()
                    .map(|m| format!("{:?} {} – {}", m.kind, clock(m.start), clock(m.end)))
                    .collect();
                println!(
                    "{name}: {}",
                    if text.is_empty() {
                        "nothing".into()
                    } else {
                        text.join(", ")
                    }
                );
            }
        }
    }

    /// Speed of the analysis of one season (not in `make check`): four 45-minute episodes of
    /// synthetic sound, decoded from memory, so only fingerprints and matching count.
    /// `cargo test --release -p symmedia --lib markers::tests::analysis_speed -- --ignored --nocapture`
    /// prints the milliseconds of each timed run after one warm-up (`SYMMEDIA_BENCH_RUNS`, 3).
    #[test]
    #[ignore = "benchmark"]
    fn analysis_speed() {
        let runs: usize = std::env::var("SYMMEDIA_BENCH_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);
        let (length, intro, credits) = (2700.0, noise(21, 60.0), noise(22, 60.0));
        let colds = [90.0, 120.0, 45.0, 200.0];
        let audio: HashMap<i64, Vec<i16>> = (1..=4u64)
            .map(|n| {
                let cold = colds[n as usize - 1];
                let samples = [
                    noise(100 + n, cold),
                    degraded(&intro, n),
                    noise(200 + n, length - cold - 120.0),
                    degraded(&credits, n + 50),
                ]
                .concat();
                (n as i64, samples)
            })
            .collect();
        let files: Vec<AnalysisFile> = (1..=4)
            .map(|id| AnalysisFile {
                id,
                path: PathBuf::from(format!("/media/{id}.mkv")),
                size: 1,
                mtime: 1,
                duration: length,
                audio: Some(1),
                episode: Some((1, id as u32)),
            })
            .collect();
        let decode =
            |path: &Path, _: Option<u32>, start: f64, len: f64| -> Result<Vec<i16>, String> {
                let id: i64 = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
                let samples = &audio[&id];
                let from = (start * f64::from(RATE)) as usize;
                let to = ((start + len) * f64::from(RATE)) as usize;
                Ok(samples[from.min(samples.len())..to.min(samples.len())].to_vec())
            };
        let expected = analyse(&files, &|_| Vec::new(), &decode);
        for (id, markers) in &expected {
            let cold = colds[*id as usize - 1];
            let intro = markers
                .iter()
                .find(|m| m.kind == MarkerKind::Intro)
                .unwrap();
            assert!((intro.start - cold).abs() < 1.0, "{id}: {markers:?}");
        }
        // Bit-exact digest of every print, so a faster version can prove it changed nothing.
        let mut digest = 0xcbf2_9ce4_8422_2325u64;
        for samples in audio.iter().collect::<BTreeMap<_, _>>().values() {
            let print = fingerprint(samples);
            for (bits, loud) in print.bits.iter().zip(&print.loud) {
                digest = (digest ^ u64::from(*bits) ^ (u64::from(*loud) << 32))
                    .wrapping_mul(0x100_0000_01b3);
            }
        }
        println!("print_digest={digest:016x}");
        println!("markers={expected:?}");
        for _ in 0..runs {
            let started = Instant::now();
            let result = analyse(&files, &|_| Vec::new(), &decode);
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(result, expected);
            println!("analysis_ms={ms:.1}");
        }
    }

    fn clock(secs: f64) -> String {
        format!("{}:{:04.1}", (secs / 60.0) as u32, secs % 60.0)
    }
}
