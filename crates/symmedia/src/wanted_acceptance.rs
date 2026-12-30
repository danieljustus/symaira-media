//! Local request acceptance with real HTTP, NNTP, yEnc and ffprobe; only metadata is stubbed.

use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::metadata::{Http, MetaError};
use crate::server::testing::{owner_token, page, request, send};
use crate::server::{AppState, router};
use crate::store::Store;

struct Metadata;
impl Http for Metadata {
    fn get_json(&self, url: &str, params: &[(&str, String)]) -> Result<Option<Value>, MetaError> {
        let id = params
            .iter()
            .find(|(k, _)| *k == "ids")
            .map(|(_, v)| v.as_str());
        let (name, year, imdb) = match id {
            Some("Q1") if url.contains("wikidata") => ("Big Buck Bunny", 2008, "tt1254207"),
            Some("Q2") if url.contains("wikidata") => ("Elephants Dream", 2006, "tt0807840"),
            _ => return Ok(None),
        };
        Ok(Some(json!({"entities": {(id.unwrap()): {
            "labels": {"en": {"value": name}},
            "claims": {
                "P577": [{"mainsnak": {"datavalue": {"value": {"time": format!("+{year}-01-01T00:00:00Z")}}}}],
                "P345": [{"mainsnak": {"datavalue": {"value": imdb}}}]
            }
        }}})))
    }
}

