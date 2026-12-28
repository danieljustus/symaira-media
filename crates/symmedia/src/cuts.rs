//! Segments on their way to a player: cut once for everybody who asks, handed out while ffmpeg
//! still writes them, and cut ahead of the player.
//!
//! What a segment costs is the disk. At 30 Mbit/s one took 0.6 to 1.2 s from a USB disk on an Intel
//! Mac mini, and 0.1 s when its bytes were still in memory (2026-12-27). So the first cut begins
//! when somebody presses Play, at the place the player will ask for, and the next ones follow while
//! the player still takes the one before. Whoever waits for a cut holds a [`Reader`]; when the last
//! one goes away, as after a seek, ffmpeg is killed and the disk is free for what is wanted now
//! (issue #46).

use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use symmedia_domain::playback::Segment;
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;

/// Segments cut ahead of the one a player takes: at least 18 s of film.
const AHEAD: usize = 6;
/// Together they stay below this, except that the next one always follows. A UHD disc's segments
/// have 30 MB.
const AHEAD_BYTES: u64 = 64 << 20;
/// A player that asked for nothing this long is paused or gone; what was cut for it goes.
pub(crate) const IDLE: Duration = Duration::from_secs(120);

/// One segment, as far as ffmpeg has written it.
#[derive(Default)]
pub(crate) struct Cut {
    grown: Mutex<Grown>,
    changed: Notify,
    cancel: AtomicBool,
}

#[derive(Default)]
struct Grown {
    init: Option<Bytes>,
    parts: Vec<Bytes>,
    end: Option<Result<(), String>>,
    readers: usize,
}

impl Cut {
    fn grown(&self) -> MutexGuard<'_, Grown> {
        self.grown.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One more who waits for it; `None` when it failed or was given up.
    fn read(self: &Arc<Self>) -> Option<Reader> {
        let mut grown = self.grown();
        if self.cancel.load(Ordering::Relaxed) || matches!(grown.end, Some(Err(_))) {
            return None;
        }
        grown.readers += 1;
        Some(Reader {
            cut: self.clone(),
            next: 0,
        })
    }

    /// Turns true when nobody waits for it any more.
    pub(crate) fn cancel(&self) -> &AtomicBool {
        &self.cancel
    }

    /// Nothing has been handed on yet.
    pub(crate) fn untouched(&self) -> bool {
        self.grown().parts.is_empty()
    }

    pub(crate) fn begin(&self, init: Vec<u8>) {
        self.grown().init = Some(init.into());
        self.changed.notify_waiters();
    }

    pub(crate) fn grow(&self, part: Vec<u8>) {
        self.grown().parts.push(part.into());
        self.changed.notify_waiters();
    }

    pub(crate) fn finish(&self, result: Result<(), String>) {
        self.grown().end = Some(result);
        self.changed.notify_waiters();
    }
}

/// Somebody who waits for a cut.
pub(crate) struct Reader {
    cut: Arc<Cut>,
    next: usize,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut grown = self.cut.grown();
        grown.readers -= 1;
        if grown.readers == 0 && grown.end.is_none() {
            self.cut.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Reader {
    async fn wait<T>(&self, look: impl Fn(&Grown) -> Option<T>) -> T {
        loop {
            let changed = self.cut.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let found = look(&self.cut.grown());
            if let Some(found) = found {
                return found;
            }
            changed.await;
        }
    }

    /// The init segment, which ffmpeg writes with the first pictures. `None` when the segment has
    /// nothing of the film's sound: it cannot describe it.
    pub(crate) async fn init(&self) -> Result<Option<Bytes>, String> {
        self.wait(|g| match (&g.init, &g.end) {
            (Some(init), _) => Some(Ok(Some(init.clone()))),
            (None, Some(end)) => Some(end.clone().map(|()| None)),
            (None, None) => None,
        })
        .await
    }

    /// Waits for the first pictures. From then on it is a segment, before that it can fail.
    pub(crate) async fn ready(&self) -> Result<(), String> {
        self.wait(|g| match &g.end {
            _ if !g.parts.is_empty() => Some(Ok(())),
            Some(Ok(())) => Some(Err("empty segment".into())),
            end => end.clone(),
        })
        .await
    }

    pub(crate) async fn whole(&self) -> Result<(), String> {
        self.wait(|g| g.end.clone()).await
    }

    /// Bytes of the segment, known when all of it is there.
    pub(crate) fn size(&self) -> Option<usize> {
        let grown = self.cut.grown();
        let done = matches!(grown.end, Some(Ok(())));
        done.then(|| grown.parts.iter().map(Bytes::len).sum())
    }

    /// The next part, `None` after the last one.
    async fn part(&mut self) -> Result<Option<Bytes>, String> {
        let next = self.next;
        let part = self
            .wait(|g| match (g.parts.get(next), &g.end) {
                (Some(part), _) => Some(Ok(Some(part.clone()))),
                (None, Some(end)) => Some(end.clone().map(|()| None)),
                (None, None) => None,
            })
            .await?;
        self.next += 1;
        Ok(part)
    }

    /// The segment as a response body, each part as soon as it is there. Ends with the player.
    pub(crate) fn body(mut self) -> mpsc::Receiver<std::io::Result<Bytes>> {
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            loop {
                let part = tokio::select! {
                    part = self.part() => part,
                    () = tx.closed() => return,
                };
                let (item, last) = match part {
                    Ok(Some(part)) => (Ok(part), false),
                    Ok(None) => return,
                    Err(e) => (Err(std::io::Error::other(e)), true),
                };
                if tx.send(item).await.is_err() || last {
                    return;
                }
            }
        });
        rx
    }
}

