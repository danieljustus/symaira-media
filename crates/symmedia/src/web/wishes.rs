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
use super::search_controls::{self, Address};
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::downloads::Download;
use crate::search_filter::{DiscoverFilter, DiscoverInput};
use crate::wanted::{DiscoverHit, Discovered, FormatStatus, Wanted, WishRequest};
use symmedia_domain::books::BookFormat;

#[derive(Deserialize)]
pub(crate) struct DiscoverQuery {
    q: Option<String>,
    kind: Option<String>,
    series: Option<i64>,
}

#[derive(Deserialize)]
pub(crate) struct WatchNowQuery {
    /// From the requests list (#52): offer Keep and Remove instead of waiting for the film.
    #[serde(default)]
    decide: bool,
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
    let main = first_free(formats);
    html! {
        @for f in formats {
            (format_request(ctx, f, main == Some(f.format), html! {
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
    let main = first_free(formats);
    html! {
        @for f in formats {
            (format_request(ctx, f, main == Some(f.format), html! {
                input type="hidden" name="name" value=(name);
                input type="hidden" name="authors" value=(authors) data-type="json";
            }))
        }
    }
}

/// The one format whose button is the main action of a card (#51).
fn first_free(formats: &[FormatStatus]) -> Option<BookFormat> {
    formats
        .iter()
        .find(|f| f.status.is_none())
        .map(|f| f.format)
}

/// Class of a button: a card has one main action.
fn weight(primary: bool) -> &'static str {
    if primary {
        "btn primary"
    } else {
        "btn secondary"
    }
}

fn format_request(ctx: &Ctx, f: &FormatStatus, primary: bool, ids: Html) -> Html {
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
                    button class=(weight(primary)) type="submit" { (icon("confirm")) (label) }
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
    // Watch now (D108) for one episode, next to asking for it.
    let watch_now = ctx.has(Permission::RequestSeries)
        && ctx.has(Permission::RequestAutoSeries)
        && crate::watch_now::available(&ctx.state);
    html! {
        @if !seasons.is_empty() {
            section.card {
                h2.card-heading { (if de { "Staffeln und Folgen anfragen" } else { "Request seasons and episodes" }) }
                @for (season, episodes) in seasons {
                    details {
                        summary { (ctx.t.season) " " (season) }
                        @if watch_now {
                            (api_form("/api/v1/watch-now", "POST", "/watch-now/{wanted_id}", html! {
                                input type="hidden" name="kind" value="series";
                                input type="hidden" name="tvmaze_id" value=(tvmaze) data-type="int";
                                input type="hidden" name="season" value=(season) data-type="int";
                                label {
                                    (if de { "Folge" } else { "Episode" })
                                    select name="episode" data-type="int" {
                                        @for (number, name) in &episodes {
                                            option value=(number) { (number) @if let Some(name) = name { ". " (name) } }
                                        }
                                    }
                                }
                                button.btn.secondary type="submit" { (icon("play")) (watch_now_label(ctx)) }
                            }))
                        }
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
                        @let playable = f.wikidata_id.as_ref().filter(|_| watch_now);
                        @if let Some(qid) = playable { (watch_now_form(ctx, qid)) }
                        (api_form("/api/v1/wanted", "POST", "reload", html! {
                            input type="hidden" name="kind" value=(kind_value(kind));
                            @if let Some(qid) = &f.wikidata_id { input type="hidden" name="wikidata_id" value=(qid); }
                            @if let Some(id) = f.tvmaze_id { input type="hidden" name="tvmaze_id" value=(id) data-type="int"; }
                            button class=(weight(playable.is_none())) type="submit" { (icon("confirm")) (t.request_action) }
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
    Query(mut input): Query<DiscoverInput>,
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
    let may_request = ctx.has(kind.right());
    let watch_now = kind == RequestKind::Movie
        && ctx.has(Permission::RequestMovie)
        && ctx.has(Permission::RequestAutoMovie)
        && crate::watch_now::available(&ctx.state);
    let q = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    // Kept from the Books tab, where it means something.
    if kind != RequestKind::Book {
        input.match_in = None;
    }
    let parsed = DiscoverFilter::parse(&input, kind);
    let invalid = parsed.is_err();
    let filter = parsed.unwrap_or_default();
    let (found, error) = match q {
        Some(q) => {
            let rights = &caller.effective;
            match crate::wanted::discover_hits(&ctx.state, rights, q, kind, filter).await {
                Ok(found) => (found, None),
                Err(e) => (Discovered::default(), Some(e.code())),
            }
        }
        None => (Discovered::default(), None),
    };
    let hits = &found.hits;
    let kind_value = kind_value(kind);
    let address = Address::new(
        "/discover",
        &[
            ("kind", Some(kind_value)),
            ("q", q),
            ("sort", input.sort.as_deref()),
            ("year_from", input.year_from.as_deref()),
            ("year_to", input.year_to.as_deref()),
            ("language", input.language.as_deref()),
            ("match", input.match_in.as_deref()),
            ("status", input.status.as_deref()),
        ],
    );
    let active = search_controls::discover_active(&ctx, &filter);
    let tab = |value: &'static str, label: &str| {
        let mut changes = vec![("kind", Some(value))];
        if value != "book" {
            changes.push(("match", None));
        }
        html! {
            a href=(address.with(&changes)) aria-current=[(kind_value == value).then_some("page")] { (label) }
        }
    };
    let count = match (hits.len(), ctx.lang == super::Lang::De) {
        (crate::metadata::DISCOVER_LIMIT, true) => format!("Erste {} Treffer", hits.len()),
        (crate::metadata::DISCOVER_LIMIT, false) => format!("First {} hits", hits.len()),
        (n, true) => format!("{n} Treffer"),
        (1, false) => "1 hit".to_owned(),
        (n, false) => format!("{n} hits"),
    };
    let content = html! {
        div.toolbar {
            nav.segmented aria-label=(t.nav_discover) {
                (tab("movie", t.filter_movies))
                (tab("series", t.filter_series))
                @if books { (tab("book", t.filter_books)) }
            }
            form.search-form role="search" method="get" action="/discover" {
                input type="hidden" name="kind" value=(kind_value);
                div.search {
                    input type="search" name="q" value=[q] placeholder=(t.discover_placeholder) aria-label=(t.search) minlength="2" maxlength="200";
                    button.btn.secondary type="submit" { (icon("search")) (t.search) }
                }
                (search_controls::discover(&ctx, &filter, kind == RequestKind::Book, !active.is_empty()))
            }
        }
        @if let Some(code) = error {
            div.card.notice.tone-critical role="alert" {
                (icon("warning"))
                p { (t.errors.iter().find(|(c, _)| *c == code).map_or(t.error_generic, |(_, m)| m)) }
            }
        }
        @if invalid { (search_controls::invalid(&ctx)) }
        @if q.is_some() && error.is_none() { (search_controls::chips(&ctx, &address, &active, &count)) }
        (search_controls::left_out(&ctx, found.unknown))
        @if q.is_none() {
            (empty("search", t.discover_title, t.discover_hint, None))
        } @else if hits.is_empty() && error.is_none() && !active.is_empty() {
            (search_controls::empty_filtered(&ctx, &address, &active))
        } @else if hits.is_empty() && error.is_none() {
            (empty("search", t.empty_no_results_title, t.discover_empty, None))
        } @else {
            div.grid {
                @for hit in hits { (hit_card(&ctx, hit, kind, may_request, watch_now)) }
            }
        }
        @if kind == RequestKind::Book && let Some(q) = q {
            (book_by_name(&ctx, q, &formats, hits.is_empty() && active.is_empty()))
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

/// Why nothing fits (#94), for example `nichts Passendes: zu groß`.
fn why_nothing_fits(ctx: &Ctx, why: &crate::rules::NothingFits) -> String {
    let de = ctx.lang == super::Lang::De;
    if !why.missing.is_empty() {
        let languages = super::pages::language_names(ctx, &why.missing);
        return if de {
            format!("nur in anderen Sprachen, es fehlt: {languages}")
        } else {
            format!("only in other languages, missing: {languages}")
        };
    }
    let label = ctx.t.acq.rules.iter().find(|(rule, _)| *rule == why.rule);
    let label = label.map_or(why.rule.as_str(), |(_, label)| label);
    if de {
        format!("nichts Passendes: {label}")
    } else {
        format!("nothing suitable: {label}")
    }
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
                } @else if accepted == 0 && w.nothing_fits.is_none() {
                    " · " (if de { "nichts Passendes" } else { "nothing suitable" })
                }
            }
            @if let Some(why) = &w.nothing_fits { " · " (why_nothing_fits(ctx, why)) }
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
    // "Watch Now" (D108): the wish ends on its own; its page offers Keep and Remove (#52).
    let watching = w.watch_now && matches!(w.state.as_str(), "monitored" | "downloading");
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
                @if w.quality_rule {
                    p.caption { span.badge { (t.acq.raising_quality) } }
                }
                @if watching {
                    p.caption {
                        span.badge { (if de { "Nur zum Schauen" } else { "Only to watch" }) } " "
                        (if de { "Wird nach einem Tag entfernt, wenn niemand den Film behält." }
                         else { "Removed after a day unless somebody keeps it." })
                    }
                }
                @if let Some(d) = download.filter(|d| d.state == "downloading" && d.progress > 0.0) {
                    progress value=(format!("{:.3}", d.progress)) max="1" {}
                }
            }
            div.actions {
                @if watching {
                    a.btn.secondary.small href=(format!("/watch-now/{}?decide=true", w.id)) {
                        (if de { "Behalten oder entfernen" } else { "Keep or remove" })
                    }
                }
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
    const LOADING: [&str; 3] = ["queued", "downloading", "completed"];
    let (requests, wanted, downloads): (Vec<WishRequest>, Vec<Wanted>, Vec<Download>) =
        ctx.store(|s| {
            Ok((
                s.wish_requests(mine, None)?,
                s.wanted_list(mine)?,
                // Who manages downloads steers them here, so only the ones they may (D143).
                match manager {
                    true => s.downloads_for(&caller.effective.libraries, &LOADING)?,
                    false => s.downloads(&LOADING)?,
                },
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
            @if wanted.is_empty() && open.is_empty() {
                p.caption { (t.wanted_none) }
            } @else if loading.is_empty() && searching.is_empty() {
                p.caption { (t.wanted_idle) }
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
pub(crate) async fn watch_now(
    ctx: Ctx,
    Path(key): Path<String>,
    Query(query): Query<WatchNowQuery>,
) -> Result<Response, PageError> {
    let id = super::parse_id(&ctx, &key)?;
    if !crate::watch_now::may_follow(&ctx.state, ctx.caller()?, id)
        .map_err(|e| ctx.err(e.status(), e.code()))?
    {
        return Err(ctx.not_found());
    }
    let de = ctx.lang == super::Lang::De;
    let wish: Option<(String, bool)> = ctx.store(|s| {
        Ok(s.conn()
            .query_row(
                &format!(
                    "SELECT name || CASE kind WHEN 'series' THEN
                        printf(' S%02dE%02d', json_extract(scope, '$.season'),
                            json_extract(scope, '$.episode'))
                     ELSE '' END, kind = 'series'
                     FROM wanted WHERE id = ?1 AND {}",
                    crate::watch_now::FOLLOWABLE
                ),
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    })?;
    let (name, series) = wish.ok_or_else(|| ctx.not_found())?;
    let status = crate::watch_now::status_of(&ctx.state, &ctx.caller()?.effective.libraries, id)
        .map_err(|e| ctx.err(e.status(), e.code()))?
        .ok_or_else(|| ctx.not_found())?;
    let state = status["state"].as_str().unwrap_or_default();
    // A normal wish followed from here (#51): it stays anyway and nothing here can end it.
    let kept = status["kept"] == true;
    let decide = query.decide && !kept && state != "gone";
    let text = |de_text: &'static str, en: &'static str| if de { de_text } else { en };
    let searching = text(
        "Suche eine passende Version …",
        "Looking for a suitable release …",
    );
    let loading = text("Gleich geht es los …", "Starting shortly …");
    let not_found = if kept {
        text(
            "Noch keine Version gefunden, die sich sofort abspielen lässt. Der Server sucht weiter.",
            "No release found yet that plays right away. The server keeps looking.",
        )
    } else {
        text(
            "Keine Version gefunden, die sich sofort abspielen lässt.",
            "No release found that plays right away.",
        )
    };
    // `{languages}` is filled here, or by the page while it follows the wish (#94).
    let other_languages = if kept {
        text(
            "Bisher nur in anderen Sprachen gefunden, es fehlt: {languages}. Der Server sucht weiter.",
            "Only found in other languages so far, missing: {languages}. The server keeps looking.",
        )
    } else {
        text(
            "Nur in anderen Sprachen gefunden, es fehlt: {languages}.",
            "Only found in other languages, missing: {languages}.",
        )
    };
    let missing: Vec<String> =
        serde_json::from_value(status["nothing_fits"]["missing"].clone()).unwrap_or_default();
    let why = other_languages.replace("{languages}", &super::pages::language_names(&ctx, &missing));
    let failed = text(
        "Diese Version lässt sich erst später abspielen.",
        "This release can only be played later.",
    );
    // Films and episodes share the page; only the noun differs.
    let either = |film: (&'static str, &'static str), episode: (&'static str, &'static str)| {
        let (de_text, en) = if series { episode } else { film };
        text(de_text, en)
    };
    let gone = either(
        ("Der Film wurde entfernt.", "The film was removed."),
        ("Die Folge wurde entfernt.", "The episode was removed."),
    );
    let now = match state {
        "loading" if decide => either(
            ("Der Film wird vorbereitet.", "The film is being prepared."),
            (
                "Die Folge wird vorbereitet.",
                "The episode is being prepared.",
            ),
        ),
        "ready" if decide => either(
            ("Der Film ist bereit.", "The film is ready."),
            ("Die Folge ist bereit.", "The episode is ready."),
        ),
        "not_found" if !missing.is_empty() => &why,
        "not_found" => not_found,
        "failed" => failed,
        "gone" => gone,
        _ => searching,
    };
    let content = html! {
        // Deciding does not follow the wish: a film that is ready would open the player.
        section.card #watch-now data-watch-now=[(!decide).then_some(id)]
            data-searching=(searching)
            data-loading=(loading)
            data-not-found=(not_found)
            data-other-languages=(other_languages)
            data-failed=(failed)
            data-gone=(gone) {
            h2.card-heading { (name) }
            p.watch-now-state role="status" aria-live="polite" { (now) }
            @if kept {
                p.caption {
                    (either(
                        ("Der Film ist angefragt und bleibt.", "The film is requested and stays."),
                        ("Die Folge ist angefragt und bleibt.", "The episode is requested and stays."),
                    ))
                }
                div.toolbar {
                    a.btn.secondary href="/requests" { (text("Zu den Anfragen", "Back to the requests")) }
                }
            } @else {
                p.caption {
                    @if decide {
                        (either(
                            ("Er wird nach einem Tag entfernt, wenn niemand ihn behält.",
                             "It is removed after a day unless somebody keeps it."),
                            ("Sie wird nach einem Tag entfernt, wenn niemand sie behält.",
                             "It is removed after a day unless somebody keeps it."),
                        ))
                    } @else {
                        (either(
                            ("Der Film bleibt nur, wenn du ihn danach auf seiner Seite behältst.",
                             "The film stays only if you keep it on its page afterwards."),
                            ("Die Folge bleibt nur, wenn du sie danach auf der Seite der Serie behältst.",
                             "The episode stays only if you keep it on the series page afterwards."),
                        ))
                    }
                }
                div.toolbar.watch-now-actions hidden[!decide] {
                    (api_form(&format!("/api/v1/watch-now/{id}/keep"), "POST", "/requests", html! {
                        button.btn.primary type="submit" {
                            (icon("confirm"))
                            (if decide { text("Behalten", "Keep") } else { text("Stattdessen anfragen", "Request it instead") })
                        }
                    }))
                    (api_form(&format!("/api/v1/watch-now/{id}"), "DELETE", if decide { "/requests" } else { "/discover" }, html! {
                        button.btn.secondary type="submit" {
                            (icon("close"))
                            (if decide { text("Entfernen", "Remove") } else { text("Abbrechen", "Cancel") })
                        }
                    }))
                    @if decide && state == "ready" {
                        a.btn.secondary href=(format!("/watch-now/{id}")) { (icon("play")) (watch_now_label(&ctx)) }
                    }
                }
                // Waiting is no dead end: the title and the requests stay one tap away.
                div.toolbar {
                    @if let Some(title) = status["title_id"].as_i64() {
                        a.btn.secondary href=(format!("/titles/{title}")) {
                            (icon("play"))
                            (text("Zum Titel", "Open title"))
                        }
                    }
                    a.btn.secondary href="/requests" { (text("Zu den Anfragen", "Back to the requests")) }
                }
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
    use serde_json::{Value, json};

    use crate::server::router;
    use crate::server::testing::*;

    /// A film made to be watched now, a lasting wish for another, and a session.
    async fn two_wishes() -> (
        tempfile::TempDir,
        crate::server::AppState,
        axum::Router,
        String,
    ) {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO wanted (id, kind, name, wikidata_id, state, watch_now, created_at,
                        updated_at) VALUES
                        (1, 'movie', 'Nur heute', 'Q1', 'monitored', 1, 0, 0),
                        (2, 'movie', 'Für immer', 'Q2', 'monitored', 0, 0, 0);",
                )
            })
            .unwrap()
            .unwrap();
        (dir, state, app, owner)
    }

    fn speak(state: &crate::server::AppState, language: &str) {
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO server_setting (key, value) VALUES ('language', ?1)
                     ON CONFLICT (key) DO UPDATE SET value = ?1",
                    [language],
                )
            })
            .unwrap()
            .unwrap();
    }

    /// #51: a wish that stays offers no action that would fail; one made to watch keeps both.
    #[tokio::test]
    async fn watch_now_page_tells_a_kept_wish_apart() {
        let (_dir, state, app, owner) = two_wishes().await;
        for (language, keep, cancel, hint, stays) in [
            (
                "de",
                "Stattdessen anfragen",
                "Abbrechen",
                "Der Film bleibt nur",
                "Der Film ist angefragt und bleibt.",
            ),
            (
                "en",
                "Request it instead",
                "Cancel",
                "The film stays only",
                "The film is requested and stays.",
            ),
        ] {
            speak(&state, language);
            let (_, new) = page(&app, "/watch-now/1", Some(&owner)).await;
            let (_, kept) = page(&app, "/watch-now/2", Some(&owner)).await;
            for text in [keep, hint, "/api/v1/watch-now/"] {
                assert!(new.contains(text), "{text}");
                assert!(!kept.contains(text), "{text}");
            }
            // Dialogs of every page have a "Cancel" too, so only the new wish is asked.
            assert!(new.contains(cancel));
            assert!(kept.contains(stays) && !new.contains(stays));
            assert!(kept.contains(r#"<a class="btn secondary" href="/requests">"#));
            assert!(kept.contains(r#"data-watch-now="2""#), "still followed");
        }
    }

    /// Waiting for the film is not a dead end: title and requests are one tap away (#51).
    #[tokio::test]
    async fn watch_now_page_leads_to_title_and_requests() {
        let (_dir, state, app, owner) = two_wishes().await;
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO title (id, kind, name, created_at, updated_at, authors)
                        VALUES (2, 'movie', 'Nur heute', 0, 0, '[]');
                     UPDATE wanted SET title_id = 2 WHERE id = 1;",
                )
            })
            .unwrap()
            .unwrap();
        let (_, markup) = page(&app, "/watch-now/1", Some(&owner)).await;
        assert!(markup.contains(r#"<a class="btn secondary" href="/titles/2">"#));
        assert!(markup.contains(r#"<a class="btn secondary" href="/requests">"#));
        assert!(markup.contains("Open title"));
        assert!(markup.contains("Back to the requests"));
        speak(&state, "de");
        let (_, markup) = page(&app, "/watch-now/1", Some(&owner)).await;
        assert!(markup.contains("Zum Titel"));
        assert!(markup.contains("Zu den Anfragen"));
    }

    /// #52: the list marks the film that goes again and leads to Keep and Remove; kept, it reads
    /// like any other wish.
    #[tokio::test]
    async fn requests_page_marks_films_fetched_only_to_watch() {
        let (_dir, state, app, owner) = two_wishes().await;
        let row = |markup: &str, name: &str| {
            let start = markup.find(name).unwrap();
            markup[start..start + markup[start..].find("</li>").unwrap()].to_owned()
        };
        for (language, label, end) in [
            ("de", "Nur zum Schauen", "Wird nach einem Tag entfernt"),
            ("en", "Only to watch", "Removed after a day"),
        ] {
            speak(&state, language);
            let (_, markup) = page(&app, "/requests", Some(&owner)).await;
            let marked = row(&markup, "Nur heute");
            assert!(marked.contains(label) && marked.contains(end));
            assert!(marked.contains("/watch-now/1?decide=true"));
            let lasting = row(&markup, "Für immer");
            assert!(!lasting.contains(label) && !lasting.contains("/watch-now/"));
        }
        let (_, markup) = page(&app, "/watch-now/1?decide=true", Some(&owner)).await;
        assert!(markup.contains("Keep") && markup.contains("Remove"));
        assert!(!markup.contains("data-watch-now="), "does not jump away");

        let keep = request(
            "POST",
            "/api/v1/watch-now/1/keep",
            Some(&owner),
            serde_json::json!(null),
        );
        assert_eq!(send(&app, keep).await.0, StatusCode::OK);
        let (_, markup) = page(&app, "/requests", Some(&owner)).await;
        assert!(!markup.contains("Only to watch"));
    }

    /// #59: the address carries every choice, tabs keep what the next kind has, chips drop one
    /// filter each, and a wrong value is said instead of failing the page.
    #[tokio::test]
    async fn discover_keeps_sort_and_filters_in_the_address() {
        let (_dir, state) = state();
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO library (name, kind, path, created_at) VALUES ('B', 'book', '/b', 0)",
                )
            })
            .unwrap()
            .unwrap();
        speak(&state, "de");
        let app = router(state.with_metadata(std::sync::Arc::new(Nothing)));
        let owner = owner_token(&app).await;
        let (_, plain) = page(&app, "/discover?kind=book&q=Harbor", Some(&owner)).await;
        assert!(plain.contains(r#"<select name="sort">"#));
        assert!(
            plain.contains("<details><summary>Filter</summary>"),
            "closed"
        );
        assert!(!plain.contains(r#"class="chips""#));
        assert!(plain.contains(r#"<select name="match">"#));

        let uri = "/discover?kind=book&q=Harbor&sort=newest&year_from=1990&language=de&match=title&status=new";
        let (_, markup) = page(&app, uri, Some(&owner)).await;
        assert!(markup.contains("<details open><summary>Filter</summary>"));
        assert!(markup.contains(r#"<option value="newest" selected>"#));
        assert!(markup.contains(r#"<option value="de" selected>Deutsch</option>"#));
        for (chip, href) in [
            (
                "Ab 1990",
                "/discover?kind=book&amp;q=Harbor&amp;sort=newest&amp;language=de&amp;match=title&amp;status=new",
            ),
            (
                "Originalsprache: Deutsch",
                "/discover?kind=book&amp;q=Harbor&amp;sort=newest&amp;year_from=1990&amp;match=title&amp;status=new",
            ),
        ] {
            assert!(
                markup.contains(&format!(
                    r#"href="{href}" aria-label="Filter entfernen: {chip}""#
                )),
                "{chip}"
            );
        }
        assert!(markup.contains(
            r#"href="/discover?kind=book&amp;q=Harbor&amp;sort=newest">Filter zurücksetzen"#
        ));
        assert!(markup.contains("Kein Treffer mit diesen Filtern"));
        // Films have no "search in"; the rest goes along.
        assert!(markup.contains(r#"href="/discover?kind=movie&amp;q=Harbor&amp;sort=newest&amp;year_from=1990&amp;language=de&amp;status=new""#));

        let (status, markup) = page(
            &app,
            "/discover?kind=movie&q=Harbor&year_from=abc",
            Some(&owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(markup.contains("Diese Filter gibt es so nicht"));
        // Left over from the Books tab.
        let (_, markup) = page(
            &app,
            "/discover?kind=movie&q=Harbor&match=title",
            Some(&owner),
        )
        .await;
        assert!(!markup.contains("Diese Filter gibt es so nicht"));
    }

    /// Sources that answer and know nothing.
    struct Nothing;

    impl crate::metadata::Http for Nothing {
        fn get_json(
            &self,
            _: &str,
            _: &[(&str, String)],
        ) -> Result<Option<serde_json::Value>, crate::metadata::MetaError> {
            Ok(Some(
                serde_json::json!({"search": [], "query": {"search": []}, "docs": []}),
            ))
        }
    }

    /// #60: the library page sorts, narrows by year and keeps both when the kind changes.
    #[tokio::test]
    async fn library_page_sorts_and_narrows_by_year() {
        let (_dir, state) = state();
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'A', 'movie', '/a', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                        (1, 'movie', 'Anker', 1990, 0, 0), (2, 'movie', 'Boje', 2010, 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id)
                        VALUES (1, '1.mkv', 1, 0, 0, 1), (1, '2.mkv', 1, 0, 0, 2);",
                )
            })
            .unwrap()
            .unwrap();
        speak(&state, "de");
        let app = router(state);
        let owner = owner_token(&app).await;
        let (_, plain) = page(&app, "/", Some(&owner)).await;
        assert!(plain.find("Anker") < plain.find("Boje"));
        assert!(plain.contains(r#"<details class="search-options"><summary>"#));
        let (_, newest) = page(&app, "/?sort=newest", Some(&owner)).await;
        assert!(newest.find("Boje") < newest.find("Anker"));
        let (_, late) = page(&app, "/?sort=newest&year_from=2000", Some(&owner)).await;
        assert!(late.contains("Boje") && !late.contains("Anker"));
        assert!(late.contains(r#"href="/?kind=movie&amp;sort=newest&amp;year_from=2000""#));
        assert!(late.contains(r#"href="/?sort=newest">Filter zurücksetzen"#));
    }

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

    /// #94: a wish says why nothing fits: the language only when every release of the title lacks
    /// it, and nothing when there was no hit, no search yet, or only other titles.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_wish_says_why_nothing_fits() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO command (id, kind, payload, reason, state, account_id, created_at)
                       SELECT 1, 'wanted', '{\"kind\":\"movie\",\"name\":\"Fernweh\"}', '', 'executed', id, 0
                       FROM account;
                     INSERT INTO wanted (id, kind, name, wikidata_id, state, command_id, created_at, updated_at)
                       VALUES (1, 'movie', 'Fernweh', 'Q91', 'monitored', 1, 0, 0);",
                )
            })
            .unwrap()
            .unwrap();
        let language = r#"{"rule":"language_missing","values":{"missing":"ger","release":"eng"}}"#;
        let large = r#"{"rule":"size_too_large","values":{}}"#;
        let other = r#"{"rule":"title_mismatch","values":{}}"#;
        let both = format!("{language},{large}");
        let missing = json!({"rule": "language_missing", "missing": ["ger"]});
        let cases: [(Option<usize>, &[&str], Value, &str); 7] = [
            (None, &[], Value::Null, "not searched yet"),
            (Some(0), &[], Value::Null, "nothing found"),
            (
                Some(0),
                &[language, &both, other],
                missing,
                "only in other languages, missing: German",
            ),
            (
                Some(0),
                &[language, language, large],
                json!({"rule": "size_too_large"}),
                "nothing suitable: too large",
            ),
            (Some(0), &[other], Value::Null, "nothing suitable"),
            (Some(1), &[language], Value::Null, "Last searched"),
            // A later search without a hit replaces the reason.
            (Some(0), &[], Value::Null, "nothing found"),
        ];
        for (n, (accepted, releases, expected, shown)) in cases.into_iter().enumerate() {
            state
                .with_store(|s| -> Result<(), crate::store::StoreError> {
                    for rules in releases {
                        s.conn().execute(
                            "INSERT INTO release_decision
                               (wanted_id, run_id, indexer, name, outcome, rules, score, created_at)
                             VALUES (1, ?1, 'ix', 'r', 'rejected', ?2, 0, 0)",
                            rusqlite::params![format!("search-{n}"), format!("[{rules}]")],
                        )?;
                    }
                    if accepted.is_some() {
                        s.record_wish_search(1, 1_700_000_000, Some(releases.len()), accepted)?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            let get = async |uri: &str| {
                send(&app, request("GET", uri, Some(&owner), Value::Null))
                    .await
                    .1
            };
            let wanted = get("/api/v1/wanted").await;
            assert_eq!(
                wanted["wanted"][0]["nothing_fits"], expected,
                "{n}: {wanted}"
            );
            let requests = get("/api/v1/requests").await;
            assert_eq!(
                requests["requests"][0]["nothing_fits"], expected,
                "{n}: {requests}"
            );
            let status = get("/api/v1/watch-now/1").await;
            assert_eq!(status["nothing_fits"], expected, "{n}: {status}");
            let (_, html) = page(&app, "/requests", Some(&owner)).await;
            assert!(html.contains(shown), "{n}: {html}");
            let (_, html) = page(&app, "/watch-now/1", Some(&owner)).await;
            let named = html.contains("Only found in other languages so far, missing: German.");
            assert_eq!(named, expected["missing"].is_array(), "{n}: {html}");
        }
    }

    #[test]
    fn remaining_time_reads_at_a_glance() {
        assert_eq!(super::eta(20), "< 1 min");
        assert_eq!(super::eta(12 * 60 + 10), "~ 12 min");
        assert_eq!(super::eta(535 * 60 + 3), "~ 8 h 55 min");
    }
}
