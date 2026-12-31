//! Central authorization: every route declares its access; undeclared routes are denied (ADR 0011).

use axum::extract::{MatchedPath, Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use symmedia_domain::permissions::Permission;

use crate::accounts::Caller;
use crate::agents;
use crate::api::ApiError;
use crate::auth;
use crate::devices;
use crate::server::AppState;
use crate::web;

pub const SESSION_COOKIE: &str = "symmedia_session";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Public,
    Authenticated,
    Requires(Permission),
    /// At least one of the rights; the handler checks which one the request needs.
    AnyOf(&'static [Permission]),
}

/// The single source of truth for route access. Method, axum path pattern, access.
pub const ROUTES: &[(&str, &str, Access)] = &[
    ("GET", "/api/v1/health", Access::Public),
    ("GET", "/api/v1/discovery", Access::Public),
    ("GET", "/api/v1/setup/state", Access::Public),
    ("POST", "/api/v1/setup/owner", Access::Public),
    ("POST", "/api/v1/auth/login", Access::Public),
    // App pairing (M3): code from the web or name and password; devices then watch and request.
    ("POST", "/api/v1/auth/pair", Access::Public),
    ("POST", "/api/v1/me/pairing-codes", Access::Authenticated),
    ("GET", "/api/v1/me/devices", Access::Authenticated),
    ("DELETE", "/api/v1/me/devices/{key}", Access::Authenticated),
    ("POST", "/api/v1/auth/logout", Access::Authenticated),
    ("GET", "/api/v1/me", Access::Authenticated),
    // Device login by QR (M5 phase 1): the device asks and polls with its secret; only a person
    // in a web session approves (device tokens and agent keys are not let through).
    ("POST", "/api/v1/auth/device-requests", Access::Public),
    ("GET", "/api/v1/auth/device-requests/{key}", Access::Public),
    (
        "POST",
        "/api/v1/auth/device-requests/approve",
        Access::Authenticated,
    ),
    (
        "POST",
        "/api/v1/auth/device-requests/deny",
        Access::Authenticated,
    ),
    (
        "GET",
        "/api/v1/permission-templates",
        Access::Requires(Permission::UsersManage),
    ),
    ("GET", "/api/v1/invitations", USERS_MANAGE),
    ("POST", "/api/v1/invitations", USERS_MANAGE),
    ("GET", "/api/v1/invitations/{key}", Access::Public),
    ("DELETE", "/api/v1/invitations/{key}", USERS_MANAGE),
    ("POST", "/api/v1/invitations/{key}/accept", Access::Public),
    ("GET", "/api/v1/accounts", USERS_MANAGE),
    ("PATCH", "/api/v1/accounts/{key}", USERS_MANAGE),
    ("DELETE", "/api/v1/accounts/{key}", USERS_MANAGE),
    ("POST", "/api/v1/accounts/{key}/disable", USERS_MANAGE),
    ("POST", "/api/v1/accounts/{key}/enable", USERS_MANAGE),
    ("PATCH", "/api/v1/me", Access::Authenticated),
    ("POST", "/api/v1/me/totp/setup", Access::Authenticated),
    ("POST", "/api/v1/me/totp/confirm", Access::Authenticated),
    ("POST", "/api/v1/me/totp/disable", Access::Authenticated),
    ("GET", "/api/v1/profiles", Access::Authenticated),
    (
        "POST",
        "/api/v1/profiles",
        Access::Requires(Permission::ProfilesManage),
    ),
    (
        "DELETE",
        "/api/v1/profiles/{key}",
        Access::Requires(Permission::ProfilesManage),
    ),
    (
        "PATCH",
        "/api/v1/profiles/{key}",
        Access::Requires(Permission::ProfilesManage),
    ),
    (
        "POST",
        "/api/v1/profiles/{key}/switch",
        Access::Authenticated,
    ),
    ("GET", "/api/v1/settings", SERVER_MANAGE),
    ("PATCH", "/api/v1/settings", SERVER_MANAGE),
    (
        "GET",
        "/api/v1/libraries",
        Access::Requires(Permission::Play),
    ),
    ("POST", "/api/v1/libraries", LIBRARY_EDIT),
    ("POST", "/api/v1/libraries/media-folder", LIBRARY_EDIT),
    ("DELETE", "/api/v1/libraries/{key}", LIBRARY_EDIT),
    ("POST", "/api/v1/libraries/{key}/scan", LIBRARY_EDIT),
    ("GET", "/api/v1/libraries/{key}/files", LIBRARY_EDIT),
    ("GET", "/api/v1/files/unmatched", LIBRARY_EDIT),
    ("POST", "/api/v1/libraries/{key}/match", LIBRARY_EDIT),
    ("POST", "/api/v1/files/{key}/match", LIBRARY_EDIT),
    ("DELETE", "/api/v1/files/{key}/match", LIBRARY_EDIT),
    ("POST", "/api/v1/playback", PLAY),
    ("DELETE", "/api/v1/playback/{key}", Access::Authenticated),
    ("PUT", "/api/v1/progress", PLAY),
    ("GET", "/api/v1/continue", PLAY),
    ("DELETE", "/api/v1/continue/{key}", PLAY),
    ("PUT", "/api/v1/files/{key}/watched", PLAY),
    ("DELETE", "/api/v1/files/{key}/watched", PLAY),
    // Watching together across profiles of the same account (issue #77).
    ("POST", "/api/v1/together", PLAY),
    ("DELETE", "/api/v1/together/{key}", PLAY),
    ("GET", "/api/v1/together/current", PLAY),
    // Multi-device household watch sessions (issue #78).
    ("POST", "/api/v1/watch-sessions", PLAY),
    ("POST", "/api/v1/watch-sessions/{key}/join", PLAY),
    ("GET", "/api/v1/watch-sessions/{key}", PLAY),
    ("PUT", "/api/v1/watch-sessions/{key}", PLAY),
    ("DELETE", "/api/v1/watch-sessions/{key}", PLAY),
    // Guest QR join and guest foreign views (issue #79); excluded from agent keys.
    ("POST", "/api/v1/watch-sessions/{key}/guests", PLAY),
    ("GET", "/api/v1/watch-sessions/{key}/invite", PLAY),
    ("GET", "/api/v1/foreign-views", PLAY),
    ("POST", "/api/v1/foreign-views/{key}/resume", PLAY),
    // Shared history, stars and watchlist of the active profile (M4 phase 1, R16).
    ("GET", "/api/v1/history", PLAY),
    ("PUT", "/api/v1/titles/{key}/stars", PLAY),
    ("DELETE", "/api/v1/titles/{key}/stars", PLAY),
    ("PUT", "/api/v1/titles/{key}/review", PLAY),
    ("GET", "/api/v1/watchlist", PLAY),
    ("PUT", "/api/v1/watchlist/{key}", PLAY),
    ("DELETE", "/api/v1/watchlist/{key}", PLAY),
    // "Was gucken wir heute?" for profiles of the own account (M4 phase 3, R17).
    ("GET", "/api/v1/tonight", PLAY),
    // Per-media area page with genres, titles, "for you" and "popular" (D95, issue #76).
    ("GET", "/api/v1/areas/{key}", PLAY),
    // Provider history imports of the self-build app (M4 phase 2, ADR 0005).
    ("POST", "/api/v1/history/imports", PLAY),
    ("GET", "/api/v1/history/providers", PLAY),
    ("GET", "/api/v1/history/unmatched", PLAY),
    ("POST", "/api/v1/history/unmatched/{key}/match", PLAY),
    ("POST", "/api/v1/history/manual", PLAY),
    ("DELETE", "/api/v1/history/manual/{key}", PLAY),
    // Playback token in the path is checked by the handler on every segment.
    ("GET", "/api/v1/stream/{key}/{name}", Access::Public),
    // Books (Stufe 2): opening needs the right to play; the token routes check it per request.
    ("POST", "/api/v1/files/{key}/open", PLAY),
    ("GET", "/api/v1/book/{key}/file", Access::Public),
    ("GET", "/api/v1/book/{key}/epub/{*path}", Access::Public),
    ("GET", "/api/v1/titles/{key}/reading", PLAY),
    ("PUT", "/api/v1/titles/{key}/reading", PLAY),
    // Highlights, notes and bookmarks (Leser nativ, D91): device tokens sync them.
    ("GET", "/api/v1/titles/{key}/annotations", PLAY),
    ("PUT", "/api/v1/titles/{key}/annotations/{uuid}", PLAY),
    // A book file into the library; agents propose, people and devices add (D91).
    (
        "POST",
        "/api/v1/books",
        Access::Requires(Permission::RequestBook),
    ),
    // A cover beside a book file: same right as adding the book.
    (
        "PUT",
        "/api/v1/books/{key}/cover",
        Access::Requires(Permission::RequestBook),
    ),
    ("GET", "/api/v1/titles", PLAY),
    ("GET", "/api/v1/titles/{key}", PLAY),
    (
        "POST",
        "/api/v1/titles/{key}/replace-quality",
        LIBRARY_DELETE,
    ),
    ("GET", "/api/v1/people/{qid}/photo", PLAY),
    // A person's titles: library titles for everyone who may play, the rest with `discover`.
    ("GET", "/api/v1/people/{qid}/titles", PLAY),
    // Cover art: same visibility as the title itself (library and age filter); 404 otherwise.
    ("GET", "/api/v1/titles/{key}/artwork/{kind}", PLAY),
    // Manual age of a title: a parental decision (R14).
    (
        "PUT",
        "/api/v1/titles/{key}/age",
        Access::Requires(Permission::ProfilesManage),
    ),
    (
        "DELETE",
        "/api/v1/titles/{key}/age",
        Access::Requires(Permission::ProfilesManage),
    ),
    ("GET", "/api/v1/fs/dirs", LIBRARY_EDIT),
    // Agent keys (R20) and the command core (ADR 0003).
    ("GET", "/api/v1/me/agent-keys", Access::Authenticated),
    ("POST", "/api/v1/me/agent-keys", Access::Authenticated),
    (
        "DELETE",
        "/api/v1/me/agent-keys/{key}",
        Access::Authenticated,
    ),
    (
        "GET",
        "/api/v1/discover",
        Access::Requires(Permission::Discover),
    ),
    (
        "GET",
        "/api/v1/discover/artwork/{kind}/{key}",
        Access::Requires(Permission::Discover),
    ),
    (
        "GET",
        "/api/v1/discover/facts",
        Access::Requires(Permission::Discover),
    ),
    // The trailer button next to Play, on title pages and Discover previews (D105).
    (
        "GET",
        "/api/v1/trailer",
        Access::AnyOf(&[Permission::Play, Permission::Discover]),
    ),
    (
        "GET",
        "/api/v1/series/{key}/episodes",
        Access::Requires(Permission::RequestSeries),
    ),
    ("GET", "/api/v1/activity", Access::Authenticated),
    ("POST", "/api/v1/wanted", REQUEST),
    ("GET", "/api/v1/wanted", Access::Authenticated),
    // Watch now (D108): films wished without approval; the handler checks the request right.
    ("POST", "/api/v1/watch-now", WATCH_NOW),
    ("GET", "/api/v1/watch-now/{key}", WATCH_NOW),
    ("DELETE", "/api/v1/watch-now/{key}", WATCH_NOW),
    ("POST", "/api/v1/watch-now/{key}/keep", WATCH_NOW),
    ("GET", "/api/v1/requests", Access::Authenticated),
    (
        "POST",
        "/api/v1/requests/{key}/approve",
        Access::Requires(Permission::Approve),
    ),
    (
        "POST",
        "/api/v1/requests/{key}/reject",
        Access::Requires(Permission::Approve),
    ),
    ("GET", "/api/v1/commands", LIBRARY_EDIT),
    ("POST", "/api/v1/commands", LIBRARY_EDIT),
    ("GET", "/api/v1/commands/{key}", LIBRARY_EDIT),
    ("POST", "/api/v1/commands/{key}/approve", LIBRARY_EDIT),
    ("POST", "/api/v1/commands/{key}/reject", LIBRARY_EDIT),
    // Acquisition rules and decisions (M2a phase 3); management only in the web session (D34).
    ("GET", "/api/v1/device-profiles", ACQUISITION),
    ("POST", "/api/v1/device-profiles", ACQUISITION),
    ("PUT", "/api/v1/device-profiles/{key}", ACQUISITION),
    ("DELETE", "/api/v1/device-profiles/{key}", ACQUISITION),
    ("GET", "/api/v1/quality-profiles", ACQUISITION),
    ("POST", "/api/v1/quality-profiles", ACQUISITION),
    ("PUT", "/api/v1/quality-profiles/{key}", ACQUISITION),
    (
        "PUT",
        "/api/v1/libraries/{key}/quality-profile",
        ACQUISITION,
    ),
    ("POST", "/api/v1/decisions/preview", ACQUISITION),
    ("GET", "/api/v1/decisions", ACQUISITION),
    ("GET", "/api/v1/blocklist", ACQUISITION),
    ("POST", "/api/v1/blocklist", ACQUISITION),
    ("DELETE", "/api/v1/blocklist/{key}", ACQUISITION),
    // Indexers (M2a phase 4): keys never leave the secret store.
    ("GET", "/api/v1/indexers", ACQUISITION),
    ("POST", "/api/v1/indexers", ACQUISITION),
    ("PUT", "/api/v1/indexers/{key}", ACQUISITION),
    ("DELETE", "/api/v1/indexers/{key}", ACQUISITION),
    ("POST", "/api/v1/indexers/{key}/test", ACQUISITION),
    ("POST", "/api/v1/indexers/{key}/resume", ACQUISITION),
    // Direct book sources (D93): domain and account of the operator, off by default, password
    // only in the secret store. Agents read the list without secrets, people manage it.
    ("GET", "/api/v1/eapi-sources", ACQUISITION),
    ("POST", "/api/v1/eapi-sources", ACQUISITION),
    ("PATCH", "/api/v1/eapi-sources/{key}", ACQUISITION),
    ("DELETE", "/api/v1/eapi-sources/{key}", ACQUISITION),
    ("POST", "/api/v1/eapi-sources/{key}/test", ACQUISITION),
    ("POST", "/api/v1/wanted/{key}/search", ACQUISITION),
    // Download ways and queue (M2a phase 5, ADR 0010).
    ("GET", "/api/v1/download-clients", ACQUISITION),
    ("POST", "/api/v1/download-clients", ACQUISITION),
    ("PUT", "/api/v1/download-clients/{key}", ACQUISITION),
    ("DELETE", "/api/v1/download-clients/{key}", ACQUISITION),
    ("POST", "/api/v1/download-clients/{key}/test", ACQUISITION),
    ("GET", "/api/v1/usenet-servers", ACQUISITION),
    ("POST", "/api/v1/usenet-servers", ACQUISITION),
    ("PUT", "/api/v1/usenet-servers/{key}", ACQUISITION),
    ("DELETE", "/api/v1/usenet-servers/{key}", ACQUISITION),
    ("POST", "/api/v1/usenet-servers/{key}/test", ACQUISITION),
    ("PUT", "/api/v1/acquisition/settings", ACQUISITION),
    ("GET", "/api/v1/queue", ACQUISITION),
    ("DELETE", "/api/v1/queue/{key}", ACQUISITION),
    ("PATCH", "/api/v1/queue/{key}", ACQUISITION),
    ("POST", "/api/v1/decisions/{key}/grab", ACQUISITION),
    // A rejected release grabbed anyway (command `grab`, issue #100); a person only, agents
    // propose through /api/v1/commands.
    ("POST", "/api/v1/decisions/{key}/override", ACQUISITION),
    // Importer (M2a phase 8, R07): previews and takeover only in a session.
    ("GET", "/api/v1/importer/previews", ACQUISITION),
    ("POST", "/api/v1/importer/previews", ACQUISITION),
    ("DELETE", "/api/v1/importer/previews/{key}", ACQUISITION),
    ("POST", "/api/v1/importer/previews/{key}/apply", ACQUISITION),
    // Takeover from Audiobookshelf (Stufe 2 phase 7): read only towards ABS, human session only.
    ("GET", "/api/v1/audiobookshelf", ACQUISITION),
    ("POST", "/api/v1/audiobookshelf", ACQUISITION),
    ("PUT", "/api/v1/audiobookshelf/{key}", ACQUISITION),
    ("DELETE", "/api/v1/audiobookshelf/{key}", ACQUISITION),
    ("POST", "/api/v1/audiobookshelf/{key}/read", ACQUISITION),
    (
        "PUT",
        "/api/v1/audiobookshelf/{key}/users/{user}",
        ACQUISITION,
    ),
    (
        "POST",
        "/api/v1/audiobookshelf/{key}/libraries",
        ACQUISITION,
    ),
    ("POST", "/api/v1/audiobookshelf/{key}/import", ACQUISITION),
    // Cleanup, journal, trash and foreign history (M2a phase 7, ADR 0004, R38).
    ("GET", "/api/v1/retention/rules", LIBRARY_DELETE),
    ("POST", "/api/v1/retention/rules", LIBRARY_DELETE),
    ("PUT", "/api/v1/retention/rules/{key}", LIBRARY_DELETE),
    ("DELETE", "/api/v1/retention/rules/{key}", LIBRARY_DELETE),
    ("POST", "/api/v1/retention/rules/{key}/run", LIBRARY_DELETE),
    ("GET", "/api/v1/retention/preview", LIBRARY_DELETE),
    ("GET", "/api/v1/trash", LIBRARY_DELETE),
    ("POST", "/api/v1/trash/{key}/restore", LIBRARY_DELETE),
    ("GET", "/api/v1/journal", LIBRARY_DELETE),
    ("PUT", "/api/v1/titles/{key}/keep", LIBRARY_DELETE),
    // Removing a title from the disk, from the app too (command `remove`, own profile forgotten
    // on request); a person only, agents propose through /api/v1/commands.
    ("POST", "/api/v1/titles/{key}/remove", LIBRARY_DELETE),
    ("GET", "/api/v1/foreign-servers", LIBRARY_DELETE),
    ("POST", "/api/v1/foreign-servers", LIBRARY_DELETE),
    ("PUT", "/api/v1/foreign-servers/{key}", LIBRARY_DELETE),
    ("DELETE", "/api/v1/foreign-servers/{key}", LIBRARY_DELETE),
    ("POST", "/api/v1/foreign-servers/{key}/sync", LIBRARY_DELETE),
    // Operation status for people and agents (phase 9): adapters, errors, rules, events.
    ("GET", "/api/v1/status", ACQUISITION),
    ("GET", "/api/v1/services", SERVER_MANAGE),
    ("GET", "/api/v1/errors", ACQUISITION),
    ("GET", "/api/v1/rules", ACQUISITION),
    ("GET", "/api/v1/events", ACQUISITION),
    // Web pages (phase 8): same table, same middleware; failures render as pages.
    ("GET", "/", PLAY),
    ("GET", "/setup", Access::Public),
    ("GET", "/setup/libraries", LIBRARY_EDIT),
    ("GET", "/setup/acquisition", ACQUISITION),
    ("GET", "/login", Access::Public),
    ("GET", "/invite/{key}", Access::Public),
    ("GET", "/titles/{key}", PLAY),
    ("GET", "/tonight", PLAY),
    ("GET", "/history", PLAY),
    ("GET", "/watchlist", PLAY),
    ("GET", "/watch/{key}", PLAY),
    ("GET", "/read/{key}", PLAY),
    ("GET", "/listen/{key}", PLAY),
    ("GET", "/account", Access::Authenticated),
    ("GET", "/link", Access::Authenticated),
    ("GET", "/manage/libraries", LIBRARY_EDIT),
    ("GET", "/manage/accounts", USERS_MANAGE),
    ("GET", "/manage/server", SERVER_MANAGE),
    // Asks the saved address from outside who answers there (#36); the handler does so for the
    // owner only.
    ("POST", "/manage/server", SERVER_MANAGE),
    ("GET", "/manage/services", SERVER_MANAGE),
    ("GET", "/discover", Access::Requires(Permission::Discover)),
    ("GET", "/watch-now/{key}", WATCH_NOW),
    ("GET", "/requests", Access::Authenticated),
    ("GET", "/manage/acquisition", ACQUISITION),
    ("GET", "/manage/cleanup", LIBRARY_DELETE),
    // Proposals to decide (#80): the right of the commands routes; the kind's right filters.
    ("GET", "/manage/proposals", LIBRARY_EDIT),
    ("GET", "/manage/import", ACQUISITION),
    ("GET", "/assets/{name}", Access::Public),
    // Keep last: the rights-matrix test deletes the calling account here.
    ("DELETE", "/api/v1/me", Access::Authenticated),
];

const USERS_MANAGE: Access = Access::Requires(Permission::UsersManage);
const SERVER_MANAGE: Access = Access::Requires(Permission::ServerManage);
const LIBRARY_EDIT: Access = Access::Requires(Permission::LibraryEdit);
const LIBRARY_DELETE: Access = Access::Requires(Permission::LibraryDelete);
const PLAY: Access = Access::Requires(Permission::Play);
const ACQUISITION: Access = Access::Requires(Permission::AcquisitionManage);
/// Films and episodes; the handler checks the right of the kind asked for.
const WATCH_NOW: Access =
    Access::AnyOf(&[Permission::RequestAutoMovie, Permission::RequestAutoSeries]);
const REQUEST: Access = Access::AnyOf(&[
    Permission::RequestMovie,
    Permission::RequestSeries,
    Permission::RequestBook,
]);

/// Account-level management and credential routes closed to child profiles (R14, D22).
/// Allowing a child profile to mint pairing codes or agent keys would escape child restrictions;
/// TOTP, device revocation, account settings and account deletion are adult actions as well.
pub const CHILD_DENIED_ROUTES: &[(&str, &str)] = &[
    ("POST", "/api/v1/me/pairing-codes"),
    ("GET", "/api/v1/me/devices"),
    ("DELETE", "/api/v1/me/devices/{key}"),
    ("POST", "/api/v1/auth/device-requests/approve"),
    ("POST", "/api/v1/auth/device-requests/deny"),
    ("PATCH", "/api/v1/me"),
    ("DELETE", "/api/v1/me"),
    ("POST", "/api/v1/me/totp/setup"),
    ("POST", "/api/v1/me/totp/confirm"),
    ("POST", "/api/v1/me/totp/disable"),
    ("GET", "/api/v1/me/agent-keys"),
    ("POST", "/api/v1/me/agent-keys"),
    ("DELETE", "/api/v1/me/agent-keys/{key}"),
    ("GET", "/link"),
];

pub fn lookup(method: &str, path: &str) -> Option<Access> {
    ROUTES
        .iter()
        .find(|(m, p, _)| *m == method && *p == path)
        .map(|(_, _, access)| *access)
}

/// Raw session token of the request, from the cookie or a bearer header.
#[derive(Clone, Debug)]
pub struct SessionToken(pub String);

pub fn session_token(headers: &HeaderMap) -> Option<String> {
    if let Some(bearer) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return Some(bearer.trim().to_owned());
    }
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_owned())
        .filter(|value| !value.is_empty())
}

