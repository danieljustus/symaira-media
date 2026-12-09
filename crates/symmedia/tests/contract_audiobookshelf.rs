//! Contract test against a real Audiobookshelf (Stufe 2 phase 7; R27).
//!
//! Needs `tests/contract/up.sh` (which runs `abs_setup.py`: two users, a book library, listening
//! progress, an API token). Without `CONTRACT_ENV` the test skips, so `make check` stays offline.

use serde_json::Value;
use symmedia::audiobookshelf::{read_item, read_libraries, read_progress, read_users};
use symmedia::net::UreqNet;

#[test]
fn libraries_users_progress_and_items_of_a_real_server() {
    let Ok(dir) = std::env::var("CONTRACT_ENV") else {
        eprintln!("CONTRACT_ENV not set; skipped");
        return;
    };
    let raw = std::fs::read_to_string(format!("{dir}/abs.json")).expect("run tests/contract/up.sh");
    let cfg: Value = serde_json::from_str(&raw).unwrap();
    let (url, token) = (cfg["url"].as_str().unwrap(), cfg["token"].as_str().unwrap());
    let net = UreqNet::default();

    let libs = read_libraries(&net, url, token).unwrap();
    assert_eq!(libs.len(), 1, "{libs:?}");
    assert_eq!(libs[0]["folders"], serde_json::json!(["/audiobooks"]));
    assert_eq!(
        (
            libs[0]["items"].as_u64(),
            libs[0]["audiobooks"].as_u64(),
            libs[0]["ebooks"].as_u64()
        ),
        (Some(2), Some(2), Some(1))
    );

    let users = read_users(&net, url, token).unwrap();
    let id = |name: &str| users.iter().find(|u| u.1 == name).unwrap().0.clone();
    let root = read_progress(&net, url, token, &id("root")).unwrap();
    assert_eq!(root.len(), 1);
    assert_eq!((root[0].current_time, root[0].finished), (5.0, false));
    let ida = read_progress(&net, url, token, &id("ida")).unwrap();
    assert!(ida.iter().any(|p| p.finished && p.current_time == 12.0));
    assert!(ida.iter().any(|p| p.ebook_progress == 0.5));

    let item = read_item(&net, url, token, &root[0].item_id).unwrap();
    assert_eq!(item.title, "Die Verwandlung");
    assert_eq!(
        item.audio,
        ["Franz Kafka/Die Verwandlung/Die Verwandlung.m4b"]
    );
    assert_eq!(
        item.ebook.as_deref(),
        Some("Franz Kafka/Die Verwandlung/Die Verwandlung.epub")
    );
    let urteil = cfg["items"]["Das Urteil"].as_str().unwrap();
    assert_eq!(read_item(&net, url, token, urteil).unwrap().audio.len(), 2);

    let refused = read_libraries(&net, url, "wrong-token").unwrap_err();
    assert!(refused.contains("credentials rejected"), "{refused}");
    assert!(read_libraries(&net, "http://127.0.0.1:1", token).is_err());
}
