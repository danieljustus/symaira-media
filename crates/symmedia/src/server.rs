//! HTTP server: router, shared state, handlers, graceful shutdown.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Extension, Json, Router, middleware};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::permissions::{Libraries, Template};
use symmedia_domain::totp;
use tokio::net::TcpListener;

use crate::access::{self, SESSION_COOKIE, SessionToken};
use crate::accounts::{AccountKind, Caller, SESSION_TTL_SECS};
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::metadata::{Http, UreqHttp};
use crate::playback::{self, Transcoding};
use crate::store::Store;
use crate::{admin, agents, catalog_api, commands, libraries_api, selfservice, web};

#[derive(Clone)]
pub struct AppState {
    // shortcut: one std Mutex around the single writer; move blocking work to spawn_blocking once queries get heavy (S4).
    store: Arc<Mutex<Store>>,
    ffprobe: Arc<PathBuf>,
    /// The RAR extraction helper (#51, D94).
    unrar: Arc<PathBuf>,
    metadata: Arc<dyn Http>,
    net: Arc<dyn crate::net::Net>,
    jobs: Arc<crate::jobs::Jobs>,
    // Serializes download handovers from the RSS, search and manual workers.
    pub(crate) handover: Arc<Mutex<()>>,
    transcoding: Arc<Transcoding>,
    /// Concurrent video encodes (host limit, S2).
    video_permits: Arc<tokio::sync::Semaphore>,
    /// Server-sent events for `GET /api/v1/events` (phase 9).
    events: tokio::sync::broadcast::Sender<serde_json::Value>,
    /// Built-in Usenet engine, started on first use (M2b).
    usenet: Arc<std::sync::OnceLock<Arc<crate::usenet_engine::Engine>>>,
    /// Built-in torrent engine, started on first use and rebuilt when its settings change.
    torrent: Arc<Mutex<Option<Arc<crate::torrent_engine::Engine>>>>,
    /// Films playing while they download (D99).
    streams: Arc<crate::usenet_stream::Hub>,
    /// Wrong pairing codes in the current window (M3).
    pairing_failures: Arc<crate::devices::CodeFailures>,
    /// Wrong codes typed on the `/link` page (M5), apart from pairing so neither locks the other.
    link_failures: Arc<crate::devices::CodeFailures>,
    /// Wrong watch-session join and guest codes (brute-force guard).
    watch_join_failures: Arc<crate::devices::CodeFailures>,
    /// Tries to leave a child profile, per account.
    unlock_attempts: Arc<crate::devices::UnlockAttempts>,
    /// Segments being cut or just cut, shared by concurrent and repeated requests (M3).
    pub(crate) rendered: Arc<playback::Rendered>,
    /// Media folder the setup fills with one subfolder per kind (D76); `None` skips that.
    media_root: Option<Arc<PathBuf>>,
    /// Data directory: where fetched cover art is kept. `None` (tests) turns the artwork jobs off.
    data_dir: Option<Arc<PathBuf>>,
    /// Titles whose facts are being fetched right now (`title_facts`).
    facts_flight: Arc<Mutex<std::collections::HashSet<i64>>>,
    /// Last answers of the outside sources, for the services page (D103).
    services: Arc<crate::services::Recorder>,
    /// Cached EAPI sessions and alternative domains per direct source (#56).
    eapi: Arc<crate::eapi::Runtime>,
    /// Refused calls in a row per indexer (#48); empty again after a restart.
    indexer_refusals: Arc<Mutex<std::collections::HashMap<i64, u32>>>,
    /// NZB files fetched last, so that none is asked for twice.
    pub(crate) taken: Arc<Mutex<crate::indexers::Taken>>,
    /// Who pressed "Watch Now" on which wish, as (wish, account): they may follow it.
    // ponytail: in memory, so after a restart they press once more. Upgrade: a table.
    pub(crate) followers: Arc<Mutex<std::collections::HashSet<(i64, i64)>>>,
    /// Titles somebody has just looked at.
    looked: Arc<Mutex<crate::wanted::Looked>>,
}

impl AppState {
    pub fn new(store: Store) -> Self {
        let services = Arc::new(crate::services::Recorder::default());
        Self {
            store: Arc::new(Mutex::new(store)),
            ffprobe: Arc::new(PathBuf::from("ffprobe")),
            unrar: Arc::new(crate::unrar::default_helper()),
            metadata: Arc::new(UreqHttp::default().recording(services.clone())),
            net: Arc::new(crate::net::UreqNet::default().recording(services.clone())),
            jobs: Arc::new(crate::jobs::Jobs::default()),
            handover: Arc::default(),
            transcoding: Arc::new(Transcoding::default()),
            video_permits: Arc::new(tokio::sync::Semaphore::new(1)),
            events: crate::status::channel(),
            usenet: Arc::default(),
            torrent: Arc::default(),
            streams: Arc::default(),
            pairing_failures: Arc::default(),
            link_failures: Arc::default(),
            watch_join_failures: Arc::default(),
            unlock_attempts: Arc::default(),
            rendered: Arc::default(),
            media_root: None,
            data_dir: None,
            facts_flight: Arc::default(),
            services,
            eapi: Arc::default(),
            indexer_refusals: Arc::default(),
            taken: Arc::default(),
            followers: Arc::default(),
            looked: Arc::default(),
        }
    }

    pub(crate) fn looked(&self) -> std::sync::MutexGuard<'_, crate::wanted::Looked> {
        self.looked.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn indexer_refusals(&self) -> &Mutex<std::collections::HashMap<i64, u32>> {
        &self.indexer_refusals
    }

    pub(crate) fn eapi(&self) -> &crate::eapi::Runtime {
        &self.eapi
    }

    pub(crate) fn services(&self) -> &crate::services::Recorder {
        &self.services
    }

    pub(crate) fn facts_flight(&self) -> &Mutex<std::collections::HashSet<i64>> {
        &self.facts_flight
    }

    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        self.data_dir = Some(Arc::new(dir));
        self
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref().map(PathBuf::as_path)
    }

    pub fn with_media_root(mut self, root: PathBuf) -> Self {
        self.media_root = Some(Arc::new(root));
        self
    }

    pub fn media_root(&self) -> Option<&Path> {
        self.media_root.as_deref().map(PathBuf::as_path)
    }

    pub(crate) fn usenet_engine(&self) -> &std::sync::OnceLock<Arc<crate::usenet_engine::Engine>> {
        &self.usenet
    }

    pub(crate) fn streams(&self) -> &crate::usenet_stream::Hub {
        &self.streams
    }

    pub(crate) fn torrent_engine(&self) -> &Mutex<Option<Arc<crate::torrent_engine::Engine>>> {
        &self.torrent
    }

    pub fn events(&self) -> &tokio::sync::broadcast::Sender<serde_json::Value> {
        &self.events
    }

    pub fn with_transcoding(mut self, transcoding: Transcoding) -> Self {
        self.video_permits = Arc::new(tokio::sync::Semaphore::new(transcoding.max_video.max(1)));
        self.transcoding = Arc::new(transcoding);
        self
    }

    pub fn transcoding(&self) -> &Transcoding {
        &self.transcoding
    }

    pub(crate) fn video_permits(&self) -> &tokio::sync::Semaphore {
        &self.video_permits
    }

    pub(crate) fn rendered(&self) -> &playback::Rendered {
        &self.rendered
    }

    pub fn with_metadata(mut self, http: Arc<dyn Http>) -> Self {
        self.metadata = http;
        self
    }

    pub fn metadata(&self) -> &dyn Http {
        self.metadata.as_ref()
    }

    pub fn with_net(mut self, net: Arc<dyn crate::net::Net>) -> Self {
        self.net = net;
        self
    }

    /// HTTP for adapters (indexers, download clients).
    pub fn net(&self) -> &dyn crate::net::Net {
        self.net.as_ref()
    }

    pub(crate) fn jobs(&self) -> &crate::jobs::Jobs {
        &self.jobs
    }

    pub fn with_ffprobe(mut self, path: PathBuf) -> Self {
        self.ffprobe = Arc::new(path);
        self
    }

    pub fn ffprobe(&self) -> &Path {
        &self.ffprobe
    }

    pub fn with_unrar(mut self, path: PathBuf) -> Self {
        self.unrar = Arc::new(path);
        self
    }

    pub fn unrar(&self) -> &Path {
        &self.unrar
    }

    pub(crate) fn pairing_failures(&self) -> &crate::devices::CodeFailures {
        &self.pairing_failures
    }

    pub(crate) fn link_failures(&self) -> &crate::devices::CodeFailures {
        &self.link_failures
    }

    pub(crate) fn watch_join_failures(&self) -> &crate::devices::CodeFailures {
        &self.watch_join_failures
    }

    pub(crate) fn unlock_attempts(&self) -> &crate::devices::UnlockAttempts {
        &self.unlock_attempts
    }

    pub(crate) fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> T) -> Result<T, ApiError> {
        let mut guard = self
            .store
            .lock()
            .map_err(|_| ApiError::internal("store mutex poisoned"))?;
        Ok(f(&mut guard))
    }

    /// A store call for background work, its errors as text.
    pub(crate) fn db<T>(
        &self,
        f: impl FnOnce(&Store) -> Result<T, crate::store::StoreError>,
    ) -> Result<T, String> {
        self.with_store(|s| f(s))
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())
    }
}

fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/discovery", get(crate::discovery::discovery))
        .route("/api/v1/setup/state", get(setup_state))
        .route("/api/v1/setup/owner", post(setup_owner))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/pair", post(crate::devices::pair))
        .route(
            "/api/v1/auth/device-requests",
            post(crate::device_login::create),
        )
        .route(
            "/api/v1/auth/device-requests/{key}",
            get(crate::device_login::poll),
        )
        .route(
            "/api/v1/auth/device-requests/approve",
            post(crate::device_login::approve),
        )
        .route(
            "/api/v1/auth/device-requests/deny",
            post(crate::device_login::deny),
        )
        .route(
            "/api/v1/me/pairing-codes",
            post(crate::devices::create_code),
        )
        .route("/api/v1/me/devices", get(crate::devices::list))
        .route(
            "/api/v1/me/devices/{key}",
            axum::routing::delete(crate::devices::delete),
        )
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/permission-templates", get(permission_templates))
        .route(
            "/api/v1/me",
            get(me)
                .patch(selfservice::update_me)
                .delete(admin::delete_me),
        )
        .route("/api/v1/me/totp/setup", post(selfservice::totp_setup))
        .route("/api/v1/me/totp/confirm", post(selfservice::totp_confirm))
        .route("/api/v1/me/totp/disable", post(selfservice::totp_disable))
        .route(
            "/api/v1/profiles",
            get(selfservice::list_profiles).post(selfservice::create_profile),
        )
        .route(
            "/api/v1/profiles/{key}",
            axum::routing::delete(selfservice::delete_profile).patch(selfservice::update_profile),
        )
        .route(
            "/api/v1/profiles/{key}/switch",
            post(selfservice::switch_profile),
        )
        .route(
            "/api/v1/settings",
            get(admin::get_settings).patch(admin::update_settings),
        )
        .route(
            "/api/v1/libraries",
            get(libraries_api::list_libraries).post(libraries_api::create_library),
        )
        .route(
            "/api/v1/libraries/media-folder",
            post(libraries_api::create_media_folder),
        )
        .route(
            "/api/v1/libraries/{key}",
            axum::routing::delete(libraries_api::delete_library),
        )
        .route(
            "/api/v1/libraries/{key}/scan",
            post(libraries_api::scan_library),
        )
        .route(
            "/api/v1/libraries/{key}/files",
            get(libraries_api::library_files),
        )
        .route(
            "/api/v1/files/unmatched",
            get(libraries_api::unmatched_files),
        )
        .route("/api/v1/fs/dirs", get(libraries_api::list_dirs))
        .route(
            "/api/v1/libraries/{key}/match",
            post(catalog_api::start_match),
        )
        .route(
            "/api/v1/files/{key}/match",
            post(catalog_api::confirm_match).delete(catalog_api::unmatch),
        )
        .route("/api/v1/playback", post(playback::start_playback))
        .route(
            "/api/v1/playback/{key}",
            axum::routing::delete(playback::end_playback),
        )
        .route(
            "/api/v1/progress",
            axum::routing::put(playback::save_progress),
        )
        .route("/api/v1/continue", get(playback::continue_watching))
        .route("/api/v1/continue/{key}", delete(playback::hide_continue))
        .route(
            "/api/v1/files/{key}/watched",
            put(playback::mark_watched).delete(playback::unmark_watched),
        )
        // Watching together across profiles of the same account (issue #77).
        .route("/api/v1/together", post(crate::together::start_together))
        .route(
            "/api/v1/together/{key}",
            axum::routing::delete(crate::together::end_together),
        )
        .route(
            "/api/v1/together/current",
            get(crate::together::current_together),
        )
        // Multi-device watch sessions (issue #78).
        .route(
            "/api/v1/watch-sessions",
            post(crate::watch_session::create_session),
        )
        .route(
            "/api/v1/watch-sessions/{key}/join",
            post(crate::watch_session::join_session),
        )
        .route(
            "/api/v1/watch-sessions/{key}",
            get(crate::watch_session::get_session)
                .put(crate::watch_session::update_session)
                .delete(crate::watch_session::leave_session),
        )
        // Guest QR join and guest foreign views (issue #79).
        .route(
            "/api/v1/watch-sessions/{key}/guests",
            post(crate::watch_session::join_guest),
        )
        .route(
            "/api/v1/watch-sessions/{key}/invite",
            get(crate::watch_session::guest_invite),
        )
        .route(
            "/api/v1/foreign-views",
            get(crate::foreign_views::list_foreign_views),
        )
        .route(
            "/api/v1/foreign-views/{key}/resume",
            post(crate::foreign_views::resume_foreign_view),
        )
        // Shared history, stars and watchlist (M4 phase 1, R16).
        .route("/api/v1/history", get(crate::history::get_history))
        .route(
            "/api/v1/titles/{key}/stars",
            axum::routing::put(crate::history::put_stars).delete(crate::history::delete_stars),
        )
        .route(
            "/api/v1/titles/{key}/review",
            axum::routing::put(crate::reviews::put_review),
        )
        .route("/api/v1/watchlist", get(crate::history::get_watchlist))
        .route("/api/v1/tonight", get(crate::tonight::get_tonight))
        .route("/api/v1/areas/{key}", get(crate::areas::get_area))
        // Provider history from the self-build app (M4 phase 2, ADR 0005).
        .route(
            "/api/v1/history/imports",
            axum::routing::post(crate::provider_history::import),
        )
        .route(
            "/api/v1/history/providers",
            get(crate::provider_history::providers),
        )
        .route(
            "/api/v1/history/unmatched",
            get(crate::provider_history::unmatched),
        )
        .route(
            "/api/v1/history/unmatched/{key}/match",
            axum::routing::post(crate::provider_history::decide),
        )
        .route(
            "/api/v1/history/manual",
            axum::routing::post(crate::history::post_manual),
        )
        .route(
            "/api/v1/history/manual/{key}",
            axum::routing::delete(crate::history::delete_manual),
        )
        .route(
            "/api/v1/watchlist/{key}",
            axum::routing::put(crate::history::put_watchlist)
                .delete(crate::history::delete_watchlist),
        )
        .route("/api/v1/stream/{key}/{name}", get(playback::stream))
        // Books and audiobooks (Stufe 2 phase 3).
        .route("/api/v1/files/{key}/open", post(crate::reading::open))
        .route("/api/v1/book/{key}/file", get(crate::reading::file))
        .route(
            "/api/v1/book/{key}/epub/{*path}",
            get(crate::reading::epub_entry),
        )
        .route(
            "/api/v1/titles/{key}/artwork/{kind}",
            get(crate::artwork::get_artwork),
        )
        .route(
            "/api/v1/titles/{key}/reading",
            get(crate::reading::get_reading).put(crate::reading::put_reading),
        )
        // Highlights, notes and bookmarks of the native reader (Leser nativ, D91).
        .route(
            "/api/v1/titles/{key}/annotations",
            get(crate::annotations::list),
        )
        .route(
            "/api/v1/titles/{key}/annotations/{uuid}",
            put(crate::annotations::put),
        )
        // A book file from the app: streamed, so this one route takes large bodies.
        .route(
            "/api/v1/books",
            post(crate::book_upload::upload)
                .layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route(
            "/api/v1/books/{key}/cover",
            put(crate::book_upload::cover)
                .layer(axum::extract::DefaultBodyLimit::max(10 * 1024 * 1024)),
        )
        .route("/api/v1/titles", get(catalog_api::list_titles))
        .route("/api/v1/titles/{key}", get(catalog_api::get_title))
        .route(
            "/api/v1/titles/{key}/replace-quality",
            post(crate::wanted::replace_quality),
        )
        .route(
            "/api/v1/titles/{key}/age",
            axum::routing::put(catalog_api::set_age).delete(catalog_api::clear_age),
        )
        .route(
            "/api/v1/me/agent-keys",
            get(agents::list).post(agents::create),
        )
        .route(
            "/api/v1/me/agent-keys/{key}",
            axum::routing::delete(agents::delete),
        )
        .route("/api/v1/discover", get(crate::wanted::discover))
        .route("/api/v1/trailer", get(crate::trailer::get_trailer))
        .route(
            "/api/v1/discover/facts",
            get(crate::title_facts::get_discover_facts),
        )
        .route(
            "/api/v1/series/{key}/episodes",
            get(crate::wanted::series_episodes),
        )
        .route(
            "/api/v1/discover/artwork/{kind}/{key}",
            get(crate::artwork::get_discover_artwork),
        )
        .route(
            "/api/v1/people/{qid}/photo",
            get(crate::artwork::get_person_photo),
        )
        .route(
            "/api/v1/people/{qid}/titles",
            get(crate::wanted::person_titles),
        )
        .route("/api/v1/activity", get(crate::wanted::activity))
        .route(
            "/api/v1/wanted",
            get(crate::wanted::list_wanted).post(crate::wanted::create),
        )
        .route("/api/v1/requests", get(crate::wanted::list_requests))
        .route("/api/v1/watch-now", post(crate::watch_now::create))
        .route(
            "/api/v1/watch-now/{key}",
            get(crate::watch_now::show).delete(crate::watch_now::remove),
        )
        .route("/api/v1/watch-now/{key}/keep", post(crate::watch_now::keep))
        .route(
            "/api/v1/requests/{key}/approve",
            post(crate::wanted::approve),
        )
        .route("/api/v1/requests/{key}/reject", post(crate::wanted::reject))
        .route(
            "/api/v1/commands",
            get(commands::list).post(commands::propose),
        )
        .route("/api/v1/commands/{key}", get(commands::get))
        .route("/api/v1/commands/{key}/approve", post(commands::approve))
        .route("/api/v1/commands/{key}/reject", post(commands::reject))
        .route(
            "/api/v1/device-profiles",
            get(crate::rules::list_device_profiles).post(crate::rules::create_device_profile),
        )
        .route(
            "/api/v1/device-profiles/{key}",
            put(crate::rules::update_device_profile).delete(crate::rules::delete_device_profile),
        )
        .route(
            "/api/v1/quality-profiles",
            get(crate::rules::list_quality_profiles).post(crate::rules::create_quality_profile),
        )
        .route(
            "/api/v1/quality-profiles/{key}",
            put(crate::rules::update_quality_profile),
        )
        .route(
            "/api/v1/libraries/{key}/quality-profile",
            put(crate::rules::set_library_quality),
        )
        .route("/api/v1/decisions/preview", post(crate::rules::preview))
        .route("/api/v1/decisions", get(crate::rules::list_decisions))
        .route(
            "/api/v1/blocklist",
            get(crate::rules::list_blocklist).post(crate::rules::add_block),
        )
        .route(
            "/api/v1/blocklist/{key}",
            delete(crate::rules::remove_block),
        )
        .route(
            "/api/v1/indexers",
            get(crate::indexers::list).post(crate::indexers::create),
        )
        .route(
            "/api/v1/indexers/{key}",
            put(crate::indexers::update).delete(crate::indexers::remove),
        )
        .route("/api/v1/indexers/{key}/test", post(crate::indexers::test))
        .route(
            "/api/v1/eapi-sources",
            get(crate::eapi::list).post(crate::eapi::create),
        )
        .route(
            "/api/v1/eapi-sources/{key}",
            patch(crate::eapi::update).delete(crate::eapi::remove),
        )
        .route("/api/v1/eapi-sources/{key}/test", post(crate::eapi::test))
        .route(
            "/api/v1/indexers/{key}/resume",
            post(crate::indexers::resume),
        )
        .route(
            "/api/v1/wanted/{key}/search",
            post(crate::indexers::search_now),
        )
        .route(
            "/api/v1/download-clients",
            get(crate::downloads::list_clients).post(crate::downloads::create_client),
        )
        .route(
            "/api/v1/download-clients/{key}",
            put(crate::downloads::update_client).delete(crate::downloads::delete_client),
        )
        .route(
            "/api/v1/download-clients/{key}/test",
            post(crate::downloads::test_client),
        )
        .route(
            "/api/v1/usenet-servers",
            get(crate::usenet::list).post(crate::usenet::create),
        )
        .route(
            "/api/v1/usenet-servers/{key}",
            put(crate::usenet::update).delete(crate::usenet::delete),
        )
        .route(
            "/api/v1/usenet-servers/{key}/test",
            post(crate::usenet::test),
        )
        .route(
            "/api/v1/acquisition/settings",
            put(crate::downloads::update_settings),
        )
        .route(
            "/api/v1/retention/rules",
            get(crate::retention::list_rules).post(crate::retention::create_rule),
        )
        .route(
            "/api/v1/retention/rules/{key}",
            put(crate::retention::update_rule).delete(crate::retention::delete_rule),
        )
        .route(
            "/api/v1/retention/rules/{key}/run",
            post(crate::retention::run_now),
        )
        .route("/api/v1/retention/preview", get(crate::retention::preview))
        .route("/api/v1/trash", get(crate::retention::list_trash))
        .route(
            "/api/v1/trash/{key}/restore",
            post(crate::retention::restore_item),
        )
        .route("/api/v1/journal", get(crate::retention::list_journal))
        .route("/api/v1/status", get(crate::status::status))
        .route("/api/v1/services", get(crate::services::list))
        .route("/api/v1/errors", get(crate::status::errors))
        .route("/api/v1/rules", get(crate::status::rules))
        .route("/api/v1/events", get(crate::status::events))
        .route("/api/v1/titles/{key}/keep", put(crate::retention::set_keep))
        .route(
            "/api/v1/titles/{key}/remove",
            post(crate::remove::remove_title),
        )
        .route(
            "/api/v1/foreign-servers",
            get(crate::foreign::list).post(crate::foreign::create),
        )
        .route(
            "/api/v1/foreign-servers/{key}",
            put(crate::foreign::update).delete(crate::foreign::delete),
        )
        .route(
            "/api/v1/foreign-servers/{key}/sync",
            post(crate::foreign::sync_now),
        )
        .route(
            "/api/v1/audiobookshelf",
            get(crate::audiobookshelf::list).post(crate::audiobookshelf::create),
        )
        .route(
            "/api/v1/audiobookshelf/{key}",
            put(crate::audiobookshelf::update).delete(crate::audiobookshelf::delete),
        )
        .route(
            "/api/v1/audiobookshelf/{key}/read",
            post(crate::audiobookshelf::read),
        )
        .route(
            "/api/v1/audiobookshelf/{key}/users/{user}",
            put(crate::audiobookshelf::map_user),
        )
        .route(
            "/api/v1/audiobookshelf/{key}/libraries",
            post(crate::audiobookshelf::create_libraries),
        )
        .route(
            "/api/v1/audiobookshelf/{key}/import",
            post(crate::audiobookshelf::import_now),
        )
        .route(
            "/api/v1/importer/previews",
            get(crate::importer::list_previews).post(crate::importer::create_preview),
        )
        .route(
            "/api/v1/importer/previews/{key}",
            delete(crate::importer::delete_preview),
        )
        .route(
            "/api/v1/importer/previews/{key}/apply",
            post(crate::importer::apply),
        )
        .route("/api/v1/queue", get(crate::downloads::queue))
        .route(
            "/api/v1/queue/{key}",
            delete(crate::downloads::cancel).patch(crate::downloads::set_paused),
        )
        .route(
            "/api/v1/decisions/{key}/grab",
            post(crate::downloads::grab_decision),
        )
        .route(
            "/api/v1/decisions/{key}/override",
            post(crate::downloads::override_decision),
        )
        .route(
            "/api/v1/invitations",
            get(admin::list_invitations).post(admin::create_invitation),
        )
        .route(
            "/api/v1/invitations/{key}",
            get(admin::invitation_info).delete(admin::revoke_invitation),
        )
        .route(
            "/api/v1/invitations/{key}/accept",
            post(admin::accept_invitation),
        )
        .route("/api/v1/accounts", get(admin::list_accounts))
        .route(
            "/api/v1/accounts/{key}",
            patch(admin::update_account).delete(admin::delete_account),
        )
        .route(
            "/api/v1/accounts/{key}/disable",
            post(admin::disable_account),
        )
        .route("/api/v1/accounts/{key}/enable", post(admin::enable_account))
}