pub async fn authorize(
    State(state): State<AppState>,
    matched: Option<MatchedPath>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_owned();
    if !web::is_page(&path) {
        return match check(&state, matched, &mut request) {
            Ok(()) => next.run(request).await,
            Err(error) => error.into_response(),
        };
    }
    // Until the owner exists every page leads to the setup wizard (R39).
    if path != "/setup" && !path.starts_with("/assets/") {
        match state.with_store(|s| s.owner_exists()) {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return web::redirect("/setup"),
            _ => return ApiError::internal("store unavailable").into_response(),
        }
    }
    match check(&state, matched, &mut request) {
        Ok(()) => next.run(request).await,
        Err(error) if error.code() == "unauthenticated" => {
            let here = request.uri().path_and_query().map_or("/", |p| p.as_str());
            web::redirect(&format!("/login?next={}", encode_component(here)))
        }
        Err(error) => web::error_page(
            web::lang_for(&state, request.headers()),
            error.status(),
            error.code(),
        ),
    }
}

/// Percent-encodes everything except unreserved characters and `/`.
pub(crate) fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Whom a session token or agent key belongs to right now.
pub(crate) fn caller_of(state: &AppState, token: &str) -> Result<Option<Caller>, ApiError> {
    state
        .with_store(|s| {
            if token.starts_with(agents::TOKEN_PREFIX) {
                s.caller_for_agent_key(token, auth::now())
            } else {
                s.caller_for_token(token, auth::now())
            }
        })?
        .map_err(ApiError::internal)
}