/// The cuts of every running playback.
#[derive(Default)]
pub(crate) struct Cuts {
    plays: Mutex<HashMap<i64, Play>>,
}

struct Play {
    /// When the player last asked for something.
    seen: Instant,
    /// Position in seconds where it starts.
    start: f64,
    lane: Arc<LaneQueue>,
    cuts: BTreeMap<usize, Arc<Cut>>,
    ahead: Option<AbortHandle>,
}

impl Default for Play {
    fn default() -> Self {
        Self {
            seen: Instant::now(),
            start: 0.0,
            lane: Arc::default(),
            cuts: BTreeMap::new(),
            ahead: None,
        }
    }
}

impl Drop for Play {
    fn drop(&mut self) {
        if let Some(ahead) = self.ahead.take() {
            ahead.abort();
        }
    }
}

impl Cuts {
    fn plays(&self) -> MutexGuard<'_, HashMap<i64, Play>> {
        self.plays.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A playback starts at this position.
    pub(crate) fn begin(&self, play: i64, start: f64) {
        self.plays().entry(play).or_default().start = start;
    }

    /// Where it started; 0 after a restart of the server.
    pub(crate) fn start(&self, play: i64) -> f64 {
        self.plays().get(&play).map_or(0.0, |p| p.start)
    }

    /// Something is being cut right now: whatever can wait shall leave the disk alone.
    pub(crate) fn busy(&self) -> bool {
        let plays = self.plays();
        let mut cuts = plays.values().flat_map(|play| play.cuts.values());
        cuts.any(|cut| cut.grown().end.is_none())
    }

    /// The playback is over.
    pub(crate) fn forget(&self, play: i64) {
        self.plays().remove(&play);
    }

    /// The cut of a segment. `work` begins it when it is not there yet.
    pub(crate) fn reader(
        &self,
        play: i64,
        index: usize,
        work: impl FnOnce(Arc<Cut>, Arc<LaneQueue>),
    ) -> Reader {
        let mut plays = self.plays();
        let play = plays.entry(play).or_default();
        if let Some(reader) = play.cuts.get(&index).and_then(Cut::read) {
            return reader;
        }
        let cut = Arc::new(Cut::default());
        cut.grown().readers = 1;
        play.cuts.insert(index, cut.clone());
        work(cut.clone(), play.lane.clone());
        Reader { cut, next: 0 }
    }

    /// The player is at the first segment of `window`: `work` cuts the ones after it, with readers
    /// of those already in work, and replaces whatever was cut ahead for another place.
    pub(crate) fn ahead(
        &self,
        play: i64,
        window: RangeInclusive<usize>,
        work: impl FnOnce(BTreeMap<usize, Reader>) -> AbortHandle,
    ) {
        let mut plays = self.plays();
        let play = plays.entry(play).or_default();
        play.seen = Instant::now();
        let running = play.cuts.range(window.clone());
        let held = running.filter_map(|(i, cut)| Some((*i, cut.read()?)));
        let task = work(held.collect());
        if let Some(before) = play.ahead.replace(task) {
            before.abort();
        }
        // The segment before stays: players ask for it again when they were interrupted.
        let from = window.start().saturating_sub(1);
        play.cuts
            .retain(|i, cut| (from..=*window.end()).contains(i) || cut.grown().readers > 0);
    }

    /// Lets go of what was cut for players that have not asked for anything for [`IDLE`].
    pub(crate) fn sweep(&self) {
        self.plays().retain(|_, play| play.seen.elapsed() < IDLE);
    }
}

