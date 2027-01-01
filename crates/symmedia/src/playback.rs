//! Playback (phase 7, ADR 0002): decision with reason, direct file with byte ranges, HLS with the
//! server's own playlists and fMP4 segments cut by ffmpeg (`cuts`), progress per profile, stream
//! limits, and a token check on every segment (R09 to R12, R51, R53).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::Json;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::{Permission, PermissionSet};
use symmedia_domain::playback::{
    self as decision, Capabilities, DolbyVision, FileInfo, Mode, Policy, Renditions, SeekPoint,
    Segment, Sound, Stereo, StreamInfo, StreamKind as DecisionKind, Variant,
};
use symmedia_domain::subtitles::Wanted;

use crate::access::SessionToken;
use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::cuts::{self, Cut, Cuts, Reader};
use crate::feed;
use crate::keyframes;
use crate::library::library_scope;
use crate::probe::{Stream, StreamKind};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::subtitles::{self, Choice, Part};
use crate::thumbnails;

/// A playback counts as running while its player fetched something within this window.
pub const ACTIVE_SECS: i64 = 120;
/// Largest answer to a request without an end (no range or `bytes=a-`); players ask for the
/// rest. A closed range is answered in full, AVFoundation rejects anything shorter.
const RANGE_CHUNK: u64 = 8 << 20;
/// Frame colour properties of every video transcode (SDR, BT.709, limited range).
const SDR_FRAMES: &str =
    "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709";
/// Read size while streaming a direct-play range.
const READ_BLOCK: usize = 256 << 10;
/// ffmpeg gets this long for one segment before it is killed.
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(120);

/// Host transcoding setup (S2 sets the defaults per host class).
#[derive(Clone, Debug)]
pub struct Transcoding {
    pub ffmpeg: PathBuf,
    /// H.264 encoder ffmpeg offers here (`h264_videotoolbox`, `libopenh264`), `None` without one.
    pub encoder: Option<String>,
    /// ffmpeg has `zscale` and `tonemap`, so HDR sources become SDR with proper colours.
    pub tonemap: bool,
    pub max_video: usize,
    pub max_audio: usize,
}

impl Default for Transcoding {
    fn default() -> Self {
        Self {
            ffmpeg: PathBuf::from("ffmpeg"),
            encoder: None,
            tonemap: false,
            max_video: 1,
            max_audio: 4,
        }
    }
}

/// Picks the first usable H.264 encoder ffmpeg reports. LGPL builds have no libx264 (D40).
pub fn detect_encoder(ffmpeg: &Path) -> Option<String> {
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let listing = String::from_utf8_lossy(&output.stdout);
    let has = |name: &str| {
        listing
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some(name))
    };
    ["h264_videotoolbox", "libopenh264"]
        .into_iter()
        .find(|e| has(e))
        .map(str::to_owned)
}

/// The oldest ffmpeg the server is tested with. With 5.1 sound packets of neighbouring segments
/// overlap (#95).
const OLDEST_FFMPEG: (u32, u32) = (6, 1);

/// What to tell the owner when ffmpeg is older than [`OLDEST_FFMPEG`].
pub fn outdated_ffmpeg(ffmpeg: &Path) -> Option<String> {
    let output = Command::new(ffmpeg)
        .arg("-version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let (major, minor) = ffmpeg_version(&String::from_utf8_lossy(&output.stdout))?;
    let (oldest, point) = OLDEST_FFMPEG;
    ((major, minor) < OLDEST_FFMPEG).then(|| {
        format!(
            "ffmpeg {major}.{minor} is too old, {oldest}.{point} or later is needed: \
             converted sound may have small faults"
        )
    })
}

/// `ffmpeg version 6.1.1-3ubuntu5 ...`, also `n6.1`; builds from a branch name no release.
fn ffmpeg_version(banner: &str) -> Option<(u32, u32)> {
    let version = banner.strip_prefix("ffmpeg version ")?;
    let mut parts = version
        .trim_start_matches('n')
        .split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The H.264 encoder and what it needs. VideoToolbox in ffmpeg 9 stops at closed captions it is
/// to carry over ("Unexpected end of SEI NAL Unit"), so it leaves them out; libopenh264 never
/// takes them.
pub(crate) fn encoder_args(encoder: &str) -> Vec<String> {
    let mut a = vec!["-c:v".to_owned(), encoder.to_owned()];
    if encoder == "h264_videotoolbox" {
        a.extend(["-a53cc", "0"].map(String::from));
    }
    a
}

/// Whether ffmpeg offers the filters for HDR to SDR tone mapping (`zscale` needs libzimg).
pub fn detect_tonemap(ffmpeg: &Path) -> bool {
    let Ok(output) = Command::new(ffmpeg)
        .args(["-hide_banner", "-filters"])
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    let listing = String::from_utf8_lossy(&output.stdout);
    let has = |name: &str| {
        listing
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some(name))
    };
    has("zscale") && has("tonemap")
}

/// Default concurrent video transcodes per host class (spike S2, `research/spikes/s2/limits.json`):
/// Apple Silicon with VideoToolbox 3, everything else 1 (unmeasured hosts get the safe value;
/// the Linux software value was measured only in a VM on Apple Silicon and does not transfer).
pub fn default_video_transcodes(encoder: Option<&str>) -> usize {
    if cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && encoder == Some("h264_videotoolbox")
    {
        3
    } else {
        1
    }
}

#[derive(Clone, Debug)]
pub struct PlayableFile {
    pub id: i64,
    pub library_id: i64,
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
    pub container: String,
    pub duration: f64,
    pub streams: Vec<Stream>,
    pub languages: Vec<String>,
    /// The film still downloads; it plays from the Usenet engine (D99).
    pub stream: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct PlayRow {
    pub id: i64,
    pub session_hash: String,
    pub file_id: i64,
    pub mode: Mode,
    pub video_stream: u32,
    pub audio_stream: Option<u32>,
    pub video_kbps: Option<u32>,
    /// What the sound becomes; `None` plays the track as it is.
    pub sound: Option<Sound>,
    pub remote: bool,
    pub init: Option<Vec<u8>>,
    pub watch_session_id: Option<i64>,
    pub last_seen_at: i64,
}

impl PlayRow {
    /// Data rate of a video transcode in kbit/s: at home the cable is no limit, the encoder's
    /// quality is.
    fn transcode_kbps(&self) -> u32 {
        self.video_kbps
            .unwrap_or(if self.remote { 8_000 } else { 16_000 })
    }

    /// Data rate of the sound the server makes from this track, 0 for one played as it is.
    fn sound_kbps(&self, audio: Option<&Stream>) -> u64 {
        let channels = audio.and_then(|a| a.channels).unwrap_or(2);
        self.sound.map_or(0, |s| s.kbps(channels, self.remote))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub file_id: i64,
    pub position: f64,
    pub duration: Option<f64>,
    pub watched: bool,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ContinueItem {
    #[serde(flatten)]
    pub progress: Progress,
    /// The next episode after a finished one: it starts from the beginning.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub up_next: bool,
    pub title_id: i64,
    pub title: String,
    pub kind: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// The episode's id, so the apps can open the series at it.
    pub episode_id: Option<i64>,
    pub episode_name: Option<String>,
    /// Cover art of the title, as in `TitleSummary`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

/// Seconds from which a file counts as started: closing it earlier leaves nothing to resume.
const STARTED: f64 = 10.0;
const CONTINUE_LIMIT: usize = 20;
/// An episode counts as watched when one of its versions is; `?2` is the profile. The title
/// narrows it to the files of one series: there is no index on the episode, and without it every
/// episode went through everything the profile ever played. `CROSS JOIN` keeps SQLite in this
/// order; a database without statistics (`ANALYZE`), so every one here, starts at the profile
/// otherwise.
const UNWATCHED: &str =
    " AND NOT EXISTS (SELECT 1 FROM media_file wf CROSS JOIN progress w ON w.file_id = wf.id
                  WHERE wf.title_id = f.title_id AND wf.episode_id = f.episode_id
                    AND w.profile_id = ?2 AND w.watched = 1)";

/// One of `profiles` (a parameter or a comma list) saw a file of title `t` to the end. In the same
/// order as `UNWATCHED`, for the same reason: suggestions ask it for every title.
pub(crate) fn seen_title(profiles: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM media_file sf CROSS JOIN progress s ON s.file_id = sf.id
                 WHERE sf.title_id = t.id AND s.profile_id IN ({profiles}) AND s.watched = 1)"
    )
}

/// A file to go on with and the second to start at.
struct Spot {
    file_id: i64,
    position: f64,
    duration: Option<f64>,
    updated_at: i64,
}

impl Spot {
    fn new(file_id: i64, position: f64, duration: Option<f64>, updated_at: i64) -> Self {
        Self {
            file_id,
            position: if position >= STARTED { position } else { 0.0 },
            duration,
            updated_at,
        }
    }
}

impl From<Progress> for Spot {
    fn from(p: Progress) -> Self {
        Self::new(p.file_id, p.position, p.duration, p.updated_at)
    }
}

struct NewPlay<'a> {
    token: &'a str,
    session_hash: &'a str,
    account_id: i64,
    profile_id: Option<i64>,
    file_id: i64,
    watch_session_id: Option<i64>,
    decision: &'a decision::Decision,
    remote: bool,
}

impl Store {
    /// A file the caller may play: in their libraries and, under an age limit, of a title
    /// whose age is known and within it (R14).
    pub fn playable_file(
        &self,
        file_id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<PlayableFile>, StoreError> {
        let sql = format!(
            "SELECT f.id, f.library_id, l.path, f.rel_path, f.size, f.mtime, f.container, f.duration, f.streams,
                    l.preferred_languages, l.required_languages, f.stream_download_id
             FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE f.id = ?1 AND f.probe_error IS NULL AND l.kind IN ('movie', 'series'){}{}",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "f.title_id")
        );
        Ok(self
            .conn()
            .query_row(&sql, [file_id], |row| {
                let root: String = row.get(2)?;
                let rel: String = row.get(3)?;
                let streams: String = row.get(8)?;
                let mut languages: Vec<String> =
                    serde_json::from_str(&row.get::<_, String>(9)?).unwrap_or_default();
                languages.extend(
                    serde_json::from_str::<Vec<String>>(&row.get::<_, String>(10)?)
                        .unwrap_or_default(),
                );
                Ok(PlayableFile {
                    id: row.get(0)?,
                    library_id: row.get(1)?,
                    path: Path::new(&root).join(rel),
                    size: row.get::<_, i64>(4)?.max(0) as u64,
                    mtime: row.get(5)?,
                    container: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    duration: row.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
                    streams: serde_json::from_str(&streams).unwrap_or_default(),
                    languages,
                    stream: row.get(11)?,
                })
            })
            .optional()?)
    }

    fn cached_seek_points(
        &self,
        file: &PlayableFile,
    ) -> Result<Option<Vec<SeekPoint>>, StoreError> {
        let points: Option<String> = self
            .conn()
            .query_row(
                "SELECT points FROM seek_index WHERE file_id = ?1 AND size = ?2 AND mtime = ?3",
                params![file.id, file.size as i64, file.mtime],
                |row| row.get(0),
            )
            .optional()?;
        Ok(points.and_then(|p| serde_json::from_str(&p).ok()))
    }

    fn store_seek_points(
        &self,
        file: &PlayableFile,
        points: &[SeekPoint],
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO seek_index (file_id, size, mtime, points, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (file_id) DO UPDATE SET size = excluded.size, mtime = excluded.mtime,
                points = excluded.points, created_at = excluded.created_at",
            params![file.id, file.size as i64, file.mtime, serde_json::to_string(points)?, auth::now()],
        )?;
        Ok(())
    }

    fn create_play(&self, new: &NewPlay<'_>) -> Result<i64, StoreError> {
        let now = auth::now();
        // One stream per signed-in device: a new start replaces the device's previous one.
        self.conn().execute(
            "UPDATE play_session SET ended_at = ?2 WHERE session_hash = ?1 AND ended_at IS NULL",
            params![new.session_hash, now],
        )?;
        self.conn().execute(
            "INSERT INTO play_session (token_hash, session_hash, account_id, profile_id, file_id, watch_session_id, mode, reason,
                video_stream, audio_stream, video_kbps, remote, sound, started_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)",
            params![
                auth::token_hash(new.token),
                new.session_hash,
                new.account_id,
                new.profile_id,
                new.file_id,
                new.watch_session_id,
                new.decision.mode.as_str(),
                new.decision.reason,
                new.decision.video,
                new.decision.audio,
                new.decision.video_kbps,
                new.remote,
                new.decision.sound.map(Sound::as_str),
                now
            ],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    /// Running playbacks of an account on other devices than `session_hash`.
    /// All devices inside one active watch session count together as one stream (issue #78). Once
    /// it is over each needs a place of its own; those that began after `play` and have none yet
    /// give way to it, whichever session they were in.
    pub(crate) fn active_streams(
        &self,
        account_id: i64,
        session_hash: &str,
        watch_session_id: Option<i64>,
        play: i64,
        now: i64,
    ) -> Result<i64, StoreError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(DISTINCT CASE
                 WHEN w.id IS NOT NULL THEN 'ws:' || w.id
                 ELSE 'ps:' || p.id
             END)
             FROM play_session p
             LEFT JOIN watch_session w ON w.id = p.watch_session_id
               AND w.state != 'ended' AND w.expires_at >= ?5
             WHERE p.account_id = ?1 AND p.session_hash != ?2
               AND p.ended_at IS NULL AND p.last_seen_at > ?3
               AND (?4 IS NULL OR w.id IS NULL OR w.id != ?4)
               AND NOT (p.watch_session_id IS NOT NULL AND w.id IS NULL AND p.id > ?6)",
            params![
                account_id,
                session_hash,
                now - ACTIVE_SECS,
                watch_session_id,
                now,
                play
            ],
            |row| row.get(0),
        )?)
    }

    fn active_mode(&self, mode: Mode, session_hash: &str, now: i64) -> Result<i64, StoreError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM play_session WHERE mode = ?1 AND session_hash != ?2
             AND ended_at IS NULL AND last_seen_at > ?3",
            params![mode.as_str(), session_hash, now - ACTIVE_SECS],
            |row| row.get(0),
        )?)
    }

    fn play_by_token(&self, token: &str) -> Result<Option<PlayRow>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, session_hash, file_id, mode, video_stream, audio_stream, video_kbps, init_segment,
                    sound, remote, watch_session_id, last_seen_at
                 FROM play_session WHERE token_hash = ?1 AND ended_at IS NULL",
                [auth::token_hash(token)],
                |row| {
                    let mode: String = row.get(3)?;
                    Ok(PlayRow {
                        id: row.get(0)?,
                        session_hash: row.get(1)?,
                        file_id: row.get(2)?,
                        mode: Mode::parse(&mode).unwrap_or(Mode::Remux),
                        video_stream: row.get(4)?,
                        audio_stream: row.get(5)?,
                        video_kbps: row.get(6)?,
                        init: row.get(7)?,
                        sound: row
                            .get::<_, Option<String>>(8)?
                            .and_then(|s| Sound::parse(&s)),
                        remote: row.get(9)?,
                        watch_session_id: row.get(10)?,
                        last_seen_at: row.get(11)?,
                    })
                },
            )
            .optional()?)
    }

    fn touch_play(&self, id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE play_session SET last_seen_at = ?2 WHERE id = ?1",
            params![id, auth::now()],
        )?;
        Ok(())
    }

    /// The playback goes on by itself, no longer as part of a watch session.
    fn leave_session(&self, id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE play_session SET watch_session_id = NULL WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    fn session_is_over(&self, id: Option<i64>, now: i64) -> Result<bool, StoreError> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM watch_session
             WHERE id = ?1 AND (state = 'ended' OR expires_at < ?2))",
            params![id, now],
            |row| row.get(0),
        )?)
    }

    fn set_init(&self, id: i64, init: &[u8]) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE play_session SET init_segment = ?2 WHERE id = ?1",
            params![id, init],
        )?;
        Ok(())
    }

    /// Ends a playback of this device and returns its id.
    fn end_play(&self, token: &str, session_hash: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "UPDATE play_session SET ended_at = ?3
                 WHERE token_hash = ?1 AND session_hash = ?2 AND ended_at IS NULL RETURNING id",
                params![auth::token_hash(token), session_hash, auth::now()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn save_progress(
        &self,
        profile_id: i64,
        file_id: i64,
        position: f64,
        duration: Option<f64>,
    ) -> Result<(), StoreError> {
        self.save_progress_at(profile_id, file_id, position, duration, None)
    }

    /// `at`: when somebody was there, for what a device kept while it was offline. A newer place
    /// stays; seen to the end counts all the same, from that moment.
    fn save_progress_at(
        &self,
        profile_id: i64,
        file_id: i64,
        position: f64,
        duration: Option<f64>,
        at: Option<i64>,
    ) -> Result<(), StoreError> {
        // A player that never got to play closes at 0; that is no progress, and it must not take the
        // place someone was at or the next episode out of "Continue".
        if position < 1.0 {
            return Ok(());
        }
        let watched = duration.is_some_and(|d| decision::is_watched(position, d));
        let before = self.progress_for_files(profile_id, &[file_id])?.pop();
        // The place before says whether the end is reached now. The mark does not: it stays when
        // somebody takes a seen film out of "Continue", and the next viewing is one all the same.
        let was_at_end = before.as_ref().is_some_and(|p| {
            p.duration
                .is_some_and(|d| decision::is_watched(p.position, d))
        });
        let now = auth::now();
        let at = at.map_or(now, |at| at.clamp(0, now));
        let (place, since) = match before {
            Some(newer) if at < now && newer.updated_at > at => (newer.position, newer.updated_at),
            _ => (position, at),
        };
        self.conn().execute(
            "INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (profile_id, file_id) DO UPDATE SET position = excluded.position,
                duration = COALESCE(excluded.duration, duration),
                watched = MAX(watched, excluded.watched), updated_at = excluded.updated_at",
            params![profile_id, file_id, place, duration, watched, since],
        )?;
        // The history keeps one entry per viewing (R16).
        if watched && !was_at_end {
            self.record_local_view(profile_id, file_id, at)?;
        }
        Ok(())
    }

    pub fn progress_for_files(
        &self,
        profile_id: i64,
        file_ids: &[i64],
    ) -> Result<Vec<Progress>, StoreError> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list: Vec<String> = file_ids.iter().map(i64::to_string).collect();
        let sql = format!(
            "SELECT file_id, position, duration, watched, updated_at FROM progress
             WHERE profile_id = ?1 AND file_id IN ({})",
            list.join(", ")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([profile_id], progress_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What a profile goes on with, latest first, inside the caller's libraries (R11): films and
    /// episodes left in the middle, and the next episode of a series whose latest one is
    /// finished. A series shows once, at the place the profile last was.
    pub fn continue_watching(
        &self,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<ContinueItem>, StoreError> {
        let spots = self.continue_spots(profile_id, rights)?;
        if spots.is_empty() {
            return Ok(Vec::new());
        }
        let list: Vec<String> = spots.iter().map(|s| s.file_id.to_string()).collect();
        let sql = format!(
            "SELECT f.id, f.duration, t.id, t.name, t.kind, e.season, e.number, e.name,
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'),
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'backdrop'),
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'logo'),
                    e.nfo_name, f.episode_id
             FROM media_file f
             JOIN title t ON t.id = f.title_id
             LEFT JOIN episode e ON e.id = f.episode_id
             WHERE f.id IN ({})",
            list.join(", ")
        );
        let language = self.language()?;
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            let title_id: i64 = row.get(2)?;
            let art = |kind, version| crate::artwork::art_url(title_id, kind, version);
            Ok(ContinueItem {
                progress: Progress {
                    file_id: row.get(0)?,
                    position: 0.0,
                    duration: row.get(1)?,
                    watched: false,
                    updated_at: 0,
                },
                up_next: false,
                title_id,
                title: row.get(3)?,
                kind: row.get(4)?,
                season: row.get(5)?,
                episode: row.get(6)?,
                episode_id: row.get(12)?,
                episode_name: crate::catalog::shown_episode_name(
                    row.get(11)?,
                    row.get(7)?,
                    &language,
                ),
                poster: art(crate::artwork::ArtKind::Poster, row.get(8)?),
                backdrop: art(crate::artwork::ArtKind::Backdrop, row.get(9)?),
                logo: art(crate::artwork::ArtKind::Logo, row.get(10)?),
            })
        })?;
        let mut items: std::collections::HashMap<i64, ContinueItem> = rows
            .map(|r| r.map(|i| (i.progress.file_id, i)))
            .collect::<Result<_, _>>()?;
        Ok(spots
            .into_iter()
            .filter_map(|spot| {
                let mut item = items.remove(&spot.file_id)?;
                item.up_next = spot.position == 0.0;
                item.progress.position = spot.position;
                item.progress.updated_at = spot.updated_at;
                item.progress.duration = spot.duration.or(item.progress.duration);
                Some(item)
            })
            .collect())
    }

    fn continue_spots(
        &self,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<Spot>, StoreError> {
        let sql = format!(
            "SELECT p.file_id, p.position, p.duration, p.watched, p.updated_at, t.id, t.kind = 'series'
             FROM progress p
             JOIN media_file f ON f.id = p.file_id
             JOIN title t ON t.id = f.title_id
             WHERE p.profile_id = ?1{}{}
             ORDER BY p.updated_at DESC, p.rowid DESC",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "t.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let mut rows = stmt.query([profile_id])?;
        let (mut spots, mut series) = (Vec::new(), std::collections::HashSet::new());
        while let Some(row) = rows.next()? {
            let latest = progress_from_row(row)?;
            let spot = if row.get(6)? {
                // Only the latest episode says where the profile is in a series.
                if !series.insert(row.get::<_, i64>(5)?) {
                    continue;
                }
                // `hide_continue` leaves position 0; opened and closed right away is above it.
                if latest.position <= 0.0 {
                    continue;
                }
                self.series_spot(profile_id, latest, rights)?
            } else {
                (!latest.watched && latest.position >= STARTED).then(|| latest.into())
            };
            spots.extend(spot);
            if spots.len() == CONTINUE_LIMIT {
                break;
            }
        }
        Ok(spots)
    }

    /// Where a series goes on after its latest episode: in it, or with the next one the profile
    /// has not watched. `None` at the end of the series.
    fn series_spot(
        &self,
        profile_id: i64,
        latest: Progress,
        rights: &PermissionSet,
    ) -> Result<Option<Spot>, StoreError> {
        if !latest.watched {
            return Ok(Some(latest.into()));
        }
        let sql = format!(
            "SELECT f.id, COALESCE(p.position, 0), p.duration
             FROM media_file cf
             JOIN episode ce ON ce.id = cf.episode_id
             JOIN media_file f ON f.title_id = cf.title_id
             JOIN episode e ON e.id = f.episode_id
             JOIN library l ON l.id = f.library_id
             LEFT JOIN progress p ON p.file_id = f.id AND p.profile_id = ?2
             WHERE cf.id = ?1 AND f.probe_error IS NULL AND l.kind = 'series'
               AND (e.season, e.number) > (ce.season, ce.number)
               AND (e.season > 0 OR ce.season = 0){UNWATCHED}{}{}
             ORDER BY e.season, e.number, 2 DESC, f.id LIMIT 1",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "f.title_id")
        );
        let next = self
            .conn()
            .query_row(&sql, params![latest.file_id, profile_id], |row| {
                Ok(Spot::new(
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    latest.updated_at,
                ))
            })
            .optional()?;
        Ok(next)
    }

    /// The file "Play" on the page of a series starts: where the profile is in it, else its
    /// first episode not watched yet. `None` when everything is watched.
    pub fn up_next(
        &self,
        profile_id: i64,
        title_id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<i64>, StoreError> {
        let scope = format!(
            "{}{}",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "f.title_id")
        );
        let sql = format!(
            "SELECT p.file_id, p.position, p.duration, p.watched, p.updated_at
             FROM progress p JOIN media_file f ON f.id = p.file_id
             WHERE p.profile_id = ?1 AND f.title_id = ?2{scope}
             ORDER BY p.updated_at DESC, p.rowid DESC LIMIT 1"
        );
        let latest = self
            .conn()
            .query_row(&sql, [profile_id, title_id], progress_from_row)
            .optional()?;
        if let Some(latest) = latest
            && let Some(spot) = self.series_spot(profile_id, latest, rights)?
        {
            return Ok(Some(spot.file_id));
        }
        let sql = format!(
            "SELECT f.id FROM media_file f
             JOIN episode e ON e.id = f.episode_id
             WHERE f.title_id = ?1 AND f.probe_error IS NULL{UNWATCHED}{scope}
             ORDER BY e.season = 0, e.season, e.number, f.id LIMIT 1"
        );
        Ok(self
            .conn()
            .query_row(&sql, [title_id, profile_id], |row| row.get(0))
            .optional()?)
    }

    /// Marks a file as watched without playing it, for what was seen elsewhere. The history
    /// lists what was played and stays as it is.
    fn mark_watched(&self, profile_id: i64, file: &PlayableFile) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
             VALUES (?1, ?2, ?3, ?3, 1, ?4)
             ON CONFLICT (profile_id, file_id) DO UPDATE SET position = excluded.position,
                duration = excluded.duration, watched = 1, updated_at = excluded.updated_at",
            // Never 0, the mark of `hide_continue`, for a file that does not know its length.
            params![profile_id, file.id, file.duration.max(1.0), auth::now()],
        )?;
        Ok(())
    }

    /// Forgets that a file was started or watched; other versions of the same episode too, or
    /// the episode would still count as watched.
    fn unmark_watched(&self, profile_id: i64, file_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM progress WHERE profile_id = ?1 AND file_id IN (
                 SELECT f.id FROM media_file f JOIN media_file m ON m.id = ?2
                 WHERE f.id = m.id OR f.episode_id = m.episode_id)",
            [profile_id, file_id],
        )?;
        Ok(())
    }

    /// Takes a film or a series out of "Continue" until something of it plays again: the file
    /// starts from its beginning (see `continue_spots`).
    fn hide_continue(&self, profile_id: i64, file_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO progress (profile_id, file_id, position, watched, updated_at)
             VALUES (?1, ?2, 0, 0, ?3)
             ON CONFLICT (profile_id, file_id) DO UPDATE SET position = 0,
                updated_at = excluded.updated_at",
            params![profile_id, file_id, auth::now()],
        )?;
        Ok(())
    }

    fn profile_languages(&self, profile_id: i64) -> Result<Vec<String>, StoreError> {
        let raw: Option<String> = self
            .conn()
            .query_row(
                "SELECT languages FROM profile WHERE id = ?1",
                [profile_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or_default())
    }
}

