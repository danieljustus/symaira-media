//! Playback decision and HLS playlists (ADR 0002, R09 to R12). IO-free.
//!
//! The server decides per playback against what the device reports: direct file for compatible MP4,
//! otherwise HLS with fMP4 segments by stream copy (remux), audio transcode when only the sound is
//! incompatible, video transcode as the exception with a visible reason. Playlists are written by the
//! server itself (spike S1b: ffmpeg's master playlist breaks 4K HDR in AVPlayer).

use serde::{Deserialize, Serialize};

use crate::subtitles::{Track, Wanted};

/// Target segment length in seconds; real segments start on seekable keyframes.
pub const TARGET_SEGMENT: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Direct,
    Remux,
    AudioTranscode,
    VideoTranscode,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Remux => "remux",
            Self::AudioTranscode => "audio_transcode",
            Self::VideoTranscode => "video_transcode",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Direct,
            Self::Remux,
            Self::AudioTranscode,
            Self::VideoTranscode,
        ]
        .into_iter()
        .find(|m| m.as_str() == s)
    }
}

/// What a device says it can play. Codec names as ffprobe reports them (`h264`, `hevc`, `aac`, `ac3`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default = "default_containers")]
    pub containers: Vec<String>,
    #[serde(default = "default_video")]
    pub video: Vec<String>,
    #[serde(default = "default_audio")]
    pub audio: Vec<String>,
    /// Plays HLS (natively or via hls.js).
    #[serde(default = "yes")]
    pub hls: bool,
    /// Can show HDR (PQ, HLG); otherwise HDR video needs a transcode.
    #[serde(default)]
    pub hdr: bool,
    /// The subtitles the playlist shall list.
    #[serde(default)]
    pub subtitles: Wanted,
}

fn default_containers() -> Vec<String> {
    vec!["mp4".into()]
}
fn default_video() -> Vec<String> {
    vec!["h264".into()]
}
fn default_audio() -> Vec<String> {
    vec!["aac".into()]
}
fn yes() -> bool {
    true
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            containers: default_containers(),
            video: default_video(),
            audio: default_audio(),
            hls: true,
            hdr: false,
            subtitles: Wanted::None,
        }
    }
}

/// The parts of a probed stream the decision needs.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    pub index: u32,
    pub kind: StreamKind,
    pub codec: String,
    pub language: Option<String>,
    pub default: bool,
    pub color_transfer: Option<String>,
    pub sample_rate: Option<u32>,
    /// How a video stream packs its picture; `None` when the row predates the field.
    pub stereo: Option<Stereo>,
}

/// Picture packing of a video stream. Stereoscopic 3D files carry both eyes in one frame; flat
/// screens show them as two pictures above or beside each other, so the server plays one eye.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stereo {
    Mono,
    /// Left eye above the right one ("OU", "TAB").
    TopBottom,
    /// Left eye beside the right one ("SBS").
    SideBySide,
}

impl Stereo {
    /// From ffprobe's Stereo 3D side data `type` or the Matroska `stereo_mode` tag. Frame
    /// sequential, interleaved and anaglyph files stay `Mono`: no crop shows them as 2D.
    pub fn from_probe(side_data_type: Option<&str>, stereo_mode: Option<&str>) -> Self {
        match (side_data_type, stereo_mode) {
            (Some("top and bottom"), _) | (_, Some("top_bottom" | "bottom_top")) => Self::TopBottom,
            (Some("side by side"), _) | (_, Some("left_right" | "right_left")) => Self::SideBySide,
            _ => Self::Mono,
        }
    }

    pub fn is_packed(self) -> bool {
        self != Self::Mono
    }
}

