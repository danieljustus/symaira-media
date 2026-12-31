//! The built-in Usenet engine (M2b phase 3; R03, ADR 0010). One queue of articles over all
//! jobs (oldest job first), worker threads per news server up to its connection count, a
//! backup server only asks for what every server with a lower priority value lacks (430 or a
//! broken yEnc part). Finished articles are written in place and recorded, so a restart fetches
//! only the rest. After the last article (phase 4): real names restored from the PAR2 set for
//! obfuscated posts, PAR2 check and repair with par2-rs, repair volumes fetched only as far as
//! the damage needs, RAR volumes found by name or signature and extracted with unrar-rs (D73),
//! with the passwords the post names, archives and PAR2 files removed. A set no password can
//! open ends the job at the first article that shows it.
//!
//! Watching while downloading (D99): the first article of every file comes first (names, sizes,
//! archive headers), a reader asks for a byte range with [`wait_span`] and the workers take the
//! articles from there on before anything else.
//!
//! Watch now (D108): an on-demand job fetches only those first articles and a window after the
//! reader; clearing the mark lets it complete like any other job.
//!
//! Plain threads, not tokio: NNTP is blocking and the engine also runs in contract tests
//! without a runtime.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, params};

use crate::auth;
use crate::downloads::{Client, ItemState, ItemStatus};
use crate::nntp::{Conn, MAX_BODY, NntpError};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::usenet::{UsenetServer, open_session};
use crate::{nzb, rar_layout, sevenz, yenc};

/// A worker without work for this long closes its connection and ends.
const IDLE: Duration = Duration::from_secs(60);
/// A server that refuses logins or connections rests this long.
const REST: Duration = Duration::from_secs(30);
/// Broken connections on one article and server before it counts as missing there.
const MAX_ATTEMPTS: u8 = 3;
/// Articles an on-demand job fetches after the one a reader waits for (D108); about a minute
/// of a typical film, so playback does not stall at every article.
const AHEAD: usize = 96;
/// Once the film is probed the window holds this much of it, at most [`WINDOW_MAX`] bytes.
const WINDOW_SECS: f64 = 90.0;
const WINDOW_MAX: u64 = 1 << 30;
/// How long "watch now" keeps connections open before there is anything to fetch.
const WARM: Duration = Duration::from_secs(60);
/// Articles spread over the release an on-demand job asks for early, to learn whether the
/// servers have it; with more than one in [`SAMPLE_LOSS`] missing everywhere it gives up.
const SAMPLES: usize = 16;
const SAMPLE_LOSS: usize = 8;
/// How long after its last read a job counts as watched.
const WATCHED: Duration = Duration::from_secs(30);
/// Articles fetched at the same time from a server for somebody who watches, before the
/// [`Pace`] is measured, and at least.
const PACE: usize = 8;
const FEWEST: usize = 3;
/// How long a measured pace holds: slow articles can spoil a measurement.
const PACE_HOLDS: Duration = Duration::from_secs(60);
/// A request somebody waits for is late after this many times the usual time of an article, but
/// not before [`LATE_MIN`]; after [`LATE_UNKNOWN`] while the usual time is not known.
const LATE: u32 = 3;
const LATE_MIN: Duration = Duration::from_millis(250);
const LATE_UNKNOWN: Duration = Duration::from_secs(1);
/// So many of the next articles for a reader are asked for a second time when they are late,
/// and the first of them at once, whatever the [`Pace`] says.
const SOON: usize = 8;
const NEXT: usize = 4;
/// Connections kept beside those that fetch while somebody watches, for both.
const SPARE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SegState {
    Pending,
    InFlight,
    Done,
    /// No server has it.
    Failed,
    /// PAR2 repair volume, fetched only when phase 4 asks.
    Held,
}

struct Seg {
    file: usize,
    /// Its place in the NZB, by which the store knows it.
    row: usize,
    bytes: u64,
    message_id: String,
    state: SegState,
    /// Requests for it on their way (two when the first was late) and when the last one began.
    flights: u8,
    since: Option<Instant>,
    /// An answer for it is on its way to the disk or there: a second one is not written.
    answered: bool,
    /// Servers that do not have it.
    tried: Vec<i64>,
    attempts: u8,
    /// First article of its file (D99).
    head: bool,
    /// One of the [`SAMPLES`] of an on-demand job, and whether a server said it has it.
    sample: bool,
    known: bool,
    /// Where the decoded article lies in its file, once fetched (0-based).
    begin: Option<u64>,
    len: u64,
}

struct JobFile {
    /// From the NZB subject; `None` when the subject has no quoted name, then the yEnc name.
    name: Option<String>,
    /// Name as the NZB gives it, for recognising PAR2 repair volumes.
    nzb_name: String,
    handle: Option<Arc<File>>,
    /// Its articles in `Job::segs`.
    segs: std::ops::Range<usize>,
    /// The largest size they may claim. They hold less than their own bytes as the NZB gives them,
    /// with room for NZBs that count too few or nothing; none is longer than [`MAX_BODY`].
    most: u64,
    /// Decoded size, from the first fetched article (yEnc `size=`) or the file on disk.
    size: Option<u64>,
}

struct Job {
    dir: PathBuf,
    files: Vec<JobFile>,
    segs: Vec<Seg>,
    total: u64,
    done: u64,
    started: bool,
    paused: bool,
    /// What may open an encrypted archive: from the NZB and the release name.
    passwords: Vec<String>,
    /// The head of one RAR volume has been checked against the passwords.
    looked: bool,
    /// Post-processing runs (or is about to); no second one.
    post: bool,
    /// Article a reader waits for; the workers take this job first, from here on (D99).
    focus: Option<usize>,
    /// When a reader last asked for something.
    read: Option<Instant>,
    /// Watch now (D108): only the first article of each file and the window after the focus.
    on_demand: bool,
    /// Articles the window holds.
    ahead: usize,
    /// How many of the `files`, the first ones, hold the film ([`film_files`]).
    film: usize,
    /// The files whose first articles tell where in them it lies ([`telling`]).
    telling: Vec<usize>,
    /// First article of each file. The first `urgent` ones tell where the film lies and what is
    /// in it; the last article of the film, where its index is, is among them.
    heads: Vec<usize>,
    urgent: usize,
    /// The [`SAMPLES`], in order.
    samples: Vec<usize>,
    /// Articles readers wait for right now, and whether they want those behind them, too; not
    /// so for a look at the head of a further volume.
    asked: Vec<(usize, bool)>,
    /// Waiting articles some server has not got.
    retried: BTreeSet<usize>,
    /// Scan positions, so that a claim does not walk the whole job: no head before `next_head`,
    /// no article before `next` and none in `window` waits untried; none before `open` is open.
    next_head: usize,
    next: usize,
    window: std::ops::Range<usize>,
    open: usize,
    /// Its archive waits for free space.
    waits: bool,
}

impl Job {
    fn status(&self) -> ItemStatus {
        let mut st = ItemStatus::new(if self.started {
            ItemState::Downloading
        } else {
            ItemState::Queued
        });
        st.progress = if self.total == 0 {
            0.0
        } else {
            self.done as f64 / self.total as f64
        };
        st.size = Some(self.total);
        st.path = Some(self.dir.to_string_lossy().into_owned());
        st.error = self
            .waits
            .then(|| "waits for free space above the reserve to unpack".to_owned());
        st
    }

    /// The password a release name carries, tried after those of the NZB.
    fn name_password(&mut self, name: &str) {
        if let Some(p) = nzb::split_password(name).1 {
            nzb::add_password(&mut self.passwords, p);
        }
    }

    /// Somebody watches while it downloads (D108): from now on only what they need.
    fn watch(&mut self) {
        self.on_demand = true;
        self.pick_samples();
    }

    /// Where the articles of the film end; those of the whole post when its files do not say.
    fn film_end(&self) -> usize {
        let last = self.film.checked_sub(1);
        last.map_or(self.segs.len(), |i| self.files[i].segs.end)
    }

    /// Marks the articles spread evenly over the film (D108).
    fn pick_samples(&mut self) {
        let pool: Vec<usize> = (0..self.film_end())
            .filter(|&i| {
                let s = &self.segs[i];
                s.state != SegState::Held
                    && !self.files[s.file]
                        .nzb_name
                        .to_ascii_lowercase()
                        .ends_with(".par2")
            })
            .collect();
        let n = pool.len().min(SAMPLES);
        self.samples = (0..n)
            .map(|k| pool[(2 * k + 1) * pool.len() / (2 * n)])
            .collect();
        for &i in &self.samples {
            self.segs[i].sample = true;
        }
    }

    /// Whether so many samples are on no server that the release is not worth waiting for.
    fn samples_missing(&self) -> bool {
        let failed = self
            .samples
            .iter()
            .filter(|&&i| self.segs[i].state == SegState::Failed)
            .count();
        failed * SAMPLE_LOSS > self.samples.len()
    }

    fn open_segments(&mut self) -> bool {
        // A second request still on its way writes, too.
        let open =
            |s: &Seg| matches!(s.state, SegState::Pending | SegState::InFlight) || s.flights > 0;
        while self.segs.get(self.open).is_some_and(|s| !open(s)) {
            self.open += 1;
        }
        self.open < self.segs.len()
    }

    /// Whether somebody watches it now.
    fn watched(&self) -> bool {
        !self.paused && self.read.is_some_and(|at| at.elapsed() < WATCHED)
    }

    /// Article `i` goes to a worker.
    fn request(&mut self, i: usize) {
        let s = &mut self.segs[i];
        s.state = SegState::InFlight;
        s.flights += 1;
        s.since = Some(Instant::now());
    }

    /// The articles a film waits for: what readers wait for now, what tells where the film
    /// lies, and the next `n` in the window.
    fn awaited(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        let next = self.focus.map_or(0..0, |f| f..self.segs.len().min(f + n));
        let telling = if self.on_demand { self.urgent } else { 0 };
        let heads = self.heads.iter().take(telling).copied();
        let asked = self.asked.iter().map(|(i, _)| *i);
        asked.chain(heads).chain(next)
    }

    /// A reader waits for article `k`, which comes next. When it wants those behind it, too
    /// (`on`), the window begins there, or with another reader who waits a little before it:
    /// ffmpeg reads the sound a second ahead of the picture through a connection of its own, and
    /// while only the last one who asked counted, the other waited until it gave up, 90 s
    /// (2026-12-27).
    fn wait_for(&mut self, k: usize, on: bool) {
        let near = k.saturating_sub(self.ahead / 8)..k;
        let others = self.asked.iter().filter(|(i, on)| *on && near.contains(i));
        let from = others.map(|(i, _)| *i).min().unwrap_or(k);
        self.asked.push((k, on));
        if on {
            self.focus = Some(from);
        }
    }

    /// The requests among them that `may` (says for an article whether this server is the one
    /// to ask) be made once more, with how long they have been under way.
    fn single<'a>(
        &'a self,
        may: &'a impl Fn(&Seg) -> bool,
    ) -> impl Iterator<Item = (usize, Duration)> + 'a {
        self.awaited(SOON).filter_map(move |i| {
            let s = &self.segs[i];
            let once = s.state == SegState::InFlight && s.flights == 1 && may(s);
            once.then(|| s.since.map(|at| (i, at.elapsed()))).flatten()
        })
    }

    /// Whether article `i` waits and no server has refused it yet: the matter of the first
    /// server, whoever that is.
    fn untried(&self, i: usize) -> bool {
        let s = &self.segs[i];
        s.state == SegState::Pending && s.tried.is_empty()
    }

    /// Article `i` waits again: the scan positions go back to it.
    fn waits(&mut self, i: usize) {
        self.open = self.open.min(i);
        if !self.segs[i].tried.is_empty() {
            self.retried.insert(i);
            return;
        }
        self.next = self.next.min(i);
        if self.window.contains(&i) {
            self.window.end = i;
        }
        if let Some(at) = self.heads.iter().position(|&h| h == i) {
            self.next_head = self.next_head.min(at);
        }
    }

    /// The first untried article from `from` on, within the window.
    fn untried_ahead(&mut self, from: usize, end: usize) -> Option<usize> {
        if from < self.window.start || from > self.window.end {
            self.window = from..from;
        }
        let mut at = self.window.end;
        while at < end && !self.untried(at) {
            at += 1;
        }
        self.window.end = at;
        // The window may reach back behind `from`; what waits there is not its business.
        (at < end).then_some(at)
    }

    /// The article for a server (`eligible` says which of the waiting ones it may take;
    /// `first`: no server comes before it). A watched job: the article a reader waits for,
    /// what tells where the film lies, then the window behind the reader and the other first
    /// articles. Any other: from where a reader waits, the first article of each file, the rest.
    fn pick(&mut self, first: bool, eligible: impl Fn(&Seg) -> bool) -> Option<usize> {
        let len = self.segs.len();
        let mut asked = self.asked.iter().map(|(i, _)| *i);
        if let Some(i) = asked.find(|&i| self.segs.get(i).is_some_and(&eligible)) {
            return Some(i);
        }
        if self.on_demand
            && let Some(f) = self
                .focus
                .filter(|&f| self.segs.get(f).is_some_and(&eligible))
        {
            return Some(f);
        }
        let film = self.film_end();
        let end = |f: usize| {
            if self.on_demand {
                // A reader at the end of the film needs nothing of the files behind it.
                let last = if f < film { film } else { len };
                f.saturating_add(self.ahead).min(last)
            } else {
                len
            }
        };
        let window = self.focus.filter(|&f| f < len).map(|f| (f, end(f)));
        let ahead_of_reader = |job: &mut Self| {
            let (from, end) = window?;
            let fresh = if first {
                job.untried_ahead(from, end)
            } else {
                None
            };
            let again = job.retried.range(from..end).copied();
            fresh
                .into_iter()
                .chain(again.filter(|&i| eligible(&job.segs[i])).take(1))
                .min()
        };
        let head = |job: &mut Self, among: usize| {
            while job.next_head < among && !job.untried(job.heads[job.next_head]) {
                job.next_head += 1;
            }
            let fresh = (first && job.next_head < among).then(|| job.heads[job.next_head]);
            let again = job.retried.iter().copied();
            fresh
                .into_iter()
                .chain(
                    again
                        .filter(|&i| job.segs[i].head && eligible(&job.segs[i]))
                        .take(1),
                )
                .min()
        };
        let heads = self.heads.len();
        if self.on_demand {
            head(self, self.urgent)
                .or_else(|| ahead_of_reader(self))
                .or_else(|| head(self, heads))
        } else {
            ahead_of_reader(self)
                .or_else(|| head(self, heads))
                .or_else(|| {
                    while self.next < len && !self.untried(self.next) {
                        self.next += 1;
                    }
                    let fresh = (first && self.next < len).then_some(self.next);
                    let again = self.retried.iter().copied();
                    fresh
                        .into_iter()
                        .chain(again.filter(|&i| eligible(&self.segs[i])).take(1))
                        .min()
                })
        }
    }

    /// A reader found article `k` on disk: the window goes with it when all before it has been
    /// asked for, so nobody who is a little behind loses anything. A reader left behind, and the
    /// first reads of each volume's header far ahead, do not move it.
    fn slide(&mut self, k: usize) -> bool {
        let moved = self.focus.is_none_or(|f| {
            let seamless = self.window.contains(&f) && self.window.contains(&k);
            k > f && (k <= f + 2 || seamless)
        });
        if moved {
            self.focus = Some(k);
        }
        moved
    }
}

/// How many articles to fetch at the same time from a server while somebody watches. Every one
/// more than the line needs makes each of them slower, and the reader waits for one: with 50 at
/// once it took 1.4 s and the film 4.7 s to start, with 8 0.2 s and 1.4 s, the line as full
/// (2026-12-27). Too few leave the line idle where a server limits each connection. So it is
/// measured: halved while that costs less than a seventh of the rate, else doubled while that
/// brings at least a quarter of what the added ones could.
struct Pace {
    limit: usize,
    most: usize,
    /// Workers that fetch now.
    busy: usize,
    /// Where the search began, and the limit before this one with its bytes per second.
    start: usize,
    before: Option<(usize, f64)>,
    /// Articles since the limit changed; since when and how many bytes the counting ones had.
    articles: usize,
    since: Instant,
    bytes: u64,
    settled: Option<Instant>,
    /// How long the last articles took.
    times: VecDeque<Duration>,
}

impl Pace {
    fn new(most: usize) -> Self {
        let limit = PACE.min(most);
        Self {
            limit,
            most,
            busy: 0,
            start: limit,
            before: None,
            articles: 0,
            since: Instant::now(),
            bytes: 0,
            settled: None,
            times: VecDeque::new(),
        }
    }

    /// An article took this long.
    fn took(&mut self, time: Duration) {
        self.times.push_back(time);
        if self.times.len() > 15 {
            self.times.pop_front();
        }
    }

    /// When a request is late: the median says what is usual, whatever the slow ones took.
    fn late(&self) -> Duration {
        let mut times: Vec<_> = self.times.iter().copied().collect();
        if times.len() < 3 {
            return LATE_UNKNOWN;
        }
        times.sort_unstable();
        (times[times.len() / 2] * LATE).max(LATE_MIN)
    }

    /// An article came while there was more to fetch than the limit allows.
    fn landed(&mut self, bytes: u64, now: Instant) {
        if let Some(at) = self.settled {
            if now.duration_since(at) < PACE_HOLDS {
                return;
            }
            let (most, busy, limit) = (self.most, self.busy, self.limit);
            let times = std::mem::take(&mut self.times);
            *self = Self::new(most);
            (self.busy, self.limit, self.start, self.times) = (busy, limit, limit, times);
        }
        self.articles += 1;
        // The first ones still began under the last limit.
        if self.articles <= self.limit {
            (self.since, self.bytes) = (now, 0);
            return;
        }
        self.bytes += bytes;
        if self.articles < self.limit + (2 * self.limit).max(12) {
            return;
        }
        self.articles = 0;
        let took = now.duration_since(self.since).as_secs_f64().max(1e-3);
        self.step(self.bytes as f64 / took, now);
    }

    fn step(&mut self, rate: f64, now: Instant) {
        let here = (self.limit, rate);
        let fewer = (self.limit > FEWEST).then_some(((self.limit / 2).max(FEWEST), here));
        let more = (self.limit < self.most).then_some(((self.limit * 2).min(self.most), here));
        let worth = |from: usize, to: usize| 1.0 + (to as f64 / from as f64 - 1.0) / 4.0;
        // Fewer first: the start of a film must not suffer from trying more.
        let next = match self.before {
            None => fewer.or(more),
            Some((last, was)) if self.limit < last && rate > was * 0.85 => fewer,
            Some((last, was)) if self.limit > last && rate > was * worth(last, self.limit) => more,
            Some((last, was)) => {
                let untried = self.limit < last && last == self.start && last < self.most;
                self.limit = last;
                untried.then_some(((last * 2).min(self.most), (last, was)))
            }
        };
        match next {
            Some((limit, before)) => (self.limit, self.before) = (limit, Some(before)),
            None => self.settled = Some(now),
        }
    }
}

/// What a worker does next: fetch an article of a job, or only ask whether the server has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Task {
    job: i64,
    seg: usize,
    ask: bool,
}

