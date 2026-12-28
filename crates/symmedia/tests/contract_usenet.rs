//! Contract tests of the built-in Usenet engine against the own NNTP test servers (M2b).
//!
//! Needs the environment from `tests/contract/up.sh`; without `CONTRACT_ENV` the tests skip, so
//! `make check` stays offline.

use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use symmedia::downloads::{
    Client, ClientKind, ClientOptions, ItemState, Payload, client_add, client_remove, client_status,
};
use symmedia::nntp::{Conn, NntpError};
use symmedia::server::AppState;
use symmedia::storage::RESERVE_SETTING;
use symmedia::store::Store;
use symmedia::usenet::{ServerInput, UsenetServer, test_server};
use symmedia::{nzb, usenet_engine, yenc};

fn server(port: u16, tls: bool, user: &str) -> UsenetServer {
    UsenetServer {
        id: 1,
        name: "contract".into(),
        host: "127.0.0.1".into(),
        port,
        tls,
        username: Some(user.into()),
        connections: 2,
        priority: 0,
        enabled: true,
        last_error: None,
        last_ok_at: None,
        has_password: true,
    }
}

/// Phase 1: the check logs in on the plain server, a wrong password reads as a login error
/// without the password, and the self-made TLS certificate is refused (public roots only).
#[test]
fn news_server_check() {
    if std::env::var("CONTRACT_ENV").is_err() {
        eprintln!("CONTRACT_ENV not set, skipping");
        return;
    }
    let greeting = test_server(&server(19119, false, "test"), "test").unwrap();
    assert!(greeting.contains("symaira test news server"), "{greeting}");
    let wrong = test_server(&server(19119, false, "test"), "falsch-4711").unwrap_err();
    assert!(wrong.contains("481"), "{wrong}");
    assert!(!wrong.contains("falsch-4711"));
    let tls = test_server(&server(19563, true, "test"), "test").unwrap_err();
    assert!(tls.contains("TLS") && tls.contains("certificate"), "{tls}");
    assert!(test_server(&server(19563, false, "test"), "test").is_err());
}

const BBB: &str = "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST";
const ED: &str = "Elephants.Dream.2006.German.DL.1080p.WEB.h264-SYMTEST";

/// Phase 2: a whole contract release over one connection, NZB to file, bit-equal to the MKV
/// ffmpeg made; the release with a missing article answers 430 for exactly that one.
#[test]
fn nzb_nntp_yenc_bit_equal() {
    let Ok(env) = std::env::var("CONTRACT_ENV") else {
        eprintln!("CONTRACT_ENV not set, skipping");
        return;
    };
    let mut conn = Conn::open("127.0.0.1", 19119, false, Duration::from_secs(20)).unwrap();
    assert!(
        matches!(conn.body("<x@symaira.test>"), Err(NntpError::Auth(e)) if e.starts_with("480"))
    );
    conn.login("test", "test").unwrap();

    let nzb =
        nzb::parse(&std::fs::read(format!("{env}/fixtures/files/{BBB}.nzb")).unwrap()).unwrap();
    let file = &nzb.files[0];
    assert_eq!(file.name(), format!("{BBB}.mkv"));
    let mut out = Vec::new();
    for seg in &file.segments {
        let part = yenc::decode(&conn.body(&format!("<{}>", seg.message_id)).unwrap()).unwrap();
        assert_eq!(part.name, file.name());
        if out.is_empty() {
            out = vec![0u8; usize::try_from(part.file_size).unwrap()];
        }
        let at = usize::try_from(part.begin - 1).unwrap();
        out[at..at + part.data.len()].copy_from_slice(&part.data);
    }
    let original = std::fs::read(format!("{env}/fixtures/media/{BBB}.mkv")).unwrap();
    assert_eq!(out.len(), original.len());
    assert!(out == original, "decoded file differs from the original");

    let broken =
        nzb::parse(&std::fs::read(format!("{env}/fixtures/files/{ED}.nzb")).unwrap()).unwrap();
    let missing: Vec<u32> = broken.files[0]
        .segments
        .iter()
        .filter(|s| {
            matches!(
                conn.body(&format!("<{}>", s.message_id)),
                Err(NntpError::Missing)
            )
        })
        .map(|s| s.number)
        .collect();
    assert_eq!(missing.len(), 1, "{missing:?}");
    conn.quit();
}

