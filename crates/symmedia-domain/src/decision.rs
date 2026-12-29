//! Release decision (M2a phase 3; R04, R21, R37, D29). IO-free.
//!
//! Hard rules come first and reject; preferences only rank what is left. Every verdict carries
//! the rules that rejected it and the points that ranked it, with the values compared, so the
//! answer to "why this release" (R21) is stored, not reconstructed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::release::{self, AudioFormat, LanguageEvidence, Release, Source, VideoCodec};

/// Never downloaded, whatever the device profiles say (D29: the household's devices cannot play
/// them and transcoding every file would defeat the point).
pub const EXCLUDED_CODECS: [VideoCodec; 2] = [VideoCodec::Av1, VideoCodec::Vvc];

/// Codecs the decision accepts: what any device profile plays, minus the hard exclusions.
pub fn allowed_codecs<'a>(
    device_codecs: impl IntoIterator<Item = &'a [VideoCodec]>,
) -> BTreeSet<VideoCodec> {
    device_codecs
        .into_iter()
        .flatten()
        .copied()
        .filter(|c| !EXCLUDED_CODECS.contains(c))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityProfile {
    pub min_height: u32,
    pub max_height: u32,
    pub preferred_height: u32,
    /// Upgrades stop once the file in the library reaches this height.
    pub upgrade_until_height: u32,
    /// Sources rejected outright; pre-release sources are always rejected.
    pub forbidden_sources: Vec<Source>,
    pub allow_poor_dubs: bool,
    pub prefer_hevc: bool,
    pub min_size_mb: Option<u32>,
    pub max_size_mb: Option<u32>,
    /// Films below `upgrade_until_height` are replaced by better versions, one at a time.
    #[serde(default)]
    pub replace_existing: bool,
}

impl Default for QualityProfile {
    fn default() -> Self {
        Self {
            min_height: 720,
            max_height: 2160,
            preferred_height: 1080,
            upgrade_until_height: 1080,
            forbidden_sources: Vec::new(),
            allow_poor_dubs: false,
            prefer_hevc: false,
            min_size_mb: None,
            max_size_mb: None,
            replace_existing: false,
        }
    }
}

/// Everything the decision checks against, resolved by the server from library, quality
/// profile and device profiles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    pub profile: QualityProfile,
    /// ISO 639-2/B; every one must be in the release (R04).
    pub required_languages: Vec<String>,
    pub preferred_languages: Vec<String>,
    pub codecs: BTreeSet<VideoCodec>,
}

/// What is searched for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    /// Every known name (German label, original title, alternative titles).
    pub names: Vec<String>,
    pub year: Option<i32>,
    pub series: bool,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// How many episodes the seasons have, as far as that is known; size limits and starved
    /// 2160p of a season pack then count per episode.
    pub season_episodes: BTreeMap<u32, u32>,
    /// The server replaces a file by itself: the new one must really be what its name says, so
    /// upscales, starved 2160p and Dolby Vision without an HDR10 base are rejected.
    pub unattended: bool,
    /// The languages one can hear the file in that is to be replaced (ISO 639-2/B).
    pub held_languages: Vec<String>,
    /// Original language of the title (ISO 639-2/B) when known. A release without a language
    /// tag carries it: a German production named only by its title is German, not English.
    pub original_language: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub name: String,
    pub indexer: String,
    pub size_mb: Option<u64>,
    /// The indexer found it by an id (IMDb, TVDB, TVmaze); the title words may then be in
    /// another language than the names we know, so the title check is skipped.
    #[serde(default)]
    pub id_match: bool,
    /// Language the indexer gives releases without a language tag (ISO 639-2/B).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_language: Option<String>,
}

/// The file already in the library, for upgrades.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Existing {
    pub height: u32,
    pub source: Option<Source>,
}

/// One rule or preference with the values it compared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule: String,
    pub values: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<i64>,
}

impl Finding {
    pub(crate) fn new(rule: &str, values: &[(&str, String)]) -> Self {
        Self {
            rule: rule.to_owned(),
            values: values
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
            points: None,
        }
    }

