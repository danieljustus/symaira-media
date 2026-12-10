//! "Entdecken" and "Anfragen" pages (M2a phase 2, R01, D63): search open sources, wish a
//! title, decide requests. Wording follows D63: "Anfragen", never "Kaufen" or "Laden", no
//! sources named.

use axum::extract::Query;
use axum::response::Response;
use maud::{Markup, html};
use serde::Deserialize;
use symmedia_domain::permissions::{Permission, RequestKind};

use super::pages::{api_form, empty, field};
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::wanted::{DiscoverHit, FormatStatus, Wanted, WishRequest};
use symmedia_domain::books::BookFormat;

#[derive(Deserialize)]
pub(crate) struct DiscoverQuery {
    q: Option<String>,
    kind: Option<String>,
    series: Option<i64>,
}

fn status_label(ctx: &Ctx, status: &str) -> &'static str {
    let t = ctx.t;
    match status {
        "present" => t.status_present,
        "wanted" => t.status_wanted,
        _ => t.status_requested,
    }
}

fn kind_label(ctx: &Ctx, kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Movie => ctx.t.filter_movies,
        RequestKind::Series => ctx.t.filter_series,
        RequestKind::Book => ctx.t.filter_books,
    }
}

fn kind_value(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Movie => "movie",
        RequestKind::Series => "series",
        RequestKind::Book => "book",
    }
}

pub(super) fn quality_choices(selected: Option<u32>) -> Markup {
    html! {
        @for (height, label) in crate::wanted::DOWNLOAD_HEIGHTS.into_iter().zip(["HD (720p)", "Full HD (1080p)", "4K (2160p)"]) {
            option value=(height) selected[selected == Some(height)] { (label) }
        }
    }
}

pub(super) fn quality_replacement(ctx: &Ctx, title: i64, file: i64) -> Markup {
    let de = ctx.lang == super::Lang::De;
    html! {
        details {
            summary { (if de { "Bildqualität ersetzen" } else { "Replace video quality" }) }
            p.caption { (if de { "Die alte Fassung bleibt abspielbar, bis die neue geprüft und importiert ist." }
                else { "The original stays playable until the new version is checked and imported." }) }
            (api_form(&format!("/api/v1/titles/{title}/replace-quality"), "POST", "/requests", html! {
                input type="hidden" name="file_id" value=(file) data-type="int";
                label {
                    (if de { "Neue Bildqualität" } else { "New video quality" })
                    select name="quality_height" data-type="int" required {
                        option value="" { (if de { "Auswählen" } else { "Choose" }) }
                        (quality_choices(None))
                    }
                }
                button.btn.secondary type="submit" { (if de { "Ersatz anfragen" } else { "Request replacement" }) }
            }))
        }
    }
}

/// One request button per format a work can still be wished in (D64).
pub(crate) fn format_requests(ctx: &Ctx, qid: &str, formats: &[FormatStatus]) -> Markup {
    let t = ctx.t;
    html! {
        @for f in formats {
            @let label = match f.format { BookFormat::Ebook => t.request_ebook, BookFormat::Audiobook => t.request_audiobook };
            @match f.status {
                Some(status) => {
                    span.badge { (icon("time")) (match f.format { BookFormat::Ebook => t.ebook, BookFormat::Audiobook => t.audiobook }) ": " (status_label(ctx, status)) }
                }
                None => {
                    (api_form("/api/v1/wanted", "POST", "reload", html! {
                        input type="hidden" name="kind" value="book";
                        input type="hidden" name="wikidata_id" value=(qid);
                        input type="hidden" name="format" value=(f.format.as_str());
                        button.btn.primary type="submit" { (icon("confirm")) (label) }
                    }))
                }
            }
        }
    }
}

