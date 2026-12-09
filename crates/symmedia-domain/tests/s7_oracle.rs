//! Parity with spike S7: names, similarity and difflib ratio as the Python matcher computed them.
//! Fixture: `tests/fixtures/s7_matching_oracle.json`, generated from `research/spikes/s7/match.py`
//! over the public S7 sample (no household names).

use serde_json::Value;
use symmedia_domain::matching::{norm, parse, query_variants, ratio, sim};

fn oracle() -> Value {
    serde_json::from_str(include_str!("fixtures/s7_matching_oracle.json")).unwrap()
}

#[test]
fn parse_matches_python_for_every_public_sample_name() {
    let oracle = oracle();
    let cases = oracle["parse"].as_array().unwrap();
    assert_eq!(cases.len(), 288);
    let mut mismatches = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let expected = &case["expected"];
        let got = parse(name);
        let same = got.title == expected["title"].as_str().unwrap()
            && got.year.map(i64::from) == expected["year"].as_i64()
            && got.imdb.as_deref() == expected["imdb"].as_str()
            && got.tvdb == expected["tvdb"].as_i64();
        if !same {
            mismatches.push(format!("{name:?}: got {got:?}, python {expected}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn norm_and_sim_match_python() {
    let oracle = oracle();
    for case in oracle["sim"].as_array().unwrap() {
        let q = case["query"].as_str().unwrap();
        let n = case["name"].as_str().unwrap();
        assert_eq!(norm(q), case["norm_query"].as_str().unwrap(), "norm({q:?})");
        assert_eq!(norm(n), case["norm_name"].as_str().unwrap(), "norm({n:?})");
        let expected = case["sim"].as_f64().unwrap();
        assert!((sim(q, &[n]) - expected).abs() < 1e-12, "sim({q:?}, {n:?})");
    }
    for case in oracle["ratio"].as_array().unwrap() {
        let (a, b) = (case["a"].as_str().unwrap(), case["b"].as_str().unwrap());
        assert!(
            (ratio(a, b) - case["ratio"].as_f64().unwrap()).abs() < 1e-12,
            "ratio({a:?}, {b:?})"
        );
    }
    for case in oracle["query_variants"].as_array().unwrap() {
        let expected: Vec<String> = serde_json::from_value(case["variants"].clone()).unwrap();
        assert_eq!(query_variants(case["title"].as_str().unwrap()), expected);
    }
}
