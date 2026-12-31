//! The built-in torrent engine (M2b phase 5; R34, ADR 0010, D36, spike S9) on librqbit.
//!
//! One librqbit session per server, on its own small tokio runtime, because the download
//! interface is blocking (jobs and contract tests call it from plain threads). The session binds
//! all traffic to the configured network device and fails closed: without the device it does not
//! start, the downloads wait with the reason as client error. UPnP and local peer discovery stay
//! off. librqbit has no limits for upload ratio or seed time; a monitor task on the engine's
//! runtime keeps the totals in `torrent_job` (librqbit's counters start at 0 in every run) and
//! pauses the torrent when either limit is reached. Its files stay until the import is done
//! (torrents are copied into the library, so the library file is never touched), then the
//! torrent's own folder goes. After a restart the engine adds every active torrent again in the
//! background and librqbit checks what is already on disk; one that cannot be added yet (a magnet
//! link whose peers do not answer) waits as queued and is tried again. The metadata of a magnet
//! link is kept once it is known, so a restart needs no peers for it.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use librqbit::api::TorrentIdOrHash;
use librqbit::dht::Id20;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ListenerMode, ListenerOptions, Magnet,
    ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};
use rusqlite::{OptionalExtension, params};

use crate::auth;
use crate::downloads::{Client, ClientKind, ClientOptions, ItemState, ItemStatus, Payload};
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const DEFAULT_PORT: u16 = 6881;
pub const DEFAULT_RATIO: f64 = 1.0;
pub const DEFAULT_SEED_MINUTES: u32 = 1440;
/// A magnet link needs the torrent's metadata from peers before it is added.
const MAGNET_TIMEOUT: Duration = Duration::from_secs(120);
/// Pause between two attempts to add a torrent of an earlier run again.
const RETRY: Duration = Duration::from_secs(30);
/// Monitor period; ratio and seed time are checked this often.
const TICK: Duration = Duration::from_secs(1);

/// What the session is built with; a change rebuilds it.
#[derive(Clone, Debug, PartialEq)]
struct Settings {
    download_dir: PathBuf,
    port: u16,
    bind: Option<String>,
    upload_bps: Option<u32>,
    download_bps: Option<u32>,
    dht: bool,
}

impl Settings {
    fn of(c: &Client) -> Result<Self, String> {
        let o = &c.options;
        let bps = |kib: Option<u32>| kib.and_then(|k| k.checked_mul(1024));
        Ok(Self {
            download_dir: PathBuf::from(o.download_dir.as_deref().ok_or("no download folder")?),
            port: o.listen_port.unwrap_or(DEFAULT_PORT),
            bind: o
                .bind_interface
                .as_deref()
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .map(str::to_owned),
            upload_bps: bps(o.upload_limit_kib),
            download_bps: bps(o.download_limit_kib),
            dht: o.dht.unwrap_or(true),
        })
    }
}

/// When seeding ends: whichever comes first.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Limits {
    ratio: f64,
    seed: Duration,
}

impl Limits {
    fn of(o: &ClientOptions) -> Self {
        Self {
            ratio: o.ratio_limit.unwrap_or(DEFAULT_RATIO),
            seed: Duration::from_secs(
                u64::from(o.seed_minutes.unwrap_or(DEFAULT_SEED_MINUTES)) * 60,
            ),
        }
    }
}

/// Checks the torrent settings of a download way (the folder is checked by the caller).
pub fn validate_options(o: &mut ClientOptions) -> Result<(), String> {
    if o.listen_port == Some(0) {
        return Err("listen_port must be between 1 and 65535".into());
    }
    o.bind_interface = o
        .bind_interface
        .take()
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty());
    if o.bind_interface.as_deref().is_some_and(|b| {
        b.len() > 15
            || !b
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    }) {
        return Err("bind_interface must be a network device name like wg0".into());
    }
    for limit in [o.upload_limit_kib, o.download_limit_kib]
        .into_iter()
        .flatten()
    {
        if !(1..=4_000_000).contains(&limit) {
            return Err("rate limits must be between 1 and 4000000 KiB/s".into());
        }
    }
    if o.ratio_limit
        .is_some_and(|r| !r.is_finite() || !(0.1..=100.0).contains(&r))
    {
        return Err("ratio_limit must be between 0.1 and 100".into());
    }
    if o.seed_minutes.is_some_and(|m| !(1..=525_600).contains(&m)) {
        return Err("seed_minutes must be between 1 and 525600".into());
    }
    Ok(())
}

pub struct Engine {
    rt: Mutex<Option<tokio::runtime::Runtime>>,
    session: Arc<Session>,
    settings: Settings,
    limits: Arc<Mutex<Limits>>,
    waiting: Arc<Mutex<HashMap<String, Waiting>>>,
}

/// An active torrent that is not in the session yet, by info hash.
struct Waiting {
    paused: bool,
    /// Why the last attempt failed.
    error: Option<String>,
    /// The attempts to add it; whoever removes the torrent ends them.
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(rt) = self
            .rt
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            rt.shutdown_background();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs a future on a runtime from a blocking caller and waits for it.
fn block_on<F>(rt: &tokio::runtime::Runtime, f: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    rt.spawn(async move {
        let _ = tx.send(f.await);
    });
    rx.recv().expect("the torrent runtime ended a task early")
}

impl Engine {
    fn block<F>(&self, f: F) -> Result<F::Output, String>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let rt = lock(&self.rt);
            let rt = rt.as_ref().ok_or("the torrent engine stopped")?;
            rt.spawn(async move {
                let _ = tx.send(f.await);
            });
        }
        rx.recv()
            .map_err(|_| "the torrent engine stopped".to_owned())
    }

    /// The port peers reach this engine on.
    pub fn listen_port(&self) -> Option<u16> {
        self.session.listen_addr().map(|a| a.port())
    }

    fn handle(&self, hash: &str) -> Option<Arc<ManagedTorrent>> {
        let id = Id20::from_str(hash).ok()?;
        self.session.get(TorrentIdOrHash::Hash(id))
    }

    /// Adds an active torrent of an earlier run again, in the background: until that worked it
    /// waits, and everybody else can use the engine.
    fn bring_back(&self, state: &AppState, hash: &str, paused: bool) {
        let rt = lock(&self.rt);
        let Some(rt) = rt.as_ref() else { return };
        let mut waiting = lock(&self.waiting);
        if waiting.contains_key(hash) {
            return;
        }
        // Read here, under the lock: a removal deletes the row first and then looks for attempts.
        let Ok(Ok(Some(job))) = state.with_store(|s| s.torrent_job(hash)) else {
            return;
        };
        // The task starts with this lock, so it finds its entry.
        let task = rt.spawn(bring_back(
            state.clone(),
            self.session.clone(),
            self.waiting.clone(),
            job,
        ));
        let entry = Waiting {
            paused,
            error: None,
            task,
        };
        waiting.insert(hash.to_owned(), entry);
    }

    fn delete(&self, hash: &str) {
        let Ok(id) = Id20::from_str(hash) else { return };
        let session = self.session.clone();
        let _ = self.block(async move { session.delete(TorrentIdOrHash::Hash(id), false).await });
    }

    /// Stops the session and waits for its sockets to close, so a new one can take the port.
    fn stop(&self) {
        let session = self.session.clone();
        let _ = self.block(async move { session.stop().await });
        if let Some(rt) = lock(&self.rt).take() {
            rt.shutdown_timeout(Duration::from_secs(5));
        }
    }
}

/// Adds a torrent file or magnet link into `dir`; existing data there is checked, not
/// overwritten blindly.
async fn add_torrent(
    session: &Arc<Session>,
    source: &[u8],
    magnet: bool,
    dir: &Path,
    paused: bool,
) -> Result<Arc<ManagedTorrent>, String> {
    let add = if magnet {
        AddTorrent::from_url(String::from_utf8_lossy(source).into_owned())
    } else {
        AddTorrent::from_bytes(source.to_vec())
    };
    let opts = AddTorrentOptions {
        overwrite: true,
        paused,
        output_folder: Some(dir.to_string_lossy().into_owned()),
        ..Default::default()
    };
    tokio::time::timeout(MAGNET_TIMEOUT, session.add_torrent(add, Some(opts)))
        .await
        .map_err(|_| "no torrent metadata from peers within 120 s".to_owned())?
        .map_err(|e| format!("{e:#}"))?
        .into_handle()
        .ok_or_else(|| "torrent was not added".to_owned())
}

