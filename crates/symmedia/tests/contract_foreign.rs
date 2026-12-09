//! Contract tests against real Jellyfin and Emby servers (M2a phase 7; R38).
//!
//! Needs `tests/contract/up.sh` (which runs `foreign_setup.py`: two users, films marked as
//! watched, an API key). Without `CONTRACT_ENV` the tests skip, so `make check` stays offline.

use serde_json::Value;
use symmedia::foreign::{Kind, Server, Watched, fetch, test};
use symmedia::net::UreqNet;

fn setup() -> Option<Value> {
    let dir = std::env::var("CONTRACT_ENV").ok()?;
    let raw =
        std::fs::read_to_string(format!("{dir}/foreign.json")).expect("run tests/contract/up.sh");
    Some(serde_json::from_str(&raw).unwrap())
}

fn server(kind: Kind, url: &str) -> Server {
    Server {
        id: 1,
        name: kind.as_str().into(),
        kind,
        url: url.into(),
        enabled: true,
        last_complete_at: None,
        last_attempt_at: None,
        last_error: None,
        items: 0,
        has_secret: true,
    }
}

fn check(kind: Kind, key: &str) {
    let Some(env) = setup() else {
        eprintln!("CONTRACT_ENV not set; skipped");
        return;
    };
    let cfg = &env[key];
    let net = UreqNet::default();
    let s = server(kind, cfg["url"].as_str().unwrap());
    let token = cfg["api_key"].as_str().unwrap();
    let version = test(&net, &s, token).unwrap();
    assert!(version.contains("2 users"), "{version}");

    let mut got = fetch(&net, &s, token).unwrap();
    got.sort_by(|a, b| a.imdb.cmp(&b.imdb));
    let users: Vec<(&str, &str)> = got
        .iter()
        .map(|w| (w.imdb.as_str(), w.user.as_str()))
        .collect();
    assert_eq!(
        users,
        vec![("tt1254207", "symmedia"), ("tt1727587", "Ida")],
        "{got:?}"
    );
    match kind {
        // Jellyfin keeps the date it was given; Emby keeps none for items marked by hand.
        Kind::Jellyfin => assert_eq!(
            got.iter().map(|w| w.at).collect::<Vec<_>>(),
            vec![
                symmedia::foreign::parse_iso("2026-11-08T20:00:00Z"),
                symmedia::foreign::parse_iso("2026-11-07T19:30:00Z")
            ]
        ),
        _ => assert!(got.iter().all(|w: &Watched| w.at.is_none()), "{got:?}"),
    }

    let refused = fetch(&net, &s, "wrong-key").unwrap_err();
    assert!(refused.contains("credentials rejected"), "{refused}");
    let gone = fetch(&net, &server(kind, "http://127.0.0.1:1"), token).unwrap_err();
    assert!(!gone.is_empty());
}

#[test]
fn jellyfin_history_of_every_user() {
    check(Kind::Jellyfin, "jellyfin");
}

#[test]
fn emby_history_of_every_user() {
    check(Kind::Emby, "emby");
}