/// Applies the deny-by-default authorization layer to matched routes only.
fn secure(routes: Router<AppState>, state: AppState) -> Router {
    routes
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            access::authorize,
        ))
        .fallback(unknown_route)
        .with_state(state)
}

async fn unknown_route(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    if web::is_page(uri.path()) {
        web::error_page(
            web::lang_for(&state, &headers),
            StatusCode::NOT_FOUND,
            "unknown_route",
        )
    } else {
        ApiError::unknown_route().into_response()
    }
}

/// API and web pages share one router and one authorization layer.
pub fn router(state: AppState) -> Router {
    secure(api_routes().merge(web::routes()), state)
}

async fn health(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    state
        .with_store(|s| s.ping())?
        .map_err(|_| ApiError::unavailable("database not reachable"))?;
    Ok(api::ok(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    })))
}

async fn setup_state(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let owner_exists = state
        .with_store(|s| s.owner_exists())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "owner_exists": owner_exists })))
}

#[derive(Deserialize)]
pub(crate) struct Credentials {
    pub(crate) name: String,
    pub(crate) password: String,
    /// Current one-time code, required once the account has a second factor (D50).
    #[serde(default)]
    pub(crate) totp: Option<String>,
}

impl Credentials {
    pub(crate) fn validate(&self) -> Result<&str, ApiError> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(ApiError::invalid("name must be 1 to 64 characters"));
        }
        if self.password.chars().count() < auth::MIN_PASSWORD_LEN {
            return Err(ApiError::invalid(format!(
                "password must have at least {} characters",
                auth::MIN_PASSWORD_LEN
            )));
        }
        Ok(name)
    }
}

#[derive(Deserialize)]
struct SetupOwner {
    #[serde(flatten)]
    credentials: Credentials,
    language: Option<String>,
    country: Option<String>,
    /// Preferred audio languages of the first profile, ISO 639-2.
    #[serde(default)]
    audio_languages: Vec<String>,
    /// Advanced setup (D76): another place for the media folder and other subfolder names.
    media_root: Option<String>,
    movies_folder: Option<String>,
    series_folder: Option<String>,
}

/// First step of the setup wizard: creates the single owner with language, country and audio
/// preferences and signs them in (R39).
async fn setup_owner(
    State(state): State<AppState>,
    connect: Option<Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    JsonBody(setup): JsonBody<SetupOwner>,
) -> Result<Response, ApiError> {
    // The first account becomes owner; only someone on the local network may create it (04a
    // section 2), otherwise a server published behind a proxy could be claimed by anyone.
    if playback::is_remote(
        connect.map(|Extension(axum::extract::ConnectInfo(a))| a.ip()),
        &headers,
    ) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "setup_local_only",
            "the first setup is only possible from the local network",
        ));
    }
    let body = &setup.credentials;
    let name = body.validate()?.to_owned();
    if setup
        .language
        .as_deref()
        .is_some_and(|l| !admin::LANGUAGES.contains(&l))
    {
        return Err(ApiError::invalid("language must be de or en"));
    }
    if setup
        .country
        .as_deref()
        .is_some_and(|c| !admin::valid_country(c))
    {
        return Err(ApiError::invalid(
            "country must be an ISO 3166-1 alpha-2 code such as DE",
        ));
    }
    if !selfservice::valid_languages(&setup.audio_languages) {
        return Err(ApiError::invalid(
            "languages must be ISO 639-2 codes such as ger or eng",
        ));
    }
    // The media folder comes first: a folder that cannot be created stops the setup before an
    // owner exists, so the form can simply be sent again (D76).
    let root = setup
        .media_root
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(PathBuf::from)
        .or_else(|| state.media_root().map(Path::to_path_buf));
    let folders = match &root {
        Some(root) => {
            let mut folders =
                libraries_api::default_folders(setup.language.as_deref().unwrap_or("en"));
            if let Some(movies) = setup.movies_folder.as_deref() {
                folders[0].1 = movies;
            }
            if let Some(series) = setup.series_folder.as_deref() {
                folders[1].1 = series;
            }
            if state
                .with_store(|s| s.owner_exists())?
                .map_err(ApiError::internal)?
            {
                return Err(ApiError::conflict(
                    "setup_completed",
                    "owner already exists",
                ));
            }
            libraries_api::prepare_media_folders(root, &folders)?
        }
        None => Vec::new(),
    };
    let password = body.password.clone();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    let token = auth::new_token().map_err(ApiError::internal)?;
    let permissions = Template::Owner.permission_set();
    let libraries = state.with_store(|s| -> Result<Vec<i64>, ApiError> {
        if s.owner_exists().map_err(ApiError::internal)? {
            return Err(ApiError::conflict(
                "setup_completed",
                "owner already exists",
            ));
        }
        let id = s
            .create_account(&name, AccountKind::Owner, &hash, &permissions)
            .map_err(ApiError::internal)?;
        let prefs = || -> Result<Vec<i64>, crate::store::StoreError> {
            if let Some(language) = &setup.language {
                s.set_setting("language", language)?;
            }
            if let Some(country) = &setup.country {
                s.set_setting("country", country)?;
            }
            for profile in s.list_profiles(id)? {
                s.set_profile_languages(id, profile.id, &setup.audio_languages)?;
            }
            // One library per subfolder, only on a server without libraries (restored backup).
            let mut libraries = Vec::new();
            if s.list_libraries(&Libraries::All)?.is_empty() {
                for (kind, name, path) in &folders {
                    // Audio languages decide video playback; books carry their own language.
                    let preferred: &[String] = if kind.is_video() {
                        &setup.audio_languages
                    } else {
                        &[]
                    };
                    if let Ok(library) = s.create_library(name, *kind, path, &[], preferred)? {
                        libraries.push(library);
                    }
                }
            }
            Ok(libraries)
        };
        let libraries = prefs().map_err(ApiError::internal)?;
        s.create_session(id, &token).map_err(ApiError::internal)?;
        Ok(libraries)
    })??;
    for library in libraries {
        crate::jobs::enqueue_scan(&state, library)?;
    }
    signed_in(&state, &token, StatusCode::CREATED)
}