pub(super) fn series_options<'a>(
    ctx: &Ctx,
    tvmaze: i64,
    episodes: impl Iterator<Item = (u32, u32, Option<&'a str>)>,
) -> Markup {
    let mut seasons = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (season, number, name) in episodes {
        seasons.entry(season).or_default().push((number, name));
    }
    let de = ctx.lang == super::Lang::De;
    html! {
        @if !seasons.is_empty() {
            section.card {
                h2.card-heading { (if de { "Staffeln und Folgen anfragen" } else { "Request seasons and episodes" }) }
                @for (season, episodes) in seasons {
                    details {
                        summary { (ctx.t.season) " " (season) }
                        (api_form("/api/v1/wanted", "POST", "/requests", html! {
                            input type="hidden" name="kind" value="series";
                            input type="hidden" name="tvmaze_id" value=(tvmaze) data-type="int";
                            input type="hidden" name="season" value=(season) data-type="int";
                            label {
                                (if de { "Auswahl" } else { "Selection" })
                                select name="episode" data-type="int" {
                                    option value="" { (if de { "Alle fehlenden Folgen dieser Staffel" } else { "All missing episodes in this season" }) }
                                    @for (number, name) in episodes {
                                        option value=(number) { (number) @if let Some(name) = name { ". " (name) } }
                                    }
                                }
                            }
                            label {
                                (if de { "Bildqualität" } else { "Video quality" })
                                select name="quality_height" data-type="int" { option value="" { "Standard" } (quality_choices(None)) }
                            }
                            button.btn.primary type="submit" { (icon("confirm")) (ctx.t.request_action) }
                        }))
                    }
                }
            }
        }
    }
}

fn hit_card(ctx: &Ctx, hit: &DiscoverHit, kind: RequestKind, may_request: bool) -> Markup {
    let t = ctx.t;
    let f = &hit.found;
    html! {
        div.card.title-card {
            span.card-kind { (kind_label(ctx, kind)) }
            span.card-title { (f.name) }
            span.card-meta {
                @if !f.authors.is_empty() { (f.authors.join(", ")) @if f.year.is_some() { " · " } }
                @if let Some(year) = f.year { (year) }
            }
            @if kind == RequestKind::Book {
                @if let Some(id) = hit.title_id {
                    a.btn.secondary href=(format!("/titles/{id}")) { (icon("play")) (t.status_present) }
                }
                @if may_request && let Some(qid) = &f.wikidata_id {
                    (format_requests(ctx, qid, &hit.formats))
                }
            } @else {
                @match (hit.status, hit.title_id) {
                    (Some(_), Some(id)) => {
                        a.btn.secondary href=(format!("/titles/{id}")) { (icon("play")) (t.status_present) }
                    }
                    (Some(status), None) => {
                        span.badge { (icon("time")) (status_label(ctx, status)) }
                    }
                    (None, _) if may_request => {
                        (api_form("/api/v1/wanted", "POST", "reload", html! {
                            input type="hidden" name="kind" value=(kind_value(kind));
                            @if let Some(qid) = &f.wikidata_id { input type="hidden" name="wikidata_id" value=(qid); }
                            @if let Some(id) = f.tvmaze_id { input type="hidden" name="tvmaze_id" value=(id) data-type="int"; }
                            button.btn.primary type="submit" { (icon("confirm")) (t.request_action) }
                            details {
                                summary { (if ctx.lang == super::Lang::De { "Anfrageoptionen" } else { "Request options" }) }
                                label {
                                    (if ctx.lang == super::Lang::De { "Bildqualität" } else { "Video quality" })
                                    select name="quality_height" data-type="int" {
                                        option value="" { "Standard" }
                                        (quality_choices(None))
                                    }
                                }
                            }
                        }))
                    }
                    (None, _) => {}
                }
                @if kind == RequestKind::Series && may_request && let Some(id) = f.tvmaze_id {
                    a.btn.secondary href=(format!("/discover?series={id}")) {
                        (if ctx.lang == super::Lang::De { "Staffeln und Folgen" } else { "Seasons and episodes" })
                    }
                }
            }
        }
    }
}

