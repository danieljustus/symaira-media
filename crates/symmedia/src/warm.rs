//! Reads the place somebody is about to start a film at into memory while they still look at its
//! page. The first segment then does not wait for the disk: cutting one took 0.1 s from memory and
//! 0.7 to 1.2 s from a USB disk (2026-12-27).

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use symmedia_domain::permissions::PermissionSet;
use symmedia_domain::playback::{SeekPoint, plan_segments};

use crate::keyframes;
use crate::playback::segment_at;
use crate::server::AppState;

/// Segments read: about 12 s of film. One is not enough for a player that starts in the dark: of a
/// black beginning it takes the next one too.
const SEGMENTS: usize = 4;
/// Read at most: 6 s of a UHD disc, a second of a USB disk.
const MOST: u64 = 64 << 20;
/// ffmpeg looks at the beginning of a file each time it opens it.
const HEAD: u64 = 2 << 20;
/// The memory keeps it for a while, and pages are loaded again and again.
const AGAIN: Duration = Duration::from_secs(600);

/// One film at a time; who opens many pages in a row only gets some of them read.
static READING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static RECENT: Mutex<Option<HashMap<i64, Instant>>> = Mutex::new(None);

/// Whether a file was not read lately; it counts as read from now on.
fn due(file: i64) -> bool {
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let recent = recent.get_or_insert_default();
    recent.retain(|_, at| at.elapsed() < AGAIN);
    if recent.contains_key(&file) {
        return false;
    }
    recent.insert(file, Instant::now());
    true
}

/// The caller will probably play this file from `position` seconds on.
pub(crate) fn up(state: &AppState, rights: &PermissionSet, file: i64, position: f64) {
    let Ok(turn) = READING.try_acquire() else {
        return;
    };
    let Ok(Ok(Some(file))) = state.with_store(|s| s.playable_file(file, rights)) else {
        return;
    };
    // A film that still downloads comes from the network, in the order the player needs it.
    if file.stream.is_some() || !due(file.id) {
        return;
    }
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        // The index lies at the end of the file and is read by ffmpeg too. Films without one would
        // have to be read whole: they start as before.
        if let Ok(points) = keyframes::index(&file.path) {
            let part = part(&points, file.duration, file.size, position);
            let _ = read(&file.path, (0, HEAD.min(file.size)));
            let _ = read(&file.path, part);
        }
    });
}

/// Bytes of the segments from `position` on; their sound is looked for a second earlier.
fn part(points: &[SeekPoint], duration: f64, size: u64, position: f64) -> (u64, u64) {
    let segments = plan_segments(points, duration, size);
    let index = segment_at(&segments, position);
    let start = segments[index].start;
    let place = |time: f64| points.iter().rfind(|p| p.time <= time).map_or(0, |p| p.pos);
    let from = place((start - 1.0).max(0.0));
    let after = segments.get(index + SEGMENTS);
    let to = after.map_or(size, |next| place(next.start));
    (from, to.min(from + MOST))
}

fn read(path: &Path, (from, to): (u64, u64)) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(from))?;
    let part = file.take(to.saturating_sub(from));
    let mut part = BufReader::with_capacity(1 << 20, part);
    std::io::copy(&mut part, &mut std::io::sink())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_segments_at_the_position_are_read_with_their_sound() {
        // A picture to start from every 3 s, 5 MB each.
        let mb = 1 << 20;
        let points: Vec<SeekPoint> = (0..100)
            .map(|i| SeekPoint {
                time: f64::from(i) * 3.0,
                pos: u64::from(i as u32) * 5 * mb + 1000,
            })
            .collect();
        let size = 500 * mb + 1000;
        let at = |position| {
            let (from, to) = part(&points, 300.0, size, position);
            (from / mb, to / mb)
        };
        assert_eq!(at(0.0), (0, 20));
        assert_eq!(at(61.0), (95, 120), "from the picture before");
        assert_eq!(at(299.0), (490, 500));
        // A film of few pictures to start from is not read whole.
        let two = [points[0], points[90]];
        let (from, to) = part(&two, 300.0, size, 10.0);
        assert_eq!(to - from, MOST);
    }

    #[test]
    fn a_page_that_is_loaded_again_reads_nothing() {
        assert!(due(-7) && !due(-7) && due(-8));
    }

    #[test]
    fn reading_stays_inside_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("film");
        std::fs::write(&path, [0u8; 5000]).unwrap();
        assert_eq!(read(&path, (1000, 3000)).unwrap(), 2000);
        assert_eq!(read(&path, (4000, 9000)).unwrap(), 1000);
        assert_eq!(read(&path, (9000, 4000)).unwrap(), 0);
        assert!(read(&dir.path().join("gone"), (0, 1)).is_err());
    }
}