/// Picture of one eye as it is meant to be seen. Half packings ("H-OU", "H-SBS") squeeze each
/// eye into half a normal frame and are stretched back to the whole frame; full packings
/// (frame twice as tall or wide) keep the eye's own size.
pub fn eye_size(width: u32, height: u32, stereo: Stereo) -> (u32, u32) {
    let half = (1.2..=2.5).contains(&(f64::from(width) / f64::from(height.max(1))));
    match stereo {
        Stereo::Mono => (width, height),
        _ if half => (width, height),
        Stereo::TopBottom => (width, height / 2),
        Stereo::SideBySide => (width / 2, height),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileInfo {
    /// ffprobe `format_name`, e.g. `matroska,webm` or `mov,mp4,m4a,3gp,3g2,mj2`.
    pub container: String,
    pub streams: Vec<StreamInfo>,
    pub duration: f64,
    pub size: u64,
    /// A subtitle file lies next to it: only a playlist can offer that to a player.
    pub subtitles_beside: bool,
}

impl FileInfo {
    pub fn bitrate_kbps(&self) -> u64 {
        if self.duration > 0.0 {
            (self.size as f64 * 8.0 / self.duration / 1000.0) as u64
        } else {
            0
        }
    }
}

/// Limits from the caller's rights and the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// `play.transcode`: may the server re-encode video for this caller.
    pub may_transcode_video: bool,
    /// Bitrate cap in kbit/s when the request comes from outside the home network (R51).
    pub remote_bitrate_kbps: Option<u32>,
    pub remote: bool,
    /// The server has a working video encoder.
    pub encoder_available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub mode: Mode,
    /// Machine-readable reason (R09: "sonst ist der Grund abrufbar").
    pub reason: String,
    pub video: u32,
    pub audio: Option<u32>,
    /// Video bitrate cap for a transcode, kbit/s.
    pub video_kbps: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub code: &'static str,
    pub reason: String,
}

/// Image-based and cover streams are not the main video.
fn is_picture(codec: &str) -> bool {
    matches!(codec, "mjpeg" | "png" | "bmp" | "gif" | "webp")
}

/// First audio stream in the preferred languages, else the default one, else the first.
pub fn pick_audio<'a>(streams: &'a [StreamInfo], preferred: &[String]) -> Option<&'a StreamInfo> {
    let audio: Vec<&StreamInfo> = streams
        .iter()
        .filter(|s| s.kind == StreamKind::Audio)
        .collect();
    preferred
        .iter()
        .find_map(|lang| {
            audio
                .iter()
                .find(|s| s.language.as_deref() == Some(lang.as_str()))
        })
        .or_else(|| audio.iter().find(|s| s.default))
        .or_else(|| audio.first())
        .copied()
}

fn is_hdr(transfer: Option<&str>) -> bool {
    matches!(transfer, Some("smpte2084" | "arib-std-b67"))
}

pub fn decide(
    file: &FileInfo,
    caps: &Capabilities,
    preferred_audio: &[String],
    policy: &Policy,
) -> Result<Decision, Refusal> {
    let Some(video) = file
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Video && !is_picture(&s.codec))
    else {
        return Err(Refusal {
            code: "unsupported_media",
            reason: "no_video_stream".into(),
        });
    };
    let audio = pick_audio(&file.streams, preferred_audio);
    let first_audio = file
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Audio)
        .map(|s| s.index);
    let has = |list: &[String], codec: &str| list.iter().any(|c| c == codec);
    let mut video_problem = if !has(&caps.video, &video.codec) {
        Some(format!("video_codec_{}", video.codec))
    } else if is_hdr(video.color_transfer.as_deref()) && !caps.hdr {
        Some("hdr_not_supported".to_owned())
    } else if video.stereo.is_some_and(Stereo::is_packed) {
        Some("stereo_3d".to_owned())
    } else {
        None
    };
    let mut video_kbps = None;
    if let (true, Some(cap)) = (policy.remote, policy.remote_bitrate_kbps)
        && file.bitrate_kbps() > u64::from(cap)
    {
        video_problem.get_or_insert_with(|| "remote_bitrate_limit".to_owned());
        video_kbps = Some(cap.saturating_sub(256).max(500));
    }
    let audio_ok = audio.is_none_or(|a| has(&caps.audio, &a.codec));
    let decision = |mode: Mode, reason: String| Decision {
        mode,
        reason,
        video: video.index,
        audio: audio.map(|a| a.index),
        video_kbps,
    };
    if let Some(problem) = video_problem {
        if !policy.may_transcode_video {
            return Err(Refusal {
                code: "transcode_not_permitted",
                reason: problem,
            });
        }
        if !policy.encoder_available || !caps.hls {
            return Err(Refusal {
                code: "unsupported_media",
                reason: format!("{problem}_no_encoder"),
            });
        }
        return Ok(decision(Mode::VideoTranscode, problem));
    }
    if !caps.hls {
        let direct = is_mp4(&file.container)
            && has(&caps.containers, "mp4")
            && audio_ok
            && audio.map(|a| a.index) == first_audio;
        return if direct {
            Ok(decision(Mode::Direct, "compatible_file".into()))
        } else {
            Err(Refusal {
                code: "unsupported_media",
                reason: "needs_hls".into(),
            })
        };
    }
    if !audio_ok {
        let codec = audio.map(|a| a.codec.as_str()).unwrap_or("none");
        return Ok(decision(
            Mode::AudioTranscode,
            format!("audio_codec_{codec}"),
        ));
    }
    if is_mp4(&file.container) && has(&caps.containers, "mp4") {
        if audio.map(|a| a.index) != first_audio {
            return Ok(decision(Mode::Remux, "audio_track_selection".into()));
        }
        if file.subtitles_beside {
            return Ok(decision(Mode::Remux, "subtitle_file".into()));
        }
        return Ok(decision(Mode::Direct, "compatible_file".into()));
    }
    let container = file.container.split(',').next().unwrap_or("unknown");
    // Matroska timestamps round AC-3 frames at 44.1 kHz to milliseconds, leaving gaps in HLS.
    if container == "matroska"
        && audio.is_some_and(|a| a.codec == "ac3" && a.sample_rate == Some(44_100))
    {
        return Ok(decision(Mode::AudioTranscode, "ac3_matroska_timing".into()));
    }
    Ok(decision(Mode::Remux, format!("container_{container}")))
}