/// Whether the server is the one to ask for an article: it was not tried there, and every
/// server that comes before it (`ahead`) has said it does not have it.
fn its_turn(server: i64, ahead: &[i64]) -> impl Fn(&Seg) -> bool + '_ {
    move |s| !s.tried.contains(&server) && ahead.iter().all(|a| s.tried.contains(a))
}

/// Whether the server may take an article: it waits, and it is [`its_turn`].
fn eligible(server: i64, ahead: &[i64]) -> impl Fn(&Seg) -> bool + '_ {
    let its_turn = its_turn(server, ahead);
    move |s| s.state == SegState::Pending && its_turn(s)
}

#[derive(Default)]
struct Inner {
    jobs: BTreeMap<i64, Job>,
    /// Enabled servers, lowest priority value first.
    servers: Vec<UsenetServer>,
    workers: HashMap<i64, usize>,
    resting: HashMap<i64, Instant>,
    /// Bytes that may still be written above the disk reserve (D104) and when that was read;
    /// `None` inside: unknown, no limit. New jobs take their share when they start.
    room: Option<(Instant, Option<u64>)>,
    /// The last claim left work undone for want of space: workers wait instead of ending.
    held_for_space: bool,
    /// When "watch now" last asked for open connections.
    warm: Option<Instant>,
    /// By server.
    pace: HashMap<i64, Pace>,
}

impl Inner {
    fn resting(&self, id: i64) -> bool {
        self.resting.get(&id).is_some_and(|t| *t > Instant::now())
    }

    /// The awake servers that are asked before this one.
    fn ahead(&self, server: &UsenetServer) -> Vec<i64> {
        self.servers
            .iter()
            .filter(|o| o.priority < server.priority && !self.resting(o.id))
            .map(|o| o.id)
            .collect()
    }

    fn watched(&self) -> bool {
        self.jobs.values().any(Job::watched)
    }

    /// The next task of a worker of this server, `busy` when it has just fetched an article.
    /// Samples first: asking costs no line. While somebody watches, no more workers fetch than
    /// the [`Pace`] says, and always the same ones, whose connections are up to speed. Beside
    /// them go only the articles a film waits for: one that is late once more, one that nobody
    /// has asked for at once, or it would wait for a worker held up by a slow article.
    fn take(&mut self, server: &UsenetServer, busy: &mut bool) -> Option<Task> {
        let watched = self.watched();
        let resting = self.resting(server.id);
        let most = (server.connections as usize).max(1);
        let pace = self
            .pace
            .entry(server.id)
            .or_insert_with(|| Pace::new(most));
        pace.most = most;
        if std::mem::take(busy) {
            pace.busy = pace.busy.saturating_sub(1);
        }
        let full = watched && pace.busy >= pace.limit.min(most);
        if resting {
            return None;
        }
        if let Some((job, seg)) = self.sample(server) {
            return Some(Task {
                job,
                seg,
                ask: true,
            });
        }
        let mut next = self.overdue(server);
        if next.is_none() {
            next = self.claim(server, full);
            let pace = self.pace.get_mut(&server.id)?;
            if next.is_some() && !full {
                pace.busy += 1;
                *busy = true;
            } else if next.is_none() && !full {
                // Nothing to fetch says nothing about the line.
                pace.articles = 0;
            }
        }
        next.map(|(job, seg)| Task {
            job,
            seg,
            ask: false,
        })
    }

    /// An article a film waits for whose request is late: now and then one takes seconds
    /// instead of a tenth (9 of 100 took over one, 2026-12-27), and a start waits for nine.
    /// Whichever answer comes first counts.
    fn overdue(&mut self, server: &UsenetServer) -> Option<(i64, usize)> {
        let late = self.pace.get(&server.id)?.late();
        let ahead = self.ahead(server);
        let may = its_turn(server.id, &ahead);
        let mut watched = self.jobs.iter_mut().filter(|(_, job)| job.watched());
        watched.find_map(|(id, job)| {
            let (i, _) = job.single(&may).find(|(_, time)| *time >= late)?;
            job.request(i);
            Some((*id, i))
        })
    }

    /// How long a worker of this server may wait for news: until the next request is late.
    fn nap(&self, server: &UsenetServer) -> Duration {
        const LONGEST: Duration = Duration::from_secs(2);
        let Some(pace) = self
            .pace
            .get(&server.id)
            .filter(|_| !self.resting(server.id))
        else {
            return LONGEST;
        };
        let late = pace.late();
        let ahead = self.ahead(server);
        let may = its_turn(server.id, &ahead);
        let watched = self.jobs.values().filter(|job| job.watched());
        let left = watched.flat_map(|job| job.single(&may).map(|(_, t)| late.saturating_sub(t)));
        left.min().unwrap_or(LONGEST).min(LONGEST)
    }

    /// How many workers of this server have something to do while somebody watches.
    fn useful(&self, server: &UsenetServer) -> Option<usize> {
        let pace = self.pace.get(&server.id).filter(|_| self.watched())?;
        Some((pace.limit + SPARE).min(server.connections as usize))
    }

    fn running(&self, server: &UsenetServer) -> usize {
        self.workers.get(&server.id).copied().unwrap_or(0)
    }

    /// Whether fewer workers of this server run than have something to do.
    fn short_of(&self, server: &UsenetServer) -> bool {
        let most = server.connections as usize;
        self.running(server) < self.useful(server).unwrap_or(most)
    }

    /// The next of the [`SAMPLES`] to ask this server for.
    fn sample(&mut self, server: &UsenetServer) -> Option<(i64, usize)> {
        let ahead = self.ahead(server);
        let eligible = eligible(server.id, &ahead);
        self.jobs
            .iter_mut()
            .filter(|(_, job)| job.on_demand && !job.paused)
            .find_map(|(id, job)| {
                let waits = |&&i: &&usize| !job.segs[i].known && eligible(&job.segs[i]);
                let i = *job.samples.iter().find(waits)?;
                job.request(i);
                Some((*id, i))
            })
    }

    /// The next article this server may fetch; when the pace is `full` only what a film waits
    /// for.
    fn claim(&mut self, server: &UsenetServer, full: bool) -> Option<(i64, usize)> {
        let ahead = self.ahead(server);
        let eligible = eligible(server.id, &ahead);
        // Watched jobs first, then the oldest; within a job: from where a reader waits, then
        // the first article of each file, then the rest in order.
        let mut order: Vec<i64> = self.jobs.keys().copied().collect();
        order.sort_by_key(|id| self.jobs[id].focus.is_none() && self.jobs[id].asked.is_empty());
        let mut room = self.room.and_then(|(_, r)| r);
        self.held_for_space = false;
        for job_id in order {
            let Some(job) = self.jobs.get_mut(&job_id) else {
                continue;
            };
            if job.paused {
                continue;
            }
            // The reserve (D104): nothing is written into it; a job that has not begun starts
            // only when it and its unpacked copy fit above it.
            let begun = job.started || job.done > 0;
            // ponytail: twice the download size stands for the unpack; a release without
            // archives needs less. Upgrade: read the NZB's file names. An on-demand job
            // writes only what is watched.
            let need = if begun || job.on_demand {
                1
            } else {
                job.total.saturating_mul(2).max(1)
            };
            if room.is_some_and(|r| r < need) {
                self.held_for_space = true;
                continue;
            }
            let pick = if full {
                let mut awaited = job.awaited(NEXT).filter(|_| job.watched());
                awaited.find(|&i| eligible(&job.segs[i]))
            } else {
                job.pick(ahead.is_empty(), &eligible)
            };
            if let Some(i) = pick {
                job.request(i);
                job.started = true;
                if !begun {
                    room = room.map(|r| r.saturating_sub(need));
                    if let Some((at, _)) = self.room {
                        self.room = Some((at, room));
                    }
                }
                return Some((job_id, i));
            }
        }
        None
    }
}

pub struct Engine {
    inner: Mutex<Inner>,
    work: Condvar,
    /// Signalled after every article, for readers waiting in [`wait_span`].
    progress: Condvar,
    stop: AtomicBool,
    /// One archive is unpacked at a time: two would both count on the same free space.
    unpacking: Mutex<()>,
    /// Servers whose stored error is cleared (#34). Empty after a start, so the first good
    /// article of each server clears what the last run left; a refusal drops the server.
    cleared: Mutex<HashSet<i64>>,
}

impl Engine {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The engine of this server, loaded with the unfinished jobs of the last run on first use.
pub fn engine(state: &AppState) -> Arc<Engine> {
    let mut started = false;
    let engine = state
        .usenet_engine()
        .get_or_init(|| {
            started = true;
            let engine = Arc::new(Engine {
                inner: Mutex::new(Inner::default()),
                work: Condvar::new(),
                progress: Condvar::new(),
                stop: AtomicBool::new(false),
                unpacking: Mutex::default(),
                cleared: Mutex::default(),
            });
            let jobs = state
                .with_store(|s| s.unfinished_usenet_jobs())
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let mut inner = engine.lock();
            for (id, name, dir, nzb, done, paused, on_demand) in jobs {
                match load_job(&dir, &nzb, &done) {
                    Ok(mut job) => {
                        job.name_password(&name);
                        job.paused = paused;
                        if on_demand {
                            job.watch();
                        }
                        inner.jobs.insert(id, job);
                    }
                    Err(e) => {
                        let _ = state.with_store(|s| s.finish_usenet_job(id, Some(&e)));
                    }
                }
            }
            drop(inner);
            engine
        })
        .clone();
    if started {
        let finished: Vec<i64> = {
            let mut inner = engine.lock();
            inner
                .jobs
                .iter_mut()
                .filter_map(|(id, j)| {
                    (!j.open_segments()).then(|| {
                        j.post = true;
                        *id
                    })
                })
                .collect()
        };
        for id in finished {
            spawn_post(state, &engine, id);
        }
        if !engine.lock().jobs.is_empty() {
            spawn_workers(state, &engine);
        }
    }
    engine
}

/// Picks the unfinished jobs up after a restart; called when the server starts.
pub fn resume(state: &AppState) {
    engine(state);
}

/// Stops all workers (server shutdown, tests). In-flight articles are fetched again later.
pub fn shutdown(state: &AppState) {
    let Some(engine) = state.usenet_engine().get() else {
        return;
    };
    engine.stop.store(true, Ordering::SeqCst);
    engine.work.notify_all();
    let deadline = Instant::now() + Duration::from_secs(30);
    while engine.lock().workers.values().any(|n| *n > 0) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn safe_name(name: &str, index: usize) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').to_owned();
    if cleaned.is_empty() {
        format!("file{index}")
    } else {
        let mut short: String = cleaned.chars().take(200).collect();
        // Drives count bytes and take 255; an extension may still be added.
        if short.len() > 255 {
            while short.len() > 240 {
                short.pop();
            }
        }
        short
    }
}

/// A finished article: its place in the NZB, decoded begin and length when recorded.
type DonePart = (i64, Option<i64>, Option<i64>);

fn load_job(dir: &str, xml: &[u8], done: &[DonePart]) -> Result<Job, String> {
    let parsed = nzb::parse(xml)?;
    let mut seen = std::collections::HashSet::new();
    let mut row = 0;
    let mut posted: Vec<(usize, usize, Option<String>)> = Vec::new();
    for (i, f) in parsed.files.iter().enumerate() {
        let name = f.told_name().map(|n| {
            let mut n = safe_name(&n, i);
            if !seen.insert(n.clone()) {
                n = format!("{n}.{i}");
            }
            n
        });
        posted.push((i, row, name));
        row += f.segments.len();
    }
    // The film first and in order: the articles behind those of a reader are then what it needs
    // next, in whatever order the NZB names the files.
    let film = film_files(&parsed.files);
    posted.sort_by_cached_key(|(i, ..)| film.iter().position(|f| f == i).unwrap_or(usize::MAX));
    let mut files = Vec::new();
    let mut segs = Vec::new();
    for (i, row, name) in posted {
        let f = &parsed.files[i];
        let held = f.is_repair_volume();
        let start = segs.len();
        for (n, s) in f.segments.iter().enumerate() {
            segs.push(Seg {
                file: files.len(),
                row: row + n,
                bytes: s.bytes,
                message_id: s.message_id.clone(),
                state: if held {
                    SegState::Held
                } else {
                    SegState::Pending
                },
                flights: 0,
                since: None,
                answered: false,
                tried: Vec::new(),
                attempts: 0,
                head: n == 0,
                sample: false,
                known: false,
                begin: None,
                len: 0,
            });
        }
        // After a restart the file on disk has its full size (set with the first article).
        let size = name
            .as_ref()
            .and_then(|n| std::fs::metadata(Path::new(dir).join(n)).ok())
            .map(|m| m.len());
        files.push(JobFile {
            name,
            nzb_name: f.name(),
            handle: None,
            segs: start..segs.len(),
            most: segs[start..]
                .iter()
                .map(|s| match s.bytes {
                    0 => MAX_BODY as u64,
                    bytes => bytes
                        .saturating_mul(2)
                        .saturating_add(1 << 20)
                        .min(MAX_BODY as u64),
                })
                .sum(),
            size,
        });
    }
    let mut job = Job {
        dir: PathBuf::from(dir),
        files,
        segs,
        total: 0,
        done: 0,
        started: !done.is_empty(),
        paused: false,
        read: None,
        on_demand: false,
        ahead: AHEAD,
        film: film.len(),
        telling: film
            .first()
            .map(|&first| telling(&parsed.files[first].name(), film.len()))
            .unwrap_or_default(),
        heads: Vec::new(),
        urgent: 0,
        samples: Vec::new(),
        asked: Vec::new(),
        retried: BTreeSet::new(),
        next_head: 0,
        next: 0,
        window: 0..0,
        open: 0,
        waits: false,
        passwords: parsed.passwords,
        looked: false,
        post: false,
        focus: None,
    };
    let first = |i: usize| job.files[i].segs.clone().next();
    let last = job.film_end().checked_sub(1).filter(|_| job.film > 0);
    let mut heads: Vec<usize> = job.telling.iter().filter_map(|&i| first(i)).collect();
    heads.extend(last.filter(|i| !heads.contains(i)));
    let urgent = heads.len();
    let others = (0..job.files.len()).filter(|i| !job.telling.contains(i));
    heads.extend(others.filter_map(first));
    job.urgent = if urgent == 0 { heads.len() } else { urgent };
    job.heads = heads;
    let mut at = vec![0; job.segs.len()];
    for (i, s) in job.segs.iter().enumerate() {
        at[s.row] = i;
    }
    for &(row, begin, len) in done {
        let i = usize::try_from(row).ok().and_then(|row| at.get(row));
        if let Some(s) = i.map(|&i| &mut job.segs[i]) {
            s.state = SegState::Done;
            s.begin = begin.and_then(|b| u64::try_from(b).ok());
            s.len = len.and_then(|l| u64::try_from(l).ok()).unwrap_or(0);
        }
    }
    // A repair volume fetched before a restart counts as released.
    let released: Vec<usize> = job
        .segs
        .iter()
        .filter(|s| s.state == SegState::Done)
        .map(|s| s.file)
        .collect();
    for s in &mut job.segs {
        if s.state == SegState::Held && released.contains(&s.file) {
            s.state = SegState::Pending;
        }
    }
    for s in job.segs.iter().filter(|s| s.state != SegState::Held) {
        job.total += s.bytes;
        if s.state == SegState::Done {
            job.done += s.bytes;
        }
    }
    Ok(job)
}

fn spawn_workers(state: &AppState, engine: &Arc<Engine>) {
    let servers: Vec<UsenetServer> = state
        .with_store(|s| s.usenet_servers())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.enabled)
        .collect();
    let mut inner = engine.lock();
    inner.servers = servers.clone();
    if engine.stop.load(Ordering::SeqCst) {
        return;
    }
    for server in servers {
        let running = inner.workers.entry(server.id).or_default();
        let wanted = server.connections as usize;
        while *running < wanted {
            *running += 1;
            let (state, engine, server) = (state.clone(), engine.clone(), server.clone());
            std::thread::Builder::new()
                .name(format!("usenet-{}", server.id))
                .spawn(move || worker(&state, &engine, &server))
                .expect("spawn usenet worker");
        }
    }
    drop(inner);
    engine.work.notify_all();
}

/// What happened to one article on one server.
enum Fetched {
    /// Decoded begin (0-based), length and the file size the article declares.
    Written(u64, u64, u64),
    /// This many bytes came, but the other request for the article was faster.
    Late(u64),
    /// Only asked for: the server has it.
    There,
    NotHere,
    /// The connection broke; try again (counts towards MAX_ATTEMPTS).
    Again,
    /// The server refuses us; rest it and put the article back untouched.
    Refused(String),
}

fn worker(state: &AppState, engine: &Arc<Engine>, server: &UsenetServer) {
    let password = state
        .with_store(|s| s.usenet_password(server.id))
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let mut conn: Option<Conn> = None;
    let mut idle_since = Instant::now();
    // The request to connect early that this worker has answered.
    let mut warmed = None;
    let mut busy = false;
    loop {
        if engine.stop.load(Ordering::SeqCst) {
            break;
        }
        refresh_room(state, engine);
        // Held until this worker waits, so that no news is missed in between.
        let mut inner = engine.lock();
        let Some(task) = inner.take(server, &mut busy) else {
            // Waiting for space is no idleness: the work comes back when space does.
            if inner.held_for_space {
                idle_since = Instant::now();
            }
            let useful = inner.useful(server).unwrap_or(0);
            if idle_since.elapsed() > IDLE && inner.running(server) > useful {
                break;
            }
            let warm = inner.warm;
            if warm != warmed && warm.is_some_and(|at| at.elapsed() < WARM) {
                warmed = warm;
                if conn.is_none() {
                    drop(inner);
                    conn = open_session(server, &password).ok();
                    continue;
                }
            }
            let nap = inner.nap(server);
            let _ = engine.work.wait_timeout(inner, nap);
            continue;
        };
        let job = &inner.jobs[&task.job];
        let seg = &job.segs[task.seg];
        let (message_id, file, dir) = (seg.message_id.clone(), seg.file, job.dir.clone());
        drop(inner);
        idle_since = Instant::now();
        let outcome = fetch(
            engine,
            &mut conn,
            server,
            &password,
            task,
            file,
            &dir,
            &message_id,
        );
        record(state, engine, server, task, outcome);
    }
    if let Some(c) = conn {
        c.quit();
    }
    let mut inner = engine.lock();
    if let Some(n) = inner.workers.get_mut(&server.id) {
        *n = n.saturating_sub(1);
    }
}

/// How often the free space is read again; the reserve is large against what a few seconds of
/// downloading write.
const ROOM_TTL: Duration = Duration::from_secs(10);

/// Bytes that may be written to the drive of `dir` above the reserve (D104).
fn room_above_reserve(state: &AppState, dir: &Path) -> Option<u64> {
    let reserve = state
        .with_store(|s| s.disk_reserve_bytes())
        .ok()
        .and_then(Result::ok)
        .unwrap_or(crate::storage::DEFAULT_RESERVE_GB * crate::storage::GB);
    crate::storage::free_bytes(dir).map(|free| free.saturating_sub(reserve))
}

