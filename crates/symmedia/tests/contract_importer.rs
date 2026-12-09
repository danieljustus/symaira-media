//! Contract tests against real Sonarr, Radarr and Prowlarr (M2a phase 8; R07).
//!
//! Needs `tests/contract/up.sh` (which runs `arr_setup.py`). Without `CONTRACT_ENV` the tests
//! skip, so `make check` stays offline. The importer only reads; the fake-net unit tests assert
//! GET, here the real apps answer.

use serde_json::Value;
use symmedia::importer::{SourceKind, fetch};
use symmedia::indexers::Protocol;
use symmedia::net::{Net, Request, UreqNet};

fn setup() -> Option<Value> {
    let dir = std::env::var("CONTRACT_ENV").ok()?;
    let raw = std::fs::read_to_string(format!("{dir}/arr.json")).expect("run tests/contract/up.sh");
    Some(serde_json::from_str(&raw).unwrap())
}

fn source(env: &Value, app: &str) -> (String, String) {
    (
        env[app]["url"].as_str().unwrap().to_owned(),
        env[app]["api_key"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn radarr_wishes_hidden_keys_clients_and_folders() {
    let Some(env) = setup() else { return };
    let (url, key) = source(&env, "radarr");
    let s = fetch(&UreqNet::default(), SourceKind::Radarr, &url, &key).unwrap();
    let mut wishes: Vec<(&str, Option<&str>)> = s
        .wishes
        .iter()
        .map(|w| (w.name.as_str(), w.imdb.as_deref()))
        .collect();
    wishes.sort();
    // Elephants Dream is not monitored, so it is no wish.
    assert_eq!(
        wishes,
        vec![
            ("Big Buck Bunny", Some("tt1254207")),
            ("Sintel", Some("tt1727587"))
        ]
    );
    let ix = &s.indexers[0];
    assert_eq!(
        (ix.name.as_str(), ix.protocol, ix.url.as_str()),
        ("Testindexer", Protocol::Newznab, "http://indexer:9117")
    );
    assert!(ix.needs_key, "Radarr 6 masks keys");
    assert_eq!(s.clients[0].url, "http://sabnzbd:8080");
    assert_eq!(s.folders, vec!["/movies"]);
    let wrong = fetch(&UreqNet::default(), SourceKind::Radarr, &url, "wrong").unwrap_err();
    assert!(wrong.contains("credentials rejected"), "{wrong}");
}

#[test]
fn sonarr_series_with_all_ids() {
    let Some(env) = setup() else { return };
    let (url, key) = source(&env, "sonarr");
    let s = fetch(&UreqNet::default(), SourceKind::Sonarr, &url, &key).unwrap();
    let w = &s.wishes[0];
    assert_eq!(
        (w.name.as_str(), w.tvdb, w.tvmaze, w.imdb.as_deref()),
        ("Pioneer One", Some(170551), Some(4908), Some("tt1748166"))
    );
    assert_eq!(s.clients[0].category.as_deref(), Some("symmedia"));
    assert_eq!(s.folders, vec!["/tv"]);
}

#[test]
fn prowlarr_feeds_answer_with_the_prowlarr_key() {
    let Some(env) = setup() else { return };
    let (url, key) = source(&env, "prowlarr");
    let net = UreqNet::default();
    let s = fetch(&net, SourceKind::Prowlarr, &url, &key).unwrap();
    let kinds: Vec<(&str, Protocol, bool)> = s
        .indexers
        .iter()
        .map(|i| (i.name.as_str(), i.protocol, i.source_key))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("Testindexer", Protocol::Newznab, true),
            ("Testtracker", Protocol::Torznab, true)
        ]
    );
    // The imported feed works as a Newznab indexer: caps and a search through Prowlarr.
    let feed = &s.indexers[0];
    let caps = net
        .send(
            Request::get(format!("{}{}", feed.url, feed.api_path))
                .query("t", "caps")
                .query("apikey", key.clone()),
        )
        .unwrap();
    let caps = symmedia::newznab::parse_caps(&caps.body).unwrap();
    assert!(matches!(caps, symmedia::newznab::Answer::Ok(_)), "{caps:?}");
    let found = net
        .send(
            Request::get(format!("{}{}", feed.url, feed.api_path))
                .query("t", "search")
                .query("q", "Sintel")
                .query("apikey", key),
        )
        .unwrap();
    let items = match symmedia::newznab::parse_items(&found.body).unwrap() {
        symmedia::newznab::Answer::Ok(items) => items,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        items[0].title,
        "Sintel.2010.German.DL.720p.WEB.h264-SYMTEST"
    );
}