    pub(crate) fn points(rule: &str, points: i64, values: &[(&str, String)]) -> Self {
        Self {
            points: Some(points),
            ..Self::new(rule, values)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub candidate: Candidate,
    pub release: Release,
    /// Empty when accepted.
    pub rejections: Vec<Finding>,
    pub score: i64,
    pub preferences: Vec<Finding>,
    /// Checks the name cannot settle; the import verifies them on the real file.
    pub to_verify: Vec<String>,
}

impl Verdict {
    pub fn accepted(&self) -> bool {
        self.rejections.is_empty()
    }
}

/// A 2160p film or episode below this size carries no more detail than a good 1080p one.
const UHD_MIN_FILM_MB: u64 = 8 * 1024;
const UHD_MIN_EPISODE_MB: u64 = 1536;

const HEIGHT_STEPS: [u32; 7] = [480, 576, 720, 1080, 1440, 2160, 4320];

fn step(height: u32) -> i64 {
    HEIGHT_STEPS
        .iter()
        .position(|&h| height <= h)
        .unwrap_or(HEIGHT_STEPS.len() - 1) as i64
}

/// The points for a resolution: the closer to the preferred one, the more.
fn resolution_points(height: u32, preferred: u32) -> i64 {
    300 - (step(height) - step(preferred)).abs() * 100
}

/// Episodes of a season pack nobody knows the length of, at most: with it a pack is only too
/// large for a limit per episode when it is far beyond.
const LONGEST_SEASON: u64 = 30;

/// What one film or episode of a release weighs, and whether it is an episode. A season pack
/// says nothing about one episode unless the target knows how many it holds.
fn item_size(target: &Target, release: &Release, size_mb: Option<u64>) -> Option<(u64, bool)> {
    let size = size_mb?;
    if !target.series {
        return Some((size, false));
    }
    let count = match release.episodes.len() as u64 {
        0 => {
            let season = release.season.filter(|_| release.is_season_pack());
            u64::from(*target.season_episodes.get(&season?)?)
        }
        count => count,
    };
    (count > 0).then(|| (size / count, true))
}

/// One resolution below, as an upscale is ranked.
fn one_below(height: u32) -> u32 {
    match height {
        4320.. => 2160,
        1440..4320 => 1080,
        1080..1440 => 720,
        720..1080 => 576,
        _ => 480,
    }
}

/// The size at which a film of this height and codec has all the data rate it needs, for an
/// episode a quarter of it. `None` below 720p: nothing to tell apart there.
fn good_size_mb(height: u32, codec: Option<VideoCodec>, episode: bool) -> Option<u64> {
    let film = match height {
        2160.. => 40 * 1024,
        1080..2160 if codec == Some(VideoCodec::Hevc) => 9 * 1024,
        1080..2160 => 14 * 1024,
        720..1080 => 5 * 1024,
        _ => return None,
    };
    Some(if episode { film / 4 } else { film })
}

/// The size of a 2160p film or episode too small for real detail, with the least it should be.
fn starved(release: &Release, size: Option<(u64, bool)>) -> Option<(u64, u64)> {
    let (mb, episode) = size?;
    let min = if episode {
        UHD_MIN_EPISODE_MB
    } else {
        UHD_MIN_FILM_MB
    };
    (release.effective_height()? >= 2160 && mb < min).then_some((mb, min))
}

/// Dolby Vision without an HDR10 or HLG base (profile 5): wrong colours on SDR screens and in
/// browsers, and the server cannot convert it. A UHD Blu-ray carries the base, whatever its name
/// says.
fn dolby_vision_only(release: &Release) -> bool {
    let uhd_disc = release.effective_height().is_some_and(|h| h >= 2160)
        && (release.source == Some(Source::Remux) || release.disc_image);
    release.dolby_vision && !release.hdr_base && !uhd_disc
}

/// What one sees and hears, after the hard rules: resolution (an upscale or a starved 2160p is
/// worth less than it says), data rate, HDR and sound. Every point keeps the values behind it.
fn picture_and_sound(
    target: &Target,
    release: &Release,
    size_mb: Option<u64>,
    preferred_height: u32,
    prefs: &mut Vec<Finding>,
) {
    let size = item_size(target, release, size_mb);
    let height = release.effective_height();
    let mut ranked = height;
    if let Some(h) = height {
        let mut points = resolution_points(h, preferred_height);
        let mut values = vec![
            ("height", h.to_string()),
            ("preferred", preferred_height.to_string()),
        ];
        let demoted = if release.upscaled {
            prefs.push(Finding::new("upscaled", &[("height", h.to_string())]));
            Some(one_below(h))
        } else if let Some((mb, min)) = starved(release, size) {
            prefs.push(Finding::new(
                "uhd_too_small",
                &[("size_mb", mb.to_string()), ("min_mb", min.to_string())],
            ));
            Some(1080)
        } else {
            None
        };
        if let Some(lower) = demoted {
            // Never to its advantage, also when the lower resolution is the preferred one.
            points = points.min(resolution_points(lower, preferred_height));
            values.push(("counts_as", lower.to_string()));
            ranked = Some(lower);
        }
        prefs.push(Finding::points("resolution", points, &values));
    }
    // The stated height: bytes per claimed pixel, so an upscale does not look dense.
    if let Some((mb, episode)) = size
        && !release.is_season_pack()
        && let Some(good) = height.and_then(|h| good_size_mb(h, release.video, episode))
    {
        prefs.push(Finding::points(
            "data_rate",
            (60 * mb / good).min(60) as i64,
            &[("size_mb", mb.to_string()), ("good_mb", good.to_string())],
        ));
    }
    // The HDR of an upscale is regraded from SDR, not from the source.
    if ranked.is_some_and(|h| h >= 1080) && !release.upscaled {
        if dolby_vision_only(release) {
            prefs.push(Finding::points("dolby_vision_only", 10, &[]));
        } else {
            for (present, rule, points) in [
                (release.hdr, "hdr", 25),
                (release.hdr10_plus, "hdr10_plus", 5),
                (release.dolby_vision, "dolby_vision", 10),
            ] {
                if present {
                    prefs.push(Finding::points(rule, points, &[]));
                }
            }
        }
    }
    if let Some(audio) = release.audio {
        let points = match audio {
            AudioFormat::Lossless => 25,
            AudioFormat::Eac3 => 20,
            AudioFormat::DtsHd => 18,
            AudioFormat::Dts => 12,
            AudioFormat::Ac3 => 8,
            AudioFormat::Aac => 0,
        };
        prefs.push(Finding::points(
            "audio",
            points,
            &[("audio", audio.as_str().into())],
        ));
    }
    if release.atmos {
        prefs.push(Finding::points("atmos", 10, &[]));
    }
    if let Some(channels) = release.channels.filter(|&c| c >= 6) {
        let layout = if channels >= 8 { "7.1" } else { "5.1" };
        prefs.push(Finding::points(
            "surround",
            5,
            &[("channels", layout.into())],
        ));
    }
}

fn list(items: &[String]) -> String {
    items.join(",")
}

fn names_match(target: &Target, release: &Release) -> bool {
    let key = release::title_key(&release.title);
    if key.is_empty() {
        return false;
    }
    target.names.iter().any(|n| {
        let n = release::title_key(n);
        // Names with the year inside ("Blade Runner 2049") and without both count.
        n == key || target.year.is_some_and(|y| format!("{n}{y}") == key)
    })
}

pub fn evaluate(
    rules: &Rules,
    target: &Target,
    existing: Option<Existing>,
    blocked: Option<&str>,
    candidate: Candidate,
) -> Verdict {
    let release = release::parse(&candidate.name);
    evaluate_release(rules, target, existing, blocked, candidate, release)
}

fn evaluate_release(
    rules: &Rules,
    target: &Target,
    existing: Option<Existing>,
    blocked: Option<&str>,
    candidate: Candidate,
    mut release: Release,
) -> Verdict {
    if release.language_evidence == LanguageEvidence::Assumed {
        // The wish's (German) title plus "DL" is a German release with the original sound
        // (issue #13). ponytail: the wish name is the German label on a German server; on an
        // English one a "DL" release under the English title counts too, which German scene
        // naming makes rare. Upgrade path: a separate German label on the target.
        if release.dl_tag && names_match(target, &release) {
            release.languages = vec!["ger".into()];
            if let Some(original) = target.original_language.as_ref().filter(|o| *o != "ger") {
                release.languages.push(original.clone());
            }
            release.language_evidence = LanguageEvidence::GermanTitleDl;
        // An indexer that serves one language knows better than a guess (issue #100).
        } else if let Some(language) = &candidate.default_language {
            release.languages = vec![language.clone()];
            release.language_evidence = LanguageEvidence::Indexer;
        } else if let Some(original) = &target.original_language {
            release.languages = vec![original.clone()];
        }
    }
    let mut no = Vec::new();
    let mut to_verify = Vec::new();
    let p = &rules.profile;

    if let Some(reason) = blocked {
        no.push(Finding::new(
            "blocklisted",
            &[("reason", reason.to_owned())],
        ));
    }
    if !candidate.id_match && !names_match(target, &release) {
        no.push(Finding::new(
            "title_mismatch",
            &[
                ("release", release.title.clone()),
                ("expected", list(&target.names)),
            ],
        ));
    }
    if let (Some(want), Some(got)) = (target.year, release.year)
        && !target.series
        && (want - got).abs() > 1
    {
        no.push(Finding::new(
            "year_mismatch",
            &[("release", got.to_string()), ("expected", want.to_string())],
        ));
    }
    if target.series {
        let season_ok = match (target.season, release.season) {
            (Some(want), Some(got)) => want == got,
            (Some(_), None) => false,
            (None, _) => release.season.is_some() || !release.episodes.is_empty(),
        };
        let episode_ok = match target.episode {
            Some(e) => release.episodes.is_empty() || release.episodes.contains(&e),
            None => true,
        };
        if !season_ok || !episode_ok {
            no.push(Finding::new(
                "episode_mismatch",
                &[
                    (
                        "release",
                        format!(
                            "S{}E{}",
                            release.season.map_or("?".into(), |s| s.to_string()),
                            release
                                .episodes
                                .iter()
                                .map(u32::to_string)
                                .collect::<Vec<_>>()
                                .join("+")
                        ),
                    ),
                    (
                        "expected",
                        format!(
                            "S{}E{}",
                            target.season.map_or("*".into(), |s| s.to_string()),
                            target.episode.map_or("*".into(), |e| e.to_string())
                        ),
                    ),
                ],
            ));
        }
    } else if release.season.is_some() {
        no.push(Finding::new(
            "episode_mismatch",
            &[("release", "series".into()), ("expected", "movie".into())],
        ));
    }
    if let Some(s) = release.source
        && (s.is_pre_release() || p.forbidden_sources.contains(&s))
    {
        no.push(Finding::new(
            "source_forbidden",
            &[("source", s.as_str().into())],
        ));
    }
    if release.disc_image {
        no.push(Finding::new("disc_image", &[]));
    }
    // A flat film is wanted; a 3D file plays as one eye at half resolution (#45). A person
    // may still choose it.
    if !target.series && release.is_3d(&target.names) {
        no.push(Finding::new("stereo_3d", &[]));
    }
    match release.video {
        Some(c) if EXCLUDED_CODECS.contains(&c) => no.push(Finding::new(
            "codec_excluded",
            &[("codec", c.as_str().into())],
        )),
        Some(c) if !rules.codecs.contains(&c) => no.push(Finding::new(
            "codec_unsupported",
            &[
                ("codec", c.as_str().into()),
                (
                    "allowed",
                    rules
                        .codecs
                        .iter()
                        .map(|c| c.as_str())
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            ],
        )),
        Some(_) => {}
        None => to_verify.push("codec".into()),
    }
    match release.language_evidence {
        LanguageEvidence::Multi => to_verify.push("languages".into()),
        LanguageEvidence::Tagged
        | LanguageEvidence::Assumed
        | LanguageEvidence::Indexer
        | LanguageEvidence::EpisodeTitle
        | LanguageEvidence::GermanTitleDl => {
            let missing: Vec<String> = rules
                .required_languages
                .iter()
                .filter(|l| !release.languages.contains(l))
                .cloned()
                .collect();
            if !missing.is_empty() {
                no.push(Finding::new(
                    "language_missing",
                    &[
                        ("missing", list(&missing)),
                        ("release", list(&release.languages)),
                        (
                            "evidence",
                            match release.language_evidence {
                                LanguageEvidence::Assumed => "assumed",
                                LanguageEvidence::Indexer => "indexer",
                                LanguageEvidence::EpisodeTitle => "episode_title",
                                LanguageEvidence::GermanTitleDl => "german_title_dl",
                                _ => "tagged",
                            }
                            .into(),
                        ),
                    ],
                ));
            }
        }
    }
    if let Some(dub) = release.poor_dub
        && !p.allow_poor_dubs
    {
        no.push(Finding::new(
            "poor_dub",
            &[(
                "dub",
                match dub {
                    release::PoorDub::Line => "line",
                    release::PoorDub::Mic => "mic",
                }
                .into(),
            )],
        ));
    }
    let height = release.effective_height();
    match height {
        Some(h) if h < p.min_height => no.push(Finding::new(
            "resolution_too_low",
            &[("height", h.to_string()), ("min", p.min_height.to_string())],
        )),
        Some(h) if h > p.max_height => no.push(Finding::new(
            "resolution_too_high",
            &[("height", h.to_string()), ("max", p.max_height.to_string())],
        )),
        Some(_) => {}
        None => to_verify.push("resolution".into()),
    }
    // The limits are per film or episode: a pack's size is shared out among its episodes.
    if let Some(total) = candidate.size_mb
        && (p.min_size_mb.is_some() || p.max_size_mb.is_some())
    {
        match item_size(target, &release, Some(total)) {
            Some((size, _)) => {
                if let Some(min) = p.min_size_mb.map(u64::from).filter(|&m| size < m) {
                    no.push(Finding::new(
                        "size_too_small",
                        &[("size_mb", size.to_string()), ("min_mb", min.to_string())],
                    ));
                }
                if let Some(max) = p.max_size_mb.map(u64::from).filter(|&m| size > m) {
                    no.push(Finding::new(
                        "size_too_large",
                        &[("size_mb", size.to_string()), ("max_mb", max.to_string())],
                    ));
                }
            }
            None => match p.max_size_mb.map(|m| u64::from(m) * LONGEST_SEASON) {
                Some(max) if total > max => no.push(Finding::new(
                    "size_too_large",
                    &[("size_mb", total.to_string()), ("max_mb", max.to_string())],
                )),
                _ => to_verify.push("size".into()),
            },
        }
    }
    if target.unattended {
        // "DL" stands for one more language than the name tells; whether it is the right one,
        // the import hears.
        let several = match release.language_evidence {
            LanguageEvidence::Multi => usize::MAX,
            _ => usize::from(release.dual_language),
        };
        let lost: Vec<String> = target
            .held_languages
            .iter()
            .filter(|l| !release.languages.contains(l))
            .cloned()
            .collect();
        if lost.len() > several {
            no.push(Finding::new("language_lost", &[("languages", list(&lost))]));
        }
        if release.upscaled {
            no.push(Finding::new("upscaled", &[]));
        }
        if let Some((mb, min)) = starved(&release, item_size(target, &release, candidate.size_mb)) {
            no.push(Finding::new(
                "uhd_too_small",
                &[("size_mb", mb.to_string()), ("min_mb", min.to_string())],
            ));
        }
        if dolby_vision_only(&release) {
            no.push(Finding::new("dolby_vision_only", &[]));
        }
    }
    if let Some(old) = existing {
        let new_height = height.unwrap_or(0);
        let better =
            new_height > old.height || (new_height == old.height && release.source > old.source);
        if old.height >= p.upgrade_until_height {
            no.push(Finding::new(
                "upgrade_limit_reached",
                &[
                    ("existing", old.height.to_string()),
                    ("until", p.upgrade_until_height.to_string()),
                ],
            ));
        } else if !better {
            no.push(Finding::new(
                "not_an_upgrade",
                &[
                    ("existing", old.height.to_string()),
                    ("release", new_height.to_string()),
                ],
            ));
        }
    }

    let mut prefs = Vec::new();
    picture_and_sound(
        target,
        &release,
        candidate.size_mb,
        p.preferred_height,
        &mut prefs,
    );
    if let Some(s) = release.source {
        prefs.push(Finding::points(
            "source",
            Source::ALL.iter().position(|x| *x == s).unwrap_or(0) as i64 * 15,
            &[("source", s.as_str().into())],
        ));
    }
    match release.video {
        Some(VideoCodec::Hevc) if p.prefer_hevc => {
            prefs.push(Finding::points("codec", 40, &[("codec", "hevc".into())]));
        }
        // Few devices play AV1; for the others the server converts it, to 1080p SDR.
        Some(VideoCodec::Av1) => prefs.push(Finding::points("av1_converted", -60, &[])),
        None => prefs.push(Finding::points("codec_unknown", -50, &[])),
        _ => {}
    }
    let preferred: Vec<String> = rules
        .preferred_languages
        .iter()
        .filter(|l| release.languages.contains(l))
        .cloned()
        .collect();
    if !preferred.is_empty() {
        prefs.push(Finding::points(
            "preferred_languages",
            25 * preferred.len() as i64,
            &[("languages", list(&preferred))],
        ));
    }
    if release.dual_language {
        prefs.push(Finding::points("dual_language", 25, &[]));
    }
    if release.language_evidence == LanguageEvidence::Multi {
        prefs.push(Finding::points("languages_unknown", -20, &[]));
    }
    if release.fixed {
        prefs.push(Finding::points("fixed_release", 15, &[]));
    }
    let score = prefs.iter().filter_map(|f| f.points).sum();
    Verdict {
        candidate,
        release,
        rejections: no,
        score,
        preferences: prefs,
        to_verify,
    }
}

/// Evaluates every candidate; accepted ones first by score (ties: the larger file, then the
/// indexer order), then the rejected. The first verdict is the choice when it is accepted.
pub fn choose(
    rules: &Rules,
    target: &Target,
    existing: Option<Existing>,
    candidates: Vec<Candidate>,
    blocked: impl Fn(&str) -> Option<String>,
) -> Vec<Verdict> {
    let mut releases: Vec<Release> = candidates.iter().map(|c| release::parse(&c.name)).collect();
    german_episode_groups(&candidates, &mut releases);
    let mut verdicts: Vec<Verdict> = candidates
        .into_iter()
        .zip(releases)
        .map(|(c, r)| {
            let reason = blocked(&c.name);
            evaluate_release(rules, target, existing, reason.as_deref(), c, r)
        })
        .collect();
    verdicts.sort_by_key(|v| {
        (
            !v.accepted(),
            -v.score,
            std::cmp::Reverse(v.candidate.size_mb.unwrap_or(0)),
        )
    });
    verdicts
}

/// Episodes of one series from one indexer, all without a language tag but with an episode
/// title: when at least three of them have clearly German titles and none an English one, the
/// others are German too. A dubbed series names many episodes by a single word ("Rückkehr")
/// that a word list cannot read alone (issue #10).
fn german_episode_groups(candidates: &[Candidate], releases: &mut [Release]) {
    let untagged = |r: &Release| {
        matches!(
            r.language_evidence,
            LanguageEvidence::Assumed | LanguageEvidence::EpisodeTitle
        ) && !r.episodes.is_empty()
            && !r.episode_title.is_empty()
    };
    let mut groups: BTreeMap<(&str, String), Vec<usize>> = BTreeMap::new();
    for (i, (c, r)) in candidates.iter().zip(releases.iter()).enumerate() {
        if untagged(r) {
            groups
                .entry((c.indexer.as_str(), release::title_key(&r.title)))
                .or_default()
                .push(i);
        }
    }
    for members in groups.values() {
        let german = members
            .iter()
            .filter(|&&i| releases[i].language_evidence == LanguageEvidence::EpisodeTitle)
            .count();
        let english = members
            .iter()
            .any(|&i| release::english_episode_title(&releases[i].episode_title));
        if german < 3 || english {
            continue;
        }
        for &i in members {
            releases[i].languages = vec!["ger".into()];
            releases[i].language_evidence = LanguageEvidence::EpisodeTitle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            profile: QualityProfile::default(),
            required_languages: vec!["ger".into()],
            preferred_languages: vec!["ger".into(), "eng".into()],
            codecs: allowed_codecs([&[VideoCodec::H264, VideoCodec::Hevc][..]]),
        }
    }

    fn movie(name: &str, year: i32) -> Target {
        Target {
            names: vec![name.into()],
            year: Some(year),
            ..Target::default()
        }
    }

    fn cand(name: &str) -> Candidate {
        Candidate {
            name: name.into(),
            indexer: "test".into(),
            size_mb: None,
            id_match: false,
            default_language: None,
        }
    }

    fn rejected_by(v: &Verdict) -> Vec<&str> {
        v.rejections.iter().map(|f| f.rule.as_str()).collect()
    }

    #[test]
    fn excluded_codecs_stay_excluded_even_if_a_device_plays_them() {
        let codecs = allowed_codecs([&[VideoCodec::H264, VideoCodec::Av1, VideoCodec::Vvc][..]]);
        assert_eq!(codecs, BTreeSet::from([VideoCodec::H264]));
    }

    #[test]
    fn hard_rules_reject_with_values() {
        let v = evaluate(
            &rules(),
            &movie("BHZ", 2023),
            None,
            None,
            cand("BHZ.2023.German.2160p.WEB.AV1-RAiNDEER"),
        );
        assert_eq!(rejected_by(&v), vec!["codec_excluded"]);
        assert_eq!(v.rejections[0].values["codec"], "av1");
        let v = evaluate(
            &rules(),
            &movie("Hulk", 2003),
            None,
            None,
            cand("Hulk.German.TS.LD.XViD-PDD"),
        );
        assert_eq!(
            rejected_by(&v),
            vec![
                "source_forbidden",
                "codec_unsupported",
                "poor_dub",
                "resolution_too_low"
            ]
        );
    }

    #[test]
    fn a_3d_release_is_rejected_for_a_film_wish() {
        let target = movie("Harbor Lights", 2019);
        let flat = "Harbor.Lights.2019.German.DL.1080p.BluRay.x264-GRP";
        let verdicts = choose(
            &rules(),
            &target,
            None,
            vec![
                cand("Harbor.Lights.2019.German.DL.3D.H-SBS.1080p.BluRay.x264-GRP"),
                cand(flat),
            ],
            |_| None,
        );
        assert_eq!(verdicts[0].candidate.name, flat);
        assert!(verdicts[0].accepted());
        assert_eq!(rejected_by(&verdicts[1]), vec!["stereo_3d"]);
        // Found by id, the title is not compared; the "3D" after it still counts.
        let mut yearless = cand("Harbor.Lights.3D.German.DL.1080p.BluRay.x264-GRP");
        yearless.id_match = true;
        let v = evaluate(&rules(), &target, None, None, yearless);
        assert_eq!(rejected_by(&v), vec!["stereo_3d"]);
        // A film with 3D in its title is no 3D release.
        let v = evaluate(
            &rules(),
            &movie("Step Forward 3D", 2010),
            None,
            None,
            cand("Step.Forward.3D.2010.German.DL.1080p.BluRay.x264-GRP"),
        );
        assert!(v.accepted(), "{v:?}");
        // Series are not covered.
        let series = Target {
            names: vec!["Harbor Lights".into()],
            series: true,
            ..Target::default()
        };
        let v = evaluate(
            &rules(),
            &series,
            None,
            None,
            cand("Harbor.Lights.S01E01.German.1080p.H-SBS.WEB.h264-GRP"),
        );
        assert!(v.accepted(), "{v:?}");
    }

    #[test]
    fn preferences_rank_accepted_releases() {
        let target = movie("Ein guter Anwalt", 2026);
        let verdicts = choose(
            &rules(),
            &target,
            None,
            vec![
                cand("Ein.guter.Anwalt.2026.GERMAN.DL.720p.WEB.h264-SAUERKRAUT"),
                cand("Ein.guter.Anwalt.2026.GERMAN.DL.1080p.WEB.h264-SAUERKRAUT"),
                cand("Ein.guter.Anwalt.2026.1080p.WEB.h264-ENGLISH"),
            ],
            |_| None,
        );
        assert!(verdicts[0].release.height == Some(1080) && verdicts[0].accepted());
        assert!(verdicts[1].accepted());
        assert_eq!(rejected_by(&verdicts[2]), vec!["language_missing"]);
    }

    #[test]
    fn untagged_release_carries_the_original_language() {
        let mut target = movie("Achtsam Morden", 2024);
        target.series = true;
        target.year = None;
        let c = "Achtsam.Morden.S02E01.1080p.NF.WEB-DL.DDP5.1.Atmos.H.264-playWEB";
        let v = evaluate(&rules(), &target, None, None, cand(c));
        assert_eq!(rejected_by(&v), vec!["language_missing"]);
        target.original_language = Some("ger".into());
        let v = evaluate(&rules(), &target, None, None, cand(c));
        assert!(v.accepted(), "{v:?}");
        assert_eq!(v.release.languages, vec!["ger"]);
        // A tag in the name still wins over the original language.
        let v = evaluate(
            &rules(),
            &target,
            None,
            None,
            cand("Achtsam.Morden.S02E01.iTALiAN.1080p.NF.WEB-DL.H.264-X"),
        );
        assert_eq!(rejected_by(&v), vec!["language_missing"]);
    }

    /// Issue #13: the German title plus "DL" is German with the original sound, even without
    /// "German" in the name; "DUAL", "WEB.DL" or an English title are not.
    #[test]
    fn german_title_with_dl_is_german() {
        let mut target = movie("Kikis kleiner Lieferservice", 1989);
        target.original_language = Some("jpn".into());
        let v = evaluate(
            &rules(),
            &target,
            None,
            None,
            cand("Kikis.kleiner.Lieferservice.1989.JAP.BluRay.1080p.AVC.DTSMA.DL.Remux-X"),
        );
        assert!(!rejected_by(&v).contains(&"language_missing"), "{v:?}");
        assert_eq!(v.release.language_evidence, LanguageEvidence::GermanTitleDl);
        assert_eq!(v.release.languages, vec!["ger", "jpn"]);
        for name in [
            "Kikis.kleiner.Lieferservice.1989.1080p.DUAL.BluRay.x264-X",
            "Kikis.kleiner.Lieferservice.1989.1080p.WEB.DL.h264-X",
        ] {
            let v = evaluate(&rules(), &target, None, None, cand(name));
            assert!(rejected_by(&v).contains(&"language_missing"), "{name}");
        }
        // Found by id under its English title: still a guess, not German.
        let mut c = cand("Kikis.Delivery.Service.1989.1080p.BluRay.DL.x265-X");
        c.id_match = true;
        let v = evaluate(&rules(), &target, None, None, c);
        assert!(rejected_by(&v).contains(&"language_missing"), "{v:?}");
    }

    #[test]
    fn untagged_release_takes_the_indexer_language() {
        let mut target = movie("Monster Rancher", 1999);
        target.series = true;
        target.year = None;
        target.original_language = Some("jpn".into());
        let name = "Monster.Rancher.-.E32.-.Ein.unglaubliches.Angebot.1080p.WEB.h264";
        let v = evaluate(&rules(), &target, None, None, cand(name));
        assert_eq!(rejected_by(&v), vec!["language_missing"]);
        let mut c = cand(name);
        c.default_language = Some("ger".into());
        let v = evaluate(&rules(), &target, None, None, c);
        assert!(v.accepted(), "{v:?}");
        assert_eq!(v.release.language_evidence, LanguageEvidence::Indexer);
        assert_eq!(v.release.languages, vec!["ger"]);
        // A tag in the name still wins over the indexer's language.
        let mut c = cand("Monster.Rancher.E32.iTALiAN.1080p.WEB.h264-X");
        c.default_language = Some("ger".into());
        let v = evaluate(&rules(), &target, None, None, c);
        assert_eq!(rejected_by(&v), vec!["language_missing"]);
    }

    #[test]
    fn upgrades_and_blocklist() {
        let target = movie("Ein guter Anwalt", 2026);
        let c = "Ein.guter.Anwalt.2026.GERMAN.DL.1080p.WEB.h264-SAUERKRAUT";
        let old = Existing {
            height: 720,
            source: Some(Source::Web),
        };
        assert!(evaluate(&rules(), &target, Some(old), None, cand(c)).accepted());
        let full = Existing {
            height: 1080,
            source: Some(Source::Web),
        };
        let v = evaluate(&rules(), &target, Some(full), None, cand(c));
        assert_eq!(rejected_by(&v), vec!["upgrade_limit_reached"]);
        let v = evaluate(
            &rules(),
            &target,
            None,
            Some("import: no German audio"),
            cand(c),
        );
        assert_eq!(rejected_by(&v), vec!["blocklisted"]);
    }

    const REMUX_UHD: &str =
        "Beispielfilm.2020.German.DL.DV.HDR10+.TrueHD.Atmos.7.1.2160p.UHD.BluRay.Remux.HEVC-GRP";
    const BLURAY_UHD: &str = "Beispielfilm.2020.German.DL.EAC3D.5.1.2160p.UHD.BluRay.HDR.x265-GRP";
    const WEB_UHD: &str = "Beispielfilm.2020.German.DL.DDP5.1.Atmos.2160p.WEB.DV.HDR.h265-GRP";
    const UPSCALE: &str =
        "Beispielfilm.2020.German.DL.UPSCALE+REGRADED.HDR.DTS-HD.MA.2160p.UHD.BluRay.x265-GRP";
    const TINY_UHD: &str = "Beispielfilm.2020.German.DL.HDR.2160p.WEB.x265-GRP";
    const REMUX_HD: &str = "Beispielfilm.2020.German.DL.DTS-HD.MA.5.1.1080p.BluRay.Remux.AVC-GRP";
    const ENCODE_14: &str = "Beispielfilm.2020.German.DL.AC3D.1080p.BluRay.x264-GRP";
    const ENCODE_16: &str = "Beispielfilm.2020.German.DL.AC3D.1080p.BluRay.x264-BIG";
    const ENCODE_2: &str = "Beispielfilm.2020.German.DL.AC3D.1080p.BluRay.x264-SMALL";
    const WEB_HD: &str = "Beispielfilm.2020.German.DL.EAC3.1080p.WEB.h264-GRP";
    const HD_720: &str = "Beispielfilm.2020.German.DL.720p.BluRay.x264-GRP";
    const ENGLISH: &str =
        "Beispielfilm.2020.English.DV.TrueHD.Atmos.2160p.UHD.BluRay.Remux.HEVC-GRP";
    const DV_ONLY: &str = "Beispielfilm.2020.German.DL.DDP5.1.Atmos.2160p.WEB.DV.h265-GRP";
    const AV1_UHD: &str = "Beispielfilm.2020.German.DL.DDP5.1.Atmos.2160p.WEB.DV.HDR.AV1-GRP";

    fn sized(name: &str, size_mb: u64) -> Candidate {
        Candidate {
            size_mb: Some(size_mb),
            ..cand(name)
        }
    }

    /// The accepted names in order, and the rejected ones with their first reason.
    fn order(profile: QualityProfile) -> (Vec<String>, Vec<(String, String)>) {
        let rules = Rules { profile, ..rules() };
        // Indexer order deliberately unhelpful: small and poor ones first.
        let verdicts = choose(
            &rules,
            &movie("Beispielfilm", 2020),
            None,
            vec![
                sized(ENCODE_2, 2150),
                sized(TINY_UHD, 2500),
                sized(HD_720, 5000),
                sized(ENGLISH, 70_000),
                sized(WEB_HD, 7000),
                sized(ENCODE_14, 14_500),
                sized(ENCODE_16, 16_400),
                sized(UPSCALE, 30_000),
                sized(WEB_UHD, 16_000),
                sized(REMUX_HD, 30_000),
                sized(BLURAY_UHD, 24_000),
                sized(REMUX_UHD, 62_000),
                sized(DV_ONLY, 16_000),
                sized(AV1_UHD, 16_000),
            ],
            |_| None,
        );
        let (yes, no): (Vec<_>, Vec<_>) = verdicts.into_iter().partition(Verdict::accepted);
        let mut no: Vec<_> = no
            .into_iter()
            .map(|v| (v.candidate.name, v.rejections[0].rule.clone()))
            .collect();
        no.sort();
        (yes.into_iter().map(|v| v.candidate.name).collect(), no)
    }

    #[test]
    fn picture_and_sound_decide_the_order() {
        let (hd, rejected) = order(QualityProfile::default());
        assert_eq!(
            hd,
            [
                REMUX_HD, ENCODE_16, ENCODE_14, WEB_HD, ENCODE_2, HD_720, REMUX_UHD, BLURAY_UHD,
                WEB_UHD, UPSCALE, DV_ONLY, TINY_UHD
            ]
        );
        // AV1 stays excluded (D29), whatever its score.
        assert_eq!(
            rejected,
            [
                (ENGLISH.to_owned(), "language_missing".to_owned()),
                (AV1_UHD.to_owned(), "codec_excluded".to_owned())
            ]
        );

        let cinema = QualityProfile {
            min_height: 1080,
            preferred_height: 2160,
            upgrade_until_height: 2160,
            ..QualityProfile::default()
        };
        let (uhd, rejected) = order(cinema.clone());
        assert_eq!(
            uhd,
            [
                REMUX_UHD, BLURAY_UHD, WEB_UHD, DV_ONLY, REMUX_HD, UPSCALE, ENCODE_16, ENCODE_14,
                WEB_HD, ENCODE_2, TINY_UHD
            ]
        );
        assert_eq!(rejected.len(), 3, "720p, AV1 and English: {rejected:?}");

        let (capped, rejected) = order(QualityProfile {
            max_size_mb: Some(40 * 1024),
            ..cinema
        });
        assert_eq!(capped[..4], [BLURAY_UHD, WEB_UHD, DV_ONLY, REMUX_HD]);
        assert!(
            rejected.contains(&(REMUX_UHD.to_owned(), "size_too_large".to_owned())),
            "{rejected:?}"
        );
    }

    #[test]
    fn every_point_keeps_its_values() {
        let rules = rules();
        let target = movie("Beispielfilm", 2020);
        let points = |v: &Verdict, rule: &str| {
            v.preferences
                .iter()
                .find(|f| f.rule == rule)
                .map(|f| (f.points, f.values.clone()))
        };
        let value = |v: &Verdict, rule: &str, key: &str| points(v, rule).unwrap().1[key].clone();
        let v = evaluate(&rules, &target, None, None, sized(REMUX_UHD, 62_000));
        for (rule, expected) in [
            ("data_rate", 60),
            ("hdr", 25),
            ("hdr10_plus", 5),
            ("dolby_vision", 10),
            ("audio", 25),
            ("atmos", 10),
            ("surround", 5),
        ] {
            assert_eq!(points(&v, rule).unwrap().0, Some(expected), "{rule}");
        }
        assert_eq!(value(&v, "audio", "audio"), "lossless");
        assert_eq!(value(&v, "surround", "channels"), "7.1");
        assert_eq!(value(&v, "data_rate", "good_mb"), "40960");

        let v = evaluate(&rules, &target, None, None, sized(TINY_UHD, 2500));
        assert_eq!(points(&v, "uhd_too_small").unwrap().0, None);
        assert_eq!(value(&v, "resolution", "counts_as"), "1080");
        assert_eq!(value(&v, "resolution", "height"), "2160");
        let v = evaluate(&rules, &target, None, None, sized(UPSCALE, 30_000));
        assert_eq!(value(&v, "upscaled", "height"), "2160");
        assert!(points(&v, "hdr").is_none(), "a regraded HDR counts nothing");

        // Below 1080p HDR says little; an unknown size gives nothing.
        let v = evaluate(
            &rules,
            &target,
            None,
            None,
            cand("Beispielfilm.2020.German.HDR.720p.WEB.x265-GRP"),
        );
        assert!(points(&v, "hdr").is_none() && points(&v, "data_rate").is_none());
    }

    /// A replacement the server makes by itself trashes the old file, so what only claims to
    /// be better is not taken at all.
    #[test]
    fn an_unattended_replacement_takes_only_what_is_really_there() {
        let person = movie("Beispielfilm", 2020);
        let server = Target {
            unattended: true,
            ..person.clone()
        };
        for (name, size, rule) in [
            (UPSCALE, 30_000, "upscaled"),
            (TINY_UHD, 2500, "uhd_too_small"),
            (DV_ONLY, 16_000, "dolby_vision_only"),
        ] {
            let v = evaluate(&rules(), &person, None, None, sized(name, size));
            assert!(v.accepted(), "a person may wish it: {name}");
            let v = evaluate(&rules(), &server, None, None, sized(name, size));
            assert_eq!(rejected_by(&v), [rule], "{name}");
        }
        for name in [REMUX_UHD, BLURAY_UHD, WEB_UHD, REMUX_HD] {
            let v = evaluate(&rules(), &server, None, None, sized(name, 30_000));
            assert!(v.accepted(), "{name}: {v:?}");
        }
    }

    /// Whoever hears a film in two languages today still does afterwards.
    #[test]
    fn an_unattended_replacement_keeps_the_languages() {
        let held = |languages: &[&str]| Target {
            unattended: true,
            held_languages: languages.iter().map(|l| (*l).to_owned()).collect(),
            ..movie("Beispielfilm", 2020)
        };
        let release =
            |tags: &str| format!("Beispielfilm.2020.{tags}.2160p.UHD.BluRay.HDR.x265-GRP");
        for (languages, tags, kept) in [
            (&["ger"][..], "German", true),
            (&["ger", "eng"], "German", false),
            (&["ger", "eng"], "German.DL", true),
            (&["ger", "eng"], "German.English", true),
            (&["ger", "jpn"], "German.English", false),
            (&["ger", "jpn", "eng"], "German.DL", false),
            (&["ger", "jpn", "eng"], "MULTi", true),
            (&[], "German", true),
        ] {
            let v = evaluate(
                &rules(),
                &held(languages),
                None,
                None,
                sized(&release(tags), 30_000),
            );
            let expected: &[&str] = if kept { &[] } else { &["language_lost"] };
            assert_eq!(rejected_by(&v), expected, "{languages:?} {tags}");
        }
        let person = Target {
            unattended: false,
            ..held(&["ger", "eng"])
        };
        let v = evaluate(
            &rules(),
            &person,
            None,
            None,
            sized(&release("German"), 30_000),
        );
        assert!(v.accepted(), "a person may wish it");
    }

    /// Dolby Vision alone counts little, with an HDR10 base more than HDR10; AV1 costs 60.
    #[test]
    fn picture_format_and_av1() {
        let rules = rules();
        let target = movie("Beispielfilm", 2020);
        let picture = |name: &str| {
            let v = evaluate(&rules, &target, None, None, cand(name));
            let points: i64 = v
                .preferences
                .iter()
                .filter(|f| f.rule.starts_with("hdr") || f.rule.starts_with("dolby_vision"))
                .filter_map(|f| f.points)
                .sum();
            points
        };
        for (tags, points) in [
            ("2160p.WEB.SDR", 0),
            ("2160p.WEB.DV", 10),
            ("2160p.WEB.DoVi", 10),
            ("2160p.UHD.BluRay.DV", 10),
            ("2160p.WEB.HDR10", 25),
            ("2160p.WEB.HLG", 25),
            ("2160p.WEB.HDR10+", 30),
            ("2160p.WEB.DV.HDR10", 35),
            ("2160p.WEB.DV.HLG", 35),
            ("2160p.WEB.DV.HDR10+", 40),
            // A UHD Blu-ray carries the HDR10 base whatever the name says.
            ("2160p.UHD.BluRay.DV.Remux", 35),
            ("1080p.BluRay.DV.Remux", 10),
        ] {
            let name = format!("Beispielfilm.2020.German.{tags}.x265-GRP");
            assert_eq!(picture(&name), points, "{tags}");
        }

        let score = |name: &str| evaluate(&rules, &target, None, None, sized(name, 14_000));
        for (tags, other) in [("2160p.WEB", "h265"), ("1080p.WEB", "h264")] {
            let plain = score(&format!("Beispielfilm.2020.German.{tags}.{other}-GRP"));
            let av1 = score(&format!("Beispielfilm.2020.German.{tags}.AV1-GRP"));
            assert_eq!(av1.score, plain.score - 60, "{tags}");
            assert!(av1.preferences.iter().any(|f| f.rule == "av1_converted"));
        }
    }

    /// Episodes are a quarter of a film; a season pack says nothing about one episode.
    #[test]
    fn episodes_weigh_a_quarter_of_a_film() {
        let target = Target {
            names: vec!["Beispielserie".into()],
            series: true,
            ..Target::default()
        };
        let verdict = |name: &str, size| {
            evaluate(&rules(), &target, None, None, sized(name, size))
                .preferences
                .into_iter()
                .filter(|f| matches!(f.rule.as_str(), "data_rate" | "uhd_too_small"))
                .map(|f| (f.rule, f.points))
                .collect::<Vec<_>>()
        };
        let episode = "Beispielserie.S01E01.German.2160p.WEB.h265-GRP";
        assert_eq!(verdict(episode, 5120), [("data_rate".into(), Some(30))]);
        assert_eq!(
            verdict(episode, 1500),
            [
                ("uhd_too_small".into(), None),
                ("data_rate".into(), Some(8))
            ]
        );
        // Two episodes in one file share its size.
        assert_eq!(
            verdict("Beispielserie.S01E01E02.German.2160p.WEB.h265-GRP", 10_240),
            [("data_rate".into(), Some(30))]
        );
        assert_eq!(
            verdict("Beispielserie.S01.German.2160p.WEB.h265-GRP", 900),
            []
        );
    }

    /// The size limits count per film or episode; a season pack of unknown length is not
    /// measured but checked later.
    #[test]
    fn size_limits_are_per_film_or_episode() {
        let mut limited = rules();
        limited.profile.min_size_mb = Some(500);
        limited.profile.max_size_mb = Some(4000);
        let series = |count: Option<u32>| Target {
            names: vec!["Beispielserie".into()],
            series: true,
            season_episodes: count.map(|c| (1, c)).into_iter().collect(),
            ..Target::default()
        };
        const PACK: &str = "Beispielserie.S01.German.1080p.WEB.h264-GRP";
        const ONE: &str = "Beispielserie.S01E01.German.1080p.WEB.h264-GRP";
        const TWO: &str = "Beispielserie.S01E01E02.German.1080p.WEB.h264-GRP";
        const FILM: &str = "Beispielfilm.2020.German.1080p.WEB.h264-GRP";
        for (name, count, size, rejected, unchecked) in [
            (FILM, None, 3000, None, false),
            (FILM, None, 5000, Some("size_too_large"), false),
            (FILM, None, 400, Some("size_too_small"), false),
            (ONE, None, 5000, Some("size_too_large"), false),
            (ONE, Some(10), 3000, None, false),
            (TWO, None, 7000, None, false),
            (TWO, None, 9000, Some("size_too_large"), false),
            (PACK, Some(10), 30_000, None, false),
            (PACK, Some(10), 50_000, Some("size_too_large"), false),
            (PACK, Some(10), 3000, Some("size_too_small"), false),
            (PACK, None, 50_000, None, true),
            (PACK, Some(0), 50_000, None, true),
            (PACK, None, 130_000, Some("size_too_large"), false),
        ] {
            let target = if name == FILM {
                movie("Beispielfilm", 2020)
            } else {
                series(count)
            };
            let v = evaluate(&limited, &target, None, None, sized(name, size));
            assert_eq!(
                rejected_by(&v),
                rejected.into_iter().collect::<Vec<_>>(),
                "{name} {count:?} {size}"
            );
            assert_eq!(
                v.to_verify.contains(&"size".to_owned()),
                unchecked,
                "{name} {count:?} {size}"
            );
        }
        // Without limits there is nothing to check later.
        let v = evaluate(&rules(), &series(None), None, None, sized(PACK, 50_000));
        assert!(!v.to_verify.contains(&"size".to_owned()));
        // A pack of known length is judged per episode, and never gets data rate points.
        let pack = "Beispielserie.S01.German.2160p.WEB.h265-GRP";
        let v = evaluate(&rules(), &series(Some(10)), None, None, sized(pack, 9000));
        let found: Vec<_> = v
            .preferences
            .iter()
            .filter(|f| matches!(f.rule.as_str(), "data_rate" | "uhd_too_small"))
            .map(|f| (f.rule.as_str(), f.values["size_mb"].as_str()))
            .collect();
        assert_eq!(found, [("uhd_too_small", "900")]);
    }

    /// Issue #10: episodes of one series from one indexer without a language tag; three
    /// clearly German titles carry the single-word ones, another indexer and an English title
    /// do not.
    #[test]
    fn german_episode_titles_carry_their_group() {
        let target = Target {
            names: vec!["Zauberwald".into()],
            series: true,
            original_language: Some("jpn".into()),
            ..Target::default()
        };
        let at = |name: &str, indexer: &str| Candidate {
            indexer: indexer.into(),
            ..cand(name)
        };
        let group = [
            "Zauberwald.-.E01.-.Wo.ist.der.Schatz",
            "Zauberwald.-.E02.-.Die.Nacht.der.Entscheidung",
            "Zauberwald.-.E03.-.Das.Dorf.im.Eis",
            "Zauberwald.-.E04.-.Heimkehr",
        ];
        let verdicts = choose(
            &rules(),
            &target,
            None,
            group
                .iter()
                .map(|n| at(n, "A"))
                .chain([at("Zauberwald.-.E05.-.Heimkehr", "B")])
                .collect(),
            |_| None,
        );
        let accepted = |name: &str| {
            verdicts
                .iter()
                .find(|v| v.candidate.name == name)
                .unwrap()
                .accepted()
        };
        for name in group {
            assert!(accepted(name), "{name}: {verdicts:#?}");
        }
        assert!(
            !accepted("Zauberwald.-.E05.-.Heimkehr"),
            "another indexer is another group"
        );
        let mixed = choose(
            &rules(),
            &target,
            None,
            group
                .iter()
                .chain(&["Zauberwald.-.E06.-.The.Return"])
                .map(|n| at(n, "A"))
                .collect(),
            |_| None,
        );
        let single = mixed
            .iter()
            .find(|v| v.candidate.name.ends_with("E04.-.Heimkehr"))
            .unwrap();
        assert!(
            !single.accepted(),
            "an English title in the group stops the inference"
        );
        assert_eq!(single.rejections[0].values["evidence"], "assumed");
    }
}
