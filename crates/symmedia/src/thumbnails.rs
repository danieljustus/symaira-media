//! Pictures over the timeline while somebody scrubs (D126): an I-frame playlist with one tiny
//! H.264 picture for every 6 s or more of the film, which AVKit shows by itself. JPEG sequences are for
//! other devices, Apple's players want video (HLS authoring specification, 6.1 and appendix).
//!
//! A picture is a keyframe a segment starts with, so making one reads a few hundred KB at a known
//! place: 0.1 to 0.6 s from a USB disk on an Intel Mac mini, 4 to 23 KB. Each is made when a player
//! asks and kept in the data directory; while the film runs the others follow, so scrubbing seldom
//! waits. Films nobody plays cost nothing.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::params;
use symmedia_domain::playback::{self as decision, Segment};

use crate::api::ApiError;
use crate::auth;
use crate::playback::{self, ACTIVE_SECS, CancelOnDrop, PlayableFile, TS_OFFSET};
use crate::probe::Stream;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// ffmpeg runs at once for all pictures, so the film itself keeps the disk and the processor.
static MAKING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// A picture is a few KB; more is a broken file.
const MAX_PICTURE: u64 = 4 << 20;
/// One keyframe as it stands in the film; 4K ones reach a few MB.
const MAX_KEYFRAME: u64 = 32 << 20;
/// The start of the film goes first.
const HEAD_START: Duration = Duration::from_secs(10);
/// Pictures of a film nobody played for this long are deleted, about 10 MB per film.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// A film that failed this often is damaged; the player still gets what it asks for, if it works.
const GIVE_UP: usize = 5;

/// Films whose pictures are being made ahead, with the place the player looked at last.
pub(crate) type Ahead = Arc<Mutex<HashMap<i64, Arc<AtomicUsize>>>>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Part {
    Playlist,
    Init,
    Picture(usize),
}

/// What a name below a stream asks for.
pub(crate) fn address(name: &str) -> Option<Part> {
    match name {
        "t.m3u8" => Some(Part::Playlist),
        "t.mp4" => Some(Part::Init),
        _ => {
            let index = name.strip_prefix('t')?.strip_suffix(".m4s")?;
            index.parse().ok().map(Part::Picture)
        }
    }
}

fn video(file: &PlayableFile, stream: u32) -> Option<&Stream> {
    file.streams.iter().find(|s| s.index == stream)
}

/// Size of the pictures; `None` when there are none: without an encoder, or while the film still
/// downloads (a picture from its end would fetch articles the player needs later).
pub(crate) fn size(state: &AppState, file: &PlayableFile, stream: u32) -> Option<(u32, u32)> {
    if file.stream.is_some() || state.transcoding().encoder.is_none() {
        return None;
    }
    let (w, h) = playback::eye_size(video(file, stream)?)?;
    Some(decision::picture_size(w, h))
}

pub(crate) async fn serve(
    state: &AppState,
    file: &PlayableFile,
    stream: u32,
    segments: Vec<Segment>,
    part: Part,
) -> Result<Response, ApiError> {
    let film = Film::new(state, file, stream, segments).ok_or_else(ApiError::not_found)?;
    match part {
        Part::Playlist => {
            let body = decision::picture_playlist(&film.segments);
            film.ahead(state, 0);
            Ok(playback::playlist(body))
        }
        Part::Init => {
            let init = match film.stored("init.mp4") {
                Some(init) => init,
                None => film.make(0).await?.0,
            };
            Ok(playback::bytes("video/mp4", init))
        }
        Part::Picture(index) if index < film.segments.len() => {
            film.ahead(state, index + 1);
            let picture = match film.stored(&format!("{index}.m4s")) {
                Some(picture) => picture,
                None => film.make(index).await?.1,
            };
            Ok(playback::bytes("video/iso.segment", picture))
        }
        Part::Picture(_) => Err(ApiError::not_found()),
    }
}

/// One film with what its pictures need.
#[derive(Clone)]
struct Film {
    id: i64,
    path: PathBuf,
    video: Stream,
    size: (u32, u32),
    segments: Arc<Vec<Segment>>,
    ffmpeg: PathBuf,
    encoder: String,
    tonemap: bool,
    /// Kept pictures, apart per version of the file and encoder: all share one `init.mp4`.
    dir: Option<PathBuf>,
}

impl Film {
    fn new(
        state: &AppState,
        file: &PlayableFile,
        stream: u32,
        segments: Vec<Segment>,
    ) -> Option<Self> {
        let size = size(state, file, stream)?;
        let transcoding = state.transcoding();
        let encoder = transcoding.encoder.clone()?;
        let dir = state.data_dir().map(|d| {
            let version = format!("{}-{}-{}-{encoder}", file.id, file.size, file.mtime);
            d.join("thumbnails").join(version)
        });
        Some(Self {
            id: file.id,
            path: file.path.clone(),
            video: video(file, stream)?.clone(),
            size,
            segments: Arc::new(segments),
            ffmpeg: transcoding.ffmpeg.clone(),
            encoder,
            tonemap: transcoding.tonemap,
            dir,
        })
    }

