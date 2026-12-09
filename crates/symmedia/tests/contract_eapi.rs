//! Contract test of the direct sources against the fake EAPI server (`tests/contract/`).
//!
//! The server is a plain Python process, not a container, so the test starts it itself on a fixed
//! port and stops it again. Like the other contract tests it only runs with `CONTRACT_ENV` set;
//! `make check` stays offline.

use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use symmedia::eapi::{Client, SourceInput};
use symmedia::server::AppState;
use symmedia::store::Store;

const PORT: u16 = 19312;
const USER: &str = "leser@test.local";
const PASSWORD: &str = "eapi-contract-4711";

/// Kills the fake server however the test ends.
struct Fake(Child);

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn direct_source_contract() {
    if std::env::var("CONTRACT_ENV").is_err() {
        eprintln!("CONTRACT_ENV not set, skipping");
        return;
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let server = manifest.join("../../tests/contract/eapiserver.py");
    let fixture = manifest.join("tests/fixtures/verwandlung.epub");
    let child = Command::new("python3")
        .arg("-I")
        .arg(&server)
        .arg(&fixture)
        .args(["--port", &PORT.to_string()])
        .args(["--user", USER, "--password", PASSWORD])
        .args(["--quota", "3"])
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("python3 must start the fake EAPI server");
    let _fake = Fake(child);
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", PORT)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let data = tempfile::tempdir().unwrap();
    let store = Store::open(data.path()).unwrap();
    let state = AppState::new(Store::open(data.path()).unwrap());
    let domain = format!("http://127.0.0.1:{PORT}");
    let id = store
        .save_eapi_source(
            None,
            &SourceInput {
                label: "Vertrag".into(),
                domain: domain.clone(),
                username: USER.into(),
                password: Some(PASSWORD.into()),
                enabled: true,
            },
        )
        .unwrap()
        .unwrap();
    let source = store
        .eapi_source(id)
        .unwrap()
        .expect("the source is stored");
    let password = store
        .eapi_password(id)
        .unwrap()
        .expect("the password is stored");

    // Health answers without an account.
    assert_eq!(Client::health(&state, &source).unwrap(), 1);

    // A wrong password is refused and never quoted back.
    let mut wrong = Client::new(&state, source.clone(), USER.into(), "falsch-4711".into());
    let error = wrong.login().unwrap_err();
    assert!(!error.contains("falsch-4711"), "{error}");

    // Sign-in, search, detail, file link and the download of the real EPUB.
    let mut client = Client::new(&state, source.clone(), USER.into(), password);
    client.login().unwrap();
    let hits = client.search("kafka verwandlung", "epub").unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    let hit = &hits[0];
    assert_eq!(hit.title, "Die Verwandlung");
    assert_eq!(hit.author, "Franz Kafka");
    assert_eq!(hit.extension, "epub");
    assert!(
        client
            .search("kafka verwandlung", "pdf")
            .unwrap()
            .is_empty()
    );
    let book = client.book(&hit.id, &hit.hash).unwrap();
    let link = client.file_link(&book).unwrap();
    assert!(link.ends_with(".epub"), "{link}");
    let (name, bytes) = client.download(&link, "epub").unwrap();
    assert!(name.to_ascii_lowercase().ends_with(".epub"), "{name}");
    assert_eq!(bytes, std::fs::read(&fixture).unwrap());
    assert_eq!(client.quota().unwrap(), (1, 3));

    // A lost session signs in again by itself.
    let expire =
        symmedia::net::Request::post(format!("{domain}/test/expire"), symmedia::net::Body::Empty);
    assert_eq!(state.net().send(expire).unwrap().status, 200);
    assert_eq!(client.search("kafka", "epub").unwrap().len(), 1);

    // An anti-bot page instead of the file is refused, not parsed (R35).
    let mask = symmedia::net::Request::post(
        format!("{domain}/test/bot-mask"),
        symmedia::net::Body::Empty,
    );
    assert_eq!(state.net().send(mask).unwrap().status, 200);
    let error = client.download(&link, "epub").unwrap_err();
    assert!(error.contains("web page"), "{error}");
}