/// Reads the free space of the download folder once per [`ROOM_TTL`], outside the lock.
fn refresh_room(state: &AppState, engine: &Engine) {
    let dir = {
        let inner = engine.lock();
        if inner.room.is_some_and(|(at, _)| at.elapsed() < ROOM_TTL) {
            return;
        }
        inner.jobs.values().next().map(|j| j.dir.clone())
    };
    let room = dir.and_then(|d| room_above_reserve(state, &d));
    engine.lock().room = Some((Instant::now(), room));
}

#[allow(clippy::too_many_arguments)]
fn fetch(
    engine: &Engine,
    conn: &mut Option<Conn>,
    server: &UsenetServer,
    password: &str,
    task: Task,
    file: usize,
    dir: &Path,
    message_id: &str,
) -> Fetched {
    if conn.is_none() {
        match open_session(server, password) {
            Ok(c) => *conn = Some(c),
            Err(e) => return Fetched::Refused(e.to_string()),
        }
    }
    let Some(c) = conn.as_mut() else {
        return Fetched::Again;
    };
    let body = if task.ask {
        c.stat(message_id).map(|()| None)
    } else {
        c.body(message_id).map(Some)
    };
    let body = match body {
        Ok(Some(b)) => b,
        Ok(None) => return Fetched::There,
        // Not every server knows how to look without fetching.
        Err(NntpError::Protocol(_)) if task.ask => return Fetched::There,
        Err(NntpError::Missing) => return Fetched::NotHere,
        Err(e @ (NntpError::Auth(_) | NntpError::Refused(_))) => {
            *conn = None;
            return Fetched::Refused(e.to_string());
        }
        Err(_) => {
            *conn = None;
            return Fetched::Again;
        }
    };
    let Ok(part) = yenc::decode(&body) else {
        return Fetched::NotHere;
    };
    match write_part(engine, task, file, dir, &part) {
        Ok(true) => Fetched::Written(
            part.begin.saturating_sub(1),
            part.data.len() as u64,
            part.file_size,
        ),
        Ok(false) => Fetched::Late(part.data.len() as u64),
        Err(e) if is_its_own_fault(&e, dir) => Fetched::NotHere,
        Err(e) => Fetched::Refused(format!("writing {}: {e}", dir.display())),
    }
}

/// Whether an article could not be written for what it claims, not for the drive: fetched again it
/// would fail again, forever. "Full" on a drive with room means a place far behind the end.
fn is_its_own_fault(e: &std::io::Error, dir: &Path) -> bool {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::InvalidData | K::InvalidInput | K::InvalidFilename | K::FileTooLarge => true,
        K::StorageFull => {
            crate::storage::free_bytes(dir).is_some_and(|free| free > 4 * MAX_BODY as u64)
        }
        _ => false,
    }
}

/// Writes an article to its place in the file; `false` when the other request for it was faster.
/// That one counts from the moment it is being written: what it brought may be read already.
fn write_part(
    engine: &Engine,
    task: Task,
    file: usize,
    dir: &Path,
    part: &yenc::Part,
) -> std::io::Result<bool> {
    let slot = {
        let mut inner = engine.lock();
        let Some(job) = inner.jobs.get_mut(&task.job) else {
            return Ok(true); // removed meanwhile; the result is dropped
        };
        if part.file_size > job.files[file].most {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        if std::mem::replace(&mut job.segs[task.seg].answered, true) {
            return Ok(false);
        }
        let f = &job.files[file];
        (f.handle.clone(), f.name.clone())
    };
    let written = write_to(engine, task.job, file, slot, dir, part);
    if written.is_err()
        && let Some(job) = engine.lock().jobs.get_mut(&task.job)
    {
        job.segs[task.seg].answered = false;
    }
    written.map(|()| true)
}

fn write_to(
    engine: &Engine,
    job_id: i64,
    file: usize,
    slot: (Option<Arc<File>>, Option<String>),
    dir: &Path,
    part: &yenc::Part,
) -> std::io::Result<()> {
    let handle = match slot {
        (Some(h), _) => h,
        (None, name) => {
            let name = name.unwrap_or_else(|| safe_name(&part.name, file));
            std::fs::create_dir_all(dir)?;
            let f = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(dir.join(&name))?;
            if f.metadata()?.len() < part.file_size {
                f.set_len(part.file_size)?;
            }
            let f = Arc::new(f);
            let mut inner = engine.lock();
            match inner.jobs.get_mut(&job_id) {
                Some(job) => {
                    let slot = &mut job.files[file];
                    slot.name.get_or_insert(name);
                    slot.handle.get_or_insert(f).clone()
                }
                None => return Ok(()),
            }
        }
    };
    // Some posts declare a smaller `size=` in early parts than later parts reach. The file
    // grows to the part; refusing it rested the server and fetched the same article again
    // forever, which held up every download behind it (TestFlight feedback
    // ANf5IXZJo2SGtXLhXHL3gIU). Under the engine lock, so a shorter part never shrinks it.
    let end = part.begin - 1 + part.data.len() as u64;
    {
        let _inner = engine.lock();
        if end > handle.metadata()?.len() {
            handle.set_len(end)?;
        }
    }
    handle.write_all_at(&part.data, part.begin - 1)
}

/// Keeps the server row in step with the engine: every refusal is stored, the success only
/// once after it, not per article (#34).
fn note_server(state: &AppState, engine: &Engine, id: i64, outcome: &Fetched) {
    // Held across the write, so a parallel refusal and success cannot end up swapped.
    let mut cleared = engine.cleared.lock().unwrap_or_else(|p| p.into_inner());
    match outcome {
        Fetched::Refused(e) => {
            cleared.remove(&id);
            let _ = state.with_store(|s| s.usenet_server_error(id, e));
        }
        Fetched::Written(..) | Fetched::Late(_) if !cleared.contains(&id) => {
            if matches!(state.with_store(|s| s.usenet_server_ok(id)), Ok(Ok(()))) {
                cleared.insert(id);
            }
        }
        _ => {}
    }
}

/// An error was stored outside the engine (a failed manual test): the next good article of
/// this server clears it again.
pub(crate) fn recheck_server(state: &AppState, id: i64) {
    if let Some(engine) = state.usenet_engine().get() {
        engine
            .cleared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
    }
}

fn record(
    state: &AppState,
    engine: &Arc<Engine>,
    server: &UsenetServer,
    task: Task,
    outcome: Fetched,
) {
    let (job_id, index) = (task.job, task.seg);
    let mut persist_done = None;
    let mut downloaded = false;
    // The first article of a file, to check for an archive no password opens.
    let mut head_of = None;
    // An on-demand job too many of whose samples are on no server.
    let mut unavailable = false;
    note_server(state, engine, server.id, &outcome);
    {
        let mut inner = engine.lock();
        if let Fetched::Refused(_) = &outcome {
            inner.resting.insert(server.id, Instant::now() + REST);
        }
        let all: Vec<i64> = inner.servers.iter().map(|s| s.id).collect();
        if let Fetched::Written(_, len, _) | Fetched::Late(len) = &outcome
            && inner.watched()
            && let Some(pace) = inner.pace.get_mut(&server.id)
        {
            pace.landed(*len, Instant::now());
        }
        let Some(job) = inner.jobs.get_mut(&job_id) else {
            return;
        };
        let seg = &mut job.segs[index];
        let alone = seg.flights < 2;
        seg.flights = seg.flights.saturating_sub(1);
        let time = seg.since.map(|at| at.elapsed());
        match outcome {
            // The other request for it was faster.
            _ if seg.state == SegState::Done => {}
            Fetched::Written(begin, len, size) => {
                seg.state = SegState::Done;
                seg.begin = Some(begin);
                seg.len = len;
                job.done += seg.bytes;
                let file = &mut job.files[seg.file];
                file.size = Some(file.size.unwrap_or(0).max(size).max(begin + len));
                persist_done = Some((seg.row, begin, len));
                if seg.head && begin == 0 && !job.looked {
                    head_of = file.name.as_ref().map(|n| {
                        let len = len.min(rar_layout::HEAD as u64) as usize;
                        (job.dir.join(n), len, job.passwords.clone())
                    });
                }
            }
            // The other one is still writing it, or could not.
            Fetched::Late(_) => seg.state = SegState::Pending,
            Fetched::There => {
                seg.known = true;
                seg.state = SegState::Pending;
            }
            Fetched::NotHere => {
                seg.tried.push(server.id);
                seg.state = if all.iter().all(|s| seg.tried.contains(s)) {
                    SegState::Failed
                } else {
                    SegState::Pending
                };
            }
            Fetched::Again => {
                seg.attempts += 1;
                if seg.attempts >= MAX_ATTEMPTS {
                    seg.attempts = 0;
                    seg.tried.push(server.id);
                }
                seg.state = if all.iter().all(|s| seg.tried.contains(s)) {
                    SegState::Failed
                } else {
                    SegState::Pending
                };
            }
            Fetched::Refused(_) => seg.state = SegState::Pending,
        }
        // The other request may still bring it.
        if seg.flights > 0 && seg.state != SegState::Done {
            seg.state = SegState::InFlight;
        }
        let came = alone && persist_done.is_some();
        match seg.state {
            SegState::Pending => job.waits(index),
            SegState::InFlight => {}
            _ => {
                job.retried.remove(&index);
                job.asked.retain(|(i, _)| *i != index);
            }
        }
        if job.on_demand && job.segs[index].sample && !job.post && job.samples_missing() {
            unavailable = true;
        } else if !job.open_segments() && !job.post {
            job.post = true;
            downloaded = true;
            for f in &mut job.files {
                f.handle = None;
            }
        }
        if let Some(time) = time.filter(|_| came)
            && let Some(pace) = inner.pace.get_mut(&server.id)
        {
            pace.took(time);
        }
    }
    engine.work.notify_all();
    engine.progress.notify_all();
    // Workers the pace had no use for ended meanwhile.
    if engine.lock().short_of(server) {
        spawn_workers(state, engine);
    }
    if let Some((row, begin, len)) = persist_done {
        let _ = state.with_store(|s| s.usenet_part_done(job_id, row, begin, len));
    }
    if unavailable {
        finish(
            state,
            engine,
            job_id,
            Some("too many articles are on none of the news servers"),
        );
    } else if downloaded {
        spawn_post(state, engine, job_id);
    } else if let Some((path, len, passwords)) = head_of {
        check_head(state, engine, job_id, &path, len, &passwords);
    }
}

/// Ends a job whose archive none of its passwords can open, as soon as the head of one volume
/// shows it, instead of after the last article. Once per job; what is not certain is left to
/// the post-processing.
fn check_head(
    state: &AppState,
    engine: &Engine,
    job_id: i64,
    path: &Path,
    len: usize,
    passwords: &[String],
) {
    let mut head = vec![0u8; len];
    if File::open(path)
        .and_then(|f| f.read_exact_at(&mut head, 0))
        .is_err()
        || !rar_layout::is_rar(&head)
    {
        return;
    }
    match engine.lock().jobs.get_mut(&job_id) {
        Some(job) if !job.looked && !job.post => job.looked = true,
        _ => return,
    }
    if let Some(error) = rar_layout::password_refusal(&head, &rar_layout::Keys::new(passwords)) {
        finish(state, engine, job_id, Some(error));
    }
}

fn finish(state: &AppState, engine: &Engine, job_id: i64, error: Option<&str>) {
    let _ = state.with_store(|s| s.finish_usenet_job(job_id, error));
    engine.lock().jobs.remove(&job_id);
    engine.progress.notify_all();
    // The download poll picks the result up; wake it now instead of in 15 s.
    crate::downloads::enqueue_poll(state, 0);
}

// Post-processing (phase 4) --------------------------------------------------------------

fn spawn_post(state: &AppState, engine: &Arc<Engine>, job_id: i64) {
    let (state, engine) = (state.clone(), engine.clone());
    std::thread::Builder::new()
        .name(format!("usenet-post-{job_id}"))
        .spawn(move || post(&state, &engine, job_id))
        .expect("spawn usenet post-processing");
}

enum Repair {
    /// Nothing to repair, or repaired.
    Whole,
    /// This many recovery blocks are still missing.
    Short(u32),
    Failed(String),
}

fn par2_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("par2"))
        })
        .collect();
    files.sort();
    files
}

fn repair(dir: &Path, missing_articles: usize, articles: usize) -> Repair {
    let par2 = par2_files(dir);
    if par2.is_empty() {
        return if missing_articles == 0 {
            Repair::Whole
        } else {
            Repair::Failed(format!(
                "{missing_articles} of {articles} articles are on none of the news servers, no PAR2 to repair them"
            ))
        };
    }
    let mut options = par2_rs::Par2RepairerOptions::new(dir.to_path_buf(), par2);
    options.repair = true;
    // On success par2-rs removes its backups and the PAR2 files.
    options.purge = true;
    match par2_rs::Par2Repairer::new(options).verify_or_repair() {
        Ok(o) => match o.status {
            par2_rs::Par2RepairStatus::Verified | par2_rs::Par2RepairStatus::Repaired => {
                Repair::Whole
            }
            par2_rs::Par2RepairStatus::Insufficient => Repair::Short(
                o.missing_blocks
                    .saturating_sub(o.recovery_blocks_available)
                    .max(1),
            ),
            other => Repair::Failed(format!("PAR2: {other:?}")),
        },
        // A broken PAR2 index does not spoil a complete download.
        Err(_) if missing_articles == 0 => Repair::Whole,
        Err(e) => Repair::Failed(format!("PAR2: {e}")),
    }
}

/// Recovery blocks in a volume name like `x.vol067+67.par2`.
fn volume_blocks(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let at = lower.rfind(".vol")?;
    let rest = lower[at + 4..].strip_suffix(".par2")?;
    rest.split_once('+')?.1.parse().ok()
}

/// Releases held repair volumes worth at least `need` blocks. `Err` with the blocks still held
/// when there is nothing left or the held volumes together cannot be enough.
fn release_volumes(job: &mut Job, need: u32) -> Result<(), u32> {
    let mut held: Vec<(usize, Option<u32>)> = job
        .files
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            job.segs
                .iter()
                .any(|s| s.file == *i && s.state == SegState::Held)
        })
        .map(|(i, f)| (i, volume_blocks(&f.nzb_name)))
        .collect();
    let available: u32 = held.iter().map(|(_, b)| b.unwrap_or(0)).sum();
    // Known sizes that cannot add up: fail now instead of fetching volumes that cannot help.
    if held.is_empty() || (held.iter().all(|(_, b)| b.is_some()) && available < need) {
        return Err(available);
    }
    let chosen: Vec<usize> = if held.iter().any(|(_, b)| b.is_none()) {
        held.iter().map(|(i, _)| *i).collect()
    } else if let Some((i, _)) = held
        .iter()
        .filter(|(_, b)| b.unwrap_or(0) >= need)
        .min_by_key(|(_, b)| *b)
    {
        // The smallest single volume that is enough.
        vec![*i]
    } else {
        // Otherwise the biggest first until it adds up.
        held.sort_by_key(|(_, b)| std::cmp::Reverse(*b));
        let mut sum = 0;
        held.iter()
            .take_while(|(_, b)| {
                let take = sum < need;
                sum += b.unwrap_or(0);
                take
            })
            .map(|(i, _)| *i)
            .collect()
    };
    for i in 0..job.segs.len() {
        let s = &mut job.segs[i];
        if s.state == SegState::Held && chosen.contains(&s.file) {
            s.state = SegState::Pending;
            job.total += s.bytes;
            job.waits(i);
        }
    }
    Ok(())
}

/// Whether the first bytes of a file pass `test`. Obfuscated posts name their volumes `a1b2c3`
/// without an extension, so the extension alone does not find them (#92).
fn starts_with(path: &Path, test: fn(&[u8]) -> bool) -> bool {
    use std::io::Read;
    let mut head = [0u8; 8];
    let read = File::open(path).and_then(|mut file| file.read(&mut head));
    read.is_ok_and(|n| test(&head[..n]))
}

/// Whether the name looks like a RAR volume, whatever its first bytes hold.
fn rar_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".rar")
        || (l.len() > 4
            && l.as_bytes()[l.len() - 4] == b'.'
            && l.as_bytes()[l.len() - 3] == b'r'
            && l[l.len() - 2..].bytes().all(|c| c.is_ascii_digit()))
}

/// RAR volumes in set order: `x.part01.rar`, `x.part02.rar` ... or `x.rar`, `x.r00`, `x.r01`.
///
/// A volume without such a name is taken when its signature says RAR; it has no part number,
/// so it keeps name order (a PAR2 set may have restored the real name before, see
/// `restore_names`; unrar-rs also reads a declared volume number from the headers).
fn rar_volumes(dir: &Path) -> Vec<PathBuf> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name().is_some_and(|n| {
                    rar_name(&n.to_string_lossy()) || starts_with(p, rar_layout::is_rar)
                })
        })
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    // The name breaks ties: read_dir order differs per file system (sorted on APFS, hashed on
    // ext4), and signature-only volumes all share one key.
    names.sort_by(|a, b| volume_key(a).cmp(&volume_key(b)).then_with(|| a.cmp(b)));
    names.into_iter().map(|n| dir.join(n)).collect()
}

/// Set and place of a volume by its name, counted from 0: `x.part01.rar` …, or `x.rar`,
/// `x.r00` … `x.r99`, `x.s00` …, or the parts `x.7z.001` … of a 7z archive.
fn numbered(name: &str) -> Option<(String, usize)> {
    let l = name.to_ascii_lowercase();
    let (stem, ext) = l.rsplit_once('.')?;
    if stem.ends_with(".7z") {
        return Some((stem.to_owned(), ext.parse::<usize>().ok()?.checked_sub(1)?));
    }
    if ext == "rar" {
        let part = stem.rsplit_once(".part").and_then(|(set, number)| {
            let at = number.parse::<usize>().ok()?.checked_sub(1)?;
            Some((format!("{set}.part"), at))
        });
        return Some(part.unwrap_or_else(|| (stem.to_owned(), 0)));
    }
    let [letter @ b'r'..=b'z', tens @ b'0'..=b'9', ones @ b'0'..=b'9'] = ext.as_bytes() else {
        return None;
    };
    let digits = [letter - b'r', tens - b'0', ones - b'0'];
    let at = digits.iter().fold(0, |n, d| n * 10 + usize::from(*d));
    Some((stem.to_owned(), at + 1))
}

/// A file at least this share of the release is the film, not a sample.
pub(crate) const MAIN_SHARE: f64 = 0.5;

/// The files of a film, `n` in order and the first one with this name, whose first articles tell
/// what it is and where in them it lies. A few do for a RAR set; the parts of a 7z archive say
/// nothing themselves, but each its size.
// ponytail: waits for the first article of every part. Upgrade: a few and the size the archive's
// first bytes state, as for RAR sets; matters from about 50 parts on (seen: 4).
fn telling(first: &str, n: usize) -> Vec<usize> {
    let cut = first.to_ascii_lowercase().ends_with(".7z.001");
    if cut {
        (0..n).collect()
    } else {
        rar_layout::telling(n)
    }
}

