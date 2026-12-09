//! Import check (M2a phase 6; R04, R37, D29). IO-free.
//!
//! The release name only promises; the file decides. What the decision passed on as "checked at
//! import" (codec, resolution, languages) is checked here against the streams ffprobe found.
//! Every finding carries the compared values, like the decision (R21).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::decision::{EXCLUDED_CODECS, Finding, Rules};
use crate::release::VideoCodec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Other,
}

/// One stream as ffprobe reported it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub kind: TrackKind,
    /// ffprobe `codec_name` (`h264`, `hevc`, `av1`, `vvc`, `aac`).
    pub codec: String,
    pub language: Option<String>,
    pub height: Option<u32>,
}

/// ISO 639-2 has a bibliographic and a terminology code for some languages, and files often
/// carry the two-letter code; rules are stored as 639-2/B.
pub fn canonical_language(code: &str) -> String {
    let code = code.trim().to_ascii_lowercase();
    match code.as_str() {
        "de" | "deu" => "ger",
        "en" => "eng",
        "fr" | "fra" => "fre",
        "nl" | "nld" => "dut",
        "es" => "spa",
        "it" => "ita",
        "ja" => "jpn",
        _ => return code,
    }
    .to_owned()
}

fn finding(rule: &str, values: &[(&str, String)]) -> Finding {
    Finding {
        rule: rule.to_owned(),
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        points: None,
    }
}

/// Checks a file against the rules; an empty result means it may be imported.
pub fn check(rules: &Rules, tracks: &[Track]) -> Vec<Finding> {
    let mut out = Vec::new();
    let Some(video) = tracks.iter().find(|t| t.kind == TrackKind::Video) else {
        out.push(finding("no_video", &[]));
        return out;
    };
    let allowed: Vec<&str> = rules.codecs.iter().map(|c| c.as_str()).collect();
    let codec = VideoCodec::parse(&video.codec);
    let excluded = codec.is_some_and(|c| EXCLUDED_CODECS.contains(&c));
    if excluded || codec.is_none_or(|c| !rules.codecs.contains(&c)) {
        out.push(finding(
            "codec",
            &[
                ("file", video.codec.clone()),
                ("allowed", allowed.join(", ")),
            ],
        ));
    }
    match video.height {
        Some(h) if h + 40 < rules.profile.min_height => out.push(finding(
            "resolution",
            &[
                ("file", h.to_string()),
                ("min", rules.profile.min_height.to_string()),
            ],
        )),
        _ => {}
    }
    let audio: Vec<String> = tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .filter_map(|t| t.language.as_deref().map(canonical_language))
        .collect();
    let missing: Vec<String> = rules
        .required_languages
        .iter()
        .map(|l| canonical_language(l))
        .filter(|l| !audio.contains(l))
        .collect();
    if !missing.is_empty() {
        out.push(finding(
            "language_missing",
            &[("missing", missing.join(", ")), ("file", audio.join(", "))],
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::{QualityProfile, allowed_codecs};

    fn rules() -> Rules {
        let devices = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];
        Rules {
            profile: QualityProfile::default(),
            required_languages: vec!["ger".into()],
            preferred_languages: vec!["ger".into(), "eng".into()],
            codecs: allowed_codecs([&devices[..]]),
        }
    }

    fn file(codec: &str, height: u32, audio: &[Option<&str>]) -> Vec<Track> {
        let mut t = vec![Track {
            kind: TrackKind::Video,
            codec: codec.into(),
            language: None,
            height: Some(height),
        }];
        t.extend(audio.iter().map(|l| Track {
            kind: TrackKind::Audio,
            codec: "aac".into(),
            language: l.map(str::to_owned),
            height: None,
        }));
        t
    }

    fn rules_hit(f: &[Finding]) -> Vec<&str> {
        f.iter().map(|f| f.rule.as_str()).collect()
    }

    #[test]
    fn file_decides_codec_resolution_and_languages() {
        let r = rules();
        assert!(check(&r, &file("h264", 1080, &[Some("deu"), Some("eng")])).is_empty());
        assert!(check(&r, &file("hevc", 720, &[Some("de")])).is_empty());
        // 1280x536 (scope) counts as 720p.
        assert!(check(&r, &file("h264", 696, &[Some("ger")])).is_empty());
        let no_german = check(&r, &file("h264", 1080, &[Some("eng"), None]));
        assert_eq!(rules_hit(&no_german), vec!["language_missing"]);
        assert_eq!(no_german[0].values["missing"], "ger");
        assert_eq!(no_german[0].values["file"], "eng");
        // AV1 stays out although a device profile names it (D29).
        assert_eq!(
            rules_hit(&check(&r, &file("av1", 1080, &[Some("ger")]))),
            vec!["codec"]
        );
        assert_eq!(
            rules_hit(&check(&r, &file("vvc", 2160, &[Some("ger")]))),
            vec!["codec"]
        );
        assert_eq!(
            rules_hit(&check(&r, &file("mpeg4", 360, &[]))),
            vec!["codec", "resolution", "language_missing"]
        );
        let audio_only = vec![Track {
            kind: TrackKind::Audio,
            codec: "aac".into(),
            language: Some("ger".into()),
            height: None,
        }];
        assert_eq!(rules_hit(&check(&r, &audio_only)), vec!["no_video"]);
    }
}