/// The torrent file behind a magnet link whose metadata is known. A link that picks single files
/// (`so=`) stays a link: the torrent file does not carry the choice.
fn metadata_of(magnet: &[u8], handle: &ManagedTorrent) -> Option<Vec<u8>> {
    let picks_files = Magnet::parse(&String::from_utf8_lossy(magnet))
        .is_ok_and(|m| m.get_select_only().is_some());
    if picks_files {
        return None;
    }
    handle.with_metadata(|m| m.torrent_bytes.to_vec()).ok()
}

/// Tries to add a torrent of an earlier run until it works or nobody waits for it any more. No
/// attempt that fails says anything about the torrent: it was in the session before, so peers,
/// network or disk are missing.
async fn bring_back(
    state: AppState,
    session: Arc<Session>,
    waiting: Arc<Mutex<HashMap<String, Waiting>>>,
    job: TorrentJob,
) {
    let hash = &job.info_hash;
    loop {
        let Some(paused) = lock(&waiting).get(hash).map(|w| w.paused) else {
            return;
        };
        let error = match add_torrent(
            &session,
            &job.source,
            job.magnet,
            Path::new(&job.dir),
            paused,
        )
        .await
        {
            Ok(handle) => {
                if job.magnet
                    && let Some(torrent) = metadata_of(&job.source, &handle)
                {
                    let _ = state.with_store(|s| s.torrent_metadata(hash, &torrent));
                }
                let now = lock(&waiting).remove(hash).map(|w| w.paused);
                let done = match now {
                    // Removed while it was being added.
                    None => {
                        session
                            .delete(TorrentIdOrHash::Hash(handle.info_hash()), false)
                            .await
                    }
                    Some(p) if p == paused => Ok(()),
                    Some(true) => session.pause(&handle).await,
                    Some(false) => session.unpause(&handle).await,
                };
                if let Err(e) = done {
                    let _ = symaira_core_log::default_logger()
                        .warn(format!("torrent {}: {e:#}", job.name));
                }
                return;
            }
            Err(e) => e,
        };
        if let Some(w) = lock(&waiting).get_mut(hash)
            && w.error.as_ref() != Some(&error)
        {
            let _ = symaira_core_log::default_logger()
                .warn(format!("torrent {}: cannot resume yet: {error}", job.name));
            w.error = Some(error);
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Info hashes of the torrent downloads somebody paused.
fn paused_torrents(state: &AppState) -> Result<HashSet<String>, String> {
    Ok(state
        .with_store(|s| s.downloads(&["queued", "downloading"]))
        .map_err(store_err)?
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|d| d.paused && d.protocol == "torrent")
        .map(|d| d.client_ref)
        .collect())
}

fn start(state: &AppState, settings: Settings, limits: Limits) -> Result<Engine, String> {
    let base = settings.download_dir.clone();
    crate::usenet::check_folder(&base.to_string_lossy())?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("symmedia-torrent")
        .enable_all()
        .build()
        .map_err(|e| format!("torrent runtime: {e}"))?;
    // Port 0 only comes from tests (the API refuses it): loopback, any free port.
    let listen_ip = if settings.port == 0 {
        [127, 0, 0, 1]
    } else {
        [0, 0, 0, 0]
    };
    let opts = SessionOptions {
        dht: settings.dht.then(|| DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        bind_device_name: settings.bind.clone(),
        disable_local_service_discovery: true,
        // ponytail: IPv4 peers only, like spike S9; IPv6 when an operator needs it.
        ipv4_only: true,
        listen: Some(ListenerOptions {
            mode: ListenerMode::TcpOnly,
            listen_addr: SocketAddr::from((listen_ip, settings.port)),
            enable_upnp_port_forwarding: false,
            ipv4_only: true,
            ..Default::default()
        }),
        ratelimits: LimitsConfig {
            upload_bps: settings.upload_bps.and_then(NonZeroU32::new),
            download_bps: settings.download_bps.and_then(NonZeroU32::new),
        },
        ..Default::default()
    };
    let dir = base.clone();
    let session = match block_on(&rt, async move { Session::new_with_opts(dir, opts).await }) {
        Ok(s) => s,
        Err(e) => {
            rt.shutdown_background();
            let bound = settings
                .bind
                .as_deref()
                .map(|b| format!(" (bound to {b})"))
                .unwrap_or_default();
            return Err(format!("torrent engine cannot start{bound}: {e:#}"));
        }
    };
    let limits = Arc::new(Mutex::new(limits));
    rt.spawn(monitor(
        state.clone(),
        session.clone(),
        limits.clone(),
        base.clone(),
    ));
    let engine = Engine {
        rt: Mutex::new(Some(rt)),
        session,
        settings,
        limits,
        waiting: Arc::default(),
    };
    // Torrents of the last run continue where their files are.
    let jobs = state
        .with_store(|s| s.torrent_jobs())
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    let paused = paused_torrents(state)?;
    for job in jobs.iter().filter(|j| j.state == "active") {
        engine.bring_back(state, &job.info_hash, paused.contains(&job.info_hash));
    }
    Ok(engine)
}

/// The engine for this download way; started on first use, rebuilt when the session settings
/// changed. Blocking.
pub fn engine(state: &AppState, c: &Client) -> Result<Arc<Engine>, String> {
    let settings = Settings::of(c)?;
    let limits = Limits::of(&c.options);
    let mut slot = lock(state.torrent_engine());
    if let Some(e) = slot.as_ref()
        && e.settings == settings
    {
        *lock(&e.limits) = limits;
        return Ok(e.clone());
    }
    if let Some(old) = slot.take() {
        old.stop();
    }
    let e = Arc::new(start(state, settings, limits)?);
    *slot = Some(e.clone());
    Ok(e)
}

/// Picks the torrents of the last run up when the server starts (off the async workers).
pub fn resume(state: &AppState) {
    let state = state.clone();
    std::thread::spawn(move || {
        let found = state
            .with_store(|s| -> Result<_, StoreError> {
                let active = s.torrent_jobs()?.iter().any(|j| j.state == "active");
                let client = s
                    .download_clients()?
                    .into_iter()
                    .find(|c| c.kind == ClientKind::Torrent && c.enabled);
                Ok(client.filter(|_| active))
            })
            .ok()
            .and_then(Result::ok)
            .flatten();
        if let Some(c) = found
            && let Err(e) = engine(&state, &c)
        {
            let _ = symaira_core_log::default_logger().warn(format!("torrent engine: {e}"));
        }
    });
}

/// Stops the engine (tests, settings change). Torrents continue with the next start.
pub fn shutdown(state: &AppState) {
    if let Some(e) = lock(state.torrent_engine()).take() {
        e.stop();
    }
}

/// Port of the running engine, if any.
pub fn listen_port(state: &AppState) -> Option<u16> {
    lock(state.torrent_engine())
        .as_ref()
        .and_then(|e| e.listen_port())
}

/// The release's own folder inside the download folder.
fn job_dir(base: &Path, name: &str) -> Result<PathBuf, String> {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let folder = cleaned.trim().trim_start_matches('.').to_owned();
    let folder = if folder.is_empty() {
        "torrent".to_owned()
    } else {
        folder
    };
    let mut dir = base.join(&folder);
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = base.join(format!("{folder}.{n}"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Removes only a folder directly inside the download folder, never above it. It stays when a
/// library may have the same one: what was imported lies in it then.
fn remove_own_dir(state: &AppState, base: &Path, dir: &str) -> Result<(), String> {
    let dir = Path::new(dir);
    if dir.parent() == Some(base) && dir.is_dir() {
        if !crate::import::separate_download(state, dir) {
            let _ = symaira_core_log::default_logger().warn(format!(
                "torrent: {} stays, it is not known to be apart from the libraries",
                dir.display()
            ));
            return Ok(());
        }
        std::fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(())
}

fn store_err(e: crate::api::ApiError) -> String {
    e.message().to_owned()
}

// The interface of ADR 0010 -----------------------------------------------------------------

pub fn test(state: &AppState, c: &Client) -> Result<String, String> {
    let e = engine(state, c)?;
    let port = e
        .listen_port()
        .map_or_else(|| "no listening port".to_owned(), |p| format!("port {p}"));
    let bound = e
        .settings
        .bind
        .as_deref()
        .map(|b| format!(", bound to {b}"))
        .unwrap_or_default();
    Ok(format!("built-in torrent engine, {port}{bound}"))
}

pub fn add(state: &AppState, c: &Client, name: &str, payload: &Payload) -> Result<String, String> {
    let (source, magnet) = match payload {
        Payload::Torrent(bytes) => (bytes.clone(), false),
        Payload::Magnet(link) => (link.as_bytes().to_vec(), true),
        Payload::Nzb(_) => return Err("torrent takes no NZB files".into()),
    };
    let e = engine(state, c)?;
    let known = if magnet {
        crate::downloads::magnet_hash(&String::from_utf8_lossy(&source))
    } else {
        crate::downloads::info_hash(&source)
    };
    if let Some(hash) = known.filter(|h| lock(&e.waiting).contains_key(h)) {
        // Already here and waiting for its peers; its folder and files are the ones to go on with.
        return Ok(hash);
    }
    let dir = job_dir(&e.settings.download_dir, name)?;
    let (session, link, folder) = (e.session.clone(), source.clone(), dir.clone());
    let added = e
        .block(async move { add_torrent(&session, &link, magnet, &folder, false).await })
        .and_then(|r| r);
    let handle = match added {
        Ok(h) => h,
        Err(err) => {
            let _ = std::fs::remove_dir(&dir);
            return Err(err);
        }
    };
    let hash = handle.info_hash().as_string();
    let (source, magnet) = match metadata_of(&source, &handle).filter(|_| magnet) {
        Some(torrent) => (torrent, false),
        None => (source, magnet),
    };
    let dir_text = dir.to_string_lossy().into_owned();
    let added = state
        .with_store(|s| s.add_torrent_job(&hash, name, &dir_text, &source, magnet))
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    if !added {
        // The same torrent was already there: take it over, drop the new empty folder.
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(hash)
}

pub fn status(
    state: &AppState,
    c: &Client,
    refs: &[String],
) -> Result<HashMap<String, ItemStatus>, String> {
    let e = engine(state, c)?;
    let jobs = state
        .with_store(|s| s.torrent_jobs())
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    for r in refs {
        let Some(job) = jobs.iter().find(|j| j.info_hash == *r) else {
            continue;
        };
        let mut item = if job.state == "seeded" {
            let mut item = ItemStatus::new(ItemState::Completed);
            item.progress = 1.0;
            item
        } else if let Some(h) = e.handle(&job.info_hash) {
            let st = h.stats();
            let finished = st.finished;
            let mut item = ItemStatus::new(match (&st.state, finished) {
                (TorrentStatsState::Error, _) => ItemState::Failed,
                (_, true) => ItemState::Completed,
                (TorrentStatsState::Live, false) => ItemState::Downloading,
                _ => ItemState::Queued,
            });
            item.progress = if st.total_bytes == 0 {
                0.0
            } else {
                st.progress_bytes as f64 / st.total_bytes as f64
            };
            item.size = Some(st.total_bytes);
            item.seeding = finished && matches!(st.state, TorrentStatsState::Live);
            if let Some(err) = st.error {
                item.state = ItemState::Failed;
                item.error = Some(err);
            }
            item
        } else {
            // Not in the session (yet): that says nothing about the torrent, it waits.
            if !lock(&e.waiting).contains_key(&job.info_hash) {
                let paused = paused_torrents(state)?.contains(&job.info_hash);
                e.bring_back(state, &job.info_hash, paused);
            }
            let mut item = ItemStatus::new(ItemState::Queued);
            item.error = lock(&e.waiting)
                .get(&job.info_hash)
                .and_then(|w| w.error.clone());
            item
        };
        item.size = item.size.or(job.size);
        item.path = Some(job.dir.clone());
        out.insert(r.clone(), item);
    }
    Ok(out)
}

pub fn set_paused(state: &AppState, c: &Client, hash: &str, paused: bool) -> Result<(), String> {
    let e = engine(state, c)?;
    if let Some(w) = lock(&e.waiting).get_mut(hash) {
        w.paused = paused;
        return Ok(());
    }
    let handle = e.handle(hash).ok_or("unknown torrent")?;
    let session = e.session.clone();
    e.block(async move {
        if paused {
            session.pause(&handle).await
        } else {
            session.unpause(&handle).await
        }
    })?
    .map_err(|e| format!("{e:#}"))
}

pub fn remove(state: &AppState, c: &Client, hash: &str, delete_files: bool) -> Result<(), String> {
    let job = state
        .with_store(|s| s.torrent_job(hash))
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    // The row first: without it nobody brings the torrent back meanwhile.
    state
        .with_store(|s| s.delete_torrent_job(hash))
        .map_err(store_err)?
        .map_err(|e| e.to_string())?;
    // Even when the engine cannot start (device missing), the row and files can go.
    if let Ok(e) = engine(state, c) {
        let waiting = lock(&e.waiting).remove(hash);
        if let Some(w) = waiting {
            // Its end is awaited: the same torrent may be added again right after this.
            w.task.abort();
            let _ = e.block(w.task);
        }
        e.delete(hash);
    }
    if let (true, Some(job)) = (delete_files, job) {
        let base = PathBuf::from(c.options.download_dir.as_deref().unwrap_or("/nonexistent"));
        remove_own_dir(state, &base, &job.dir)?;
    }
    Ok(())
}

// Ratio and seed time -----------------------------------------------------------------------

struct Counter<T, L> {
    /// The torrent it counts for. The same one removed and added again is another.
    torrent: Weak<T>,
    /// The job it counts for ([`TorrentJob::id`]).
    job: i64,
    /// Bytes uploaded before the current stretch: in earlier runs and before every pause.
    base: u64,
    /// The stretch between two pauses that was seen last. librqbit counts from 0 in each.
    live: Weak<L>,
    /// Its counter at the last look.
    seen: u64,
    seed: Duration,
}

impl<T, L> Counter<T, L> {
    /// Everything uploaded so far, given the current stretch and its counter; `None` is a pause.
    // ponytail: what goes out between the last look and a pause (up to a second) is not counted.
    fn uploaded(&mut self, now: Option<(&Arc<L>, u64)>) -> u64 {
        if let Some((live, counter)) = now {
            if Weak::as_ptr(&self.live) != Arc::as_ptr(live) {
                self.base += self.seen;
                self.live = Arc::downgrade(live);
            }
            self.seen = counter;
        }
        self.base + self.seen
    }
}

/// One look at the active torrent `h` of `job`: everything uploaded and seeded for that job so
/// far, `now` being librqbit's current stretch and its counter and `seeding` what to add to the
/// seed time. `None` when the job is gone: `jobs` were read before `h`, so a job that is still
/// there after it had `h` as its torrent, and one added in between has another number.
fn measure<T, L>(
    counters: &mut HashMap<String, Counter<T, L>>,
    state: &AppState,
    job: &TorrentJob,
    h: &Arc<T>,
    now: Option<(&Arc<L>, u64)>,
    seeding: Duration,
) -> Option<(u64, Duration)> {
    let known = counters
        .remove(&job.info_hash)
        .filter(|c| c.job == job.id && Weak::as_ptr(&c.torrent) == Arc::as_ptr(h));
    let c = match known {
        Some(c) => c,
        None => {
            let row = state.with_store(|s| s.torrent_job(&job.info_hash));
            let Ok(Ok(Some(row))) = row else { return None };
            if row.id != job.id {
                return None;
            }
            Counter {
                torrent: Arc::downgrade(h),
                job: row.id,
                base: row.uploaded,
                live: Weak::new(),
                seen: 0,
                seed: Duration::from_secs(row.seed_secs),
            }
        }
    };
    let c = counters.entry(job.info_hash.clone()).or_insert(c);
    c.seed += seeding;
    Some((c.uploaded(now), c.seed))
}

async fn monitor(
    state: AppState,
    session: Arc<Session>,
    limits: Arc<Mutex<Limits>>,
    base: PathBuf,
) {
    let mut counters: HashMap<String, Counter<_, _>> = HashMap::new();
    let mut last = Instant::now();
    let mut tick: u64 = 0;
    loop {
        tokio::time::sleep(TICK).await;
        let now = Instant::now();
        let dt = now - last;
        last = now;
        tick += 1;
        let limits = *lock(&limits);
        let Ok(Ok(jobs)) = state.with_store(|s| s.torrent_jobs()) else {
            continue;
        };
        counters.retain(|hash, _| jobs.iter().any(|j| j.info_hash == *hash));
        for job in jobs.iter().filter(|j| j.state == "active") {
            let Ok(id) = Id20::from_str(&job.info_hash) else {
                continue;
            };
            let Some(h) = session.get(TorrentIdOrHash::Hash(id)) else {
                continue;
            };
            let st = h.stats();
            let live = h.live();
            let now = live.as_ref().map(|l| (l, l.get_uploaded_bytes()));
            let seeding = if st.finished && matches!(st.state, TorrentStatsState::Live) {
                dt
            } else {
                Duration::ZERO
            };
            // Every write below goes to this job by its number, never to one added after it.
            let Some((uploaded, seed)) = measure(&mut counters, &state, job, &h, now, seeding)
            else {
                continue;
            };
            if st.finished && job.completed_at.is_none() {
                let _ = state.with_store(|s| s.torrent_completed(job.id, st.total_bytes));
            }
            let ratio = uploaded as f64 / st.total_bytes.max(1) as f64;
            let reason = if !st.finished {
                None
            } else if ratio >= limits.ratio {
                Some(format!("ratio {ratio:.2} reached"))
            } else if seed >= limits.seed {
                Some(format!("seed time {} min reached", seed.as_secs() / 60))
            } else {
                None
            };
            if let Some(reason) = reason {
                if let Err(e) = session.pause(&h).await {
                    let _ = symaira_core_log::default_logger()
                        .warn(format!("torrent {}: pause failed: {e:#}", job.name));
                }
                let seed = seed.as_secs();
                let _ = state.with_store(|s| s.torrent_seeded(job.id, uploaded, seed, &reason));
                let _ = symaira_core_log::default_logger()
                    .info(format!("torrent {}: seeding ended, {reason}", job.name));
                counters.remove(&job.info_hash);
            } else if tick.is_multiple_of(10) {
                let seed = seed.as_secs();
                let _ = state.with_store(|s| s.torrent_progress(job.id, uploaded, seed));
            }
        }
        if tick.is_multiple_of(5) {
            cleanup(&state, &session, &base).await;
        }
    }
}

/// Seeded torrents whose import is done (or that no download waits for) leave with their
/// folder. The library file is a copy and stays.
///
/// It holds the hand-over: a new download of the same torrent takes the job over as it is and
/// writes its own row only afterwards. While one is under way, the next round cleans up.
async fn cleanup(state: &AppState, session: &Arc<Session>, base: &Path) {
    let (locked, lock_held) = tokio::sync::oneshot::channel();
    // Dropped at the end, or with the whole task when the engine stops.
    let (_release, released) = std::sync::mpsc::channel::<()>();
    let handover = state.handover.clone();
    // A thread of its own keeps the lock, which cannot be held across an await.
    tokio::task::spawn_blocking(move || {
        if let Ok(_guard) = handover.try_lock() {
            let _ = locked.send(());
            let _ = released.recv();
        }
    });
    if lock_held.await.is_err() {
        return;
    }
    let Ok(Ok(done)) = state.with_store(|s| s.seeded_torrents_done()) else {
        return;
    };
    for done in &done {
        leave(state, session, base, done).await;
    }
}

/// Takes one seeded job away with its torrent and folder, unless it was removed meanwhile: the
/// same torrent added again has the same hash and may have the same folder.
async fn leave(state: &AppState, session: &Arc<Session>, base: &Path, job: &SeededJob) {
    let there = || {
        let row = state.with_store(|s| s.torrent_job(&job.info_hash));
        matches!(row, Ok(Ok(Some(row))) if row.id == job.id)
    };
    if !there() {
        return;
    }
    if let Ok(id) = Id20::from_str(&job.info_hash) {
        let _ = session.delete(TorrentIdOrHash::Hash(id), false).await;
    }
    if !there() {
        return;
    }
    match remove_own_dir(state, base, &job.dir) {
        Ok(()) => {
            let _ = state.with_store(|s| s.forget_torrent_job(job.id));
        }
        Err(e) => {
            let _ = symaira_core_log::default_logger().warn(format!("torrent cleanup: {e}"));
        }
    }
}

// Store -------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TorrentJob {
    /// The job's number, drawn at random: the same torrent removed and added again is another
    /// job, and SQLite's own numbering would hand the old one on.
    pub id: i64,
    pub info_hash: String,
    pub name: String,
    pub dir: String,
    pub source: Vec<u8>,
    pub magnet: bool,
    pub state: String,
    pub uploaded: u64,
    pub seed_secs: u64,
    pub size: Option<u64>,
    pub stop_reason: Option<String>,
    pub completed_at: Option<i64>,
}

const JOB_COLUMNS: &str = "info_hash, name, dir, source, magnet, state, uploaded, seed_secs, size,
    stop_reason, completed_at, id";

/// A seeded job that no download waits for any more.
struct SeededJob {
    id: i64,
    info_hash: String,
    dir: String,
}

fn job_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TorrentJob> {
    let count = |i: usize| -> rusqlite::Result<u64> { Ok(r.get::<_, i64>(i)?.max(0) as u64) };
    Ok(TorrentJob {
        info_hash: r.get(0)?,
        name: r.get(1)?,
        dir: r.get(2)?,
        source: r.get(3)?,
        magnet: r.get(4)?,
        state: r.get(5)?,
        uploaded: count(6)?,
        seed_secs: count(7)?,
        size: r.get::<_, Option<i64>>(8)?.map(|s| s.max(0) as u64),
        stop_reason: r.get(9)?,
        completed_at: r.get(10)?,
        id: r.get(11)?,
    })
}

fn sql_count(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl Store {
    /// `false` when the torrent is already known.
    fn add_torrent_job(
        &self,
        hash: &str,
        name: &str,
        dir: &str,
        source: &[u8],
        magnet: bool,
    ) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "INSERT OR IGNORE INTO torrent_job
                 (id, info_hash, name, dir, source, magnet, state, created_at)
             VALUES (random(), ?1, ?2, ?3, ?4, ?5, 'active', ?6)",
            params![hash, name, dir, source, magnet, auth::now()],
        )? == 1)
    }

    /// Keeps the torrent file of a magnet link, so the next start needs no peers for it.
    fn torrent_metadata(&self, hash: &str, torrent: &[u8]) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE torrent_job SET source = ?2, magnet = 0 WHERE info_hash = ?1",
            params![hash, torrent],
        )?;
        Ok(())
    }

    pub fn torrent_jobs(&self) -> Result<Vec<TorrentJob>, StoreError> {
        let mut st = self.conn().prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM torrent_job ORDER BY created_at, info_hash"
        ))?;
        let rows = st.query_map([], job_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn torrent_job(&self, hash: &str) -> Result<Option<TorrentJob>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {JOB_COLUMNS} FROM torrent_job WHERE info_hash = ?1"),
                [hash],
                job_from_row,
            )
            .optional()?)
    }

    fn torrent_progress(&self, job: i64, uploaded: u64, seed: u64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE torrent_job SET uploaded = ?2, seed_secs = ?3 WHERE id = ?1",
            params![job, sql_count(uploaded), sql_count(seed)],
        )?;
        Ok(())
    }

    fn torrent_completed(&self, job: i64, size: u64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE torrent_job SET size = ?2, completed_at = ?3
             WHERE id = ?1 AND completed_at IS NULL",
            params![job, sql_count(size), auth::now()],
        )?;
        Ok(())
    }

    fn torrent_seeded(
        &self,
        job: i64,
        uploaded: u64,
        seed: u64,
        reason: &str,
    ) -> Result<(), StoreError> {
        let hash: Option<String> = self
            .conn()
            .query_row(
                "UPDATE torrent_job SET state = 'seeded', uploaded = ?2, seed_secs = ?3,
                 stop_reason = ?4, seeded_at = ?5 WHERE id = ?1 RETURNING info_hash",
                params![
                    job,
                    sql_count(uploaded),
                    sql_count(seed),
                    reason,
                    auth::now()
                ],
                |r| r.get(0),
            )
            .optional()?;
        let Some(hash) = hash else { return Ok(()) };
        // The queue stops polling after the import; it learns the end of seeding here.
        self.conn().execute(
            "UPDATE download SET seeding = 0, updated_at = ?2
             WHERE protocol = 'torrent' AND lower(client_ref) = ?1",
            params![hash, auth::now()],
        )?;
        Ok(())
    }

    fn delete_torrent_job(&self, hash: &str) -> Result<(), StoreError> {
        self.conn()
            .execute("DELETE FROM torrent_job WHERE info_hash = ?1", [hash])?;
        Ok(())
    }

    fn forget_torrent_job(&self, job: i64) -> Result<(), StoreError> {
        self.conn()
            .execute("DELETE FROM torrent_job WHERE id = ?1", [job])?;
        Ok(())
    }

    /// Seeded torrents no download is still waiting for (queued, downloading, import pending).
    fn seeded_torrents_done(&self) -> Result<Vec<SeededJob>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT t.id, t.info_hash, t.dir FROM torrent_job t
             WHERE t.state = 'seeded' AND NOT EXISTS (
                 SELECT 1 FROM download d WHERE d.protocol = 'torrent'
                 AND lower(d.client_ref) = t.info_hash
                 AND d.state IN ('queued', 'downloading', 'completed'))",
        )?;
        let rows = st.query_map([], |r| {
            Ok(SeededJob {
                id: r.get(0)?,
                info_hash: r.get(1)?,
                dir: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use sha1::{Digest, Sha1};

    use super::*;

    const PIECE: usize = 16 * 1024;

    fn data(len: usize) -> Vec<u8> {
        let mut x: u32 = 0x1234_5678;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 24) as u8
            })
            .collect()
    }

    fn bstr(s: &[u8]) -> Vec<u8> {
        [format!("{}:", s.len()).as_bytes(), s].concat()
    }

    /// A single-file torrent announcing to `tracker`, as tests/contract/make_fixtures.py builds.
    fn torrent_file(name: &str, content: &[u8], tracker: &str) -> Vec<u8> {
        let pieces: Vec<u8> = content
            .chunks(PIECE)
            .flat_map(|c| Sha1::digest(c).to_vec())
            .collect();
        let info = [
            b"d6:lengthi".as_slice(),
            content.len().to_string().as_bytes(),
            b"e4:name",
            &bstr(name.as_bytes()),
            b"12:piece lengthi",
            PIECE.to_string().as_bytes(),
            b"e6:pieces",
            &bstr(&pieces),
            b"e",
        ]
        .concat();
        [
            b"d8:announce".as_slice(),
            &bstr(tracker.as_bytes()),
            b"4:info",
            &info,
            b"e",
        ]
        .concat()
    }

    type Peers = Arc<Mutex<Vec<SocketAddr>>>;

    /// An HTTP tracker that answers every announce with the peers of that moment.
    fn tracker(peers: Peers) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let compact: Vec<u8> = lock(&peers)
                    .iter()
                    .flat_map(|p| match p {
                        SocketAddr::V4(a) => {
                            [a.ip().octets().to_vec(), a.port().to_be_bytes().to_vec()].concat()
                        }
                        SocketAddr::V6(_) => Vec::new(),
                    })
                    .collect();
                let body = [b"d8:intervali5e5:peers".as_slice(), &bstr(&compact), b"e"].concat();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&[head.as_bytes(), &body].concat());
            }
        });
        format!("http://127.0.0.1:{port}/announce")
    }

    fn quiet_session(
        rt: &tokio::runtime::Runtime,
        dir: &Path,
        upload_bps: Option<u32>,
    ) -> Arc<Session> {
        let dir = dir.to_path_buf();
        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ipv4_only: true,
            listen: Some(ListenerOptions {
                mode: ListenerMode::TcpOnly,
                listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                enable_upnp_port_forwarding: false,
                ipv4_only: true,
                ..Default::default()
            }),
            ratelimits: LimitsConfig {
                upload_bps: upload_bps.and_then(NonZeroU32::new),
                download_bps: None,
            },
            ..Default::default()
        };
        block_on(rt, async move { Session::new_with_opts(dir, opts).await }).unwrap()
    }

    fn add_to(
        rt: &tokio::runtime::Runtime,
        s: &Arc<Session>,
        torrent: &[u8],
        dir: &Path,
        peers: Vec<SocketAddr>,
    ) -> Arc<librqbit::ManagedTorrent> {
        let (s, torrent, dir) = (
            s.clone(),
            torrent.to_vec(),
            dir.to_string_lossy().into_owned(),
        );
        block_on(rt, async move {
            s.add_torrent(
                AddTorrent::from_bytes(torrent),
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(dir),
                    initial_peers: Some(peers),
                    ..Default::default()
                }),
            )
            .await
            .unwrap()
            .into_handle()
            .unwrap()
        })
    }

    /// A seeding session with `content` as `name`, and a tracker that points to it.
    struct Swarm {
        rt: tokio::runtime::Runtime,
        seeder: Arc<Session>,
        seeded: Arc<librqbit::ManagedTorrent>,
        torrent: Vec<u8>,
        /// Whom the tracker names.
        peers: Peers,
        magnet: String,
        _dir: tempfile::TempDir,
    }

    impl Drop for Swarm {
        fn drop(&mut self) {
            let rt = std::mem::replace(
                &mut self.rt,
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap(),
            );
            rt.shutdown_background();
        }
    }

    fn swarm(name: &str, content: &[u8], upload_bps: Option<u32>) -> Swarm {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), content).unwrap();
        let seeder = quiet_session(&rt, dir.path(), upload_bps);
        let addr = seeder.listen_addr().unwrap();
        let peers: Peers = Arc::new(Mutex::new(vec![addr]));
        let announce = tracker(peers.clone());
        let torrent = torrent_file(name, content, &announce);
        let hash = crate::downloads::info_hash(&torrent).unwrap();
        let seeded = add_to(&rt, &seeder, &torrent, dir.path(), vec![]);
        wait("seeder ready", Duration::from_secs(30), || {
            seeded.stats().finished.then_some(())
        });
        Swarm {
            rt,
            seeder,
            seeded,
            torrent,
            peers,
            magnet: format!("magnet:?xt=urn:btih:{hash}&dn={name}&tr={announce}"),
            _dir: dir,
        }
    }

    fn wait<T>(what: &str, limit: Duration, mut f: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(start.elapsed() < limit, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn client(dir: &Path, ratio: f64) -> Client {
        Client {
            id: 1,
            name: "Eingebaut".into(),
            kind: ClientKind::Torrent,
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
                listen_port: Some(0),
                dht: Some(false),
                ratio_limit: Some(ratio),
                ..ClientOptions::default()
            },
        }
    }

    fn status_of(state: &AppState, c: &Client, hash: &str) -> Option<ItemStatus> {
        crate::downloads::client_status(state, c, "", &[hash.to_owned()])
            .unwrap()
            .remove(hash)
    }

    fn job(state: &AppState, hash: &str) -> Option<TorrentJob> {
        state.with_store(|s| s.torrent_job(hash)).unwrap().unwrap()
    }

    /// Phase 5: download over the own tracker and seeder bit-equal; seeding ends at ratio 1.0
    /// (a second peer takes every byte from the engine); the files stay while the import is
    /// pending and go with the torrent afterwards, the library copy stays untouched.
    #[test]
    fn downloads_bit_equal_seeds_to_the_ratio_and_cleans_up_after_import() {
        let content = data(3 * 1024 * 1024 + 123);
        let sw = swarm("Film.mkv", &content, None);
        let data_dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path(), 1.0);

        let hash = crate::downloads::client_add(
            &state,
            &c,
            "",
            "Film.2026.German.1080p.WEB.h264-SYMTEST",
            &Payload::Torrent(sw.torrent.clone()),
        )
        .unwrap();
        assert_eq!(Some(hash.clone()), crate::downloads::info_hash(&sw.torrent));
        let st = wait("completed", Duration::from_secs(60), || {
            status_of(&state, &c, &hash).filter(|s| s.state == ItemState::Completed)
        });
        assert!(st.seeding, "{st:?}");
        let dir = PathBuf::from(st.path.unwrap());
        assert_eq!(
            dir,
            downloads
                .path()
                .join("Film.2026.German.1080p.WEB.h264-SYMTEST")
        );
        assert!(
            std::fs::read(dir.join("Film.mkv")).unwrap() == content,
            "bit-equal"
        );

        // The import is pending: a completed download row holds the files.
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO download (client_ref, name, protocol, state, created_at, updated_at)
                     VALUES (?1, 'Film', 'torrent', 'completed', 0, 0)",
                    [&hash],
                )
            })
            .unwrap()
            .unwrap();
        let library = tempfile::tempdir().unwrap();
        let copy = library.path().join("Film (2026).mkv");
        std::fs::copy(dir.join("Film.mkv"), &copy).unwrap();

        // The original seeder leaves; a leecher gets every byte from the engine.
        let seeder = sw.seeder.clone();
        let seeded = sw.seeded.clone();
        block_on(&sw.rt, async move { seeder.pause(&seeded).await }).unwrap();
        let leech_dir = tempfile::tempdir().unwrap();
        let leecher = quiet_session(&sw.rt, leech_dir.path(), None);
        let engine_addr = SocketAddr::from(([127, 0, 0, 1], listen_port(&state).unwrap()));
        let leeching = add_to(
            &sw.rt,
            &leecher,
            &sw.torrent,
            leech_dir.path(),
            vec![engine_addr],
        );
        wait("leecher finished", Duration::from_secs(60), || {
            leeching.stats().finished.then_some(())
        });
        let seeded_job = wait("seeded at ratio", Duration::from_secs(30), || {
            job(&state, &hash).filter(|j| j.state == "seeded")
        });
        assert!(
            seeded_job
                .stop_reason
                .as_deref()
                .unwrap()
                .starts_with("ratio"),
            "{seeded_job:?}"
        );
        assert!(seeded_job.uploaded >= content.len() as u64);
        let st = status_of(&state, &c, &hash).unwrap();
        assert_eq!(st.state, ItemState::Completed);
        assert!(!st.seeding, "seeding ended");
        let queue_seeding: bool = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT seeding FROM download", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert!(!queue_seeding, "the queue row learns the end of seeding");
        std::thread::sleep(Duration::from_secs(6));
        assert!(
            dir.join("Film.mkv").exists(),
            "files stay while the import is pending"
        );

        state
            .with_store(|s| {
                s.conn()
                    .execute("UPDATE download SET state = 'imported'", [])
            })
            .unwrap()
            .unwrap();
        wait("folder removed", Duration::from_secs(15), || {
            (!dir.exists()).then_some(())
        });
        assert!(job(&state, &hash).is_none());
        assert!(
            std::fs::read(&copy).unwrap() == content,
            "library copy untouched"
        );
        shutdown(&state);
    }

    /// Phase 5: a restart in the middle continues from what is on disk (the seeder sends little
    /// more than the file once), the upload total survives, and the seed time ends seeding.
    #[test]
    fn resumes_after_restart_and_ends_at_the_seed_time() {
        let content = data(4 * 1024 * 1024);
        // About 4 s for the whole file at 1 MiB/s.
        let sw = swarm("Serie.mkv", &content, Some(1024 * 1024));
        let data_dir = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path(), 50.0);
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let hash = crate::downloads::client_add(
            &state,
            &c,
            "",
            "Serie",
            &Payload::Torrent(sw.torrent.clone()),
        )
        .unwrap();
        wait("progress over 30 %", Duration::from_secs(30), || {
            status_of(&state, &c, &hash).filter(|s| s.progress > 0.3)
        });
        shutdown(&state);
        drop(state);
        let partial = sw.seeded.stats().uploaded_bytes;
        assert!(
            partial < content.len() as u64,
            "stopped in the middle: {partial}"
        );

        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let st = wait("completed after restart", Duration::from_secs(60), || {
            status_of(&state, &c, &hash).filter(|s| s.state == ItemState::Completed)
        });
        assert!(
            std::fs::read(Path::new(&st.path.unwrap()).join("Serie.mkv")).unwrap() == content,
            "bit-equal after the restart"
        );
        let sent = sw.seeded.stats().uploaded_bytes;
        assert!(
            sent < content.len() as u64 * 13 / 10,
            "only the rest was fetched: {sent} bytes sent for {}",
            content.len()
        );

        // The import is pending, so the files stay after seeding ends and the row can be read.
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO download (client_ref, name, protocol, state, created_at, updated_at)
                     VALUES (?1, 'Serie', 'torrent', 'completed', 0, 0)",
                    [&hash],
                )
            })
            .unwrap()
            .unwrap();
        // Seed time (minutes in the API) shortened for the test.
        *lock(&lock(state.torrent_engine()).as_ref().unwrap().limits) = Limits {
            ratio: 50.0,
            seed: Duration::from_secs(2),
        };
        let seeded = wait("seeded at seed time", Duration::from_secs(20), || {
            job(&state, &hash).filter(|j| j.state == "seeded")
        });
        assert!(
            seeded
                .stop_reason
                .as_deref()
                .unwrap()
                .starts_with("seed time"),
            "{seeded:?}"
        );
        assert!(seeded.seed_secs >= 2);
        // Removing with files (failed import, cancel) takes the torrent's own folder.
        let dir = PathBuf::from(&seeded.dir);
        assert!(dir.join("Serie.mkv").exists());
        crate::downloads::client_remove(&state, &c, "", &hash, true).unwrap();
        assert!(!dir.exists() && downloads.path().exists());
        assert!(job(&state, &hash).is_none());
        shutdown(&state);
    }

    /// #73: a half finished magnet whose peers do not answer after a restart waits with its files,
    /// leaves the engine to others meanwhile and goes on once a peer is there.
    #[test]
    fn a_magnet_without_peers_after_a_restart_waits_and_goes_on() {
        let content = data(4 * 1024 * 1024);
        let sw = swarm("Film.mkv", &content, Some(1024 * 1024));
        let data_dir = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path(), 50.0);
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let add = |name: &str, payload: &Payload| {
            crate::downloads::client_add(&state, &c, "", name, payload).unwrap()
        };
        let hash = add("Film", &Payload::Magnet(sw.magnet.clone()));
        wait("progress over 30 %", Duration::from_secs(30), || {
            status_of(&state, &c, &hash).filter(|s| s.progress > 0.3)
        });
        let known = job(&state, &hash).unwrap();
        assert!(
            !known.magnet,
            "the metadata is kept, a restart needs no peers"
        );
        assert_eq!(
            crate::downloads::info_hash(&known.source),
            Some(hash.clone())
        );
        shutdown(&state);

        // A row from before the metadata was kept, and nobody answers.
        state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE torrent_job SET source = ?1, magnet = 1",
                    [sw.magnet.as_bytes()],
                )
            })
            .unwrap()
            .unwrap();
        let there = std::mem::take(&mut *lock(&sw.peers));
        let started = Instant::now();
        let st = status_of(&state, &c, &hash).unwrap();
        assert_eq!(st.state, ItemState::Queued, "{st:?}");
        // Somebody else's download goes through meanwhile.
        let other_content = data(300 * 1024);
        let other = swarm("Andere.mkv", &other_content, None);
        let second = add("Andere", &Payload::Torrent(other.torrent.clone()));
        wait("the other one completed", Duration::from_secs(30), || {
            status_of(&state, &c, &second).filter(|s| s.state == ItemState::Completed)
        });
        assert!(
            started.elapsed() < Duration::from_secs(45),
            "the engine was locked for {:?}",
            started.elapsed()
        );
        // Asked for again, paused and resumed while it waits.
        assert_eq!(add("Film", &Payload::Magnet(sw.magnet.clone())), hash);
        set_paused(&state, &c, &hash, true).unwrap();
        set_paused(&state, &c, &hash, false).unwrap();
        let st = status_of(&state, &c, &hash).unwrap();
        assert_eq!(st.state, ItemState::Queued, "{st:?}");
        assert!(Path::new(&known.dir).join("Film.mkv").exists());

        *lock(&sw.peers) = there;
        wait("completed", Duration::from_secs(90), || {
            status_of(&state, &c, &hash).filter(|s| s.state == ItemState::Completed)
        });
        assert!(
            std::fs::read(Path::new(&known.dir).join("Film.mkv")).unwrap() == content,
            "bit-equal"
        );
        assert!(!job(&state, &hash).unwrap().magnet);
        shutdown(&state);
    }

    /// #73: a torrent that is removed while it waits leaves no attempt behind that could touch the
    /// same one when it is added again.
    #[test]
    fn removing_a_waiting_torrent_ends_its_attempts() {
        let content = data(300 * 1024);
        let sw = swarm("Film.mkv", &content, None);
        let there = std::mem::take(&mut *lock(&sw.peers));
        let data_dir = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path(), 50.0);
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let hash = crate::downloads::info_hash(&sw.torrent).unwrap();
        let old = downloads.path().join("Alt");
        std::fs::create_dir(&old).unwrap();
        state
            .with_store(|s| {
                let dir = old.to_string_lossy();
                s.add_torrent_job(&hash, "Film", &dir, sw.magnet.as_bytes(), true)
            })
            .unwrap()
            .unwrap();
        let st = status_of(&state, &c, &hash).unwrap();
        assert_eq!(st.state, ItemState::Queued, "{st:?}");
        let e = engine(&state, &c).unwrap();
        let attempts = lock(&e.waiting)[&hash].task.abort_handle();
        assert!(!attempts.is_finished());

        // A removal that cannot delete the row says so and leaves everything as it is.
        let sql = |statement: &str| {
            let done = state.with_store(|s| s.conn().execute_batch(statement));
            done.unwrap().unwrap();
        };
        sql(
            "CREATE TRIGGER kept BEFORE DELETE ON torrent_job BEGIN SELECT RAISE(ABORT, 'kept'); END;",
        );
        assert!(remove(&state, &c, &hash, true).is_err());
        assert!(old.exists() && !attempts.is_finished());
        assert!(lock(&e.waiting).contains_key(&hash));
        sql("DROP TRIGGER kept;");

        remove(&state, &c, &hash, true).unwrap();
        assert!(attempts.is_finished(), "nothing of the old one goes on");
        assert!(!old.exists());
        // Somebody who read the row before cannot bring it back either.
        e.bring_back(&state, &hash, false);
        assert!(lock(&e.waiting).is_empty());

        *lock(&sw.peers) = there;
        let torrent = Payload::Torrent(sw.torrent.clone());
        let again = crate::downloads::client_add(&state, &c, "", "Film", &torrent).unwrap();
        assert_eq!(again, hash);
        wait("completed", Duration::from_secs(30), || {
            status_of(&state, &c, &hash).filter(|s| s.state == ItemState::Completed)
        });
        let dir = job(&state, &hash).unwrap().dir;
        assert!(std::fs::read(Path::new(&dir).join("Film.mkv")).unwrap() == content);
        shutdown(&state);
    }

    /// #73: a pause and its end between two looks, after which more went out than before.
    #[test]
    fn a_pause_nobody_saw_is_counted_as_well() {
        let mut c = Counter {
            torrent: Weak::<()>::new(),
            job: 1,
            base: 100,
            live: Weak::new(),
            seen: 0,
            seed: Duration::ZERO,
        };
        let (first, second) = (Arc::new(()), Arc::new(()));
        assert_eq!(c.uploaded(Some((&first, 10))), 110);
        assert_eq!(c.uploaded(Some((&first, 30))), 130);
        assert_eq!(c.uploaded(Some((&second, 40))), 170, "not 140");
        assert_eq!(c.uploaded(None), 170, "a pause changes nothing");
        assert_eq!(c.uploaded(Some((&second, 45))), 175);
    }

    /// Somebody downloads the whole torrent from the engine and leaves.
    fn take_all(state: &AppState, sw: &Swarm) {
        let dir = tempfile::tempdir().unwrap();
        let leecher = quiet_session(&sw.rt, dir.path(), None);
        let engine = SocketAddr::from(([127, 0, 0, 1], listen_port(state).unwrap()));
        let t = add_to(&sw.rt, &leecher, &sw.torrent, dir.path(), vec![engine]);
        wait("leecher finished", Duration::from_secs(60), || {
            t.stats().finished.then_some(())
        });
        block_on(&sw.rt, async move { leecher.stop().await });
    }

    /// #73: removed and added again before the monitor looks: the new one starts at 0.
    #[test]
    fn a_torrent_added_again_does_not_inherit_the_upload() {
        let content = data(1024 * 1024);
        let sw = swarm("Film.mkv", &content, None);
        let data_dir = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path(), 1.5);
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let torrent = Payload::Torrent(sw.torrent.clone());
        for round in ["first", "again"] {
            let hash = crate::downloads::client_add(&state, &c, "", "Film", &torrent).unwrap();
            wait("completed", Duration::from_secs(30), || {
                status_of(&state, &c, &hash).filter(|s| s.state == ItemState::Completed)
            });
            let (seeder, seeded) = (sw.seeder.clone(), sw.seeded.clone());
            block_on(&sw.rt, async move { seeder.pause(&seeded).await }).unwrap();
            take_all(&state, &sw);
            let (seeder, seeded) = (sw.seeder.clone(), sw.seeded.clone());
            block_on(&sw.rt, async move { seeder.unpause(&seeded).await }).unwrap();
            // The monitor looks once a second.
            std::thread::sleep(Duration::from_millis(2500));
            let state_now = job(&state, &hash).unwrap().state;
            assert_eq!(state_now, "active", "{round}: ratio 1.0 of 1.5");
            if round == "first" {
                remove(&state, &c, &hash, true).unwrap();
            }
        }
        shutdown(&state);
    }

    /// The torrent's job removed and added again, the way somebody does it between two steps of
    /// the monitor: same hash, same folder.
    fn add_again(state: &AppState, hash: &str, dir: &Path) {
        state
            .with_store(|s| {
                s.delete_torrent_job(hash)?;
                let dir = dir.to_string_lossy();
                s.add_torrent_job(hash, "Film", &dir, b"torrent", false)
                    .map(|_| ())
            })
            .unwrap()
            .unwrap();
    }

    /// #89: what the monitor writes after it looked reaches only the job it looked at, also when
    /// the row added meanwhile would get the old row's place.
    #[test]
    fn a_late_write_of_the_monitor_does_not_reach_the_job_added_again() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let hash = "ab".repeat(20);
        let dir = data_dir.path().join("Film");
        add_again(&state, &hash, &dir);
        let looked = job(&state, &hash).unwrap();
        add_again(&state, &hash, &dir);
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO download (client_ref, name, protocol, state, seeding,
                         created_at, updated_at)
                     VALUES (?1, 'Film', 'torrent', 'completed', 1, 0, 0)",
                    [&hash],
                )
            })
            .unwrap()
            .unwrap();
        let write = |job: i64| {
            state
                .with_store(|s| {
                    s.torrent_completed(job, 500)?;
                    s.torrent_progress(job, 700, 80)?;
                    s.torrent_seeded(job, 900, 100, "ratio 1.00 reached")
                })
                .unwrap()
                .unwrap();
        };
        let seeding = || -> bool {
            state
                .with_store(|s| {
                    s.conn()
                        .query_row("SELECT seeding FROM download", [], |r| r.get(0))
                })
                .unwrap()
                .unwrap()
        };
        write(looked.id);
        let new = job(&state, &hash).unwrap();
        assert_eq!(
            (new.uploaded, new.seed_secs, new.size, new.completed_at),
            (0, 0, None, None),
            "{new:?}"
        );
        assert_eq!(new.state, "active");
        assert!(seeding(), "the queue row of the new one still seeds");

        write(new.id);
        let new = job(&state, &hash).unwrap();
        assert_eq!(
            (new.uploaded, new.seed_secs, new.size),
            (900, 100, Some(500))
        );
        assert_eq!(new.state, "seeded");
        assert!(!seeding());
    }

    /// #89: removed and added again after the monitor took the torrent from the session, before
    /// it read what was counted so far: the old torrent is not counted for the new job.
    #[test]
    fn a_job_added_again_is_not_measured_with_the_old_torrent() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let hash = "cd".repeat(20);
        let dir = data_dir.path().join("Film");
        add_again(&state, &hash, &dir);
        let listed = job(&state, &hash).unwrap();
        let (torrent, live) = (Arc::new(()), Arc::new(()));
        add_again(&state, &hash, &dir);
        let mut counters: HashMap<String, Counter<(), ()>> = HashMap::new();
        let now = Some((&live, 4096));
        let second = Duration::from_secs(1);
        assert_eq!(
            measure(&mut counters, &state, &listed, &torrent, now, second),
            None
        );
        // The next cycle reads the new job and counts for it.
        let listed = job(&state, &hash).unwrap();
        assert_eq!(
            measure(&mut counters, &state, &listed, &torrent, now, second),
            Some((4096, second))
        );
        // A counter that is kept belongs to its job, also when the torrent object is the same.
        add_again(&state, &hash, &dir);
        let listed = job(&state, &hash).unwrap();
        assert_eq!(
            measure(&mut counters, &state, &listed, &torrent, None, second),
            Some((0, second))
        );
    }

    /// #89: the clean-up of a seeded job leaves the same torrent added again and its folder.
    #[test]
    fn cleaning_up_leaves_the_job_added_again() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let downloads = tempfile::tempdir().unwrap();
        let hash = "ef".repeat(20);
        let dir = downloads.path().join("Film");
        std::fs::create_dir(&dir).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let session = quiet_session(&rt, data_dir.path(), None);
        let seeded = || {
            state
                .with_store(|s| {
                    let job = s.torrent_job(&hash)?.unwrap();
                    s.torrent_seeded(job.id, 1, 1, "ratio 1.00 reached")?;
                    s.seeded_torrents_done()
                })
                .unwrap()
                .unwrap()
                .remove(0)
        };
        let clean_up = |done: SeededJob| {
            let (state, session, base) =
                (state.clone(), session.clone(), downloads.path().to_owned());
            block_on(
                &rt,
                async move { leave(&state, &session, &base, &done).await },
            );
        };
        add_again(&state, &hash, &dir);
        let done = seeded();
        add_again(&state, &hash, &dir);
        clean_up(done);
        assert!(job(&state, &hash).is_some(), "the new job stays");
        assert!(dir.exists(), "and its folder");

        clean_up(seeded());
        assert!(job(&state, &hash).is_none());
        assert!(!dir.exists());

        // The folder is one a library has, too: the torrent goes, its files stay.
        std::fs::create_dir(&dir).unwrap();
        add_again(&state, &hash, &dir);
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO library (id, name, kind, path, created_at)
                     VALUES (1, 'Filme', 'movie', ?1, 0)",
                    [downloads.path().display().to_string()],
                )
            })
            .unwrap()
            .unwrap();
        clean_up(seeded());
        assert!(job(&state, &hash).is_none() && dir.exists());

        // The same when somebody stops a download that took the seeded torrent over.
        add_again(&state, &hash, &dir);
        let c = client(downloads.path(), 1.0);
        remove(&state, &c, &hash, true).unwrap();
        assert!(job(&state, &hash).is_none() && dir.exists());
        rt.shutdown_background();
    }

    /// #89: a new download takes a seeded job over with its folder and writes its row afterwards.
    #[test]
    fn cleaning_up_waits_for_a_hand_over() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let downloads = tempfile::tempdir().unwrap();
        let hash = "ef".repeat(20);
        let dir = downloads.path().join("Film");
        std::fs::create_dir(&dir).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let session = quiet_session(&rt, data_dir.path(), None);
        let round = || {
            let (state, session, base) =
                (state.clone(), session.clone(), downloads.path().to_owned());
            block_on(&rt, async move { cleanup(&state, &session, &base).await });
        };
        // Its thread lets go of the lock a moment after the round.
        let free = || {
            wait("hand-over free", Duration::from_secs(5), || {
                state.handover.try_lock().ok().map(|_| ())
            });
        };
        let sql = |statement: &str| {
            let done = state.with_store(|s| s.conn().execute_batch(statement));
            done.unwrap().unwrap();
        };
        add_again(&state, &hash, &dir);
        sql("UPDATE torrent_job SET state = 'seeded'");

        let hand_over = state.handover.lock().unwrap();
        round();
        assert!(job(&state, &hash).is_some() && dir.exists(), "taken over");
        sql(&format!(
            "INSERT INTO download (id, client_ref, name, protocol, state, created_at, updated_at)
             VALUES (1, '{hash}', 'Film', 'torrent', 'queued', 0, 0)"
        ));
        drop(hand_over);
        round();
        assert!(job(&state, &hash).is_some() && dir.exists(), "in use");
        free();

        sql("UPDATE download SET state = 'imported'");
        round();
        assert!(job(&state, &hash).is_none() && !dir.exists());
        free();
        rt.shutdown_background();
    }

    /// #73: librqbit counts from 0 again after a pause; the ratio does not.
    #[test]
    fn the_ratio_counts_what_was_uploaded_before_a_pause() {
        let content = data(1024 * 1024);
        let sw = swarm("Film.mkv", &content, None);
        let data_dir = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let c = client(downloads.path(), 1.5);
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let torrent = Payload::Torrent(sw.torrent.clone());
        let hash = crate::downloads::client_add(&state, &c, "", "Film", &torrent).unwrap();
        wait("completed", Duration::from_secs(30), || {
            status_of(&state, &c, &hash).filter(|s| s.state == ItemState::Completed)
        });
        // A download row keeps the job readable after seeding ends.
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO download (client_ref, name, protocol, state, created_at, updated_at)
                     VALUES (?1, 'Film', 'torrent', 'completed', 0, 0)",
                    [&hash],
                )
            })
            .unwrap()
            .unwrap();
        // The original seeder leaves: everything comes from the engine.
        let (seeder, seeded) = (sw.seeder.clone(), sw.seeded.clone());
        block_on(&sw.rt, async move { seeder.pause(&seeded).await }).unwrap();
        take_all(&state, &sw);
        // The monitor looks once a second.
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(
            job(&state, &hash).unwrap().state,
            "active",
            "ratio 1.0 of 1.5"
        );
        set_paused(&state, &c, &hash, true).unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        set_paused(&state, &c, &hash, false).unwrap();
        take_all(&state, &sw);
        let seeded = wait("seeded at ratio", Duration::from_secs(20), || {
            job(&state, &hash).filter(|j| j.state == "seeded")
        });
        assert!(
            seeded.uploaded >= content.len() as u64 * 3 / 2,
            "{seeded:?}"
        );
        shutdown(&state);
    }

    /// Bound to a device that does not exist, the engine does not start (fails closed): no
    /// download is handed over and status reports the reason.
    #[test]
    fn missing_bind_device_fails_closed() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(data_dir.path()).unwrap());
        let downloads = tempfile::tempdir().unwrap();
        let mut c = client(downloads.path(), 1.0);
        c.options.bind_interface = Some("symnone0".into());
        let e = crate::downloads::client_test(&state, &c, "").unwrap_err();
        assert!(e.contains("cannot start") && e.contains("symnone0"), "{e}");
        let t = torrent_file("x.mkv", &data(1000), "http://127.0.0.1:9/announce");
        assert!(crate::downloads::client_add(&state, &c, "", "x", &Payload::Torrent(t)).is_err());
        assert!(
            state
                .with_store(|s| s.torrent_jobs())
                .unwrap()
                .unwrap()
                .is_empty()
        );
        assert!(crate::downloads::client_status(&state, &c, "", &["ab".repeat(20)]).is_err());
        assert!(listen_port(&state).is_none());
    }

    #[test]
    fn option_checks() {
        let mut o = ClientOptions {
            bind_interface: Some(" wg0 ".into()),
            ratio_limit: Some(2.0),
            seed_minutes: Some(60),
            ..ClientOptions::default()
        };
        validate_options(&mut o).unwrap();
        assert_eq!(o.bind_interface.as_deref(), Some("wg0"));
        for bad in [
            ClientOptions {
                listen_port: Some(0),
                ..ClientOptions::default()
            },
            ClientOptions {
                bind_interface: Some("eth0; rm".into()),
                ..ClientOptions::default()
            },
            ClientOptions {
                ratio_limit: Some(0.0),
                ..ClientOptions::default()
            },
            ClientOptions {
                ratio_limit: Some(f64::NAN),
                ..ClientOptions::default()
            },
            ClientOptions {
                seed_minutes: Some(0),
                ..ClientOptions::default()
            },
            ClientOptions {
                upload_limit_kib: Some(0),
                ..ClientOptions::default()
            },
        ] {
            let mut b = bad.clone();
            assert!(validate_options(&mut b).is_err(), "{bad:?}");
        }
        let l = Limits::of(&ClientOptions::default());
        assert_eq!(l.ratio, DEFAULT_RATIO);
        assert_eq!(
            l.seed,
            Duration::from_secs(u64::from(DEFAULT_SEED_MINUTES) * 60)
        );
    }
}
