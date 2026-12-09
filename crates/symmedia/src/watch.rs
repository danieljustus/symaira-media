//! Folder watch (D76): files copied into or removed from a library folder show up without a
//! scan button. A file event marks its library; once the folder has been quiet for a moment (a
//! running copy keeps sending events) a scan is queued. A scan every 30 minutes covers folders
//! that send no file events (network shares, Docker volumes on a Mac).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{EventKind, RecursiveMode, Watcher};
use symmedia_domain::permissions::Libraries;

use crate::server::AppState;

#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// Silence after the last event before the scan starts.
    pub quiet: Duration,
    /// How often the library list is compared with the watched folders.
    pub sync: Duration,
    /// Scan of every library without an event.
    pub rescan: Duration,
    pub tick: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            quiet: Duration::from_secs(10),
            sync: Duration::from_secs(5),
            rescan: Duration::from_secs(30 * 60),
            tick: Duration::from_secs(2),
        }
    }
}

/// Watches every library folder for as long as the server runs.
pub fn spawn(state: AppState) {
    tokio::spawn(run(state, Timing::default()));
}

/// Library whose folder holds `path`; the deepest folder wins for nested libraries.
fn library_for(path: &Path, roots: &HashMap<i64, PathBuf>) -> Option<i64> {
    roots
        .iter()
        .filter(|(_, root)| path.starts_with(root))
        .max_by_key(|(_, root)| root.as_os_str().len())
        .map(|(id, _)| *id)
}

/// Hidden entries are skipped by the scan as well: the trash, unfinished imports
/// (`.<name>.symmedia-part`) and system files such as `.DS_Store`.
fn relevant(path: &Path, root: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|rel| {
        !rel.components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    })
}

/// Only events that change what a folder holds count. Linux (inotify) also reports opening and
/// reading a file and attribute changes; the server reads its own files (covers from audiobooks
/// and EPUBs, probes), so those events would queue a scan after every read, without end.
fn changes_files(kind: &EventKind) -> bool {
    match kind {
        EventKind::Access(_) | EventKind::Other => false,
        EventKind::Modify(ModifyKind::Metadata(_)) => false,
        EventKind::Any | EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => true,
    }
}

pub(crate) async fn run(state: AppState, timing: Timing) {
    let log = symaira_core_log::default_logger();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<PathBuf>();
    let mut watcher =
        match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if let Ok(event) = event
                && changes_files(&event.kind)
            {
                for path in event.paths {
                    let _ = tx.send(path);
                }
            }
        }) {
            Ok(w) => Some(w),
            Err(e) => {
                // Without file events the regular scan still finds new files.
                let _ = log.warn(format!("folder watch unavailable: {e}"));
                None
            }
        };
    let mut roots: HashMap<i64, PathBuf> = HashMap::new();
    let mut dirty: HashMap<i64, Instant> = HashMap::new();
    let mut last_sync: Option<Instant> = None;
    let mut last_rescan = Instant::now();
    let mut tick = tokio::time::interval(timing.tick);
    loop {
        tokio::select! {
            Some(path) = rx.recv() => {
                if let Some(id) = library_for(&path, &roots)
                    && relevant(&path, &roots[&id])
                {
                    dirty.insert(id, Instant::now());
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                if last_sync.is_none_or(|t| now - t >= timing.sync) {
                    // A folder watched just now gets one scan: files copied before the watch
                    // started, or while the server was off, send no event.
                    for id in sync(&state, watcher.as_mut(), &mut roots) {
                        dirty.entry(id).or_insert(now - timing.quiet);
                    }
                    last_sync = Some(now);
                }
                if now - last_rescan >= timing.rescan {
                    for id in roots.keys() {
                        dirty.entry(*id).or_insert(now - timing.quiet);
                    }
                    last_rescan = now;
                }
                dirty.retain(|id, at| {
                    roots.contains_key(id) && (now - *at < timing.quiet || !queue(&state, *id))
                });
            }
        }
    }
}

/// Queues a scan unless one is already waiting or running; then the library stays marked and
/// gets its scan afterwards, so files added during a scan are not missed.
fn queue(state: &AppState, library: i64) -> bool {
    let open = state
        .with_store(|s| s.job_open(&crate::jobs::scan_key(library)))
        .ok()
        .and_then(Result::ok)
        .unwrap_or(true);
    !open && crate::jobs::enqueue_scan(state, library).is_ok()
}