/// Verified against a real hash so unknown names cost the same time as wrong passwords.
fn dummy_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| auth::hash_password("timing-equalizer").unwrap_or_default())
}

async fn login(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<Credentials>,
) -> Result<Response, ApiError> {
    let account = verify_credentials(&state, &body).await?;
    let token = auth::new_token().map_err(ApiError::internal)?;
    state
        .with_store(|s| s.create_session(account.id, &token))?
        .map_err(ApiError::internal)?;
    signed_in(&state, &token, StatusCode::OK)
}

/// Name, password and, once set up, the second factor; shared by the web sign-in and app
/// pairing (M3). Failures count towards the account lock.
pub(crate) async fn verify_credentials(
    state: &AppState,
    body: &Credentials,
) -> Result<crate::accounts::Account, ApiError> {
    let account = state
        .with_store(|s| s.account_by_name(body.name.trim()))?
        .map_err(ApiError::internal)?;
    let locked = match &account {
        Some(a) => state
            .with_store(|s| s.is_locked(a.id, auth::now()))?
            .map_err(ApiError::internal)?,
        None => false,
    };
    let password = body.password.clone();
    let stored = account
        .as_ref()
        .map_or_else(|| dummy_hash().to_owned(), |a| a.password_hash.clone());
    let matches = tokio::task::spawn_blocking(move || auth::verify_password(&password, &stored))
        .await
        .map_err(ApiError::internal)?;
    if let (Some(account), false) = (&account, matches) {
        state
            .with_store(|s| s.record_login(account.id, false))?
            .map_err(ApiError::internal)?;
    }
    let Some(account) = account.filter(|a| matches && !locked && a.usable_at(auth::now())) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "invalid name or password",
        ));
    };
    let second_factor = state
        .with_store(|s| s.totp_state(account.id))?
        .map_err(ApiError::store)?;
    if let Some(secret) = &second_factor.secret {
        let Some(code) = body.totp.as_deref() else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "second_factor_required",
                "enter the code from your authenticator app",
            ));
        };
        let Some(step) = totp::verify(secret, code, auth::now(), second_factor.last_step) else {
            state
                .with_store(|s| s.record_login(account.id, false))?
                .map_err(ApiError::internal)?;
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
                "invalid name, password or code",
            ));
        };
        state
            .with_store(|s| s.set_totp_last_step(account.id, step))?
            .map_err(ApiError::internal)?;
    }
    state
        .with_store(|s| s.record_login(account.id, true))?
        .map_err(ApiError::internal)?;
    Ok(account)
}

async fn logout(
    State(state): State<AppState>,
    Extension(SessionToken(token)): Extension<SessionToken>,
) -> Result<Response, ApiError> {
    state
        .with_store(|s| s.delete_session(&token))?
        .map_err(ApiError::internal)?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(&mut response, &format!("{SESSION_COOKIE}=; Max-Age=0"))?;
    Ok(response)
}

/// `GET /api/v1/me`, with the media kinds of the libraries the caller may see: the apps show an
/// area per kind (D61) without reading library paths, which devices may not (D34).
async fn me(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    use crate::library::LibraryKind;
    let (libraries, policy, remote_url) = state
        .with_store(|s| -> Result<_, crate::store::StoreError> {
            Ok((
                s.list_libraries(&caller.effective.libraries)?,
                s.server_policy()?,
                s.remote_url()?,
            ))
        })?
        .map_err(ApiError::internal)?;
    let kinds: Vec<&str> = [
        LibraryKind::Movie,
        LibraryKind::Series,
        LibraryKind::Book,
        LibraryKind::Audiobook,
    ]
    .into_iter()
    .filter(|k| libraries.iter().any(|l| l.kind == *k))
    .map(LibraryKind::as_str)
    .collect();
    let mut payload = me_payload(&caller);
    payload["media_kinds"] = json!(kinds);
    // Only to signed-in devices and only while the server answers from outside: the apps switch
    // to it when the home address does not answer (TestFlight feedback ACbb8gJiwCMy25csOhk49QA).
    payload["remote_url"] = json!(remote_url.filter(|_| policy.remote_access_enabled));
    // Watch now (D108): the apps show the button only when the server can do it for this caller.
    payload["watch_now"] = json!(
        caller.agent_key.is_none()
            && caller
                .effective
                .has(symmedia_domain::permissions::Permission::RequestMovie)
            && caller
                .effective
                .has(symmedia_domain::permissions::Permission::RequestAutoMovie)
            && crate::watch_now::available(&state)
    );
    // The same for single episodes; older servers know films only.
    payload["watch_now_episodes"] = json!(
        caller.agent_key.is_none()
            && caller
                .effective
                .has(symmedia_domain::permissions::Permission::RequestSeries)
            && caller
                .effective
                .has(symmedia_domain::permissions::Permission::RequestAutoSeries)
            && crate::watch_now::available(&state)
    );
    // The searches know the sort orders and filters (#58, #60); older servers ignore them, so the
    // apps offer them only then.
    payload["search_filters"] = json!(true);
    // Marks by hand and entries leaving "Continue" (`playback`); older servers know no such route.
    payload["watched_marks"] = json!(true);
    Ok(api::ok(payload))
}

pub(crate) fn me_payload(caller: &Caller) -> Value {
    json!({
        "account": {
            "id": caller.account.id,
            "name": caller.account.name,
            "kind": caller.account.kind,
            "advanced_ui": caller.account.advanced_ui,
        },
        "profile_id": caller.profile,
        "permissions": caller.effective,
    })
}

async fn permission_templates() -> Json<Value> {
    let templates: Vec<Value> = Template::ALL
        .iter()
        .filter(|t| **t != Template::Owner)
        .map(|t| json!({ "id": t, "permissions": t.permission_set() }))
        .collect();
    api::ok(json!({ "templates": templates }))
}

pub(crate) fn signed_in(
    state: &AppState,
    token: &str,
    status: StatusCode,
) -> Result<Response, ApiError> {
    let caller = state
        .with_store(|s| s.caller_for_token(token, auth::now()))?
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal("fresh session not found"))?;
    let mut response = (status, api::ok(me_payload(&caller))).into_response();
    // shortcut: no `Secure` flag yet, the server may run on plain HTTP in the LAN; add once TLS/proxy detection exists (R26).
    set_cookie(
        &mut response,
        &format!("{SESSION_COOKIE}={token}; Max-Age={SESSION_TTL_SECS}"),
    )?;
    Ok(response)
}

pub(crate) fn set_cookie(response: &mut Response, value: &str) -> Result<(), ApiError> {
    let cookie = HeaderValue::from_str(&format!("{value}; Path=/; HttpOnly; SameSite=Strict"))
        .map_err(ApiError::internal)?;
    response.headers_mut().append(header::SET_COOKIE, cookie);
    Ok(())
}

pub async fn serve(
    listener: TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // Interrupted trash moves are settled before anything else touches files (ADR 0004).
    if let Ok(Ok(n)) = state.with_store(|s| crate::retention::reconcile(s))
        && n > 0
    {
        let _ = symaira_core_log::default_logger()
            .warn(format!("journal: {n} interrupted trash move(s) settled"));
    }
    crate::retention::enqueue(&state, 60);
    crate::foreign::enqueue_all(&state);
    // Cover art: local files first, then what is still missing from the sources.
    crate::artwork::enqueue_sweep(&state, None);
    crate::artwork::enqueue_backfill(&state);
    crate::title_facts::enqueue_backfill(&state);
    crate::markers::enqueue(&state);
    // Pick up jobs left by the previous run.
    crate::jobs::wake(&state);
    crate::usenet_engine::resume(&state);
    crate::torrent_engine::resume(&state);
    crate::indexers::enqueue_rss(&state, crate::indexers::RSS_INTERVAL);
    // Wishes whose first search found nothing are searched again after a day (#91).
    crate::indexers::enqueue_research(&state, 60);
    // Films below a profile's target are replaced one by one when it says so.
    crate::upgrades::enqueue(&state, 60);
    crate::watch::spawn(state.clone());
    serve_router(listener, router(state), shutdown, DRAIN).await
}

