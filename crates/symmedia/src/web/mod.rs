//! Server-rendered web UI (phase 8, D18). Pages read through the store within the caller's
//! library scope; every change goes through the JSON API from `app.js`, so authorization has
//! exactly one path (access::ROUTES lists pages and API routes alike).

pub mod acquisition;
mod assets;
mod books;
pub mod cleanup;
mod engines;
mod history;
pub mod i18n;
mod link;
mod manage;
mod pages;
pub mod proposals;
mod search_controls;
mod services;
pub mod takeover;
mod title_page;
mod tonight;
mod wishes;

use std::convert::Infallible;

use axum::Router;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use maud::{DOCTYPE, Html, html};
use serde_json::{Map, Value, json};
use symmedia_domain::permissions::Permission;

use crate::accounts::Caller;
use crate::server::AppState;
use crate::store::{Store, StoreError};
pub use i18n::{Lang, Texts};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(pages::library))
        .route("/setup", get(pages::setup))
        // Steps of the former three-step setup (before D76) lead to their management pages.
        .route(
            "/setup/libraries",
            get(|| async { Redirect::to("/manage/libraries") }),
        )
        .route(
            "/setup/acquisition",
            get(|| async { Redirect::to("/manage/acquisition") }),
        )
        .route("/login", get(pages::login))
        .route("/invite/{key}", get(pages::invite))
        .route("/titles/{key}", get(pages::title))
        .route("/tonight", get(tonight::page))
        .route("/history", get(history::history))
        .route("/watchlist", get(history::watchlist))
        .route("/watch/{key}", get(pages::watch))
        .route("/read/{key}", get(books::read))
        .route("/listen/{key}", get(books::listen))
        .route("/account", get(pages::account))
        .route("/link", get(link::page))
        .route("/manage/libraries", get(manage::libraries))
        .route("/manage/accounts", get(manage::accounts))
        .route(
            "/manage/server",
            get(manage::server).post(manage::check_address),
        )
        .route("/manage/services", get(services::page))
        .route("/discover", get(wishes::discover))
        .route("/watch-now/{key}", get(wishes::watch_now))
        .route("/manage/acquisition", get(acquisition::page))
        .route("/manage/cleanup", get(cleanup::page))
        .route("/manage/proposals", get(proposals::page))
        .route("/manage/import", get(takeover::page))
        .route("/requests", get(wishes::requests))
        .route("/assets/{name}", get(assets::asset))
}

/// True for browser pages, false for the JSON API.
pub fn is_page(path: &str) -> bool {
    !path.starts_with("/api/")
}

/// Request context of a page: language, texts, caller and state.
pub(crate) struct Ctx {
    pub lang: Lang,
    pub t: &'static Texts,
    pub caller: Option<Caller>,
    pub state: AppState,
    /// `http(s)://host` as the browser addressed this server, for links into the app (D74).
    pub origin: Option<String>,
    /// Country from the browser language, the setup's default (D76).
    pub region: Option<String>,
}

impl FromRequestParts<AppState> for Ctx {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Infallible> {
        let lang = lang_for(state, &parts.headers);
        Ok(Self {
            lang,
            t: lang.t(),
            caller: parts.extensions.get::<Caller>().cloned(),
            state: state.clone(),
            origin: crate::devices::request_origin(&parts.headers),
            region: i18n::region(&parts.headers),
        })
    }
}

pub(crate) fn lang_for(state: &AppState, headers: &HeaderMap) -> Lang {
    let server = state
        .with_store(|s| s.language())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| "en".into());
    Lang::detect(headers, &server)
}

/// An error page; carries the language because rendering happens outside the handler.
pub(crate) struct PageError {
    lang: Lang,
    status: StatusCode,
    code: &'static str,
}

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        error_page(self.lang, self.status, self.code)
    }
}

impl Ctx {
    pub fn err(&self, status: StatusCode, code: &'static str) -> PageError {
        PageError {
            lang: self.lang,
            status,
            code,
        }
    }

    pub fn not_found(&self) -> PageError {
        self.err(StatusCode::NOT_FOUND, "not_found")
    }