fn is_mp4(container: &str) -> bool {
    container.split(',').any(|c| c == "mp4" || c == "mov")
}

/// One HLS segment: start time and duration in seconds, plus its byte size if known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub duration: f64,
    pub bytes: Option<u64>,
}

/// Seekable keyframe: presentation time and byte position of its cluster.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeekPoint {
    pub time: f64,
    pub pos: u64,
}

/// Greedy plan: a segment ends at the first seek point at least `TARGET_SEGMENT` after its start.
pub fn plan_segments(points: &[SeekPoint], duration: f64, file_size: u64) -> Vec<Segment> {
    let mut starts: Vec<SeekPoint> = Vec::new();
    for p in points {
        if p.time >= duration {
            break;
        }
        match starts.last() {
            None => starts.push(*p),
            Some(last) if p.time - last.time >= TARGET_SEGMENT => starts.push(*p),
            Some(_) => {}
        }
    }
    if starts.is_empty() {
        starts.push(SeekPoint { time: 0.0, pos: 0 });
    }
    // A last segment shorter than one second joins the previous one.
    if starts.len() > 1 && duration - starts[starts.len() - 1].time < 1.0 {
        starts.pop();
    }
    let mut out = Vec::with_capacity(starts.len());
    for (i, s) in starts.iter().enumerate() {
        let (end, end_pos) = match starts.get(i + 1) {
            Some(next) => (next.time, next.pos),
            None => (duration, file_size),
        };
        out.push(Segment {
            start: s.time,
            duration: end - s.time,
            bytes: (end_pos > s.pos).then(|| end_pos - s.pos),
        });
    }
    out
}

/// Highest HEVC level Apple's HLS authoring specification allows (rule 1.6b: Main 10, Level
/// 5.1, `L153`). The Apple TV refuses a variant announcing more (Detective Conan BD encodes say
/// 6.2), so copy modes rewrite a higher level to this one and the playlist announces it.
pub const HLS_MAX_HEVC_LEVEL: i32 = 153;

/// RFC 6381 codec string for HLS `CODECS`, as spike S1 derived it.
pub fn codec_string(codec: &str, profile: Option<&str>, level: Option<i32>) -> Option<String> {
    match codec {
        "h264" => {
            let p = match profile {
                Some("Main") => 0x4D,
                Some("Baseline" | "Constrained Baseline") => 0x42,
                Some("High 10") => 0x6E,
                _ => 0x64,
            };
            Some(format!("avc1.{p:02X}00{:02X}", level.unwrap_or(40)))
        }
        "hevc" => {
            let main10 = profile.is_some_and(|p| p.contains("10"));
            Some(format!(
                "hvc1.{}.{}.L{}.90",
                if main10 { 2 } else { 1 },
                if main10 { 4 } else { 6 },
                level.unwrap_or(120).min(HLS_MAX_HEVC_LEVEL)
            ))
        }
        "aac" => Some("mp4a.40.2".into()),
        "ac3" => Some("ac-3".into()),
        "eac3" => Some("ec-3".into()),
        "mp3" => Some("mp4a.40.34".into()),
        "opus" => Some("Opus".into()),
        "flac" => Some("fLaC".into()),
        _ => None,
    }
}

pub fn video_range(transfer: Option<&str>) -> &'static str {
    match transfer {
        Some("smpte2084") => "PQ",
        Some("arib-std-b67") => "HLG",
        _ => "SDR",
    }
}