/// Phase 3: the built-in engine downloads Big Buck Bunny bit-equal; the article the primary
/// (`nntp-gaps`) lacks comes from the backup (`nntp`); Elephants Dream, missing an article on
/// every server, fails with a message.
#[test]
fn engine_download_with_backup() {
    let Ok(env) = std::env::var("CONTRACT_ENV") else {
        eprintln!("CONTRACT_ENV not set, skipping");
        return;
    };
    let data = tempfile::tempdir().unwrap();
    let state = AppState::new(Store::open(data.path()).unwrap())
        .with_unrar(env!("CARGO_BIN_EXE_symmedia-unrar").into());
    let store = Store::open(data.path()).unwrap();
    for (name, port, priority) in [("Haupt", 19120, 0), ("Reserve", 19119, 1)] {
        let input = ServerInput {
            name: name.into(),
            host: "127.0.0.1".into(),
            port: Some(port),
            tls: false,
            username: Some("test".into()),
            password: Some("test".into()),
            connections: 4,
            priority,
            enabled: true,
        };
        store.save_usenet_server(None, &input).unwrap().unwrap();
    }
    // Runs on machines with little free space, too, where the reserve would hold every job.
    store.set_setting(RESERVE_SETTING, "0").unwrap();
    drop(store);
    let downloads = tempfile::tempdir().unwrap();
    let c = Client {
        id: 1,
        name: "Eingebaut".into(),
        kind: ClientKind::Usenet,
        url: String::new(),
        username: None,
        category: "symmedia".into(),
        path_map: Vec::new(),
        enabled: true,
        priority: 1,
        last_error: None,
        last_ok_at: None,
        has_secret: false,
        options: ClientOptions {
            download_dir: Some(downloads.path().to_string_lossy().into_owned()),
            ..ClientOptions::default()
        },
    };
    let wait = |id: &str| {
        let start = std::time::Instant::now();
        loop {
            let st = client_status(&state, &c, "", &[id.to_owned()])
                .unwrap()
                .remove(id)
                .unwrap();
            if matches!(st.state, ItemState::Completed | ItemState::Failed) {
                return st;
            }
            assert!(start.elapsed() < Duration::from_secs(120), "stuck: {st:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let nzb = std::fs::read(format!("{env}/fixtures/files/{BBB}.nzb")).unwrap();
    let id = client_add(&state, &c, "", BBB, &Payload::Nzb(nzb)).unwrap();
    let st = wait(&id);
    assert_eq!(st.state, ItemState::Completed, "{st:?}");
    let file = std::path::Path::new(st.path.as_deref().unwrap()).join(format!("{BBB}.mkv"));
    let original = std::fs::read(format!("{env}/fixtures/media/{BBB}.mkv")).unwrap();
    assert!(
        std::fs::read(&file).unwrap() == original,
        "downloaded file differs"
    );
    client_remove(&state, &c, "", &id, false).unwrap();
    assert!(
        file.exists(),
        "removing without files keeps them for the import"
    );

    let nzb = std::fs::read(format!("{env}/fixtures/files/{ED}.nzb")).unwrap();
    let id = client_add(&state, &c, "", ED, &Payload::Nzb(nzb)).unwrap();
    let st = wait(&id);
    assert_eq!(st.state, ItemState::Failed);
    assert!(st.error.unwrap().contains("on none of the news servers"));
    client_remove(&state, &c, "", &id, true).unwrap();
    assert!(!downloads.path().join(ED).exists());
    usenet_engine::shutdown(&state);
}

/// Kills the spawned NNTP server when the test ends, also on a failed assertion.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn builtin_client(dir: &Path) -> Client {
    Client {
        id: 1,
        name: "Eingebaut".into(),
        kind: ClientKind::Usenet,
        url: String::new(),
        username: None,
        category: "symmedia".into(),
        path_map: Vec::new(),
        enabled: true,
        priority: 1,
        last_error: None,
        last_ok_at: None,
        has_secret: false,
        options: ClientOptions {
            download_dir: Some(dir.to_string_lossy().into_owned()),
            ..ClientOptions::default()
        },
    }
}

fn sha256(path: &Path) -> String {
    hex::encode(Sha256::digest(std::fs::read(path).unwrap()))
}

/// Phase 4: the four releases of spike S3 (`research/spikes/s3/make_fixtures.py`, raw output in
/// `S3_OUT`, D55) through the built-in engine and its post-processing. Alpha (RAR5, no damage)
/// is verified without fetching a single repair volume; Bravo (RAR4 with old volume names, three
/// articles missing) and Charlie (compressed RAR5 with three files, one flipped byte) are
/// repaired with repair volumes fetched on demand and extracted bit-equal; Delta (20 articles
/// missing, PAR2 2 %) fails as "not repairable" without fetching a repair volume that cannot
/// help, and nothing is extracted. Expectations come from
/// `truth.json`, written before the spike ran.
#[test]
fn s3_cases_repair_extract_or_fail() {
    let (Ok(_), Ok(s3)) = (std::env::var("CONTRACT_ENV"), std::env::var("S3_OUT")) else {
        eprintln!("CONTRACT_ENV or S3_OUT not set, skipping");
        return;
    };
    let s3 = Path::new(&s3);
    let truth: serde_json::Value =
        serde_json::from_slice(&std::fs::read(s3.join("truth.json")).unwrap()).unwrap();

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let work = tempfile::tempdir().unwrap();
    let log = work.path().join("requests.log");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/contract/nntpserver.py");
    let _server = Child(
        std::process::Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg(s3.join("articles"))
            .args(["--port", &port.to_string(), "--log"])
            .arg(&log)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let start = std::time::Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "NNTP server did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    let data = tempfile::tempdir().unwrap();
    let state = AppState::new(Store::open(data.path()).unwrap())
        .with_unrar(env!("CARGO_BIN_EXE_symmedia-unrar").into());
    let input = ServerInput {
        name: "S3".into(),
        host: "127.0.0.1".into(),
        port: Some(port),
        tls: false,
        username: None,
        password: None,
        connections: 8,
        priority: 0,
        enabled: true,
    };
    let store = Store::open(data.path()).unwrap();
    store.save_usenet_server(None, &input).unwrap().unwrap();
    store.set_setting(RESERVE_SETTING, "0").unwrap();
    drop(store);
    let downloads = tempfile::tempdir().unwrap();
    let c = builtin_client(downloads.path());

    for (name, t) in truth.as_object().unwrap() {
        std::fs::write(&log, "").unwrap();
        let nzb_bytes = std::fs::read(s3.join("nzb").join(format!("{name}.nzb"))).unwrap();
        let nzb = nzb::parse(&nzb_bytes).unwrap();
        let repair_ids: std::collections::HashSet<String> = nzb
            .files
            .iter()
            .filter(|f| f.is_repair_volume())
            .flat_map(|f| f.segments.iter().map(|s| s.message_id.clone()))
            .collect();
        let id = client_add(&state, &c, "", name, &Payload::Nzb(nzb_bytes)).unwrap();
        let st = loop {
            let st = client_status(&state, &c, "", std::slice::from_ref(&id))
                .unwrap()
                .remove(&id)
                .unwrap();
            if matches!(st.state, ItemState::Completed | ItemState::Failed) {
                break st;
            }
            assert!(
                start.elapsed() < Duration::from_secs(600),
                "{name} stuck: {st:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        let fetched_repair = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter(|l| repair_ids.contains(*l))
            .count();
        let dir = downloads.path().join(name);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        left.sort();
        let originals = t["originals"].as_object().unwrap();
        eprintln!(
            "{name}: {:?} {:?}, repair articles fetched {fetched_repair}, left {left:?}",
            st.state, st.error
        );
        match t["expect"].as_str().unwrap() {
            "insufficient" => {
                assert_eq!(st.state, ItemState::Failed, "{name}: {st:?}");
                assert!(
                    st.error.as_deref().unwrap().starts_with("not repairable"),
                    "{name}: {st:?}"
                );
                for f in originals.keys() {
                    assert!(
                        !dir.join(f).exists(),
                        "{name}: {f} extracted from a broken set"
                    );
                }
                assert_eq!(
                    fetched_repair, 0,
                    "{name}: all repair volumes together cannot be enough, none fetched"
                );
                client_remove(&state, &c, "", &id, true).unwrap();
                assert!(!dir.exists(), "{name}: job folder removed with its files");
            }
            expect => {
                assert_eq!(st.state, ItemState::Completed, "{name}: {st:?}");
                assert_eq!(Path::new(st.path.as_deref().unwrap()), dir);
                let mut want: Vec<String> = originals.keys().cloned().collect();
                want.sort();
                assert_eq!(left, want, "{name}: only the extracted files remain");
                for (f, hash) in originals {
                    assert_eq!(&sha256(&dir.join(f)), hash.as_str().unwrap(), "{name}: {f}");
                }
                if expect == "ok" {
                    assert_eq!(
                        fetched_repair, 0,
                        "{name}: no repair volume for a whole set"
                    );
                } else {
                    assert!(
                        fetched_repair > 0,
                        "{name}: repair volumes fetched on demand"
                    );
                    assert!(
                        fetched_repair < repair_ids.len(),
                        "{name}: not every repair volume fetched"
                    );
                }
                client_remove(&state, &c, "", &id, false).unwrap();
            }
        }
    }
    usenet_engine::shutdown(&state);
}