struct FixtureServer(Child);
impl FixtureServer {
    fn start(script: &str, args: &[&str]) -> (Self, u16) {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/contract")
            .join(script);
        let server = Self(
            Command::new("python3")
                .arg("-I")
                .arg(script)
                .args(args)
                .args(["--bind", "127.0.0.1", "--port", &port.to_string()])
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let until = Instant::now() + Duration::from_secs(5);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < until, "fixture server did not start");
            std::thread::sleep(Duration::from_millis(25));
        }
        (server, port)
    }
}
impl Drop for FixtureServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires REQUEST_FIXTURES from tests/contract/make_fixtures.py --quality-replacement, Python 3 and ffprobe"]
async fn request_download_pause_resume_import_stop_and_replace() {
    let fixtures =
        std::path::PathBuf::from(std::env::var_os("REQUEST_FIXTURES").expect("REQUEST_FIXTURES"));
    let dir = tempfile::tempdir().unwrap();
    let articles_log = dir.path().join("articles.log");
    let (_nntp, nntp_port) = FixtureServer::start(
        "nntpserver.py",
        &[
            fixtures.join("articles").to_str().unwrap(),
            "--delay",
            "0.8",
            "--log",
            articles_log.to_str().unwrap(),
        ],
    );
    let (_indexer, indexer_port) = FixtureServer::start(
        "testindexer.py",
        &[
            "--releases",
            fixtures.join("releases.json").to_str().unwrap(),
        ],
    );
    // Without links: on a Mac the folder for temporary files is one, the server stores the target.
    let library = dir.path().canonicalize().unwrap().join("library");
    std::fs::create_dir(&library).unwrap();
    let state = AppState::new(Store::open(dir.path()).unwrap()).with_metadata(Arc::new(Metadata));
    let app = router(state.clone());
    let owner = owner_token(&app).await;
    let call = |method: &'static str, path: String, body: Value| {
        let (app, owner) = (app.clone(), owner.clone());
        async move { send(&app, request(method, &path, Some(&owner), body)).await }
    };
    for (path, body) in [
        (
            "libraries",
            json!({"name":"Movies", "kind":"movie", "path":library}),
        ),
        (
            "usenet-servers",
            json!({"name":"NNTP", "host":"127.0.0.1", "port":nntp_port, "tls":false, "connections":1}),
        ),
        (
            "download-clients",
            json!({"name":"Usenet", "kind":"usenet", "options":{"download_dir":dir.path().join("downloads")}}),
        ),
        (
            "indexers",
            json!({"name":"Newznab", "protocol":"newznab", "url":format!("http://127.0.0.1:{indexer_port}"), "api_key":"test"}),
        ),
    ] {
        let (status, data) = call("POST", format!("/api/v1/{path}"), body).await;
        assert_eq!(status, StatusCode::CREATED, "{path}: {data}");
    }
    let set_quality = |height| {
        call(
            "PUT",
            "/api/v1/acquisition/settings".into(),
            json!({"default_quality_height":height}),
        )
    };
    let (status, settings) = set_quality(1080).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["default_quality_height"], 1080);
    let wish = |qid, height| {
        call(
            "POST",
            "/api/v1/wanted".into(),
            json!({"kind":"movie", "wikidata_id":qid, "quality_height":height}),
        )
    };
    let (status, data) = wish("Q1", None).await;
    assert_eq!(status, StatusCode::CREATED, "{data}");
    assert_eq!(data["request"]["state"], "executed");
    assert_eq!(data["request"]["title"]["quality_height"], 1080);

    let active = async |wanted: i64| {
        let until = Instant::now() + Duration::from_secs(28);
        loop {
            let (_, data) = call("GET", "/api/v1/queue".into(), Value::Null).await;
            if let Some(item) = data["queue"].as_array().unwrap().iter().find(|item| {
                item["wanted_id"] == wanted
                    && item["state"] == "downloading"
                    && item["eta_seconds"].as_i64().is_some_and(|s| s > 0)
            }) {
                return item.clone();
            }
            assert!(Instant::now() < until, "no progressing download: {data}");
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let active_one = active(1).await;
    assert!((0.0..1.0).contains(&active_one["progress"].as_f64().unwrap()));
    let (_, data) = call("GET", "/api/v1/requests".into(), Value::Null).await;
    assert_eq!(data["requests"][0]["download_state"], "downloading");
    assert!(
        data["requests"][0]["eta_seconds"]
            .as_i64()
            .is_some_and(|s| s > 0)
    );
    let control = format!("/api/v1/queue/{}", active_one["id"]);
    let (status, data) = call("PATCH", control.clone(), json!({"paused":true})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{data}");
    let (_, data) = call("GET", "/api/v1/requests".into(), Value::Null).await;
    assert_eq!(data["requests"][0]["download_state"], "paused");
    assert!(data["requests"][0]["eta_seconds"].is_null());
    for path in ["/requests", "/manage/acquisition"] {
        let (status, markup) = page(&app, path, Some(&owner)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(
            markup.contains("data-method=\"PATCH\"")
                && markup.contains("data-method=\"DELETE\"")
                && markup.contains("name=\"paused\" data-type=\"bool\" value=\"false\""),
            "missing resume/stop controls in {path}"
        );
    }
    let before = std::fs::read(&articles_log).unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        std::fs::read(&articles_log).unwrap(),
        before,
        "pause must stop new NNTP requests"
    );
    let (status, data) = call("PATCH", control, json!({"paused":false})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{data}");

    let until = Instant::now() + Duration::from_secs(60);
    let title = loop {
        let (_, data) = call("GET", "/api/v1/requests".into(), Value::Null).await;
        if data["requests"][0]["wanted_state"] == "available" {
            break data["requests"][0]["title_id"].as_i64().unwrap();
        }
        assert!(
            Instant::now() < until,
            "request did not make it to the library: {data}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let (_, data) = call("GET", "/api/v1/queue".into(), Value::Null).await;
    let item = &data["queue"][0];
    assert_eq!(item["state"], "imported");
    let imported = library.join(item["imported_path"].as_str().unwrap());
    let original = fixtures
        .join("media")
        .join("Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST.mkv");
    assert!(std::fs::read(&imported).unwrap() == std::fs::read(&original).unwrap());

    let (status, settings) = set_quality(720).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["default_quality_height"], 720);
    let (status, data) = wish("Q2", Some(1080)).await;
    assert_eq!(status, StatusCode::CREATED, "{data}");
    assert_eq!(data["request"]["title"]["quality_height"], 1080);
    let second = active(2).await;
    let (status, data) = call(
        "DELETE",
        format!("/api/v1/queue/{}", second["id"]),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{data}");
    let (_, data) = call("GET", "/api/v1/requests".into(), Value::Null).await;
    assert_eq!(data["requests"][0]["wanted_state"], "cancelled");
    let worker = state.clone();
    tokio::task::spawn_blocking(move || crate::indexers::rss_sync(&worker))
        .await
        .unwrap()
        .unwrap();
    let (_, data) = call("GET", "/api/v1/queue".into(), Value::Null).await;
    assert_eq!(
        data["queue"].as_array().unwrap().len(),
        2,
        "stop must prevent automatic reacquisition"
    );
    assert_eq!(data["queue"][0]["state"], "cancelled");

    // Target one version, even with another version of the title in the same library.
    let detail = || call("GET", format!("/api/v1/titles/{title}"), Value::Null);
    let (_, data) = detail().await;
    let file_id = data["files"][0]["id"].as_i64().unwrap();
    let sibling = imported.with_file_name("Other version.mkv");
    std::fs::copy(&original, &sibling).unwrap();
    let probe = crate::probe::run(state.ffprobe(), &sibling).unwrap();
    let sibling_id = state
        .with_store(|s| {
            let file = s.replacement_file(title, file_id).unwrap().unwrap();
            let rel = sibling.strip_prefix(&library).unwrap().to_str().unwrap();
            let id = s
                .record_file(
                    file.identity.library_id,
                    rel,
                    std::fs::metadata(&sibling).unwrap().len() as i64,
                    0,
                    &probe,
                )
                .unwrap();
            s.assign_file(id, title, None, "test").unwrap();
            id
        })
        .unwrap();
    let replace_path = format!("/api/v1/titles/{title}/replace-quality");
    // The page offers it in the advanced view (D76).
    state
        .with_store(|s| s.conn().execute("UPDATE account SET advanced_ui = 1", []))
        .unwrap()
        .unwrap();
    let (status, html) = page(&app, &format!("/titles/{title}"), Some(&owner)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(&replace_path) && html.contains("name=\"quality_height\""));
    // The explicit 720p request overrides the library's normal 1080p minimum, not its audio rules.
    state
        .with_store(|s| {
            s.conn().execute(
                "UPDATE quality_profile SET min_height = 1080 WHERE id = 1",
                [],
            )
        })
        .unwrap()
        .unwrap();
    let replace = |file_id, height| {
        call(
            "POST",
            replace_path.clone(),
            json!({"file_id":file_id, "quality_height":height}),
        )
    };
    let (status, data) = replace(file_id, 720).await;
    assert_eq!(status, StatusCode::CREATED, "{data}");
    assert_eq!(data["request"]["title"]["replacement"]["file_id"], file_id);

    let finished = async |wanted: i64, expected: &str| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let (_, data) = call("GET", "/api/v1/queue".into(), Value::Null).await;
            if let Some(item) = data["queue"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["wanted_id"] == wanted && item["state"] == expected)
            {
                return item.clone();
            }
            assert!(
                Instant::now() < until,
                "wanted {wanted} did not reach {expected}: {data}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let upgraded = finished(3, "imported").await;
    let new = library.join(upgraded["imported_path"].as_str().unwrap());
    let hd = fixtures.join("media/Big.Buck.Bunny.2008.German.DL.720p.WEB.h264-SYMTEST.mkv");
    assert_eq!(std::fs::read(&new).unwrap(), std::fs::read(&hd).unwrap());
    assert!(!imported.exists());
    let trash = || state.with_store(|s| s.trash_items(None).unwrap()).unwrap();
    let entries = trash();
    assert_eq!(entries.len(), 1);
    assert_eq!(Path::new(&entries[0].origin), imported);
    assert_eq!(
        std::fs::read(&entries[0].trash_path).unwrap(),
        std::fs::read(&original).unwrap()
    );

    let (_, data) = detail().await;
    let live_files = data["files"].clone();
    let files = live_files.as_array().unwrap();
    assert_eq!(files.len(), 2);
    let new_id = files.iter().find(|f| f["id"] != sibling_id).unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_ne!(new_id, file_id);
    let (status, data) = replace(new_id, 2160).await;
    assert_eq!(status, StatusCode::CREATED, "{data}");
    let rejected = finished(4, "rejected").await;
    assert!(
        rejected["error"].as_str().unwrap().contains("resolution"),
        "{rejected}"
    );
    assert_eq!(std::fs::read(&new).unwrap(), std::fs::read(&hd).unwrap());
    assert_eq!(
        std::fs::read(&sibling).unwrap(),
        std::fs::read(&original).unwrap()
    );
    assert_eq!(
        trash().len(),
        1,
        "an unsuccessful replacement must not trash anything"
    );
    assert_eq!(detail().await.1["files"], live_files);
    crate::usenet_engine::shutdown(&state);
}