/// `watched` stays in the table once it is set. Started again and stopped before the end is a
/// second viewing: there is something to go on with, so everybody who asks is told what they were
/// told the first time (R11).
fn progress_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Progress> {
    let (position, duration): (f64, Option<f64>) = (row.get(1)?, row.get(2)?);
    let again = position >= STARTED && duration.is_some_and(|d| !decision::is_watched(position, d));
    Ok(Progress {
        file_id: row.get(0)?,
        position,
        duration,
        watched: row.get::<_, i64>(3)? != 0 && !again,
        updated_at: row.get(4)?,
    })
}

/// Headers in which a proxy names the client when it sends no `X-Forwarded-For`.
const CLIENT_ADDRESS_HEADERS: [&str; 3] = ["x-real-ip", "cf-connecting-ip", "true-client-ip"];
/// Headers that show a proxy in front without naming the client.
const PROXY_MARKERS: [&str; 3] = ["forwarded", "x-forwarded-proto", "x-forwarded-host"];

/// Requests count as remote unless they come from a private or loopback address. Behind a local
/// reverse proxy the rightmost non-private `X-Forwarded-For` address decides (R26); an
/// unparseable or empty forwarded header fails closed as remote. A proxy that names the client
/// only in another header, or announces itself without naming the client, fails closed as well,
/// so an outside client never looks local just because the proxy left out `X-Forwarded-For`.
pub fn is_remote(peer: Option<IpAddr>, headers: &HeaderMap) -> bool {
    let Some(peer) = peer else { return false };
    if !is_private(peer) {
        return true;
    }
    let mut forwarded = Vec::new();
    for raw in headers.get_all("x-forwarded-for") {
        let Ok(text) = raw.to_str() else {
            return true;
        };
        forwarded.push(text);
    }
    if forwarded.is_empty() {
        let mut named = false;
        for name in CLIENT_ADDRESS_HEADERS {
            for raw in headers.get_all(name) {
                named = true;
                match raw
                    .to_str()
                    .ok()
                    .and_then(|t| t.trim().parse::<IpAddr>().ok())
                {
                    Some(ip) if is_private(ip) => {}
                    _ => return true,
                }
            }
        }
        return !named && PROXY_MARKERS.iter().any(|h| headers.contains_key(*h));
    }
    let mut saw_ip = false;
    for value in forwarded.into_iter().rev() {
        for raw in value.rsplit(',') {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(ip) = trimmed.parse::<IpAddr>() else {
                return true;
            };
            saw_ip = true;
            if !is_private(ip) {
                return true;
            }
        }
    }
    !saw_ip
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// ISO 639-2 has two codes for some languages; ffprobe reports either.
fn language_variants(code: &str) -> Vec<String> {
    let alias = match code {
        "ger" => Some("deu"),
        "deu" => Some("ger"),
        "fre" => Some("fra"),
        "fra" => Some("fre"),
        "dut" => Some("nld"),
        "nld" => Some("dut"),
        "de" => Some("ger"),
        "en" => Some("eng"),
        _ => None,
    };
    let mut out = vec![code.to_owned()];
    if let Some(a) = alias {
        out.push(a.to_owned());
        if a == "ger" {
            out.push("deu".to_owned());
        }
    }
    out
}

fn file_info(file: &PlayableFile, subtitles_beside: bool) -> FileInfo {
    FileInfo {
        container: file.container.clone(),
        streams: file
            .streams
            .iter()
            .map(|s| StreamInfo {
                index: s.index,
                kind: match s.kind {
                    StreamKind::Video => DecisionKind::Video,
                    StreamKind::Audio => DecisionKind::Audio,
                    _ => DecisionKind::Other,
                },
                codec: s.codec.clone(),
                language: s.language.clone(),
                default: s.default,
                color_transfer: s.color_transfer.clone(),
                sample_rate: s.sample_rate,
                stereo: s.stereo,
                profile: s.profile.clone(),
                channels: s.channels,
                dolby_vision: s.dolby_vision(),
                aside: s.is_aside(),
                sets_in_samples: s.sets_in_samples,
            })
            .collect(),
        duration: file.duration,
        size: file.size,
        subtitles_beside,
    }
}

#[derive(Deserialize)]
pub(crate) struct StartPlayback {
    file_id: i64,
    #[serde(default)]
    capabilities: Capabilities,
    /// ISO 639-2 code to prefer for this playback (`ger`, `eng`).
    audio_language: Option<String>,
    /// Optional profiles of the same account watching along on this device (issue #77).
    #[serde(default)]
    profile_ids: Option<Vec<i64>>,
    /// Optional active watch session id so multiple devices share one stream slot (issue #78).
    #[serde(default)]
    watch_session_id: Option<i64>,
}

/// Refuses a stream when the account plays as many as it may on other devices (R51).
fn limit_streams(
    s: &Store,
    caller: &Caller,
    session_hash: &str,
    watch_session_id: Option<i64>,
    play: i64,
    now: i64,
) -> Result<(), ApiError> {
    let Some(max) = caller.effective.streams_max else {
        return Ok(());
    };
    let others = s
        .active_streams(caller.account.id, session_hash, watch_session_id, play, now)
        .map_err(ApiError::internal)?;
    if others < i64::from(max) {
        return Ok(());
    }
    Err(ApiError::conflict(
        "stream_limit_reached",
        "the account already plays its maximum number of streams",
    )
    .with_details(json!({ "limit": max, "running": others })))
}

pub(crate) async fn start_playback(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(SessionToken(login)): Extension<SessionToken>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<StartPlayback>,
) -> Result<Response, ApiError> {
    let remote = is_remote(connect.map(|Extension(ConnectInfo(a))| a.ip()), &headers);
    let session_hash = auth::token_hash(&login);
    let effective = &caller.effective;
    let (file, profile_languages, server_language) =
        state.with_store(|s| -> Result<_, ApiError> {
            let file = match body.profile_ids.as_deref() {
                Some(ids) if !ids.is_empty() => {
                    let (_, combined) =
                        crate::together::resolve_together_profiles(s, &caller, ids)?;
                    crate::together::check_playable_with_age(s, body.file_id, effective, &combined)?
                        .0
                }
                _ => s
                    .playable_file(body.file_id, effective)
                    .map_err(ApiError::internal)?
                    .ok_or_else(ApiError::not_found)?,
            };
            if let Some(ws_id) = body.watch_session_id {
                crate::watch_session::verify_member_for_playback(s, &caller, ws_id, body.file_id)?;
            }
            let profile_languages = match caller.profile {
                Some(p) => s.profile_languages(p).map_err(ApiError::internal)?,
                None => Vec::new(),
            };
            let language = s.language().map_err(ApiError::internal)?;
            Ok((file, profile_languages, language))
        })??;
    let mut preferred: Vec<String> = Vec::new();
    for code in body
        .audio_language
        .iter()
        .chain(profile_languages.iter())
        .chain(file.languages.iter())
        .chain(std::iter::once(&server_language))
    {
        for v in language_variants(code) {
            if !preferred.contains(&v) {
                preferred.push(v);
            }
        }
    }
    let transcoding = state.transcoding();
    let policy = Policy {
        may_transcode_video: effective.has(Permission::PlayTranscode),
        remote_bitrate_kbps: effective.bitrate_remote_max_kbps,
        remote,
        encoder_available: transcoding.encoder.is_some(),
    };
    let wanted = body.capabilities.subtitles;
    let info = file_info(
        &file,
        wanted != Wanted::None && subtitles::has_beside(&file.path),
    );
    let chosen = decision::decide(&info, &body.capabilities, &preferred, &policy).map_err(|r| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            r.code,
            "this file cannot be played on this device",
        )
        .with_details(json!({ "reason": r.reason }))
    })?;
    let limit = match chosen.mode {
        Mode::VideoTranscode => Some(transcoding.max_video),
        Mode::AudioTranscode => Some(transcoding.max_audio),
        _ => None,
    };
    let token = auth::new_token().map_err(ApiError::internal)?;
    let (play, row, resume, markers, next) = state.with_store(|s| -> Result<_, ApiError> {
        // The decision above took a while and holds for the rights it was made with.
        let now = auth::now();
        let current = s
            .caller_for_hash(&session_hash, now)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::unauthenticated)?;
        if current.effective != caller.effective {
            return Err(ApiError::conflict(
                "rights_changed",
                "the rights of this account have just changed, start again",
            ));
        }
        // With the new playback under one lock: two starts at once cannot both be the last one.
        limit_streams(
            s,
            &caller,
            &session_hash,
            body.watch_session_id,
            i64::MAX,
            now,
        )?;
        if let Some(limit) = limit {
            let running = s
                .active_mode(chosen.mode, &session_hash, now)
                .map_err(ApiError::internal)?;
            if running >= limit as i64 {
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "transcode_capacity",
                    "the server is converting as many streams as it can",
                )
                .with_details(json!({ "mode": chosen.mode, "limit": limit })));
            }
        }
        let play = s
            .create_play(&NewPlay {
                token: &token,
                session_hash: &session_hash,
                account_id: caller.account.id,
                profile_id: caller.profile,
                file_id: file.id,
                watch_session_id: body.watch_session_id,
                decision: &chosen,
                remote,
            })
            .map_err(ApiError::internal)?;
        let row = s
            .play_by_token(&token)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        let resume = match caller.profile {
            Some(p) => s
                .progress_for_files(p, &[file.id])
                .map_err(ApiError::internal)?
                .into_iter()
                .next(),
            None => None,
        };
        // "Skip intro" and "Next episode" (D96).
        let markers = s
            .file_markers(&[file.id])
            .map_err(ApiError::internal)?
            .remove(&file.id)
            .unwrap_or_default();
        let next = s
            .next_episode(file.id, effective)
            .map_err(ApiError::internal)?;
        Ok((play, row, resume, markers, next))
    })??;
    if chosen.mode != Mode::Direct {
        // The player asks for playlists first and the Apple TV switches its screen for seconds:
        // time enough to have the pictures ready it will start with.
        let place = resume.as_ref().filter(|r: &&Progress| !r.watched);
        let start = place.map_or(0.0, |r| r.position);
        state.rendered().cuts.begin(play, start);
        let (state, file) = (state.clone(), file.clone());
        tokio::spawn(async move {
            if let Ok(segments) = segments(&state, &file).await {
                let index = segment_at(&segments, start);
                cut_ahead(&state, &file, &row, segments, index);
            }
        });
    }
    let subtitles = match wanted {
        Wanted::None => Renditions::default(),
        _ => subtitle_choice(&state, play, chosen.audio, caller.profile, &file)
            .await?
            .listed(wanted),
    };
    let name = match chosen.mode {
        Mode::Direct => "file",
        _ => master_name(wanted),
    };
    let url = format!("/api/v1/stream/{token}/{name}");
    let audio_tracks: Vec<Value> = file
        .streams
        .iter()
        .filter(|s| s.kind == StreamKind::Audio)
        .map(|s| json!({ "index": s.index, "codec": s.codec, "language": s.language, "channels": s.channels, "title": s.title }))
        .collect();
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "playback": token,
            "mode": chosen.mode,
            "reason": chosen.reason,
            "url": url,
            "duration": file.duration,
            "audio_stream": chosen.audio,
            "audio_tracks": audio_tracks,
            "subtitles": subtitles.subtitles,
            "subtitle": subtitles.initial,
            "resume": resume,
            "remote": remote,
            "markers": markers,
            "next": next,
        })),
    )
        .into_response())
}