/// The last segment to cut ahead while the player takes `index`.
pub(crate) fn ahead_to(segments: &[Segment], index: usize) -> usize {
    let mut bytes = 0;
    let after = segments.iter().enumerate().skip(index + 1).take(AHEAD);
    after
        .take_while(|(i, segment)| {
            bytes += segment.bytes.unwrap_or(0);
            *i == index + 1 || bytes <= AHEAD_BYTES
        })
        .last()
        .map_or(index, |(i, _)| i)
}

/// One playback's cuts in order: a few at a time, the lowest waiting segment first.
///
/// AVPlayer asks for several segments at once. Three 4K HDR transcodes side by side took 11 to 12 s
/// each, longer than the segments last, and AVPlayer gave up on them (-12889); one after another
/// each takes about 3 s (M3 phase 4). Copies wait for the disk, where the second one is for a seek
/// that must not wait for a cut ahead.
#[derive(Default)]
pub(crate) struct LaneQueue {
    state: Mutex<LaneState>,
    changed: Notify,
}

#[derive(Default)]
struct LaneState {
    busy: usize,
    /// Indices of the cuts waiting for their turn.
    waiting: Vec<usize>,
}

/// A cut's place in the queue; dropping it gives the place up.
struct LaneWaiter<'a> {
    lane: &'a LaneQueue,
    index: Option<usize>,
}

/// The right to cut; the next waiting cut goes on when it is dropped.
pub(crate) struct LaneTurn<'a>(&'a LaneQueue);

impl LaneQueue {
    fn state(&self) -> MutexGuard<'_, LaneState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) async fn turn(&self, index: usize, at_once: usize) -> LaneTurn<'_> {
        self.state().waiting.push(index);
        let mut waiter = LaneWaiter {
            lane: self,
            index: Some(index),
        };
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.state();
                if state.busy < at_once && state.waiting.iter().min() == Some(&index) {
                    state.busy += 1;
                    if let Some(at) = state.waiting.iter().position(|i| *i == index) {
                        state.waiting.swap_remove(at);
                    }
                    waiter.index = None;
                    drop(state);
                    // With room for more than one the next in line may go too.
                    self.changed.notify_waiters();
                    return LaneTurn(self);
                }
            }
            changed.await;
        }
    }
}

impl Drop for LaneWaiter<'_> {
    fn drop(&mut self) {
        if let Some(index) = self.index {
            let mut state = self.lane.state();
            if let Some(at) = state.waiting.iter().position(|i| *i == index) {
                state.waiting.swap_remove(at);
            }
            drop(state);
            self.lane.changed.notify_waiters();
        }
    }
}