/// How long a stop waits for open connections before it closes them.
const DRAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Serves until `shutdown`, then lets open requests finish for at most `drain`. A graceful stop
/// alone waits for every connection, and an event stream (`/api/v1/events`) never ends: one
/// connected app kept a stopped server alive with its port already released (#69).
async fn serve_router(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    drain: std::time::Duration,
) -> std::io::Result<()> {
    use std::future::IntoFuture;
    let (stopping, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        let _ = stopping.send(());
    })
    .into_future();
    let deadline = async move {
        if stopped.await.is_ok() {
            tokio::time::sleep(drain).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        result = serving => result,
        () = deadline => {
            let _ = symaira_core_log::default_logger()
                .warn("connections still open after the stop, closing them");
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;

    pub fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let state = AppState::new(store).with_metadata(Arc::new(crate::metadata::Offline));
        (dir, state)
    }

    /// A media file as rows with `mtime` 0 describe it.
    pub fn write_old(path: impl AsRef<Path>, content: impl AsRef<[u8]>) {
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
    }

    pub async fn send_raw(app: &Router, request: Request<Body>) -> Response {
        app.clone().oneshot(request).await.unwrap()
    }

    /// A JSON answer as a value, for tests that do not go through `send`.
    pub async fn json_body(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// JSON bodies are parsed; web pages map to `{"error": {"code": <x-symmedia-error>}}`.
    pub async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = send_raw(app, request).await;
        let status = response.status();
        let json = response
            .headers()
            .get("content-type")
            .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
        let page_error = response
            .headers()
            .get("x-symmedia-error")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        // An event stream never ends; its status is what callers check here.
        if response
            .headers()
            .get("content-type")
            .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"))
        {
            return (status, Value::Null);
        }
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = if json {
            serde_json::from_slice(&bytes).unwrap()
        } else {
            page_error.map_or(
                Value::Null,
                |code| serde_json::json!({"error": {"code": code}}),
            )
        };
        (status, body)
    }

    pub async fn page(app: &Router, uri: &str, token: Option<&str>) -> (StatusCode, String) {
        let response = send_raw(app, request("GET", uri, token, Value::Null)).await;
        let status = response.status();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (status, location.unwrap_or(text))
    }

    pub fn get_req(uri: &str) -> Request<Body> {
        Request::get(uri).body(Body::empty()).unwrap()
    }

    pub fn request(method: &str, uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        builder.body(body).unwrap()
    }

    /// Waits until no job is running or due (delayed retries do not count).
    pub async fn settle(state: &AppState) {
        for _ in 0..1000 {
            let busy: i64 = state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT COUNT(*) FROM job WHERE state = 'leased'
                         OR (state = 'pending' AND run_after <= ?1)",
                        [crate::auth::now()],
                        |r| r.get(0),
                    )
                })
                .unwrap()
                .unwrap();
            if busy == 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("jobs did not settle");
    }

    /// Queues a scan, waits for it and the match run after it, returns the scan report.
    pub async fn scan(app: &Router, state: &AppState, token: &str, library: i64) -> Value {
        let uri = format!("/api/v1/libraries/{library}/scan");
        let (status, body) = send(app, request("POST", &uri, Some(token), Value::Null)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        settle(state).await;
        let (_, libs) = send(
            app,
            request("GET", "/api/v1/libraries", Some(token), Value::Null),
        )
        .await;
        libs["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == library)
            .map(|l| l["last_scan"]["report"].clone())
            .unwrap_or(Value::Null)
    }

    pub async fn owner_token(app: &Router) -> String {
        let creds = serde_json::json!({"name": "Daniel", "password": "geheim123"});
        let response = send_raw(app, request("POST", "/api/v1/setup/owner", None, creds)).await;
        cookie_token(&response)
    }

    /// Replays the real ffprobe fixture; files named *broken* fail like real ffprobe on corrupt data.
    #[cfg(unix)]
    pub fn fake_ffprobe(dir: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ffprobe_sample_mkv.json"
        );
        let script = dir.join("ffprobe");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor f; do :; done\ncase \"$f\" in *broken*) echo 'Invalid data found when processing input' >&2; exit 1;; esac\ncat '{fixture}'\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    pub fn cookie_token(response: &Response) -> String {
        let cookie = response.headers()["set-cookie"].to_str().unwrap();
        cookie["symmedia_session=".len()..]
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use symmedia_domain::permissions::Template;

    use super::testing::*;
    use super::*;
    use crate::access::{Access, ROUTES};

    /// A stop closes an endless response after the drain instead of waiting for it (#69).
    #[tokio::test]
    async fn stop_does_not_wait_for_an_endless_stream() {
        /// One event, then nothing ever again, like an idle event stream.
        struct Endless(bool);
        impl futures_core::Stream for Endless {
            type Item = Result<axum::body::Bytes, std::convert::Infallible>;
            fn poll_next(
                mut self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<Self::Item>> {
                if std::mem::replace(&mut self.0, true) {
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(Some(Ok(axum::body::Bytes::from_static(
                        b"data: hi\n\n",
                    ))))
                }
            }
        }
        let app = Router::new().route(
            "/stream",
            get(|| async { axum::body::Body::from_stream(Endless(false)) }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve_router(
            listener,
            app,
            async {
                let _ = stopped.await;
            },
            std::time::Duration::from_millis(200),
        ));
        // The client has its status line and keeps the connection open until the test is done.
        let (started, status) = tokio::sync::oneshot::channel::<String>();
        let (done, release) = std::sync::mpsc::channel::<()>();
        let client = tokio::task::spawn_blocking(move || {
            use std::io::{BufRead, BufReader, Write};
            let mut stream = std::net::TcpStream::connect(addr).unwrap();
            stream
                .write_all(b"GET /stream HTTP/1.1\r\nHost: test\r\n\r\n")
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let _ = started.send(line);
            let _ = release.recv_timeout(std::time::Duration::from_secs(10));
        });
        assert!(status.await.unwrap().starts_with("HTTP/1.1 200"));
        stop.send(()).unwrap();
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
        let _ = done.send(());
        client.await.unwrap();
        assert!(
            matches!(stopped, Ok(Ok(Ok(())))),
            "the server kept waiting for the stream"
        );
    }

    #[tokio::test]
    async fn health_reports_ok_with_schema_version() {
        let (_dir, state) = state();
        let app = router(state);
        let (status, body) = send(&app, get_req("/api/v1/health")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"schema_version": 1, "status": "ok", "version": env!("CARGO_PKG_VERSION")})
        );
    }

    #[tokio::test]
    async fn unknown_route_is_json_not_found() {
        let (_dir, state) = state();
        let app = router(state);
        let (status, body) = send(&app, get_req("/api/v1/nope")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "unknown_route");
        assert_eq!(body["schema_version"], 1);
    }

    #[tokio::test]
    async fn undeclared_route_is_denied_by_default() {
        let (_dir, state) = state();
        let app = secure(
            api_routes().route("/api/v1/unlisted", get(|| async { "leak" })),
            state,
        );
        let (status, body) = send(&app, get_req("/api/v1/unlisted")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "forbidden");
    }

    #[tokio::test]
    async fn setup_creates_owner_once_and_signs_in() {
        let (_dir, state) = state();
        let app = router(state);
        let creds = json!({"name": "Daniel", "password": "geheim123"});

        let (_, body) = send(&app, get_req("/api/v1/setup/state")).await;
        assert_eq!(body["owner_exists"], false);

        let response = send_raw(
            &app,
            request("POST", "/api/v1/setup/owner", None, creds.clone()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let cookie = response.headers()["set-cookie"].to_str().unwrap();
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
        let token = cookie_token(&response);

        let (status, body) = send(
            &app,
            request("GET", "/api/v1/me", Some(&token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["account"]["kind"], "owner");
        assert!(
            body["permissions"]["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("server.manage"))
        );

        let (_, body) = send(&app, get_req("/api/v1/setup/state")).await;
        assert_eq!(body["owner_exists"], true);

        let (status, body) = send(&app, request("POST", "/api/v1/setup/owner", None, creds)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "setup_completed");
    }

    /// D76: the setup creates the media folder with subfolders and one library each, scans them,
    /// keeps existing folders and stops before the owner exists when the folder cannot be made.
    #[tokio::test]
    async fn setup_creates_media_folders_and_libraries() {
        let (dir, state) = state();
        let root = dir.path().join("Symaira Media");
        std::fs::create_dir_all(root.join("Filme")).unwrap();
        std::fs::write(root.join("Filme/keep.txt"), b"x").unwrap();
        let app = router(state.with_media_root(root.clone()));

        // A file where the folder should go: nothing is created, the form can be sent again.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let body = json!({"name": "Daniel", "password": "geheim123", "media_root": blocked});
        let (status, err) = send(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(err["error"]["code"], "media_folder_unusable");
        let body = json!({"name": "Daniel", "password": "geheim123", "movies_folder": "../x"});
        let (_, err) = send(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        assert_eq!(err["error"]["code"], "folder_name_invalid");
        let (_, st) = send(&app, get_req("/api/v1/setup/state")).await;
        assert_eq!(st["owner_exists"], false);

        let body = json!({"name": "Daniel", "password": "geheim123", "language": "de",
            "audio_languages": ["ger"]});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let token = cookie_token(&response);
        assert!(root.join("Serien").is_dir() && root.join("Filme/keep.txt").is_file());
        assert!(root.join("Bücher").is_dir() && root.join("Hörbücher").is_dir());
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/libraries", Some(&token), json!(null)),
        )
        .await;
        let libraries = list["libraries"].as_array().unwrap();
        let summary: Vec<_> = libraries
            .iter()
            .map(|l| (l["name"].as_str().unwrap(), l["kind"].as_str().unwrap()))
            .collect();
        assert_eq!(
            summary,
            [
                ("Bücher", "book"),
                ("Filme", "movie"),
                ("Hörbücher", "audiobook"),
                ("Serien", "series")
            ]
        );
        assert_eq!(libraries[1]["preferred_languages"], json!(["ger"]));
        assert_eq!(libraries[0]["preferred_languages"], json!([]));
        assert!(
            libraries[3]["path"]
                .as_str()
                .unwrap()
                .ends_with("Symaira Media/Serien")
        );
    }

    /// A server set up before D76 (no libraries) gets the media folder with one click, once.
    #[tokio::test]
    async fn media_folder_for_a_server_without_libraries() {
        let (dir, state) = state();
        let app = router(state.clone());
        let body = json!({"name": "Daniel", "password": "geheim123", "language": "de"});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        let token = cookie_token(&response);
        let root = dir.path().join("Symaira Media");
        let state = state.with_media_root(root.clone());
        let app = router(state.clone());
        let (_, html) = page(&app, "/", Some(&token)).await;
        assert!(html.contains("/api/v1/libraries/media-folder"));
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries/media-folder",
                Some(&token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(root.join("Filme").is_dir() && root.join("Serien").is_dir());
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries/media-folder",
                Some(&token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "library_exists");
        // A server from before books (Stufe 2) gets just the kinds it lacks.
        state
            .with_store(|s| {
                s.conn().execute(
                    "DELETE FROM library WHERE kind IN ('book', 'audiobook')",
                    [],
                )
            })
            .unwrap()
            .unwrap();
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries/media-folder",
                Some(&token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["ids"].as_array().unwrap().len(), 2);
        assert!(root.join("Hörbücher").is_dir());
    }

    #[tokio::test]
    async fn setup_takes_other_place_and_names() {
        let (dir, state) = state();
        let app = router(state);
        let elsewhere = dir.path().join("Videos");
        let body = json!({"name": "Daniel", "password": "geheim123", "language": "en",
            "media_root": elsewhere, "movies_folder": "Kino", "series_folder": "TV"});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(elsewhere.join("Kino").is_dir() && elsewhere.join("TV").is_dir());
        // Without a media folder from the server or the form nothing is created.
        let (_dir2, plain) = super::testing::state();
        let app = router(plain);
        let body = json!({"name": "Daniel", "password": "geheim123"});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, body)).await;
        let token = cookie_token(&response);
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/libraries", Some(&token), json!(null)),
        )
        .await;
        assert_eq!(list["libraries"], json!([]));
    }

    #[tokio::test]
    async fn setup_only_from_the_local_network() {
        let (_dir, state) = state();
        let app = router(state);
        let creds = json!({"name": "Daniel", "password": "geheim123"});
        let mut remote = request("POST", "/api/v1/setup/owner", None, creds.clone());
        remote
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [203, 0, 113, 9],
                5000,
            ))));
        let (status, body) = send(&app, remote).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "setup_local_only");
        // Through a local reverse proxy the forwarded client address decides.
        let mut proxied = request("POST", "/api/v1/setup/owner", None, creds.clone());
        proxied
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                5000,
            ))));
        proxied
            .headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("198.51.100.7"));
        let (status, _) = send(&app, proxied).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let mut lan = request("POST", "/api/v1/setup/owner", None, creds);
        lan.extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [192, 168, 178, 20],
                5000,
            ))));
        let (status, body) = send(&app, lan).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }

    #[tokio::test]
    async fn setup_rejects_spoofed_forwarded_for_behind_proxy() {
        let (_dir, state) = state();
        let app = router(state);
        let creds = json!({"name": "Attacker", "password": "geheim123"});
        let mut spoofed = request("POST", "/api/v1/setup/owner", None, creds);
        spoofed
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                5000,
            ))));
        spoofed.headers_mut().insert(
            "x-forwarded-for",
            HeaderValue::from_static("127.0.0.1, 198.51.100.7"),
        );
        let (status, body) = send(&app, spoofed).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "setup_local_only");
        let (_, st) = send(&app, get_req("/api/v1/setup/state")).await;
        assert_eq!(st["owner_exists"], false);
    }

    #[tokio::test]
    async fn setup_validates_input() {
        let (_dir, state) = state();
        let app = router(state);
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/setup/owner",
                None,
                json!({"name": "D", "password": "kurz"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "invalid_request");
        let (status, body) = send(
            &app,
            request("POST", "/api/v1/setup/owner", None, json!({"x": 1})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "invalid_request");
    }

    #[tokio::test]
    async fn login_logout_cycle() {
        let (_dir, state) = state();
        let app = router(state);
        let creds = json!({"name": "Daniel", "password": "geheim123"});
        send(&app, request("POST", "/api/v1/setup/owner", None, creds)).await;

        let wrong = json!({"name": "daniel", "password": "falsch123"});
        let (status, body) = send(&app, request("POST", "/api/v1/auth/login", None, wrong)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "unauthenticated");
        let unknown = json!({"name": "niemand", "password": "geheim123"});
        let (status, _) = send(&app, request("POST", "/api/v1/auth/login", None, unknown)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let right = json!({"name": "daniel", "password": "geheim123"});
        let response = send_raw(&app, request("POST", "/api/v1/auth/login", None, right)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let token = cookie_token(&response);

        let (status, _) = send(
            &app,
            request("POST", "/api/v1/auth/logout", Some(&token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/me", Some(&token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Rights matrix (ADR 0011): every declared route against every template.
    #[tokio::test]
    async fn rights_matrix() {
        let (_dir, state) = state();
        let app = router(state.clone());
        // The owner exists first, otherwise every page would lead to the setup wizard.
        let owner_set = Template::Owner.permission_set();
        let owner_id = state
            .with_store(|s| s.create_account("Owner", AccountKind::Owner, "unused", &owner_set))
            .unwrap()
            .unwrap();
        for template in Template::ALL {
            let set = template.permission_set();
            let id = if template == Template::Owner {
                owner_id
            } else {
                let name = format!("{template:?}");
                state
                    .with_store(|s| s.create_account(&name, AccountKind::Guest, "unused", &set))
                    .unwrap()
                    .unwrap()
            };
            // Agent keys of the same account: read and propose only, never more than the account.
            let (_, agent) = state
                .with_store(|s| s.create_agent_key(id, "matrix"))
                .unwrap()
                .unwrap()
                .unwrap();
            for (method, path, access) in ROUTES {
                if *access == Access::Public {
                    continue;
                }
                let uri = path.replace("{key}", "999999");
                let (status, _) = send(&app, request(method, &uri, Some(&agent), json!({}))).await;
                let allowed = agents::agent_may_use(method, path)
                    && match access {
                        Access::Requires(p) => set.has(*p),
                        Access::AnyOf(ps) => ps.iter().any(|p| set.has(*p)),
                        _ => true,
                    };
                if allowed {
                    assert!(
                        status != StatusCode::FORBIDDEN && status != StatusCode::UNAUTHORIZED,
                        "agent of {template:?} should reach {method} {path}, got {status}"
                    );
                } else {
                    assert_eq!(
                        status,
                        StatusCode::FORBIDDEN,
                        "agent of {template:?} must not reach {method} {path}"
                    );
                }
            }
            // Device tokens of the same account: watch and request only (D34). Deleting the
            // account from the app has its own test in `devices`.
            let device_token = format!(
                "{}{}",
                crate::devices::TOKEN_PREFIX,
                auth::new_token().unwrap()
            );
            state
                .with_store(|s| s.create_device(id, "matrix", "macos", &device_token, auth::now()))
                .unwrap()
                .unwrap();
            for (method, path, access) in ROUTES {
                // Signing out or deleting the account would end the device mid-loop.
                if *access == Access::Public
                    || matches!(
                        (*method, *path),
                        ("DELETE", "/api/v1/me") | ("POST", "/api/v1/auth/logout")
                    )
                {
                    continue;
                }
                let uri = path.replace("{key}", "999999");
                let (status, body) =
                    send(&app, request(method, &uri, Some(&device_token), json!({}))).await;
                let allowed = crate::devices::device_may_use(method, path)
                    && match access {
                        Access::Requires(p) => set.has(*p),
                        Access::AnyOf(ps) => ps.iter().any(|p| set.has(*p)),
                        _ => true,
                    };
                if allowed {
                    assert!(
                        status != StatusCode::FORBIDDEN && status != StatusCode::UNAUTHORIZED,
                        "device of {template:?} should reach {method} {path}, got {status}"
                    );
                } else {
                    assert_eq!(
                        status,
                        StatusCode::FORBIDDEN,
                        "device of {template:?} must not reach {method} {path}: {body}"
                    );
                }
            }
            for (method, path, access) in ROUTES {
                let token = auth::new_token().unwrap();
                state
                    .with_store(|s| s.create_session(id, &token))
                    .unwrap()
                    .unwrap();
                let uri = path.replace("{key}", "999999");
                let (status, body) =
                    send(&app, request(method, &uri, Some(&token), json!({}))).await;
                assert_ne!(
                    body["error"]["code"], "unknown_route",
                    "{method} {path} is declared but not routed"
                );
                let allowed = match access {
                    Access::Public | Access::Authenticated => true,
                    Access::Requires(p) => set.has(*p),
                    Access::AnyOf(ps) => ps.iter().any(|p| set.has(*p)),
                };
                if allowed {
                    assert!(
                        status != StatusCode::FORBIDDEN && status != StatusCode::UNAUTHORIZED,
                        "{template:?} should reach {method} {path}, got {status}"
                    );
                } else {
                    assert_eq!(
                        status,
                        StatusCode::FORBIDDEN,
                        "{template:?} must not reach {method} {path}"
                    );
                }

                if *access != Access::Public {
                    let (status, _) = send(&app, request(method, &uri, None, json!({}))).await;
                    // Pages send the browser to the sign-in page instead.
                    let expected = if web::is_page(path) {
                        StatusCode::SEE_OTHER
                    } else {
                        StatusCode::UNAUTHORIZED
                    };
                    assert_eq!(status, expected, "{method} {path} without session");
                }
            }
        }
    }

    /// Scenario "Gast aus anderem Haushalt einladen" (04a Abschnitt 6).
    #[tokio::test]
    async fn guest_invitation_lifecycle() {
        let (_dir, state) = state();
        let app = router(state);
        let owner = owner_token(&app).await;

        let (status, invite) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "watch_and_request", "note": "Tante Uschi"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(invite["reachable_from_outside"], false);
        let token = invite["token"].as_str().unwrap().to_owned();
        assert_eq!(invite["path"], format!("/invite/{token}"));

        let (status, info) = send(&app, get_req(&format!("/api/v1/invitations/{token}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            info["admin_visibility"]["watch_history"],
            "only_with_your_consent"
        );
        assert!(info.get("token").is_none());

        let accept = format!("/api/v1/invitations/{token}/accept");
        let (status, body) = send(
            &app,
            request(
                "POST",
                &accept,
                None,
                json!({"name": "Daniel", "password": "uschi1234"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "name_taken");

        let response = send_raw(
            &app,
            request(
                "POST",
                &accept,
                None,
                json!({"name": "Uschi", "password": "uschi1234"}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let guest = cookie_token(&response);

        let (status, body) = send(
            &app,
            request(
                "POST",
                &accept,
                None,
                json!({"name": "Fremd", "password": "fremd1234"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "invitation_invalid");

        let (_, me) = send(
            &app,
            request("GET", "/api/v1/me", Some(&guest), json!(null)),
        )
        .await;
        assert_eq!(me["account"]["kind"], "guest");
        let rights = me["permissions"]["rights"].as_array().unwrap();
        assert!(rights.contains(&json!("request.movie")) && !rights.contains(&json!("approve")));

        let (status, _) = send(
            &app,
            request("GET", "/api/v1/accounts", Some(&guest), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (_, list) = send(
            &app,
            request("GET", "/api/v1/accounts", Some(&owner), json!(null)),
        )
        .await;
        let guest_id = list["accounts"][1]["id"].as_i64().unwrap();
        assert_eq!(list["accounts"][1]["name"], "Uschi");

        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/accounts/{guest_id}/disable"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/me", Some(&guest), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/accounts/{guest_id}"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/accounts", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(list["accounts"].as_array().unwrap().len(), 1);

        let (_, invitations) = send(
            &app,
            request("GET", "/api/v1/invitations", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(invitations["invitations"][0]["state"], "accepted");
    }

    #[tokio::test]
    async fn co_admin_cannot_grant_beyond_own_rights_or_touch_owner() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (_, invite) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "co_admin", "kind": "household"}),
            ),
        )
        .await;
        let accept = format!(
            "/api/v1/invitations/{}/accept",
            invite["token"].as_str().unwrap()
        );
        let response = send_raw(
            &app,
            request(
                "POST",
                &accept,
                None,
                json!({"name": "Ida", "password": "ida123456"}),
            ),
        )
        .await;
        let co_admin = cookie_token(&response);

        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&co_admin),
                json!({"permissions": {"rights": ["play", "server.manage"]}}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["details"]["reason"], "exceeds_own_rights");
        assert_eq!(
            body["error"]["details"]["permissions"],
            json!(["server.manage"])
        );

        let (status, body) = send(
            &app,
            request(
                "PATCH",
                "/api/v1/accounts/1",
                Some(&co_admin),
                json!({"template": "watch_only"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["details"]["reason"], "owner_immutable");

        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/accounts/1/disable",
                Some(&co_admin),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "owner_immutable");

        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&co_admin),
                json!({"template": "family"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn self_deletion_and_owner_protection() {
        let (_dir, state) = state();
        let app = router(state);
        let owner = owner_token(&app).await;
        let (status, body) = send(
            &app,
            request("DELETE", "/api/v1/me", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "owner_immutable");

        let (_, invite) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "watch_only", "expires_in_days": 1}),
            ),
        )
        .await;
        let accept = format!(
            "/api/v1/invitations/{}/accept",
            invite["token"].as_str().unwrap()
        );
        let response = send_raw(
            &app,
            request(
                "POST",
                &accept,
                None,
                json!({"name": "Gast", "password": "gast12345"}),
            ),
        )
        .await;
        let guest = cookie_token(&response);
        let (status, _) = send(
            &app,
            request("DELETE", "/api/v1/me", Some(&guest), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/me", Some(&guest), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let login = json!({"name": "Gast", "password": "gast12345"});
        let (status, _) = send(&app, request("POST", "/api/v1/auth/login", None, login)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn invitation_input_is_validated() {
        let (_dir, state) = state();
        let app = router(state);
        let owner = owner_token(&app).await;
        for body in [
            json!({}),
            json!({"template": "owner"}),
            json!({"template": "watch_only", "expires_in_days": 31}),
            json!({"template": "watch_only", "expires_in_days": 0}),
        ] {
            let (status, _) = send(
                &app,
                request("POST", "/api/v1/invitations", Some(&owner), body.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
    }

    #[tokio::test]
    async fn repeated_failed_logins_lock_the_account() {
        let (_dir, state) = state();
        let app = router(state);
        owner_token(&app).await;
        let wrong = json!({"name": "Daniel", "password": "falsch123"});
        for _ in 0..10 {
            let (status, _) = send(
                &app,
                request("POST", "/api/v1/auth/login", None, wrong.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let right = json!({"name": "Daniel", "password": "geheim123"});
        let (status, _) = send(&app, request("POST", "/api/v1/auth/login", None, right)).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "locked account must not sign in"
        );
    }

    fn current_code(state: &AppState, account_id: i64, pending: bool) -> String {
        let s = state
            .with_store(|s| s.totp_state(account_id))
            .unwrap()
            .unwrap();
        let secret = if pending { s.pending } else { s.secret }.unwrap();
        format!(
            "{:06}",
            totp::code_at(&secret, totp::step_at(auth::now()), totp::DIGITS)
        )
    }

    /// The address from outside reaches signed-in apps only while remote access is on
    /// (TestFlight feedback ACbb8gJiwCMy25csOhk49QA).
    #[tokio::test]
    async fn remote_url_for_signed_in_apps() {
        use crate::admin::valid_remote_url;
        for ok in [
            "https://media.example.org",
            "https://media.example.org:8443",
            "http://100.101.102.103:8484",
            "http://mini.tail1234.ts.net:8484",
        ] {
            assert!(valid_remote_url(ok), "{ok}");
        }
        for bad in [
            "http://192.168.1.5:8484",
            "http://media.example.org",
            "https://media.example.org/path",
            "https://user@media.example.org",
            "https://media.example.org:0",
            "https://",
            "ftp://media.example.org",
        ] {
            assert!(!valid_remote_url(bad), "{bad}");
        }

        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let patch = |url: &str| {
            request(
                "PATCH",
                "/api/v1/settings",
                Some(&owner),
                json!({"remote_url": url}),
            )
        };
        let (status, _) = send(&app, patch("http://192.168.1.5:8484")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(&app, patch(" https://media.example.org/ ")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, settings) = send(
            &app,
            request("GET", "/api/v1/settings", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(settings["remote_url"], "https://media.example.org");

        let me = || request("GET", "/api/v1/me", Some(&owner), json!(null));
        let (_, body) = send(&app, me()).await;
        assert_eq!(body["remote_url"], Value::Null);
        state
            .with_store(|s| s.set_remote_access(true))
            .unwrap()
            .unwrap();
        let (_, body) = send(&app, me()).await;
        assert_eq!(body["remote_url"], "https://media.example.org");

        let (status, _) = send(&app, patch("")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, body) = send(&app, me()).await;
        assert_eq!(body["remote_url"], Value::Null);
    }

    /// #41: an invitation made at home names the address from outside, so a person elsewhere can
    /// open it; without remote access it keeps the address the page was opened with.
    #[tokio::test]
    async fn invitation_links_name_the_address_from_outside() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let invite = || {
            let mut req = request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "watch_only"}),
            );
            req.headers_mut()
                .insert("host", "192.168.1.10:8484".parse().unwrap());
            req
        };
        let (status, body) = send(&app, invite()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let token = body["token"].as_str().unwrap();
        assert_eq!(
            body["url"],
            format!("http://192.168.1.10:8484/invite/{token}")
        );
        assert_eq!(
            body["app_link"],
            format!("symmedia://invite?server=http%3A//192.168.1.10%3A8484&token={token}")
        );
        assert_eq!(body["reachable_from_outside"], false);

        let (status, _) = send(
            &app,
            request(
                "PATCH",
                "/api/v1/settings",
                Some(&owner),
                json!({"remote_url": "https://media.example.org:8443"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        // An address alone does not count while remote access is off.
        let (_, body) = send(&app, invite()).await;
        assert_eq!(body["reachable_from_outside"], false);
        assert!(
            body["url"]
                .as_str()
                .unwrap()
                .starts_with("http://192.168.1.10:8484/")
        );

        state
            .with_store(|s| s.set_remote_access(true))
            .unwrap()
            .unwrap();
        let (status, body) = send(&app, invite()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let token = body["token"].as_str().unwrap();
        assert_eq!(
            body["url"],
            format!("https://media.example.org:8443/invite/{token}")
        );
        assert_eq!(
            body["app_link"],
            format!("symmedia://invite?server=https%3A//media.example.org%3A8443&token={token}")
        );
        assert!(
            body["qr"]
                .as_str()
                .unwrap()
                .starts_with("data:image/svg+xml")
        );
        assert_eq!(body["reachable_from_outside"], true);
    }

    /// R26: from outside the home network only accounts with the right to watch away from home
    /// get through, and only while the server allows remote access.
    #[tokio::test]
    async fn outside_requests_need_the_remote_right() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let from = |ip: [u8; 4], headers: &[(&'static str, &'static str)]| {
            let mut r = request("GET", "/api/v1/me", Some(&owner), json!(null));
            r.extensions_mut()
                .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                    ip, 5000,
                ))));
            for (name, value) in headers {
                r.headers_mut()
                    .insert(*name, HeaderValue::from_static(value));
            }
            r
        };
        // Remote access off: nobody from outside, the home network still works.
        let (status, body) = send(&app, from([203, 0, 113, 9], &[])).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "remote_not_allowed");
        let (status, _) = send(&app, from([100, 101, 1, 2], &[])).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "a tailnet address is outside"
        );
        let via_proxy = [("x-forwarded-proto", "https")];
        let (status, _) = send(&app, from([172, 18, 0, 1], &via_proxy)).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "a proxy without client address"
        );
        let (status, _) = send(&app, from([192, 168, 178, 20], &[])).await;
        assert_eq!(status, StatusCode::OK);
        // Remote access on: the owner's right applies again.
        state
            .with_store(|s| s.set_remote_access(true))
            .unwrap()
            .unwrap();
        let (status, _) = send(&app, from([203, 0, 113, 9], &[])).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// D50: remote access only when every management account has a second factor.
    #[tokio::test]
    async fn second_factor_and_remote_access() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;

        let enable = json!({"remote_access_enabled": true});
        let (status, body) = send(
            &app,
            request("PATCH", "/api/v1/settings", Some(&owner), enable.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["details"]["accounts"], json!(["Daniel"]));

        let (status, setup) = send(
            &app,
            request("POST", "/api/v1/me/totp/setup", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            setup["otpauth_uri"]
                .as_str()
                .unwrap()
                .starts_with("otpauth://totp/Symaira%20Media:Daniel?")
        );
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/totp/confirm",
                Some(&owner),
                json!({"code": "000000x"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let code = current_code(&state, 1, true);
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/totp/confirm",
                Some(&owner),
                json!({"code": code}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, _) = send(
            &app,
            request("PATCH", "/api/v1/settings", Some(&owner), enable),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, settings) = send(
            &app,
            request("GET", "/api/v1/settings", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(settings["remote_access_enabled"], true);

        // Login now needs the code; the confirming code cannot be replayed.
        let creds = json!({"name": "Daniel", "password": "geheim123"});
        let (status, body) = send(&app, request("POST", "/api/v1/auth/login", None, creds)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "second_factor_required");
        let replay = json!({"name": "Daniel", "password": "geheim123", "totp": code});
        let (status, _) = send(&app, request("POST", "/api/v1/auth/login", None, replay)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Management rights cannot be invited or disabled while remote access is on.
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "co_admin"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "second_factor_missing");
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "family"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/totp/disable",
                Some(&owner),
                json!({"code": "123456"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "second_factor_required");

        // Guests see the remote right now that the server allows it.
        let (_, me) = send(
            &app,
            request("GET", "/api/v1/me", Some(&owner), json!(null)),
        )
        .await;
        assert!(
            me["permissions"]["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("remote"))
        );
    }

    /// D22, D49: child profiles lose rights; leaving them needs a PIN.
    #[tokio::test]
    async fn profiles_and_child_lock() {
        let (_dir, state) = state();
        let app = router(state);
        let owner = owner_token(&app).await;

        let (_, list) = send(
            &app,
            request("GET", "/api/v1/profiles", Some(&owner), json!(null)),
        )
        .await;
        let adult = list["profiles"][0]["id"].as_i64().unwrap();
        assert_eq!(list["active_profile_id"], adult);

        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Ada", "is_child": true, "max_age": 6, "pin": "12a"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Ada", "is_child": true, "max_age": 6}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let kid = created["id"].as_i64().unwrap();
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Ada"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{kid}/switch"),
                Some(&owner),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, me) = send(
            &app,
            request("GET", "/api/v1/me", Some(&owner), json!(null)),
        )
        .await;
        let rights = me["permissions"]["rights"].as_array().unwrap();
        assert!(rights.contains(&json!("play")) && !rights.contains(&json!("users.manage")));
        assert_eq!(me["permissions"]["max_age"], 6);

        // The child cannot manage anything, not even profiles.
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/accounts", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Hack"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let back = format!("/api/v1/profiles/{adult}/switch");
        let (status, body) = send(&app, request("POST", &back, Some(&owner), json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["details"]["reason"], "pin_required");
        let (status, _) = send(
            &app,
            request(
                "POST",
                &back,
                Some(&owner),
                json!({"password": "falsch123"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = send(
            &app,
            request(
                "POST",
                &back,
                Some(&owner),
                json!({"password": "geheim123"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/profiles/{kid}"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, body) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/profiles/{adult}"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "last_profile");
    }

    #[tokio::test]
    async fn child_profile_cannot_escape_via_account_actions_or_looser_child_profile() {
        let (_dir, st) = state();
        let app = router(st.clone());
        let owner = owner_token(&app).await;
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/profiles", Some(&owner), json!(null)),
        )
        .await;
        let adult = list["profiles"][0]["id"].as_i64().unwrap();

        let (s, kid) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Ada", "is_child": true, "max_age": 6}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let kid = kid["id"].as_i64().unwrap();

        let (s, teen) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Teen", "is_child": true, "max_age": 16}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let teen = teen["id"].as_i64().unwrap();

        // Also seed a non-owner household account with a child profile to test DELETE /api/v1/me.
        let (member_tok, member_id) = st
            .with_store(|s| {
                let id = s
                    .create_account(
                        "Member",
                        AccountKind::Household,
                        &auth::hash_password("geheim123").unwrap(),
                        &Template::WatchOnly.permission_set(),
                    )
                    .unwrap();
                let mkid = s
                    .create_profile(id, "Mini", true, Some(6), None)
                    .unwrap()
                    .unwrap();
                let tok = auth::new_token().unwrap();
                s.create_session(id, &tok).unwrap();
                s.set_session_profile(&tok, mkid).unwrap();
                (tok, id)
            })
            .unwrap();

        // Switch owner session into child profile (max_age 6).
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{kid}/switch"),
                Some(&owner),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // Child cannot mint pairing codes or agent keys (both would escape child restrictions).
        let (s, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/pairing-codes",
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/agent-keys",
                Some(&owner),
                json!({"name": "escape"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = send(
            &app,
            request("POST", "/api/v1/me/totp/setup", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = send(
            &app,
            request(
                "PATCH",
                "/api/v1/me",
                Some(&owner),
                json!({"advanced_ui": true}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = send(
            &app,
            request("GET", "/api/v1/me/devices", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Verify no side effects were persisted for the rejected actions.
        st.with_store(|s| {
            let codes: i64 = s
                .conn()
                .query_row("SELECT COUNT(*) FROM pairing_code", [], |r| r.get(0))
                .unwrap();
            assert_eq!(codes, 0);
            assert!(s.agent_keys(1).unwrap().is_empty());
        })
        .unwrap();

        // Child (6+) cannot jump into Teen (16+) without unlocking.
        let (s, body) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{teen}/switch"),
                Some(&owner),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["details"]["reason"], "pin_required");

        // Child in non-owner account cannot delete the parent's account.
        let (s, _) = send(
            &app,
            request("DELETE", "/api/v1/me", Some(&member_tok), json!(null)),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let still_there = st
            .with_store(|s| s.list_accounts().unwrap().iter().any(|a| a.id == member_id))
            .unwrap();
        assert!(
            still_there,
            "account must still exist after rejected delete"
        );

        // Positive case: after unlocking back to the adult profile, account actions work normally.
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{adult}/switch"),
                Some(&owner),
                json!({"password": "geheim123"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/pairing-codes",
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/agent-keys",
                Some(&owner),
                json!({"name": "allowed"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn history_consent_is_visible_to_admins() {
        let (_dir, state) = state();
        let app = router(state);
        let owner = owner_token(&app).await;
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/accounts", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(list["accounts"][0]["history_visible_to_admin"], false);
        let (status, _) = send(
            &app,
            request(
                "PATCH",
                "/api/v1/me",
                Some(&owner),
                json!({"history_visible_to_admin": true}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/accounts", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(list["accounts"][0]["history_visible_to_admin"], true);
        assert_eq!(list["accounts"][0]["totp_enabled"], false);
    }

    /// Phase 4: create, scan, rescan, and the library filter for a restricted account (R51).
    #[cfg(unix)]
    #[tokio::test]
    async fn library_scan_and_scope() {
        let tools = tempfile::tempdir().unwrap();
        let (_dir, state) = state();
        let state = state.with_ffprobe(fake_ffprobe(tools.path()));
        let app = router(state.clone());
        let owner = owner_token(&app).await;

        let media = tempfile::tempdir().unwrap();
        let films = media.path().join("Filme");
        let kids = media.path().join("Kinder");
        std::fs::create_dir_all(films.join("Sub")).unwrap();
        std::fs::create_dir_all(&kids).unwrap();
        std::fs::write(films.join("A (2020).mkv"), b"a").unwrap();
        std::fs::write(films.join("Sub/broken.mkv"), b"b").unwrap();
        std::fs::write(films.join("cover.jpg"), b"c").unwrap();
        std::fs::write(kids.join("Kinderfilm.mp4"), b"k").unwrap();

        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "X", "kind": "movie", "path": "relativ"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "X", "kind": "movie", "path": "/nonexistent/x"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "X", "kind": "movie", "path": films, "required_languages": ["de"]}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, created) = send(
            &app,
            request("POST", "/api/v1/libraries", Some(&owner), json!({"name": "Filme", "kind": "movie", "path": films, "required_languages": ["ger"]})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let films_id = created["id"].as_i64().unwrap();
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Filme2", "kind": "movie", "path": films}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "library_exists");
        let (_, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Kinder", "kind": "movie", "path": kids}),
            ),
        )
        .await;
        let kids_id = created["id"].as_i64().unwrap();

        let report = testing::scan(&app, &state, &owner, films_id).await;
        assert_eq!(report["added"], 2);
        assert_eq!(report["failed"][0]["path"], "Sub/broken.mkv");
        assert!(
            report["failed"][0]["error"]
                .as_str()
                .unwrap()
                .contains("Invalid data")
        );

        let (_, files) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/libraries/{films_id}/files"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        let ok = &files["files"][0];
        assert_eq!(ok["rel_path"], "A (2020).mkv");
        assert_eq!(ok["streams"][1]["language"], "ger");
        assert_eq!(ok["streams"][2]["channels"], 6);
        assert!(files["files"][1]["probe_error"].is_string());

        // Unchanged files are skipped, failed probes retried, deleted files leave the index.
        std::fs::remove_file(films.join("A (2020).mkv")).unwrap();
        let report = testing::scan(&app, &state, &owner, films_id).await;
        assert_eq!(report["removed"], 1);
        assert_eq!(report["updated"], 1);
        assert_eq!(report["unchanged"], 0);
        testing::scan(&app, &state, &owner, kids_id).await;

        // A co-admin limited to the children's library sees nothing else anywhere.
        let mut set = Template::CoAdmin.permission_set();
        set.libraries = symmedia_domain::permissions::Libraries::Only([kids_id].into());
        let id = state
            .with_store(|s| s.create_account("Ida", AccountKind::Household, "x", &set))
            .unwrap()
            .unwrap();
        let limited = auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(id, &limited))
            .unwrap()
            .unwrap();
        let (_, libs) = send(
            &app,
            request("GET", "/api/v1/libraries", Some(&limited), json!(null)),
        )
        .await;
        assert_eq!(libs["libraries"].as_array().unwrap().len(), 1);
        assert_eq!(libs["libraries"][0]["name"], "Kinder");
        let (status, _) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/libraries/{films_id}/files"),
                Some(&limited),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let scan = format!("/api/v1/libraries/{films_id}/scan");
        let (status, _) = send(&app, request("POST", &scan, Some(&limited), json!(null))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, unmatched) = send(
            &app,
            request(
                "GET",
                "/api/v1/files/unmatched",
                Some(&limited),
                json!(null),
            ),
        )
        .await;
        let paths: Vec<&str> = unmatched["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["rel_path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, vec!["Kinderfilm.mp4"]);

        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/libraries/{films_id}"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(
            films.join("Sub/broken.mkv").exists(),
            "deleting a library never deletes files"
        );
    }
}