pub(crate) async fn discover(
    ctx: Ctx,
    Query(query): Query<DiscoverQuery>,
) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?;
    if let Some(id) = query.series {
        if !ctx.has(Permission::RequestSeries) {
            return Err(ctx.err(axum::http::StatusCode::FORBIDDEN, "forbidden"));
        }
        let (series, episodes) = crate::wanted::series_choices(&ctx.state, id)
            .await
            .map_err(|e| ctx.err(e.status(), e.code()))?;
        return Ok(shell(
            &ctx,
            Head {
                title: &series.name,
                subtitle: None,
                nav: Nav::Discover,
                scripts: &[],
            },
            series_options(
                &ctx,
                id,
                episodes
                    .iter()
                    .map(|e| (e.season, e.number, e.name.as_deref())),
            ),
        ));
    }
    // Books only with the right and a book or audiobook library to import into (D61, D63).
    let books = ctx.has(Permission::RequestBook)
        && ctx.store(|s| {
            Ok(s.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM library WHERE kind IN ('book', 'audiobook'))",
                [],
                |r| r.get::<_, bool>(0),
            )?)
        })?;
    let kind = match query.kind.as_deref() {
        Some("series") => RequestKind::Series,
        Some("book") if books => RequestKind::Book,
        _ => RequestKind::Movie,
    };
    let may_request = ctx.has(match kind {
        RequestKind::Movie => Permission::RequestMovie,
        RequestKind::Series => Permission::RequestSeries,
        RequestKind::Book => Permission::RequestBook,
    });
    let q = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let (hits, error) = match q {
        Some(q) => match crate::wanted::discover_hits(&ctx.state, &caller.effective, q, kind).await
        {
            Ok(hits) => (hits, None),
            Err(e) => (Vec::new(), Some(e.code())),
        },
        None => (Vec::new(), None),
    };
    let kind_value = kind_value(kind);
    let tab = |value: &str, label: &str| {
        let href = match q {
            Some(q) => format!(
                "/discover?kind={value}&q={}",
                crate::access::encode_component(q)
            ),
            None => format!("/discover?kind={value}"),
        };
        html! { a href=(href) aria-current=[(kind_value == value).then_some("page")] { (label) } }
    };
    let content = html! {
        div.toolbar {
            nav.segmented aria-label=(t.nav_discover) {
                (tab("movie", t.filter_movies))
                (tab("series", t.filter_series))
                @if books { (tab("book", t.filter_books)) }
            }
            form.search role="search" method="get" action="/discover" {
                input type="hidden" name="kind" value=(kind_value);
                input type="search" name="q" value=[q] placeholder=(t.discover_placeholder) aria-label=(t.search) minlength="2" maxlength="200";
                button.btn.secondary type="submit" { (icon("search")) (t.search) }
            }
        }
        @if let Some(code) = error {
            div.card.notice.tone-critical role="alert" {
                (icon("warning"))
                p { (t.errors.iter().find(|(c, _)| *c == code).map_or(t.error_generic, |(_, m)| m)) }
            }
        }
        @if q.is_none() {
            (empty("search", t.discover_title, t.discover_hint, None))
        } @else if hits.is_empty() && error.is_none() {
            (empty("search", t.empty_no_results_title, t.discover_empty, None))
        } @else {
            div.grid {
                @for hit in &hits { (hit_card(&ctx, hit, kind, may_request)) }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.nav_discover,
            subtitle: Some(t.discover_subtitle),
            nav: Nav::Discover,
            scripts: &[],
        },
        content,
    ))
}

fn request_state(ctx: &Ctx, state: &str) -> &'static str {
    let t = ctx.t;
    match state {
        "proposed" => t.request_open,
        "executed" => t.request_approved,
        "rejected" => t.request_rejected,
        _ => t.request_failed,
    }
}

fn wanted_state(ctx: &Ctx, state: &str) -> &'static str {
    let t = ctx.t;
    match state {
        "monitored" => t.wanted_monitored,
        "downloading" => t.wanted_downloading,
        "available" => t.wanted_available,
        _ => t.wanted_cancelled,
    }
}

fn format_label(ctx: &Ctx, format: Option<&str>) -> Option<&'static str> {
    match format? {
        "ebook" => Some(ctx.t.ebook),
        "audiobook" => Some(ctx.t.audiobook),
        _ => None,
    }
}