impl Drop for LaneTurn<'_> {
    fn drop(&mut self) {
        self.0.state().busy -= 1;
        self.0.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cancelled(cut: &Cut) -> bool {
        cut.cancel().load(Ordering::Relaxed)
    }

    /// The player gets each part when it is there, and a second one who asks shares the cut.
    #[tokio::test]
    async fn a_segment_is_read_while_it_grows() {
        let cuts = Cuts::default();
        let mut made = Vec::new();
        assert!(!cuts.busy());
        let first = cuts.reader(1, 4, |cut, _| made.push(cut));
        assert!(cuts.busy());
        let second = cuts.reader(1, 4, |_, _| unreachable!("shared"));
        let cut = made.pop().unwrap();
        let writer = tokio::spawn({
            let cut = cut.clone();
            async move {
                for step in 0..4u8 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    match step {
                        0 => cut.begin(vec![9]),
                        1 | 2 => cut.grow(vec![step; 2]),
                        _ => cut.finish(Ok(())),
                    }
                }
            }
        });
        assert_eq!(first.init().await.unwrap().unwrap(), [9][..]);
        first.ready().await.unwrap();
        assert_eq!(first.size(), None, "still growing");
        let mut body = first.body();
        let mut got = Vec::new();
        while let Some(part) = body.recv().await {
            got.extend_from_slice(&part.unwrap());
        }
        assert_eq!(got, [1, 1, 2, 2]);
        second.whole().await.unwrap();
        assert!(!cuts.busy());
        assert_eq!(second.size(), Some(4));
        writer.await.unwrap();
        // Whoever comes later finds it whole; another playback cuts its own.
        assert_eq!(cuts.reader(1, 4, |_, _| unreachable!()).size(), Some(4));
        cuts.reader(2, 4, |cut, _| made.push(cut));
        assert_eq!(made.len(), 1);
    }

    #[tokio::test]
    async fn ffmpeg_stops_when_the_last_reader_leaves_and_the_next_one_begins_anew() {
        let cuts = Cuts::default();
        let mut made = Vec::new();
        let a = cuts.reader(1, 0, |cut, _| made.push(cut));
        let b = cuts.reader(1, 0, |_, _| unreachable!());
        drop(a);
        assert!(!cancelled(&made[0]), "one still waits");
        drop(b);
        assert!(cancelled(&made[0]));
        let again = cuts.reader(1, 0, |cut, _| made.push(cut));
        assert_eq!(made.len(), 2);
        // A failed cut is not kept either, and says so to everybody who waits.
        made[1].finish(Err("broken".into()));
        assert_eq!(again.init().await.unwrap_err(), "broken");
        assert_eq!(again.ready().await.unwrap_err(), "broken");
        let _third = cuts.reader(1, 0, |cut, _| made.push(cut));
        assert_eq!(made.len(), 3);
        // A finished one stays when its readers go.
        let done = cuts.reader(1, 1, |cut, _| made.push(cut));
        made[3].grow(vec![1]);
        made[3].finish(Ok(()));
        assert_eq!(done.init().await, Ok(None));
        drop(done);
        assert!(!cancelled(&made[3]));
        cuts.reader(1, 1, |_, _| unreachable!());
    }

    /// The player moves on by one segment: what is being cut for it goes on. It jumps: the old
    /// place is given up at once.
    #[tokio::test]
    async fn cutting_ahead_follows_the_player() {
        let cuts = Cuts::default();
        let made = Mutex::new(Vec::new());
        let cut = |i: usize| cuts.reader(1, i, |cut, _| made.lock().unwrap().push((i, cut)));
        let hold = |readers: BTreeMap<usize, Reader>| {
            tokio::spawn(async move {
                let _readers = readers;
                std::future::pending::<()>().await;
            })
            .abort_handle()
        };
        let (two, three) = (cut(2), cut(3));
        cuts.ahead(1, 1..=4, hold);
        drop((two, three));
        cuts.ahead(1, 2..=5, hold);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let state = |i: usize| {
            let made = made.lock().unwrap();
            cancelled(&made.iter().find(|(n, _)| *n == i).unwrap().1)
        };
        assert!(!state(2) && !state(3), "still in the window");
        cuts.ahead(1, 90..=93, hold);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(state(2) && state(3), "after a jump");
        // The end of the playback stops the rest.
        let far = cut(91);
        cuts.ahead(1, 90..=93, hold);
        drop(far);
        assert!(!state(91));
        cuts.forget(1);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(state(91));
    }

    #[test]
    fn large_segments_are_cut_less_far_ahead() {
        let film = |mb: u64| {
            let segment = Segment {
                start: 0.0,
                duration: 3.0,
                pos: 0,
                bytes: Some(mb << 20),
            };
            vec![segment; 10]
        };
        assert_eq!(ahead_to(&film(4), 2), 8);
        assert_eq!(ahead_to(&film(30), 2), 4);
        assert_eq!(ahead_to(&film(90), 2), 3, "the next one always");
        assert_eq!(ahead_to(&film(4), 8), 9);
        assert_eq!(ahead_to(&film(4), 9), 9);
    }

    #[tokio::test]
    async fn lane_serves_the_earliest_segment_first_and_forgets_dropped_requests() {
        let lane = Arc::new(LaneQueue::default());
        let order = Arc::new(Mutex::new(Vec::new()));
        let first = lane.turn(5, 1).await;
        let mut tasks = Vec::new();
        // A prefetch that AVPlayer cancels, then the seek target and the segment after it, in
        // the order AVPlayer asked for them.
        let cancelled = {
            let lane = lane.clone();
            tokio::spawn(async move {
                let _turn = lane.turn(1, 1).await;
                unreachable!("a dropped request never gets its turn");
            })
        };
        for index in [9, 8] {
            let (lane, order) = (lane.clone(), order.clone());
            tasks.push(tokio::spawn(async move {
                let _turn = lane.turn(index, 1).await;
                order.lock().unwrap().push(index);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancelled.abort();
        let _ = cancelled.await;
        drop(first);
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![8, 9]);
        assert!(lane.state().waiting.is_empty() && lane.state().busy == 0);
        // Two at once, a third waits.
        let _two = (lane.turn(1, 2).await, lane.turn(2, 2).await);
        let third = tokio::time::timeout(Duration::from_millis(20), lane.turn(3, 2)).await;
        assert!(third.is_err());
    }
}