fn check(
    state: &AppState,
    matched: Option<MatchedPath>,
    request: &mut Request,
) -> Result<(), ApiError> {
    let route = matched.as_ref().map_or("", |m| m.as_str()).to_owned();
    let route = route.as_str();
    let access = lookup(request.method().as_str(), route).ok_or_else(ApiError::forbidden)?;
    let token = session_token(request.headers());
    let caller = match &token {
        Some(token) => caller_of(state, token)?,
        None => None,
    };
    // Agent keys read and propose; everything else needs a person (R20, ADR 0003).
    if let Some(caller) = &caller
        && caller.agent_key.is_some()
        && access != Access::Public
        && !agents::agent_may_use(request.method().as_str(), route)
    {
        return Err(ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            "agent_not_allowed",
            "agent keys may only read and propose",
        ));
    }
    // Device tokens watch and request; managing stays in the web (D34).
    if let Some(caller) = &caller
        && let Some(device) = caller.device
    {
        if access != Access::Public && !devices::device_may_use(request.method().as_str(), route) {
            return Err(ApiError::new(
                axum::http::StatusCode::FORBIDDEN,
                "device_not_allowed",
                "this is managed in the web, not in the app",
            ));
        }
        state
            .with_store(|s| s.touch_device(device, auth::now()))?
            .map_err(ApiError::internal)?;
    }
    // Child profiles cannot manage the account, mint credentials or approve logins (R14, D22).
    if let Some(caller) = &caller
        && caller.is_child
        && access != Access::Public
        && CHILD_DENIED_ROUTES.contains(&(request.method().as_str(), route))
    {
        return Err(ApiError::forbidden());
    }
    // Away from home only with the right to watch from outside (R26, ADR 0011); turning remote
    // access off on the server removes that right from every account (`effective`).
    if let Some(caller) = &caller
        && access != Access::Public
        && !caller.effective.has(Permission::Remote)
    {
        let peer = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0.ip());
        if crate::playback::is_remote(peer, request.headers()) {
            return Err(ApiError::new(
                axum::http::StatusCode::FORBIDDEN,
                "remote_not_allowed",
                "this account may only use the server at home",
            ));
        }
    }
    match (access, &caller) {
        (Access::Public, _) => {}
        (_, None) => return Err(ApiError::unauthenticated()),
        (Access::Authenticated, Some(_)) => {}
        (Access::Requires(permission), Some(caller)) => {
            if !caller.effective.has(permission) {
                return Err(ApiError::forbidden());
            }
        }
        (Access::AnyOf(permissions), Some(caller)) => {
            if !permissions.iter().any(|p| caller.effective.has(*p)) {
                return Err(ApiError::forbidden());
            }
        }
    }
    if let Some(caller) = caller {
        request.extensions_mut().insert(caller);
        if let Some(token) = token {
            request.extensions_mut().insert(SessionToken(token));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn unknown_routes_have_no_access() {
        assert_eq!(lookup("GET", "/api/v1/unlisted"), None);
        assert_eq!(lookup("PUT", "/api/v1/me"), None);
        assert_eq!(lookup("GET", "/api/v1/me"), Some(Access::Authenticated));
    }

    #[test]
    fn next_parameter_is_encoded() {
        assert_eq!(
            encode_component("/titles/3?q=a b&x=1"),
            "/titles/3%3Fq%3Da%20b%26x%3D1"
        );
    }

    #[test]
    fn token_from_cookie_or_bearer() {
        let mut headers = HeaderMap::new();
        assert_eq!(session_token(&headers), None);
        headers.insert(
            "cookie",
            HeaderValue::from_static("a=b; symmedia_session=abc"),
        );
        assert_eq!(session_token(&headers).as_deref(), Some("abc"));
        headers.insert("authorization", HeaderValue::from_static("Bearer xyz"));
        assert_eq!(session_token(&headers).as_deref(), Some("xyz"));
    }
}