    /// Pages behind `Authenticated` or `Requires` always have a caller (access::authorize).
    pub fn caller(&self) -> Result<&Caller, PageError> {
        self.caller
            .as_ref()
            .ok_or_else(|| self.err(StatusCode::UNAUTHORIZED, "unauthenticated"))
    }

    pub fn has(&self, permission: Permission) -> bool {
        self.caller
            .as_ref()
            .is_some_and(|c| c.effective.has(permission))
    }

    /// Advanced view (D76): more navigation and sections, never more rights.
    pub fn advanced(&self) -> bool {
        self.caller.as_ref().is_some_and(|c| c.account.advanced_ui)
    }

    pub fn store<T>(
        &self,
        f: impl FnOnce(&mut Store) -> Result<T, StoreError>,
    ) -> Result<T, PageError> {
        match self.state.with_store(f) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => {
                let _ = symaira_core_log::default_logger().error(format!("web page: {e}"));
                Err(self.err(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
            }
            Err(_) => Err(self.err(StatusCode::INTERNAL_SERVER_ERROR, "internal")),
        }
    }
}

pub(crate) fn parse_id(ctx: &Ctx, key: &str) -> Result<i64, PageError> {
    key.parse().map_err(|_| ctx.not_found())
}

/// Sidebar destinations (GUIDELINES SHELL: 3 to 7 top-level entries).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Nav {
    Library,
    Libraries,
    Accounts,
    Server,
    Account,
    Discover,
    Requests,
    Acquisition,
    Cleanup,
    Takeover,
    Services,
    Proposals,
}

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
media-src 'self' blob:; worker-src 'self' blob:; connect-src 'self'; object-src 'none'; \
base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// HTML response with the security headers every page carries.
pub(crate) fn respond(status: StatusCode, markup: Html) -> Response {
    let mut response = (status, markup.into_string()).into_response();
    let headers = response.headers_mut();
    let set = |headers: &mut HeaderMap, name: header::HeaderName, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(headers, header::CONTENT_TYPE, "text/html; charset=utf-8");
    set(headers, header::CONTENT_SECURITY_POLICY, CSP);
    set(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(headers, header::X_FRAME_OPTIONS, "DENY");
    // Invitation tokens live in page URLs; never leak them to other sites.
    set(headers, header::REFERRER_POLICY, "no-referrer");
    set(headers, header::CACHE_CONTROL, "no-store");
    response
}

pub(crate) fn redirect(to: &str) -> Response {
    Redirect::to(to).into_response()
}

/// Only same-site paths are valid redirect targets after sign-in.
pub(crate) fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') => n.to_owned(),
        _ => "/".to_owned(),
    }
}

fn texts_json(lang: Lang) -> String {
    let t = lang.t();
    let errors: Map<String, Value> = t
        .errors
        .iter()
        .map(|(code, text)| ((*code).to_owned(), json!(text)))
        .collect();
    json!({
        "errors": errors,
        "generic": t.error_generic,
        "offline": t.error_offline,
        "working": t.working,
        "saved": t.saved,
        "copied": t.copied,
        "passwords_differ": t.passwords_differ,
        "folder_up": t.folder_up,
        "folder_empty": t.folder_empty,
        "player_loading": t.player_loading,
        "reader_loading": t.reader_loading,
        "subtitles_off": t.subtitles_off,
        "languages": pages::language_map(lang),
        "modes": {
            "direct": t.mode_direct,
            "remux": t.mode_remux,
            "audio_transcode": t.mode_audio,
            "video_transcode": t.mode_video,
        },
    })
    .to_string()
    // The JSON sits in a <script> element; no text may close it.
    .replace('<', "\\u003c")
}

