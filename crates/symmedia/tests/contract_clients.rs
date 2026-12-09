//! Contract tests against the real download clients (M2a phase 5; R41, ADR 0010).
//!
//! Needs the environment from `tests/contract/up.sh` (SABnzbd, NZBGet, qBittorrent, own NNTP
//! server, own tracker and seeder, self-made content). Without `CONTRACT_ENV` the tests skip, so
//! `make check` stays offline; `make contract` runs them.

use std::time::{Duration, Instant};

use symmedia::downloads::{
    Client, ClientKind, ItemState, PathMap, Payload, client_add, client_remove, client_status,
    client_test, map_path,
};
use symmedia::server::AppState;
use symmedia::store::Store;

/// The client functions take the server state (built-in engines live in it); a fresh store
/// with the real network is all the external clients need.
fn state() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::new(Store::open(dir.path()).unwrap());
    (dir, state)
}

struct Env {
    dir: String,
}

fn env() -> Option<Env> {
    std::env::var("CONTRACT_ENV").ok().map(|dir| Env { dir })
}

fn client(kind: ClientKind, port: u16, user: Option<&str>, category: &str, map_to: &str) -> Client {
    Client {
        id: 1,
        name: kind.as_str().into(),
        kind,
        url: format!("http://127.0.0.1:{port}"),
        username: user.map(str::to_owned),
        category: category.into(),
        path_map: vec![PathMap {
            remote: "/downloads".into(),
            local: map_to.into(),
        }],
        enabled: true,
        priority: 1,
        last_error: None,
        last_ok_at: None,
        has_secret: true,
        options: Default::default(),
    }
}

const SAB_KEY: &str = "5ab0c0n7rac7a91k3y5ab0c0n7rac7a9";
const BBB: &str = "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST";
const ED: &str = "Elephants.Dream.2006.German.DL.1080p.WEB.h264-SYMTEST";
const SINTEL: &str = "Sintel.2010.German.DL.720p.WEB.h264-SYMTEST";
const BOOK: &str = "Franz.Kafka.Die.Verwandlung.German.EPUB-SYMTEST";
const AUDIOBOOK: &str = "Franz.Kafka.Die.Verwandlung.Hoerbuch.ungekuerzt.German.M4B-SYMTEST";

fn fixture(env: &Env, name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/fixtures/files/{name}", env.dir)).unwrap()
}

fn sha1_file(path: &str) -> String {
    use sha1::Digest;
    hex::encode(sha1::Sha1::digest(std::fs::read(path).unwrap()))
}