pub(crate) async fn end_playback(
    State(state): State<AppState>,
    Extension(SessionToken(login)): Extension<SessionToken>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let ended = state
        .with_store(|s| s.end_play(&key, &auth::token_hash(&login)))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    state.rendered().cuts.forget(ended);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct SaveProgress {
    file_id: i64,
    position: f64,
    duration: Option<f64>,
    /// Optional profiles of the same account watching together on one device (issue #77).
    #[serde(default)]
    profile_ids: Option<Vec<i64>>,
    /// Unix seconds; only for a place kept offline and sent later.
    #[serde(default)]
    at: Option<i64>,
}

pub(crate) fn validate_position(position: f64, duration: Option<f64>) -> Result<(), ApiError> {
    if !position.is_finite()
        || position < 0.0
        || duration.is_some_and(|d| !d.is_finite() || d < 0.0)
    {
        return Err(ApiError::invalid(
            "position and duration must be non-negative seconds",
        ));
    }
    Ok(())
}

pub(crate) async fn save_progress(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<SaveProgress>,
) -> Result<StatusCode, ApiError> {
    validate_position(body.position, body.duration)?;
    let profile = caller.need_profile()?;
    let save = |s: &Store, profile: i64| {
        s.save_progress_at(profile, body.file_id, body.position, body.duration, body.at)
            .map_err(ApiError::internal)
    };
    state.with_store(|s| -> Result<(), ApiError> {
        match body.profile_ids.as_deref() {
            Some(ids) if !ids.is_empty() => {
                let (profiles, combined) =
                    crate::together::resolve_together_profiles(s, &caller, ids)?;
                crate::together::check_playable_with_age(
                    s,
                    body.file_id,
                    &caller.effective,
                    &combined,
                )?;
                for target in profiles {
                    save(s, target.id)?;
                }
                Ok(())
            }
            _ => {
                s.playable_file(body.file_id, &caller.effective)
                    .map_err(ApiError::internal)?
                    .ok_or_else(ApiError::not_found)?;
                save(s, profile)
            }
        }
    })??;
    Ok(StatusCode::NO_CONTENT)
}

/// Marks a file as watched by hand, without a view in the history.
pub(crate) async fn mark_watched(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    own_file(&state, &caller, &key, |s, p, file| s.mark_watched(p, file))
}

/// The opposite: the profile has not watched the file, and it starts from the beginning.
pub(crate) async fn unmark_watched(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    own_file(&state, &caller, &key, |s, p, file| {
        s.unmark_watched(p, file.id)
    })
}

/// Takes an entry out of "Continue"; no file is deleted.
pub(crate) async fn hide_continue(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    own_file(&state, &caller, &key, |s, p, file| {
        s.hide_continue(p, file.id)
    })
}

/// Runs `change` for the active profile on a file the caller may play.
fn own_file(
    state: &AppState,
    caller: &Caller,
    key: &str,
    change: impl FnOnce(&Store, i64, &PlayableFile) -> Result<(), StoreError>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(key)?;
    let profile = caller.need_profile()?;
    state.with_store(|s| -> Result<(), ApiError> {
        let file = s
            .playable_file(id, &caller.effective)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        change(s, profile, &file).map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn continue_watching(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let (items, books, arrived) = match caller.profile {
        Some(p) => state
            .with_store(|s| -> Result<_, crate::store::StoreError> {
                Ok((
                    s.continue_watching(p, &caller.effective)?,
                    s.continue_books(p, &caller.effective)?,
                    s.arrivals(caller.account.id, p, &caller.effective)?,
                ))
            })?
            .map_err(ApiError::internal)?,
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    if caller.agent_key.is_none()
        && let Some(latest) = items.first()
    {
        let progress = &latest.progress;
        crate::warm::up(
            &state,
            &caller.effective,
            progress.file_id,
            progress.position,
        );
    }
    // Agents get no images (ADR 0006).
    let (mut items, mut books) = (items, books);
    if caller.agent_key.is_some() {
        items
            .iter_mut()
            .for_each(|i| (i.poster, i.backdrop, i.logo) = (None, None, None));
        books
            .iter_mut()
            .for_each(|b| (b.poster, b.backdrop, b.logo) = (None, None, None));
    }
    // Wishes that came and are not started yet (D120); Home shows them next to what is going on.
    Ok(api::ok(
        json!({ "items": items, "books": books, "arrived": arrived }),
    ))
}

const MASTERS: [Wanted; 4] = [Wanted::None, Wanted::Own, Wanted::All, Wanted::Apart];

/// The master playlist by the subtitles it lists, so its address alone says so.
fn master_name(wanted: Wanted) -> &'static str {
    match wanted {
        Wanted::None => "master.m3u8",
        Wanted::Own => "master-own.m3u8",
        Wanted::All => "master-all.m3u8",
        Wanted::Apart => "master-apart.m3u8",
    }
}

/// Whether a running playback may go on, asked for every request and during a long answer: the
/// account, its rights and libraries, and its place among the streams (R51, R53).
fn admit(s: &Store, token: &str) -> Result<(PlayRow, PlayableFile, Option<i64>), ApiError> {
    let now = auth::now();
    let play = s
        .play_by_token(token)
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let caller = s
        .caller_for_hash(&play.session_hash, now)
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::unauthenticated)?;
    if !caller.effective.has(Permission::Play)
        || play.mode == Mode::VideoTranscode && !caller.effective.has(Permission::PlayTranscode)
    {
        return Err(ApiError::forbidden());
    }
    // After a long pause it no longer counted, and another device may play instead.
    // The same once a watch session is over that shared one place among several.
    let session = play.watch_session_id;
    let over = s
        .session_is_over(session, now)
        .map_err(ApiError::internal)?;
    if over || play.last_seen_at <= now - ACTIVE_SECS {
        let first = if over { play.id } else { i64::MAX };
        limit_streams(s, &caller, &play.session_hash, session, first, now)?;
    }
    if over {
        s.leave_session(play.id).map_err(ApiError::internal)?;
    }
    let file = s
        .playable_file(play.file_id, &caller.effective)
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::forbidden)?;
    s.touch_play(play.id).map_err(ApiError::internal)?;
    Ok((play, file, caller.profile))
}

/// Everything below `/api/v1/stream/{token}/`: checked on every request, so a locked account or a
/// removed library stops the stream with the next segment (R53).
pub(crate) async fn stream(
    State(state): State<AppState>,
    UrlPath((token, name)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (play, file, profile) = state.with_store(|s| admit(s, &token))??;
    if let Some((track, part)) = subtitles::address(&name) {
        let choice = subtitle_choice(&state, play.id, play.audio_stream, profile, &file).await?;
        return subtitle_part(&state, &file, &play, &choice, track, part).await;
    }
    if play.mode != Mode::Direct
        && let Some(part) = thumbnails::address(&name)
    {
        let segments = segments(&state, &file).await?;
        let pictures = decision::plan_pictures(&segments);
        return thumbnails::serve(&state, &file, play.video_stream, pictures, part).await;
    }
    match name.as_str() {
        "file" if play.mode == Mode::Direct => direct(&state, &file, token, &headers).await,
        master
            if play.mode != Mode::Direct
                && let Some(wanted) = MASTERS.into_iter().find(|w| master_name(*w) == master) =>
        {
            let segments = segments(&state, &file).await?;
            let mut listed = match wanted {
                Wanted::None => Renditions::default(),
                wanted => subtitle_choice(&state, play.id, play.audio_stream, profile, &file)
                    .await?
                    .listed(wanted),
            };
            if matches!(wanted, Wanted::Own | Wanted::All) {
                listed.channels = surround(&file, &play);
            }
            let mut master =
                decision::master_playlist(&variant(&file, &play, &segments), "media.m3u8", &listed);
            // Only the apps' player asks for all subtitles. A download would store every picture.
            if wanted == Wanted::All
                && let Some(size) = thumbnails::size(&state, &file, play.video_stream)
            {
                master.push_str(&decision::picture_stream(size));
            }
            Ok(playlist(master))
        }
        "media.m3u8" if play.mode != Mode::Direct => {
            let segments = segments(&state, &file).await?;
            Ok(playlist(decision::media_playlist(&segments)))
        }
        "init.mp4" if play.mode != Mode::Direct => {
            let init = match play.init.clone() {
                Some(init) => init,
                None => {
                    // It comes out of the cut the player starts with; all segments share it.
                    let segments = segments(&state, &file).await?;
                    let index = segment_at(&segments, state.rendered().cuts.start(play.id));
                    let first = cut(&state, &file, &play, &segments, index)?;
                    cut_ahead(&state, &file, &play, segments.clone(), index);
                    let mut init = first.init().await;
                    // Silence there, as before the sound begins: another place of the film has some.
                    for eighth in [4, 2, 6, 1, 3, 5, 7] {
                        if !matches!(init, Ok(None)) {
                            break;
                        }
                        let index = segments.len() * eighth / 8;
                        let other = cut(&state, &file, &play, &segments, index)?;
                        init = other.init().await;
                    }
                    init.ok().flatten().ok_or_else(segment_failed)?.to_vec()
                }
            };
            Ok(bytes("video/mp4", init))
        }
        other if play.mode != Mode::Direct => {
            let index: usize = other
                .strip_suffix(".m4s")
                .and_then(|n| n.parse().ok())
                .ok_or_else(ApiError::not_found)?;
            let segments = segments(&state, &file).await?;
            if index >= segments.len() {
                return Err(ApiError::not_found());
            }
            let cut = cut(&state, &file, &play, &segments, index)?;
            cut_ahead(&state, &file, &play, segments, index);
            segment(cut).await
        }
        _ => Err(ApiError::not_found()),
    }
}

pub(crate) fn playlist(body: String) -> Response {
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.apple.mpegurl"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(crate) fn bytes(content_type: &'static str, data: Vec<u8>) -> Response {
    let mut response = data.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The subtitles of a playback, looked up once: at its start, or after a restart of the server
/// with the first request.
async fn subtitle_choice(
    state: &AppState,
    play: i64,
    audio: Option<u32>,
    profile: Option<i64>,
    file: &PlayableFile,
) -> Result<Arc<Choice>, ApiError> {
    let cell = entry(&state.rendered().subtitles, play, PLAYS_KEEP);
    cell.get_or_try_init(|| async {
        let (server, mut known) = state
            .with_store(|s| -> Result<_, StoreError> {
                let known = match profile {
                    Some(p) => s.profile_languages(p)?,
                    None => Vec::new(),
                };
                Ok((s.language()?, known))
            })?
            .map_err(ApiError::internal)?;
        let german = server == "de";
        if known.is_empty() {
            known.push(server);
        }
        let (file, audio) = (
            file.clone(),
            audio
                .and_then(|i| file.streams.iter().find(|s| s.index == i))
                .and_then(|s| s.language.clone()),
        );
        tokio::task::spawn_blocking(move || {
            let found = subtitles::find(&file, german);
            Arc::new(Choice::new(found, audio.as_deref(), &known))
        })
        .await
        .map_err(ApiError::internal)
    })
    .await
    .cloned()
}

/// Playlist or text of one subtitle track. Text that cannot be read is an empty segment: the
/// picture goes on without it.
async fn subtitle_part(
    state: &AppState,
    file: &PlayableFile,
    play: &PlayRow,
    choice: &Choice,
    track: u32,
    part: Part,
) -> Result<Response, ApiError> {
    let subtitle = choice
        .found
        .iter()
        .find(|s| s.track.id == track)
        .cloned()
        .ok_or_else(ApiError::not_found)?;
    let ffmpeg = state.transcoding().ffmpeg.clone();
    let source = file.clone();
    let read = match part {
        Part::Playlist if play.mode != Mode::Direct => {
            let segments = segments(state, file).await?;
            return Ok(playlist(decision::subtitle_playlist(&segments, track)));
        }
        Part::Segment(index) if play.mode != Mode::Direct => {
            let (points, segments) = seek_plan(state, file).await?;
            if index >= segments.len() {
                return Err(ApiError::not_found());
            }
            tokio::task::spawn_blocking(move || {
                subtitles::segment(&source, &subtitle, &points, &segments, index, &ffmpeg)
            })
        }
        Part::Whole if play.mode == Mode::Direct => {
            tokio::task::spawn_blocking(move || subtitles::whole(&source, &subtitle, &ffmpeg))
        }
        _ => return Err(ApiError::not_found()),
    };
    let text = read.await.map_err(ApiError::internal)?.unwrap_or_else(|e| {
        let _ = symaira_core_log::default_logger()
            .warn(format!("subtitle {track} of file {}: {e}", file.id));
        "WEBVTT\n".to_owned()
    });
    Ok(bytes("text/vtt; charset=utf-8", text.into_bytes()))
}

async fn segments(state: &AppState, file: &PlayableFile) -> Result<Vec<Segment>, ApiError> {
    seek_plan(state, file).await.map(|(_, segments)| segments)
}

/// The seekable places of a file and the segments cut at them.
async fn seek_plan(
    state: &AppState,
    file: &PlayableFile,
) -> Result<(Vec<SeekPoint>, Vec<Segment>), ApiError> {
    let cached = state
        .with_store(|s| s.cached_seek_points(file))?
        .map_err(ApiError::internal)?;
    let points = match cached {
        Some(points) => points,
        None => scan(state, file).await?,
    };
    let segments = decision::plan_segments(&points, file.duration, file.size);
    Ok((points, segments))
}

/// Reads the seekable places of a file and keeps them. Without an index that takes a minute from a
/// slow disk, longer than players wait (#69): the scan is a task of its own that ends also when
/// nobody waits any more, and whoever asks meanwhile gets its result instead of starting another.
async fn scan(state: &AppState, file: &PlayableFile) -> Result<Vec<SeekPoint>, ApiError> {
    let cell = state.rendered().scans().entry(file.id).or_default().clone();
    let (st, file) = (state.clone(), file.clone());
    tokio::spawn(async move {
        let points = cell
            .get_or_init(|| async {
                // Another scan may have ended since the caller looked.
                if let Ok(Ok(Some(points))) = st.with_store(|s| s.cached_seek_points(&file)) {
                    return Ok(points);
                }
                let (reader, path) = (st.clone(), file.path.clone());
                let points = match file.stream {
                    // Only the cues' articles, never a scan of the whole film.
                    Some(d) => {
                        blocking(move || {
                            let source = reader
                                .streams()
                                .source(&reader, d)
                                .map_err(std::io::Error::other)?;
                            crate::usenet_stream::seek_points(&reader, &source)
                        })
                        .await?
                    }
                    None => match blocking(move || keyframes::index(&path)).await {
                        Ok(points) => points,
                        Err(_) => {
                            let _alone = st.rendered().whole_film.lock().await;
                            let (reader, path) = (st.clone(), file.path.clone());
                            blocking(move || keyframes::ffprobe_keyframes(reader.ffprobe(), &path))
                                .await?
                        }
                    },
                };
                if let Ok(Err(e)) = st.with_store(|s| s.store_seek_points(&file, &points)) {
                    let _ = symaira_core_log::default_logger()
                        .warn(format!("seek index of file {}: {e}", file.id));
                }
                Ok(points)
            })
            .await
            .clone();
        // Kept in the store now, or worth another try; one that has begun meanwhile stays.
        let mut scans = st.rendered().scans();
        if scans
            .get(&file.id)
            .is_some_and(|now| Arc::ptr_eq(now, &cell))
        {
            scans.remove(&file.id);
        }
        points
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(|e| {
        ApiError::new(
            StatusCode::CONFLICT,
            "unsupported_media",
            format!("no seek index: {e}"),
        )
    })
}

/// Runs file work on a thread of its own.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, String> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// The segment a player at this position needs.
pub(crate) fn segment_at(segments: &[Segment], position: f64) -> usize {
    segments
        .partition_point(|s| s.start <= position)
        .saturating_sub(1)
}

/// `CHANNELS` of surround sound, `None` for stereo. Dolby Atmos goes by `JOC`: 16 is what its
/// tracks carry, and the way HLS tells it from plain E-AC-3.
fn surround(file: &PlayableFile, play: &PlayRow) -> Option<String> {
    let audio = file
        .streams
        .iter()
        .find(|s| Some(s.index) == play.audio_stream)?;
    let source = audio.channels?;
    let atmos = audio
        .profile
        .as_deref()
        .is_some_and(|p| p.contains("Atmos"));
    if play.sound.is_none() && audio.codec == "eac3" && atmos {
        return Some("16/JOC".to_owned());
    }
    let channels = play.sound.map_or(source, |s| s.channels(source));
    (channels > 2).then(|| channels.to_string())
}

fn variant(file: &PlayableFile, play: &PlayRow, segments: &[Segment]) -> Variant {
    let find = |index: u32| file.streams.iter().find(|s| s.index == index);
    let (video, audio) = (find(play.video_stream), play.audio_stream.and_then(find));
    let (peak, average) = decision::bandwidth(segments, file.size, file.duration);
    let (mut codecs, mut supplemental) = (Vec::new(), Vec::new());
    let (mut width, mut height, mut range) = (
        video.and_then(|v| v.width),
        video.and_then(|v| v.height),
        video.map_or("SDR", |v| {
            decision::video_range(v.color_transfer.as_deref(), v.dolby_vision())
        }),
    );
    let sound_kbps = play.sound_kbps(audio);
    let (peak, average) = match play.mode {
        Mode::VideoTranscode => {
            codecs.push(decision::TRANSCODE_VIDEO_CODEC.to_owned());
            if let (Some(w), Some(h)) = (width, height) {
                let (w, h) = decision::eye_size(w, h, stereo(video));
                let (w, h) = decision::transcode_size(w, h);
                (width, height) = (Some(w), Some(h));
            }
            range = "SDR";
            // Copied sound has 640 kbit/s and seldom more than this.
            let sound = if sound_kbps > 0 { sound_kbps } else { 1024 };
            let kbps = u64::from(play.transcode_kbps()) + sound;
            (kbps * 1500, kbps * 1000)
        }
        // ponytail: source sizes include audio, but not the track the server makes. Budget its
        // full bitrate conservatively until encoded segment sizes can be measured.
        _ => {
            if let Some(v) = video
                && let Some(c) =
                    decision::codec_string(&v.codec, v.profile.as_deref(), v.level, v.high_tier)
            {
                let (c, more) = match v.codec.as_str() {
                    "hevc" => decision::hdr_codecs(c, v.dolby_vision(), v.hdr10_plus()),
                    _ => (c, Vec::new()),
                };
                codecs.push(c);
                supplemental = more;
            }
            (peak + sound_kbps * 1500, average + sound_kbps * 1000)
        }
    };
    match (play.sound, audio) {
        (Some(sound), Some(_)) => codecs.push(sound.codec().to_owned()),
        (None, Some(a)) => {
            codecs.extend(decision::codec_string(
                &a.codec,
                a.profile.as_deref(),
                None,
                false,
            ));
        }
        (_, None) => {}
    }
    Variant {
        codecs,
        supplemental,
        width,
        height,
        frame_rate: video.and_then(|v| v.frame_rate),
        range,
        // An encoded picture has lost them, see `encoder_args`.
        captions: play.mode != Mode::VideoTranscode
            && video.is_none_or(|v| v.closed_captions != Some(false)),
        peak_bps: peak,
        average_bps: average,
    }
}

/// Constant shift of all segment timestamps. The first segment otherwise starts with negative
/// decode times (B-frame delay, AAC priming); ffmpeg writes those as huge unsigned `tfdt` values,
/// which AVPlayer tolerates but MSE players (hls.js) read as a 74-hour timeline.
pub const TS_OFFSET: f64 = 10.0;

/// Sample rate of the sound the server makes.
const SOUND_RATE: i64 = 48_000;

/// First packet boundary at or after `t` seconds (source time), in samples. Every segment puts
/// the sound the server makes on this one grid, so consecutive cuts meet without gap or overlap.
fn sound_grid(t: f64, sound: Sound) -> i64 {
    ((t * SOUND_RATE as f64 - 1e-3) / sound.frame() as f64).ceil() as i64 * sound.frame()
}

/// Audio of one segment: exactly the packets from its start up to the next segment's start.
///
/// Each segment is its own ffmpeg run, and without this the cuts overlapped by 70 to 120 ms at
/// every boundary (a copy cut starts with the audio packets before its cue, an AAC encode with
/// its priming). AVPlayer plays the doubled samples, its audio clock falls behind the video
/// (about 3 %), and after a while the sound stutters and drops out.
///
/// Copied audio keeps the source's packets, so the packet timestamps decide: a segment keeps what
/// starts in `[start, next)`. Made sound is decoded from a second input a second early, cut on the
/// [`sound_grid`] two packets before the start (the encoder warms up on them and on its priming)
/// and the encoded packets outside the segment's grid range are dropped. Half a packet of slack
/// makes that one rule for all encoders: AAC and FLAC packets lie on the grid, those of E-AC-3 256
/// samples before it.
fn audio_args(
    a: &mut Vec<String>,
    seg: &Segment,
    first: bool,
    next: Option<f64>,
    play: &PlayRow,
    audio: &Stream,
) {
    let mut drop = Vec::new();
    if let Some(sound) = play.sound {
        let frame = sound.frame();
        let keep_from = if first {
            0
        } else {
            sound_grid(seg.start, sound)
        };
        let mut trim = format!("atrim=start_pts={}", keep_from - 2 * frame);
        drop.push(format!("lt(pts\\,{})", keep_from - frame / 2));
        if let Some(next) = next {
            let keep_to = sound_grid(next, sound);
            trim.push_str(&format!(":end_pts={}", keep_to + 2 * frame));
            drop.push(format!("gte(pts\\,{})", keep_to - frame / 2));
        }
        // The trimmed samples are renumbered from the grid point they start on. Decoded frames
        // carry the source's millisecond timestamps, so without this the encoded packets sat a
        // few dozen samples off the grid, and the drop below lost or doubled a 21 ms frame at
        // every third boundary (a DTS film: 13 lost, 23 doubled in 119 boundaries). AVPlayer
        // plays the audio back to back, so the sound fell 0.18 s behind the picture every
        // 12 minutes and was visibly late after about 40 (2026-11-18).
        let base = if first { 0 } else { keep_from - 2 * frame };
        // Silence before the source's sound begins and in its holes.
        let resample = format!("aresample=48000:async=1:first_pts={base}");
        let (format, encoder) = made(sound, audio, play.remote);
        let times = on_frames(audio);
        a.extend([
            "-af".into(),
            format!("{times}{resample},{trim},asetpts=N+{base},{format}"),
        ]);
        a.extend(encoder);
    } else {
        if !first {
            drop.push(format!("lt(pts*tb\\,{:.6})", seg.start));
        }
        if let Some(next) = next {
            drop.push(format!("gte(pts*tb\\,{next:.6})"));
        }
        a.extend(["-c:a".into(), "copy".into()]);
    }
    if !drop.is_empty() {
        a.extend(["-bsf:a".into(), format!("noise=drop={}", drop.join("+"))]);
    }
}

/// The filter and the encoder for the sound the server makes of a track.
fn made(sound: Sound, audio: &Stream, remote: bool) -> (String, Vec<String>) {
    let source = audio.channels.unwrap_or(2);
    // Mixed down in floating point: with whole numbers ffmpeg turns everything down so that the
    // sum can never clip, 7.1 to 5.1 by almost 5 dB.
    let samples = if sound == Sound::Flac { "s32" } else { "fltp" };
    let layout = sound.layout(source);
    let format = format!("aformat=sample_fmts={samples}:channel_layouts={layout}");
    let (rate, frame) = (SOUND_RATE.to_string(), sound.frame().to_string());
    let kbps = format!("{}k", sound.kbps(source, remote));
    let mut encoder = vec!["-c:a", sound.as_str(), "-ar", &rate];
    match sound {
        Sound::Flac => encoder.extend(["-bits_per_raw_sample", "24", "-frame_size", &frame]),
        _ => encoder.extend(["-b:a", &kbps]),
    }
    (format, encoder.into_iter().map(String::from).collect())
}

/// ffmpeg arguments for silence from `from` to `to` in the format of a playback's sound, `None`
/// when a player could trip over the difference: other coders carry what theirs were set to in the
/// init segment, and it tells the channels.
fn silence_args(from: f64, to: f64, play: &PlayRow, audio: &Stream) -> Option<Vec<String>> {
    let own = play.sound.is_none();
    let half_rate = audio
        .profile
        .as_deref()
        .is_some_and(|p| p.starts_with("HE"));
    let known = ["aac", "ac3", "eac3", "mp3"].contains(&audio.codec.as_str()) && !half_rate;
    let channels = audio.channels.unwrap_or(2);
    if own && !(known && Sound::Flac.channels(channels) == channels) {
        return None;
    }
    let rate = audio.sample_rate.filter(|_| own);
    let rate = rate.unwrap_or(SOUND_RATE as u32);
    let layout = Sound::Flac.layout(channels);
    // What 5.1 is called in AAC.
    let layout = match audio.codec.as_str() {
        "aac" if own => layout.trim_end_matches("(side)"),
        _ => layout,
    };
    let start = (from * f64::from(rate)).round();
    let mut filter = format!("asetpts=N+{start}");
    let encoder = match play.sound {
        Some(sound) => {
            let (format, encoder) = made(sound, audio, play.remote);
            filter.push_str(&format!(",{format}"));
            encoder
        }
        None => vec!["-c:a".into(), audio.codec.clone()],
    };
    let mut a: Vec<String> = ["-nostdin", "-v", "error", "-f", "lavfi", "-i"]
        .map(String::from)
        .to_vec();
    // Whole packets only, so a little more to choose from.
    let length = to - from + 1.0;
    a.push(format!("anullsrc=r={rate}:cl={layout}:d={length:.3}"));
    a.extend(["-copyts".into(), "-output_ts_offset".into()]);
    a.extend([format!("{TS_OFFSET:.0}"), "-af".into(), filter]);
    a.extend(encoder);
    let (from, to) = (from - 0.0005, to + 0.0005);
    a.extend([
        "-bsf:a".into(),
        format!("noise=drop=lt(pts*tb\\,{from:.6})+gt((pts+d)*tb\\,{to:.6})"),
    ]);
    a.extend(FRAGMENTS.map(String::from));
    Some(a)
}

/// Filter that puts decoded frames back on the sample they start on. Matroska rounds times to
/// milliseconds, so every run found the same frame up to 24 samples elsewhere and the sound had a
/// tiny jump at each boundary. Frames of one length lie on multiples of it, counted from the
/// beginning of the track: with that the cuts put together are the source bit for bit (2026-12-27,
/// DTS, TrueHD and PCM to FLAC, also with tracks that begin late).
fn on_frames(audio: &Stream) -> String {
    let steady = ["dts", "truehd", "mlp", "flac", "aac", "ac3", "eac3"];
    let known = steady.contains(&audio.codec.as_str()) || audio.codec.starts_with("pcm_");
    match audio.start.filter(|_| known) {
        Some(start) => format!(
            "asetpts=st(0\\,round({start}*SR))\\;ld(0)+round((PTS-ld(0))/NB_SAMPLES)*NB_SAMPLES,"
        ),
        None => String::new(),
    }
}

/// How far a segment has to be read for its sound when the next one starts at `next`: two packets
/// past that on the grid, see [`audio_args`].
fn sound_until(next: f64, sound: Option<Sound>) -> f64 {
    let end = match sound {
        Some(sound) => (sound_grid(next, sound) + 2 * sound.frame()) as f64 / SOUND_RATE as f64,
        None => next,
    };
    end + 0.1
}

/// Second input for the audio: from a second before the segment to [`sound_until`]; copied audio
/// uses it after the first segment.
fn audio_input(
    a: &mut Vec<String>,
    file: &Path,
    seg: &Segment,
    first: bool,
    next: Option<f64>,
    sound: Option<Sound>,
) {
    if !first {
        a.extend(["-ss".into(), format!("{:.3}", (seg.start - 1.0).max(0.0))]);
    }
    if let Some(next) = next {
        a.extend(["-to".into(), format!("{:.3}", sound_until(next, sound))]);
    }
    a.extend(opened(file));
}

/// Opens the file after a short look at it: the usual one at 5 MB cost 60 to 80 ms after each jump
/// (2026-12-27). It has to see a picture, how deep H.264 refers is not in the header for ffmpeg;
/// without that it moves the pictures. mkvmerge puts the sound up to the first one's time before
/// it, 0.7 s with 16 B-frames: half a second was too short for one segment of a real film.
fn opened(file: &Path) -> impl Iterator<Item = String> {
    let look = ["-probesize", "1000000", "-analyzeduration", "2000000", "-i"];
    let file = file.to_string_lossy().into_owned();
    look.map(String::from).into_iter().chain([file])
}

fn stereo(video: Option<&Stream>) -> Stereo {
    video.and_then(|v| v.stereo).unwrap_or(Stereo::Mono)
}

/// Size of the picture one eye sees.
pub(crate) fn eye_size(video: &Stream) -> Option<(u32, u32)> {
    let (w, h) = video.width.zip(video.height)?;
    Some(decision::eye_size(w, h, stereo(Some(video))))
}

/// Filters that make a flat SDR picture of `size` from any source.
pub(crate) fn sdr_filters(video: &Stream, size: Option<(u32, u32)>, tonemap: bool) -> String {
    // A 3D file plays its left eye (the first half of the frame) as a flat picture.
    let eye = match stereo(Some(video)) {
        Stereo::TopBottom => "crop=iw:ih/2:0:0,",
        Stereo::SideBySide => "crop=iw/2:ih:0:0,",
        Stereo::Mono => "",
    };
    let hdr = decision::video_range(video.color_transfer.as_deref(), video.dolby_vision()) != "SDR";
    let filters = match size {
        // HDR to SDR as in the usual zimg chain (linear light, BT.709 primaries, Hable
        // curve), scaled in the first step: float tone mapping at 4K takes twice as long.
        Some((w, h)) if hdr && tonemap => format!(
            "zscale=w={w}:h={h}:t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
             tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv"
        ),
        Some((w, h)) => format!("scale={w}:{h}"),
        None => "scale=-2:'min(ih,1080)'".to_owned(),
    };
    // `setparams` marks the frames BT.709: without the zscale chain they keep PQ and BT.2020, the
    // output flags do not override that, and AVPlayer refuses PQ in a variant announced as SDR
    // (CoreMedia -12927, M3 phase 4).
    format!("{eye}{filters},format=yuv420p,{SDR_FRAMES},setsar=1")
}

/// Inputs for a file that ffmpeg reads itself, and whether the sound has its own.
fn inputs(
    file: &Path,
    seg: &Segment,
    first: bool,
    next: Option<f64>,
    play: &PlayRow,
    audio: bool,
    transcoding: &Transcoding,
) -> (Vec<String>, bool) {
    let mode = play.mode;
    let mut a = Vec::new();
    let end = seg.start + seg.duration;
    if mode == Mode::AudioTranscode {
        a.push("-noaccurate_seek".into());
    }
    // Where the encoder is VideoToolbox (macOS) the decoder can be too: a 4K HEVC segment cuts
    // about three times faster and the frames are the same; ffmpeg falls back to software when
    // the hardware cannot decode the stream (issue #46).
    if mode == Mode::VideoTranscode
        && transcoding
            .encoder
            .as_deref()
            .is_some_and(|e| e.ends_with("_videotoolbox"))
    {
        a.extend(["-hwaccel".into(), "videotoolbox".into()]);
    }
    if !first {
        let offset = if mode == Mode::VideoTranscode {
            0.0
        } else {
            0.2f64.min(seg.duration / 2.0)
        };
        a.extend(["-ss".into(), format!("{:.3}", seg.start + offset)]);
    }
    // `-to` refers to source time (`-copyts`); the offset only shifts what is written.
    a.extend(["-to".into(), format!("{end:.3}")]);
    a.extend(opened(file));
    // Copied audio needs the second input too after the first segment: the seek above lands on
    // the video's cue, and files that store a cue's audio in the cluster before it lost those
    // packets, 32 to 224 ms at most boundaries (an AC-3 film, H.264 in Matroska). AVPlayer plays
    // the audio back to back, so the sound ran ahead of the picture within a minute.
    let second = audio && (play.sound.is_some() || !first);
    if second {
        audio_input(&mut a, file, seg, first, next, play.sound);
    }
    (a, second)
}

/// How ffmpeg gets a film.
#[derive(Clone, Copy, Debug)]
pub enum Way<'a> {
    /// It reads the file, or its address, where it needs to.
    Itself(&'a Path),
    /// The server hands it over in one pass, see [`feed`].
    Fed,
}

/// ffmpeg arguments for one segment; `next` is the following segment's start (`None` for the
/// last). Timestamps are those of the source (`-copyts`) plus [`TS_OFFSET`]; the init segment is
/// identical for every segment (no edit list).
///
/// When ffmpeg reads the file [`Way::Itself`]: segments start on cue points, and it backs a seek
/// off by up to 0.13 s when the video has B-frames, so copy modes seek 0.2 s past the start (still
/// before the next cue) and land exactly on it. The video input stops at the segment's end (an
/// input `-to`, so the audio the server makes can read past it).
pub fn segment_args(
    way: Way<'_>,
    seg: &Segment,
    first: bool,
    next: Option<f64>,
    play: &PlayRow,
    (video, audio): (&Stream, Option<&Stream>),
    transcoding: &Transcoding,
) -> Vec<String> {
    let mode = play.mode;
    let mut a: Vec<String> = ["-nostdin", "-v", "error"].map(String::from).to_vec();
    let audio_input_used = match way {
        Way::Itself(file) => {
            let (inputs, two) = inputs(file, seg, first, next, play, audio.is_some(), transcoding);
            a.extend(inputs);
            two
        }
        Way::Fed => {
            a.extend(["-f".into(), "matroska".into()]);
            a.extend(opened(Path::new("pipe:0")));
            false
        }
    };
    a.extend([
        "-copyts".into(),
        "-output_ts_offset".into(),
        format!("{TS_OFFSET:.0}"),
    ]);
    a.extend(["-map".into(), format!("0:{}", video.index)]);
    if let Some(audio) = audio {
        let input = if audio_input_used { 1 } else { 0 };
        a.extend(["-map".into(), format!("{input}:{}", audio.index)]);
    }
    // Matroska chapters would become a text track in the fMP4, AVPlayer then refuses the
    // stream (CoreMedia -12862, found with the S1 files in M3 phase 4).
    a.extend(["-map_chapters".into(), "-1".into()]);
    match mode {
        Mode::VideoTranscode => {
            let kbps = play.transcode_kbps();
            let size = eye_size(video).map(|(w, h)| decision::transcode_size(w, h));
            a.extend(encoder_args(
                transcoding.encoder.as_deref().unwrap_or("libopenh264"),
            ));
            a.extend([
                "-b:v".into(),
                format!("{kbps}k"),
                "-maxrate".into(),
                format!("{}k", kbps * 3 / 2),
                "-bufsize".into(),
                format!("{}k", kbps * 2),
                "-vf".into(),
                sdr_filters(video, size, transcoding.tonemap),
                "-tag:v".into(),
                "avc1".into(),
            ]);
            // The output is SDR BT.709 either way; without tone mapping an HDR source looks pale
            // but plays (logged once at start, see `main`).
            a.extend(
                [
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-colorspace",
                    "bt709",
                ]
                .map(String::from),
            );
        }
        _ => {
            a.extend(["-c:v".into(), "copy".into()]);
            let (mut changes, mut tag) = (Vec::new(), None);
            // One pass begins before the segment: nothing until its first picture, then all. Not
            // by time alone, an open group has pictures from before its first one.
            if matches!(way, Way::Fed) && !first {
                let start = seg.start - 0.0005;
                changes.push(format!(
                    "noise=drop=not(st(1\\,max(ld(1)\\,key*gte(pts*tb\\,{start:.6}))))"
                ));
            }
            match video.codec.as_str() {
                "hevc" => {
                    let dolby_vision = video.dolby_vision();
                    // The second layer of a UHD Blu-ray and its instructions: no player behind HLS
                    // composes them, and they are up to a quarter of the data.
                    if dolby_vision.is_some_and(|dv| dv.profile == 7) {
                        changes.push("filter_units=remove_types=62-63".to_owned());
                    }
                    // The copied stream must say the level the playlist announces: the Apple TV
                    // checks both. The sizes and bit rates of a 6.2 BD encode fit 5.1 anyway.
                    if video
                        .level
                        .is_some_and(|l| l > decision::HLS_MAX_HEVC_LEVEL)
                    {
                        changes.push(format!(
                            "hevc_metadata=level={:.1}",
                            f64::from(decision::HLS_MAX_HEVC_LEVEL) / 30.0
                        ));
                    }
                    let alone = dolby_vision.is_some_and(DolbyVision::is_alone);
                    tag = Some(if alone { "dvh1" } else { "hvc1" });
                }
                "h264" => tag = Some("avc1"),
                _ => {}
            }
            if !changes.is_empty() {
                a.extend(["-bsf:v".into(), changes.join(",")]);
            }
            // Only so ffmpeg writes the box that says the stream is Dolby Vision.
            if video.dolby_vision().is_some_and(DolbyVision::is_kept) {
                a.extend(["-strict".into(), "unofficial".into()]);
            }
            if let Some(tag) = tag {
                a.extend(["-tag:v".into(), tag.into()]);
            }
        }
    }
    if let Some(audio) = audio {
        audio_args(&mut a, seg, first, next, play, audio);
    }
    // Pictures past the segment's end are cut off later (`produce`).
    if let (Way::Fed, Some(next)) = (way, next) {
        let end = sound_until(next, play.sound);
        a.extend(["-to".into(), format!("{end:.3}")]);
    }
    a.extend(FRAGMENTS.map(String::from));
    a
}

/// How ffmpeg writes a segment: no edit list, so the init segment is the same for all.
const FRAGMENTS: [&str; 11] = [
    "-use_editlist",
    "0",
    "-avoid_negative_ts",
    "disabled",
    "-f",
    "mp4",
    "-movflags",
    "+frag_keyframe+empty_moov+default_base_moof+frag_discont+delay_moov",
    // The first pictures leave after half a second of film, not after a whole group of them: in 4K
    // that is 30 MB, and the init segment waits for it too.
    "-frag_duration",
    "500000",
    "pipe:1",
];

/// Splits fragmented MP4 output into the init segment (ftyp, moov) and the media segment (moof, mdat).
pub fn split_fmp4(data: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (mut init, mut media) = (Vec::new(), Vec::new());
    let mut i = 0usize;
    while i + 8 <= data.len() {
        let size32 = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as u64;
        let kind = &data[i + 4..i + 8];
        let size = match size32 {
            1 if i + 16 <= data.len() => {
                u64::from_be_bytes(data[i + 8..i + 16].try_into().unwrap_or([0; 8]))
            }
            0 => (data.len() - i) as u64,
            s => s,
        } as usize;
        if size < 8 || i + size > data.len() {
            return Err("truncated MP4 box".into());
        }
        let boxed = &data[i..i + size];
        match kind {
            b"ftyp" | b"moov" => init.extend_from_slice(boxed),
            b"moof" | b"mdat" => media.extend_from_slice(boxed),
            _ => {}
        }
        i += size;
    }
    if init.is_empty() || media.is_empty() {
        return Err("ffmpeg produced no fragment".into());
    }
    Ok((init, media))
}

/// Largest ffmpeg output the server keeps in memory. A segment lasts about six seconds plus the
/// distance to the next keyframe, so a UHD remux stays far below this; a crafted index can name
/// gigabytes of pictures and must fail instead of filling the memory.
const MAX_FFMPEG_OUTPUT: u64 = 512 << 20;
/// Largest ffmpeg error text read back.
const MAX_FFMPEG_ERRORS: u64 = 64 << 10;

/// Reads at most `limit + 1` bytes of a tool's output, so an endless or amplified answer cannot
/// grow without bound. `Ok(None)` when there was more than `limit`.
pub(crate) fn bounded_read(source: impl Read, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let n = source.take(limit + 1).read_to_end(&mut out)?;
    Ok((n as u64 <= limit).then_some(out))
}

/// The beginning of a tool's error text. The rest is read and thrown away: closing the pipe
/// early kills ffprobe, and a damaged file with many complaints would count as unreadable.
pub(crate) fn error_text(mut source: impl Read) -> String {
    let mut out = Vec::new();
    let _ = source
        .by_ref()
        .take(MAX_FFMPEG_ERRORS)
        .read_to_end(&mut out);
    let _ = std::io::copy(&mut source, &mut std::io::sink());
    without_address(String::from_utf8_lossy(&out).trim())
}

/// A film that still downloads is read from an address on this computer that holds a secret
/// (`usenet_stream`), and the tools name it in their errors.
fn without_address(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("http://127.0.0.1:") {
        out.push_str(&rest[..at]);
        out.push_str("[download]");
        let address = &rest[at..];
        let end = address
            .find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"'))
            .unwrap_or(address.len());
        rest = &address[end..];
    }
    out.push_str(rest);
    out
}

/// Runs ffmpeg and returns at most `max_bytes` of its output; kills it when `cancel` turns true
/// (issue #46). More output is an error, not a reason to allocate more memory.
pub(crate) fn run_ffmpeg(
    ffmpeg: &Path,
    args: &[String],
    cancel: &AtomicBool,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    pipe_ffmpeg(ffmpeg, args, None, cancel, max_bytes)
}

/// [`run_ffmpeg`] with `input` on its standard input.
pub(crate) fn pipe_ffmpeg(
    ffmpeg: &Path,
    args: &[String],
    input: Option<Vec<u8>>,
    cancel: &AtomicBool,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let input = input.map(|input| -> Feeder {
        Box::new(move |mut stdin| std::io::Write::write_all(&mut stdin, &input))
    });
    drive_ffmpeg(ffmpeg, args, input, cancel, move |out| {
        bounded_read(out, max_bytes)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("ffmpeg's output is larger than {max_bytes} bytes"))
    })
}

/// Writes ffmpeg's standard input.
type Feeder = Box<dyn FnOnce(ChildStdin) -> std::io::Result<()> + Send>;

/// Runs ffmpeg with `read` on its output while it works; kills it when `cancel` turns true.
fn drive_ffmpeg<T: Send + 'static>(
    ffmpeg: &Path,
    args: &[String],
    input: Option<Feeder>,
    cancel: &AtomicBool,
    read: impl FnOnce(ChildStdout) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let stdin = if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg could not be started: {e}"))?;
    if let (Some(stdin), Some(input)) = (child.stdin.take(), input) {
        // Ends with the process: a dead reader fails the write, its message says why.
        std::thread::spawn(move || input(stdin));
    }
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let reader = std::thread::spawn(move || read(stdout));
    let errors = std::thread::spawn(move || error_text(stderr));
    let deadline = Instant::now() + SEGMENT_TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("ffmpeg timed out".into());
            }
            None if cancel.load(Ordering::Relaxed) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("cancelled: the request went away".into());
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let out = reader.join().map_err(|_| "reader panicked".to_owned())?;
    let message = errors.join().unwrap_or_default();
    match (out, status.success()) {
        (Ok(out), true) => Ok(out),
        (Ok(_), false) => Err(format!("ffmpeg failed: {message}")),
        (Err(e), true) => Err(e),
        (Err(e), false) => Err(format!("{e} (ffmpeg failed: {message})")),
    }
}

/// What running playbacks share between their requests.
#[derive(Default)]
pub struct Rendered {
    /// Segments being cut or just cut.
    pub(crate) cuts: Cuts,
    /// Subtitles by playback, so a segment does not look for them again.
    subtitles: Mutex<VecDeque<(i64, ChoiceCell)>>,
    /// Films whose seekable places are being read right now, by file.
    scans: Mutex<HashMap<i64, ScanCell>>,
    /// Held while a whole film is read: two at once only make a disk slower, and nobody can pile
    /// them up by asking for many and leaving.
    whole_film: tokio::sync::Mutex<()>,
    /// Films whose pictures for the timeline are being made ahead.
    pub(crate) pictures: thumbnails::Ahead,
    /// Heads of the films played last, by file and its date.
    heads: Mutex<VecDeque<((i64, i64), HeadCell)>>,
}

type HeadCell = Arc<Mutex<Option<Arc<feed::Head>>>>;
type ChoiceCell = Arc<tokio::sync::OnceCell<Arc<Choice>>>;
type ScanCell = Arc<tokio::sync::OnceCell<Result<Vec<SeekPoint>, String>>>;

/// Sets the flag when the request's future is dropped, so its ffmpeg gets killed.
pub(crate) struct CancelOnDrop(pub(crate) Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Playbacks whose subtitles are kept; older ones have ended long ago.
const PLAYS_KEEP: usize = 32;

/// Entry for `key`, created and appended when missing; the oldest beyond `keep` are dropped.
fn entry<K: PartialEq, V: Clone + Default>(
    list: &Mutex<VecDeque<(K, V)>>,
    key: K,
    keep: usize,
) -> V {
    let mut list = list.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, value)) = list.iter().find(|(k, _)| *k == key) {
        return value.clone();
    }
    let value = V::default();
    list.push_back((key, value.clone()));
    while list.len() > keep {
        list.pop_front();
    }
    value
}

impl Rendered {
    fn scans(&self) -> std::sync::MutexGuard<'_, HashMap<i64, ScanCell>> {
        self.scans.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn segment_failed() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "segment_failed",
        "the segment could not be produced",
    )
}

/// Something the server reads a film from.
trait Film: Read + Seek {}
impl<T: Read + Seek> Film for T {}

/// The film for the server's own reading, from disk or while it downloads.
fn open(state: &AppState, file: &PlayableFile) -> std::io::Result<Box<dyn Film>> {
    let Some(download) = file.stream else {
        return Ok(Box::new(std::fs::File::open(&file.path)?));
    };
    let source = state.streams().source(state, download);
    let source = source.map_err(std::io::Error::other)?;
    Ok(Box::new(crate::usenet_stream::Cursor::new(state, source)))
}

/// Hands ffmpeg the film for the segment `index`, see [`feed`].
fn feeder(
    state: &AppState,
    file: &PlayableFile,
    segments: &[Segment],
    index: usize,
) -> impl FnOnce(ChildStdin) -> std::io::Result<()> + Send + use<> {
    let place = |s: &Segment| SeekPoint {
        time: s.start,
        pos: s.pos,
    };
    let before = index.checked_sub(1).map(|i| place(&segments[i]));
    let places = before.map(|before| (before, place(&segments[index])));
    let (state, file) = (state.clone(), file.clone());
    move |mut stdin| {
        let cell = entry(&state.rendered().heads, (file.id, file.mtime), PLAYS_KEEP);
        let mut kept = cell.lock().unwrap_or_else(|e| e.into_inner());
        let head = match &*kept {
            Some(head) => head.clone(),
            None => {
                let read = feed::Head::read(open(&state, &file)?)?;
                kept.insert(Arc::new(read)).clone()
            }
        };
        drop(kept);
        feed::feed(open(&state, &file)?, &head, places, &mut stdin)
    }
}

/// One segment, shared with everybody who asks for it (see [`cuts`]). Its init segment is kept with
/// the playback the first time.
fn cut(
    state: &AppState,
    file: &PlayableFile,
    play: &PlayRow,
    segments: &[Segment],
    index: usize,
) -> Result<Reader, ApiError> {
    let find = |index: u32| file.streams.iter().find(|s| s.index == index);
    let video = find(play.video_stream).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "unsupported_media",
            "video stream missing",
        )
    })?;
    let next = segments.get(index + 1).map(|s| s.start);
    let audio = play.audio_stream.and_then(find);
    let args = |way, audio| {
        let tracks = (video, audio);
        let transcoding = state.transcoding();
        segment_args(
            way,
            &segments[index],
            index == 0,
            next,
            play,
            tracks,
            transcoding,
        )
    };
    let path = input(state, file)?;
    let mut runs = Vec::new();
    // Without the film's sound where it has none: ffmpeg cannot begin every track it has nothing of.
    let ways = if audio.is_some() {
        vec![audio, None]
    } else {
        vec![None]
    };
    for audio in ways {
        let sound = audio.is_some();
        // Re-encoded pictures have to be decoded from a listed one on: ffmpeg finds that itself.
        if play.mode != Mode::VideoTranscode && file.container.contains("matroska") {
            let feeder: Feeder = Box::new(feeder(state, file, segments, index));
            runs.push(Run {
                args: args(Way::Fed, audio),
                feeder: Some(feeder),
                sound,
            });
        }
        runs.push(Run {
            args: args(Way::Itself(&path), audio),
            feeder: None,
            sound,
        });
    }
    let sound = audio.map(|audio| (play.clone(), audio.clone()));
    let span = (segments[index].start, next);
    let (state, play_id) = (state.clone(), play.id);
    let encodes = play.mode == Mode::VideoTranscode;
    let first_init = play.init.is_none();
    let rendered = state.rendered.clone();
    Ok(rendered.cuts.reader(play.id, index, move |cut, lane| {
        tokio::spawn(async move {
            let _turn = lane.turn(index, if encodes { 1 } else { 2 }).await;
            let _permit = match encodes {
                true => state.video_permits().acquire().await.ok(),
                false => None,
            };
            fn given_up(cut: &Cut) -> bool {
                cut.cancel().load(Ordering::Relaxed)
            }
            let result = if given_up(&cut) {
                Err("given up".to_owned())
            } else {
                let cut = cut.clone();
                let state = state.clone();
                let ffmpeg = state.transcoding().ffmpeg.clone();
                let keep = move |init: &[u8]| {
                    if first_init {
                        let _ = state.with_store(|s| s.set_init(play_id, init));
                    }
                };
                let work = tokio::task::spawn_blocking(move || {
                    let mut result = Err(String::new());
                    for run in runs {
                        result = produce(&ffmpeg, run, &cut, span, sound.clone(), keep.clone());
                        // A film that cannot be handed over in one pass: ffmpeg reads it itself.
                        if result.is_ok() || !cut.untouched() || given_up(&cut) {
                            break;
                        }
                    }
                    result
                });
                work.await.map_err(|e| e.to_string()).and_then(|r| r)
            };
            if let Err(e) = &result
                && !given_up(&cut)
            {
                let _ =
                    symaira_core_log::default_logger().warn(format!("segment {index} failed: {e}"));
            }
            cut.finish(result);
        });
    }))
}