fn document(lang: Lang, title: &str, scripts: &[&str], body: Html) -> Html {
    let t = lang.t();
    html! {
        (DOCTYPE)
        html lang=(lang.code()) {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="light dark";
                title { (title) " · " (t.app) }
                link rel="icon" href="data:,";
                link rel="stylesheet" href="/assets/tokens.css";
                link rel="stylesheet" href="/assets/symaira-icons.css";
                link rel="stylesheet" href="/assets/app.css";
                script type="module" src="/assets/app.js" {}
                @for src in scripts {
                    script type="module" src=(src) {}
                }
            }
            body {
                div #topo-background aria-hidden="true" {}
                (body)
                dialog #confirm-dialog aria-describedby="confirm-message" {
                    form method="dialog" {
                        p #confirm-message {}
                        div.actions {
                            button.btn.secondary type="submit" value="cancel" { (t.cancel) }
                            button.btn.danger type="submit" value="confirm" data-default-label=(t.confirm) { (t.confirm) }
                        }
                    }
                }
                script type="application/json" #sym-i18n { (Html::from_already_escaped(texts_json(lang))) }
            }
        }
    }
}

pub(crate) fn icon(name: &str) -> Html {
    let svg = assets::icon_svg(name).unwrap_or("");
    html! { span.si aria-hidden="true" { (Html::from_already_escaped_const(svg)) } }
}

/// Requests that wait for this account to decide (D120); 0 without the right to approve.
pub(crate) fn open_requests(ctx: &Ctx) -> i64 {
    if !ctx.has(Permission::Approve) {
        return 0;
    }
    ctx.state
        .with_store(|s| s.open_request_count())
        .ok()
        .and_then(Result::ok)
        .unwrap_or(0)
}

/// Proposals that wait for this account to decide (#80); 0 without the right.
pub(crate) fn open_proposals(ctx: &Ctx) -> usize {
    ctx.caller.as_ref().map_or(0, |caller| {
        ctx.state
            .with_store(|s| crate::commands::open_decisions(s, caller))
            .ok()
            .and_then(Result::ok)
            .map_or(0, |open| open.len())
    })
}

pub(crate) struct Head<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub nav: Nav,
    pub scripts: &'a [&'a str],
}