/// Picture size of a video transcode: fitted into 1920x1080 with the aspect kept, never larger
/// than the source, both sides even. One function for the playlist and the ffmpeg scale filter
/// so the announced `RESOLUTION` is what the stream has.
pub fn transcode_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (u64::from(width.max(2)), u64::from(height.max(2)));
    // Largest factor that keeps both sides inside the box, as a fraction num/den <= 1.
    let (num, den) = if w * 1080 > h * 1920 {
        (1920.min(w), w)
    } else {
        (1080.min(h), h)
    };
    let even = |v: u64| ((((v * num) + den / 2) / den) as u32 & !1).max(2);
    (even(w), even(h))
}

/// `CODECS` value of a video transcode: High profile, level 4.2. 1080 lines at more than
/// 30 frames per second need 4.2, and VideoToolbox and OpenH264 both write 4.2 by default.
pub const TRANSCODE_VIDEO_CODEC: &str = "avc1.64002A";

/// Values for the master playlist's `EXT-X-STREAM-INF`.
#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    pub codecs: Vec<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Frames per second; AVPlayer refuses 4K HDR without `FRAME-RATE` (M3 phase 4).
    pub frame_rate: Option<f64>,
    pub range: &'static str,
    /// Peak bits per second over all segments (S1b: must include audio).
    pub peak_bps: u64,
    pub average_bps: u64,
}

/// What the master playlist lists besides the video; without subtitles it stays as it was.
#[derive(Clone, Debug, Default)]
pub struct Renditions {
    pub subtitles: Vec<Track>,
    /// The track that shows without being asked.
    pub initial: Option<u32>,
    /// Language of the sound inside the stream (BCP 47): players weigh subtitles against it.
    pub audio: Option<String>,
    /// The page shows the subtitles itself; the playlist does not list them.
    pub apart: bool,
}

impl Renditions {
    /// The `EXT-X-MEDIA` lines.
    fn lines(&self) -> String {
        // Quoted strings of a playlist hold neither quotes nor line breaks.
        let quoted = |s: &str| {
            s.replace('"', "'")
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
        };
        let yes = |b: bool| if b { "YES" } else { "NO" };
        let kind = |t: &Track| (t.language.clone(), t.forced, t.sdh);
        let mut out = String::new();
        if let Some(audio) = &self.audio {
            let audio = quoted(audio);
            out.push_str(&format!(
                "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"sound\",NAME=\"{audio}\",LANGUAGE=\"{audio}\",\
                 DEFAULT=YES,AUTOSELECT=YES\n"
            ));
        }
        for (i, t) in self.subtitles.iter().enumerate() {
            // Players pick by language and kind (RFC 8216, 4.3.4.1.1); a second track of the same
            // is for the person to pick.
            let first = self.subtitles[..i]
                .iter()
                .all(|other| kind(other) != kind(t));
            out.push_str(&format!(
                "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"{}\"",
                quoted(&t.name)
            ));
            if let Some(language) = &t.language {
                out.push_str(&format!(",LANGUAGE=\"{}\"", quoted(language)));
            }
            out.push_str(&format!(
                ",DEFAULT={},AUTOSELECT={},FORCED={}",
                yes(self.initial == Some(t.id)),
                yes(first),
                yes(t.forced)
            ));
            if t.sdh {
                out.push_str(
                    ",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,\
                     public.accessibility.describes-music-and-sound\"",
                );
            }
            out.push_str(&format!(",URI=\"s{}.m3u8\"\n", t.id));
        }
        out
    }
}

pub fn master_playlist(variant: &Variant, media_uri: &str, renditions: &Renditions) -> String {
    let mut attrs = vec![
        format!("BANDWIDTH={}", variant.peak_bps.max(1)),
        format!("AVERAGE-BANDWIDTH={}", variant.average_bps.max(1)),
    ];
    if !variant.codecs.is_empty() {
        attrs.push(format!("CODECS=\"{}\"", variant.codecs.join(",")));
    }
    if let (Some(w), Some(h)) = (variant.width, variant.height) {
        attrs.push(format!("RESOLUTION={w}x{h}"));
    }
    if let Some(fps) = variant.frame_rate.filter(|f| *f > 0.0) {
        attrs.push(format!("FRAME-RATE={fps:.3}"));
    }
    attrs.push(format!("VIDEO-RANGE={}", variant.range));
    let mut lines = String::new();
    match renditions {
        Renditions { subtitles, .. } if subtitles.is_empty() => {}
        // Without this Safari adds a nameless track of its own and turns the page's off.
        Renditions { apart: true, .. } => attrs.push("CLOSED-CAPTIONS=NONE".to_owned()),
        _ => {
            lines = renditions.lines();
            if renditions.audio.is_some() {
                attrs.push("AUDIO=\"sound\"".to_owned());
            }
            attrs.push("SUBTITLES=\"subs\"".to_owned());
        }
    }
    format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n{lines}#EXT-X-STREAM-INF:{}\n{media_uri}\n",
        attrs.join(",")
    )
}