/// One way to make a segment.
struct Run {
    args: Vec<String>,
    feeder: Option<Feeder>,
    /// With the film's sound.
    sound: bool,
}

/// Seconds a film may be without sound at the beginning or end of a segment before it gets silence
/// there: less goes unnoticed.
const QUIET: f64 = 1.0;

/// Runs ffmpeg for one segment and hands on each group of pictures as soon as it is written. The
/// segment starts at `start` and the following one at `next`, `None` for the last.
///
/// Some films show pictures for seconds before their sound begins or after it has ended. AVPlayer
/// goes by the sound: it skipped the beginning, and at the end it hung or stopped early
/// (2026-12-28). They get silence there.
fn produce(
    ffmpeg: &Path,
    run: Run,
    cut: &Arc<Cut>,
    (start, next): (f64, Option<f64>),
    sound: Option<(PlayRow, Stream)>,
    keep: impl Fn(&[u8]) + Send + 'static,
) -> Result<(), String> {
    let (sink, tool) = (cut.clone(), ffmpeg.to_owned());
    let (fed, sounds) = (run.feeder.is_some(), run.sound);
    drive_ffmpeg(ffmpeg, &run.args, run.feeder, cut.cancel(), move |out| {
        // Then ffmpeg was stopped: what is missing at the end is no silence.
        let given_up = || sink.cancel().load(Ordering::Relaxed);
        let silence = |from, to| {
            let args = sound
                .as_ref()
                .filter(|_| !given_up())
                .map(|(p, audio)| silence_args(from, to, p, audio));
            let Some(args) = args.flatten() else { return };
            let made = run_ffmpeg(&tool, &args, sink.cancel(), MAX_FFMPEG_OUTPUT);
            let part = made.and_then(|out| {
                let (_, mut part) = split_fmp4(&out)?;
                crate::fmp4::set_track(&mut part, 2)?;
                Ok(part)
            });
            match part {
                Ok(part) => sink.grow(part),
                Err(_) if given_up() => {}
                // The film plays without it, as described above.
                Err(e) => {
                    let _ = symaira_core_log::default_logger().warn(format!("no silence: {e}"));
                }
            }
        };
        let head = std::cell::RefCell::new((Vec::new(), Vec::new()));
        let init = |init: Vec<u8>| {
            let scales = crate::fmp4::timescales(&init)?;
            *head.borrow_mut() = (init, scales);
            Ok(())
        };
        // From where to where there are pictures, and up to where there is sound.
        let (mut seen, mut heard) = (None, None);
        let fragment = |part: Vec<u8>| {
            let (init, scales) = &mut *head.borrow_mut();
            let scale = |track| scales.iter().find(|(id, _)| *id == track).map(|(_, s)| *s);
            // Video is mapped first, so it is track 1.
            let video = scale(1).ok_or("no video track in init segment")?;
            let part = match next {
                Some(end) => crate::fmp4::trim_video_tail(&part, 1, video, end + TS_OFFSET)?,
                None => part,
            };
            let mut begins = None;
            for (track, from, to) in crate::fmp4::spans(&part)? {
                let ticks = f64::from(scale(track).unwrap_or(video));
                let [from, to] = [from, to].map(|t| t as f64 / ticks - TS_OFFSET);
                if track == 1 {
                    seen.get_or_insert((from.max(start), to)).1 = to;
                } else {
                    begins.get_or_insert(from);
                    heard = Some(to);
                }
            }
            // The first part has something of each track, unless there is nothing.
            if !init.is_empty() {
                let opens = seen.map_or(start, |(from, _)| from);
                let late = begins.is_some_and(|begins| begins - opens > QUIET);
                // What the server hands over could lack it, ffmpeg looks for it in the whole film.
                if sounds && (begins.is_none() || late && fed) {
                    return Err("no sound here".into());
                }
                // Without packets ffmpeg describes some tracks wrongly.
                let init = std::mem::take(init);
                if begins.is_some() || sound.is_none() {
                    keep(&init);
                    sink.begin(init);
                }
                if let Some(begins) = begins.filter(|_| late) {
                    silence(opens, begins);
                }
            }
            if !part.is_empty() {
                sink.grow(part);
            }
            Ok(())
        };
        crate::fmp4::read_fragments(out, MAX_FFMPEG_OUTPUT, init, fragment)?;
        if let Some((opens, to)) = seen {
            let end = next.unwrap_or(to);
            if heard.is_none_or(|heard| end - heard > QUIET) {
                silence(heard.unwrap_or(opens), end);
            }
        }
        Ok(())
    })
}