/// The files of a post that hold its film, in order: the volumes of the archive most of it is,
/// when their names number them without a gap, or the one file most of it is; else none.
fn film_files(files: &[nzb::File]) -> Vec<usize> {
    let data = || files.iter().enumerate().filter(|(_, f)| !f.is_par2());
    let total: u64 = data().map(|(_, f)| f.bytes()).sum();
    let most = |bytes: u64| bytes as f64 > total as f64 * MAIN_SHARE;
    let mut sets: HashMap<String, (u64, Vec<(usize, usize)>)> = HashMap::new();
    for (i, f) in data() {
        if let Some((set, at)) = f.told_name().and_then(|n| numbered(&n)) {
            let set = sets.entry(set).or_default();
            set.0 += f.bytes();
            set.1.push((at, i));
        }
    }
    if let Some((_, mut volumes)) = sets.into_values().find(|(bytes, _)| most(*bytes)) {
        volumes.sort_unstable();
        let whole = volumes.iter().enumerate().all(|(i, (at, _))| i == *at);
        if whole {
            return volumes.into_iter().map(|(_, file)| file).collect();
        }
        return Vec::new();
    }
    let main = data().find(|(_, f)| most(f.bytes()));
    main.map(|(i, _)| i).into_iter().collect()
}

/// Position of a RAR volume by its name: `x.part01.rar` ..., or `x.rar`, `x.r00` ...; names
/// without a number sort last.
pub(crate) fn volume_key(n: &str) -> (u8, u32) {
    let l = n.to_ascii_lowercase();
    if let Some(p) = l.rfind(".part")
        && let Some(num) = l[p + 5..].strip_suffix(".rar").and_then(|x| x.parse().ok())
    {
        return (0, num);
    }
    if l.ends_with(".rar") {
        (0, 0)
    } else if rar_name(n) {
        (1, l[l.len() - 2..].parse().unwrap_or(0))
    } else {
        // Signature only: no part number in the name.
        (2, 0)
    }
}

/// What the first bytes of a file say it is: PAR2 (`PAR2\0PKT`), Matroska (EBML), MP4 (`ftyp`)
/// or AVI (`RIFF…AVI `).
pub(crate) fn sniff(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"PAR2\0PKT") {
        Some("par2")
    } else if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        Some("mkv")
    } else if head.get(4..8) == Some(b"ftyp") {
        Some("mp4")
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"AVI ") {
        Some("avi")
    } else {
        None
    }
}

/// Doubly obfuscated posts name the PAR2 set and even the video `a1b2c3` without an extension
/// (#12), others like the release (`Film.2020.x265`), so neither the PAR2 step nor the import
/// finds them. A file without an extension whose first bytes say one of `kinds` gets that
/// extension; an existing name is never overwritten.
fn name_by_content(dir: &Path, kinds: &[&str]) {
    use std::io::Read;
    for path in std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
    {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if crate::library::extension(&name).is_some() {
            continue;
        }
        let mut head = [0u8; 12];
        let Ok(n) = File::open(&path).and_then(|mut f| f.read(&mut head)) else {
            continue;
        };
        let Some(kind) = sniff(&head[..n]).filter(|k| kinds.contains(k)) else {
            continue;
        };
        let target = path.with_file_name(format!("{name}.{kind}"));
        if !target.exists() {
            let _ = std::fs::rename(&path, &target);
        }
    }
}

/// Restores the real names a PAR2 set recorded for obfuscated files (#92): posts name their
/// volumes `a1b2c3` and the video `d4e5f6.mkv`, while the set's file descriptions keep the
/// original `x.part01.rar` and `Name.S02E06.mkv`. Runs before the repair, which removes the
/// PAR2 files on success. Names stay inside `dir`; an existing target is never overwritten.
fn restore_names(dir: &Path) {
    let par2 = par2_files(dir);
    if par2.is_empty() {
        return;
    }
    let Ok(set) = par2_rs::Par2FileSet::from_paths(&par2) else {
        return;
    };
    let Ok(suggestions) = par2_rs::scan_for_renames(dir, &set) else {
        return;
    };
    for s in suggestions {
        let target = match par2_rs::translate_par2_name_to_local_path(&s.correct_name, dir) {
            Ok(t) if t.parent() == Some(dir) => t,
            _ => {
                let _ = symaira_core_log::default_logger().debug(format!(
                    "usenet: PAR2 suggests the name {:.80}, which is not a plain file name",
                    s.correct_name
                ));
                continue;
            }
        };
        if target == s.current_path || target.exists() {
            continue;
        }
        if let Err(e) = std::fs::rename(&s.current_path, &target) {
            let _ = symaira_core_log::default_logger().warn(format!(
                "usenet: restoring {:.80} to {:.80} failed: {e}",
                s.current_path.display().to_string(),
                s.correct_name
            ));
        }
    }
}

fn post(state: &AppState, engine: &Arc<Engine>, job_id: i64) {
    let Some((dir, missing, articles, passwords)) = engine.lock().jobs.get(&job_id).map(|j| {
        (
            j.dir.clone(),
            j.segs
                .iter()
                .filter(|s| s.state == SegState::Failed)
                .count(),
            j.segs.len(),
            j.passwords.clone(),
        )
    }) else {
        return;
    };
    // Before the repair: its purge step removes the PAR2 files the names come from.
    name_by_content(&dir, &["par2"]);
    restore_names(&dir);
    match repair(&dir, missing, articles) {
        Repair::Whole => {}
        Repair::Short(need) => {
            let released = {
                let mut inner = engine.lock();
                let Some(job) = inner.jobs.get_mut(&job_id) else {
                    return;
                };
                let released = release_volumes(job, need);
                if released.is_ok() {
                    job.post = false;
                }
                released
            };
            match released {
                Ok(()) => spawn_workers(state, engine),
                Err(available) => {
                    let msg = format!(
                        "not repairable: {need} more PAR2 recovery blocks needed, {available} left in the release"
                    );
                    finish(state, engine, job_id, Some(&msg));
                }
            }
            return;
        }
        Repair::Failed(msg) => return finish(state, engine, job_id, Some(&msg)),
    }
    if let Err(msg) = unpack(&dir, |dir, volumes| {
        let _turn = wait_for_room(state, engine, job_id, dir, volumes)?;
        extract(state, dir, volumes, &passwords)
    }) {
        // Taken up again after the next start.
        if msg == STOPPED {
            return;
        }
        return finish(state, engine, job_id, Some(&msg));
    }
    // PAR2 files left when there was nothing to purge (no PAR2 run).
    for p in par2_files(&dir) {
        let _ = std::fs::remove_file(p);
    }
    // A video no PAR2 set named still reaches the import.
    name_by_content(&dir, &["mkv", "mp4", "avi"]);
    finish(state, engine, job_id, None);
}

/// How often an archive may lie in an archive: some posts pack the volumes of a release again.
const NESTED: usize = 3;

/// Extracts what lies in `dir`, each archive beside its volumes, and removes them. What comes out
/// is extracted again as long as its biggest archive is bigger than every video there.
fn unpack(
    dir: &Path,
    mut extract: impl FnMut(&Path, &[PathBuf]) -> Result<(), String>,
) -> Result<(), String> {
    let mut sets = archives(dir);
    for _ in 0..NESTED {
        for volumes in &sets {
            // In the helper process, never here (#51, D94).
            extract(volumes[0].parent().unwrap_or(dir), volumes)?;
            for v in volumes {
                let _ = std::fs::remove_file(v);
            }
        }
        if sets.is_empty() {
            break;
        }
        let folders = folders(dir);
        let size = |p: &PathBuf| p.metadata().map_or(0, |m| m.len());
        let video = crate::library::VIDEO_EXTENSIONS;
        let videos = crate::library::walk(dir, video).unwrap_or_default();
        let film = videos.iter().map(|v| v.size.max(0) as u64).max();
        let inner = folders.iter().flat_map(|d| archives(d));
        let biggest = inner
            .map(|v| (v.iter().map(size).sum::<u64>(), v))
            .max_by_key(|(bytes, _)| *bytes);
        sets = biggest
            .filter(|(bytes, _)| Some(*bytes) > film)
            .map(|(_, v)| v)
            .into_iter()
            .collect();
    }
    Ok(())
}

/// `dir` and the folders below it; links are not followed.
fn folders(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![dir.to_owned()];
    let mut at = 0;
    while let Some(dir) = found.get(at) {
        let below = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let below: Vec<PathBuf> = below
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        found.extend(below);
        at += 1;
    }
    found
}

/// The archives in a folder, each as its volumes in order: the RAR set and every 7z archive,
/// whole or cut into `x.7z.001` ….
fn archives(dir: &Path) -> Vec<Vec<PathBuf>> {
    let rar = rar_volumes(dir);
    let mut found: Vec<Vec<PathBuf>> = (!rar.is_empty()).then_some(rar).into_iter().collect();
    let mut cut: BTreeMap<String, Vec<(usize, PathBuf)>> = BTreeMap::new();
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for path in files.map(|e| e.path()).filter(|p| p.is_file()) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match numbered(&name) {
            Some((set, at)) if set.ends_with(".7z") => cut.entry(set).or_default().push((at, path)),
            _ if starts_with(&path, sevenz::is_7z) => found.push(vec![path]),
            _ => {}
        }
    }
    for mut parts in cut.into_values() {
        parts.sort();
        found.push(parts.into_iter().map(|(_, path)| path).collect());
    }
    found
}

/// Why an archive is not unpacked although nothing is wrong with it.
const STOPPED: &str = "stopped or removed before it was unpacked";