pub fn media_playlist(segments: &[Segment]) -> String {
    vod_playlist(segments, "#EXT-X-MAP:URI=\"init.mp4\"\n", |i| {
        format!("{i}.m4s")
    })
}

/// Level 3.0 is above what a picture of [`PICTURE_WIDTH`] needs, whichever encoder wrote it.
const PICTURE_CODEC: &str = "avc1.64001E";
/// Width of the pictures over the timeline.
const PICTURE_WIDTH: u32 = 480;

/// Size of the pictures for a video of this size.
pub fn picture_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
    let high = (u64::from(PICTURE_WIDTH) * h / w).clamp(2, u64::from(PICTURE_WIDTH));
    (PICTURE_WIDTH, high as u32 & !1)
}

/// Line of the master playlist for the pictures a player shows while somebody scrubs (D126).
pub fn picture_stream((width, height): (u32, u32)) -> String {
    format!(
        "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=200000,AVERAGE-BANDWIDTH=20000,CODECS=\"{PICTURE_CODEC}\",\
         RESOLUTION={width}x{height},VIDEO-RANGE=SDR,URI=\"t.m3u8\"\n"
    )
}

/// One picture per segment, the keyframe it starts with.
pub fn picture_playlist(segments: &[Segment]) -> String {
    vod_playlist(
        segments,
        "#EXT-X-I-FRAMES-ONLY\n#EXT-X-MAP:URI=\"t.mp4\"\n",
        |i| format!("t{i}.m4s"),
    )
}

/// Playlist of one subtitle track, cut like the video.
pub fn subtitle_playlist(segments: &[Segment], track: u32) -> String {
    vod_playlist(segments, "", |i| format!("s{track}-{i}.vtt"))
}