/// The signed-in shell: sidebar plus page content.
pub(crate) fn shell(ctx: &Ctx, head: Head<'_>, content: Html) -> Response {
    let t = ctx.t;
    let profile = ctx.caller.as_ref().and_then(|c| {
        let id = c.profile?;
        ctx.state
            .with_store(|s| s.list_profiles(c.account.id))
            .ok()?
            .ok()?
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.name)
    });
    let link = |nav: Nav, href: &str, icon_name: &str, label: &str| {
        html! {
            a.nav-link href=(href) aria-current=[(head.nav == nav).then_some("page")] {
                (icon(icon_name)) span { (label) }
            }
        }
    };
    let advanced = ctx.advanced();
    let active = head.nav;
    let open_requests = open_requests(ctx);
    let services_attention = ctx.has(Permission::ServerManage)
        && ctx
            .state
            .with_store(|s| crate::services::needs_attention(&ctx.state, s))
            .unwrap_or(false);
    let body = html! {
        div.shell {
            a.skip-link href="#main" { (t.skip_to_content) }
            aside.sidebar {
                a.brand href="/" { (icon("video")) span { (t.app) } }
                details.navigation open {
                    summary {
                        (t.nav_main)
                        // Phones collapse the menu; a service that needs a look still shows.
                        @if services_attention {
                            span.nav-dot role="img" aria-label=(format!("{}: {}", t.svc.nav, t.svc.attention_label)) {}
                        }
                    }
                    nav aria-label=(t.nav_main) {
                        (link(Nav::Library, "/", "library", t.nav_library))
                        @if ctx.has(Permission::Discover) {
                            (link(Nav::Discover, "/discover", "search", t.nav_discover))
                        }
                        @if [Permission::RequestMovie, Permission::RequestSeries, Permission::RequestBook, Permission::Approve].iter().any(|p| ctx.has(*p)) {
                            a.nav-link href="/requests" aria-current=[(head.nav == Nav::Requests).then_some("page")] {
                                (icon("history")) span { (t.nav_requests) }
                                @if open_requests > 0 {
                                    span.nav-count role="img" aria-label=(format!("{open_requests} {}", t.requests_open_label)) { (open_requests) }
                                }
                            }
                        }
                        @if ctx.has(Permission::UsersManage) {
                            (link(Nav::Accounts, "/manage/accounts", "team", t.nav_accounts))
                        }
                        (link(Nav::Account, "/account", "settings", t.nav_account))
                        // Shown in the simple view too: a missing or refused key costs covers (D103).
                        @if ctx.has(Permission::ServerManage) {
                            a.nav-link href="/manage/services" aria-current=[(head.nav == Nav::Services).then_some("page")] {
                                (icon("key")) span { (t.svc.nav) }
                                @if services_attention {
                                    span.nav-dot role="img" aria-label=(t.svc.attention_label) {}
                                }
                            }
                        }
                        // Reached from the hint on the start page; listed while it is open.
                        @if active == Nav::Proposals {
                            (link(Nav::Proposals, "/manage/proposals", "confirm", t.prop.nav))
                        }
                        // Advanced view (D76); the pages stay reachable by address either way, and a
                        // page opened from a link keeps its own entry so the sidebar shows where it is.
                        @if ctx.has(Permission::LibraryEdit) && (advanced || active == Nav::Libraries) {
                            (link(Nav::Libraries, "/manage/libraries", "folder", t.nav_libraries))
                        }
                        @if ctx.has(Permission::AcquisitionManage) && (advanced || active == Nav::Acquisition) {
                            (link(Nav::Acquisition, "/manage/acquisition", "shield-check", t.acq.nav))
                        }
                        @if ctx.has(Permission::AcquisitionManage) && (advanced || active == Nav::Takeover) {
                            (link(Nav::Takeover, "/manage/import", "link", t.imp.nav))
                        }
                        @if ctx.has(Permission::LibraryDelete) && (advanced || active == Nav::Cleanup) {
                            (link(Nav::Cleanup, "/manage/cleanup", "delete", t.clean.nav))
                        }
                        @if ctx.has(Permission::ServerManage) && (advanced || active == Nav::Server) {
                            (link(Nav::Server, "/manage/server", "server", t.nav_server))
                        }
                    }
                }
                div.sidebar-foot {
                    @if let (Some(name), Some(caller)) = (&profile, &ctx.caller) {
                        p.caption { (t.profile_active) ": " strong { (name) } " · " (caller.account.name) }
                    }
                    form data-api="/api/v1/auth/logout" data-method="POST" data-next="/login" {
                        button.btn.secondary.full type="submit" { (icon("logout")) (t.sign_out) }
                        p.form-status role="status" aria-live="polite" {}
                    }
                }
            }
            main.content #main tabindex="-1" {
                header.page-head {
                    h1 { (head.title) }
                    p { (head.subtitle.unwrap_or("")) }
                }
                (content)
            }
        }
    };
    respond(
        StatusCode::OK,
        document(ctx.lang, head.title, head.scripts, body),
    )
}

/// Pages without sign-in: setup, login, invitation.
pub(crate) fn bare(
    lang: Lang,
    status: StatusCode,
    title: &str,
    subtitle: &str,
    content: Html,
) -> Response {
    let t = lang.t();
    let body = html! {
        main.bare #main {
            div.bare-inner {
                p.brand { (icon("video")) span { (t.app) } }
                header.page-head {
                    h1 { (title) }
                    p { (subtitle) }
                }
                (content)
            }
        }
    };
    respond(status, document(lang, title, &[], body))
}

pub(crate) fn error_page(lang: Lang, status: StatusCode, code: &'static str) -> Response {
    let t = lang.t();
    let (title, text) = match status {
        StatusCode::FORBIDDEN => (t.forbidden_title, t.forbidden_text),
        StatusCode::NOT_FOUND => (t.not_found_title, t.not_found_text),
        _ => (
            t.error_generic,
            t.errors
                .iter()
                .find(|(c, _)| *c == code)
                .map_or(t.error_generic, |(_, m)| m),
        ),
    };
    let mut response = bare(
        lang,
        status,
        title,
        text,
        html! { a.btn.secondary href="/" { (icon("back")) (t.back_to_library) } },
    );
    // Machine-readable like the API error code, so tests and tools can tell cases apart.
    response
        .headers_mut()
        .insert("x-symmedia-error", HeaderValue::from_static(code));
    response
}

