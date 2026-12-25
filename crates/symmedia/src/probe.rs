//! ffprobe adapter: runs ffprobe as a child process and keeps only what decisions need (ADR 0002).

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use symmedia_domain::playback::Stereo;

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
    /// Frames per second of a video stream, `0` when ffprobe does not know. AVPlayer refuses 4K
    /// HDR variants without `FRAME-RATE` (M3 phase 4). Rows from before lack it and are probed
    /// again by the next scan (`library::file_index`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    /// Picture packing of a video stream (3D). Rows from before lack it and are probed again by
    /// the next scan (`library::file_index`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stereo: Option<Stereo>,
    pub default: bool,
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
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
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
}

#[derive(Deserialize, Default)]
struct RawDisposition {
    #[serde(default)]
    default: u8,
}

#[derive(Deserialize, Default)]
struct RawTags {
    language: Option<String>,
    title: Option<String>,
    stereo_mode: Option<String>,
}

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
            (s, kind, frame_rate, stereo)
        })
        .map(|(s, kind, frame_rate, stereo)| Stream {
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
            frame_rate,
            stereo,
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

pub fn run_with_timeout(
    ffprobe: &Path,
    file: &Path,
    timeout: std::time::Duration,
) -> Result<Probe, ProbeError> {
    /// A file's stream and chapter list is kilobytes; a crafted file with thousands of streams
    /// must not turn the answer into an unbounded allocation.
    const MAX_PROBE: u64 = 16 << 20;
    let mut child = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "-of",
            "json",
        ])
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
    parse(&answer)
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