/// The player is at segment `index`: cuts it and the next ones, one after the other.
fn cut_ahead(
    state: &AppState,
    file: &PlayableFile,
    play: &PlayRow,
    segments: Vec<Segment>,
    index: usize,
) {
    let to = cuts::ahead_to(&segments, index);
    let (st, file, row) = (state.clone(), file.clone(), play.clone());
    let work = move |mut held: BTreeMap<usize, Reader>| {
        let task = tokio::spawn(async move {
            for i in index..=to {
                let reader = match held.remove(&i) {
                    Some(reader) => Ok(reader),
                    None => cut(&st, &file, &row, &segments, i),
                };
                let Ok(reader) = reader else { break };
                if reader.whole().await.is_err() {
                    break;
                }
            }
            drop(held);
            // The next request of the player ends this wait.
            tokio::time::sleep(cuts::IDLE).await;
            st.rendered().cuts.sweep();
        });
        task.abort_handle()
    };
    state.rendered().cuts.ahead(play.id, index..=to, work);
}

/// A segment for the player, from its first pictures on.
async fn segment(cut: Reader) -> Result<Response, ApiError> {
    cut.ready().await.map_err(|_| segment_failed())?;
    let size = cut.size();
    let mut response = axum::body::Body::from_stream(Blocks(cut.body())).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("video/iso.segment"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(size) = size {
        headers.insert(header::CONTENT_LENGTH, size.into());
    }
    Ok(response)
}

/// Which bytes to send for a `Range` header value: `(start, end, partial)`, `None` when
/// unsatisfiable. Without a range or with an open end at most [`RANGE_CHUNK`] goes out.
pub fn served_range(range: Option<&str>, size: u64) -> Option<(u64, u64, bool)> {
    let Some(value) = range else {
        return Some(if size <= RANGE_CHUNK {
            (0, size.saturating_sub(1), false)
        } else {
            (0, RANGE_CHUNK - 1, true)
        });
    };
    let (start, end) = parse_range(value, size)?;
    let open = value
        .strip_prefix("bytes=")
        .and_then(|s| s.split(',').next())
        .is_some_and(|s| s.trim().ends_with('-'));
    Some(if open {
        (start, end.min(start + RANGE_CHUNK - 1), true)
    } else {
        (start, end, true)
    })
}

/// A response body handed over in blocks as they come.
struct Blocks(tokio::sync::mpsc::Receiver<std::io::Result<axum::body::Bytes>>);

impl futures_core::Stream for Blocks {
    type Item = std::io::Result<axum::body::Bytes>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// Bytes `start..=end` of a file, read on the blocking pool.
fn file_range(mut f: impl Read + Seek + Send + 'static, start: u64, end: u64) -> Blocks {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        if let Err(e) = f.seek(SeekFrom::Start(start)) {
            let _ = tx.blocking_send(Err(e));
            return;
        }
        let mut left = end + 1 - start;
        while left > 0 {
            let mut buf = vec![0u8; READ_BLOCK.min(left as usize)];
            let item = f.read_exact(&mut buf).map(|()| buf.into());
            let failed = item.is_err();
            // The player went away when the receiver is gone.
            if tx.blocking_send(item).is_err() || failed {
                return;
            }
            left -= READ_BLOCK.min(left as usize) as u64;
        }
    });
    Blocks(rx)
}

/// What ffmpeg reads: the file, or the loopback URL of a film still downloading (D99).
fn input(state: &AppState, file: &PlayableFile) -> Result<PathBuf, ApiError> {
    match file.stream {
        None => Ok(file.path.clone()),
        Some(d) => state
            .streams()
            .url(state, d)
            .map(PathBuf::from)
            .map_err(ApiError::internal),
    }
}

/// Direct play with byte ranges, streamed from disk or from a film still downloading.
async fn direct(
    state: &AppState,
    file: &PlayableFile,
    token: String,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let mime = if file.container.contains("mp4") || file.container.contains("mov") {
        "video/mp4"
    } else {
        "application/octet-stream"
    };
    let Some(download) = file.stream else {
        let seen = Some((state.clone(), token));
        return serve_file_seen(file.path.clone(), file.size, mime, headers, seen).await;
    };
    let st = state.clone();
    let source = tokio::task::spawn_blocking(move || st.streams().source(&st, download))
        .await
        .map_err(ApiError::internal)?
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, "file_unreadable", e))?;
    let size = source.size;
    let source = crate::usenet_stream::Cursor::new(state, source);
    serve_reader(
        Seen::new(source, Some((state.clone(), token))),
        size,
        mime,
        headers,
    )
}

/// A file from disk with byte ranges (direct play, books and audiobooks).
pub(crate) async fn serve_file(
    path: std::path::PathBuf,
    size: u64,
    mime: &'static str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    serve_file_seen(path, size, mime, headers, None).await
}

/// How often a running transfer says that its playback goes on.
const SEEN_EVERY: Duration = Duration::from_secs(30);

/// A film may go out in one long answer: while it is read the playback is checked and counted like
/// one that asks for piece after piece, and the transfer ends when it may not go on.
struct Seen<R> {
    inner: R,
    play: Option<(AppState, String)>,
    at: Instant,
}

impl<R> Seen<R> {
    fn new(inner: R, play: Option<(AppState, String)>) -> Self {
        Self {
            inner,
            play,
            at: Instant::now(),
        }
    }
}

impl<R: Read> Read for Seen<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some((state, token)) = &self.play
            && self.at.elapsed() >= SEEN_EVERY
        {
            self.at = Instant::now();
            let admitted = state.with_store(|s| admit(s, token).map(|_| ()));
            if !matches!(admitted, Ok(Ok(()))) {
                return Err(std::io::Error::other("the playback may not go on"));
            }
        }
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Seen<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(to)
    }
}

async fn serve_file_seen(
    path: std::path::PathBuf,
    size: u64,
    mime: &'static str,
    headers: &HeaderMap,
    play: Option<(AppState, String)>,
) -> Result<Response, ApiError> {
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    if served_range(range, size).is_none() {
        // Answered without opening the file.
        return serve_reader(std::io::Cursor::new(Vec::new()), size, mime, headers);
    }
    let unreadable = |_| {
        ApiError::new(
            StatusCode::CONFLICT,
            "file_unreadable",
            "the file cannot be read",
        )
    };
    let f = tokio::task::spawn_blocking(move || std::fs::File::open(path))
        .await
        .map_err(ApiError::internal)?
        .map_err(unreadable)?;
    serve_reader(Seen::new(f, play), size, mime, headers)
}

/// Byte ranges of any seekable source.
fn serve_reader(
    f: impl Read + Seek + Send + 'static,
    size: u64,
    mime: &'static str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let Some((start, end, partial)) = served_range(range, size) else {
        let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
            response.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        return Ok(response);
    };
    let mut response = axum::body::Body::from_stream(file_range(f, start, end)).into_response();
    let h = response.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&(end + 1 - start).to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    if partial {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")) {
            response.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    Ok(response)
}

/// `bytes=a-b`, `bytes=a-`, `bytes=-n`; `None` when unsatisfiable. Multiple ranges use the first.
pub fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let spec = value.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if size == 0 {
        return None;
    }
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (size.saturating_sub(n.min(size)), size - 1)
        }
        (a, "") => (a.parse().ok()?, size - 1),
        (a, b) => (a.parse().ok()?, b.parse::<u64>().ok()?.min(size - 1)),
    };
    (start <= end && start < size).then_some((start, end))
}

#[cfg(all(test, unix))]
mod flow {
    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use symmedia_domain::permissions::Template;

    use crate::accounts::AccountKind;
    use crate::auth;
    use crate::server::testing::*;
    use crate::server::{AppState, router};