fn title_line(ctx: &Ctx, request: &WishRequest) -> (String, Option<i64>) {
    let mut name = request.title["name"].as_str().unwrap_or("?").to_owned();
    if let Some(label) = format_label(ctx, request.title["format"].as_str()) {
        name = format!("{name} · {label}");
    }
    if let Ok(scope) =
        serde_json::from_value::<crate::wanted_scope::SeriesScope>(request.title["scope"].clone())
    {
        name = format!("{name} · {}", scope.label());
    }
    if let (Some(file), Some(height)) = (
        request.title["replacement"]["file_id"].as_i64(),
        request.title["quality_height"].as_u64(),
    ) {
        let label = if ctx.lang == super::Lang::De {
            "Ersatz"
        } else {
            "Replacement"
        };
        name = format!("{name} · {label} #{file} · {height}p");
    }
    (name, request.title["year"].as_i64())
}

/// When the last search of a wish ran and what it found (#91), as a caption fragment.
fn last_search_line(ctx: &Ctx, w: &Wanted) -> Markup {
    let de = ctx.lang == super::Lang::De;
    html! {
        @if let Some(at) = w.last_search_at {
            " · " (if de { "Zuletzt gesucht" } else { "Last searched" }) " " time data-ts=(at) {}
            @if let Some(candidates) = w.last_search_candidates {
                " · " (candidates)
                @if de { " Treffer" } @else if candidates == 1 { " hit" } @else { " hits" }
                @if let Some(accepted) = w.last_search_accepted.filter(|a| *a > 0) {
                    ", " (accepted) (if de { " angenommen" } else { " accepted" })
                }
            }
        }
    }
}