/// Waits until the client reports a final state for `id`.
fn wait_final(
    net: &AppState,
    c: &Client,
    secret: &str,
    id: &str,
) -> symmedia::downloads::ItemStatus {
    let start = Instant::now();
    loop {
        let all = client_status(net, c, secret, &[id.to_owned()]).unwrap();
        if let Some(st) = all.get(id)
            && matches!(st.state, ItemState::Completed | ItemState::Failed)
        {
            return st.clone();
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "{:?} never finished: {all:?}",
            c.kind
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The file with extension `ext` inside a finished download (a folder for Usenet, the file
/// itself for torrents).
fn media_file(local: &str, ext: &str) -> String {
    let p = std::path::Path::new(local);
    if p.is_file() {
        return local.to_owned();
    }
    std::fs::read_dir(p)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|f| f.extension().is_some_and(|e| e == ext))
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// `original` is the file name in `fixtures/media` (`<release>.mkv`, `<release>.epub`).
fn roundtrip(env: &Env, c: &Client, secret: &str, payload: Payload, name: &str, original: &str) {
    let ext = original.rsplit('.').next().unwrap();
    let (_dir, net) = state();
    let version = client_test(&net, c, secret).unwrap();
    eprintln!("{version}");
    let id = client_add(&net, c, secret, name, &payload).unwrap();
    let st = wait_final(&net, c, secret, &id);
    assert_eq!(st.state, ItemState::Completed, "{:?}: {st:?}", c.kind);
    let local = map_path(&c.path_map, st.path.as_deref().unwrap());
    let file = media_file(&local, ext);
    assert_eq!(
        sha1_file(&file),
        sha1_file(&format!("{}/fixtures/media/{original}", env.dir)),
        "{:?}: downloaded file differs",
        c.kind
    );
    // Remove from the client but keep the file: the import (phase 6) owns it now.
    client_remove(&net, c, secret, &id, false).unwrap();
    assert!(std::path::Path::new(&file).exists());
    let gone = client_status(&net, c, secret, std::slice::from_ref(&id)).unwrap();
    assert!(!gone.contains_key(&id), "{:?} still lists {id}", c.kind);
}

fn unique(prefix: &str) -> String {
    format!("{prefix}{}", std::process::id())
}

#[test]
fn sabnzbd_contract() {
    let Some(env) = env() else {
        return eprintln!("CONTRACT_ENV unset, skipped");
    };
    let c = client(
        ClientKind::Sabnzbd,
        19280,
        None,
        "symmedia",
        &format!("{}/downloads/sabnzbd", env.dir),
    );
    roundtrip(
        &env,
        &c,
        SAB_KEY,
        Payload::Nzb(fixture(&env, &format!("{BBB}.nzb"))),
        &unique("sab-"),
        &format!("{BBB}.mkv"),
    );
    // A missing article: SABnzbd says "Completed" without par2; the adapter must say failed.
    let (_dir, net) = state();
    let id = client_add(
        &net,
        &c,
        SAB_KEY,
        &unique("sab-ed-"),
        &Payload::Nzb(fixture(&env, &format!("{ED}.nzb"))),
    )
    .unwrap();
    let st = wait_final(&net, &c, SAB_KEY, &id);
    assert_eq!(st.state, ItemState::Failed, "{st:?}");
    assert!(st.error.unwrap().contains("missing"));
    client_remove(&net, &c, SAB_KEY, &id, true).unwrap();
    // Wrong key.
    assert!(client_test(&net, &c, "wrong").is_err());
}

/// Self-made books through SABnzbd (Stufe 2 phase 6): the EPUB and the M4B arrive bit-equal.
#[test]
fn sabnzbd_book_contract() {
    let Some(env) = env() else {
        return eprintln!("CONTRACT_ENV unset, skipped");
    };
    let c = client(
        ClientKind::Sabnzbd,
        19280,
        None,
        "symmedia",
        &format!("{}/downloads/sabnzbd", env.dir),
    );
    for (release, ext) in [(BOOK, "epub"), (AUDIOBOOK, "m4b")] {
        roundtrip(
            &env,
            &c,
            SAB_KEY,
            Payload::Nzb(fixture(&env, &format!("{release}.nzb"))),
            &unique(&format!("sab-{ext}-")),
            &format!("{release}.{ext}"),
        );
    }
}

#[test]
fn nzbget_contract() {
    let Some(env) = env() else {
        return eprintln!("CONTRACT_ENV unset, skipped");
    };
    let c = client(
        ClientKind::Nzbget,
        19267,
        Some("symmedia"),
        "symmedia",
        &format!("{}/downloads/nzbget", env.dir),
    );
    roundtrip(
        &env,
        &c,
        "contract-nzbget",
        Payload::Nzb(fixture(&env, &format!("{BBB}.nzb"))),
        &unique("nzbget-"),
        &format!("{BBB}.mkv"),
    );
    let (_dir, net) = state();
    let id = client_add(
        &net,
        &c,
        "contract-nzbget",
        &unique("nzbget-ed-"),
        &Payload::Nzb(fixture(&env, &format!("{ED}.nzb"))),
    )
    .unwrap();
    let st = wait_final(&net, &c, "contract-nzbget", &id);
    assert_eq!(st.state, ItemState::Failed, "{st:?}");
    client_remove(&net, &c, "contract-nzbget", &id, true).unwrap();
    assert!(
        client_test(&net, &c, "wrong")
            .unwrap_err()
            .contains("credentials")
    );
}

#[test]
fn qbittorrent_contract() {
    let Some(env) = env() else {
        return eprintln!("CONTRACT_ENV unset, skipped");
    };
    let c = client(
        ClientKind::Qbittorrent,
        19281,
        Some("symmedia"),
        "symmedia",
        &format!("{}/downloads/qbittorrent", env.dir),
    );
    let torrent = fixture(&env, &format!("{SINTEL}.torrent"));
    roundtrip(
        &env,
        &c,
        "contract-qbittorrent",
        Payload::Torrent(torrent),
        SINTEL,
        &format!("{SINTEL}.mkv"),
    );
    let (_dir, net) = state();
    // Cancel: add again, remove with files while it may still run; the client forgets it.
    let id = client_add(
        &net,
        &c,
        "contract-qbittorrent",
        "x",
        &Payload::Torrent(fixture(&env, &format!("{BBB}.torrent"))),
    )
    .unwrap();
    client_remove(&net, &c, "contract-qbittorrent", &id, true).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        !client_status(&net, &c, "contract-qbittorrent", std::slice::from_ref(&id))
            .unwrap()
            .contains_key(&id)
    );
    assert!(client_test(&net, &c, "wrong").is_err());
}