/// Watches new library folders and lets go of removed ones; returns the newly watched libraries.
fn sync(
    state: &AppState,
    mut watcher: Option<&mut notify::RecommendedWatcher>,
    roots: &mut HashMap<i64, PathBuf>,
) -> Vec<i64> {
    let Ok(Ok(libraries)) = state.with_store(|s| s.list_libraries(&Libraries::All)) else {
        return Vec::new();
    };
    let current: HashMap<i64, PathBuf> = libraries
        .into_iter()
        .map(|l| (l.id, PathBuf::from(l.path)))
        .collect();
    for (id, root) in roots.iter() {
        if current.get(id) != Some(root)
            && let Some(w) = watcher.as_deref_mut()
        {
            let _ = w.unwatch(root);
        }
    }
    let mut added = Vec::new();
    for (id, root) in &current {
        if roots.get(id) == Some(root) {
            continue;
        }
        added.push(*id);
        if let Some(w) = watcher.as_deref_mut()
            && let Err(e) = w.watch(root, RecursiveMode::Recursive)
        {
            let _ = symaira_core_log::default_logger()
                .warn(format!("folder watch for {}: {e}", root.display()));
        }
    }
    *roots = current;
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_a_file_is_no_change() {
        use notify::event::{
            AccessKind, AccessMode, CreateKind, DataChange, MetadataKind, RemoveKind, RenameMode,
        };
        assert!(!changes_files(&EventKind::Access(AccessKind::Open(
            AccessMode::Read
        ))));
        assert!(!changes_files(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(!changes_files(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::AccessTime
        ))));
        assert!(changes_files(&EventKind::Create(CreateKind::File)));
        assert!(changes_files(&EventKind::Modify(ModifyKind::Data(
            DataChange::Any
        ))));
        assert!(changes_files(&EventKind::Modify(ModifyKind::Name(
            RenameMode::Both
        ))));
        assert!(changes_files(&EventKind::Remove(RemoveKind::File)));
        // A copy finishes with close-after-write; the data events before it already count.
        assert!(!changes_files(&EventKind::Access(AccessKind::Close(
            AccessMode::Write
        ))));
    }

    #[test]
    fn events_map_to_the_deepest_library_and_skip_hidden_entries() {
        let roots = HashMap::from([(1, PathBuf::from("/m")), (2, PathBuf::from("/m/Serien"))]);
        assert_eq!(library_for(Path::new("/m/Film.mkv"), &roots), Some(1));
        assert_eq!(library_for(Path::new("/m/Serien/S/a.mkv"), &roots), Some(2));
        assert_eq!(library_for(Path::new("/other/a.mkv"), &roots), None);
        let root = Path::new("/m");
        assert!(relevant(Path::new("/m/Neu/Film.mkv"), root));
        assert!(!relevant(Path::new("/m/.symmedia-trash/3/Film.mkv"), root));
        assert!(!relevant(Path::new("/m/Neu/.Film.mkv.symmedia-part"), root));
        assert!(!relevant(Path::new("/m/.DS_Store"), root));
    }

    /// A file copied into the media folder becomes a library file without a scan request.
    #[cfg(unix)]
    #[tokio::test]
    async fn copied_file_is_scanned_without_a_button() {
        use crate::server::router;
        use crate::server::testing::*;
        use serde_json::json;

        let tools = tempfile::tempdir().unwrap();
        let (dir, state) = state();
        let root = dir.path().join("Symaira Media");
        let state = state
            .with_ffprobe(fake_ffprobe(tools.path()))
            .with_media_root(root.clone());
        let app = router(state.clone());
        let body = json!({"name": "Daniel", "password": "geheim123", "language": "de"});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        let token = cookie_token(&response);
        settle(&state).await;
        tokio::spawn(run(
            state.clone(),
            Timing {
                quiet: Duration::from_millis(300),
                sync: Duration::from_millis(100),
                rescan: Duration::from_secs(3600),
                tick: Duration::from_millis(100),
            },
        ));
        // Right after the setup, before the watcher has seen the new folders (the real case).
        std::fs::create_dir_all(root.join("Filme/Neu (2021)")).unwrap();
        std::fs::write(root.join("Filme/Neu (2021)/Neu (2021).mkv"), b"x").unwrap();
        let mut found = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            settle(&state).await;
            let (_, files) = send(
                &app,
                request(
                    "GET",
                    "/api/v1/libraries/1/files",
                    Some(&token),
                    json!(null),
                ),
            )
            .await;
            if files["files"].as_array().is_some_and(|f| !f.is_empty()) {
                found = true;
                break;
            }
        }
        assert!(found, "the copied file never reached the library");
    }
}
