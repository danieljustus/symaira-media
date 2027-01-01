//! ffprobe adapter: runs ffprobe as a child process and keeps only what decisions need (ADR 0002).

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use symmedia_domain::playback::{DolbyVision, Stereo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    Other,
}

/// One stream as stored in `media_file.streams`; track languages are data, not release names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stream {
    pub index: u32,
    pub kind: StreamKind,
    pub codec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pix_fmt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_transfer: Option<String>,
    /// Where a sound track begins, in seconds: the server counts its samples from there. Rows from
    /// before lack it; those with sound it has to decode are probed again by the next scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    /// Frames per second of a video stream, `0` when ffprobe does not know. AVPlayer refuses 4K
    /// HDR variants without `FRAME-RATE` (M3 phase 4). Rows from before lack it and are probed
    /// again by the next scan (`library::file_index`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    /// Picture packing of a video stream (3D). Rows from before lack it and are probed again by
    /// the next scan (`library::file_index`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stereo: Option<Stereo>,
    /// HDR metadata that changes with the picture, looked for in every 10-bit video. Rows from
    /// before lack it and are probed again by the next scan (`library::file_index`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_hdr: Option<DynamicHdr>,
    /// Whether the picture of a video stream may carry closed captions (EIA-608/708): `false`
    /// only when there are none to find, `true` also when ffprobe could not say. Rows from before
    /// lack it and are probed again by the next scan (`library::file_index`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_captions: Option<bool>,
    /// HEVC of the High tier, as on UHD discs: players compare it with what a playlist announces.
    #[serde(default, skip_serializing_if = "is_false")]
    pub high_tier: bool,
    /// The file marks a sound track as commentary or for people who hear or see badly.
    #[serde(default, skip_serializing_if = "is_false")]
    pub aside: bool,
    /// HEVC in an MP4 file as `hev1`, with the parameter sets inside the samples.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sets_in_samples: bool,
    pub default: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DynamicHdr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dolby_vision: Option<DolbyVision>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hdr10_plus: bool,
}

fn is_false(b: &bool) -> bool {
    !b
}

impl Stream {
    pub fn dolby_vision(&self) -> Option<DolbyVision> {
        self.dynamic_hdr?.dolby_vision
    }

    pub fn hdr10_plus(&self) -> bool {
        self.dynamic_hdr.is_some_and(|h| h.hdr10_plus)
    }

