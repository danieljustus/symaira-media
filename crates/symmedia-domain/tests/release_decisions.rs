//! Decision table with real release names (M2a phase 3 acceptance; R04, R37, D29).

use serde::Deserialize;
use symmedia_domain::decision::{self, Candidate, QualityProfile, Rules, Target};
use symmedia_domain::release::VideoCodec;

#[derive(Deserialize)]
struct Fixture {
    rules: FixtureRules,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct FixtureRules {
    required_languages: Vec<String>,
    preferred_languages: Vec<String>,
    codecs: Vec<String>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    target: Target,
    expect: Vec<String>,
}

#[test]
fn every_real_release_name_gets_the_expected_verdict() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("fixtures/release_decisions.json")).unwrap();
    let codecs: Vec<VideoCodec> = fixture
        .rules
        .codecs
        .iter()
        .map(|c| VideoCodec::parse(c).unwrap())
        .collect();
    let rules = Rules {
        profile: QualityProfile::default(),
        required_languages: fixture.rules.required_languages,
        preferred_languages: fixture.rules.preferred_languages,
        codecs: decision::allowed_codecs([codecs.as_slice()]),
    };
    let mut failures = Vec::new();
    for case in &fixture.cases {
        let verdict = decision::evaluate(
            &rules,
            &case.target,
            None,
            None,
            Candidate {
                name: case.name.clone(),
                indexer: "fixture".into(),
                size_mb: None,
                id_match: false,
                default_language: None,
            },
        );
        let mut got: Vec<String> = verdict.rejections.iter().map(|f| f.rule.clone()).collect();
        got.sort();
        if got != case.expect {
            failures.push(format!(
                "{}\n    expected {:?}\n    got      {:?}\n    parsed   {:?}",
                case.name, case.expect, got, verdict.release
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        fixture.cases.len(),
        failures.join("\n")
    );
    // The acceptance criterion in words: VVC and AV1 never pass.
    for case in &fixture.cases {
        if case.name.to_lowercase().contains("av1") || case.name.contains("h266") {
            assert!(
                case.expect.contains(&"codec_excluded".to_string()),
                "{}",
                case.name
            );
        }
    }
}