    const SAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/keyframes_2s.mkv"
    );

    fn tools_present() -> bool {
        ["ffmpeg", "ffprobe"].iter().all(|t| {
            std::process::Command::new(t)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(app, request(method, uri, Some(token), body)).await
    }

    async fn get_bytes(app: &Router, uri: &str) -> (StatusCode, Vec<u8>, String) {
        use http_body_util::BodyExt;
        let response = send_raw(app, get_req(uri)).await;
        let status = response.status();
        let kind = response
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, body, kind)
    }

    fn login(state: &AppState, account: i64) -> String {
        let token = auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(account, &token))
            .unwrap()
            .unwrap();
        token
    }

    /// Pictures over the timeline (D126): only the apps' player gets them, each at the time of its
    /// segment, and they are kept for the next one.
    #[tokio::test(flavor = "multi_thread")]
    async fn pictures_for_the_timeline() {
        let encoder = super::detect_encoder("ffmpeg".as_ref());
        if !tools_present() || encoder.is_none() {
            eprintln!("SKIPPED pictures_for_the_timeline: no ffmpeg with an H.264 encoder");
            return;
        }
        let (_dir, state) = state();
        let data = tempfile::tempdir().unwrap();
        let state = state
            .with_ffprobe("ffprobe".into())
            .with_data_dir(data.path().to_owned())
            .with_transcoding(super::Transcoding {
                encoder,
                ..Default::default()
            });
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        std::fs::copy(SAMPLE, media.path().join("Film (2020).mkv")).unwrap();
        let (_, created) = call(
            &app,
            "POST",
            "/api/v1/libraries",
            &owner,
            json!({"name": "Filme", "kind": "movie", "path": media.path()}),
        )
        .await;
        let library = created["id"].as_i64().unwrap();
        crate::server::testing::scan(&app, &state, &owner, library).await;
        let files = format!("/api/v1/libraries/{library}/files");
        let (_, files) = call(&app, "GET", &files, &owner, json!(null)).await;
        let file = files["files"][0]["id"].as_i64().unwrap();
        let play = async |subtitles: &str| {
            let device = json!({"video": ["h264"], "audio": ["aac"], "subtitles": subtitles});
            let body = json!({"file_id": file, "capabilities": device});
            let (_, play) = call(&app, "POST", "/api/v1/playback", &owner, body).await;
            let url = play["url"].as_str().unwrap().to_owned();
            let (_, master, _) = get_bytes(&app, &url).await;
            let base = url.rsplit_once('/').unwrap().0.to_owned();
            (base, String::from_utf8(master).unwrap())
        };

        let (_, download) = play("own").await;
        assert!(!download.contains("I-FRAME"), "{download}");
        let (base, master) = play("all").await;
        assert!(master.contains("#EXT-X-I-FRAME-STREAM-INF:") && master.contains("URI=\"t.m3u8\""));
        let (_, list, _) = get_bytes(&app, &format!("{base}/t.m3u8")).await;
        let list = String::from_utf8(list).unwrap();
        assert!(list.contains("#EXT-X-I-FRAMES-ONLY\n#EXT-X-MAP:URI=\"t.mp4\""));
        assert!(
            list.contains("\nt1.m4s\n") && !list.contains("t2.m4s"),
            "{list}"
        );
        let (status, init, _) = get_bytes(&app, &format!("{base}/t.mp4")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, picture, kind) = get_bytes(&app, &format!("{base}/t1.m4s")).await;
        assert_eq!(
            (status, kind.as_str()),
            (StatusCode::OK, "video/iso.segment")
        );
        let whole = media.path().join("picture.mp4");
        std::fs::write(&whole, [init, picture].concat()).unwrap();
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-of", "csv=p=0"])
            .args(["-show_entries", "packet=pts_time:stream=codec_name,width"])
            .arg(&whole)
            .output()
            .unwrap();
        // Two segments of 4 s share a picture, everything the server cuts is 10 s later.
        let probe = String::from_utf8_lossy(&probe.stdout).into_owned();
        assert_eq!(
            probe.split_whitespace().collect::<Vec<_>>(),
            ["18.000000", "h264,480"]
        );
        let (status, _, _) = get_bytes(&app, &format!("{base}/t2.m4s")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let kept = std::fs::read_dir(data.path().join("thumbnails")).unwrap();
        let kept = kept.flatten().next().unwrap().path();
        for name in ["init.mp4", "0.m4s", "1.m4s"] {
            assert!(kept.join(name).is_file(), "{name}");
        }
    }

    /// Real segments of four films, together they are the film: every picture and every packet of
    /// sound once and at its time. The pictures of the HEVC ones refer deep and across groups; in
    /// one of them the sound ends early, another has some only in its last segment. The H.264 one
    /// has clusters that begin with more than half a second of sound, and sound only from the
    /// middle of its second segment to the middle of its third. Where there is none they get
    /// silence.
    #[tokio::test(flavor = "multi_thread")]
    async fn segments_are_the_film() {
        if !tools_present() {
            eprintln!("SKIPPED segments_are_the_film: ffmpeg and ffprobe not on PATH");
            return;
        }
        type Track = Vec<(i64, String)>;
        let packets = |file: &super::Path, later: f64| -> [Track; 2] {
            let probe = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-of", "json", "-show_data_hash", "md5"])
                .args(["-show_entries", "packet=stream_index,pts_time,data_hash"])
                .arg(file)
                .output()
                .unwrap();
            let probe: Value = serde_json::from_slice(&probe.stdout).unwrap();
            let mut tracks = [Vec::new(), Vec::new()];
            for p in probe["packets"].as_array().unwrap() {
                let time: f64 = p["pts_time"].as_str().unwrap().parse().unwrap();
                let ms = ((time - later) * 1000.0).round() as i64;
                let hash = p["data_hash"].as_str().unwrap().to_owned();
                tracks[p["stream_index"].as_u64().unwrap() as usize].push((ms, hash));
            }
            tracks
        };
        let hashes =
            |track: &Track| -> Vec<String> { track.iter().map(|(_, hash)| hash.clone()).collect() };
        // Filter for the sound, pictures, packets of sound and seconds without any. The filters
        // cut inside a packet of 32 ms: at a border, versions of ffmpeg round differently.
        let films = [
            ("hevc_open_gop.mkv", "hevc", "null", (336, 438), 0),
            (
                "hevc_open_gop.mkv",
                "hevc",
                "noise=drop=gte(pts*tb\\,8.01)",
                (336, 251),
                6,
            ),
            (
                "hevc_open_gop.mkv",
                "hevc",
                "noise=drop=lt(pts*tb\\,12.01)",
                (336, 62),
                12,
            ),
            ("h264_late_sound.mkv", "h264", "null", (384, 157), 11),
        ];
        for (name, video, filter, count, without) in films {
            let (_dir, state) = state();
            let state = state.with_ffprobe("ffprobe".into());
            let app = router(state.clone());
            let owner = owner_token(&app).await;
            let media = tempfile::tempdir().unwrap();
            let fixtures = super::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
            let film = media.path().join("Film (2020).mkv");
            if filter == "null" {
                std::fs::copy(fixtures.join(name), &film).unwrap();
            } else {
                let made = std::process::Command::new("ffmpeg")
                    .args(["-nostdin", "-v", "error", "-i"])
                    .arg(fixtures.join(name))
                    .args(["-map", "0", "-c", "copy", "-bsf:a", filter])
                    .arg(&film)
                    .status();
                assert!(made.unwrap().success());
            }
            let library = json!({"name": "Filme", "kind": "movie", "path": media.path()});
            let (_, created) = call(&app, "POST", "/api/v1/libraries", &owner, library).await;
            let library = created["id"].as_i64().unwrap();
            crate::server::testing::scan(&app, &state, &owner, library).await;
            let files = format!("/api/v1/libraries/{library}/files");
            let (_, files) = call(&app, "GET", &files, &owner, json!(null)).await;
            let file = &files["files"][0]["id"];
            let watch = async |sound: &str| {
                let device = json!({"video": [video], "audio": [sound]});
                let body = json!({"file_id": file, "capabilities": device});
                let (_, play) = call(&app, "POST", "/api/v1/playback", &owner, body).await;
                let copied = sound == "ac3";
                let mode = if copied { "remux" } else { "audio_transcode" };
                assert_eq!(play["mode"], mode, "{play}");
                let base = play["url"].as_str().unwrap().rsplit_once('/').unwrap().0;
                let (_, init, _) = get_bytes(&app, &format!("{base}/init.mp4")).await;
                let mut film = [Vec::new(), Vec::new()];
                // From the end, as after jumps: each cut stands alone.
                for n in (0..4).rev() {
                    let (status, segment, _) = get_bytes(&app, &format!("{base}/{n}.m4s")).await;
                    assert_eq!(status, StatusCode::OK, "{name} {sound} {n}");
                    let whole = media.path().join("segment.mp4");
                    std::fs::write(&whole, [&init[..], &segment].concat()).unwrap();
                    for (track, part) in film.iter_mut().zip(packets(&whole, super::TS_OFFSET)) {
                        track.splice(0..0, part);
                    }
                }
                // Sound from the first picture to the last, one packet after the other.
                let mut times: Vec<i64> = film[1].iter().map(|(time, _)| *time).collect();
                times.insert(0, -50);
                times.push(film[0].iter().map(|(time, _)| *time).max().unwrap() + 50);
                let steps = times.windows(2).map(|w| w[1] - w[0]);
                let holes: Vec<_> = steps.filter(|step| !(1..300).contains(step)).collect();
                assert!(holes.is_empty(), "{name} {sound}: {holes:?} in {times:?}");
                film
            };
            let source = packets(&film, 0.0);
            assert_eq!((source[0].len(), source[1].len()), count, "{name}");
            let own_and_silence = |film: &[Track; 2]| {
                let (own, silence): (Track, Track) =
                    film[1].iter().cloned().partition(|p| source[1].contains(p));
                assert_eq!(own, source[1], "{name}");
                // Packets of 32 ms. A silence lacks less than one at each end, and the last one
                // goes to where the pictures are decoded, a little before they are shown.
                let made = silence.len() as i64 * 32;
                assert!(
                    (0..400).contains(&(without * 1000 - made)),
                    "{name}: {made} ms"
                );
            };
            for sound in ["ac3", "flac", "aac"] {
                let fed = watch(sound).await;
                assert_eq!(fed[0], source[0], "{name} {sound}");
                if sound == "ac3" {
                    own_and_silence(&fed);
                }
            }

            // An index that leads nowhere: ffmpeg reads the file itself.
            let points: String = state
                .with_store(|s| {
                    s.conn()
                        .query_row("SELECT points FROM seek_index", [], |r| r.get(0))
                })
                .unwrap()
                .unwrap();
            let mut points: Vec<super::SeekPoint> = serde_json::from_str(&points).unwrap();
            points.iter_mut().for_each(|p| p.pos += 1);
            let points = serde_json::to_string(&points).unwrap();
            let sql = "UPDATE seek_index SET points = ?1";
            state
                .with_store(|s| s.conn().execute(sql, [points]))
                .unwrap()
                .unwrap();
            // It guesses the times of the first pictures when it enters at a listed one.
            let itself = watch("ac3").await;
            assert_eq!(hashes(&itself[0]), hashes(&source[0]), "{name}");
            own_and_silence(&itself);
        }
    }

    /// Phase 7 with real ffmpeg on a real (generated) Matroska file: decision, own playlists,
    /// segments, progress, stream limit and the per-segment token check (R09 to R11, R51, R53).
    #[tokio::test(flavor = "multi_thread")]
    async fn playback_flow_with_real_ffmpeg() {
        if !tools_present() {
            eprintln!("SKIPPED playback_flow_with_real_ffmpeg: ffmpeg and ffprobe not on PATH");
            return;
        }
        let (_dir, state) = state();
        let state = state.with_ffprobe("ffprobe".into());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let film = media.path().join("Film (2020)");
        std::fs::create_dir_all(&film).unwrap();
        std::fs::copy(SAMPLE, film.join("Film.mkv")).unwrap();
        std::fs::write(
            film.join("Film.de.srt"),
            "1\n00:00:03,000 --> 00:00:09,000\nGrüße\n",
        )
        .unwrap();
        let (_, created) = call(&app, "POST", "/api/v1/libraries", &owner,
            json!({"name": "Filme", "kind": "movie", "path": media.path(), "preferred_languages": ["ger"]})).await;
        let library = created["id"].as_i64().unwrap();
        crate::server::testing::scan(&app, &state, &owner, library).await;
        let (_, files) = call(
            &app,
            "GET",
            &format!("/api/v1/libraries/{library}/files"),
            &owner,
            json!(null),
        )
        .await;
        let file = files["files"][0]["id"].as_i64().unwrap();

        // A device without HLS cannot take a Matroska file.
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/playback",
            &owner,
            json!({"file_id": file, "capabilities": {"hls": false}}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["details"]["reason"], "needs_hls");

        let (status, play) = call(
            &app,
            "POST",
            "/api/v1/playback",
            &owner,
            json!({"file_id": file, "capabilities": {"video": ["h264"], "audio": ["aac"]}}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{play}");
        assert_eq!(
            (play["mode"].as_str(), play["reason"].as_str()),
            (Some("remux"), Some("container_matroska"))
        );
        let base = play["url"]
            .as_str()
            .unwrap()
            .trim_end_matches("master.m3u8")
            .to_owned();
        assert_eq!(
            (&play["subtitles"], &play["subtitle"]),
            (&json!([]), &json!(null)),
            "a device that does not ask gets no subtitles"
        );

        let (status, master, kind) = get_bytes(&app, &format!("{base}master.m3u8")).await;
        assert_eq!(
            (status, kind.as_str()),
            (StatusCode::OK, "application/vnd.apple.mpegurl")
        );
        let master = String::from_utf8(master).unwrap();
        assert!(
            master.contains("CODECS=\"avc1.4D000B,mp4a.40.2\",RESOLUTION=160x90"),
            "{master}"
        );
        let (_, media_pl, _) = get_bytes(&app, &format!("{base}media.m3u8")).await;
        let media_pl = String::from_utf8(media_pl).unwrap();
        assert!(
            media_pl.contains("#EXTINF:4.000,\n0.m4s\n#EXTINF:4.000,\n1.m4s\n#EXTINF:2.021,\n2.m4s\n#EXT-X-ENDLIST"),
            "{media_pl}"
        );
        let (status, init, _) = get_bytes(&app, &format!("{base}init.mp4")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&init[4..8], b"ftyp");
        for n in 0..3 {
            let (status, seg, kind) = get_bytes(&app, &format!("{base}{n}.m4s")).await;
            assert_eq!(
                (status, kind.as_str()),
                (StatusCode::OK, "video/iso.segment")
            );
            assert_eq!(&seg[4..8], b"moof");
            // MSE players reject negative decode times (B-frames, AAC priming) as huge values.
            let spans = crate::fmp4::spans(&seg).unwrap();
            assert!(
                !spans.is_empty() && spans.iter().all(|(_, from, to)| (0..*to).contains(from)),
                "segment {n}: {spans:?}"
            );
        }
        let (status, _, _) = get_bytes(&app, &format!("{base}3.m4s")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // The subtitle file beside the film (R12): offered to devices that ask for subtitles, cut
        // like the video, and not on by itself.
        assert!(!master.contains("EXT-X-MEDIA"), "{master}");
        let (_, play) = call(
            &app,
            "POST",
            "/api/v1/playback",
            &owner,
            json!({"file_id": file, "capabilities": {"video": ["h264"], "audio": ["aac"], "subtitles": "all"}}),
        )
        .await;
        let url = play["url"].as_str().unwrap();
        assert!(url.ends_with("/master-all.m3u8"), "{url}");
        let base = url.trim_end_matches("master-all.m3u8").to_owned();
        let (_, master, _) = get_bytes(&app, url).await;
        let master = String::from_utf8(master).unwrap();
        assert_eq!(
            play["subtitles"],
            json!([{"id": 1000, "language": "de", "name": "German", "forced": false, "sdh": false}])
        );
        assert_eq!(play["subtitle"], json!(null));
        assert!(
            master.contains("NAME=\"German\",LANGUAGE=\"de\",DEFAULT=NO,AUTOSELECT=YES,FORCED=NO,URI=\"s1000.m3u8\"")
                // The picture was looked at and carries no captions (#81).
                && master.contains(",SUBTITLES=\"subs\",CLOSED-CAPTIONS=NONE\n"),
            "{master}"
        );
        let (_, list, _) = get_bytes(&app, &format!("{base}s1000.m3u8")).await;
        let list = String::from_utf8(list).unwrap();
        assert!(
            list.contains("#EXTINF:4.000,\ns1000-1.vtt\n#EXTINF:2.021,\ns1000-2.vtt\n"),
            "{list}"
        );
        for n in 0..3 {
            let (status, text, kind) = get_bytes(&app, &format!("{base}s1000-{n}.vtt")).await;
            assert_eq!(
                (status, kind.as_str()),
                (StatusCode::OK, "text/vtt; charset=utf-8")
            );
            let text = String::from_utf8(text).unwrap();
            assert!(
                text.starts_with("WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n")
                    && text.contains("00:00:03.000 --> 00:00:09.000\nGrüße"),
                "segment {n}: {text}"
            );
        }
        for missing in ["s1000-3.vtt", "s7.m3u8", "s7-0.vtt", "s1000.vtt"] {
            let (status, _, _) = get_bytes(&app, &format!("{base}{missing}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        }
        // Text that is gone does not stop the picture.
        std::fs::remove_file(film.join("Film.de.srt")).unwrap();
        let (status, text, _) = get_bytes(&app, &format!("{base}s1000-0.vtt")).await;
        assert_eq!(
            (status, text.as_slice()),
            (StatusCode::OK, b"WEBVTT\n".as_slice())
        );

        // Progress and "continue watching" for the active profile (R11).
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/progress",
            &owner,
            json!({"file_id": file, "position": -1}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/progress",
            &owner,
            json!({"file_id": file, "position": 4.5, "duration": 10.0}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, again) = call(
            &app,
            "POST",
            "/api/v1/playback",
            &owner,
            json!({"file_id": file, "capabilities": {"video": ["h264"], "audio": ["aac"]}}),
        )
        .await;
        assert_eq!(again["resume"]["position"], 4.5);
        // The new playback of this device replaced the old one.
        let (status, _, _) = get_bytes(&app, &format!("{base}0.m4s")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Stream limit across devices (R51), and a lock ends the stream at the next segment (R53).
        let mut set = Template::WatchOnly.permission_set();
        set.streams_max = Some(1);
        let guest = state
            .with_store(|s| s.create_account("Gast", AccountKind::Guest, "x", &set))
            .unwrap()
            .unwrap();
        let (phone, tv) = (login(&state, guest), login(&state, guest));
        let body = json!({"file_id": file, "capabilities": {"video": ["h264"], "audio": ["aac"]}});
        let (status, first) = call(&app, "POST", "/api/v1/playback", &phone, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, refused) = call(&app, "POST", "/api/v1/playback", &tv, body.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(refused["error"]["code"], "stream_limit_reached");
        let guest_base = first["url"]
            .as_str()
            .unwrap()
            .trim_end_matches("master.m3u8")
            .to_owned();
        let (status, _, _) = get_bytes(&app, &format!("{guest_base}0.m4s")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/accounts/{guest}/disable"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        for name in ["1.m4s", "s1000.m3u8"] {
            let (status, _, _) = get_bytes(&app, &format!("{guest_base}{name}")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}");
        }

        // Ending a playback is final.
        let token = again["playback"].as_str().unwrap();
        let (status, _) = call(
            &app,
            "DELETE",
            &format!("/api/v1/playback/{token}"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = get_bytes(&app, &format!("/api/v1/stream/{token}/master.m3u8")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // The continue list knows only matched titles; this test has no metadata source.
        let (status, items) = call(&app, "GET", "/api/v1/continue", &owner, json!(null)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(items["items"].as_array().unwrap().is_empty());
    }

    /// R51: devices of a watch session that is over count one by one again, a stream that comes
    /// back after a long pause asks for its place, and a right taken away ends a transcode.
    #[tokio::test]
    async fn the_stream_limit_holds_after_a_session_and_a_pause() {
        let (dir, state) = state();
        let app = router(state.clone());
        owner_token(&app).await;
        let mut set = Template::WatchOnly.permission_set();
        set.streams_max = Some(1);
        assert!(!set.has(super::Permission::PlayTranscode));
        let guest = state
            .with_store(|s| s.create_account("Gast", AccountKind::Guest, "x", &set))
            .unwrap()
            .unwrap();
        let devices = [login(&state, guest), login(&state, guest)];
        let hashes = devices.each_ref().map(|t| auth::token_hash(t));
        let now = auth::now();
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (2, 'Filme', 'movie', '{dir}', 1);
                     INSERT INTO title (id, kind, name, created_at, updated_at) VALUES (2, 'movie', 'Film', 1, 1);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, container, duration,
                        streams, scanned_at, title_id, match_state) VALUES
                        (21, 2, 'film.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 2, 'matched');
                     INSERT INTO watch_session (id, account_id, file_id, title_id, host_profile_id,
                        join_code_hash, join_code_expires_at, updated_at, expires_at)
                        SELECT 7, {guest}, 21, 2, MIN(id), 'x', 0, 0, {later} FROM profile;
                     INSERT INTO play_session (token_hash, session_hash, account_id, file_id, mode, reason,
                        video_stream, started_at, last_seen_at, watch_session_id) VALUES
                        ('{t0}', '{h0}', {guest}, 21, 'video_transcode', '', 0, 1, {now}, 7),
                        ('{t1}', '{h1}', {guest}, 21, 'remux', '', 0, 1, {now}, 7);",
                    dir = dir.path().display(),
                    later = now + 600,
                    t0 = auth::token_hash("first"),
                    t1 = auth::token_hash("second"),
                    h0 = hashes[0],
                    h1 = hashes[1],
                ))
            })
            .unwrap()
            .unwrap();
        let count = |session: Option<i64>| {
            state
                .with_store(|s| {
                    s.active_streams(guest, "third", session, i64::MAX, now)
                        .unwrap()
                })
                .unwrap()
        };
        let set = |sql: &str| {
            state
                .with_store(|s| s.conn().execute(sql, []).unwrap())
                .unwrap();
        };
        assert_eq!((count(None), count(Some(7))), (1, 0));
        set("UPDATE watch_session SET expires_at = 1");
        assert_eq!((count(None), count(Some(7))), (2, 2));
        set("UPDATE watch_session SET expires_at = 1 << 40, state = 'ended'");
        assert_eq!((count(None), count(Some(7))), (2, 2));

        set("UPDATE play_session SET watch_session_id = NULL");
        let get = async |token: &str| {
            let uri = format!("/api/v1/stream/{token}/master.m3u8");
            {
                let (status, body, _) = get_bytes(&app, &uri).await;
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                (
                    status,
                    body["error"]["code"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            }
        };
        assert_eq!(
            get("first").await.0,
            StatusCode::FORBIDDEN,
            "no right to transcode"
        );
        // The film has no streams here, which is another error than the limit.
        assert_eq!(get("second").await.1, "unsupported_media", "it is running");
        set("UPDATE play_session SET last_seen_at = last_seen_at - 600 WHERE mode = 'remux'");
        assert_eq!(
            get("second").await.1,
            "stream_limit_reached",
            "another one plays"
        );
        set("UPDATE play_session SET ended_at = 1 WHERE mode = 'video_transcode'");
        assert_ne!(get("second").await.1, "stream_limit_reached");

        // The session they shared is over while both play: the first one keeps the place.
        set(
            "UPDATE play_session SET mode = 'remux', ended_at = NULL, watch_session_id = 7,
                last_seen_at = unixepoch()",
        );
        for _ in 0..2 {
            assert_eq!(get("second").await.1, "stream_limit_reached");
            assert_eq!(get("first").await.1, "unsupported_media");
        }

        // Two such sessions at once: the places go to whoever began first, whoever asks first.
        let mut two = Template::WatchOnly.permission_set();
        two.streams_max = Some(2);
        let allow = |rights: &symmedia_domain::permissions::PermissionSet| {
            state
                .with_store(|s| s.update_account(guest, rights, None).unwrap())
                .unwrap();
        };
        allow(&two);
        for n in [3, 4] {
            let sql = format!(
                "INSERT INTO play_session (token_hash, session_hash, account_id, file_id, mode,
                    reason, video_stream, started_at, last_seen_at, watch_session_id)
                 VALUES ('{}', '{}', {guest}, 21, 'remux', '', 0, 1, unixepoch(), 8)",
                auth::token_hash(&format!("play{n}")),
                auth::token_hash(&login(&state, guest)),
            );
            set(
                "INSERT OR IGNORE INTO watch_session (id, account_id, file_id, title_id,
                    host_profile_id, join_code_hash, join_code_expires_at, updated_at, expires_at)
                 SELECT 8, account_id, file_id, title_id, host_profile_id, 'y', 0, 0, 1
                 FROM watch_session WHERE id = 7",
            );
            set(&sql);
        }
        set(
            "UPDATE play_session SET watch_session_id = 7, last_seen_at = unixepoch()
             WHERE watch_session_id IS NULL",
        );
        for (token, place) in [
            ("play4", false),
            ("second", true),
            ("play3", false),
            ("first", true),
        ] {
            let refused = get(token).await.1 == "stream_limit_reached";
            assert_eq!(!refused, place, "{token}");
        }
        set("DELETE FROM play_session WHERE watch_session_id = 8");
        two.streams_max = Some(1);
        allow(&two);

        set("UPDATE play_session SET watch_session_id = 7");
        assert_eq!(get("first").await.1, "unsupported_media");

        // A long answer keeps its playback counted, and ends with it.
        let transfer = |token: &str| {
            super::Seen::new(std::io::repeat(1), Some((state.clone(), token.to_owned())))
        };
        let mut film = transfer("first");
        let mut other = transfer("second");
        other.at = std::time::Instant::now() - super::SEEN_EVERY;
        assert!(
            std::io::Read::read(&mut other, &mut [0; 8]).is_err(),
            "no place for it"
        );
        let mut read = |state: &AppState| {
            film.at = std::time::Instant::now() - super::SEEN_EVERY;
            let ok = std::io::Read::read(&mut film, &mut [0; 8]).is_ok();
            let play = state
                .with_store(|s| s.play_by_token("first").unwrap())
                .unwrap();
            (ok, play.map(|p| p.last_seen_at >= now))
        };
        set("UPDATE play_session SET last_seen_at = 5");
        assert_eq!(read(&state), (true, Some(true)));

        // A lower limit for playing from outside ends what was chosen for the old one.
        let mut rights = Template::WatchOnly.permission_set();
        let mut limit = |kbps: u32| {
            rights.bitrate_remote_max_kbps = Some(kbps);
            state
                .with_store(|s| s.update_account(guest, &rights, None).unwrap())
                .unwrap();
        };
        limit(4000);
        assert_eq!(read(&state), (true, Some(true)), "it plays at home");
        set("UPDATE play_session SET remote = 1");
        limit(8000);
        assert_eq!(read(&state), (true, Some(true)), "more is fine");
        limit(2000);
        assert_eq!(read(&state), (false, None));
    }

    #[test]
    fn errors_do_not_name_the_address_of_a_download() {
        let text = "[in#0 @ 0x1] Error opening input http://127.0.0.1:41234/se/cret/film.mkv: End\n\
                    Error opening 'http://127.0.0.1:41234/se/cret/film.mkv'.";
        let clean = super::error_text(text.as_bytes());
        assert_eq!(
            clean,
            "[in#0 @ 0x1] Error opening input [download] End\nError opening '[download]'."
        );
        assert_eq!(super::error_text(&b"no address"[..]), "no address");
    }

    /// What a device kept while it was offline arrives late: a newer place stays, and a film seen
    /// to the end in between counts from the moment it was seen.
    #[tokio::test]
    async fn a_place_kept_offline_arrives_with_its_time() {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (2, 'Filme', 'movie', '{}', 1);
                     INSERT INTO title (id, kind, name, created_at, updated_at, authors) VALUES (2, 'movie', 'Film', 1, 1, '[]');
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, container, duration,
                        streams, scanned_at, title_id, match_state) VALUES
                        (21, 2, 'film.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 2, 'matched');",
                    dir.path().display()
                ))
            })
            .unwrap()
            .unwrap();
        let now = crate::auth::now();
        let send = async |position: f64, at: i64| {
            let body = json!({"file_id": 21, "position": position, "duration": 600.0, "at": at});
            let (status, _) = call(&app, "PUT", "/api/v1/progress", &owner, body).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            let (_, film) = call(&app, "GET", "/api/v1/titles/2", &owner, json!(null)).await;
            let place = &film["progress"][0];
            (
                place["position"].as_f64().unwrap(),
                place["updated_at"].as_i64().unwrap(),
            )
        };
        assert_eq!(send(100.0, now - 3600).await, (100.0, now - 3600));
        assert_eq!(send(300.0, now - 60).await, (300.0, now - 60));
        assert_eq!(send(200.0, now - 1800).await, (300.0, now - 60), "older");
        for _ in 0..2 {
            assert_eq!(send(598.0, now - 1200).await, (300.0, now - 60));
            let (_, seen) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
            let entry = &seen["items"][0];
            assert_eq!(
                (&entry["views"], &entry["last_watched_at"]),
                (&json!(1), &json!(now - 1200)),
                "seen in between, also when it is sent twice"
            );
        }
        let (position, since) = send(400.0, now + 86_400).await;
        assert!(
            position == 400.0 && since < now + 3600,
            "a clock that is ahead"
        );
    }

    /// Films without an index, and an ffprobe that takes `seconds` for one and logs when it starts
    /// and ends.
    #[cfg(unix)]
    fn unindexed(
        count: i64,
        seconds: f32,
    ) -> (tempfile::TempDir, AppState, Vec<super::PlayableFile>) {
        use std::os::unix::fs::PermissionsExt;
        let (dir, state) = state();
        let script = dir.path().join("slow-ffprobe");
        let log = dir.path().join("log");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho start >> '{0}'\nsleep {seconds}\necho end >> '{0}'\nprintf '0.0,0,K__\\n2.0,500,K__\\n'\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let state = state.with_ffprobe(script);
        let files = state
            .with_store(|s| {
                let insert = "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', ?1, 1)";
                s.conn().execute(insert, [dir.path().to_str()]).unwrap();
                let film = |id: i64| {
                    let name = format!("film{id}.ts");
                    std::fs::write(dir.path().join(&name), b"no index").unwrap();
                    let insert = "INSERT INTO media_file (id, library_id, rel_path, size, mtime, container, duration, streams, scanned_at)
                        VALUES (?1, 1, ?2, 1000, 1, 'mpegts', 4, '[]', 1)";
                    s.conn().execute(insert, (id, name)).unwrap();
                    let owner = Template::Owner.permission_set();
                    s.playable_file(id, &owner).unwrap().unwrap()
                };
                (1..=count).map(film).collect()
            })
            .unwrap();
        (dir, state, files)
    }

    /// Reading a film without an index takes longer than a player waits (#69): the scan ends all
    /// the same and is kept, and whoever asks meanwhile waits for it instead of starting another.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_scan_outlives_the_player_that_asked_for_it() {
        let (dir, state, files) = unindexed(1, 1.0);
        let ask = || super::seek_plan(&state, &files[0]);
        let gave_up = tokio::time::timeout(std::time::Duration::from_millis(200), ask()).await;
        assert!(gave_up.is_err(), "the player waits no longer");
        let (a, b) = tokio::join!(ask(), ask());
        assert_eq!((a.unwrap().0.len(), b.unwrap().0.len()), (2, 2));
        assert_eq!(ask().await.unwrap().0.len(), 2);
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(log, "start\nend\n");
    }

    /// However many films somebody asks for, the disk reads one after the other. And who waited
    /// for a scan that failed does not clear away the one that has begun since.
    #[cfg(unix)]
    #[tokio::test]
    async fn films_without_an_index_are_read_one_at_a_time() {
        use std::sync::Arc;
        use std::time::Duration;

        use super::{ScanCell, seek_plan};

        let (dir, state, files) = unindexed(3, 0.3);
        let (a, b) = tokio::join!(seek_plan(&state, &files[0]), seek_plan(&state, &files[1]));
        assert_eq!((a.unwrap().0.len(), b.unwrap().0.len()), (2, 2));
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(log, "start\nend\n".repeat(2));

        let newer = ScanCell::default();
        let meanwhile = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let mut scans = state.rendered().scans();
            assert!(scans.insert(files[2].id, newer.clone()).is_some());
        };
        let (old, ()) = tokio::join!(seek_plan(&state, &files[2]), meanwhile);
        assert_eq!(old.unwrap().0.len(), 2);
        assert!(Arc::ptr_eq(&state.rendered().scans()[&files[2].id], &newer));
    }

    /// What the server keeps for a playback is filed under its number. Deleting a film deletes its
    /// playbacks, and the next film must not get their number: it came with the deleted film's
    /// subtitles, and with its sound read as text.
    #[tokio::test]
    async fn a_film_never_gets_the_subtitles_of_a_deleted_one() {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nHallo\n";
        std::fs::write(dir.path().join("film1.de.srt"), srt).unwrap();
        let store = |sql: &str| {
            state
                .with_store(|s| s.conn().execute_batch(sql))
                .unwrap()
                .unwrap();
        };
        store(&format!(
            "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 1);
             INSERT INTO media_file (id, library_id, rel_path, size, mtime, container, duration, streams, scanned_at)
                 SELECT value, 1, 'film' || value || '.mkv', 1000, 1, 'matroska', 4,
                        '[{{\"index\": 0, \"kind\": \"video\", \"codec\": \"h264\", \"default\": true}}]', 1
                 FROM json_each('[1, 2]');",
            dir.path().display()
        ));
        for (file, subtitles) in [(1, 1), (2, 0)] {
            let capabilities = json!({"video": ["h264"], "subtitles": "all"});
            let body = json!({"file_id": file, "capabilities": capabilities});
            let (status, play) = call(&app, "POST", "/api/v1/playback", &owner, body).await;
            assert_eq!(status, StatusCode::CREATED, "{play}");
            let offered = play["subtitles"].as_array().unwrap();
            assert_eq!(offered.len(), subtitles, "film {file}: {offered:?}");
            store(&format!("DELETE FROM media_file WHERE id = {file}"));
        }
    }

    /// "Continue" and "Play" follow a series (R11): on to the next episode after a finished one,
    /// one entry per series, marks by hand, and an entry removed without deleting anything.
    #[tokio::test]
    async fn a_series_goes_on_after_a_finished_episode() {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let sql = |sql: &str| {
            state
                .with_store(|s| s.conn().execute_batch(sql))
                .unwrap()
                .unwrap();
        };
        sql(&format!(
            "INSERT INTO library (id, name, kind, path, created_at) VALUES
                (1, 'Serien', 'series', '{base}', 1), (2, 'Filme', 'movie', '{base}/f', 1);
             INSERT INTO title (id, kind, name, created_at, updated_at, authors) VALUES
                (1, 'series', 'Serie', 1, 1, '[]'), (2, 'movie', 'Film', 1, 1, '[]');
             INSERT INTO episode (id, title_id, season, number) VALUES
                (1, 1, 0, 1), (2, 1, 1, 1), (3, 1, 1, 2), (4, 1, 2, 1);
             INSERT INTO media_file (id, library_id, rel_path, size, mtime, container, duration,
                streams, scanned_at, title_id, episode_id, match_state) VALUES
                (10, 1, 's0e1.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 1, 1, 'matched'),
                (11, 1, 's1e1.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 1, 2, 'matched'),
                (12, 1, 's1e2.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 1, 3, 'matched'),
                (15, 1, 's1e2.mp4', 1, 1, 'mov,mp4', 600, '[]', 1, 1, 3, 'matched'),
                (13, 1, 's2e1.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 1, 4, 'matched'),
                (21, 2, 'film.mkv', 1, 1, 'matroska,webm', 600, '[]', 1, 2, NULL, 'matched');",
            base = dir.path().display()
        ));
        let to = async |method: &str, uri: &str, body: Value| {
            // Seconds are the finest the order knows; everything before happened earlier.
            sql("UPDATE progress SET updated_at = updated_at - 10");
            let (status, answer) = call(&app, method, uri, &owner, body).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{method} {uri}: {answer}");
        };
        let watch = async |file: i64, position: f64| {
            let body = json!({"file_id": file, "position": position, "duration": 600.0});
            to("PUT", "/api/v1/progress", body).await;
        };
        // (file, position, next episode) of every entry, and the file "Play" starts.
        let now = async || {
            let (_, list) = call(&app, "GET", "/api/v1/continue", &owner, json!(null)).await;
            let list: Vec<(i64, f64, bool)> = list["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    let next = i["up_next"].as_bool().unwrap_or(false);
                    (
                        i["file_id"].as_i64().unwrap(),
                        i["position"].as_f64().unwrap(),
                        next,
                    )
                })
                .collect();
            let (_, title) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
            (list, title["up_next"].as_i64())
        };

        assert_eq!(now().await, (vec![], Some(11)), "not the special");
        watch(11, 595.0).await;
        assert_eq!(now().await, (vec![(12, 0.0, true)], Some(12)));
        watch(12, 0.0).await;
        assert_eq!(
            now().await,
            (vec![(12, 0.0, true)], Some(12)),
            "a player that never got to play changes nothing"
        );
        watch(15, 120.0).await;
        assert_eq!(
            now().await,
            (vec![(15, 120.0, false)], Some(15)),
            "the version that was started"
        );
        watch(21, 60.0).await;
        assert_eq!(
            now().await.0,
            vec![(21, 60.0, false), (15, 120.0, false)],
            "the latest first"
        );
        watch(15, 600.0).await;
        assert_eq!(
            now().await,
            (vec![(13, 0.0, true), (21, 60.0, false)], Some(13)),
            "on to the next season; the other version of the episode is watched too"
        );

        // Removed from the list: nothing is deleted, and it comes back with the next minute.
        to("DELETE", "/api/v1/continue/13", json!(null)).await;
        to("DELETE", "/api/v1/continue/21", json!(null)).await;
        assert_eq!(now().await, (vec![], Some(13)));
        watch(13, 300.0).await;
        assert_eq!(now().await, (vec![(13, 300.0, false)], Some(13)));

        // Marked by hand: the last episode ends the series, without a view in the history.
        to("PUT", "/api/v1/files/13/watched", json!(null)).await;
        assert_eq!(now().await, (vec![], Some(10)), "only the special is left");
        to("PUT", "/api/v1/files/10/watched", json!(null)).await;
        assert_eq!(now().await, (vec![], None), "everything is watched");
        let views: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM view_event", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(views, 2, "the two played to the end");
        // Unmarking one version unmarks the episode.
        to("DELETE", "/api/v1/files/12/watched", json!(null)).await;
        assert_eq!(now().await.1, Some(12));

        // Another account keeps its own state and cannot touch files it may not see.
        let mut set = Template::WatchOnly.permission_set();
        set.libraries = symmedia_domain::permissions::Libraries::Only([2].into());
        let guest = state
            .with_store(|s| s.create_account("Gast", AccountKind::Guest, "x", &set))
            .unwrap()
            .unwrap();
        let guest = login(&state, guest);
        for (method, uri) in [
            ("PUT", "/api/v1/files/11/watched"),
            ("DELETE", "/api/v1/files/11/watched"),
            ("DELETE", "/api/v1/continue/11"),
        ] {
            let (status, _) = call(&app, method, uri, &guest, json!(null)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        }
        let (status, _) = call(&app, "PUT", "/api/v1/files/21/watched", &guest, json!(null)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, film) = call(&app, "GET", "/api/v1/titles/2", &owner, json!(null)).await;
        assert_eq!(film["progress"][0]["watched"], false);

        // Seen before and started again: offered like the first time, and removed like it.
        watch(21, 595.0).await;
        assert_eq!(now().await.0, vec![(12, 0.0, true)], "the film is finished");
        watch(21, 200.0).await;
        watch(11, 120.0).await;
        assert_eq!(
            now().await,
            (vec![(11, 120.0, false), (21, 200.0, false)], Some(11))
        );
        let (_, film) = call(&app, "GET", "/api/v1/titles/2", &owner, json!(null)).await;
        assert_eq!(film["progress"][0]["watched"], false, "in the middle of it");
        to("DELETE", "/api/v1/continue/11", json!(null)).await;
        to("DELETE", "/api/v1/continue/21", json!(null)).await;
        assert_eq!(now().await, (vec![], Some(12)), "seen stays seen");
        let (_, film) = call(&app, "GET", "/api/v1/titles/2", &owner, json!(null)).await;
        assert_eq!(film["progress"][0]["watched"], true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Some((0, 99)));
        assert_eq!(parse_range("bytes=10-19", 100), Some((10, 19)));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=90-200", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
    }

    /// Home asks this for every episode after the last one seen, for up to all series, and the
    /// suggestions for every title.
    #[test]
    fn whether_something_was_seen_needs_only_the_files_of_its_title() {
        let (_dir, state) = crate::server::testing::state();
        for (sql, first) in [
            (
                format!("SELECT f.id FROM media_file f WHERE f.title_id = ?1{UNWATCHED}"),
                "SEARCH wf USING INDEX media_file_title",
            ),
            (
                format!(
                    "SELECT t.id FROM title t WHERE t.id <> ?1 AND {}",
                    seen_title("?2")
                ),
                "SEARCH sf USING",
            ),
        ] {
            let steps: Vec<String> = state
                .with_store(|s| {
                    let mut plan = s
                        .conn()
                        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                        .unwrap();
                    let rows = plan.query_map([1, 1], |r| r.get(3)).unwrap();
                    rows.collect::<Result<_, _>>().unwrap()
                })
                .unwrap();
            for part in [first, "(title_id=?)", "(profile_id=? AND file_id=?)"] {
                assert!(steps.iter().any(|s| s.contains(part)), "{part}: {steps:?}");
            }
        }
    }

    #[test]
    fn ffmpeg_is_killed_when_the_request_goes_away() {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(CancelOnDrop(flag));
        });
        let started = Instant::now();
        let result = run_ffmpeg(Path::new("/bin/sleep"), &["30".to_owned()], &cancel, 1024);
        assert!(result.unwrap_err().starts_with("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn ffmpeg_output_is_bounded_but_an_ordinary_answer_passes() {
        let cancel = AtomicBool::new(false);
        let out = run_ffmpeg(Path::new("/bin/echo"), &["hello".to_owned()], &cancel, 1024)
            .expect("a short answer is kept");
        assert_eq!(out, b"hello\n");
        // Endless output: the reader stops at the limit, the tool dies on the closed pipe.
        let started = Instant::now();
        let result = run_ffmpeg(
            Path::new("/bin/cat"),
            &["/dev/zero".to_owned()],
            &cancel,
            1 << 20,
        );
        assert!(
            result.unwrap_err().contains("larger than"),
            "more than a megabyte must not be kept"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            bounded_read(&b"exactly"[..], 7).unwrap(),
            Some(b"exactly".to_vec())
        );
        assert_eq!(bounded_read(&b"one too many"[..], 7).unwrap(), None);
    }

    #[test]
    fn closed_ranges_are_served_in_full() {
        let size = 3 * RANGE_CHUNK;
        // AVFoundation asks for the whole file as a closed range and wants all of it.
        let whole = format!("bytes=0-{}", size - 1);
        assert_eq!(served_range(Some(&whole), size), Some((0, size - 1, true)));
        assert_eq!(served_range(Some("bytes=0-1"), size), Some((0, 1, true)));
        // Open ends and no range at all stay chunked.
        assert_eq!(
            served_range(Some("bytes=10-"), size),
            Some((10, 10 + RANGE_CHUNK - 1, true))
        );
        assert_eq!(served_range(None, size), Some((0, RANGE_CHUNK - 1, true)));
        assert_eq!(served_range(None, 100), Some((0, 99, false)));
        assert_eq!(
            served_range(Some("bytes=-10"), size),
            Some((size - 10, size - 1, true))
        );
        assert_eq!(served_range(Some(&format!("bytes={size}-")), size), None);
    }

    #[test]
    fn remote_detection() {
        let none = HeaderMap::new();
        assert!(!is_remote(None, &none));
        assert!(!is_remote(Some("192.168.1.5".parse().unwrap()), &none));
        assert!(is_remote(Some("100.101.1.2".parse().unwrap()), &none));
        let mut proxied = HeaderMap::new();
        proxied.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 10.0.0.1"),
        );
        assert!(is_remote(Some("127.0.0.1".parse().unwrap()), &proxied));
        assert!(!is_remote(Some("::1".parse().unwrap()), &none));
        // A public peer cannot pretend to be local.
        let mut fake = HeaderMap::new();
        fake.insert("x-forwarded-for", HeaderValue::from_static("192.168.0.2"));
        assert!(is_remote(Some("203.0.113.9".parse().unwrap()), &fake));
    }

    #[test]
    fn spoofed_forwarded_for_hops_cannot_hide_a_remote_client() {
        let local = Some("127.0.0.1".parse().unwrap());
        let mut spoofed = HeaderMap::new();
        spoofed.insert(
            "x-forwarded-for",
            HeaderValue::from_static("127.0.0.1, 198.51.100.7"),
        );
        assert!(is_remote(local, &spoofed));

        let mut multi = HeaderMap::new();
        multi.append("x-forwarded-for", HeaderValue::from_static("127.0.0.1"));
        multi.append("x-forwarded-for", HeaderValue::from_static("198.51.100.7"));
        assert!(is_remote(local, &multi));

        let mut malformed = HeaderMap::new();
        malformed.insert(
            "x-forwarded-for",
            HeaderValue::from_static("127.0.0.1, not-an-ip"),
        );
        assert!(is_remote(local, &malformed));

        let mut lan_via_proxy = HeaderMap::new();
        lan_via_proxy.insert(
            "x-forwarded-for",
            HeaderValue::from_static("192.168.178.20, 127.0.0.1"),
        );
        assert!(!is_remote(local, &lan_via_proxy));
    }

    #[test]
    fn a_proxy_without_forwarded_for_fails_closed() {
        let local = Some("172.18.0.1".parse().unwrap());
        let only = |name: &'static str, value: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(name, HeaderValue::from_static(value));
            h
        };
        // The proxy names the client elsewhere: that address decides.
        assert!(is_remote(local, &only("x-real-ip", "198.51.100.7")));
        assert!(is_remote(local, &only("cf-connecting-ip", "2001:db8::7")));
        assert!(!is_remote(local, &only("x-real-ip", "192.168.178.20")));
        assert!(is_remote(local, &only("true-client-ip", "not-an-ip")));
        // The proxy announces itself without naming the client: remote.
        assert!(is_remote(local, &only("x-forwarded-proto", "https")));
        assert!(is_remote(local, &only("forwarded", "proto=https")));
        assert!(is_remote(
            local,
            &only("x-forwarded-host", "media.example.org")
        ));
        // Without any proxy header a private peer stays local.
        assert!(!is_remote(local, &HeaderMap::new()));
    }

    fn stream(value: Value) -> Stream {
        serde_json::from_value(value).unwrap()
    }

    /// Arguments for the segment from 12 to 18 s, or the first one up to 18 s, of a file with one
    /// sound track.
    fn args(play: &PlayRow, video: &Stream, first: bool, transcoding: &Transcoding) -> String {
        let audio = stream(
            json!({"index": 1, "kind": "audio", "codec": "dts", "channels": 8,
            "start": 0.007, "default": true}),
        );
        let seg = Segment {
            start: if first { 0.0 } else { 12.0 },
            duration: if first { 18.0 } else { 6.0 },
            pos: 0,
            bytes: None,
        };
        let tracks = (video, Some(&audio));
        let way = Way::Itself(Path::new("/m/a.mkv"));
        let args = segment_args(way, &seg, first, Some(18.0), play, tracks, transcoding).join(" ");
        // Said of every input; left out below.
        let look = "-probesize 1000000 -analyzeduration 2000000 -i ";
        assert_eq!(args.matches(look).count(), args.matches("-i ").count());
        args.replace(look, "-i ")
    }

    fn play(mode: Mode, sound: Option<Sound>) -> PlayRow {
        PlayRow {
            id: 1,
            session_hash: String::new(),
            file_id: 1,
            mode,
            video_stream: 0,
            audio_stream: Some(1),
            video_kbps: None,
            sound,
            remote: false,
            init: None,
            watch_session_id: None,
            last_seen_at: 0,
        }
    }

    fn assert_has(args: &str, part: &str) {
        assert!(args.contains(part), "no {part:?} in {args}");
    }

    #[test]
    fn copy_segments_seek_past_the_cue() {
        let hevc = stream(json!({"index": 0, "kind": "video", "codec": "hevc", "default": true}));
        let plain = Transcoding::default();
        let copy = play(Mode::Remux, None);
        let later = args(&copy, &hevc, false, &plain);
        // The copied audio comes from a second input a second early: a cue's audio may sit in
        // the cluster before it, and the video seek would skip those packets.
        assert_has(
            &later,
            "-ss 12.200 -to 18.000 -i /m/a.mkv -ss 11.000 -to 18.100 -i /m/a.mkv -copyts -output_ts_offset 10 -map 0:0 -map 1:1 -map_chapters -1 -c:v copy -tag:v hvc1 -c:a copy",
        );
        // It keeps exactly the packets that start inside the segment.
        assert_has(
            &later,
            "-bsf:a noise=drop=lt(pts*tb\\,12.000000)+gte(pts*tb\\,18.000000)",
        );
        assert!(!args(&copy, &hevc, true, &plain).contains("-hwaccel"));
        // A level above what HLS allows is rewritten in the copied stream.
        let high = Stream {
            level: Some(186),
            ..hevc.clone()
        };
        assert_has(
            &args(&copy, &high, false, &plain),
            "-c:v copy -bsf:v hevc_metadata=level=5.1 -tag:v hvc1",
        );
    }

    /// In one pass ffmpeg goes nowhere: it drops the pictures before the segment's first one, not
    /// those shown before it, and stops when it has the sound.
    #[test]
    fn a_fed_segment_begins_with_its_first_picture() {
        let track = |kind: &str, index: u32, codec: &str| {
            stream(json!({"index": index, "kind": kind, "codec": codec, "default": true}))
        };
        let video = Stream {
            level: Some(186),
            ..track("video", 0, "hevc")
        };
        let audio = track("audio", 2, "ac3");
        let seg = Segment {
            start: 12.0,
            duration: 6.0,
            pos: 0,
            bytes: None,
        };
        let fed = |play: &PlayRow, first, next| {
            let tracks = (&video, Some(&audio));
            segment_args(
                Way::Fed,
                &seg,
                first,
                next,
                play,
                tracks,
                &Transcoding::default(),
            )
            .join(" ")
        };
        let copy = play(Mode::Remux, None);
        assert_has(
            &fed(&copy, false, Some(18.0)),
            "-f matroska -probesize 1000000 -analyzeduration 2000000 -i pipe:0 -copyts -output_ts_offset 10 -map 0:0 -map 0:2 -map_chapters -1 -c:v copy -bsf:v noise=drop=not(st(1\\,max(ld(1)\\,key*gte(pts*tb\\,11.999500)))),hevc_metadata=level=5.1 -tag:v hvc1 -c:a copy -bsf:a noise=drop=lt(pts*tb\\,12.000000)+gte(pts*tb\\,18.000000) -to 18.100 -use_editlist",
        );
        let first = fed(&copy, true, Some(18.0));
        assert!(
            !first.contains("key*gte") && !first.contains("-ss"),
            "{first}"
        );
        assert!(!fed(&copy, false, None).contains("-to "));
        // Two packets of FLAC past the next grid point.
        let made = play(Mode::AudioTranscode, Some(Sound::Flac));
        assert_has(&fed(&made, false, Some(18.0)), "-to 18.276 -use_editlist");
    }

    #[test]
    fn silence_is_like_the_sound_around_it() {
        let track = |codec: &str, channels: u32, rate: u32| {
            stream(
                json!({"index": 1, "kind": "audio", "codec": codec, "channels": channels,
                "sample_rate": rate, "default": true}),
            )
        };
        let copy = play(Mode::Remux, None);
        let silence = |play: &PlayRow, audio: &Stream| {
            silence_args(4.0, 6.5, play, audio).map(|args| args.join(" "))
        };
        let aac = silence(&copy, &track("aac", 2, 44_100)).unwrap();
        assert_has(
            &aac,
            "-f lavfi -i anullsrc=r=44100:cl=stereo:d=3.500 -copyts -output_ts_offset 10 -af asetpts=N+176400 -c:a aac -bsf:a noise=drop=lt(pts*tb\\,3.999500)+gt((pts+d)*tb\\,6.500500) -use_editlist 0",
        );
        let six = |codec| silence(&copy, &track(codec, 6, 48_000)).unwrap();
        assert_has(&six("aac"), "cl=5.1:d=");
        assert_has(&six("ac3"), "cl=5.1(side):d=");
        let made = play(Mode::AudioTranscode, Some(Sound::Flac));
        assert_has(
            &silence(&made, &track("dts", 6, 96_000)).unwrap(),
            "anullsrc=r=48000:cl=5.1(side):d=3.500 -copyts -output_ts_offset 10 -af asetpts=N+192000,aformat=sample_fmts=s32:channel_layouts=5.1(side) -c:a flac -ar 48000 -bits_per_raw_sample 24 -frame_size 4096 -bsf:a",
        );
        // The player would read it as something else.
        assert_eq!(silence(&copy, &track("flac", 2, 48_000)), None);
        assert_eq!(silence(&copy, &track("ac3", 5, 48_000)), None);
        let half = Stream {
            profile: Some("HE-AAC".into()),
            ..track("aac", 2, 48_000)
        };
        assert_eq!(silence(&copy, &half), None);
    }

    /// Every encoder's packets meet at the boundary: the segment keeps those from the grid point
    /// at or after its start, with half a packet of slack.
    #[test]
    fn made_sound_lies_on_one_grid() {
        let hevc = stream(json!({"index": 0, "kind": "video", "codec": "hevc", "default": true}));
        let sound = |sound, first| {
            args(
                &play(Mode::AudioTranscode, Some(sound)),
                &hevc,
                first,
                &Transcoding::default(),
            )
        };
        let aac = sound(Sound::Aac, true);
        assert!(aac.starts_with("-nostdin -v error -noaccurate_seek -to 18.000 -i /m/a.mkv -to 18.148 -i /m/a.mkv -copyts"), "{aac}");
        // 18 s is 864000 samples, a multiple of 1024 is 864256.
        assert_has(&aac, "-map 0:0 -map 1:1");
        assert_has(
            &aac,
            "-af asetpts=st(0\\,round(0.007*SR))\\;ld(0)+round((PTS-ld(0))/NB_SAMPLES)*NB_SAMPLES,aresample=48000:async=1:first_pts=0,atrim=start_pts=-2048:end_pts=866304,asetpts=N+0,aformat=sample_fmts=fltp:channel_layouts=stereo -c:a aac -ar 48000 -b:a 256k -bsf:a noise=drop=lt(pts\\,-512)+gte(pts\\,863744)",
        );
        // 12 s is 576000 samples: 375 packets of E-AC-3, 563 of AAC, 141 of FLAC.
        let aac = sound(Sound::Aac, false);
        assert_has(&aac, "-ss 11.000 -to 18.148 -i /m/a.mkv -copyts");
        assert_has(
            &aac,
            "*NB_SAMPLES,aresample=48000:async=1:first_pts=574464,atrim=start_pts=574464:end_pts=866304,asetpts=N+574464,aformat=sample_fmts=fltp:channel_layouts=stereo -c:a aac",
        );
        let eac3 = sound(Sound::Eac3, false);
        assert_has(
            &eac3,
            "atrim=start_pts=572928:end_pts=867840,asetpts=N+572928,aformat=sample_fmts=fltp:channel_layouts=5.1(side) -c:a eac3 -ar 48000 -b:a 1024k -bsf:a noise=drop=lt(pts\\,575232)+gte(pts\\,864000)",
        );
        let flac = sound(Sound::Flac, false);
        assert_has(
            &flac,
            "aformat=sample_fmts=s32:channel_layouts=7.1 -c:a flac -ar 48000 -bits_per_raw_sample 24 -frame_size 4096 -bsf:a noise=drop=lt(pts\\,575488)",
        );
        let away = PlayRow {
            remote: true,
            ..play(Mode::AudioTranscode, Some(Sound::Eac3))
        };
        assert_has(
            &args(&away, &hevc, false, &Transcoding::default()),
            "-b:a 640k",
        );
    }

    #[test]
    fn dolby_vision_stays_when_a_player_can_use_it() {
        let film = |profile: u8, base: u8| {
            stream(
                json!({"index": 0, "kind": "video", "codec": "hevc", "default": true,
                "dynamic_hdr": {"dolby_vision": {"profile": profile, "level": 6, "base": base}}}),
            )
        };
        let copied = |video: &Stream| {
            args(
                &play(Mode::Remux, None),
                video,
                true,
                &Transcoding::default(),
            )
        };
        assert_has(
            &copied(&film(8, 1)),
            "-c:v copy -strict unofficial -tag:v hvc1",
        );
        assert_has(
            &copied(&film(5, 0)),
            "-c:v copy -strict unofficial -tag:v dvh1",
        );
        assert_has(
            &copied(&film(7, 6)),
            "-c:v copy -bsf:v filter_units=remove_types=62-63 -tag:v hvc1",
        );
        assert_has(&copied(&film(8, 2)), "-c:v copy -tag:v hvc1");
    }

    #[test]
    fn video_transcodes_are_flat_sdr_pictures() {
        // HDR 4K scope for an SDR screen: tone mapped, fitted into 1920x1080, tagged BT.709.
        let hdr = stream(
            json!({"index": 0, "kind": "video", "codec": "hevc", "default": true,
            "width": 3840, "height": 1608, "color_transfer": "smpte2084"}),
        );
        let encode = play(Mode::VideoTranscode, Some(Sound::Aac));
        let tonemap = Transcoding {
            tonemap: true,
            ..Transcoding::default()
        };
        let mapped = args(&encode, &hdr, true, &tonemap);
        assert_has(
            &mapped,
            "-vf zscale=w=1920:h=804:t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709,setsar=1",
        );
        assert_has(
            &mapped,
            "-color_primaries bt709 -color_trc bt709 -colorspace bt709",
        );
        assert_has(&mapped, "-b:v 16000k");
        // Without the filters the picture is only scaled, but still marked BT.709.
        let plain = args(&encode, &hdr, true, &Transcoding::default());
        assert_has(
            &plain,
            &format!("-vf scale=1920:804,format=yuv420p,{SDR_FRAMES},setsar=1"),
        );
        assert!(
            !plain.contains("-hwaccel"),
            "software encoder, software decoder"
        );
        // With VideoToolbox encoding the decoder runs on it too, before the input (issue #46).
        let toolbox = Transcoding {
            encoder: Some("h264_videotoolbox".into()),
            ..Transcoding::default()
        };
        let quick = args(&encode, &hdr, true, &toolbox);
        assert!(quick.starts_with("-nostdin -v error -hwaccel videotoolbox -to 18.000 -i /m/a.mkv -to 18.148 -i /m/a.mkv"), "{quick}");
        assert_has(&quick, "-c:v h264_videotoolbox -a53cc 0 -b:v 16000k");
        assert!(!mapped.contains("a53cc"), "libopenh264 does not know it");
        // Sound the device plays itself is copied beside a transcoded picture, from its own input.
        let copied = args(&play(Mode::VideoTranscode, None), &hdr, false, &toolbox);
        assert_has(
            &copied,
            "-ss 12.000 -to 18.000 -i /m/a.mkv -ss 11.000 -to 18.100 -i /m/a.mkv",
        );
        assert_has(&copied, "-c:a copy");
        // Half over-under 3D: the upper eye, stretched back to a 16:9 frame.
        let ou = stream(
            json!({"index": 0, "kind": "video", "codec": "h264", "default": true,
            "width": 1920, "height": 1080, "stereo": "top_bottom"}),
        );
        assert_has(
            &args(&encode, &ou, true, &Transcoding::default()),
            &format!("-vf crop=iw:ih/2:0:0,scale=1920:1080,format=yuv420p,{SDR_FRAMES},setsar=1"),
        );
    }

    /// #81: captions stay in a picture that is passed on; an encoded one has none to offer.
    #[test]
    fn only_a_picture_passed_on_keeps_its_captions() {
        let captioned = stream(json!({"index": 0, "kind": "video", "codec": "h264",
            "default": true, "closed_captions": true}));
        let file = PlayableFile {
            id: 1,
            library_id: 1,
            path: "/m/a.mkv".into(),
            size: 0,
            mtime: 0,
            container: "matroska".into(),
            duration: 14.0,
            streams: vec![captioned],
            languages: Vec::new(),
            stream: None,
        };
        for (mode, captions) in [(Mode::Remux, true), (Mode::VideoTranscode, false)] {
            assert_eq!(variant(&file, &play(mode, None), &[]).captions, captions);
        }
    }

    /// #95: an old ffmpeg is named at the start; a build without a release number is not judged.
    #[cfg(unix)]
    #[test]
    fn an_old_ffmpeg_is_named() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = dir.path().join("ffmpeg");
        for (version, outdated) in [
            ("5.1.9-0+deb12u1", true),
            ("6.0", true),
            ("6.1.1-3ubuntu5", false),
            ("n9.0.2", false),
            ("10.0", false),
            ("N-118000-g1234567", false),
        ] {
            let script = format!("#!/bin/sh\necho 'ffmpeg version {version} Copyright (c)'\n");
            std::fs::write(&ffmpeg, script).unwrap();
            std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(outdated_ffmpeg(&ffmpeg).is_some(), outdated, "{version}");
        }
        assert_eq!(outdated_ffmpeg(&dir.path().join("none")), None);
    }

    #[test]
    fn the_player_starts_in_the_segment_of_its_position() {
        let film: Vec<Segment> = [0.0, 6.1, 12.6]
            .iter()
            .map(|start| Segment {
                start: *start,
                duration: 6.0,
                pos: 0,
                bytes: None,
            })
            .collect();
        for (position, index) in [(0.0, 0), (6.0, 0), (6.1, 1), (9.0, 1), (99.0, 2)] {
            assert_eq!(segment_at(&film, position), index, "{position}");
        }
        assert_eq!(segment_at(&film[1..], 0.0), 0, "a film that starts late");
    }

    #[test]
    fn splits_init_and_media() {
        let boxed = |kind: &[u8], body: usize| {
            let mut b = ((8 + body) as u32).to_be_bytes().to_vec();
            b.extend_from_slice(kind);
            b.extend(std::iter::repeat_n(0u8, body));
            b
        };
        let mut data = boxed(b"ftyp", 4);
        data.extend(boxed(b"moov", 10));
        data.extend(boxed(b"moof", 3));
        data.extend(boxed(b"mdat", 20));
        data.extend(boxed(b"mfra", 2));
        let (init, media) = split_fmp4(&data).unwrap();
        assert_eq!(init.len(), 12 + 18);
        assert_eq!(media.len(), 11 + 28);
        assert!(split_fmp4(&data[..20]).is_err());
    }
}