/// ISO date and time in UTC; app.js replaces it with the viewer's local format.
pub(crate) fn time(ts: i64) -> Html {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let text = format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        secs / 3600,
        secs % 3600 / 60
    );
    html! { time data-ts=(ts) datetime=(format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:00Z", secs / 3600, secs % 3600 / 60)) { (text) } }
}

/// `1:23:45` or `23:45`.
pub(crate) fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_time_and_durations() {
        assert!(time(0).into_string().contains("1970-01-01 00:00 UTC"));
        assert!(
            time(1_794_249_120)
                .into_string()
                .contains("2026-11-09 18:32 UTC")
        );
        assert_eq!(duration(5025.4), "1:23:45");
        assert_eq!(duration(65.0), "1:05");
    }

    #[test]
    fn next_must_stay_on_this_site() {
        assert_eq!(safe_next(Some("/titles/3")), "/titles/3");
        for bad in ["//evil.example", "https://evil.example", "/\\evil", ""] {
            assert_eq!(safe_next(Some(bad)), "/", "{bad}");
        }
        assert_eq!(safe_next(None), "/");
    }

    #[test]
    fn i18n_json_cannot_close_its_script() {
        assert!(!texts_json(Lang::De).contains('<'));
    }

    /// #8: without a TMDB key a movie without a poster leads the owner to the key, in the simple
    /// view too; with a key or with every poster in place nothing is said.
    #[tokio::test]
    async fn missing_posters_point_to_the_tmdb_key() {
        use crate::server::router;
        use crate::server::testing::*;

        let (_dir, state) = state();
        let app = router(state.clone());
        let setup = json!({"name": "Daniel", "password": "geheim123", "language": "en"});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, setup)).await;
        let owner = cookie_token(&response);
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'L', 'movie', '/x', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES (1, 'movie', 'Alpha', 2026, 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id) VALUES (1, 'a.mkv', 1, 0, 0, 1);",
                )
            })
            .unwrap()
            .unwrap();
        let (_, html) = page(&app, "/", Some(&owner)).await;
        assert!(html.contains("/manage/services#tmdb"), "{html}");
        // D103: the sidebar marks "Services", which says what is missing and takes the key.
        // Also on the collapsed menu's own control, which is all a phone shows.
        assert_eq!(html.matches("nav-dot").count(), 2);
        let (_, html) = page(&app, "/manage/services", Some(&owner)).await;
        assert!(html.contains(r#"name="tmdb_api_key""#));
        assert!(html.contains("Movies without a picture file next to them have no cover"));
        let (_, html) = page(&app, "/manage/server", Some(&owner)).await;
        assert!(html.contains("/manage/services#tmdb"));

        state
            .with_store(|s| s.set_tmdb_key(Some("key")))
            .unwrap()
            .unwrap();
        let (_, html) = page(&app, "/", Some(&owner)).await;
        assert!(!html.contains("/manage/services#tmdb") && !html.contains("nav-dot"));
        let (_, html) = page(&app, "/manage/services", Some(&owner)).await;
        assert!(html.contains(r#"name="clear_tmdb_api_key""#));
    }

    /// D76: the simple view shows five entries, the advanced view adds the management pages;
    /// a management page opened by its address still works and marks its own entry.
    #[tokio::test]
    async fn simple_and_advanced_navigation() {
        use crate::server::router;
        use crate::server::testing::*;

        let (_dir, state) = state();
        let app = router(state);
        let setup = json!({"name": "Daniel", "password": "geheim123", "language": "en"});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, setup)).await;
        let owner = cookie_token(&response);
        let nav = |html: &str| {
            let start = html.find("<nav").unwrap();
            let end = html[start..].find("</nav>").unwrap() + start;
            html[start..end]
                .split("href=\"")
                .skip(1)
                .map(|s| s.split('"').next().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let (_, html) = page(&app, "/", Some(&owner)).await;
        assert_eq!(
            nav(&html),
            [
                "/",
                "/discover",
                "/requests",
                "/manage/accounts",
                "/account",
                "/manage/services"
            ]
        );
        let (status, html) = page(&app, "/manage/server", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(nav(&html).contains(&"/manage/server".to_owned()));
        let (_, html) = page(&app, "/account", Some(&owner)).await;
        assert!(html.contains(r#"name="advanced_ui""#) && !html.contains("totp/setup"));

        let (status, _) = send(
            &app,
            request(
                "PATCH",
                "/api/v1/me",
                Some(&owner),
                json!({"advanced_ui": true}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, me) = send(
            &app,
            request("GET", "/api/v1/me", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(me["account"]["advanced_ui"], true);
        let (_, html) = page(&app, "/", Some(&owner)).await;
        assert_eq!(
            nav(&html),
            [
                "/",
                "/discover",
                "/requests",
                "/manage/accounts",
                "/account",
                "/manage/services",
                "/manage/libraries",
                "/manage/acquisition",
                "/manage/import",
                "/manage/cleanup",
                "/manage/server"
            ]
        );
        let (_, html) = page(&app, "/account", Some(&owner)).await;
        assert!(html.contains("totp/setup") && html.contains("agent-keys"));
        let (status, _) = send(
            &app,
            request("PATCH", "/api/v1/me", Some(&owner), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// Phase 8 acceptance: setup without follow-up questions, then every page renders (R39, R46).
    #[cfg(unix)]
    #[tokio::test]
    async fn setup_wizard_and_pages() {
        use crate::server::router;
        use crate::server::testing::*;

        let tools = tempfile::tempdir().unwrap();
        let (_dir, state) = state();
        let state = state.with_ffprobe(fake_ffprobe(tools.path()));
        let app = router(state.clone());

        // Before the owner exists every page leads to the wizard.
        assert_eq!(
            page(&app, "/", None).await,
            (StatusCode::SEE_OTHER, "/setup".into())
        );
        assert_eq!(page(&app, "/login", None).await.1, "/setup");
        let (status, html) = page(&app, "/setup", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"data-api="/api/v1/setup/owner""#));

        let setup = json!({"name": "Daniel", "password": "geheim123", "language": "en",
            "country": "AT", "audio_languages": ["eng", "ger"]});
        let response = send_raw(&app, request("POST", "/api/v1/setup/owner", None, setup)).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let owner = cookie_token(&response);
        let (_, settings) = send(
            &app,
            request("GET", "/api/v1/settings", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(
            (settings["language"].as_str(), settings["country"].as_str()),
            (Some("en"), Some("AT"))
        );
        let (_, profiles) = send(
            &app,
            request("GET", "/api/v1/profiles", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(profiles["profiles"][0]["languages"], json!(["eng", "ger"]));

        assert_eq!(page(&app, "/setup", None).await.1, "/");
        assert_eq!(
            page(&app, "/manage/server", None).await.1,
            "/login?next=/manage/server"
        );
        let (status, html) = page(&app, "/", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("No media folders yet") && html.contains("/manage/libraries"));

        // Step 2: folder picker and a library with one file.
        let media = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(media.path().join("Filme/.hidden")).unwrap();
        std::fs::create_dir_all(media.path().join("Serien")).unwrap();
        std::fs::write(media.path().join("Filme/A (2020).mkv"), b"a").unwrap();
        let uri = format!("/api/v1/fs/dirs?path={}", media.path().display());
        let (status, dirs) = send(&app, request("GET", &uri, Some(&owner), json!(null))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(dirs["dirs"], json!(["Filme", "Serien"]));
        let films = media.path().join("Filme");
        let (_, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Filme", "kind": "movie", "path": films}),
            ),
        )
        .await;
        let library = created["id"].as_i64().unwrap();
        // The former setup steps lead to their management pages (D76).
        assert_eq!(
            page(&app, "/setup/libraries", Some(&owner)).await,
            (StatusCode::SEE_OTHER, "/manage/libraries".into())
        );
        assert_eq!(
            page(&app, "/setup/acquisition", Some(&owner)).await.1,
            "/manage/acquisition"
        );
        let (_, html) = page(&app, "/manage/libraries", Some(&owner)).await;
        assert!(html.contains(&format!(r#"data-library-id="{library}""#)));
        // Device profiles and download clients, no bundled indexers (R39).
        let (status, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains(r#"id="allowed-codecs""#) && html.contains("H264, HEVC"),
            "{html}"
        );
        assert!(html.contains(r#"data-api="/api/v1/download-clients""#));
        crate::server::testing::scan(&app, &state, &owner, library).await;

        let (_, files) = send(
            &app,
            request("GET", "/api/v1/files/unmatched", Some(&owner), json!(null)),
        )
        .await;
        let file = files["files"][0]["id"].as_i64().unwrap();
        let (status, html) = page(&app, &format!("/watch/{file}"), Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains(&format!(r#"data-file-id="{file}""#)) && html.contains("A (2020).mkv")
        );
        let (_, html) = page(&app, "/manage/libraries", Some(&owner)).await;
        assert!(html.contains("Unmatched files") && html.contains("A (2020).mkv"));
        for uri in [
            "/manage/accounts",
            "/manage/server",
            "/account",
            "/?kind=movie&q=x",
        ] {
            assert_eq!(
                page(&app, uri, Some(&owner)).await.0,
                StatusCode::OK,
                "{uri}"
            );
        }

        // German browsers get German pages; every page carries the security headers.
        let mut german = request("GET", "/account", Some(&owner), json!(null));
        german
            .headers_mut()
            .insert("accept-language", "de-DE,de;q=0.9".parse().unwrap());
        let response = send_raw(&app, german).await;
        assert!(
            response.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("default-src 'self'")
        );
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        let (_, html) = page(&app, "/account", Some(&owner)).await;
        assert!(html.contains("<h1>Settings</h1>") || html.contains(">Settings<"));
        let bytes = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert!(String::from_utf8_lossy(&bytes).contains("Einstellungen"));

        // Invitation page, unknown pages, assets.
        let (_, invite) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "family"}),
            ),
        )
        .await;
        let (status, html) = page(&app, invite["path"].as_str().unwrap(), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Create Account") && html.contains("manage profiles"));
        assert_eq!(
            page(&app, "/invite/nope", None).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, body) = send(&app, get_req("/nope")).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("unknown_route"))
        );
        let response = send_raw(&app, get_req("/assets/app.js")).await;
        assert_eq!(
            response.headers()["content-type"],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            page(&app, "/titles/999", Some(&owner)).await.0,
            StatusCode::NOT_FOUND
        );

        let css_resp = send_raw(&app, get_req("/assets/app.css")).await;
        let css = String::from_utf8_lossy(
            &http_body_util::BodyExt::collect(css_resp.into_body())
                .await
                .unwrap()
                .to_bytes(),
        )
        .into_owned();
        assert!(
            css.contains(".segmented { display: inline-flex; flex-wrap: wrap; max-width: 100%;")
        );
        assert!(css.contains(
            ".segmented input { position: absolute; width: 1px; height: 1px; min-width: 0;"
        ));
        assert!(
            css.contains(".btn.small, .segmented a, .segmented label > span { min-height: 40px; }")
        );
        assert!(css.contains(".skip-link"));
        assert!(css.contains("table.list td.code, table.list .code { min-width: 140px;"));
        assert!(css.contains(
            ".candidate a { display: inline-flex; align-items: center; min-height: 36px;"
        ));
        let (_, home_html) = page(&app, "/", Some(&owner)).await;
        assert!(home_html.contains("class=\"skip-link\" href=\"#main\""));
        assert!(home_html.contains("id=\"main\" tabindex=\"-1\""));
        assert!(home_html.contains("aria-describedby=\"confirm-message\""));
        assert!(
            home_html.contains("value=\"confirm\" data-default-label=\"Confirm\">Confirm</button>")
        );
    }
}