    /// A sound track that is not the film's own sound, by its mark or its name.
    pub fn is_aside(&self) -> bool {
        const WORDS: [&str; 12] = [
            "commentary",
            "comments",
            "kommentar",
            "audiokommentar",
            "audiodeskription",
            "description",
            "descriptive",
            "hörfilm",
            "ad",
            "isolated",
            "karaoke",
            "neusynchro",
        ];
        let title = self.title.as_deref().unwrap_or_default().to_lowercase();
        let mut words = title.split(|c: char| !c.is_alphanumeric());
        self.aside || words.any(|w| WORDS.contains(&w))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Probe {
    pub container: Option<String>,
    pub duration: Option<f64>,
    pub streams: Vec<Stream>,
    /// Container tags with lower-case keys (`title`, `album`, `artist`, `track`); audiobooks
    /// are recognised by them (Stufe 2). Not stored for video files.
    #[serde(skip)]
    pub tags: std::collections::BTreeMap<String, String>,
    /// Chapter marks of the container (M4B audiobooks), in order.
    #[serde(skip)]
    pub chapters: Vec<ProbeChapter>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProbeChapter {
    pub title: Option<String>,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("ffprobe could not be started: {0}")]
    Spawn(std::io::Error),
    #[error("ffprobe failed: {0}")]
    Failed(String),
    #[error("ffprobe output not understood: {0}")]
    Parse(serde_json::Error),
}

#[derive(Deserialize)]
struct RawOutput {
    #[serde(default)]
    streams: Vec<RawStream>,
    format: Option<RawFormat>,
    #[serde(default)]
    chapters: Vec<RawChapter>,
}

#[derive(Deserialize)]
struct RawFormat {
    format_name: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    tags: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawChapter {
    start_time: Option<String>,
    end_time: Option<String>,
    #[serde(default)]
    tags: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct RawStream {
    index: u32,
    codec_type: Option<String>,
    codec_name: Option<String>,
    profile: Option<String>,
    level: Option<i32>,
    channels: Option<u32>,
    sample_rate: Option<String>,
    start_time: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    codec_tag_string: Option<String>,
    color_transfer: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    #[serde(default)]
    disposition: RawDisposition,
    #[serde(default)]
    tags: RawTags,
    #[serde(default)]
    side_data_list: Vec<RawSideData>,
}

#[derive(Deserialize)]
struct RawSideData {
    side_data_type: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    dv_profile: Option<u8>,
    dv_level: Option<u8>,
    rpu_present_flag: Option<u8>,
    dv_bl_signal_compatibility_id: Option<u8>,
}

impl RawSideData {
    fn dolby_vision(&self) -> Option<DolbyVision> {
        (self.rpu_present_flag == Some(1)).then_some(DolbyVision {
            profile: self.dv_profile?,
            level: self.dv_level?,
            base: self.dv_bl_signal_compatibility_id.unwrap_or(0),
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawDisposition {
    default: u8,
    comment: u8,
    hearing_impaired: u8,
    visual_impaired: u8,
    karaoke: u8,
}

#[derive(Deserialize, Default)]
struct RawTags {
    language: Option<String>,
    title: Option<String>,
    stereo_mode: Option<String>,
}

/// Codecs whose pictures carry captions that ffmpeg reads out, and so can a player.
const CAPTIONED: [&str; 4] = ["h264", "hevc", "mpeg2video", "av1"];

/// `24000/1001` as frames per second; `None` for `0/0` and other nonsense.
fn rate(value: Option<&str>) -> Option<f64> {
    let (n, d) = value?.split_once('/')?;
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    let fps = n / d;
    (fps.is_finite() && fps > 0.0 && fps < 1000.0).then_some(fps)
}

/// Parses `ffprobe -show_format -show_streams -of json` output.
pub fn parse(output: &[u8]) -> Result<Probe, ProbeError> {
    let raw: RawOutput = serde_json::from_slice(output).map_err(ProbeError::Parse)?;
    let streams = raw
        .streams
        .into_iter()
        .map(|s| {
            let kind = match s.codec_type.as_deref() {
                Some("video") => StreamKind::Video,
                Some("audio") => StreamKind::Audio,
                Some("subtitle") => StreamKind::Subtitle,
                _ => StreamKind::Other,
            };
            let frame_rate = (kind == StreamKind::Video).then(|| {
                rate(s.avg_frame_rate.as_deref())
                    .or_else(|| rate(s.r_frame_rate.as_deref()))
                    .unwrap_or(0.0)
            });
            let stereo = (kind == StreamKind::Video).then(|| {
                let side = s
                    .side_data_list
                    .iter()
                    .find(|d| d.side_data_type.as_deref() == Some("Stereo 3D"))
                    .and_then(|d| d.kind.as_deref());
                Stereo::from_probe(side, s.tags.stereo_mode.as_deref())
            });
            let ten_bit = s.pix_fmt.as_deref().is_some_and(|f| f.contains("10"));
            let dynamic_hdr = (kind == StreamKind::Video && ten_bit).then(|| DynamicHdr {
                dolby_vision: s.side_data_list.iter().find_map(RawSideData::dolby_vision),
                hdr10_plus: false,
            });
            (s, kind, frame_rate, stereo, dynamic_hdr)
        })
        .map(|(s, kind, frame_rate, stereo, dynamic_hdr)| Stream {
            // Only decoded pictures show captions, see `run_with_timeout`; other codecs have none.
            closed_captions: (kind == StreamKind::Video
                && !CAPTIONED.contains(&s.codec_name.as_deref().unwrap_or_default()))
            .then_some(false),
            index: s.index,
            kind,
            codec: s.codec_name.unwrap_or_else(|| "unknown".into()),
            profile: s.profile,
            // ffprobe reports -99 for "unknown".
            level: s.level.filter(|l| *l > 0),
            // "und" carries no information; treat it as unknown.
            language: s.tags.language.filter(|l| l != "und"),
            title: s.tags.title,
            channels: s.channels,
            sample_rate: s.sample_rate.and_then(|rate| rate.parse().ok()),
            width: s.width,
            height: s.height,
            pix_fmt: s.pix_fmt,
            color_transfer: s.color_transfer,
            start: (kind == StreamKind::Audio)
                .then(|| s.start_time.and_then(|t| t.parse().ok()).unwrap_or(0.0)),
            frame_rate,
            stereo,
            dynamic_hdr,
            high_tier: false,
            aside: kind == StreamKind::Audio
                && [
                    s.disposition.comment,
                    s.disposition.hearing_impaired,
                    s.disposition.visual_impaired,
                    s.disposition.karaoke,
                ]
                .contains(&1),
            sets_in_samples: matches!(s.codec_tag_string.as_deref(), Some("hev1" | "dvhe")),
            default: s.disposition.default == 1,
        })
        .collect();
    let chapters = raw
        .chapters
        .into_iter()
        .filter_map(|c| {
            Some(ProbeChapter {
                title: lower_keys(c.tags).remove("title"),
                start: c.start_time?.parse().ok()?,
                end: c.end_time?.parse().ok()?,
            })
        })
        .collect();
    let format = raw.format;
    let tags = format
        .as_ref()
        .map(|f| lower_keys(f.tags.clone()))
        .unwrap_or_default();
    Ok(Probe {
        container: format.as_ref().and_then(|f| f.format_name.clone()),
        duration: format.and_then(|f| f.duration).and_then(|d| d.parse().ok()),
        streams,
        tags,
        chapters,
    })
}

/// Tag keys differ in case between containers (ID3 `title`, Vorbis `TITLE`); values that are
/// not text are dropped, blank ones too.
fn lower_keys(
    tags: std::collections::BTreeMap<String, serde_json::Value>,
) -> std::collections::BTreeMap<String, String> {
    tags.into_iter()
        .filter_map(|(k, v)| {
            let v = v.as_str()?.trim().to_owned();
            (!v.is_empty()).then(|| (k.to_ascii_lowercase(), v))
        })
        .collect()
}

/// A probe that takes longer is killed; real files answer within seconds, a hang (dead
/// network share, broken file) must not block a whole scan.
pub const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

pub fn run(ffprobe: &Path, file: &Path) -> Result<Probe, ProbeError> {
    run_with_timeout(ffprobe, file, PROBE_TIMEOUT)
}

/// [`run`] for a film that is still loading: looks at its beginning only, because a place further
/// on would have to arrive first. The import probes the whole file.
pub fn run_while_loading(ffprobe: &Path, url: &str) -> Result<Probe, ProbeError> {
    probe(ffprobe, Path::new(url), PROBE_TIMEOUT, &[BEGINNING])
}

pub fn run_with_timeout(
    ffprobe: &Path,
    file: &Path,
    timeout: std::time::Duration,
) -> Result<Probe, ProbeError> {
    probe(ffprobe, file, timeout, &[THROUGHOUT, BEGINNING])
}

fn probe(
    ffprobe: &Path,
    file: &Path,
    timeout: std::time::Duration,
    looks: &[&str],
) -> Result<Probe, ProbeError> {
    let args = ["-show_format", "-show_streams", "-show_chapters"];
    let mut probe = parse(&answer(ffprobe, &args, file, timeout)?)?;
    let hevc = |s: &&mut Stream| s.kind == StreamKind::Video && s.codec == "hevc";
    if let Some(video) = probe.streams.iter_mut().find(hevc) {
        // Only the pictures themselves carry HDR10+, and only they say whether a remux kept the
        // Dolby Vision its container still names: announced without it, AVPlayer stays black.
        let stream = video.index.to_string();
        let args = [
            "-select_streams",
            &stream,
            "-read_intervals",
            "%+#1",
            "-show_data",
            "-show_entries",
            "stream=extradata:frame_side_data=side_data_type",
        ];
        let first = answer(ffprobe, &args, file, timeout).ok();
        let first = first.map(|out| first_picture(&out)).unwrap_or_default();
        let has = |part: &str| first.kinds.iter().any(|k| k.contains(part));
        video.high_tier = first.high_tier;
        if video.dynamic_hdr.is_some() {
            video.dynamic_hdr = Some(DynamicHdr {
                dolby_vision: video.dolby_vision().filter(|_| has("Dolby Vision")),
                hdr10_plus: has("2094-40") || has("HDR10+"),
            });
        }
    }
    let videos = probe.streams.iter_mut();
    for video in videos.filter(|s| s.kind == StreamKind::Video && s.closed_captions.is_none()) {
        video.closed_captions = Some(captions(ffprobe, video.index, file, timeout, looks));
    }
    Ok(probe)
}

/// Where [`captions`] looks, about two seconds each.
const BEGINNING: &str = "%+#60";
const THROUGHOUT: &str = "%+#60,40%+#60,80%+#60";

/// Looks for captions in the pictures of a video stream. Broadcasts and discs carry them in every
/// picture or group of pictures, also while nothing is said, but they may begin only after an
/// intro (#92). Places given in percent need a file that knows its length, so the first of `looks`
/// that gets an answer counts.
// ponytail: captions that stop before 40 % are missed; look in more places when that shows up.
fn captions(
    ffprobe: &Path,
    stream: u32,
    file: &Path,
    timeout: std::time::Duration,
    looks: &[&str],
) -> bool {
    let stream = stream.to_string();
    let look = |intervals: &&str| {
        let args = [
            // ffprobe 8 and later report `closed_captions` only with it.
            "-analyze_frames",
            "-threads",
            "0",
            "-select_streams",
            &stream,
            "-count_frames",
            "-read_intervals",
            intervals,
            "-show_entries",
            "stream=closed_captions,nb_read_frames",
        ];
        // Older ones do not know that option; counting the pictures is enough for them to tell.
        answer(ffprobe, &args, file, timeout)
            .or_else(|_| answer(ffprobe, &args[1..], file, timeout))
            .ok()
    };
    looks
        .iter()
        .find_map(look)
        .is_none_or(|out| may_carry_captions(&out))
}

/// Reads the answer of [`captions`]: only pictures that were looked at rule captions out.
fn may_carry_captions(output: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        streams: Vec<Seen>,
    }
    #[derive(Deserialize)]
    struct Seen {
        closed_captions: Option<u8>,
        nb_read_frames: Option<String>,
    }
    let Ok(raw) = serde_json::from_slice::<Raw>(output) else {
        return true;
    };
    !raw.streams.first().is_some_and(|s| {
        let read = s.nb_read_frames.as_deref().and_then(|n| n.parse().ok());
        s.closed_captions == Some(0) && read.is_some_and(|n: u64| n > 0)
    })
}

/// What the beginning of a HEVC stream says beyond the container.
#[derive(Default)]
struct FirstPicture {
    /// Kinds of side data of the first picture.
    kinds: Vec<String>,
    high_tier: bool,
}

/// Reads `ffprobe -show_data -show_entries stream=extradata:frame_side_data` output.
fn first_picture(output: &[u8]) -> FirstPicture {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        frames: Vec<Frame>,
        #[serde(default)]
        streams: Vec<Extra>,
    }
    #[derive(Deserialize)]
    struct Frame {
        #[serde(default)]
        side_data_list: Vec<RawSideData>,
    }
    #[derive(Deserialize)]
    struct Extra {
        extradata: Option<String>,
    }
    let Ok(raw) = serde_json::from_slice::<Raw>(output) else {
        return FirstPicture::default();
    };
    // A hex dump, "00000000: 0122 2000 ...": the configuration record starts with its version, the
    // next byte holds the tier in bit 5. Parameter sets without a record start with zeros.
    let dump = raw.streams.into_iter().find_map(|s| s.extradata);
    let record = dump.as_deref().and_then(|d| d.split_once(": 01"));
    let second = record.and_then(|(_, rest)| u8::from_str_radix(rest.get(..2)?, 16).ok());
    let data = raw.frames.into_iter().flat_map(|f| f.side_data_list);
    FirstPicture {
        kinds: data.filter_map(|d| d.side_data_type).collect(),
        high_tier: second.is_some_and(|b| b & 0x20 != 0),
    }
}

fn answer(
    ffprobe: &Path,
    args: &[&str],
    file: &Path,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, ProbeError> {
    /// A file's stream and chapter list is kilobytes; a crafted file with thousands of streams
    /// must not turn the answer into an unbounded allocation.
    const MAX_PROBE: u64 = 16 << 20;
    let mut child = Command::new(ffprobe)
        .args(["-v", "error"])
        .args(args)
        .args(["-of", "json"])
        .arg(file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(ProbeError::Spawn)?;
    // Drain both pipes in threads so a chatty probe never blocks on a full pipe.
    let out = child.stdout.take().expect("piped");
    let err = child.stderr.take().expect("piped");
    let out_reader = std::thread::spawn(move || crate::playback::bounded_read(out, MAX_PROBE));
    let err_reader = std::thread::spawn(move || crate::playback::error_text(err));
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(ProbeError::Spawn)? {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProbeError::Failed(format!(
                "ffprobe timed out after {} s",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let answer = out_reader
        .join()
        .unwrap_or(Ok(None))
        .map_err(ProbeError::Spawn)?
        .ok_or_else(|| ProbeError::Failed("ffprobe's answer is too large".into()))?;
    if !status.success() {
        let message = err_reader.join().unwrap_or_default();
        return Err(ProbeError::Failed(if message.is_empty() {
            format!("exit status {status}")
        } else {
            message
        }));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn hanging_probe_is_killed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("ffprobe");
        // exec, so the kill reaches the sleeping process itself.
        std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let result = run_with_timeout(
            &script,
            Path::new("x.mkv"),
            std::time::Duration::from_millis(300),
        );
        assert!(
            matches!(&result, Err(ProbeError::Failed(m)) if m.contains("timed out")),
            "{result:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// ffprobe dies when nobody reads its complaints: a damaged file with many of them must still
    /// be read, by the file probe and by the packet scan.
    #[cfg(unix)]
    #[test]
    fn many_complaints_do_not_make_a_file_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("ffprobe");
        // 200 KB of errors from the shell itself, then the answer; a closed pipe ends the shell.
        let noisy = |answer: &str| {
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\ni=0\nwhile [ $i -lt 2000 ]; do printf '%0100d\\n' 0 >&2; i=$((i+1)); \
                     done\nprintf '%s\\n' '{answer}'\n"
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        noisy(std::str::from_utf8(SAMPLE).unwrap().trim());
        let result = run_with_timeout(
            &script,
            Path::new("x.mkv"),
            std::time::Duration::from_secs(20),
        );
        assert_eq!(
            result.unwrap().container.as_deref(),
            Some("matroska,webm"),
            "the file probe reads on"
        );
        noisy("0.000000,48,K__");
        let points = crate::keyframes::ffprobe_keyframes(&script, Path::new("x.mkv")).unwrap();
        assert_eq!((points.len(), points[0].pos), (1, 48));
    }

    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/ffprobe_sample_mkv.json");

    #[test]
    fn parses_real_ffprobe_output() {
        let probe = parse(SAMPLE).unwrap();
        assert_eq!(probe.container.as_deref(), Some("matroska,webm"));
        assert!((probe.duration.unwrap() - 1.023).abs() < 1e-9);
        let summary: Vec<_> = probe
            .streams
            .iter()
            .map(|s| {
                (
                    s.kind,
                    s.codec.as_str(),
                    s.language.as_deref(),
                    s.channels,
                    s.default,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                // ffmpeg cleared the video default flag when audio 0 was marked default.
                (StreamKind::Video, "h264", None, None, false),
                (StreamKind::Audio, "aac", Some("ger"), Some(1), true),
                (StreamKind::Audio, "aac", Some("eng"), Some(6), false),
                (StreamKind::Subtitle, "subrip", Some("ger"), None, false),
            ]
        );
        assert_eq!(probe.streams[0].width, Some(320));
        assert_eq!(probe.streams[0].pix_fmt.as_deref(), Some("yuv420p"));
        assert_eq!(probe.streams[0].frame_rate, Some(25.0));
        assert_eq!(probe.streams[1].frame_rate, None, "audio has none");
        assert!((rate(Some("24000/1001")).unwrap() - 23.976).abs() < 1e-3);
        assert_eq!(rate(Some("0/0")), None);
        assert_eq!(probe.streams[0].stereo, Some(Stereo::Mono));
        assert_eq!(probe.streams[1].stereo, None, "audio has none");
    }

    /// Video stream of a half over-under 3D Matroska file, as the server's ffprobe reports it.
    #[test]
    fn packed_3d_is_recognised() {
        let out = br#"{"streams":[{"index":0,"codec_type":"video","codec_name":"h264",
            "width":1920,"height":1080,"sample_aspect_ratio":"1:2",
            "tags":{"stereo_mode":"top_bottom"},
            "side_data_list":[{"side_data_type":"Stereo 3D","type":"top and bottom",
            "inverted":0,"view":"packed"}]}]}"#;
        assert_eq!(
            parse(out).unwrap().streams[0].stereo,
            Some(Stereo::TopBottom)
        );
    }

    /// Streams as the server's ffprobe reports them: a WEB-DL with Dolby Vision 8.1, a commentary
    /// and an MP4 with `hev1`.
    #[test]
    fn dynamic_hdr_and_side_tracks_are_recognised() {
        let out = br#"{"streams":[{"index":0,"codec_type":"video","codec_name":"hevc",
            "codec_tag_string":"[0][0][0][0]","pix_fmt":"yuv420p10le","color_transfer":"smpte2084",
            "side_data_list":[{"side_data_type":"DOVI configuration record","dv_version_major":1,
            "dv_version_minor":0,"dv_profile":8,"dv_level":6,"rpu_present_flag":1,
            "el_present_flag":0,"bl_present_flag":1,"dv_bl_signal_compatibility_id":1}]},
            {"index":1,"codec_type":"audio","codec_name":"eac3","start_time":"0.007000",
             "disposition":{"default":1}},
            {"index":2,"codec_type":"audio","codec_name":"ac3","disposition":{"comment":1}},
            {"index":3,"codec_type":"audio","codec_name":"ac3","tags":{"title":"Deutsch (AD)"}},
            {"index":4,"codec_type":"video","codec_name":"hevc","codec_tag_string":"hev1",
             "pix_fmt":"yuv420p"}]}"#;
        let streams = parse(out).unwrap().streams;
        let dv = streams[0].dolby_vision().unwrap();
        assert_eq!((dv.profile, dv.level, dv.base), (8, 6, 1));
        assert!(!streams[0].hdr10_plus() && !streams[0].sets_in_samples);
        let aside: Vec<bool> = streams[1..4].iter().map(Stream::is_aside).collect();
        assert_eq!(aside, [false, true, true]);
        assert_eq!(
            (streams[1].start, streams[2].start),
            (Some(0.007), Some(0.0))
        );
        assert_eq!(streams[4].dynamic_hdr, None, "8 bits hold no HDR");
        assert!(streams[4].sets_in_samples);
        // Stored and read again; rows without the fields still read.
        let stored = serde_json::to_string(&streams).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<Stream>>(&stored).unwrap(),
            streams
        );
        // As ffprobe prints them: the configuration record of a High tier stream, one of the Main
        // tier, and parameter sets without a record.
        let first = |extradata: &str| {
            first_picture(
                serde_json::json!({"streams": [{"extradata": extradata}], "frames": [{"side_data_list": [
                    {"side_data_type": "Mastering display metadata"},
                    {"side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)"}]}]})
                .to_string()
                .as_bytes(),
            )
        };
        let high = first("\n00000000: 0122 2000 0000 9000 0000 0000 99f0 00fc  .\" ............\n");
        assert!(high.high_tier && high.kinds.len() == 2);
        assert!(
            !first("\n00000000: 0102 2000 0000 9000 0000 0000 99f0 00fc  .. ............\n")
                .high_tier
        );
        assert!(
            !first("\n00000000: 0000 0001 4001 0c01 ffff 2220 0000 0300  ....@.....\\\" ....\n")
                .high_tier
        );
        assert!(first_picture(b"nonsense").kinds.is_empty());
    }

    /// The pictures have the last word: a remux that lost them keeps the container's record.
    #[cfg(unix)]
    #[test]
    fn dolby_vision_counts_only_when_the_pictures_carry_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("ffprobe");
        let probed = |picture: &str| {
            let streams = r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"hevc","pix_fmt":"yuv420p10le","color_transfer":"smpte2084","side_data_list":[{"side_data_type":"DOVI configuration record","dv_profile":8,"dv_level":6,"rpu_present_flag":1,"dv_bl_signal_compatibility_id":1}]}]}"#;
            let frames = format!(
                r#"{{"frames":[{{"side_data_list":[{{"side_data_type":"{picture}"}}]}}]}}"#
            );
            std::fs::write(
                &script,
                format!("#!/bin/sh\ncase \"$*\" in *read_intervals*) echo '{frames}';; *) echo '{streams}';; esac\n"),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            run(&script, Path::new("x.mkv")).unwrap().streams.remove(0)
        };
        let kept = probed("Dolby Vision RPU Data");
        assert!(kept.dolby_vision().is_some() && !kept.hdr10_plus());
        let lost = probed("HDR Dynamic Metadata SMPTE2094-40 (HDR10+)");
        assert!(lost.dolby_vision().is_none() && lost.hdr10_plus());
    }

    /// #81: captions inside the picture are looked for in the pictures themselves; only a clear
    /// "none" counts, and pictures that cannot carry any are not decoded.
    #[cfg(unix)]
    #[test]
    fn captions_are_ruled_out_only_by_pictures_that_were_looked_at() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("ffprobe");
        let asked = dir.path().join("asked");
        let probed = |codec: &str, look: &str| {
            let streams = format!(
                r#"{{"streams":[{{"index":3,"codec_type":"video","codec_name":"{codec}"}},{{"index":4,"codec_type":"audio","codec_name":"aac"}}]}}"#
            );
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\ncase \"$*\" in *count_frames*) echo \"$*\" >> '{}'; {look};; \
                     *read_intervals*) echo '{{}}';; *) echo '{streams}';; esac\n",
                    asked.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let probe = run(&script, Path::new("x.mkv")).unwrap();
            assert_eq!(probe.streams[1].closed_captions, None, "sound has none");
            probe.streams[0].closed_captions
        };
        let says = |captions: u8, frames: &str| {
            format!(
                r#"echo '{{"streams":[{{"closed_captions":{captions},"nb_read_frames":"{frames}"}}]}}'"#
            )
        };
        assert_eq!(probed("h264", &says(0, "60")), Some(false));
        assert!(
            std::fs::read_to_string(&asked)
                .unwrap()
                .contains("-select_streams 3 ")
        );
        for codec in ["hevc", "mpeg2video", "av1"] {
            assert_eq!(probed(codec, &says(1, "60")), Some(true), "{codec}");
        }
        // ffprobe before 8 does not know `-analyze_frames` and tells without it.
        let older = |captions| {
            let known = "case \"$*\" in *analyze_frames*) exit 1;; esac";
            format!("{known}; {}", says(captions, "60"))
        };
        assert_eq!(probed("h264", &older(1)), Some(true));
        assert_eq!(probed("h264", &older(0)), Some(false));
        // Nothing was decoded, an answer without the field, an ffprobe that fails: nothing is
        // ruled out.
        assert_eq!(probed("h264", &says(0, "0")), Some(true));
        assert_eq!(probed("h264", r#"echo '{"streams":[{}]}'"#), Some(true));
        assert_eq!(probed("h264", "exit 1"), Some(true));
        // They may begin late (#92); a file without a length is looked at from its beginning.
        let late = format!(
            "case \"$*\" in *80%*) {};; *) {};; esac",
            says(1, "180"),
            says(0, "60")
        );
        assert_eq!(probed("h264", &late), Some(true));
        let no_length = format!("case \"$*\" in *80%*) exit 1;; *) {};; esac", says(0, "60"));
        assert_eq!(probed("h264", &no_length), Some(false));
        // A film that still loads is never asked for a place that is not there yet.
        std::fs::remove_file(&asked).unwrap();
        run_while_loading(&script, "http://127.0.0.1/film").unwrap();
        assert!(!std::fs::read_to_string(&asked).unwrap().contains("80%"));
        std::fs::remove_file(&asked).unwrap();
        assert_eq!(probed("mjpeg", &says(1, "60")), Some(false), "a cover");
        assert!(!asked.exists(), "and it was not decoded");
    }

    #[test]
    fn garbage_is_a_parse_error() {
        assert!(matches!(parse(b"not json"), Err(ProbeError::Parse(_))));
    }

    #[test]
    fn missing_binary_is_a_spawn_error() {
        let result = run(Path::new("/nonexistent/ffprobe"), Path::new("x.mkv"));
        assert!(matches!(result, Err(ProbeError::Spawn(_))));
    }
}
