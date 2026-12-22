//! Release decision (M2a phase 3; R04, R21, R37, D29). IO-free.
//!
//! Hard rules come first and reject; preferences only rank what is left. Every verdict carries
//! the rules that rejected it and the points that ranked it, with the values compared, so the
//! answer to "why this release" (R21) is stored, not reconstructed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::release::{self, LanguageEvidence, Release, Source, VideoCodec};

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

const HEIGHT_STEPS: [u32; 7] = [480, 576, 720, 1080, 1440, 2160, 4320];

fn step(height: u32) -> i64 {
    HEIGHT_STEPS
        .iter()
        .position(|&h| height <= h)
        .unwrap_or(HEIGHT_STEPS.len() - 1) as i64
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
    if let Some(size) = candidate.size_mb {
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
    if let Some(h) = height {
        let distance = (step(h) - step(p.preferred_height)).abs();
        prefs.push(Finding::points(
            "resolution",
            300 - distance * 100,
            &[
                ("height", h.to_string()),
                ("preferred", p.preferred_height.to_string()),
            ],
        ));
    }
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

/// Evaluates every candidate; accepted ones first by score (ties keep indexer order), then the
/// rejected. The first verdict is the choice when it is accepted.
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
    verdicts.sort_by_key(|v| (!v.accepted(), -v.score));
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