/// Waits for its turn, and until what the archive holds fits above the reserve beside it, as a new
/// job does (D104): a release is not broken because the drive is full.
fn wait_for_room<'a>(
    state: &AppState,
    engine: &'a Engine,
    job_id: i64,
    dir: &Path,
    volumes: &[PathBuf],
) -> Result<MutexGuard<'a, ()>, String> {
    let held = volumes
        .iter()
        .map(|v| v.metadata().map_or(0, |m| m.len()))
        .sum();
    let mut looked: Option<Instant> = None;
    loop {
        if engine.stop.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        let turn = match engine.unpacking.try_lock() {
            Ok(turn) => turn,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        if looked.is_none_or(|at| at.elapsed() >= ROOM_TTL) {
            looked = Some(Instant::now());
            let fits = room_above_reserve(state, dir).is_some_and(|room| room >= held);
            match engine.lock().jobs.get_mut(&job_id) {
                Some(job) => job.waits = !fits,
                None => return Err(STOPPED.into()),
            }
            if fits {
                return Ok(turn);
            }
        }
        drop(turn);
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Extracts with the passwords in turn until one is not wrong.
fn extract(
    state: &AppState,
    dir: &Path,
    volumes: &[PathBuf],
    passwords: &[String],
) -> Result<(), String> {
    let room: crate::unrar::Room = {
        let (state, dir) = (state.clone(), dir.to_owned());
        Arc::new(move || room_above_reserve(&state, &dir).unwrap_or(0))
    };
    let mut result = crate::unrar::extract(
        state.unrar(),
        dir,
        volumes,
        passwords.first().map(String::as_str),
        room.clone(),
    );
    for password in passwords.iter().skip(1) {
        if result.as_ref().err().map(String::as_str) != Some(rar_layout::WRONG_PASSWORD) {
            break;
        }
        result = crate::unrar::extract(state.unrar(), dir, volumes, Some(password), room.clone());
    }
    result
}

// Reading while downloading (D99) -----------------------------------------------------------

/// One file of a running job, as a reader sees it.
#[derive(Clone, Debug)]
pub struct FileView {
    /// Name on disk, once known.
    pub name: Option<String>,
    pub nzb_name: String,
    pub size: Option<u64>,
    /// PAR2 index or repair volume.
    pub par2: bool,
    /// The first article is on disk.
    pub head_done: bool,
    /// No server has the first article.
    pub head_failed: bool,
}

/// The folder and files of a running job; `None` when the engine no longer holds it.
pub fn files(state: &AppState, job_id: i64) -> Option<(PathBuf, Vec<FileView>)> {
    let engine = engine(state);
    let inner = engine.lock();
    let job = inner.jobs.get(&job_id)?;
    let files = job
        .files
        .iter()
        .map(|f| {
            let head = f.segs.clone().next().map(|i| job.segs[i].state);
            FileView {
                name: f.name.clone(),
                nzb_name: f.nzb_name.clone(),
                size: f.size,
                par2: f.nzb_name.to_ascii_lowercase().ends_with(".par2"),
                head_done: head == Some(SegState::Done),
                head_failed: head == Some(SegState::Failed),
            }
        })
        .collect();
    Some((job.dir.clone(), files))
}

/// The passwords of a running job.
pub fn passwords(state: &AppState, job_id: i64) -> Vec<String> {
    let engine = engine(state);
    let inner = engine.lock();
    inner
        .jobs
        .get(&job_id)
        .map(|j| j.passwords.clone())
        .unwrap_or_default()
}

/// How many of the first files of a running job hold its film, in order, and those of them whose
/// first articles tell where it lies; `None` when names and sizes do not say.
pub fn film(state: &AppState, job_id: i64) -> Option<(usize, Vec<usize>)> {
    let engine = engine(state);
    let inner = engine.lock();
    let job = inner.jobs.get(&job_id).filter(|j| j.film > 0)?;
    Some((job.film, job.telling.clone()))
}

/// Waits until the first article of every file but PAR2, or of the files `only` names, is on
/// disk or missing everywhere.
pub fn wait_heads(
    state: &AppState,
    job_id: i64,
    only: Option<&[usize]>,
    timeout: Duration,
) -> std::io::Result<()> {
    let engine = engine(state);
    let deadline = Instant::now() + timeout;
    let mut inner = engine.lock();
    if let Some(job) = inner.jobs.get_mut(&job_id) {
        job.read = Some(Instant::now());
    }
    loop {
        let Some(job) = inner.jobs.get(&job_id) else {
            return Err(gone());
        };
        let open = job.files.iter().enumerate().any(|(n, f)| {
            only.map_or_else(
                || !f.nzb_name.to_ascii_lowercase().ends_with(".par2"),
                |only| only.contains(&n),
            ) && f.segs.clone().next().is_some_and(|i| {
                matches!(job.segs[i].state, SegState::Pending | SegState::InFlight)
            })
        });
        if !open {
            return Ok(());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        inner = engine
            .progress
            .wait_timeout(inner, deadline - now)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
}

/// What a reader finds at a byte of a job's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    /// This many bytes from the offset are on disk.
    Data(u64),
    /// No server has these bytes; this many read as zeros.
    Gap(u64),
    /// At or past the end of the file.
    End,
}

fn gone() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::NotFound, "download no longer running")
}

enum Located {
    /// Before the first article's bytes, between two or after the last: a gap.
    Ready(Span),
    /// In article `k`, which is on disk or on no server.
    Read(usize, Span),
    Wait(usize),
}

/// Bytes `[begin, end)` of article `k` of `file`: recorded, or estimated from the first one.
fn span_of(job: &Job, file: &JobFile, k: usize, part: u64, size: u64) -> (u64, u64) {
    let s = &job.segs[k];
    match s.begin {
        Some(b) => (b, b + s.len),
        None => {
            let b = (k - file.segs.start) as u64 * part;
            (b.min(size), (b + part).min(size))
        }
    }
}

fn locate(job: &Job, file: usize, offset: u64) -> std::io::Result<Located> {
    let f = job
        .files
        .get(file)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no such file"))?;
    let range = f.segs.clone();
    if range.is_empty() {
        return Ok(Located::Ready(Span::End));
    }
    // Size and article length come with the first article that is on any server.
    let missing = |k: &usize| matches!(job.segs[*k].state, SegState::Failed | SegState::Held);
    let Some(known) = range.clone().find(|k| !missing(k)) else {
        return Err(std::io::Error::other("no article of the file is there"));
    };
    let first = &job.segs[known];
    let Some(size) = f.size.filter(|_| first.state == SegState::Done) else {
        return Ok(Located::Wait(known));
    };
    if offset >= size {
        return Ok(Located::Ready(Span::End));
    }
    let part = match (first.begin, (known - range.start) as u64) {
        (Some(_), 0) if first.len > 0 => first.len,
        (Some(begin), before) if begin > 0 && before > 0 => begin / before,
        _ => size.div_ceil(range.len() as u64),
    }
    .max(1);
    let mut k = (range.start + (offset / part) as usize).min(range.end - 1);
    // Articles of unequal length: walk to the one that holds the offset; a hole between two
    // (an article the NZB lacks) reads as zeros.
    for _ in 0..=range.len() {
        let (b, e) = span_of(job, f, k, part, size);
        if offset < b {
            if k == range.start {
                return Ok(Located::Ready(Span::Gap(b - offset)));
            }
            let (_, prev_end) = span_of(job, f, k - 1, part, size);
            if offset >= prev_end {
                return Ok(Located::Ready(Span::Gap(b - offset)));
            }
            k -= 1;
            continue;
        }
        if offset >= e {
            if k + 1 == range.end {
                return Ok(Located::Ready(Span::Gap(size - offset)));
            }
            let (next_begin, _) = span_of(job, f, k + 1, part, size);
            if offset < next_begin {
                return Ok(Located::Ready(Span::Gap(next_begin - offset)));
            }
            k += 1;
            continue;
        }
        return Ok(match job.segs[k].state {
            SegState::Done => Located::Read(k, Span::Data(e - offset)),
            SegState::Failed | SegState::Held => Located::Read(k, Span::Gap(e - offset)),
            SegState::Pending | SegState::InFlight => Located::Wait(k),
        });
    }
    Err(std::io::Error::other("article layout does not add up"))
}

/// Waits until the byte at `offset` of `file` is on disk (or known to be missing) and pulls the
/// articles from there on to the front of the queue meanwhile, or just the one that holds it
/// (`alone`). `NotFound` once the engine no longer holds the job: then everything is on disk,
/// read the files directly.
pub fn wait_span(
    state: &AppState,
    job_id: i64,
    file: usize,
    offset: u64,
    alone: bool,
    timeout: Duration,
) -> std::io::Result<Span> {
    let engine = engine(state);
    let deadline = Instant::now() + timeout;
    let mut inner = engine.lock();
    // Once per article: a reader the player left behind (it seeked away) must not pull the
    // window back while it still waits.
    let mut asked = None;
    loop {
        let Some(job) = inner.jobs.get_mut(&job_id) else {
            return Err(gone());
        };
        job.read = Some(Instant::now());
        match locate(job, file, offset)? {
            Located::Ready(span) => return Ok(span),
            Located::Read(k, span) => {
                if job.on_demand && !alone && job.slide(k) {
                    // Workers end while there is nothing to fetch; the window has moved.
                    if inner.workers.values().all(|n| *n == 0) {
                        drop(inner);
                        spawn_workers(state, &engine);
                    } else {
                        engine.work.notify_one();
                    }
                }
                return Ok(span);
            }
            Located::Wait(k) => {
                if asked != Some(k) {
                    asked = Some(k);
                    job.wait_for(k, !alone);
                    // Workers of an on-demand job end while nobody watches; bring them back.
                    if job.on_demand && inner.workers.values().all(|n| *n == 0) {
                        drop(inner);
                        spawn_workers(state, &engine);
                        inner = engine.lock();
                        continue;
                    }
                    engine.work.notify_all();
                }
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        inner = engine
            .progress
            .wait_timeout(inner, deadline - now)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
}

/// A running job's file, read-only. The handle keeps working after post-processing renames or
/// removes the file.
pub fn open_file(state: &AppState, job_id: i64, file: usize) -> std::io::Result<File> {
    let path = {
        let engine = engine(state);
        let inner = engine.lock();
        let job = inner.jobs.get(&job_id).ok_or_else(gone)?;
        let name = job
            .files
            .get(file)
            .and_then(|f| f.name.clone())
            .ok_or_else(|| std::io::Error::other("file name not known yet"))?;
        job.dir.join(name)
    };
    File::open(path)
}

// The interface of ADR 0010 -----------------------------------------------------------------

fn download_dir(c: &Client) -> Result<PathBuf, String> {
    c.options
        .download_dir
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "no download folder".into())
}

pub fn add(state: &AppState, c: &Client, name: &str, xml: &[u8]) -> Result<String, String> {
    take_on(state, c, name, xml, false)
}

/// [`add`] for somebody who watches it already (D108): from the first article on only what they
/// need.
pub fn add_watched(state: &AppState, c: &Client, name: &str, xml: &[u8]) -> Result<String, String> {
    take_on(state, c, name, xml, true)
}

fn take_on(
    state: &AppState,
    c: &Client,
    name: &str,
    xml: &[u8],
    watch: bool,
) -> Result<String, String> {
    let base = download_dir(c)?;
    let has_server = state
        .with_store(|s| s.usenet_servers())
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?
        .iter()
        .any(|s| s.enabled);
    if !has_server {
        return Err("no news server set up".into());
    }
    let parsed = nzb::parse(xml)?;
    if parsed.files.iter().all(nzb::File::is_repair_volume) {
        return Err("NZB has only PAR2 repair volumes".into());
    }
    let folder = safe_name(&nzb::split_password(name).0, 0);
    let mut dir = base.join(&folder);
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = base.join(format!("{folder}.{n}"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dir_text = dir.to_string_lossy().into_owned();
    let mut job = load_job(&dir_text, xml, &[])?;
    job.name_password(name);
    if watch {
        job.watch();
        job.read = Some(Instant::now());
    }
    // Load the persisted queue before adding this job, or first-use recovery could
    // start a worker on a copy that the insertion below then replaces.
    let engine = engine(state);
    let id = state
        .with_store(|s| s.add_usenet_job(name, &dir_text, xml))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    engine.lock().jobs.insert(id, job);
    spawn_workers(state, &engine);
    Ok(id.to_string())
}

pub fn status(state: &AppState, refs: &[String]) -> Result<HashMap<String, ItemStatus>, String> {
    let engine = engine(state);
    let mut out = HashMap::new();
    let mut unknown = Vec::new();
    {
        let inner = engine.lock();
        for r in refs {
            match r.parse::<i64>().ok().and_then(|id| inner.jobs.get(&id)) {
                Some(job) => {
                    out.insert(r.clone(), job.status());
                }
                None => unknown.push(r.clone()),
            }
        }
    }
    for r in unknown {
        let Ok(id) = r.parse::<i64>() else { continue };
        let row = state
            .with_store(|s| s.usenet_job_row(id))
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())?;
        if let Some((st, dir, error, total)) = row {
            let mut item = ItemStatus::new(match st.as_str() {
                "completed" => ItemState::Completed,
                "failed" => ItemState::Failed,
                _ => ItemState::Queued,
            });
            item.progress = if st == "completed" { 1.0 } else { 0.0 };
            item.size = Some(total);
            item.path = Some(dir);
            item.error = error;
            out.insert(r, item);
        }
    }
    Ok(out)
}

/// Let in-flight articles finish, but do not claim another article while paused.
pub fn set_paused(state: &AppState, job_ref: &str, paused: bool) -> Result<(), String> {
    let id: i64 = job_ref.parse().map_err(|_| "unknown download")?;
    let e = engine(state);
    {
        let mut inner = e.lock();
        let job = inner
            .jobs
            .get_mut(&id)
            .ok_or("download no longer running")?;
        if job.post {
            return Err("download is already being processed".into());
        }
        job.paused = paused;
    }
    if !paused {
        spawn_workers(state, &e);
    }
    Ok(())
}

/// Watch now was pressed: opens the news server connections before there is an NZB.
pub fn warm(state: &AppState) {
    let engine = engine(state);
    engine.lock().warm = Some(Instant::now());
    spawn_workers(state, &engine);
}

/// Sizes the window of a watched job by time, now that the film's data rate is known.
pub fn set_window(state: &AppState, job_id: i64, bytes_per_second: f64) {
    let engine = engine(state);
    {
        let mut inner = engine.lock();
        let Some(job) = inner.jobs.get_mut(&job_id) else {
            return;
        };
        let article = job.segs.iter().map(|s| s.bytes).sum::<u64>() / job.segs.len().max(1) as u64;
        let bytes = ((bytes_per_second * WINDOW_SECS) as u64).min(WINDOW_MAX);
        job.ahead = usize::try_from(bytes / article.max(1))
            .unwrap_or(usize::MAX)
            .max(AHEAD);
        if !job.on_demand {
            return;
        }
    }
    spawn_workers(state, &engine);
}

/// Watch now (D108): `true` fetches only what is watched, `false` completes the job.
pub fn set_on_demand(state: &AppState, job_ref: &str, on: bool) -> Result<(), String> {
    let id: i64 = job_ref.parse().map_err(|_| "unknown download")?;
    let e = engine(state);
    {
        let mut inner = e.lock();
        let job = inner
            .jobs
            .get_mut(&id)
            .ok_or("download no longer running")?;
        job.on_demand = on;
        if on {
            job.watch();
        }
    }
    spawn_workers(state, &e);
    Ok(())
}

pub fn remove(
    state: &AppState,
    c: &Client,
    job_ref: &str,
    delete_files: bool,
) -> Result<(), String> {
    let id: i64 = job_ref.parse().map_err(|_| "unknown download")?;
    let engine = engine(state);
    engine.lock().jobs.remove(&id);
    let row = state
        .with_store(|s| s.usenet_job_row(id))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let _ = state.with_store(|s| s.delete_usenet_job(id));
    if let (true, Some((_, dir, _, _))) = (delete_files, row) {
        let base = download_dir(c)?;
        let dir = PathBuf::from(dir);
        // Only the job's own folder inside the download folder, never above it.
        if dir.parent() == Some(base.as_path()) && dir.is_dir() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    Ok(())
}

// Store -------------------------------------------------------------------------------------

type JobRow = (i64, String, String, Vec<u8>, Vec<DonePart>, bool, bool);
/// State, folder, error and size of a finished or unknown job.
type FinishedRow = (String, String, Option<String>, u64);

impl Store {
    fn add_usenet_job(&self, name: &str, dir: &str, nzb: &[u8]) -> Result<i64, StoreError> {
        self.conn().execute(
            "INSERT INTO usenet_job (name, dir, nzb, state, created_at)
             VALUES (?1, ?2, ?3, 'queued', ?4)",
            params![name, dir, nzb, auth::now()],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    fn unfinished_usenet_jobs(&self) -> Result<Vec<JobRow>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT j.id, j.name, j.dir, j.nzb, EXISTS (
                       SELECT 1 FROM download d JOIN download_client c ON c.id = d.client_id
                       WHERE c.kind = 'usenet' AND d.client_ref = CAST(j.id AS TEXT)
                         AND d.paused AND d.state IN ('queued', 'downloading')),
                   EXISTS (
                       SELECT 1 FROM download d JOIN download_client c ON c.id = d.client_id
                       JOIN wanted w ON w.id = d.wanted_id
                       WHERE c.kind = 'usenet' AND d.client_ref = CAST(j.id AS TEXT)
                         AND w.watch_now AND d.state IN ('queued', 'downloading'))
                     FROM usenet_job j WHERE j.state = 'queued' ORDER BY j.id",
        )?;
        let jobs: Vec<(i64, String, String, Vec<u8>, bool, bool)> = st
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut parts = self
            .conn()
            .prepare("SELECT seg, begin, len FROM usenet_part WHERE job_id = ?1")?;
        jobs.into_iter()
            .map(|(id, name, dir, nzb, paused, on_demand)| {
                let done = parts
                    .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<_, _>>()?;
                Ok((id, name, dir, nzb, done, paused, on_demand))
            })
            .collect()
    }

    fn usenet_part_done(
        &self,
        job: i64,
        seg: usize,
        begin: u64,
        len: u64,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR IGNORE INTO usenet_part (job_id, seg, begin, len) VALUES (?1, ?2, ?3, ?4)",
            params![job, seg as i64, begin as i64, len as i64],
        )?;
        Ok(())
    }

    fn finish_usenet_job(&self, id: i64, error: Option<&str>) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE usenet_job SET state = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
            params![
                id,
                if error.is_some() {
                    "failed"
                } else {
                    "completed"
                },
                error,
                auth::now()
            ],
        )?;
        self.conn()
            .execute("DELETE FROM usenet_part WHERE job_id = ?1", [id])?;
        Ok(())
    }

    /// State, folder, error and size of a job the engine no longer holds.
    fn usenet_job_row(&self, id: i64) -> Result<Option<FinishedRow>, StoreError> {
        let row: Option<(String, String, Option<String>, Vec<u8>)> = self
            .conn()
            .query_row(
                "SELECT state, dir, error, nzb FROM usenet_job WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(row.map(|(st, dir, error, xml)| {
            let total = nzb::parse(&xml).map(|n| n.bytes()).unwrap_or(0);
            (st, dir, error, total)
        }))
    }

    fn delete_usenet_job(&self, id: i64) -> Result<(), StoreError> {
        self.conn()
            .execute("DELETE FROM usenet_part WHERE job_id = ?1", [id])?;
        self.conn()
            .execute("DELETE FROM usenet_job WHERE id = ?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod testing {
    /// Whether a job fetches only what somebody watches.
    pub fn on_demand(state: &crate::server::AppState, job_ref: &str) -> bool {
        let engine = super::engine(state);
        let inner = engine.lock();
        inner.jobs[&job_ref.parse::<i64>().unwrap()].on_demand
    }

    /// yEnc as posters write it (escapes for NUL, LF, CR and `=`), lines joined with `\n` as
    /// the test NNTP server expects.
    pub fn yenc_article(
        name: &str,
        file_size: usize,
        begin: usize,
        part: usize,
        data: &[u8],
    ) -> Vec<u8> {
        let mut out = format!(
            "=ybegin part={part} line=128 size={file_size} name={name}\n=ypart begin={begin} end={}\n",
            begin + data.len() - 1
        )
        .into_bytes();
        let mut col = 0;
        for &b in data {
            let c = b.wrapping_add(42);
            if matches!(c, 0 | b'\n' | b'\r' | b'=') {
                out.extend([b'=', c.wrapping_add(64)]);
                col += 2;
            } else {
                out.push(c);
                col += 1;
            }
            if col >= 128 {
                out.push(b'\n');
                col = 0;
            }
        }
        if col > 0 {
            out.push(b'\n');
        }
        let crc = {
            let mut c = !0u32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        };
        out.extend(format!("=yend size={} part={part} pcrc32={crc:08x}", data.len()).as_bytes());
        out
    }

    /// A file split into articles plus its NZB; ids are `<prefix>-<n>@test`.
    pub fn post(
        prefix: &str,
        name: &str,
        data: &[u8],
        part_size: usize,
    ) -> (Vec<(String, Vec<u8>)>, Vec<u8>) {
        post_files(prefix, &[(name.to_owned(), data.to_vec())], part_size)
    }

    /// Several files in one NZB; ids are `<prefix>-<file>-<n>@test`, except a single file
    /// keeps `<prefix>-<n>@test`.
    pub fn post_files(
        prefix: &str,
        files: &[(String, Vec<u8>)],
        part_size: usize,
    ) -> (Vec<(String, Vec<u8>)>, Vec<u8>) {
        let mut articles = Vec::new();
        let mut xml = String::new();
        for (f, (name, data)) in files.iter().enumerate() {
            let mut segs = String::new();
            let count = data.len().div_ceil(part_size);
            for (n, chunk) in data.chunks(part_size).enumerate() {
                let id = if files.len() == 1 {
                    format!("{prefix}-{n}@test")
                } else {
                    format!("{prefix}-{f}-{n}@test")
                };
                let body = yenc_article(name, data.len(), n * part_size + 1, n + 1, chunk);
                segs.push_str(&format!(
                    r#"<segment bytes="{}" number="{}">{id}</segment>"#,
                    body.len(),
                    n + 1
                ));
                articles.push((id, body));
            }
            xml.push_str(&format!(
                r#"<file subject="[{}/{}] - &quot;{name}&quot; yEnc (1/{count})"><groups><group>a.b.test</group></groups><segments>{segs}</segments></file>"#,
                f + 1,
                files.len()
            ));
        }
        let nzb = format!(
            r#"<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">{xml}</nzb>"#
        );
        (articles, nzb.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::testing::{post, post_files};
    use super::*;
    use crate::downloads::{ClientKind, ClientOptions};
    use crate::server::testing::state;
    use crate::usenet::ServerInput;

    fn data(len: usize) -> Vec<u8> {
        // Every byte value, including the ones yEnc escapes.
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    fn server(id: i64, connections: u32) -> UsenetServer {
        UsenetServer {
            id,
            name: format!("s{id}"),
            host: "h".into(),
            port: 119,
            tls: false,
            username: None,
            connections,
            priority: 0,
            enabled: true,
            last_error: None,
            last_ok_at: None,
            has_password: false,
        }
    }

    fn client(dir: &Path) -> Client {
        Client {
            id: 1,
            name: "Eingebaut".into(),
            kind: ClientKind::Usenet,
            url: String::new(),
            username: None,
            category: "symmedia".into(),
            path_map: Vec::new(),
            enabled: true,
            priority: 1,
            last_error: None,
            last_ok_at: None,
            has_secret: false,
            options: ClientOptions {
                download_dir: Some(dir.to_string_lossy().into_owned()),
                ..ClientOptions::default()
            },
        }
    }

    /// D104: with too little room above the reserve a new job waits while a begun one goes
    /// on; at the reserve nothing is claimed and the workers stay to wait for space.
    #[test]
    fn the_disk_reserve_holds_new_jobs_and_stops_at_its_edge() {
        let (_, small) = post("s", "small.bin", &data(1000), 500);
        let (_, big) = post("b", "big.bin", &data(4000), 500);
        let mut inner = Inner::default();
        let mut begun = load_job("/tmp/x", &small, &[]).unwrap();
        begun.started = true;
        inner.jobs.insert(1, load_job("/tmp/y", &big, &[]).unwrap());
        inner.jobs.insert(2, begun);
        let server = server(9, 1);
        let big_total = inner.jobs[&1].total;
        // Room for the begun job, not for the new one and its unpacked copy.
        inner.room = Some((Instant::now(), Some(big_total)));
        assert_eq!(inner.claim(&server, false).map(|(j, _)| j), Some(2));
        assert!(inner.held_for_space);
        // Enough room: the new job starts and takes its share.
        inner.room = Some((Instant::now(), Some(big_total * 3)));
        assert_eq!(inner.claim(&server, false).map(|(j, _)| j), Some(1));
        assert_eq!(inner.room.and_then(|(_, r)| r), Some(big_total));
        // At the reserve nothing goes on.
        inner.room = Some((Instant::now(), Some(0)));
        assert_eq!(inner.claim(&server, false), None);
        assert!(inner.held_for_space);
    }

    /// D108: an on-demand job claims both ends of the film and the first article of each other
    /// file, then only the window after the reader; nothing else until the mark is cleared.
    #[test]
    fn an_on_demand_job_fetches_only_heads_and_the_window_after_the_reader() {
        let posted = [
            ("a.bin".to_owned(), data(300 * 100)),
            ("b.bin".to_owned(), data(100)),
        ];
        let (_, nzb) = post_files("o", &posted, 100);
        let mut job = load_job("/tmp/o", &nzb, &[]).unwrap();
        job.on_demand = true;
        let total = job.segs.len();
        assert_eq!(total, 301);
        let mut inner = Inner::default();
        inner.jobs.insert(1, job);
        let server = UsenetServer {
            id: 9,
            name: "n".into(),
            host: "h".into(),
            port: 119,
            tls: false,
            username: None,
            connections: 1,
            priority: 0,
            enabled: true,
            last_error: None,
            last_ok_at: None,
            has_password: false,
        };
        let mut claimed = Vec::new();
        while let Some((_, i)) = inner.claim(&server, false) {
            claimed.push(i);
        }
        // And the last one of the film, where its index is.
        assert_eq!(claimed, [0, 299, 300]);
        inner.jobs.get_mut(&1).unwrap().focus = Some(100);
        claimed.clear();
        while let Some((_, i)) = inner.claim(&server, false) {
            claimed.push(i);
        }
        assert_eq!(claimed, (100..100 + AHEAD).collect::<Vec<_>>());
        // Kept: the rest follows.
        inner.jobs.get_mut(&1).unwrap().on_demand = false;
        let rest = std::iter::from_fn(|| inner.claim(&server, false)).count();
        assert_eq!(rest, total - 3 - AHEAD);
    }

    fn add_server(state: &AppState, name: &str, port: u16, priority: u32, connections: u32) {
        let input = ServerInput {
            name: name.into(),
            host: "127.0.0.1".into(),
            port: Some(port),
            tls: false,
            username: Some("u".into()),
            password: Some("p".into()),
            connections,
            priority,
            enabled: true,
        };
        state
            .with_store(|s| s.save_usenet_server(None, &input))
            .unwrap()
            .unwrap()
            .unwrap();
    }

    fn wait_final(state: &AppState, id: &str) -> ItemStatus {
        let start = Instant::now();
        loop {
            let st = status(state, &[id.to_owned()]).unwrap().remove(id).unwrap();
            if matches!(st.state, ItemState::Completed | ItemState::Failed) {
                return st;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "stuck: {st:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// D99: a reader asking for the middle of the film gets it before the articles in between,
    /// the bytes match, an article no server has reads as a gap, and the first article of
    /// every file came first.
    #[test]
    fn reader_pulls_its_range_forward_and_sees_gaps() {
        use std::os::unix::fs::FileExt;
        let original = data(210_000);
        let posted = [
            ("Film.mkv".to_owned(), original.clone()),
            ("Film.nfo".to_owned(), data(9_000)),
        ];
        let (articles, nzb) = post_files("r", &posted, 7_000);
        let missing = "r-0-3@test".to_owned();
        let served: Vec<_> = articles
            .iter()
            .filter(|(id, _)| *id != missing)
            .cloned()
            .collect();
        let (port, log) =
            crate::nntp::testing::serve_with("u", "p", served, Duration::from_millis(20));
        let (_dir, state) = state();
        add_server(&state, "Haupt", port, 0, 1);
        let downloads = tempfile::tempdir().unwrap();
        let id = add(&state, &client(downloads.path()), "Film.2026", &nzb).unwrap();
        let job: i64 = id.parse().unwrap();

        wait_heads(&state, job, None, Duration::from_secs(30)).unwrap();
        let heads: Vec<String> = log.lock().unwrap().iter().take(3).cloned().collect();
        let ends = ["r-0-0@test", "r-0-29@test", "r-1-0@test"];
        assert_eq!(heads, ends, "first articles and the end of the film first");
        let (_, views) = files(&state, job).unwrap();
        assert_eq!(views[0].size, Some(210_000));
        assert_eq!(views[0].name.as_deref(), Some("Film.mkv"));

        let at = 21 * 7_000 + 100;
        let span = wait_span(&state, job, 0, at, false, Duration::from_secs(30)).unwrap();
        assert_eq!(span, Span::Data(6_900));
        let order = log.lock().unwrap().clone();
        let pos = |id: &str| order.iter().position(|x| x == id);
        assert!(pos("r-0-21@test").is_some());
        assert!(
            pos("r-0-10@test").is_none(),
            "the middle came first: {order:?}"
        );
        let mut buf = vec![0u8; 6_900];
        open_file(&state, job, 0)
            .unwrap()
            .read_exact_at(&mut buf, at)
            .unwrap();
        assert!(buf == original[at as usize..at as usize + 6_900]);

        let span = wait_span(
            &state,
            job,
            0,
            3 * 7_000 + 5,
            false,
            Duration::from_secs(30),
        )
        .unwrap();
        assert_eq!(span, Span::Gap(6_995));
        assert_eq!(
            wait_span(&state, job, 0, 210_000, false, Duration::from_secs(1)).unwrap(),
            Span::End
        );
    }

    /// #34: one connection refused with 502, the rest served. The download finishes and the
    /// server no longer counts as failing; an error left by an earlier run goes the same way.
    #[test]
    fn a_good_article_clears_the_error_of_a_refused_connection() {
        let original = data(50_000);
        let (articles, nzb) = post("c", "Film.mkv", &original, 7_000);
        let port = crate::nntp::testing::serve_refusing(
            "u",
            "p",
            articles,
            vec!["502 Too many connections"],
        );
        let (dir, state) = state();
        add_server(&state, "Haupt", port, 0, 1);
        let row = || {
            state
                .with_store(|s| s.usenet_servers())
                .unwrap()
                .unwrap()
                .remove(0)
        };
        let set_row = |sql: &'static str| {
            state
                .with_store(|s| s.conn().execute_batch(sql))
                .unwrap()
                .unwrap();
        };
        set_row("UPDATE usenet_server SET last_ok_at = 1");
        let downloads = tempfile::tempdir().unwrap();
        let id = add(&state, &client(downloads.path()), "Film.2026", &nzb).unwrap();
        let start = Instant::now();
        while row().last_error.is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "no refusal");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            row().last_error.as_deref(),
            Some("server refuses the connection (502 Too many connections)")
        );
        // Do not wait out the rest the refusal earned.
        let running = engine(&state);
        running.lock().resting.clear();
        running.work.notify_all();

        assert_eq!(wait_final(&state, &id).state, ItemState::Completed);
        let server = row();
        assert_eq!(server.last_error, None);
        assert!(server.last_ok_at.is_some_and(|at| auth::now() - at < 60));
        shutdown(&state);

        // A restart: the stored error goes with the first good article.
        set_row("UPDATE usenet_server SET last_error = 'left over', last_ok_at = 1");
        let restarted = AppState::new(Store::open(dir.path()).unwrap());
        let (_, again) = post("c", "Again.mkv", &original, 7_000);
        let id = add(&restarted, &client(downloads.path()), "Again.2026", &again).unwrap();
        assert_eq!(wait_final(&restarted, &id).state, ItemState::Completed);
        assert_eq!(row().last_error, None);
        assert!(row().last_ok_at.is_some_and(|at| at > 1));
        shutdown(&restarted);
    }

    #[test]
    fn removed_usenet_job_ids_are_not_reused() {
        let (dir, state) = state();
        let old = state
            .with_store(|s| {
                let id = s.add_usenet_job("Old", "/old", b"old").unwrap();
                s.delete_usenet_job(id).unwrap();
                id
            })
            .unwrap();
        drop(state);
        let s = Store::open(dir.path()).unwrap();
        let new = s.add_usenet_job("New", "/new", b"new").unwrap();
        assert!(new > old, "a late worker still holds job ID {old}");
        assert!(s.usenet_job_row(old).unwrap().is_none());
    }

    /// Bit-equal download over several connections; the article the first server lacks comes
    /// from the backup server, which is asked for nothing else.
    #[test]
    fn download_with_backup_server() {
        let original = data(200_000);
        let (articles, nzb) = post("a", "Film.mkv", &original, 7_000);
        let gap = articles[5].0.clone();
        let primary: Vec<_> = articles
            .iter()
            .filter(|(id, _)| *id != gap)
            .cloned()
            .collect();
        let (p1, log1) = crate::nntp::testing::serve_with("u", "p", primary, Duration::ZERO);
        let (p2, log2) =
            crate::nntp::testing::serve_with("u", "p", articles.clone(), Duration::ZERO);
        let (_dir, state) = state();
        add_server(&state, "Haupt", p1, 0, 4);
        add_server(&state, "Reserve", p2, 1, 2);
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path());
        let id = add(&state, &c, "Film.2026.German.1080p", &nzb).unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        let path = PathBuf::from(st.path.unwrap());
        assert_eq!(path, downloads.path().join("Film.2026.German.1080p"));
        assert!(std::fs::read(path.join("Film.mkv")).unwrap() == original);
        assert_eq!(
            *log2.lock().unwrap(),
            vec![gap.clone()],
            "backup asked only for the gap"
        );
        assert!(log1.lock().unwrap().contains(&gap));
        remove(&state, &c, &id, true).unwrap();
        assert!(!path.exists());
        assert!(status(&state, &[id]).unwrap().is_empty());
        shutdown(&state);
    }

    /// Stopped in the middle, a new engine on the same database fetches only the rest.
    #[test]
    fn restart_fetches_only_the_rest() {
        let original = data(120_000);
        let (articles, nzb) = post("r", "Serie.mkv", &original, 4_000);
        let total = articles.len();
        let (port, log) =
            crate::nntp::testing::serve_with("u", "p", articles, Duration::from_millis(15));
        let (dir, state) = state();
        add_server(&state, "Haupt", port, 0, 1);
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path());
        let id = add(&state, &c, "Serie.S01E01", &nzb).unwrap();
        let start = Instant::now();
        while log.lock().unwrap().len() < total / 3 {
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        shutdown(&state);
        let before = log.lock().unwrap().len();
        assert!(before < total, "stopped before the end");
        drop(state);

        let again = AppState::new(Store::open(dir.path()).unwrap());
        resume(&again);
        let st = wait_final(&again, &id);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        let file = PathBuf::from(st.path.unwrap()).join("Serie.mkv");
        assert!(std::fs::read(file).unwrap() == original);
        let requests = log.lock().unwrap().clone();
        let mut unique = requests.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), total);
        // At most the article in flight at the stop is fetched twice.
        assert!(
            requests.len() <= total + 1,
            "{} requests for {total}",
            requests.len()
        );
        shutdown(&again);
    }

    /// An article on no server fails the download with a clear message.
    #[test]
    fn missing_everywhere_fails() {
        let original = data(30_000);
        let (articles, nzb) = post("m", "Kaputt.mkv", &original, 5_000);
        let some: Vec<_> = articles.into_iter().skip(1).collect();
        let port = crate::nntp::testing::serve_with("u", "p", some, Duration::ZERO).0;
        let (_dir, state) = state();
        add_server(&state, "Haupt", port, 0, 2);
        let downloads = tempfile::tempdir().unwrap();
        let id = add(&state, &client(downloads.path()), "Kaputt", &nzb).unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(st.state, ItemState::Failed);
        assert_eq!(
            st.error.as_deref(),
            Some("1 of 6 articles are on none of the news servers, no PAR2 to repair them")
        );
        shutdown(&state);
    }

    /// Early parts that declare a smaller file than later parts reach: the file grows and the
    /// download completes instead of fetching the same article forever.
    #[test]
    fn parts_reaching_past_the_declared_size_grow_the_file() {
        let original = data(30_000);
        let articles: Vec<_> = original
            .chunks(5_000)
            .enumerate()
            .map(|(n, chunk)| {
                let begin = n * 5_000 + 1;
                // size= says only as much as this part reaches.
                let body =
                    testing::yenc_article("Film.mkv", begin + chunk.len() - 1, begin, n + 1, chunk);
                (format!("g-{n}@test"), body)
            })
            .collect();
        let segs: String = articles
            .iter()
            .enumerate()
            .map(|(n, (id, body))| {
                format!(
                    r#"<segment bytes="{}" number="{}">{id}</segment>"#,
                    body.len(),
                    n + 1
                )
            })
            .collect();
        let nzb = format!(
            r#"<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file subject="&quot;Film&quot; - &quot;Film.mkv&quot; yEnc (1/6)"><groups><group>a.b.test</group></groups><segments>{segs}</segments></file></nzb>"#
        );
        let port = crate::nntp::testing::serve_with("u", "p", articles, Duration::ZERO).0;
        let (_dir, state) = state();
        add_server(&state, "Haupt", port, 0, 1);
        let downloads = tempfile::tempdir().unwrap();
        let id = add(&state, &client(downloads.path()), "Film", nzb.as_bytes()).unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        let path = PathBuf::from(st.path.unwrap()).join("Film.mkv");
        assert!(
            std::fs::read(path).unwrap() == original,
            "named after the file, bit-equal"
        );
        shutdown(&state);
    }

    /// D104: an archive is unpacked only when what it holds fits above the reserve, and one that is
    /// removed meanwhile stops waiting.
    #[test]
    fn unpacking_waits_for_room_above_the_reserve() {
        let (_dir, state) = state();
        let dir = tempfile::tempdir().unwrap();
        let volume = dir.path().join("a.rar");
        std::fs::write(&volume, [0; 100]).unwrap();
        let engine = engine(&state);
        let wait = |job| {
            wait_for_room(
                &state,
                &engine,
                job,
                dir.path(),
                std::slice::from_ref(&volume),
            )
            .map(drop)
        };
        let (_, nzb) = post("w", "Film.mkv", &data(10), 10);
        let job = load_job(&dir.path().to_string_lossy(), &nzb, &[]).unwrap();
        engine.lock().jobs.insert(1, job);
        assert_eq!(wait(1), Ok(()));
        assert_eq!(wait(2), Err(STOPPED.into()), "no such job");
        state
            .with_store(|s| s.set_setting(crate::storage::RESERVE_SETTING, "100000"))
            .unwrap()
            .unwrap();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(1));
            let shown = || engine.lock().jobs[&1].status().error;
            let until = Instant::now() + Duration::from_secs(20);
            while shown().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(shown().unwrap().contains("free space"));
            assert!(!waiting.is_finished());
            shutdown(&state);
            assert_eq!(waiting.join().unwrap(), Err(STOPPED.into()));
        });
    }

    /// An article that claims a file of 16 exabytes counts as missing. It used to rest the server
    /// and was fetched again forever, which held up every other download.
    #[test]
    fn an_article_claiming_an_impossible_size_is_missing() {
        let original = data(10_000);
        let (mut articles, nzb) = post("l", "Film.mkv", &original, 5_000);
        articles[1].1 = testing::yenc_article("Film.mkv", usize::MAX, 5_001, 2, &original[5_000..]);
        let port = crate::nntp::testing::serve_with("u", "p", articles, Duration::ZERO).0;
        let (_dir, state) = state();
        add_server(&state, "Haupt", port, 0, 1);
        let downloads = tempfile::tempdir().unwrap();
        let id = add(&state, &client(downloads.path()), "Film", &nzb).unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(st.state, ItemState::Failed);
        assert_eq!(
            st.error.as_deref(),
            Some("1 of 2 articles are on none of the news servers, no PAR2 to repair them")
        );
        let server = state.with_store(|s| s.usenet_servers()).unwrap().unwrap();
        assert_eq!(server[0].last_error, None);
        shutdown(&state);
    }

    /// A file with a PAR2 set made by par2-rs: posted as the file, the index and the repair
    /// volumes (`<name>.vol…+N.par2`).
    fn with_par2(name: &str, data: &[u8]) -> Vec<(String, Vec<u8>)> {
        let src = tempfile::tempdir().unwrap();
        let file = src.path().join(name);
        std::fs::write(&file, data).unwrap();
        let mut options = par2_rs::Par2CreatorOptions::with_output(
            src.path().join(format!("{name}.par2")),
            Some(src.path().to_path_buf()),
            vec![file.clone()],
        );
        options.block_sizing = par2_rs::BlockSizing::Bytes(4096);
        options.recovery_amount = par2_rs::RecoveryAmount::Percent(15);
        options.volume_count = Some(3);
        let creator = par2_rs::Par2Creator::new(options);
        creator.create(&creator.plan().unwrap()).unwrap();
        let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(src.path())
            .unwrap()
            .flatten()
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read(e.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    fn run(
        files: &[(String, Vec<u8>)],
        drop: &[usize],
    ) -> (ItemStatus, PathBuf, Vec<String>, tempfile::TempDir) {
        let (articles, nzb) = post_files("p", files, 10_000);
        let served: Vec<_> = articles
            .iter()
            .enumerate()
            .filter(|(i, _)| !drop.contains(i))
            .map(|(_, a)| a.clone())
            .collect();
        let (port, log) = crate::nntp::testing::serve_with("u", "p", served, Duration::ZERO);
        let (_dir, state) = state();
        add_server(&state, "Haupt", port, 0, 3);
        let downloads = tempfile::tempdir().unwrap();
        let id = add(&state, &client(downloads.path()), "Film", &nzb).unwrap();
        let st = wait_final(&state, &id);
        shutdown(&state);
        let path = PathBuf::from(st.path.clone().unwrap());
        let requested = log.lock().unwrap().clone();
        (st, path, requested, downloads)
    }

    /// Phase 4: an undamaged set is checked without fetching a single repair volume, and the
    /// PAR2 files are gone afterwards.
    #[test]
    fn par2_verified_without_repair_volumes() {
        let original = data(150_000);
        let files = with_par2("Film.mkv", &original);
        assert!(
            files.iter().filter(|(n, _)| n.contains(".vol")).count() >= 2,
            "{:?}",
            files.iter().map(|f| &f.0).collect::<Vec<_>>()
        );
        let (st, path, requested, _keep) = run(&files, &[]);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        assert!(std::fs::read(path.join("Film.mkv")).unwrap() == original);
        let vol = files.iter().position(|(n, _)| n.contains(".vol")).unwrap();
        assert!(
            !requested
                .iter()
                .any(|id| id.starts_with(&format!("p-{vol}-"))),
            "a repair volume was fetched: {requested:?}"
        );
        let left: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["Film.mkv"], "PAR2 files removed");
    }

    /// Phase 4: two missing articles are repaired bit-equal with repair volumes fetched only
    /// now; too much damage fails as "not repairable".
    #[test]
    fn par2_repairs_with_held_volumes_or_gives_up() {
        let original = data(150_000);
        let files = with_par2("Film.mkv", &original);
        let film = files.iter().position(|(n, _)| n == "Film.mkv").unwrap();
        let (articles, _) = post_files("p", &files, 10_000);
        let film_articles: Vec<usize> = articles
            .iter()
            .enumerate()
            .filter(|(_, (id, _))| id.starts_with(&format!("p-{film}-")))
            .map(|(i, _)| i)
            .collect();
        let (st, path, requested, _keep) = run(&files, &film_articles[3..5]);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        assert!(
            std::fs::read(path.join("Film.mkv")).unwrap() == original,
            "repaired bit-equal"
        );
        assert!(requested.iter().any(|id| {
            let f: usize = id.split('-').nth(1).unwrap().parse().unwrap();
            files[f].0.contains(".vol")
        }));

        let (st, _, requested, _keep) = run(&files, &film_articles[..film_articles.len() / 2]);
        assert_eq!(st.state, ItemState::Failed, "{st:?}");
        assert!(st.error.unwrap().starts_with("not repairable"), "message");
        assert!(
            !requested.iter().any(|id| {
                let f: usize = id.split('-').nth(1).unwrap().parse().unwrap();
                files[f].0.contains(".vol")
            }),
            "no repair volume fetched when all of them cannot be enough"
        );
    }

    /// The volumes of a set RARLAB's `rar` wrote, as posted files.
    fn rar_fixture(set: &str) -> Vec<(String, Vec<u8>)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rar");
        (1..)
            .map_while(|n| {
                let name = format!("{set}.part{n}.rar");
                std::fs::read(dir.join(&name))
                    .ok()
                    .map(|bytes| (name, bytes))
            })
            .collect()
    }

    /// An encrypted set the NZB names no or a wrong password for ends at its first article,
    /// not after the last one.
    #[test]
    fn a_set_no_password_opens_ends_at_its_first_article() {
        for (set, name, error) in [
            ("rar5-p", "Film.2026", rar_layout::NO_PASSWORD),
            ("rar5-p", "Film.2026{{falsch}}", rar_layout::WRONG_PASSWORD),
            ("rar5-hp", "Film.2026{{falsch}}", rar_layout::WRONG_PASSWORD),
            ("rar4-hp", "Film.2026{{falsch}}", rar_layout::WRONG_PASSWORD),
        ] {
            let (articles, nzb) = post_files("e", &rar_fixture(set), 2_000);
            let total = articles.len();
            let (port, log) =
                crate::nntp::testing::serve_with("u", "p", articles, Duration::from_millis(5));
            let (_dir, state) = state();
            add_server(&state, "Haupt", port, 0, 1);
            let downloads = tempfile::tempdir().unwrap();
            let id = add(&state, &client(downloads.path()), name, &nzb).unwrap();
            let st = wait_final(&state, &id);
            assert_eq!(
                (st.state, st.error.as_deref()),
                (ItemState::Failed, Some(error)),
                "{set} {name}"
            );
            let asked = log.lock().unwrap().len();
            assert!(asked <= 2, "{set}: {asked} of {total} articles fetched");
            // The password is no part of the folder name.
            assert_eq!(
                PathBuf::from(st.path.unwrap()),
                downloads.path().join("Film.2026")
            );
            shutdown(&state);
        }
    }

    /// The finished download is extracted with the password of the NZB or of the release
    /// name, whichever opens it, and also after a restart.
    #[test]
    fn an_encrypted_set_is_extracted_with_its_password() {
        let Some(helper) = unrar_helper() else {
            eprintln!("{} not built, skipping", crate::unrar::HELPER);
            return;
        };
        let film = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/keyframes_2s.mkv"),
        )
        .unwrap();
        for set in ["rar5-p", "rar4-p", "rar5-m3"] {
            let (password, meta) = match set {
                "rar4-p" => ("Schlüssel-Ärger", "falsch"),
                _ => ("falsch", "geheim123"),
            };
            let (articles, nzb) = post_files("x", &rar_fixture(set), 7_000);
            let nzb = String::from_utf8(nzb).unwrap().replace(
                "<file ",
                &format!(r#"<head><meta type="password">{meta}</meta></head><file "#),
            );
            // Only the first: the head comes once.
            let nzb = {
                let (head, rest) = nzb.split_once("</head>").unwrap();
                let rest = rest.replace(
                    &format!(r#"<head><meta type="password">{meta}</meta></head>"#),
                    "",
                );
                format!("{head}</head>{rest}")
            };
            let port = crate::nntp::testing::serve_with("u", "p", articles, Duration::ZERO).0;
            let (_dir, state) = state();
            let state = state.with_unrar(helper.clone());
            add_server(&state, "Haupt", port, 0, 2);
            let downloads = tempfile::tempdir().unwrap();
            let name = format!("Film.2026{{{{{password}}}}}");
            let id = add(&state, &client(downloads.path()), &name, nzb.as_bytes()).unwrap();
            let st = wait_final(&state, &id);
            assert_eq!(st.state, ItemState::Completed, "{set}: {st:?}");
            let path = PathBuf::from(st.path.unwrap());
            assert!(
                std::fs::read(path.join("Film.mkv")).unwrap() == film[..60_001],
                "{set}"
            );
            shutdown(&state);
        }
    }

    /// 7z archives of the real 7-Zip, stored, packed, in parts and encrypted, come out of the
    /// helper like RAR sets; without the right password they say so.
    #[test]
    fn a_7z_archive_is_extracted() {
        let Some(helper) = unrar_helper() else {
            eprintln!("{} not built, skipping", crate::unrar::HELPER);
            return;
        };
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let film = std::fs::read(fixtures.join("subtitles_indexed.mkv")).unwrap();
        let parts = ["parts.7z.001", "parts.7z.002", "parts.7z.003"];
        for (files, name, error) in [
            (&["stored.7z"][..], "Film.2026", None),
            (&["packed.7z"], "Film.2026", None),
            (&parts, "Film.2026", None),
            (&["locked.7z"], "Film.2026{{geheim123}}", None),
            (
                &["locked.7z"],
                "Film.2026{{falsch}}",
                Some(rar_layout::WRONG_PASSWORD),
            ),
            (&["locked.7z"], "Film.2026", Some(rar_layout::NO_PASSWORD)),
        ] {
            let posted: Vec<_> = files
                .iter()
                .map(|n| {
                    let data = std::fs::read(fixtures.join("sevenz").join(n)).unwrap();
                    ((*n).to_owned(), data)
                })
                .collect();
            let (articles, nzb) = post_files("z", &posted, 7_000);
            let port = crate::nntp::testing::serve_with("u", "p", articles, Duration::ZERO).0;
            let (_dir, state) = state();
            let state = state.with_unrar(helper.clone());
            add_server(&state, "Haupt", port, 0, 2);
            let downloads = tempfile::tempdir().unwrap();
            let id = add(&state, &client(downloads.path()), name, &nzb).unwrap();
            let st = wait_final(&state, &id);
            assert_eq!(st.error.as_deref(), error, "{files:?} {name}");
            if error.is_none() {
                let path = PathBuf::from(st.path.unwrap());
                assert!(
                    std::fs::read(path.join("Film.mkv")).unwrap() == film,
                    "{files:?}"
                );
                assert!(archives(&path).is_empty(), "the volumes are gone");
            }
            shutdown(&state);
        }
    }

    /// A claim goes on where the last one stopped, also over 100,000 articles, and finds what
    /// waits again.
    #[test]
    fn claims_do_not_walk_the_job_again() {
        let server = |id, priority| UsenetServer {
            priority,
            ..server(id, 1)
        };
        let segments: String = (1..=100_000)
            .map(|n| format!(r#"<segment bytes="1000" number="{n}">{n}@t</segment>"#))
            .collect();
        let nzb = format!(
            r#"<nzb><file subject="&quot;film.mkv&quot; (1/1)"><groups><group>a</group></groups><segments>{segments}</segments></file></nzb>"#
        );
        let mut inner = Inner {
            servers: vec![server(1, 0), server(2, 10)],
            ..Inner::default()
        };
        inner
            .jobs
            .insert(1, load_job("/nowhere", nzb.as_bytes(), &[]).unwrap());
        let (first, backup) = (server(1, 0), server(2, 10));
        let start = Instant::now();
        // Both ends of the film come first.
        for want in [0, 99_999].into_iter().chain(1..99_999) {
            assert_eq!(inner.claim(&first, false), Some((1, want)));
        }
        assert_eq!(inner.claim(&first, false), None);
        let took = start.elapsed();
        // A walk over the job for every claim would be 5 * 10^9 steps here.
        assert!(took < Duration::from_secs(5), "{took:?}");
        // The backup only gets what the first server has not got; a refused one comes back.
        assert_eq!(inner.claim(&backup, false), None);
        let job = inner.jobs.get_mut(&1).unwrap();
        for (i, tried) in [(70_000, vec![1]), (5, vec![]), (40_000, vec![1])] {
            job.segs[i].state = SegState::Pending;
            job.segs[i].tried = tried;
            job.waits(i);
        }
        assert_eq!(inner.claim(&backup, false), Some((1, 40_000)));
        assert_eq!(inner.claim(&first, false), Some((1, 5)));
        assert_eq!(inner.claim(&first, false), None);
        assert_eq!(inner.claim(&backup, false), Some((1, 70_000)));
    }

    /// A watched job: the window behind the reader is as long as asked, goes with a reader
    /// that reads what is on disk, and one left behind does not pull it back.
    #[test]
    fn the_window_goes_with_the_reader_at_its_front() {
        let segments: String = (1..=1000)
            .map(|n| format!(r#"<segment bytes="1000" number="{n}">{n}@t</segment>"#))
            .collect();
        let nzb = format!(
            r#"<nzb><file subject="&quot;film.mkv&quot; (1/1)"><groups><group>a</group></groups><segments>{segments}</segments></file></nzb>"#
        );
        let mut job = load_job("/nowhere", nzb.as_bytes(), &[]).unwrap();
        job.on_demand = true;
        job.ahead = 10;
        let claims = |job: &mut Job| {
            let mut got = Vec::new();
            while let Some(i) = job.pick(true, |s| s.state == SegState::Pending) {
                job.segs[i].state = SegState::InFlight;
                got.push(i);
            }
            got
        };
        assert_eq!(claims(&mut job), [0, 999], "both ends until somebody reads");
        assert!(job.slide(0));
        assert_eq!(claims(&mut job), (1..10).collect::<Vec<_>>());
        assert!(job.slide(1));
        assert_eq!(claims(&mut job), [10]);
        assert!(job.slide(3));
        assert_eq!(claims(&mut job), [11, 12]);
        // Behind, or far ahead (the header of a later volume): nothing moves.
        for k in [0, 2, 3, 13, 500] {
            assert!(!job.slide(k), "{k}");
        }
        assert!(claims(&mut job).is_empty());
        // Another reader further on, with all before it on its way.
        assert!(job.slide(6));
        assert_eq!(claims(&mut job), [13, 14, 15]);
        // A reader waits far ahead, then seeks back.
        job.focus = Some(600);
        assert_eq!(claims(&mut job), (600..610).collect::<Vec<_>>());
        job.focus = Some(100);
        assert_eq!(claims(&mut job), (100..110).collect::<Vec<_>>());
    }

    /// ffmpeg reads picture and sound at two places of the film, a second apart: whoever asks
    /// last, both get what they wait for, and the window begins with the one behind. A reader
    /// far away begins a new one.
    #[test]
    fn two_readers_close_together_share_the_window() {
        let (_, nzb) = post("w", "Film.mkv", &data(900_000), 1_000);
        let mut job = load_job("/nowhere", &nzb, &[]).unwrap();
        job.on_demand = true;
        job.ahead = 200;
        let claims = |job: &mut Job, n: usize| -> Vec<usize> {
            let next = || {
                let i = job.pick(true, |s| s.state == SegState::Pending)?;
                job.segs[i].state = SegState::InFlight;
                Some(i)
            };
            std::iter::from_fn(next).take(n).collect()
        };
        assert_eq!(claims(&mut job, 2), [0, 899], "both ends");
        for (first, second) in [(500, 508), (708, 700)] {
            job.asked.clear();
            job.wait_for(first, true);
            job.wait_for(second, true);
            let behind = first.min(second);
            assert_eq!(job.focus, Some(behind));
            assert_eq!(claims(&mut job, 4), [first, second, behind + 1, behind + 2]);
        }
        // The window goes on with either of them, and never back.
        assert_eq!(claims(&mut job, 20).len(), 20);
        assert!(job.slide(705) && job.slide(715) && !job.slide(712));
        assert!(!job.slide(760), "nobody has asked for all before it");
        // A look at one place moves nothing; a jump does, also a short one.
        job.asked.clear();
        job.wait_for(300, false);
        assert_eq!(job.focus, Some(715));
        job.wait_for(310, true);
        assert_eq!(job.focus, Some(310));
        job.wait_for(336, true);
        assert_eq!(job.focus, Some(336), "too far apart to share");
    }

    /// With all workers of the pace at slow articles, what a film waits for goes beside them.
    #[test]
    fn what_a_film_waits_for_passes_the_pace() {
        let (_dir, state) = state();
        let engine = engine(&state);
        let (_, nzb) = post("p", "Film.mkv", &data(400_000), 1_000);
        let mut job = load_job("/nowhere", &nzb, &[]).unwrap();
        job.watch();
        job.read = Some(Instant::now());
        job.segs.iter_mut().for_each(|s| s.known = true);
        job.focus = Some(10);
        engine.lock().jobs.insert(1, job);
        let server = server(9, 50);
        engine.lock().servers = vec![server.clone()];
        let take = || {
            let mut busy = false;
            let task = engine.lock().take(&server, &mut busy);
            task.map(|t| (t.seg, busy))
        };
        let taken: Vec<_> = std::iter::from_fn(take).collect();
        let window = [10, 0, 399, 11, 12, 13, 14, 15].map(|i| (i, true));
        assert_eq!(
            taken, window,
            "the pace, and all that is awaited is on its way"
        );
        // A jump: the next articles there, no more.
        engine.lock().jobs.get_mut(&1).unwrap().wait_for(200, true);
        let taken: Vec<_> = std::iter::from_fn(take).collect();
        assert_eq!(taken, [200, 201, 202, 203].map(|i| (i, false)));
    }

    /// A request a film waits for that takes too long is made once more by an idle worker, even
    /// past the pace; the first answer counts, the other changes nothing.
    #[test]
    fn a_late_article_is_asked_for_twice() {
        let (_dir, state) = state();
        let engine = engine(&state);
        let (_, nzb) = post("t", "Film.mkv", &data(20_000), 1_000);
        let mut job = load_job("/nowhere", &nzb, &[]).unwrap();
        job.watch();
        job.read = Some(Instant::now());
        job.segs.iter_mut().for_each(|s| s.known = true);
        let total = job.segs[0].bytes;
        engine.lock().jobs.insert(1, job);
        let server = server(9, 50);
        engine.lock().servers = vec![server.clone()];
        let take = |busy: &mut bool| engine.lock().take(&server, busy);
        let back = |i: usize, by: Duration| {
            let mut inner = engine.lock();
            let s = &mut inner.jobs.get_mut(&1).unwrap().segs[i];
            s.since = s.since.and_then(|at| at.checked_sub(by));
        };
        let (mut one, mut two, mut three) = (false, false, false);
        let first = take(&mut one).unwrap();
        assert_eq!(
            (first.seg, take(&mut two).unwrap().seg),
            (0, 19),
            "both ends"
        );
        assert_eq!(take(&mut three), None, "nobody reads yet");
        // How long an article takes is not known yet: a second.
        assert!(engine.lock().nap(&server) > Duration::from_millis(900));
        back(0, Duration::from_millis(1_100));
        let again = take(&mut three).unwrap();
        assert_eq!((again, three), (first, false), "beside the pace");
        assert_eq!(take(&mut false), None, "twice is enough");
        let written = || Fetched::Written(0, 1_000, 20_000);
        let folder = tempfile::tempdir().unwrap();
        let write = |task: Task, byte: u8, dir: &Path| {
            let part = yenc::Part {
                name: "Film.mkv".into(),
                file_size: 20_000,
                begin: 1,
                data: vec![byte; 1_000],
            };
            let counts = write_part(&engine, task, 0, dir, &part).ok()?;
            let film = std::fs::read(folder.path().join("Film.mkv")).unwrap();
            Some((counts, film[0]))
        };
        assert_eq!(write(first, 2, Path::new("/dev/null/no")), None);
        assert_eq!(write(again, 1, folder.path()), Some((true, 1)));
        let late = Some((false, 1));
        assert_eq!(write(first, 2, folder.path()), late, "before it is noted");
        record(&state, &engine, &server, again, written());
        let done = |i: usize| {
            let inner = engine.lock();
            let job = &inner.jobs[&1];
            (job.segs[i].state, job.segs[i].flights, job.done)
        };
        assert_eq!(done(0), (SegState::Done, 1, total));
        assert_eq!(write(first, 2, folder.path()), late);
        record(&state, &engine, &server, first, Fetched::Late(1_000));
        assert_eq!(done(0), (SegState::Done, 0, total), "counted once");

        // One answer without the article leaves it to the other; then it is on no server.
        back(19, Duration::from_millis(1_100));
        let last = take(&mut three).unwrap();
        assert_eq!(last.seg, 19);
        record(&state, &engine, &server, last, Fetched::NotHere);
        assert_eq!(done(19).0, SegState::InFlight);
        record(&state, &engine, &server, last, Fetched::Again);
        assert_eq!(done(19).0, SegState::Failed);
        // The faster one could not write it: somebody has to ask again.
        let five = Task { seg: 5, ..first };
        engine.lock().jobs.get_mut(&1).unwrap().segs[5].flights = 2;
        record(
            &state,
            &engine,
            &server,
            five,
            Fetched::Refused("full".into()),
        );
        assert_eq!(done(5).0, SegState::InFlight);
        record(&state, &engine, &server, five, Fetched::Late(1_000));
        assert_eq!(done(5).0, SegState::Pending);

        // With what is usual known, late is three times that.
        let mut pace = Pace::new(50);
        for ms in [100, 4_000, 120] {
            assert_eq!(pace.late(), LATE_UNKNOWN);
            pace.took(Duration::from_millis(ms));
        }
        assert_eq!(pace.late(), Duration::from_millis(360));
        (0..20).for_each(|_| pace.took(Duration::from_millis(20)));
        assert_eq!(pace.late(), LATE_MIN);
    }

    /// The film's files come first and in order, whatever the NZB does: what a reader needs next
    /// lies behind what it reads, and nothing of a sample behind the end of the film. The store
    /// knows the articles by their place in the NZB, so that a restart finds them again.
    #[test]
    fn the_film_comes_first_and_in_order() {
        let names = ["b.part2.rar", "sample.mkv", "b.part3.rar", "b.part1.rar"];
        let size = |name: &str| if name.starts_with('b') { 300 } else { 200 };
        let files: Vec<_> = names.map(|n| (n.to_owned(), data(size(n)))).to_vec();
        let (_, nzb) = post_files("n", &files, 100);
        // Of the NZB's articles the first of part 1 and the last of part 2 are there.
        let mut job = load_job("/nowhere", &nzb, &[(8, None, None), (2, None, None)]).unwrap();
        let named: Vec<_> = job.files.iter().map(|f| f.nzb_name.as_str()).collect();
        assert_eq!(
            named,
            ["b.part1.rar", "b.part2.rar", "b.part3.rar", "sample.mkv"]
        );
        let done = |job: &Job| -> Vec<usize> {
            let there = |&i: &usize| job.segs[i].state == SegState::Done;
            (0..job.segs.len()).filter(there).collect()
        };
        assert_eq!(done(&job), [0, 5]);
        assert_eq!(
            job.segs.iter().map(|s| s.row).collect::<Vec<_>>(),
            [8, 9, 10, 0, 1, 2, 5, 6, 7, 3, 4]
        );
        job.watch();
        job.ahead = 5;
        job.focus = Some(4);
        let claimed: Vec<usize> = std::iter::from_fn(|| {
            let i = job.pick(true, |s| s.state == SegState::Pending)?;
            job.segs[i].state = SegState::InFlight;
            Some(i)
        })
        .collect();
        // The reader's, the heads and the end of the film, its window, the head of the rest.
        assert_eq!(claimed, [4, 3, 6, 8, 7, 9]);
    }

    /// On a modelled line (bytes per second in all and at most per connection) the pace settles
    /// at the fewest connections that fill it.
    #[test]
    fn the_pace_is_the_fewest_connections_that_fill_the_line() {
        let settled = |line: f64, each: f64, most: usize| {
            let mut pace = Pace::new(most);
            let mut now = Instant::now();
            for _ in 0..2_000 {
                let rate = line.min(each * pace.limit as f64);
                now += Duration::from_secs_f64(1.0 / rate);
                pace.landed(1_000_000, now);
                if pace.settled.is_some() {
                    return pace.limit;
                }
            }
            panic!("never settled");
        };
        // A home line, a slow one, a gigabit; then servers that limit each connection.
        assert_eq!(settled(38.0, 12.0, 50), FEWEST);
        assert_eq!(settled(6.0, 12.0, 50), FEWEST);
        assert_eq!(settled(115.0, 10.0, 50), 16);
        assert_eq!(settled(30.0, 1.0, 50), 32);
        assert_eq!(settled(100.0, 1.0, 50), 50);
        // Accounts with few connections.
        assert_eq!(settled(38.0, 1.0, 10), 10);
        assert_eq!(settled(38.0, 38.0, 2), 2);
        assert_eq!(settled(38.0, 38.0, 1), 1);
    }

    /// While somebody watches only as many workers fetch as the pace says, and the same ones go
    /// on; the others ask for the samples. With nobody there all of them fetch.
    #[test]
    fn few_workers_fetch_while_somebody_watches() {
        let (_, nzb) = post("t", "Film.mkv", &data(200_000), 1_000);
        let mut job = load_job("/nowhere", &nzb, &[]).unwrap();
        (job.on_demand, job.focus) = (true, Some(0));
        job.read = Some(Instant::now());
        job.pick_samples();
        let mut inner = Inner::default();
        inner.jobs.insert(1, job);
        let server = server(9, 50);
        let mut busy = [false; 50];
        let tasks: Vec<_> = busy
            .iter_mut()
            .filter_map(|b| inner.take(&server, b))
            .collect();
        assert_eq!(tasks.iter().filter(|t| t.ask).count(), SAMPLES);
        assert_eq!(tasks.len(), SAMPLES + PACE);
        assert_eq!(busy.iter().filter(|b| **b).count(), PACE);
        let (mut one, mut other) = (true, false);
        assert_eq!(inner.take(&server, &mut other), None);
        assert!(inner.take(&server, &mut one).is_some());
        assert_eq!(inner.take(&server, &mut other), None);
        inner.jobs.get_mut(&1).unwrap().read = None;
        assert!(inner.take(&server, &mut other).is_some() && other);
    }

    /// Names and sizes tell which files of a post hold its film: a RAR set in the order of its
    /// numbers, or the one big file. A gap, a doubled number or no such file is none.
    #[test]
    fn names_and_sizes_tell_the_film() {
        let film = |names: &[&str]| {
            let segments = |name: &str| {
                let bytes = if name.contains("small") { 10 } else { 200 };
                format!(r#"<segment bytes="{bytes}" number="1">{name}@t</segment>"#)
            };
            let files: String = names
                .iter()
                .map(|n| format!(r#"<file subject="{n} (1/1)"><groups><group>a</group></groups><segments>{}</segments></file>"#, segments(n)))
                .collect();
            film_files(
                &nzb::parse(format!("<nzb>{files}</nzb>").as_bytes())
                    .unwrap()
                    .files,
            )
        };
        let set = ["F.part2.rar", "f-small.nfo", "F.part3.rar", "F.part1.rar"];
        assert_eq!(film(&set), [3, 0, 2]);
        let old = ["f.r00", "f.rar", "f.r01", "f.vol0+1.par2", "small.rar"];
        assert_eq!(film(&old), [1, 0, 2]);
        assert!(film(&["f.part1.rar", "f.part3.rar"]).is_empty());
        assert!(film(&["f.part1.rar", "f.part01.rar"]).is_empty());
        assert_eq!(
            film(&["small.mkv", "f.par2", "f.mkv", "f.vol0+9.par2"]),
            [2]
        );
        assert_eq!(film(&["small.nfo", "a1b2c3"]), [1]);
        assert_eq!(
            film(&["x.7z.002", "x.7z.003", "f.nfo", "x.7z.001"]),
            [3, 0, 1]
        );
        assert_eq!(telling("x.7z.001", 150).len(), 150);
        assert_eq!(telling("x.rar", 150), [0, 1, 128, 149]);
        assert!(film(&["a.rar", "b.mkv", "c.mkv"]).is_empty());
        assert!(film(&["a1b2c3", "d4e5f6"]).is_empty());
        assert_eq!(numbered("x.s07"), Some(("x".into(), 108)));
        assert_eq!(numbered("x.part0.rar"), Some(("x.part0".into(), 0)));
        assert_eq!(numbered("x.mkv"), None);
    }

    /// The heads that tell where the film lies come first, those of the other volumes only
    /// after the window of the reader; a head somebody waits for by itself brings nothing along.
    #[test]
    fn a_numbered_set_starts_from_a_few_heads() {
        let files: Vec<_> = (1..=200)
            .map(|n| (format!("Film.part{n:03}.rar"), data(300)))
            .collect();
        let (_, nzb) = post_files("n", &files, 100);
        let mut job = load_job("/nowhere", &nzb, &[]).unwrap();
        job.on_demand = true;
        job.ahead = 5;
        let claims = |job: &mut Job, n: usize| -> Vec<usize> {
            std::iter::from_fn(|| {
                let i = job.pick(true, |s| s.state == SegState::Pending)?;
                job.segs[i].state = SegState::InFlight;
                Some(i)
            })
            .take(n)
            .collect()
        };
        // Three articles per volume; the last one of all has the index of the film.
        assert_eq!(claims(&mut job, 5), [0, 3, 3 * 128, 3 * 199, 599]);
        job.focus = Some(1);
        assert_eq!(claims(&mut job, 6), [1, 2, 4, 5, 6, 9]);
        job.focus = Some(301);
        job.asked = vec![(300, false)];
        assert_eq!(claims(&mut job, 6), [300, 301, 302, 303, 304, 305]);
        // A head whose connection broke comes back to its place.
        job.segs[3].state = SegState::Pending;
        job.waits(3);
        assert_eq!(claims(&mut job, 2), [3, 12]);
        // Of the heads also 6, 9 and 303 went with the windows: 9 are gone.
        assert_eq!(claims(&mut job, 1_000).len(), 200 - 9);
    }

    /// D108: an on-demand job asks early for articles spread over the release and gives up
    /// when too many of them are on no server, long before it would have noticed otherwise.
    #[test]
    fn an_on_demand_job_whose_samples_are_missing_ends_early() {
        let files = vec![("film.mkv".to_owned(), data(400_000))];
        let (mut articles, nzb) = post_files("m", &files, 1_000);
        let total = articles.len();
        // Every third article past the head is gone.
        let mut n = 0;
        articles.retain(|_| {
            n += 1;
            n == 1 || n % 3 != 0
        });
        let (port, log) =
            crate::nntp::testing::serve_with("u", "p", articles, Duration::from_millis(5));
        let (_dir, state) = state();
        add_server(&state, "Haupt", port, 0, 1);
        let downloads = tempfile::tempdir().unwrap();
        let id = add_watched(&state, &client(downloads.path()), "Film", &nzb).unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(
            (st.state, st.error.as_deref()),
            (
                ItemState::Failed,
                Some("too many articles are on none of the news servers")
            )
        );
        let asked = log.lock().unwrap().len();
        assert!(asked < total / 4, "{asked} of {total} articles asked for");
        shutdown(&state);
    }

    /// CRC-32 (IEEE, as RAR and zip write it).
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    /// A single-volume RAR4 archive with one stored member, as a post without a compressor
    /// would carry it: header CRC-16 is the low half of the header's CRC-32 from HEAD_TYPE on.
    fn rar4(name: &str, data: &[u8]) -> Vec<u8> {
        fn header(kind: u8, flags: u16, body: &[u8]) -> Vec<u8> {
            let size = 7 + body.len();
            let mut head = vec![0u8, 0, kind];
            head.extend_from_slice(&flags.to_le_bytes());
            head.extend_from_slice(&(size as u16).to_le_bytes());
            head.extend_from_slice(body);
            let crc = (crc32(&head[2..]) & 0xFFFF) as u16;
            head[..2].copy_from_slice(&crc.to_le_bytes());
            head
        }
        let mut out = b"Rar!\x1a\x07\x00".to_vec();
        out.extend(header(0x73, 0, &[0u8; 6]));
        let mut file = Vec::new();
        file.extend_from_slice(&(data.len() as u32).to_le_bytes()); // packed size
        file.extend_from_slice(&(data.len() as u32).to_le_bytes()); // unpacked size
        file.push(3); // host OS: Unix
        file.extend_from_slice(&crc32(data).to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes()); // DOS time
        file.push(29); // unpack version
        file.push(0x30); // method: store
        file.extend_from_slice(&(name.len() as u16).to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes()); // attributes
        file.extend_from_slice(name.as_bytes());
        out.extend(header(0x74, 0x8000, &file));
        out.extend_from_slice(data);
        out.extend(header(0x7b, 0, &[]));
        out
    }

    /// The extraction helper next to the test binary: a plain `cargo test` builds it with the
    /// other targets, a `--lib`-only run does not.
    fn unrar_helper() -> Option<PathBuf> {
        // The binary lands in the profile folder, some levels above the test executable.
        std::env::current_exe()
            .ok()?
            .ancestors()
            .skip(1)
            .map(|dir| dir.join(crate::unrar::HELPER))
            .find(|path| path.is_file())
    }

    /// #92: an obfuscated post names its volume `a1b2c3` and the video inside `d4e5f6.mkv`;
    /// the signature finds the volume, the engine extracts it and the import finds the video
    /// through the release name.
    #[test]
    fn obfuscated_rar_download_is_extracted() {
        let Some(helper) = unrar_helper() else {
            eprintln!("{} not built, skipping", crate::unrar::HELPER);
            return;
        };
        let video = data(2_000);
        let archive = rar4("d4e5f6.mkv", &video);
        let (articles, nzb) = post("o", "a1b2c3", &archive, 700);
        let port = crate::nntp::testing::serve_with("u", "p", articles, Duration::ZERO).0;
        let (_dir, state) = state();
        let state = state.with_unrar(helper);
        add_server(&state, "Haupt", port, 0, 2);
        let downloads = tempfile::tempdir().unwrap();
        let name = "Dexter.Resurrection.2025.S02E06.German.DL.1080p.WEB.h264-OBF";
        let id = add(&state, &client(downloads.path()), name, &nzb).unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        let path = PathBuf::from(st.path.unwrap());
        assert_eq!(std::fs::read(path.join("d4e5f6.mkv")).unwrap(), video);
        assert!(!path.join("a1b2c3").exists(), "the volume is gone");
        assert_eq!(
            crate::import::pick_files(&path, crate::library::LibraryKind::Series, name).unwrap(),
            vec![(path.join("d4e5f6.mkv"), Some((2, 6)))]
        );
        shutdown(&state);
    }

    /// #92 with a PAR2 set: the set restores the real volume name before the repair, the
    /// repair keeps working and the volume is extracted.
    #[test]
    fn obfuscated_rar_with_par2_is_restored_and_extracted() {
        let Some(helper) = unrar_helper() else {
            eprintln!("{} not built, skipping", crate::unrar::HELPER);
            return;
        };
        // Large enough for three recovery volumes.
        let video = data(100_000);
        let files = with_par2("x.part01.rar", &rar4("d4e5f6.mkv", &video));
        let posted: Vec<(String, Vec<u8>)> = files
            .into_iter()
            .map(|(name, bytes)| match name.as_str() {
                "x.part01.rar" => ("a1b2c3".to_owned(), bytes),
                _ => (name, bytes),
            })
            .collect();
        let (articles, nzb) = post_files("p", &posted, 5_000);
        let port = crate::nntp::testing::serve_with("u", "p", articles, Duration::ZERO).0;
        let (_dir, state) = state();
        let state = state.with_unrar(helper);
        add_server(&state, "Haupt", port, 0, 2);
        let downloads = tempfile::tempdir().unwrap();
        let id = add(
            &state,
            &client(downloads.path()),
            "Dexter.Resurrection.2025.S02E06.German.DL.1080p.WEB.h264-OBF",
            &nzb,
        )
        .unwrap();
        let st = wait_final(&state, &id);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        let path = PathBuf::from(st.path.unwrap());
        assert_eq!(std::fs::read(path.join("d4e5f6.mkv")).unwrap(), video);
        let left: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["d4e5f6.mkv"], "volume and PAR2 files removed");
        shutdown(&state);
    }

    /// #12: the whole post is obfuscated, the PAR2 set too: the set is still found by its
    /// signature, restores the video's name and is removed.
    #[test]
    fn doubly_obfuscated_post_gets_its_names_back() {
        let original = data(150_000);
        let files = with_par2("Film.mkv", &original);
        let posted: Vec<(String, Vec<u8>)> = files
            .into_iter()
            .enumerate()
            .map(|(i, (_, bytes))| (format!("{i:02}c0ffee{i:02}"), bytes))
            .collect();
        let (st, path, _, _keep) = run(&posted, &[]);
        assert_eq!(st.state, ItemState::Completed, "{st:?}");
        assert!(std::fs::read(path.join("Film.mkv")).unwrap() == original);
        let left: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["Film.mkv"], "PAR2 files found and removed");
    }

    /// #12 without a PAR2 set: a video without an extension gets the one its bytes say; other
    /// files and taken names stay as they are.
    /// Archives in a folder, and archives that hold archives: the film comes out in the end, one
    /// that is there already is not looked for in smaller ones, and a loop ends.
    #[test]
    fn archives_in_archives_are_unpacked() {
        let film = data(3_000);
        let set = |name: &str, data: &[u8]| crate::sevenz::testing::parts(&[(name, data)], 400);
        let run = |setup: &dyn Fn(&Path), out: &dyn Fn(&Path, &[PathBuf])| {
            let dir = tempfile::tempdir().unwrap();
            setup(dir.path());
            let mut seen = Vec::new();
            unpack(dir.path(), |at, volumes| {
                let place = at.strip_prefix(dir.path()).unwrap();
                seen.push((place.to_string_lossy().into_owned(), volumes.len()));
                out(at, volumes);
                Ok(())
            })
            .unwrap();
            let left = crate::library::walk(dir.path(), &["mkv", "001", "7z", "rar"]).unwrap();
            (seen, left.len())
        };
        let write = |dir: &Path, name: &str, parts: &[Vec<u8>]| {
            std::fs::create_dir_all(dir).unwrap();
            for (i, part) in parts.iter().enumerate() {
                std::fs::write(dir.join(format!("{name}.7z.{:03}", i + 1)), part).unwrap();
            }
        };
        let whole = set("film.mkv", &film);
        // The outer archive gives a folder with a sample, the volumes and small subtitles.
        let (seen, left) = run(&|dir| write(dir, "outer", &whole), &|at, volumes| {
            if volumes[0].ends_with("outer.7z.001") {
                write(&at.join("Release"), "inner", &whole);
                write(&at.join("Release/Subs"), "subs", &set("a.sub", &data(100)));
                std::fs::write(at.join("Release/sample.mkv"), data(500)).unwrap();
            } else {
                std::fs::write(at.join("film.mkv"), &film).unwrap();
            }
        });
        assert_eq!(
            seen,
            [("".into(), whole.len()), ("Release".into(), whole.len())]
        );
        assert_eq!(left, 3, "film, sample and the subtitles as they are");
        // An archive that holds itself.
        let (seen, _) = run(&|dir| write(dir, "a", &whole), &|at, _| {
            write(&at.join("again"), "a", &whole);
        });
        assert_eq!(seen.len(), NESTED);
        // Without archives nothing happens; whole ones and RAR sets count each for itself.
        assert!(run(&|_| {}, &|_, _| {}).0.is_empty());
        let one = crate::sevenz::testing::parts(&[("a", &film)], usize::MAX).remove(0);
        let both = |dir: &Path| {
            std::fs::write(dir.join("hash1"), &one).unwrap();
            std::fs::write(dir.join("b.7z"), &one).unwrap();
            std::fs::write(dir.join("x.rar"), rar4("x.mkv", &film)).unwrap();
        };
        assert_eq!(run(&both, &|_, _| {}).0.len(), 3);
    }

    #[test]
    fn unnamed_files_are_named_by_their_content() {
        let dir = tempfile::tempdir().unwrap();
        let mut mkv = vec![0x1a, 0x45, 0xdf, 0xa3];
        mkv.extend_from_slice(b"matroska");
        let mut mp4 = b"\0\0\0\x18ftypisom".to_vec();
        mp4.extend_from_slice(&[0; 8]);
        for (name, bytes) in [
            ("a1b2c3", mkv.as_slice()),
            ("d4e5f6", mp4.as_slice()),
            ("g7h8i9", b"PAR2\0PKT and more".as_slice()),
            ("j0k1l2", b"something else".as_slice()),
            ("m3n4o5", mkv.as_slice()),
            ("m3n4o5.mkv", b"taken".as_slice()),
            // Named like the release.
            ("Film.2020.1080p.H264-GRP", mkv.as_slice()),
            ("Film.2020.x265", mkv.as_slice()),
            ("Film.de.srt", mkv.as_slice()),
        ] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        name_by_content(dir.path(), &["mkv", "mp4", "avi"]);
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "Film.2020.1080p.H264-GRP.mkv",
                "Film.2020.x265.mkv",
                "Film.de.srt",
                "a1b2c3.mkv",
                "d4e5f6.mp4",
                "g7h8i9",
                "j0k1l2",
                "m3n4o5",
                "m3n4o5.mkv"
            ]
        );
        assert_eq!(sniff(b"RIFF\0\0\0\0AVI LIST"), Some("avi"));
    }

    /// Signature and ordering of volumes whose names say nothing (#92).
    #[test]
    fn rar_volumes_are_found_by_signature() {
        let dir = tempfile::tempdir().unwrap();
        let mut rar5 = b"Rar!\x1a\x07\x01\x00".to_vec();
        rar5.extend_from_slice(b"not a real header");
        for (name, bytes) in [
            ("q7w8e9", rar5.as_slice()),
            ("a1b2c3", rar4("x.mkv", b"x").as_slice()),
            ("notes.nfo", b"no rar here".as_slice()),
            ("film.mkv", b"video bytes".as_slice()),
        ] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        let names: Vec<String> = rar_volumes(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a1b2c3", "q7w8e9"]);
        let (first, second) = (dir.path().join("a1b2c3"), dir.path().join("q7w8e9"));
        let is_rar = |path: &Path| starts_with(path, rar_layout::is_rar);
        assert!(is_rar(&first) && is_rar(&second));
        assert!(!is_rar(&dir.path().join("notes.nfo")));
        assert!(!is_rar(&dir.path().join("film.mkv")));
        assert!(rar_name("x.PART02.RAR") && rar_name("x.r10") && !rar_name("a1b2c3"));
    }

    /// The PAR2 set keeps the real name of an obfuscated data file (#92).
    #[test]
    fn par2_restores_an_obfuscated_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.part01.rar");
        std::fs::write(&file, data(20_000)).unwrap();
        let mut options = par2_rs::Par2CreatorOptions::with_output(
            dir.path().join("x.par2"),
            Some(dir.path().to_path_buf()),
            vec![file.clone()],
        );
        options.block_sizing = par2_rs::BlockSizing::Bytes(4096);
        options.recovery_amount = par2_rs::RecoveryAmount::Percent(10);
        let creator = par2_rs::Par2Creator::new(options);
        creator.create(&creator.plan().unwrap()).unwrap();
        std::fs::rename(&file, dir.path().join("a1b2c3")).unwrap();
        restore_names(dir.path());
        assert!(file.exists(), "the real name is back");
        assert!(!dir.path().join("a1b2c3").exists());
        // Without a PAR2 set nothing is renamed, and a missing folder is no error.
        let bare = tempfile::tempdir().unwrap();
        std::fs::write(bare.path().join("d4e5f6"), b"no set").unwrap();
        restore_names(bare.path());
        assert!(bare.path().join("d4e5f6").exists());
    }

    #[test]
    fn repair_volume_choice() {
        assert_eq!(volume_blocks("x.vol067+67.par2"), Some(67));
        assert_eq!(volume_blocks("X.VOL00+01.PAR2"), Some(1));
        assert_eq!(volume_blocks("x.par2"), None);
        let dir = tempfile::tempdir().unwrap();
        for n in [
            "a.r01",
            "a.rar",
            "a.r00",
            "b.part10.rar",
            "b.part2.rar",
            "b.part1.rar",
            "a.nfo",
        ] {
            std::fs::write(dir.path().join(n), b"").unwrap();
        }
        let order: Vec<String> = rar_volumes(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            order,
            [
                "a.rar",
                "b.part1.rar",
                "b.part2.rar",
                "b.part10.rar",
                "a.r00",
                "a.r01"
            ]
        );
    }

    #[test]
    fn names_stay_inside_the_folder() {
        assert_eq!(safe_name("../../etc/passwd", 3), "_.._etc_passwd");
        assert_eq!(safe_name("..", 2), "file2");
        let long = safe_name(&"雪".repeat(200), 0);
        assert_eq!((long.len(), long.chars().count()), (240, 80));
        // Names that worked stay as they are: a restart finds the files of running jobs by them.
        assert_eq!(safe_name(&"a".repeat(300), 0), "a".repeat(200));
        assert_eq!(safe_name(&"é".repeat(125), 0), "é".repeat(125));
        assert_eq!(safe_name(" a\nb.mkv ", 0), "a_b.mkv");
    }
}