    fn stored(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.dir.as_ref()?.join(name)).ok()
    }

    /// The keyframe a segment starts with, scaled and encoded alone, with the time it has in the
    /// film's own segments. In two steps: a decoder that reads on past the keyframe may hand out a
    /// later one first. HEVC counts pictures modulo 256, and with those between keyframes skipped,
    /// a keyframe 250 pictures on seems to come before (seen on a film: 22 s off).
    fn picture(&self, index: usize, cancel: &AtomicBool) -> Result<(Vec<u8>, Vec<u8>), String> {
        let segment = &self.segments[index];
        let mut copy = strings(&["-nostdin", "-v", "error", "-noaccurate_seek"]);
        if index > 0 {
            // Past the start but before the next cue, like the segments (see `segment_args`).
            let inside = segment.start + 0.2f64.min(segment.duration / 2.0);
            copy.extend(["-ss".into(), format!("{inside:.3}")]);
        }
        copy.extend(["-i".into(), self.path.to_string_lossy().into_owned()]);
        copy.extend(["-map".into(), format!("0:{}", self.video.index)]);
        copy.extend(strings(&["-copyts", "-map_chapters", "-1", "-c", "copy"]));
        // Matroska takes every codec the library plays, VVC too.
        copy.extend(strings(&["-frames:v", "1", "-f", "matroska", "pipe:1"]));
        let keyframe = playback::run_ffmpeg(&self.ffmpeg, &copy, cancel, MAX_KEYFRAME)?;

        let mut encode = strings(&["-v", "error", "-threads", "1", "-i", "pipe:0", "-copyts"]);
        encode.extend(["-output_ts_offset".into(), format!("{TS_OFFSET:.0}")]);
        encode.extend(strings(&["-map", "0:0", "-frames:v", "1", "-vf"]));
        let filters = playback::sdr_filters(&self.video, Some(self.size), self.tonemap);
        encode.push(filters);
        encode.extend(playback::encoder_args(&self.encoder));
        encode.extend(strings(&[
            "-profile:v",
            "high",
            "-b:v",
            "2M",
            "-tag:v",
            "avc1",
        ]));
        // One clock for all pictures: they share an init segment.
        encode.extend(strings(&[
            "-video_track_timescale",
            "90000",
            "-use_editlist",
            "0",
        ]));
        encode.extend(strings(&[
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "mp4",
            "-movflags",
        ]));
        encode.extend(strings(&[
            "+frag_keyframe+empty_moov+default_base_moof+frag_discont+delay_moov",
            "pipe:1",
        ]));
        let input = Some(keyframe);
        let out = playback::pipe_ffmpeg(&self.ffmpeg, &encode, input, cancel, MAX_PICTURE)?;
        playback::split_fmp4(&out)
    }

    /// Makes one picture and keeps it: init segment and picture.
    async fn make(&self, index: usize) -> Result<(Vec<u8>, Vec<u8>), ApiError> {
        let _slot = MAKING.acquire().await.map_err(ApiError::internal)?;
        // A player that scrubs on no longer wants the picture it asked for.
        let cancel = Arc::new(AtomicBool::new(false));
        let _cancel = CancelOnDrop(cancel.clone());
        let film = self.clone();
        tokio::task::spawn_blocking(move || {
            let (init, picture) = film.picture(index, &cancel)?;
            if let Some(dir) = &film.dir {
                keep(dir, "init.mp4", &init);
                keep(dir, &format!("{index}.m4s"), &picture);
            }
            Ok((init, picture))
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(|e: String| {
            let _ = symaira_core_log::default_logger()
                .warn(format!("picture {index} of file {}: {e}", self.id));
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "segment_failed",
                "the picture could not be produced",
            )
        })
    }

    /// Makes the missing pictures while the film plays, from `from` on, half of the time at most.
    /// A film already in work goes on at the new place.
    fn ahead(&self, state: &AppState, from: usize) {
        let Some(dir) = self.dir.clone() else { return };
        let works = state.rendered().pictures.clone();
        let place = {
            let mut running = works.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(place) = running.get(&self.id) {
                place.store(from, Ordering::Relaxed);
                return;
            }
            let place = Arc::new(AtomicUsize::new(from));
            running.insert(self.id, place.clone());
            place
        };
        let (film, state) = (self.clone(), state.clone());
        tokio::spawn(async move {
            tokio::time::sleep(HEAD_START).await;
            used(&dir);
            let has = |i: usize| dir.join(format!("{i}.m4s")).is_file();
            let mut missing: BTreeSet<usize> =
                (0..film.segments.len()).filter(|i| !has(*i)).collect();
            let mut failed = 0;
            while let Ok(true) = state.db(|s| s.is_playing(film.id)) {
                let from = place.load(Ordering::Relaxed);
                let next = missing.range(from..).next().or(missing.first()).copied();
                let Some(index) = next else { break };
                missing.remove(&index);
                if has(index) {
                    continue;
                }
                // The film's own segments come first, above all after a jump.
                while state.rendered().cuts.busy() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                let began = Instant::now();
                if film.make(index).await.is_err() {
                    failed += 1;
                    if failed == GIVE_UP {
                        break;
                    }
                }
                tokio::time::sleep(began.elapsed()).await;
            }
            let mut running = works.lock().unwrap_or_else(|e| e.into_inner());
            running.remove(&film.id);
        });
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

/// Writes a file whole or not at all; several may write the same one.
fn keep(dir: &Path, name: &str, data: &[u8]) {
    static PART: AtomicU64 = AtomicU64::new(0);
    let part = dir.join(format!(".{}.part", PART.fetch_add(1, Ordering::Relaxed)));
    let kept = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&part, data))
        .and_then(|()| std::fs::rename(&part, dir.join(name)));
    if kept.is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// Marks a film's pictures as used now and deletes those unused for [`KEEP`].
fn used(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let now = SystemTime::now();
    let _ = std::fs::File::open(dir).and_then(|d| d.set_modified(now));
    let Some(films) = dir.parent().and_then(|p| std::fs::read_dir(p).ok()) else {
        return;
    };
    for film in films.flatten() {
        let age = film.metadata().and_then(|m| m.modified()).ok();
        if age.is_some_and(|at| now.duration_since(at).is_ok_and(|unused| unused > KEEP)) {
            let _ = std::fs::remove_dir_all(film.path());
        }
    }
}

impl Store {
    fn is_playing(&self, file: i64) -> Result<bool, StoreError> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM play_session
                            WHERE file_id = ?1 AND ended_at IS NULL AND last_seen_at > ?2)",
            params![file, auth::now() - ACTIVE_SECS],
            |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_do_not_meet_those_of_the_film() {
        assert_eq!(address("t.m3u8"), Some(Part::Playlist));
        assert_eq!(address("t.mp4"), Some(Part::Init));
        assert_eq!(address("t12.m4s"), Some(Part::Picture(12)));
        for other in [
            "12.m4s",
            "init.mp4",
            "media.m3u8",
            "t.m4s",
            "t-1.m4s",
            "t../1.m4s",
        ] {
            assert_eq!(address(other), None, "{other}");
        }
    }

    /// HEVC with 250 pictures between keyframes that are not IDR: a decoder reading on shows the
    /// second keyframe first.
    #[test]
    fn a_picture_is_the_keyframe_of_its_segment() {
        let ffmpeg = Path::new("ffmpeg");
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("film.mkv");
        let made = std::process::Command::new(ffmpeg)
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
            .args(["testsrc=size=160x90:rate=25:duration=42", "-c:v", "libx265"])
            .args([
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-x265-params",
            ])
            .arg("log-level=none:keyint=250:min-keyint=250:open-gop=1:bframes=4:scenecut=0")
            .arg(&film)
            .output();
        let encoder = playback::detect_encoder(ffmpeg);
        let (true, Some(encoder)) = (made.is_ok_and(|m| m.status.success()), encoder) else {
            eprintln!("SKIPPED a_picture_is_the_keyframe_of_its_segment: no ffmpeg with x265");
            return;
        };
        let segment = |i: u32| Segment {
            start: f64::from(i) * 10.0,
            duration: 10.0,
            pos: 0,
            bytes: None,
        };
        let film = Film {
            id: 1,
            path: film,
            video: serde_json::from_value(
                serde_json::json!({"index": 0, "kind": "video", "codec": "hevc", "default": true}),
            )
            .unwrap(),
            size: (160, 90),
            segments: Arc::new((0..4).map(segment).collect()),
            ffmpeg: ffmpeg.to_owned(),
            encoder,
            tonemap: false,
            dir: None,
        };
        let mut inits = BTreeSet::new();
        for index in 0..4 {
            let (init, picture) = film.picture(index, &AtomicBool::new(false)).unwrap();
            let file = dir.path().join("picture.mp4");
            std::fs::write(&file, [&init[..], &picture].concat()).unwrap();
            inits.insert(init);
            let probe = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-of", "csv=p=0", "-show_entries"])
                .args(["packet=pts_time"])
                .arg(&file)
                .output()
                .unwrap();
            let at = String::from_utf8_lossy(&probe.stdout).trim().to_owned();
            assert_eq!(
                at,
                format!("{}.000000", (index + 1) * 10),
                "picture {index}"
            );
        }
        assert_eq!(inits.len(), 1, "all pictures share one init segment");
    }

    #[test]
    fn pictures_unused_for_a_month_go() {
        let root = tempfile::tempdir().unwrap();
        let (old, new) = (root.path().join("1-a"), root.path().join("2-b"));
        keep(&old, "0.m4s", b"x");
        let past = SystemTime::now() - KEEP - Duration::from_secs(60);
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(past)
            .unwrap();
        used(&new);
        assert!(!old.exists() && new.exists());
    }
}