fn vod_playlist(segments: &[Segment], map: &str, uri: impl Fn(usize) -> String) -> String {
    let target = segments
        .iter()
        .map(|s| s.duration.ceil() as u64)
        .max()
        .unwrap_or(6)
        .max(1);
    let mut out = format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-INDEPENDENT-SEGMENTS\n{map}"
    );
    for (i, s) in segments.iter().enumerate() {
        out.push_str(&format!("#EXTINF:{:.3},\n{}\n", s.duration, uri(i)));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

/// Peak and average bits per second from segment sizes; falls back to the file average.
pub fn bandwidth(segments: &[Segment], file_size: u64, duration: f64) -> (u64, u64) {
    let average = if duration > 0.0 {
        (file_size as f64 * 8.0 / duration) as u64
    } else {
        0
    };
    let peak = segments
        .iter()
        .filter(|s| s.duration >= 1.0)
        .filter_map(|s| s.bytes.map(|b| (b as f64 * 8.0 / s.duration) as u64))
        .max()
        .unwrap_or(average * 2);
    (peak.max(average), average)
}

/// Progress counts as watched from this share of the runtime.
pub const WATCHED_SHARE: f64 = 0.9;

pub fn is_watched(position: f64, duration: f64) -> bool {
    duration > 0.0 && position >= duration * WATCHED_SHARE
}

#[cfg(test)]
mod tests {
    #[test]
    fn pictures_keep_the_shape_of_the_film() {
        use super::picture_size;
        assert_eq!(picture_size(3840, 2160), (480, 270));
        assert_eq!(picture_size(1920, 800), (480, 200));
        assert_eq!(picture_size(1440, 1080), (480, 360));
        assert_eq!(picture_size(1080, 1920), (480, 480));
        assert_eq!(picture_size(0, 0), (480, 480));
    }

    #[test]
    fn transcode_size_fits_the_box() {
        use super::transcode_size;
        // 4K scope (2.39:1) and 4K 1.85:1 are limited by the width, 16:9 by both.
        assert_eq!(transcode_size(3840, 1608), (1920, 804));
        assert_eq!(transcode_size(3840, 2076), (1920, 1038));
        assert_eq!(transcode_size(3840, 2160), (1920, 1080));
        // Taller than 16:9 is limited by the height.
        assert_eq!(transcode_size(1440, 1080), (1440, 1080));
        assert_eq!(transcode_size(2880, 2160), (1440, 1080));
        // Never upscaled, odd sizes become even.
        assert_eq!(transcode_size(1280, 720), (1280, 720));
        assert_eq!(transcode_size(853, 479), (852, 478));
    }

    use super::*;

    fn stream(index: u32, kind: StreamKind, codec: &str, lang: Option<&str>) -> StreamInfo {
        StreamInfo {
            index,
            kind,
            codec: codec.into(),
            language: lang.map(Into::into),
            default: false,
            color_transfer: None,
            sample_rate: None,
            stereo: None,
        }
    }

    #[test]
    fn packed_3d_plays_one_eye_through_a_transcode() {
        let mut file = mkv("h264", &[("aac", "ger")]);
        file.streams[0].stereo = Some(Stereo::TopBottom);
        let d = decide(&file, &safari(), &[], &allowed()).unwrap();
        assert_eq!(
            (d.mode, d.reason.as_str()),
            (Mode::VideoTranscode, "stereo_3d")
        );
        file.streams[0].stereo = Some(Stereo::Mono);
        assert_eq!(
            decide(&file, &safari(), &[], &allowed()).unwrap().mode,
            Mode::Remux
        );
        assert_eq!(
            Stereo::from_probe(Some("top and bottom"), None),
            Stereo::TopBottom
        );
        assert_eq!(
            Stereo::from_probe(None, Some("left_right")),
            Stereo::SideBySide
        );
        assert_eq!(Stereo::from_probe(None, Some("block_lr")), Stereo::Mono);
        // Half packings stretch back to the frame, full ones keep one eye's size.
        assert_eq!(eye_size(1920, 1080, Stereo::TopBottom), (1920, 1080));
        assert_eq!(eye_size(1920, 1080, Stereo::SideBySide), (1920, 1080));
        assert_eq!(eye_size(1920, 2160, Stereo::TopBottom), (1920, 1080));
        assert_eq!(eye_size(3840, 1080, Stereo::SideBySide), (1920, 1080));
        assert_eq!(eye_size(1920, 800, Stereo::Mono), (1920, 800));
    }

    #[test]
    fn only_the_selected_44_khz_matroska_ac3_track_needs_the_timing_workaround() {
        let mut file = mkv("h264", &[("ac3", "ger"), ("ac3", "eng")]);
        file.streams[1].sample_rate = Some(44_100);
        file.streams[2].sample_rate = Some(48_000);
        let german = decide(&file, &safari(), &["ger".into()], &allowed()).unwrap();
        assert_eq!((german.mode, german.audio), (Mode::AudioTranscode, Some(1)));
        assert_eq!(german.reason, "ac3_matroska_timing");
        let english = decide(&file, &safari(), &["eng".into()], &allowed()).unwrap();
        assert_eq!((english.mode, english.audio), (Mode::Remux, Some(2)));
        file.container = "mp4".into();
        assert_eq!(
            decide(&file, &safari(), &[], &allowed()).unwrap().mode,
            Mode::Direct
        );
    }

    fn mkv(video: &str, audio: &[(&str, &str)]) -> FileInfo {
        let mut streams = vec![stream(0, StreamKind::Video, video, None)];
        for (i, (codec, lang)) in audio.iter().enumerate() {
            streams.push(stream(i as u32 + 1, StreamKind::Audio, codec, Some(lang)));
        }
        FileInfo {
            container: "matroska,webm".into(),
            streams,
            duration: 100.0,
            size: 100_000_000,
            subtitles_beside: false,
        }
    }

    fn safari() -> Capabilities {
        Capabilities {
            containers: vec!["mp4".into()],
            video: vec!["h264".into(), "hevc".into()],
            audio: vec!["aac".into(), "ac3".into(), "eac3".into()],
            hls: true,
            hdr: true,
            subtitles: Wanted::All,
        }
    }

    fn allowed() -> Policy {
        Policy {
            may_transcode_video: true,
            encoder_available: true,
            ..Policy::default()
        }
    }

    #[test]
    fn s1_inventory_decisions() {
        let de = ["ger".to_owned()];
        let d = decide(&mkv("hevc", &[("ac3", "ger")]), &safari(), &de, &allowed()).unwrap();
        assert_eq!(
            (d.mode, d.reason.as_str()),
            (Mode::Remux, "container_matroska")
        );
        let d = decide(
            &mkv("h264", &[("dts", "ger"), ("ac3", "eng")]),
            &safari(),
            &de,
            &allowed(),
        )
        .unwrap();
        assert_eq!(
            (d.mode, d.reason.as_str(), d.audio),
            (Mode::AudioTranscode, "audio_codec_dts", Some(1))
        );
        let d = decide(&mkv("vvc", &[("ac3", "ger")]), &safari(), &de, &allowed()).unwrap();
        assert_eq!(
            (d.mode, d.reason.as_str()),
            (Mode::VideoTranscode, "video_codec_vvc")
        );
        let mut mp4 = mkv("h264", &[("aac", "ger")]);
        mp4.container = "mov,mp4,m4a,3gp,3g2,mj2".into();
        assert_eq!(
            decide(&mp4, &safari(), &de, &allowed()).unwrap().mode,
            Mode::Direct
        );
        // Subtitles in a file next to it need a playlist; a device without HLS plays on directly.
        mp4.subtitles_beside = true;
        let mut caps = safari();
        let d = decide(&mp4, &caps, &de, &allowed()).unwrap();
        assert_eq!((d.mode, d.reason.as_str()), (Mode::Remux, "subtitle_file"));
        caps.hls = false;
        assert_eq!(
            decide(&mp4, &caps, &de, &allowed()).unwrap().mode,
            Mode::Direct
        );
    }

    #[test]
    fn preferred_language_wins_and_changes_direct_to_remux() {
        let mut mp4 = mkv("h264", &[("aac", "eng"), ("aac", "ger")]);
        mp4.container = "mov,mp4,m4a,3gp,3g2,mj2".into();
        let d = decide(&mp4, &safari(), &["ger".into()], &allowed()).unwrap();
        assert_eq!((d.mode, d.audio), (Mode::Remux, Some(2)));
        let d = decide(&mp4, &safari(), &[], &allowed()).unwrap();
        assert_eq!((d.mode, d.audio), (Mode::Direct, Some(1)));
    }

    #[test]
    fn video_transcode_needs_right_and_encoder() {
        let file = mkv("vvc", &[("aac", "ger")]);
        let e = decide(&file, &safari(), &[], &Policy::default()).unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_str()),
            ("transcode_not_permitted", "video_codec_vvc")
        );
        let no_encoder = Policy {
            may_transcode_video: true,
            ..Policy::default()
        };
        assert_eq!(
            decide(&file, &safari(), &[], &no_encoder).unwrap_err().code,
            "unsupported_media"
        );
    }

    #[test]
    fn hdr_and_remote_bitrate() {
        let mut file = mkv("hevc", &[("aac", "ger")]);
        file.streams[0].color_transfer = Some("smpte2084".into());
        let mut caps = safari();
        caps.hdr = false;
        assert_eq!(
            decide(&file, &caps, &[], &allowed()).unwrap().reason,
            "hdr_not_supported"
        );
        let file = mkv("h264", &[("aac", "ger")]); // 8000 kbit/s
        let remote = Policy {
            remote: true,
            remote_bitrate_kbps: Some(4000),
            ..allowed()
        };
        let d = decide(&file, &safari(), &[], &remote).unwrap();
        assert_eq!(
            (d.mode, d.reason.as_str(), d.video_kbps),
            (Mode::VideoTranscode, "remote_bitrate_limit", Some(3744))
        );
        let home = Policy {
            remote: false,
            ..remote
        };
        assert_eq!(
            decide(&file, &safari(), &[], &home).unwrap().mode,
            Mode::Remux
        );
    }

    #[test]
    fn segments_follow_seek_points() {
        let points: Vec<SeekPoint> = [0.0, 2.0, 4.0, 6.0, 8.0, 12.5, 13.0, 19.0, 99.6]
            .iter()
            .enumerate()
            .map(|(i, t)| SeekPoint {
                time: *t,
                pos: i as u64 * 1000,
            })
            .collect();
        let segs = plan_segments(&points, 100.0, 10_000);
        let starts: Vec<f64> = segs.iter().map(|s| s.start).collect();
        assert_eq!(starts, vec![0.0, 6.0, 12.5, 19.0]);
        assert_eq!(segs[0].bytes, Some(3000));
        assert!((segs[3].duration - 81.0).abs() < 1e-9);
        assert_eq!(segs[3].bytes, Some(10_000 - 7000));
        let playlist = media_playlist(&segs);
        assert!(playlist.contains("#EXT-X-TARGETDURATION:81\n"));
        assert!(playlist.contains("#EXTINF:6.500,\n2.m4s\n"));
        assert!(playlist.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn codec_strings_match_spike_s1() {
        assert_eq!(
            codec_string("h264", Some("High"), Some(41)).unwrap(),
            "avc1.640029"
        );
        assert_eq!(
            codec_string("hevc", Some("Main 10"), Some(150)).unwrap(),
            "hvc1.2.4.L150.90"
        );
        assert_eq!(codec_string("eac3", None, None).unwrap(), "ec-3");
        assert_eq!(
            codec_string("hevc", Some("Main 10"), Some(186)).unwrap(),
            "hvc1.2.4.L153.90"
        );
        let master = master_playlist(
            &Variant {
                codecs: vec!["hvc1.2.4.L150.90".into(), "ac-3".into()],
                width: Some(3840),
                height: Some(1600),
                frame_rate: Some(24000.0 / 1001.0),
                range: video_range(Some("smpte2084")),
                peak_bps: 30_000_000,
                average_bps: 12_000_000,
            },
            "media.m3u8",
            &Renditions::default(),
        );
        assert!(master.contains(
            "BANDWIDTH=30000000,AVERAGE-BANDWIDTH=12000000,CODECS=\"hvc1.2.4.L150.90,ac-3\",RESOLUTION=3840x1600,FRAME-RATE=23.976,VIDEO-RANGE=PQ\nmedia.m3u8"
        ));
    }

    #[test]
    fn subtitles_join_the_playlists_without_touching_others() {
        let variant = Variant {
            codecs: vec!["avc1.640029".into()],
            width: None,
            height: None,
            frame_rate: None,
            range: "SDR",
            peak_bps: 2,
            average_bps: 1,
        };
        let track = |id, name: &str, language: Option<&str>, forced, sdh| Track {
            id,
            name: name.into(),
            language: language.map(Into::into),
            forced,
            sdh,
        };
        let tracks = [
            track(0, "Deutsch", Some("de"), false, false),
            track(1, "Deutsch (erzwungen)", Some("de"), true, false),
            track(2, "Deutsch 2", Some("de"), false, false),
            track(1000, "Der \"Schnitt\"\n", None, false, true),
        ];
        let listed = Renditions {
            subtitles: tracks.to_vec(),
            initial: Some(0),
            audio: Some("de".into()),
            apart: false,
        };
        assert_eq!(
            master_playlist(&variant, "media.m3u8", &listed),
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"sound\",NAME=\"de\",LANGUAGE=\"de\",\
             DEFAULT=YES,AUTOSELECT=YES\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Deutsch\",LANGUAGE=\"de\",\
             DEFAULT=YES,AUTOSELECT=YES,FORCED=NO,URI=\"s0.m3u8\"\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Deutsch (erzwungen)\",LANGUAGE=\"de\",\
             DEFAULT=NO,AUTOSELECT=YES,FORCED=YES,URI=\"s1.m3u8\"\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Deutsch 2\",LANGUAGE=\"de\",\
             DEFAULT=NO,AUTOSELECT=NO,FORCED=NO,URI=\"s2.m3u8\"\n\
             #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Der 'Schnitt'\",\
             DEFAULT=NO,AUTOSELECT=YES,FORCED=NO,\
             CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,\
             public.accessibility.describes-music-and-sound\",URI=\"s1000.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=2,AVERAGE-BANDWIDTH=1,CODECS=\"avc1.640029\",\
             VIDEO-RANGE=SDR,AUDIO=\"sound\",SUBTITLES=\"subs\"\nmedia.m3u8\n"
        );
        let mut other = Renditions {
            apart: true,
            ..listed
        };
        let plain = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=2,\
             AVERAGE-BANDWIDTH=1,CODECS=\"avc1.640029\",VIDEO-RANGE=SDR\nmedia.m3u8\n";
        assert_eq!(
            master_playlist(&variant, "media.m3u8", &other),
            plain.replace("=SDR", "=SDR,CLOSED-CAPTIONS=NONE")
        );
        other.subtitles.clear();
        assert_eq!(
            master_playlist(&variant, "media.m3u8", &other),
            plain,
            "a playlist without subtitles stays as it was"
        );
        let segments = [Segment {
            start: 0.0,
            duration: 6.5,
            bytes: None,
        }];
        assert_eq!(
            subtitle_playlist(&segments, 3),
            media_playlist(&segments)
                .replace("#EXT-X-MAP:URI=\"init.mp4\"\n", "")
                .replace("0.m4s", "s3-0.vtt")
        );
    }

    #[test]
    fn watched_from_ninety_percent() {
        assert!(!is_watched(89.0, 100.0));
        assert!(is_watched(90.0, 100.0));
        assert!(!is_watched(10.0, 0.0));
    }
}