pub(crate) async fn requests(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?;
    let approver = ctx.has(Permission::Approve);
    let manager = ctx.has(Permission::AcquisitionManage);
    let all = approver || manager;
    let mine = (!all).then_some(caller.account.id);
    let (requests, wanted): (Vec<WishRequest>, Vec<Wanted>) =
        ctx.store(|s| Ok((s.wish_requests(mine, None)?, s.wanted_list(mine)?)))?;
    let (open, decided): (Vec<&WishRequest>, Vec<&WishRequest>) =
        requests.iter().partition(|r| r.state == "proposed");
    let content = html! {
        section.card aria-labelledby="open-requests" {
            h2.card-heading #open-requests { (t.request_open_heading) " · " (open.len()) }
            @if open.is_empty() {
                p.caption { (t.requests_none_open) }
            }
            ul.plain {
                @for r in &open {
                    @let (name, year) = title_line(&ctx, r);
                    li {
                        div {
                            strong { (name) } @if let Some(y) = year { " (" (y) ")" }
                            p.caption {
                                (t.requested_by) " " (r.requested_by.as_deref().unwrap_or("–"))
                                " · " time data-ts=(r.created_at) {}
                                @if !r.note.is_empty() { " · " (r.note) }
                            }
                        }
                        @if approver {
                            div.actions {
                                @if r.title["replacement"].is_null() || ctx.has(Permission::LibraryDelete) {
                                    (api_form(&format!("/api/v1/requests/{}/approve", r.id), "POST", "reload", html! {
                                        button.btn.primary type="submit" { (icon("confirm")) (t.approve) }
                                    }))
                                }
                                (api_form(&format!("/api/v1/requests/{}/reject", r.id), "POST", "reload", html! {
                                    (field(t.reject_reason, None, html! { input type="text" name="reason" maxlength="500"; }))
                                    button.btn.secondary type="submit" { (icon("close")) (t.reject) }
                                }))
                            }
                        }
                    }
                }
            }
        }
        section.card #wanted-activity data-live-section aria-labelledby="wanted-list" {
            h2.card-heading #wanted-list { (t.wanted_heading) " · " (wanted.len()) }
            @if wanted.is_empty() {
                p.caption { (t.wanted_none) }
            }
            ul.plain {
                @for w in &wanted {
                    li {
                        div {
                            strong { (w.name) @if let Some(scope) = &w.scope { " · " (scope.label()) } @if let Some(l) = format_label(&ctx, w.format.as_deref()) { " · " (l) } } @if let Some(y) = w.year { " (" (y) ")" }
                            p.caption {
                                (wanted_state(&ctx, &w.state))
                                @if all { " · " (t.requested_by) " " (w.requested_by.as_deref().unwrap_or("–")) }
                                (last_search_line(&ctx, w))
                            }
                        }
                        @if let Some(id) = w.title_id {
                            a.btn.secondary href=(format!("/titles/{id}")) { (icon("play")) (t.status_present) }
                        } @else if ctx.has(Permission::AcquisitionManage) {
                            a.btn.secondary href=(format!("/manage/acquisition?wanted={}#decisions-heading", w.id)) {
                                (icon("history")) (t.acq.decisions_heading)
                            }
                        }
                    }
                }
            }
        }
        @if !decided.is_empty() {
            section.card #request-activity data-live-section aria-labelledby="decided" {
                h2.card-heading #decided { (t.request_decided_heading) }
                ul.plain {
                    @for r in decided.iter().take(50) {
                        @let (name, year) = title_line(&ctx, r);
                        li {
                            div {
                                strong { (name) } @if let Some(y) = year { " (" (y) ")" }
                                p.caption {
                                    (match (r.wanted_state.as_deref(), r.download_state.as_deref()) {
                                        (Some("monitored"), Some("shadow")) => if ctx.lang == super::Lang::De { "Schattenbetrieb: Suche ohne Download" } else { "Shadow mode: search without downloads" },
                                        (Some("downloading"), Some("paused")) => t.acq.download_paused,
                                        (Some("downloading"), Some("completed")) => t.acq.download_importing,
                                        (Some("downloading"), Some("queued")) => t.acq.download_queued,
                                        (Some(state), _) => wanted_state(&ctx, state),
                                        _ => request_state(&ctx, &r.state),
                                    })
                                    @if r.wanted_state.as_deref() == Some("downloading") {
                                        @if let Some(progress) = r.progress { " · " (format!("{:.0} %", progress * 100.0)) }
                                        @if let Some(seconds) = r.eta_seconds { " · ~ " (seconds / 60) " min " (seconds % 60) " s" }
                                    }
                                    @if let Some(by) = &r.decided_by { " · " (by) }
                                    @if let Some(reason) = r.result.as_ref().and_then(|v| v["reason"].as_str()).filter(|s| !s.is_empty()) { " · " (reason) }
                                }
                            }
                            @if manager && let Some(id) = r.active_download_id {
                                div.actions { (super::acquisition::download_controls(&ctx, id, r.download_state.as_deref() == Some("paused"))) }
                            }
                        }
                    }
                }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.nav_requests,
            subtitle: Some(t.requests_subtitle),
            nav: Nav::Requests,
            scripts: &[],
        },
        content,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use crate::server::router;
    use crate::server::testing::*;

    /// A monitored wish shows when it was last searched and what the search found (#91), so an
    /// empty result is visible instead of a wish that silently waits.
    #[tokio::test(flavor = "multi_thread")]
    async fn requests_page_shows_the_last_search() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO wanted (kind, name, year, wikidata_id, state, created_at,
                        updated_at, last_search_at, last_search_candidates, last_search_accepted)
                     VALUES ('movie', 'Der alte Film', 1978, 'Q91', 'monitored', 0, 0,
                        1700000000, 0, 0)",
                    [],
                )
            })
            .unwrap()
            .unwrap();

        let (status, html) = page(&app, "/requests", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Der alte Film"), "the wish is listed");
        assert!(
            html.contains("Zuletzt gesucht") || html.contains("Last searched"),
            "the last search is named"
        );
        assert!(
            html.contains(r#"data-ts="1700000000""#),
            "the time is shown for the client to format"
        );
        assert!(
            html.contains("0 Treffer") || html.contains("0 hits"),
            "an empty result is stated"
        );
    }
}
