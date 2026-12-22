//! "Entdecken" and "Anfragen" pages (M2a phase 2, R01, D63): search open sources, wish a
//! title, decide requests. Wording follows D63: "Anfragen", never "Kaufen" or "Laden", no
//! sources named.

use axum::extract::{Path, Query};
use axum::response::Response;
use maud::{Html, html};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use symmedia_domain::permissions::{Permission, RequestKind};

use super::pages::{api_form, empty, field};
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::downloads::Download;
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

/// "Request by title and author" (#47) for a book the search does not know; open when it found
/// nothing at all.
fn book_by_name(ctx: &Ctx, query: &str, formats: &[BookFormat], open: bool) -> Html {
    let de = ctx.lang == super::Lang::De;
    html! {
        details.card open[open] {
            summary { h2 { (if de { "Buch nicht dabei?" } else { "Book not listed?" }) } }
            p.caption {
                (if de { "Frage es mit Titel und Autor an. Der Server sucht dann genau danach." }
                 else { "Request it by title and author. The server then searches for exactly these." })
            }
            (api_form("/api/v1/wanted", "POST", "/requests", html! {
                input type="hidden" name="kind" value="book";
                (field(if de { "Titel" } else { "Title" }, None, html! {
                    input type="text" name="name" value=(query) required maxlength="200";
                }))
                (field(
                    if de { "Autor" } else { "Author" },
                    Some(if de { "Mehrere mit Semikolon trennen." } else { "Separate several with semicolons." }),
                    html! { input type="text" name="authors" data-type="names" required maxlength="1000"; },
                ))
                (field("Format", None, html! {
                    select name="format" {
                        @for f in formats {
                            option value=(f.as_str()) {
                                (match f { BookFormat::Ebook => ctx.t.ebook, BookFormat::Audiobook => ctx.t.audiobook })
                            }
                        }
                    }
                }))
                button.btn.secondary type="submit" { (icon("confirm")) (ctx.t.request_action) }
            }))
        }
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

pub(super) fn quality_choices(selected: Option<u32>) -> Html {
    html! {
        @for (height, label) in crate::wanted::DOWNLOAD_HEIGHTS.into_iter().zip(["HD (720p)", "Full HD (1080p)", "4K (2160p)"]) {
            option value=(height) selected[selected == Some(height)] { (label) }
        }
    }
}

pub(super) fn quality_replacement(ctx: &Ctx, title: i64, file: i64) -> Html {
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
pub(crate) fn format_requests(ctx: &Ctx, qid: &str, formats: &[FormatStatus]) -> Html {
    html! {
        @for f in formats {
            (format_request(ctx, f, html! {
                input type="hidden" name="wikidata_id" value=(qid);
            }))
        }
    }
}

/// The same for a book without a Wikidata item (#47): the wish carries its title and authors.
pub(crate) fn manual_format_requests(
    ctx: &Ctx,
    name: &str,
    authors: &[String],
    formats: &[FormatStatus],
) -> Html {
    let authors = serde_json::to_string(authors).unwrap_or_else(|_| "[]".into());
    html! {
        @for f in formats {
            (format_request(ctx, f, html! {
                input type="hidden" name="name" value=(name);
                input type="hidden" name="authors" value=(authors) data-type="json";
            }))
        }
    }
}

fn format_request(ctx: &Ctx, f: &FormatStatus, ids: Html) -> Html {
    let t = ctx.t;
    let label = match f.format {
        BookFormat::Ebook => t.request_ebook,
        BookFormat::Audiobook => t.request_audiobook,
    };
    html! {
        @match f.status {
            Some(status) => {
                span.badge { (icon("time")) (match f.format { BookFormat::Ebook => t.ebook, BookFormat::Audiobook => t.audiobook }) ": " (status_label(ctx, status)) }
            }
            None => {
                (api_form("/api/v1/wanted", "POST", "reload", html! {
                    input type="hidden" name="kind" value="book";
                    input type="hidden" name="format" value=(f.format.as_str());
                    (ids)
                    button.btn.primary type="submit" { (icon("confirm")) (label) }
                }))
            }
        }
    }
}

pub(super) fn series_options<'a>(
    ctx: &Ctx,
    tvmaze: i64,
    episodes: impl Iterator<Item = (u32, u32, Option<&'a str>)>,
) -> Html {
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

/// "Jetzt schauen" (D108): wishes the film only to watch it and follows it on its own page.
fn watch_now_form(ctx: &Ctx, qid: &str) -> Html {
    api_form(
        "/api/v1/watch-now",
        "POST",
        "/watch-now/{wanted_id}",
        html! {
            input type="hidden" name="wikidata_id" value=(qid);
            button.btn.primary type="submit" { (icon("play")) (watch_now_label(ctx)) }
        },
    )
}

fn watch_now_label(ctx: &Ctx) -> &'static str {
    if ctx.lang == super::Lang::De {
        "Jetzt schauen"
    } else {
        "Watch Now"
    }
}

fn hit_card(
    ctx: &Ctx,
    hit: &DiscoverHit,
    kind: RequestKind,
    may_request: bool,
    watch_now: bool,
) -> Html {
    let t = ctx.t;
    let f = &hit.found;
    let watch_now = watch_now && kind == RequestKind::Movie;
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
                @if may_request {
                    @if let Some(qid) = &f.wikidata_id {
                        (format_requests(ctx, qid, &hit.formats))
                    } @else {
                        (manual_format_requests(ctx, &f.name, &f.authors, &hit.formats))
                    }
                }
            } @else {
                @match (hit.status, hit.title_id) {
                    (Some(_), Some(id)) => {
                        a.btn.secondary href=(format!("/titles/{id}")) { (icon("play")) (t.status_present) }
                    }
                    (Some(status), None) => {
                        span.badge { (icon("time")) (status_label(ctx, status)) }
                        @if watch_now && status == "wanted" && let Some(qid) = &f.wikidata_id { (watch_now_form(ctx, qid)) }
                    }
                    (None, _) if may_request => {
                        @if watch_now && let Some(qid) = &f.wikidata_id { (watch_now_form(ctx, qid)) }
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
    let mut formats = Vec::new();
    if ctx.has(Permission::RequestBook) {
        let kinds = ctx.store(|s| {
            let mut stmt = s.conn().prepare("SELECT DISTINCT kind FROM library")?;
            let kinds = stmt.query_map([], |r| r.get::<_, String>(0))?;
            Ok(kinds.collect::<Result<Vec<_>, _>>()?)
        })?;
        for (kind, format) in [
            ("book", BookFormat::Ebook),
            ("audiobook", BookFormat::Audiobook),
        ] {
            if kinds.iter().any(|k| k == kind) {
                formats.push(format);
            }
        }
    }
    let books = !formats.is_empty();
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
    let watch_now = kind == RequestKind::Movie
        && ctx.has(Permission::RequestMovie)
        && ctx.has(Permission::RequestAutoMovie)
        && crate::watch_now::available(&ctx.state);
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
                @for hit in &hits { (hit_card(&ctx, hit, kind, may_request, watch_now)) }
            }
        }
        @if kind == RequestKind::Book && let Some(q) = q {
            (book_by_name(&ctx, q, &formats, hits.is_empty()))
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

/// When the last search of a wish ran and what it found (#91), as a caption fragment. The plain
/// view says whether anything fit; the raw counts stay in the advanced view (D76).
fn last_search_line(ctx: &Ctx, w: &Wanted) -> Html {
    let de = ctx.lang == super::Lang::De;
    let advanced = ctx.advanced();
    html! {
        @if let Some(at) = w.last_search_at {
            (if de { "Zuletzt gesucht" } else { "Last searched" }) " " time data-ts=(at) {}
            @if let Some(candidates) = w.last_search_candidates {
                @let accepted = w.last_search_accepted.unwrap_or(0);
                @if advanced {
                    " · " (candidates)
                    @if de { " Treffer" } @else if candidates == 1 { " hit" } @else { " hits" }
                    @if accepted > 0 { ", " (accepted) (if de { " angenommen" } else { " accepted" }) }
                } @else if candidates == 0 {
                    " · " (if de { "nichts gefunden" } else { "nothing found" })
                } @else if accepted == 0 {
                    " · " (if de { "nichts Passendes" } else { "nothing suitable" })
                }
            }
        }
    }
}

/// `~ 8 h 55 min`, `~ 12 min` or `< 1 min`: a remaining time people read at a glance.
pub(super) fn eta(seconds: i64) -> String {
    if seconds < 60 {
        return "< 1 min".to_owned();
    }
    let minutes = (seconds + 30) / 60;
    if minutes >= 60 {
        format!("~ {} h {} min", minutes / 60, minutes % 60)
    } else {
        format!("~ {minutes} min")
    }
}

/// The download behind a wish that is being fetched, if any: the running one first.
fn active_download(downloads: &[Download], wanted: i64) -> Option<&Download> {
    let mine = || {
        downloads
            .iter()
            .filter(move |d| d.wanted_id == Some(wanted))
    };
    mine()
        .find(|d| d.state == "downloading" && !d.paused)
        .or_else(|| mine().next())
}

fn wish_row(ctx: &Ctx, w: &Wanted, download: Option<&Download>, by: bool) -> Html {
    let t = ctx.t;
    let de = ctx.lang == super::Lang::De;
    let manager = ctx.has(Permission::AcquisitionManage);
    html! {
        li {
            div {
                strong { (w.name) @if let Some(scope) = &w.scope { " · " (scope.label()) } @if let Some(l) = format_label(ctx, w.format.as_deref()) { " · " (l) } } @if let Some(y) = w.year { " (" (y) ")" }
                p.caption {
                    @match download {
                        Some(d) if d.paused => { (t.acq.download_paused) }
                        Some(d) if d.state == "completed" => { (t.acq.download_importing) }
                        Some(d) if d.state == "queued" || (d.state == "downloading" && d.progress <= 0.0) => {
                            (if de { "wartet auf den Download" } else { "waiting to download" })
                        }
                        Some(d) => {
                            (if de { "lädt" } else { "downloading" }) " · " (format!("{:.0} %", d.progress * 100.0))
                            @if let Some(seconds) = d.eta_seconds.filter(|_| d.updated_at >= crate::auth::now() - 30) {
                                " · " (if de { "noch " } else { "" }) (eta(seconds))
                            }
                        }
                        // In the "searching" group the state goes without saying; the search does not.
                        None if w.state == "monitored" && w.last_search_at.is_some() => { (last_search_line(ctx, w)) }
                        None if w.state == "monitored" => { (if de { "noch nicht gesucht" } else { "not searched yet" }) }
                        None => { (wanted_state(ctx, &w.state)) }
                    }
                    @if by { " · " (t.requested_by) " " (w.requested_by.as_deref().unwrap_or("–")) }
                }
                @if let Some(d) = download.filter(|d| d.state == "downloading" && d.progress > 0.0) {
                    progress value=(format!("{:.3}", d.progress)) max="1" {}
                }
            }
            div.actions {
                @if let Some(id) = w.title_id {
                    a.btn.secondary.small href=(format!("/titles/{id}")) {
                        (icon("play"))
                        (if w.state == "available" { t.play } else if de { "Zum Titel" } else { "Open title" })
                    }
                }
                @if manager && let Some(d) = download.filter(|d| matches!(d.state.as_str(), "queued" | "downloading")) {
                    (super::acquisition::download_controls(ctx, d.id, d.paused))
                }
                @if manager && w.state != "available" {
                    a.btn.secondary.small href=(format!("/manage/acquisition?wanted={}", w.id)) {
                        "Details"
                    }
                }
            }
        }
    }
}

pub(crate) async fn requests(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let de = ctx.lang == super::Lang::De;
    let caller = ctx.caller()?;
    let approver = ctx.has(Permission::Approve);
    let manager = ctx.has(Permission::AcquisitionManage);
    let all = approver || manager;
    let mine = (!all).then_some(caller.account.id);
    let (requests, wanted, downloads): (Vec<WishRequest>, Vec<Wanted>, Vec<Download>) =
        ctx.store(|s| {
            Ok((
                s.wish_requests(mine, None)?,
                s.wanted_list(mine)?,
                s.downloads(&["queued", "downloading", "completed"])?,
            ))
        })?;
    let open: Vec<&WishRequest> = requests.iter().filter(|r| r.state == "proposed").collect();
    // An approved request lives on as its wish below; only the ones that went nowhere stay here.
    let declined: Vec<&WishRequest> = requests
        .iter()
        .filter(|r| matches!(r.state.as_str(), "rejected" | "failed"))
        .take(20)
        .collect();
    // Who asked only matters once more than one person asks.
    let by = all && {
        let mut names: Vec<&str> = wanted
            .iter()
            .filter_map(|w| w.requested_by.as_deref())
            .collect();
        names.sort_unstable();
        names.dedup();
        names.len() > 1
    };
    let loading: Vec<&Wanted> = wanted.iter().filter(|w| w.state == "downloading").collect();
    let searching: Vec<&Wanted> = wanted.iter().filter(|w| w.state == "monitored").collect();
    let done: Vec<&Wanted> = wanted
        .iter()
        .filter(|w| !matches!(w.state.as_str(), "downloading" | "monitored"))
        .collect();
    let content = html! {
        @if !open.is_empty() {
            section.card aria-labelledby="open-requests" {
                h2.card-heading #open-requests { (t.request_open_heading) " · " (open.len()) }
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
        }
        section.card #wanted-activity data-live-section aria-labelledby="wanted-list" {
            h2.card-heading #wanted-list { (if de { "In Arbeit" } else { "In progress" }) " · " (loading.len() + searching.len()) }
            @if wanted.is_empty() {
                p.caption { (t.wanted_none) }
            } @else if loading.is_empty() && searching.is_empty() {
                p.caption { (if de { "Gerade wird nichts gesucht oder geladen." } else { "Nothing is being searched or downloaded right now." }) }
            }
            @if !loading.is_empty() {
                h3.section-label { (if de { "Wird geladen" } else { "Downloading" }) " · " (loading.len()) }
                ul.plain.wishes {
                    @for w in &loading { (wish_row(&ctx, w, active_download(&downloads, w.id), by)) }
                }
            }
            @if !searching.is_empty() {
                h3.section-label { (if de { "Wird gesucht" } else { "Searching" }) " · " (searching.len()) }
                p.caption { (if de { "Der Server sucht regelmäßig weiter und lädt, sobald eine passende Fassung auftaucht." } else { "The server keeps searching and downloads as soon as a suitable version shows up." }) }
                ul.plain.wishes {
                    @for w in &searching { (wish_row(&ctx, w, None, by)) }
                }
            }
        }
        @if !done.is_empty() {
            details.card #wanted-done {
                summary.card-heading { (if de { "Fertig" } else { "Done" }) " · " (done.len()) }
                ul.plain.wishes {
                    @for w in &done { (wish_row(&ctx, w, None, by)) }
                }
            }
        }
        @if !declined.is_empty() {
            details.card #request-activity {
                summary.card-heading { (if de { "Abgelehnt" } else { "Declined" }) " · " (declined.len()) }
                ul.plain {
                    @for r in &declined {
                        @let (name, year) = title_line(&ctx, r);
                        li {
                            div {
                                strong { (name) } @if let Some(y) = year { " (" (y) ")" }
                                p.caption {
                                    (request_state(&ctx, &r.state))
                                    @if let Some(by) = &r.decided_by { " · " (by) }
                                    @if let Some(reason) = r.result.as_ref().and_then(|v| v["reason"].as_str()).filter(|s| !s.is_empty()) { " · " (reason) }
                                }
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

/// `/watch-now/{id}`: follows a watch-now wish until the film plays (D108); app.js polls.
pub(crate) async fn watch_now(ctx: Ctx, Path(key): Path<String>) -> Result<Response, PageError> {
    let id = super::parse_id(&ctx, &key)?;
    let de = ctx.lang == super::Lang::De;
    let name: Option<String> = ctx.store(|s| {
        Ok(s.conn()
            .query_row(
                "SELECT name FROM wanted WHERE id = ?1 AND kind = 'movie'",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    })?;
    let name = name.ok_or_else(|| ctx.not_found())?;
    let text = |de_text: &'static str, en: &'static str| if de { de_text } else { en };
    let content = html! {
        section.card #watch-now data-watch-now=(id)
            data-searching=(text("Suche eine passende Version …", "Looking for a suitable release …"))
            data-loading=(text("Gleich geht es los …", "Starting shortly …"))
            data-not-found=(text("Keine Version gefunden, die sich sofort abspielen lässt.", "No release found that plays right away."))
            data-failed=(text("Diese Version lässt sich erst später abspielen.", "This release can only be played later."))
            data-gone=(text("Der Film wurde entfernt.", "The film was removed.")) {
            h2.card-heading { (name) }
            p.watch-now-state role="status" aria-live="polite" {
                (text("Suche eine passende Version …", "Looking for a suitable release …"))
            }
            p.caption {
                (text("Der Film bleibt nur, wenn du ihn danach auf seiner Seite behältst.",
                      "The film stays only if you keep it on its page afterwards."))
            }
            div.toolbar.watch-now-actions hidden {
                (api_form(&format!("/api/v1/watch-now/{id}/keep"), "POST", "/requests", html! {
                    button.btn.primary type="submit" { (icon("confirm")) (text("Stattdessen anfragen", "Request it instead")) }
                }))
                (api_form(&format!("/api/v1/watch-now/{id}"), "DELETE", "/discover", html! {
                    button.btn.secondary type="submit" { (icon("close")) (text("Abbrechen", "Cancel")) }
                }))
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: watch_now_label(&ctx),
            subtitle: None,
            nav: Nav::Discover,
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
            html.contains("nichts gefunden") || html.contains("nothing found"),
            "an empty result is stated"
        );
        assert!(
            html.contains("Wird gesucht") || html.contains("Searching"),
            "the wish sits in its group"
        );
        assert!(!html.contains("open-requests"), "no empty approval card");

        // A wish's details are their own page under "Anfragen", not the whole setup page.
        let id: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT id FROM wanted", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        let (status, html) = page(
            &app,
            &format!("/manage/acquisition?wanted={id}"),
            Some(&owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Der alte Film") && html.contains("decisions-heading"));
        assert!(
            !html.contains("blocklist-heading"),
            "no setup sections around it"
        );
        assert!(
            html.contains(r#"href="/requests" aria-current="page""#),
            "{html}"
        );
    }

    #[test]
    fn remaining_time_reads_at_a_glance() {
        assert_eq!(super::eta(20), "< 1 min");
        assert_eq!(super::eta(12 * 60 + 10), "~ 12 min");
        assert_eq!(super::eta(535 * 60 + 3), "~ 8 h 55 min");
    }
}
