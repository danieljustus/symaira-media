//! Viewer pages: library, title, player, account; public pages: setup, sign-in, invitation.

use std::collections::HashMap;

use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::Response;
use maud::{Html, html};
use serde::Deserialize;
use symmedia_domain::permissions::Permission;

use super::i18n::Texts;
use super::search_controls::{self, Address};
use super::title_page::{self, Play};
use super::{
    Ctx, Head, Lang, Nav, PageError, bare, duration, icon, parse_id, redirect, safe_next, shell,
    time,
};
use crate::accounts::AccountKind;
use crate::catalog::{TitleFile, TitleSummary};
use crate::library::Library;
use crate::playback::Progress;
use crate::probe::StreamKind;
use crate::reviews::{self, Review};
use crate::search_filter::TitleFilter;

/// Form with a status line; app.js sends it as JSON to `api` (D18).
pub(crate) fn api_form(api: &str, method: &str, next: &str, body: Html) -> Html {
    html! {
        form data-api=(api) data-method=(method) data-next=(next) novalidate {
            (body)
            p.form-status role="status" aria-live="polite" {}
        }
    }
}

pub(crate) fn field(label: &str, hint: Option<&str>, input: Html) -> Html {
    html! {
        label.field {
            span.field-label { (label) }
            (input)
            @if let Some(hint) = hint { span.field-hint { (hint) } }
        }
    }
}

pub(crate) fn empty(
    icon_name: &str,
    title: &str,
    text: &str,
    action: Option<(&str, &str)>,
) -> Html {
    html! {
        div.card.empty {
            (icon(icon_name))
            h2 { (title) }
            p { (text) }
            @if let Some((href, label)) = action {
                a.btn.primary href=(href) { (label) }
            }
        }
    }
}

pub(crate) fn kind_label(ctx: &Ctx, kind: &str) -> &'static str {
    match kind {
        "series" => ctx.t.series,
        "book" => ctx.t.book,
        "audiobook" => ctx.t.audiobook,
        _ => ctx.t.movie,
    }
}

fn episode_label(ctx: &Ctx, season: Option<u32>, episode: Option<u32>) -> Option<String> {
    Some(format!(
        "{} {} · {}{}",
        ctx.t.season, season?, ctx.t.episode_short, episode?
    ))
}

#[derive(Deserialize)]
pub(crate) struct LibraryQuery {
    kind: Option<String>,
    q: Option<String>,
    sort: Option<String>,
    year_from: Option<String>,
    year_to: Option<String>,
}

pub(crate) async fn library(
    ctx: Ctx,
    Query(query): Query<LibraryQuery>,
) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?;
    let scope = &caller.effective.libraries;
    let kind = match query.kind.as_deref() {
        Some("movie") => Some("movie"),
        Some("series") => Some("series"),
        Some("book") => Some("book"),
        Some("ebook") => Some("ebook"),
        Some("audiobook") => Some("audiobook"),
        _ => None,
    };
    // Books and audiobooks are formats of one work (D64): one books area lists every book work
    // and narrows by format (D107).
    let books_kind = matches!(kind, Some("book" | "ebook" | "audiobook"));
    let q = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let parsed = TitleFilter::parse(&query.sort, &query.year_from, &query.year_to);
    let invalid = parsed.is_err();
    let order = parsed.unwrap_or_default();
    let address = Address::new(
        "/",
        &[
            ("kind", kind),
            ("q", q),
            ("sort", query.sort.as_deref()),
            ("year_from", query.year_from.as_deref()),
            ("year_to", query.year_to.as_deref()),
        ],
    );
    let active = search_controls::library_active(&ctx, &order);
    // The shelf of started titles belongs to the plain page only.
    let plain = kind.is_none() && q.is_none() && order == TitleFilter::default();
    let profile = caller.profile;
    let manage = ctx.has(Permission::ServerManage);
    let (libraries, mut titles, items, books, arrived, unmatched, posters_missing) =
        ctx.store(|s| {
            let (items, books, arrived) = match profile {
                Some(p) if plain => (
                    s.continue_watching(p, &caller.effective)?,
                    s.continue_books(p, &caller.effective)?,
                    s.arrivals(caller.account.id, p, &caller.effective)?,
                ),
                _ => (Vec::new(), Vec::new(), Vec::new()),
            };
            let title_kind = match kind {
                Some("ebook" | "audiobook") => Some("book"),
                other => other,
            };
            Ok((
                s.list_libraries(scope)?,
                s.search_titles(&caller.effective, title_kind, q, order)?,
                items,
                books,
                arrived,
                s.unmatched_file_count(scope)?,
                manage && s.posters_need_tmdb_key()?,
            ))
        })?;
    match kind {
        Some("ebook") => titles.retain(|t| t.formats.iter().any(|f| f == "ebook")),
        Some("audiobook") => titles.retain(|t| t.formats.iter().any(|f| f == "audiobook")),
        _ => {}
    }
    // The plain page lists every title, so the wishes that came (D120) are among them.
    let arrived: Vec<&TitleSummary> = arrived
        .iter()
        .filter_map(|a| titles.iter().find(|t| t.id == a.title_id))
        .collect();
    let waiting = if plain { super::open_requests(&ctx) } else { 0 };
    let proposals = if plain {
        super::open_proposals(&ctx)
    } else {
        0
    };
    // Areas only for kinds the caller has a visible library of (D61).
    let has_kind = |k: crate::library::LibraryKind| libraries.iter().any(|l| l.kind == k);
    let filter = |value: Option<&'static str>, label: &str, current: bool| {
        let href = address.with(&[("kind", value)]);
        html! { a href=(href) aria-current=[current.then_some("page")] { (label) } }
    };
    // Empty-state folders in the order of the filter above (D61).
    let mut folders: Vec<&Library> = libraries.iter().collect();
    folders.sort_by_key(|l| l.kind);
    let content = html! {
        div.toolbar {
            nav.segmented aria-label=(t.titles) {
                (filter(None, t.filter_all, kind.is_none()))
                (filter(Some("movie"), t.filter_movies, kind == Some("movie")))
                (filter(Some("series"), t.filter_series, kind == Some("series")))
                @if has_kind(crate::library::LibraryKind::Book) || has_kind(crate::library::LibraryKind::Audiobook) {
                    (filter(Some("book"), t.filter_books, books_kind))
                }
            }
            @if books_kind {
                nav.segmented aria-label=(t.filter_format) {
                    (filter(Some("book"), t.filter_all, kind == Some("book")))
                    (filter(Some("ebook"), t.read, kind == Some("ebook")))
                    (filter(Some("audiobook"), t.listen, kind == Some("audiobook")))
                }
            }
            form.search-form role="search" method="get" action="/" {
                @if let Some(k) = kind { input type="hidden" name="kind" value=(k); }
                div.search {
                    input type="search" name="q" value=[q] placeholder=(t.search_placeholder) aria-label=(t.search);
                    button.btn.secondary type="submit" { (icon("search")) (t.search) }
                }
                (search_controls::library(&ctx, &order, q.is_some()))
            }
            // One group, so the links wrap together instead of spreading over the row.
            div.actions {
                a.btn.secondary href="/tonight" { (icon("team")) (t.tonight_title) }
                @if profile.is_some() {
                    a.btn.secondary href="/history" { (icon("history")) (t.history_title) }
                    a.btn.secondary href="/watchlist" { (icon("time")) (t.watchlist_title) }
                }
            }
        }
        @if invalid { (search_controls::invalid(&ctx)) }
        (search_controls::chips(&ctx, &address, &active, &format!("{} {}", titles.len(), t.titles)))
        @if waiting > 0 {
            p.notice.tone-info #open-requests-notice {
                span { (icon("team")) @if waiting == 1 { (t.requests_wait_one) } @else { (waiting) " " (t.requests_wait) } }
                " " a href="/requests" { (t.requests_open_action) }
            }
        }
        @if proposals > 0 {
            p.notice.tone-info #open-proposals-notice {
                span { (icon("confirm")) @if proposals == 1 { (t.prop.waits_one) } @else { (proposals) " " (t.prop.waits) } }
                " " a href="/manage/proposals" { (t.prop.open) }
            }
        }
        @if !items.is_empty() {
            h2.section-label { (t.continue_watching) }
            div.shelf {
                @for item in &items {
                    div.card.continue {
                        @let done = item.progress.duration.filter(|d| *d > 0.0 && !item.up_next).map(|d| item.progress.position / d);
                        (still(item.backdrop.as_deref().or(item.poster.as_deref()), if item.kind == "series" { "list" } else { "video" }, done))
                        a.card-title href=(format!("/watch/{}", item.progress.file_id)) { (item.title) }
                        @if let Some(label) = episode_label(&ctx, item.season, item.episode) {
                            span.card-meta { (label) @if let Some(name) = &item.episode_name { " · " (name) } }
                        }
                        @if item.up_next { span.card-kind { (t.up_next) } }
                        (api_form(&format!("/api/v1/continue/{}", item.progress.file_id), "DELETE", "reload", html! {
                            button.btn.secondary.small.icon-only type="submit" title=(t.continue_remove)
                                aria-label=(format!("{}: {}", t.continue_remove, item.title)) { (icon("close")) }
                        }))
                    }
                }
            }
        }
        (super::books::continue_cards(&ctx, &books))
        @if !arrived.is_empty() {
            h2.section-label #arrived { (t.arrived_heading) " · " (arrived.len()) }
            div.shelf {
                @for title in &arrived {
                    a.card.cover-tile href=(format!("/titles/{}", title.id)) {
                        div.cover-slot {
                            @if let Some(poster) = &title.poster {
                                img src=(sized(poster, 640)) alt="" loading="lazy" decoding="async";
                            } @else { (icon("video")) }
                        }
                        span.card-title { (title.name) }
                        span.card-meta {
                            (kind_label(&ctx, &title.kind))
                            @if let Some(year) = title.year { " · " (year) }
                        }
                    }
                }
            }
        }
        @if libraries.is_empty() {
            @if ctx.has(Permission::LibraryEdit) && ctx.state.media_root().is_some() {
                div.card.empty {
                    (icon("folder-add"))
                    h2 { (t.empty_no_library_title) }
                    p { (t.empty_create_media_text) " " span.code { (ctx.state.media_root().map(|r| r.to_string_lossy().into_owned()).unwrap_or_default()) } }
                    (api_form("/api/v1/libraries/media-folder", "POST", "reload", html! {
                        button.btn.primary type="submit" { (icon("folder-add")) (t.empty_create_media) }
                    }))
                    @if ctx.advanced() { a href="/manage/libraries" { (t.add_folder) } }
                }
            } @else if ctx.has(Permission::LibraryEdit) {
                (empty("folder-add", t.empty_no_library_title, t.empty_no_library_text, Some(("/manage/libraries", t.add_folder))))
            } @else {
                (empty("folder", t.empty_no_library_title, t.empty_no_library_ask, None))
            }
        } @else if titles.is_empty() {
            @if !active.is_empty() {
                (search_controls::empty_filtered(&ctx, &address, &active))
            } @else if q.is_some() || kind.is_some() {
                (empty("search", t.empty_no_results_title, t.empty_no_results_text, Some(("/", t.filter_all))))
            } @else if ctx.has(Permission::LibraryEdit) && unmatched > 0 {
                div data-await-titles {
                    (empty("time", t.empty_no_titles_title, t.empty_no_titles_text, Some(("/manage/libraries#unmatched", t.open_unmatched))))
                }
            } @else if ctx.has(Permission::LibraryEdit) {
                div.card.empty data-await-titles {
                    (icon("folder-add"))
                    h2 { (t.empty_media_title) }
                    p { (t.empty_media_text) }
                    ul.folder-list {
                        @for library in &folders {
                            li { strong { (library.name) } " " span.code { (library.path) } }
                        }
                    }
                }
            } @else {
                div data-await-titles {
                    (empty("time", t.empty_no_titles_title, t.empty_no_titles_text, None))
                }
            }
        } @else {
            @if ctx.has(Permission::LibraryEdit) && unmatched > 0 && plain {
                p.notice { (icon("warning")) (t.unmatched_notice) " " a href="/manage/libraries#unmatched" { (t.open_unmatched) } }
            }
            @if posters_missing && plain {
                p.notice.artwork-hint { span { (icon("warning")) (t.posters_missing_notice) } " " a href="/manage/services#tmdb" { (t.open_artwork_key) } }
            }
            h2.section-label { (t.titles) " · " (titles.len()) }
            div.grid.library-grid {
                @for title in &titles {
                    a.card.title-card href=(format!("/titles/{}", title.id)) {
                        @if let Some(poster) = &title.poster {
                            @let (w, h) = poster_size(title.poster_aspect);
                            img.card-poster.fixed[title.poster_aspect.is_none()]
                                src=(sized(poster, 640)) alt="" width=(w) height=(h) loading="lazy" decoding="async";
                        }
                        span.card-kind { (kind_label(&ctx, &title.kind)) }
                        span.card-title { (title.name) }
                        span.card-meta {
                            @if !title.authors.is_empty() { (title.authors.join(", ")) " · " }
                            @if let Some(year) = title.year { (year) " · " }
                            (title.file_count) " " (if title.file_count == 1 { t.file_one } else { t.files_count })
                        }
                    }
                }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.library_title,
            subtitle: Some(t.library_subtitle),
            nav: Nav::Library,
            scripts: &[],
        },
        content,
    ))
}

/// The scaled copy of a picture for a slot this many pixels long (twice the size on the page).
pub(crate) fn sized(url: &str, pixels: u32) -> String {
    format!("{url}&w={pixels}")
}

/// The 16:9 picture of a tile in a shelf with how far it is (0 to 1); without artwork the symbol
/// of its kind.
pub(crate) fn still(url: Option<&str>, symbol: &str, done: Option<f64>) -> Html {
    html! {
        div.still {
            @if let Some(url) = url { img src=(sized(url, 640)) alt="" loading="lazy" decoding="async"; }
            @else { (icon(symbol)) }
            @if let Some(done) = done { div.done { progress value=(format!("{done:.3}")) max="1" {} } }
        }
    }
}

/// `width` and `height` attributes for a cover: the browser reserves the real ratio while the
/// image loads (no inline style, the CSP forbids it). Clamped like the Apple app
/// (`MainView.swift`); without a known ratio the 2:3 poster slot stays.
pub(crate) fn poster_size(aspect: Option<f64>) -> (u32, u32) {
    const WIDTH: f64 = 200.0;
    let ratio = aspect
        .filter(|a| a.is_finite() && *a > 0.0)
        .map_or(2.0 / 3.0, |a| a.clamp(0.5, 1.5));
    (WIDTH as u32, (WIDTH / ratio).round() as u32)
}

/// ISO 639-2 codes with their German and English names.
const LANGUAGE_NAMES: &[(&str, &str, &str)] = &[
    ("ger", "Deutsch", "German"),
    ("deu", "Deutsch", "German"),
    ("eng", "Englisch", "English"),
    ("fre", "Französisch", "French"),
    ("fra", "Französisch", "French"),
    ("spa", "Spanisch", "Spanish"),
    ("ita", "Italienisch", "Italian"),
    ("tur", "Türkisch", "Turkish"),
    ("jpn", "Japanisch", "Japanese"),
    ("und", "unbekannt", "unknown"),
];

/// The name of one language code in the page language; unknown codes stay as they are.
pub(crate) fn language_name(lang: Lang, code: &str) -> &str {
    LANGUAGE_NAMES
        .iter()
        .find(|(c, _, _)| *c == code)
        .map_or(code, |(_, de, en)| if lang == Lang::De { de } else { en })
}

/// Code → name for the page language, for the player's track menu.
pub(crate) fn language_map(lang: Lang) -> serde_json::Map<String, serde_json::Value> {
    LANGUAGE_NAMES
        .iter()
        .map(|(code, _, _)| ((*code).to_owned(), language_name(lang, code).into()))
        .collect()
}

/// Language names instead of ISO 639-2 codes (`ger` reads as Deutsch); unknown codes stay.
pub(crate) fn language_names(ctx: &Ctx, codes: &[String]) -> String {
    codes
        .iter()
        .map(|code| language_name(ctx.lang, code))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Audio languages of a file by name (D76); a track without a language reads as unknown.
fn audio_languages(ctx: &Ctx, file: &TitleFile) -> String {
    let langs: Vec<&str> = file
        .streams
        .iter()
        .filter(|s| s.kind == StreamKind::Audio)
        .map(|s| language_name(ctx.lang, s.language.as_deref().unwrap_or("und")))
        .collect();
    langs.join(", ")
}

/// Languages of the subtitles the player can show: text tracks inside the file.
fn subtitle_languages(ctx: &Ctx, file: &TitleFile) -> String {
    let mut names: Vec<String> = Vec::new();
    for stream in &file.streams {
        if !crate::subtitles::is_text(stream) {
            continue;
        }
        let tag = stream
            .language
            .as_deref()
            .and_then(crate::languages::tag)
            .unwrap_or_default();
        let code = tag.split('-').next().unwrap_or_default();
        let name = crate::languages::name(code, ctx.lang == Lang::De)
            .unwrap_or(language_name(ctx.lang, "und"))
            .to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// More than stars (D129): stars per aspect and a note, folded away until there is something.
fn review_form(ctx: &Ctx, title: &TitleSummary, review: &Review) -> Html {
    let t = ctx.t;
    let audiobook = title.formats.iter().any(|f| f == "audiobook");
    html! {
        details open[!review.is_empty()] {
            summary { (t.review_heading) }
            (api_form(&format!("/api/v1/titles/{}/review", title.id), "PUT", "reload", html! {
                div.row {
                    @for aspect in reviews::aspects(&title.kind, audiobook) {
                        (field(aspect_label(t, aspect), None, html! {
                            select name=(aspect) data-in="aspects" data-type="float" {
                                option value="" { "–" }
                                @for half in 1..=10i32 {
                                    @let stars = f64::from(half) / 2.0;
                                    option value=(stars) selected[review.aspects.get(*aspect) == Some(&stars)] {
                                        (super::history::stars_text(ctx, stars)) " ★"
                                    }
                                }
                            }
                        }))
                    }
                }
                (field(t.review_note, Some(t.review_private), html! {
                    textarea name="note" rows="4" maxlength=(reviews::MAX_NOTE) data-type="clearable" { (review.note) }
                }))
                button.btn.secondary.small type="submit" { (t.review_save) }
            }))
        }
    }
}

fn aspect_label(t: &Texts, aspect: &str) -> &'static str {
    match aspect {
        "story" => t.aspect_story,
        "acting" => t.aspect_acting,
        "picture" => t.aspect_picture,
        "sound" => t.aspect_sound,
        "characters" => t.aspect_characters,
        "style" => t.aspect_style,
        _ => t.aspect_narration,
    }
}

/// Labels of the stored ratings; a rating from another country than the server's names its
/// country, so "no rating known" next to a foreign "0+" is no contradiction.
fn rating_labels(ratings: &[crate::ratings::Rating], country: &str) -> Vec<String> {
    ratings
        .iter()
        .filter(|r| r.system != crate::ratings::MANUAL)
        .map(|r| {
            let label = r
                .label
                .clone()
                .unwrap_or_else(|| format!("{} {}", r.system, r.min_age));
            match r.country.as_deref() {
                Some(c) if c != country => format!("{c} {label}"),
                _ => label,
            }
        })
        .collect()
}

fn file_row(
    ctx: &Ctx,
    file: &TitleFile,
    progress: Option<&Progress>,
    play: bool,
    replace: Option<i64>,
) -> Html {
    let t = ctx.t;
    let resume = progress.filter(|p| !p.watched && p.position > 0.0);
    let watched = progress.is_some_and(|p| p.watched);
    let subtitles = subtitle_languages(ctx, file);
    let has_profile = ctx.caller.as_ref().is_some_and(|c| c.profile.is_some());
    html! {
        div.file-row {
            div.file-info {
                // The file path is for people who manage folders (D76); everyone else sees the facts.
                @if ctx.advanced() && let Some(path) = &file.rel_path {
                    span.card-title { span.code { (path) } }
                }
                span.card-meta {
                    @if let Some(d) = file.duration { (duration(d)) " · " }
                    @if let Some(height) = file.streams.iter().find(|s| s.kind == crate::probe::StreamKind::Video).and_then(|s| s.height) {
                        (height) "p · "
                    }
                    (t.audio) ": " (audio_languages(ctx, file))
                    @if !subtitles.is_empty() { " · " (t.subtitles) ": " (subtitles) }
                    @if watched { " · " (icon("confirm")) (t.watched) }
                }
                @if let (Some(p), Some(d)) = (resume, file.duration.filter(|d| *d > 0.0)) {
                    progress value=(p.position) max=(d) {}
                }
            }
            @if play {
                a.btn.secondary href=(format!("/watch/{}", file.id)) {
                    (icon("play")) (if resume.is_some() { t.resume } else { t.play })
                }
            }
            @if has_profile {
                @let (method, label) = if watched { ("DELETE", t.mark_unwatched) } else { ("PUT", t.mark_watched) };
                (api_form(&format!("/api/v1/files/{}/watched", file.id), method, "reload", html! {
                    button.btn.secondary.small.icon-only.is-on[watched] type="submit" title=(label) aria-label=(label) {
                        (icon("confirm"))
                    }
                }))
            }
            @if let Some(title) = replace { (super::wishes::quality_replacement(ctx, title, file.id)) }
        }
    }
}

pub(crate) async fn title(ctx: Ctx, Path(key): Path<String>) -> Result<Response, PageError> {
    let t = ctx.t;
    let id = parse_id(&ctx, &key)?;
    let caller = ctx.caller()?;
    let scope = &caller.effective.libraries;
    let with_paths = caller.effective.has(Permission::LibraryEdit);
    let profile = caller.profile;
    let parent = caller.effective.has(Permission::ProfilesManage);
    let (title, episodes, files, progress, ratings, country, up_next) = ctx.store(|s| {
        let Some(title) = s.title(id, &caller.effective)? else {
            return Ok((
                None,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                String::new(),
                None,
            ));
        };
        let files = s.title_files(id, scope, with_paths)?;
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let progress = match profile {
            Some(p) => s.progress_for_files(p, &ids)?,
            None => Vec::new(),
        };
        let up_next = match profile {
            Some(p) if title.summary.kind == "series" => s.up_next(p, id, &caller.effective)?,
            _ => None,
        };
        Ok((
            Some(title),
            s.episodes(id)?,
            files,
            progress,
            s.title_ratings(id)?,
            s.country()?,
            up_next,
        ))
    })?;
    // Stars and watchlist mark of the active profile (M4 phase 5, R16).
    let marks = match (profile, title.is_some()) {
        (Some(p), true) => {
            Some(ctx.store(|s| Ok((s.title_marks(p, id)?, s.has_manual_view(p, id)?)))?)
        }
        _ => None,
    };
    let review = match (profile, title.is_some()) {
        (Some(p), true) => ctx.store(|s| s.review(p, id))?,
        _ => Review::default(),
    };
    // What the household saw and how it rated (#1, D101): not for guests.
    let household = match (profile, title.is_some(), ctx.caller.as_ref()) {
        (Some(p), true, Some(c)) if c.account.kind != AccountKind::Guest => {
            ctx.store(|s| s.household_views(p, id))?
        }
        _ => Vec::new(),
    };
    let age = crate::ratings::title_age(&ratings, &country);
    let manual = ratings
        .iter()
        .find(|r| r.system == crate::ratings::MANUAL)
        .map(|r| r.min_age);
    let rating_labels = rating_labels(&ratings, &country);
    let title = title.ok_or_else(|| ctx.not_found())?;
    let progress: HashMap<i64, Progress> = progress.into_iter().map(|p| (p.file_id, p)).collect();
    let mut by_episode: HashMap<i64, Vec<&TitleFile>> = HashMap::new();
    for file in &files {
        if let Some(e) = file.episode_id {
            by_episode.entry(e).or_default().push(file);
        }
    }
    // Next up: where the profile is in a series, else the first file that is not watched yet.
    let ordered: Vec<&TitleFile> = episodes
        .iter()
        .flat_map(|e| by_episode.get(&e.id).into_iter().flatten().copied())
        .chain(files.iter().filter(|f| f.episode_id.is_none()))
        .collect();
    let next = up_next.or_else(|| {
        ordered
            .iter()
            .find(|f| !progress.get(&f.id).is_some_and(|p| p.watched))
            .or(ordered.first())
            .map(|f| f.id)
    });
    // The page starts it at the top: the row of an episode may be far down.
    let next_episode = files
        .iter()
        .find(|f| Some(f.id) == next)
        .and_then(|f| f.episode_id)
        .and_then(|e| episodes.iter().find(|x| x.id == e));
    let sources: Vec<&str> = {
        let mut list: Vec<&str> = title
            .sources
            .values()
            .map(|s| match s.as_str() {
                "file" if ctx.lang == Lang::De => "Datei",
                "file" => "file",
                "openlibrary" => "Open Library",
                "wikidata" => "Wikidata",
                "tvmaze" => "TVmaze",
                "tmdb" => "TMDB",
                "manual" if ctx.lang == Lang::De => "manuell",
                other => other,
            })
            .collect();
        list.sort_unstable();
        list.dedup();
        list
    };
    let subtitle = format!(
        "{}{}{}",
        kind_label(&ctx, &title.summary.kind),
        title
            .summary
            .year
            .map(|y| format!(" · {y}"))
            .unwrap_or_default(),
        title
            .summary
            .original_name
            .as_deref()
            .filter(|o| *o != title.summary.name)
            .map(|o| format!(" · {o}"))
            .unwrap_or_default(),
    );
    let subtitle = if title.summary.authors.is_empty() {
        subtitle
    } else {
        format!("{subtitle} · {}", title.summary.authors.join(", "))
    };
    let mut seasons: Vec<(u32, Vec<&crate::catalog::Episode>)> = Vec::new();
    for episode in episodes.iter().filter(|e| by_episode.contains_key(&e.id)) {
        match seasons.last_mut() {
            Some((s, list)) if *s == episode.season => list.push(episode),
            _ => seasons.push((episode.season, vec![episode])),
        }
    }
    // Books (Stufe 2): formats with chapters and progress instead of file rows.
    let book = if title.summary.kind == "book" {
        let reading = match profile {
            Some(p) => ctx.store(|s| s.book_progress(p, id))?,
            None => Vec::new(),
        };
        let formats = crate::book_works::formats(&files);
        let offers =
            crate::reading::offers(&formats, &reading, &crate::reading::file_languages(&files));
        let mut block = super::books::formats(&ctx, id, &files, &reading, &offers);
        // Missing formats can be wished right here (D64).
        if let Some(qid) = title
            .wikidata_id
            .as_deref()
            .filter(|_| ctx.has(Permission::RequestBook))
        {
            let missing: Vec<_> = ctx
                .store(|s| s.book_formats(qid, &title.summary.name, &title.summary.authors))?
                .into_iter()
                .filter(|f| !title.summary.formats.iter().any(|p| p == f.format.as_str()))
                .collect();
            if !missing.is_empty() {
                block = html! {
                    (block)
                    section.card.book-format {
                        h2.card-heading { (t.request_missing_heading) }
                        div.toolbar { (super::wishes::format_requests(&ctx, qid, &missing)) }
                    }
                };
            }
        }
        Some(block)
    } else {
        None
    };
    let may_replace = ctx.has(Permission::LibraryDelete)
        && ctx.advanced()
        && match title.summary.kind.as_str() {
            "movie" => title.wikidata_id.is_some() && ctx.has(Permission::RequestMovie),
            "series" => title.tvmaze_id.is_some() && ctx.has(Permission::RequestSeries),
            _ => false,
        };
    let loose: Vec<&TitleFile> = match book {
        Some(_) => Vec::new(),
        None => files.iter().filter(|f| f.episode_id.is_none()).collect(),
    };
    // Watch now (D108): a film fetched only to watch it offers to keep or remove it.
    let watch_now = ctx
        .has(Permission::RequestAutoMovie)
        .then(|| crate::watch_now::open_for_title(&ctx.state, id))
        .flatten();
    let watched_episodes = if ctx.has(Permission::RequestAutoSeries) {
        crate::watch_now::open_episodes(&ctx.state, id)
    } else {
        Vec::new()
    };
    let facts = crate::title_facts::facts_for(
        &ctx.state,
        id,
        title.wikidata_id.as_deref(),
        &title.summary.kind,
    )
    .await
    .unwrap_or_default();
    let play = next.filter(|_| book.is_none()).map(|file| {
        let started = progress
            .get(&file)
            .is_some_and(|p| !p.watched && p.position > 0.0);
        let action = if started { t.resume } else { t.play };
        let episode =
            next_episode.and_then(|e| episode_label(&ctx, Some(e.season), Some(e.number)));
        Play {
            file,
            label: episode.map_or_else(|| action.to_owned(), |e| format!("{action}: {e}")),
        }
    });
    let mut main_first: Vec<&TitleFile> = files.iter().collect();
    main_first.sort_by_key(|f| Some(f.id) != next);
    let de = ctx.lang == Lang::De;
    let content = html! {
        @if let Some(wish) = watch_now {
            section.card.watch-now-keep {
                p {
                    (if de { "Nur zum Schauen geholt. Ohne „Behalten“ wird der Film nach einem Tag ohne Ansehen wieder entfernt." }
                     else { "Fetched only to watch it. Unless you keep it, the film is removed after a day nobody watches it." })
                }
                div.toolbar {
                    (api_form(&format!("/api/v1/watch-now/{wish}/keep"), "POST", "reload", html! {
                        button.btn.primary type="submit" { (icon("confirm")) (if de { "Behalten" } else { "Keep" }) }
                    }))
                    (api_form(&format!("/api/v1/watch-now/{wish}"), "DELETE", "/", html! {
                        button.btn.secondary type="submit" { (icon("close")) (if de { "Entfernen" } else { "Remove" }) }
                    }))
                }
            }
        }
        @if files.is_empty() {
            (empty("video", t.no_files_title, t.not_found_text, Some(("/", t.back_to_library))))
        }
        (title_page::head(&ctx, &title, &facts, &main_first, age, play))
        @if let Some(book) = &book { (book) }
        @if title.summary.kind == "series" && ctx.has(Permission::RequestSeries) && let Some(tvmaze) = title.tvmaze_id {
            (super::wishes::series_options(&ctx, tvmaze, episodes.iter().filter(|e| !by_episode.contains_key(&e.id))
                .map(|e| (e.season, e.number, e.name.as_deref()))))
        }
        @for (season, list) in &seasons {
            // Open where the profile is; one season alone needs no choice.
            details.card open[seasons.len() == 1 || next_episode.is_none_or(|e| e.season == *season)] {
                summary { h2 { (t.season) " " (season) } }
                @for episode in list {
                    div.episode {
                        p.episode-name {
                            strong { (episode.number) ". " }
                            (episode.name.as_deref().unwrap_or(""))
                            @if let Some(date) = &episode.airdate { span.caption { " · " (date) } }
                            @if let Some(score) = episode.score {
                                span.caption title=(format!("{} {score:.1}/10", t.episode_score)) {
                                    " · " span aria-hidden="true" { "★ " } (format!("{score:.1}"))
                                }
                            }
                        }
                        @for file in by_episode.get(&episode.id).into_iter().flatten() {
                            (file_row(&ctx, file, progress.get(&file.id), true, may_replace.then_some(id)))
                        }
                        @if let Some((_, wish)) = watched_episodes.iter().find(|(e, _)| *e == episode.id) {
                            div.toolbar {
                                (api_form(&format!("/api/v1/watch-now/{wish}/keep"), "POST", "reload", html! {
                                    button.btn.secondary.small type="submit" { (icon("confirm")) (if de { "Behalten" } else { "Keep" }) }
                                }))
                                (api_form(&format!("/api/v1/watch-now/{wish}"), "DELETE", "reload", html! {
                                    button.btn.secondary.small type="submit" { (icon("close")) (if de { "Entfernen" } else { "Remove" }) }
                                }))
                            }
                        }
                    }
                }
            }
        }
        @if !loose.is_empty() {
            section.card {
                @if !seasons.is_empty() { h2.card-heading { (t.other_files) } }
                @for file in &loose {
                    // The one file of a film has its button at the top.
                    (file_row(&ctx, file, progress.get(&file.id), files.len() > 1,
                        (may_replace && title.summary.kind == "movie").then_some(id)))
                }
            }
        }
        @if !household.is_empty() {
            section.card #household {
                h2.card-heading { (t.household_heading) }
                ul.plain {
                    @for view in &household {
                        li {
                            strong { (view.profile) }
                            @if let Some(at) = view.watched_at { " · " (t.household_seen) " " (time(at)) }
                            @if let Some(r) = view.rating {
                                " · " span aria-label=(format!("{r} {}", t.stars_of_five)) { (if ctx.lang == Lang::De { format!("{r}").replace('.', ",") } else { format!("{r}") }) " ★" }
                            }
                        }
                    }
                }
            }
        }
        @if let Some(((stars, listed), manual)) = marks {
            section.card #mine {
                h2.card-heading {
                    (t.stars_heading)
                    // A half rating comes from the apps; the web picks whole stars only.
                    // ponytail: add half steps here if the web ever needs them.
                    @if let Some(r) = stars.filter(|r| r.fract() != 0.0) {
                        " " (super::history::stars_badge(&ctx, Some(r)))
                    }
                }
                (api_form(&format!("/api/v1/titles/{id}/stars"), "PUT", "reload", html! {
                    div.inline-field {
                        div.segmented role="radiogroup" aria-label=(t.stars_heading) {
                            @for n in 1..=5i64 {
                                label {
                                    input type="radio" name="stars" value=(n) data-type="int" required checked[stars == Some(n as f64)];
                                    span aria-label=(format!("{n} {}", t.stars_of_five)) { (n) " ★" }
                                }
                            }
                        }
                        button.btn.secondary.small type="submit" { (t.stars_save) }
                    }
                }))
                (review_form(&ctx, &title.summary, &review))
                div.toolbar {
                    @if stars.is_some() {
                        (api_form(&format!("/api/v1/titles/{id}/stars"), "DELETE", "reload", html! {
                            button.btn.secondary.small type="submit" { (t.stars_clear) }
                        }))
                    }
                    // "Seen elsewhere" is watch history (R16); reading progress covers books.
                    @if book.is_some() {
                    } @else if manual {
                        (api_form(&format!("/api/v1/history/manual/{id}"), "DELETE", "reload", html! {
                            button.btn.secondary.small type="submit" { (t.seen_elsewhere_undo) }
                        }))
                    } @else {
                        (api_form("/api/v1/history/manual", "POST", "reload", html! {
                            input type="hidden" name="title_id" value=(id) data-type="int";
                            button.btn.secondary.small type="submit" title=(t.seen_elsewhere_hint) { (icon("confirm")) (t.seen_elsewhere) }
                        }))
                    }
                    @if listed {
                        (api_form(&format!("/api/v1/watchlist/{id}"), "DELETE", "reload", html! {
                            button.btn.secondary.small type="submit" { (icon("confirm")) (t.watchlist_remove) }
                        }))
                    } @else {
                        (api_form(&format!("/api/v1/watchlist/{id}"), "PUT", "reload", html! {
                            button.btn.secondary.small type="submit" { (icon("time")) (t.watchlist_add) }
                        }))
                    }
                }
            }
        }
        (title_page::facts(&ctx, &title, &facts, seasons.len()))
        // The plain view states the age; country systems and the override are advanced (D76).
        @if ctx.advanced() {
            section.card #age {
                h2.card-heading { (t.age_rating) }
                p {
                    @match age {
                        Some(a) => { span.badge { (a) "+" } }
                        None => { span.badge.tone-warning { (icon("lock")) (t.age_unknown) } }
                    }
                    @if !rating_labels.is_empty() { span.caption { " · " (rating_labels.join(", ")) } }
                    @if manual.is_some() { span.caption { " · " (t.age_manual) } }
                }
                p.caption { (t.age_footer) }
                @if parent {
                    (api_form(&format!("/api/v1/titles/{}/age", title.summary.id), "PUT", "reload", html! {
                        div.inline-field {
                            input type="number" name="min_age" min="0" max="21" data-type="int" required
                                value=[manual] placeholder="0–21" aria-label=(t.age_set);
                            button.btn.secondary.small type="submit" { (t.age_set) }
                        }
                    }))
                    @if manual.is_some() {
                        form data-api=(format!("/api/v1/titles/{}/age", title.summary.id)) data-method="DELETE" data-next="reload" {
                            button.btn.secondary.small type="submit" { (t.age_clear) }
                            p.form-status role="status" aria-live="polite" {}
                        }
                    }
                }
            }
        } @else {
            p.caption #age {
                (t.age_rating) ": "
                @match age {
                    Some(a) => { span.badge { (a) "+" } }
                    None => { span.badge.tone-warning { (icon("lock")) (t.age_unknown) } }
                }
            }
        }
        @if !sources.is_empty() {
            p.caption { (t.data_sources) ": " (sources.join(", ")) }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: &title.summary.name,
            subtitle: Some(&subtitle),
            nav: Nav::Library,
            scripts: &[],
        },
        content,
    ))
}

pub(crate) async fn watch(ctx: Ctx, Path(key): Path<String>) -> Result<Response, PageError> {
    let t = ctx.t;
    let file_id = parse_id(&ctx, &key)?;
    let caller = ctx.caller()?;
    let heading = ctx.store(|s| {
        if s.playable_file(file_id, &caller.effective)?.is_none() {
            return Ok(None);
        }
        s.file_heading(file_id)
    })?;
    let heading = heading.ok_or_else(|| ctx.not_found())?;
    let episode = episode_label(&ctx, heading.season, heading.episode);
    let subtitle = match (&episode, &heading.episode_name) {
        (Some(e), Some(n)) => format!("{e} · {n}"),
        (Some(e), None) => e.clone(),
        _ => String::new(),
    };
    let back = match heading.title_id {
        Some(id) => format!("/titles/{id}"),
        None => "/".to_owned(),
    };
    let content = html! {
        a.back href=(back) { (icon("back")) (if heading.title_id.is_some() { t.back_to_title } else { t.back_to_library }) }
        div.player-frame {
            video #player controls playsinline preload="none" data-file-id=(file_id) {}
            // "Skip intro" and "Next episode" (D96); player.js shows them.
            div #player-prompt.player-prompt hidden {
                button #skip-intro.btn type="button" hidden { (icon("forward")) (t.player_skip_intro) }
                button #watch-credits.btn type="button" hidden { (icon("close")) (t.player_watch_credits) }
                button #next-episode.btn.primary type="button" hidden data-template=(t.player_next_episode) {
                    (icon("play")) span.label {}
                }
            }
        }
        div.player-bar {
            p #player-status.caption role="status" aria-live="polite" { (t.player_loading) }
            div.actions {
                label #audio-wrap.inline-field hidden {
                    span.field-label { (t.player_audio_track) }
                    select #audio-select {}
                }
                label #subtitle-wrap.inline-field hidden {
                    span.field-label { (t.subtitles) }
                    select #subtitle-select {}
                }
            }
        }
        div #player-error.notice.tone-critical role="alert" hidden {}
    };
    Ok(shell(
        &ctx,
        Head {
            title: &heading.title,
            subtitle: Some(&subtitle),
            nav: Nav::Library,
            scripts: &["/assets/player.js"],
        },
        content,
    ))
}

fn language_select(lang: Lang) -> Html {
    html! {
        select name="language" {
            option value="de" selected[lang == Lang::De] { "Deutsch" }
            option value="en" selected[lang == Lang::En] { "English" }
        }
    }
}

fn default_audio(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "ger, eng",
        Lang::En => "eng",
    }
}

fn password_fields(ctx: &Ctx) -> Html {
    let t = ctx.t;
    html! {
        (field(t.password, Some(t.password_hint), html! {
            input type="password" name="password" autocomplete="new-password" required minlength="8";
        }))
        (field(t.password_repeat, None, html! {
            input type="password" name="password_repeat" autocomplete="new-password" required data-skip data-match="password";
        }))
    }
}

/// The setup (D76): name and password; language, country, audio languages and the media
/// folder come from the browser and the server, changeable under "Advanced Settings".
pub(crate) async fn setup(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    if ctx.store(|s| s.owner_exists())? {
        return Ok(redirect("/"));
    }
    let language = if ctx.lang == Lang::De { "de" } else { "en" };
    let folders = crate::libraries_api::default_folders(language);
    let (movies, series) = (folders[0].1, folders[1].1);
    let root = ctx
        .state
        .media_root()
        .map(|r| r.to_string_lossy().into_owned());
    let country = ctx
        .region
        .clone()
        .unwrap_or_else(|| if ctx.lang == Lang::De { "DE" } else { "US" }.to_owned());
    let content = html! {
        (api_form("/api/v1/setup/owner", "POST", "/", html! {
            section.card {
                h2.card-heading { (t.setup_owner_section) }
                (field(t.name, Some(t.setup_name_hint), html! { input type="text" name="name" autocomplete="username" required maxlength="64" autofocus; }))
                (field(t.password, Some(t.password_hint), html! {
                    input #setup-password type="password" name="password" autocomplete="new-password" required minlength="8" data-secret;
                }))
                label.check {
                    input type="checkbox" data-skip data-show-password="#setup-password";
                    span { (t.setup_show_password) }
                }
                p.caption { (t.setup_owner_footer) }
                @if let Some(root) = &root {
                    p.caption { (t.setup_media_note) " " span.code { (root) } }
                }
            }
            details.card {
                summary { (t.setup_advanced) }
                @if root.is_some() {
                    (field(t.setup_media_root, Some(t.setup_media_root_hint), html! {
                        input type="text" name="media_root" value=[root.as_deref()] required;
                    }))
                    (field(t.setup_movies_folder, None, html! { input type="text" name="movies_folder" value=(movies) required maxlength="64"; }))
                    (field(t.setup_series_folder, None, html! { input type="text" name="series_folder" value=(series) required maxlength="64"; }))
                }
                h3 { (t.setup_region_section) }
                (field(t.ui_language, None, language_select(ctx.lang)))
                (field(t.country, Some(t.country_hint), html! {
                    input type="text" name="country" value=(country) maxlength="2" data-type="upper" autocomplete="country";
                }))
                (field(t.audio_languages, Some(t.audio_languages_hint), html! {
                    input type="text" name="audio_languages" value=(default_audio(ctx.lang)) data-type="list";
                }))
            }
            div.actions { button.btn.primary type="submit" { (icon("confirm")) (t.setup_start) } }
        }))
    };
    Ok(bare(
        ctx.lang,
        StatusCode::OK,
        t.setup_title,
        t.setup_subtitle,
        content,
    ))
}

/// Form to add a media folder, with the server-side folder picker; shared with the admin page.
/// `primary`: the add button is the page's main action (NN-4); false once a later step is.
pub(crate) fn library_form(ctx: &Ctx, primary: bool) -> Html {
    let t = ctx.t;
    api_form(
        "/api/v1/libraries",
        "POST",
        "reload",
        html! {
            (field(t.library_name, Some(t.library_name_hint), html! { input type="text" name="name" required maxlength="64"; }))
            div.field {
                span.field-label { (t.library_kind) }
                div.segmented role="radiogroup" aria-label=(t.library_kind) {
                    label { input type="radio" name="kind" value="movie" checked; span { (t.filter_movies) } }
                    label { input type="radio" name="kind" value="series"; span { (t.filter_series) } }
                    label { input type="radio" name="kind" value="book"; span { (t.filter_books) } }
                    label { input type="radio" name="kind" value="audiobook"; span { (t.filter_audiobooks) } }
                }
            }
            div.field data-dir-picker data-target="#library-path" {
                label.field-label for="library-path" { (t.library_path) }
                div.inline-field {
                    input #library-path type="text" name="path" required placeholder="/media/Filme";
                    button.btn.secondary type="button" data-dir-open { (icon("folder")) (t.folder_pick) }
                }
                div.dir-panel.card hidden {
                    p.dir-current.code {}
                    ul.dir-list {}
                    div.actions {
                        button.btn.secondary type="button" data-dir-use { (icon("confirm")) (t.folder_use) }
                    }
                    p.form-status role="status" aria-live="polite" {}
                }
            }
            (field(t.library_preferred, Some(t.audio_languages_hint), html! {
                input type="text" name="preferred_languages" value=(default_audio(ctx.lang)) data-type="list";
            }))
            (field(t.library_required, Some(t.library_required_hint), html! {
                input type="text" name="required_languages" data-type="list";
            }))
            p.caption { (t.library_add_footer) }
            div.actions {
                button.btn.(if primary { "primary" } else { "secondary" }) type="submit" { (icon("folder-add")) (t.library_add) }
            }
        },
    )
}

pub(crate) fn library_card(ctx: &Ctx, library: &Library, matching: bool, actions: Html) -> Html {
    let t = ctx.t;
    html! {
        div.card.library-card data-library-id=(library.id) {
            div.library-head {
                h3 { (library.name) }
                span.badge { (kind_label(ctx, library.kind.as_str())) }
                @if matching { span.badge { (icon("loading")) (t.matching_running) } }
            }
            p.code { (library.path) }
            p.caption {
                (t.last_scan) ": "
                @match library.last_scan_at { Some(ts) => (super::time(ts)), None => (t.never) }
                @if !library.preferred_languages.is_empty() {
                    " · " (t.audio) ": " (language_names(ctx, &library.preferred_languages))
                }
            }
            (actions)
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct LoginQuery {
    next: Option<String>,
}

pub(crate) async fn login(
    ctx: Ctx,
    Query(query): Query<LoginQuery>,
) -> Result<Response, PageError> {
    let t = ctx.t;
    let next = safe_next(query.next.as_deref());
    if ctx.caller.is_some() {
        return Ok(redirect(&next));
    }
    let content = api_form(
        "/api/v1/auth/login",
        "POST",
        &next,
        html! {
            section.card {
                (field(t.name, None, html! { input type="text" name="name" autocomplete="username" required autofocus; }))
                (field(t.password, None, html! { input type="password" name="password" autocomplete="current-password" required; }))
                div data-reveal-on="second_factor_required" hidden {
                    (field(t.totp_code, Some(t.totp_hint), html! {
                        input type="text" name="totp" inputmode="numeric" autocomplete="one-time-code" maxlength="6";
                    }))
                }
                div.actions { button.btn.primary type="submit" { (t.sign_in) } }
            }
        },
    );
    Ok(bare(
        ctx.lang,
        StatusCode::OK,
        t.sign_in_title,
        t.sign_in_subtitle,
        content,
    ))
}

pub(crate) async fn invite(ctx: Ctx, Path(token): Path<String>) -> Result<Response, PageError> {
    let t = ctx.t;
    let invitation = ctx.store(|s| s.open_invitation(&token, crate::auth::now()))?;
    let Some(invitation) = invitation else {
        return Ok(bare(
            ctx.lang,
            StatusCode::NOT_FOUND,
            t.invite_invalid_title,
            t.invite_invalid_text,
            html! {},
        ));
    };
    let kind = match invitation.kind {
        AccountKind::Household => t.kind_household,
        _ => t.kind_guest,
    };
    let content = html! {
        section.card {
            p { strong { (kind) } " · " (t.expires) " " (super::time(invitation.expires_at)) }
            h2.card-heading { (t.invite_rights) }
            ul.plain {
                @for right in &invitation.permissions.rights {
                    li { (icon("confirm")) (t.permission(*right)) }
                }
            }
            h2.card-heading { (t.invite_admin_sees) }
            ul.plain {
                li { (icon("info")) (t.invite_sees_sessions) }
                li { (icon("info")) (t.invite_sees_usage) }
                li { (icon("lock")) (t.invite_history_consent) }
            }
        }
        @if let Some(origin) = &ctx.origin {
            section.card {
                p { a.btn.secondary href=(crate::devices::app_link("invite", origin, &[("token", &token)])) { (icon("link")) (t.open_in_app) } }
            }
        }
        (api_form(&format!("/api/v1/invitations/{token}/accept"), "POST", "/", html! {
            section.card {
                (field(t.name, None, html! { input type="text" name="name" autocomplete="username" required maxlength="64"; }))
                (password_fields(&ctx))
                div.actions { button.btn.primary type="submit" { (t.invite_accept) } }
            }
        }))
    };
    Ok(bare(
        ctx.lang,
        StatusCode::OK,
        t.invite_title,
        t.invite_subtitle,
        content,
    ))
}

pub(crate) fn platform_name(platform: &str) -> &str {
    match platform {
        "macos" => "macOS",
        "ios" => "iOS",
        "ipados" => "iPadOS",
        "tvos" => "tvOS",
        other => other,
    }
}

pub(crate) async fn account(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?;
    let account_id = caller.account.id;
    let (profiles, totp, summary, agent_keys, devices) = ctx.store(|s| {
        let summary = s.list_accounts()?.into_iter().find(|a| a.id == account_id);
        Ok((
            s.list_profiles(account_id)?,
            s.totp_state(account_id)?,
            summary,
            s.agent_keys(account_id)?,
            s.devices(account_id)?,
        ))
    })?;
    let manage = ctx.has(Permission::ProfilesManage);
    let in_child = profiles
        .iter()
        .any(|p| Some(p.id) == caller.profile && p.is_child);
    let history = summary.is_some_and(|s| s.history_visible_to_admin);
    // Sharing belongs to the active profile (#1, D101).
    let share = profiles
        .iter()
        .find(|p| Some(p.id) == caller.profile)
        .map(|p| p.share_views);
    let guest = caller.account.kind == AccountKind::Guest;
    let owner = caller.account.kind == AccountKind::Owner;
    let advanced = caller.account.advanced_ui;
    let content = html! {
        @if !in_child {
            section.card {
                h2.card-heading { (t.view_section) }
                (api_form("/api/v1/me", "PATCH", "reload", html! {
                    label.check {
                        input type="checkbox" name="advanced_ui" checked[advanced] data-autosubmit;
                        span { (t.advanced_toggle) }
                    }
                    p.caption { (t.advanced_footer) }
                }))
            }
        }
        section.card {
            h2.card-heading { (t.profiles) }
            @for profile in &profiles {
                div.profile-row {
                    div {
                        strong { (profile.name) }
                        @if profile.is_child {
                            span.badge { (t.child_profile) @if let Some(age) = profile.max_age { " · " (age) "+" } }
                        }
                        @if !profile.languages.is_empty() {
                            span.caption { " · " (t.audio) ": " (language_names(&ctx, &profile.languages)) }
                        }
                    }
                    @if Some(profile.id) == caller.profile {
                        span.badge.tone-positive { (icon("confirm")) (t.active) }
                    } @else {
                        (api_form(&format!("/api/v1/profiles/{}/switch", profile.id), "POST", "reload", html! {
                            @if in_child {
                                @if profile.has_pin {
                                    (field(t.pin, None, html! { input type="password" name="pin" inputmode="numeric" autocomplete="off" required; }))
                                } @else {
                                    (field(t.password, None, html! { input type="password" name="password" autocomplete="current-password" required; }))
                                }
                            }
                            button.btn.secondary type="submit" { (t.switch_profile) }
                        }))
                    }
                    @if manage && advanced {
                        details.profile-edit {
                            summary { (icon("settings")) (t.audio_languages) }
                            (api_form(&format!("/api/v1/profiles/{}", profile.id), "PATCH", "reload", html! {
                                (field(t.audio_languages, Some(t.audio_languages_hint), html! {
                                    input type="text" name="languages" value=(profile.languages.join(", ")) data-type="list";
                                }))
                                button.btn.secondary type="submit" { (t.save_languages) }
                            }))
                            @if profiles.len() > 1 {
                                form data-api=(format!("/api/v1/profiles/{}", profile.id)) data-method="DELETE" data-next="reload" data-confirm=(t.delete_profile_confirm) {
                                    button.btn.secondary type="submit" { (icon("delete")) (t.delete_profile) }
                                    p.form-status role="status" aria-live="polite" {}
                                }
                            }
                        }
                    }
                }
            }
            p.caption { (t.profiles_footer) }
        }
        @if manage {
            section.card {
                h2.card-heading { (t.profile_add_section) }
                (api_form("/api/v1/profiles", "POST", "reload", html! {
                    (field(t.name, None, html! { input type="text" name="name" required maxlength="64"; }))
                    label.check { input type="checkbox" name="is_child"; span { (t.child_profile) } }
                    (field(t.max_age, None, html! { input type="number" name="max_age" min="0" max="18" data-type="int"; }))
                    (field(t.pin, Some(t.pin_hint), html! { input type="password" name="pin" inputmode="numeric" autocomplete="off" minlength="4" maxlength="8"; }))
                    @if advanced {
                        (field(t.audio_languages, Some(t.audio_languages_hint), html! { input type="text" name="languages" data-type="list"; }))
                    }
                    button.btn.primary type="submit" { (icon("user-add")) (t.profile_create) }
                }))
            }
        }
        @if !in_child && advanced { section.card {
            h2.card-heading { (t.security) }
            @if totp.secret.is_some() {
                p { (icon("shield-check")) (t.totp_active) }
                (api_form("/api/v1/me/totp/disable", "POST", "reload", html! {
                    (field(t.totp_code, Some(t.totp_hint), html! { input type="text" name="code" inputmode="numeric" autocomplete="one-time-code" maxlength="6" required; }))
                    button.btn.secondary type="submit" { (t.totp_disable) }
                }))
            } @else {
                p { (icon("warning")) (t.totp_inactive) }
                form data-api="/api/v1/me/totp/setup" data-method="POST" data-fill="secret:#totp-secret,otpauth_uri:#totp-uri,qr:#totp-qr" data-reveal="#totp-confirm" {
                    button.btn.secondary type="submit" { (icon("key")) (t.totp_setup) }
                    p.form-status role="status" aria-live="polite" {}
                }
                div #totp-confirm hidden {
                    img #totp-qr.qr alt=(t.qr_alt) hidden;
                    p.field-label { (t.totp_secret) }
                    p #totp-secret.code {}
                    p { a #totp-uri href="#" { (icon("link")) (t.totp_open_app) } }
                    (api_form("/api/v1/me/totp/confirm", "POST", "reload", html! {
                        (field(t.totp_code, Some(t.totp_hint), html! { input type="text" name="code" inputmode="numeric" autocomplete="one-time-code" maxlength="6" required; }))
                        button.btn.secondary type="submit" { (t.totp_confirm) }
                    }))
                }
            }
        } }
        @if !in_child { section.card #devices {
            h2.card-heading { (t.devices) }
            p.caption { (t.devices_footer) }
            @if devices.is_empty() {
                p.caption { (t.devices_empty) }
            } @else {
                table.list {
                    thead { tr { th { (t.device) } th { (t.platform) } th { (t.last_seen) } th {} } }
                    tbody {
                        @for device in &devices {
                            tr {
                                td { strong { (device.name) } }
                                td { (platform_name(&device.platform)) }
                                td { (time(device.last_seen_at)) }
                                td {
                                    form data-api=(format!("/api/v1/me/devices/{}", device.id)) data-method="DELETE" data-next="reload" data-confirm=(t.device_remove_confirm) {
                                        button.btn.secondary.small type="submit" { (icon("delete")) (t.device_remove) }
                                        p.form-status role="status" aria-live="polite" {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            @if advanced { form data-api="/api/v1/me/pairing-codes" data-method="POST" data-fill="code:#pair-code,link:#pair-link,qr:#pair-qr" data-reveal="#pair-result" {
                div.actions { button.btn.secondary type="submit" { (icon("link")) (t.pair_device) } }
                p.form-status role="status" aria-live="polite" {}
            }
            div #pair-result hidden {
                p.field-label { (t.pair_code) }
                p #pair-code.code {}
                img #pair-qr.qr alt=(t.qr_alt) hidden;
                p { a #pair-link href="#" { (icon("link")) (t.open_in_app) } }
                p.caption { (t.pair_code_hint) }
            } }
        } }
        @if !in_child && advanced { section.card #agent-keys {
            h2.card-heading { (t.agent_keys) }
            p.caption { (t.agent_keys_footer) }
            @if agent_keys.is_empty() {
                p.caption { (t.agent_keys_empty) }
            } @else {
                table.list {
                    thead { tr { th { (t.name) } th { (t.last_used) } th {} } }
                    tbody {
                        @for key in &agent_keys {
                            tr {
                                td { strong { (key.name) } }
                                td {
                                    @if let Some(ts) = key.last_used_at { (time(ts)) } @else { (t.never) }
                                }
                                td {
                                    form data-api=(format!("/api/v1/me/agent-keys/{}", key.id)) data-method="DELETE" data-next="reload" data-confirm=(t.agent_key_revoke_confirm) {
                                        button.btn.secondary.small type="submit" { (icon("delete")) (t.agent_key_revoke) }
                                        p.form-status role="status" aria-live="polite" {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            form data-api="/api/v1/me/agent-keys" data-method="POST" data-fill="token:#agent-token" data-reveal="#agent-key-result" {
                (field(t.agent_key_name, None, html! { input type="text" name="name" required maxlength="64" placeholder="Hermes"; }))
                div.actions { button.btn.secondary type="submit" { (icon("key")) (t.agent_key_create) } }
                p.form-status role="status" aria-live="polite" {}
            }
            div #agent-key-result hidden {
                label.field {
                    span.field-label { (t.agent_key_token) }
                    div.inline-field {
                        input #agent-token.code type="text" readonly;
                        button.btn.secondary type="button" data-copy="#agent-token" { (icon("copy")) (t.copy_key) }
                    }
                    span.field-hint { (t.agent_key_token_hint) }
                }
            }
        } }
        @if !in_child {
            section.card {
                h2.card-heading { (t.privacy) }
                (api_form("/api/v1/me", "PATCH", "saved", html! {
                    label.check { input type="checkbox" name="history_visible_to_admin" checked[history]; span { (t.history_toggle) } }
                    p.caption { (t.history_footer) }
                    @if share.is_some() && !guest {
                        label.check { input type="checkbox" name="share_views" checked[share == Some(true)]; span { (t.share_views_toggle) } }
                        p.caption { (t.share_views_footer) }
                    }
                    button.btn.secondary type="submit" { (t.save_settings) }
                }))
            }
            section.card {
                h2.card-heading { (t.danger) }
                @if owner {
                    p.caption { (t.owner_cannot_delete) }
                } @else {
                    form data-api="/api/v1/me" data-method="DELETE" data-next="/login" data-confirm=(t.delete_me_confirm) {
                        button.btn.secondary type="submit" { (icon("delete")) (t.delete_me) }
                        p.form-status role="status" aria-live="polite" {}
                    }
                }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.account_title,
            subtitle: Some(t.account_subtitle),
            nav: Nav::Account,
            scripts: &[],
        },
        content,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ratings::Rating;

    #[test]
    fn covers_keep_their_ratio_and_posters_without_one_stay_two_by_three() {
        assert_eq!(poster_size(None), (200, 300));
        assert_eq!(poster_size(Some(1.0)), (200, 200));
        assert_eq!(poster_size(Some(0.563)), (200, 355));
        // Clamped like the Apple app; nonsense falls back to 2:3.
        assert_eq!(poster_size(Some(0.1)), (200, 400));
        assert_eq!(poster_size(Some(9.0)), (200, 133));
        assert_eq!(poster_size(Some(f64::NAN)), (200, 300));
    }

    #[test]
    fn audio_languages_read_as_names() {
        assert_eq!(language_name(Lang::De, "ger"), "Deutsch");
        assert_eq!(language_name(Lang::En, "ger"), "German");
        assert_eq!(language_name(Lang::De, "und"), "unbekannt");
        assert_eq!(language_name(Lang::De, "kor"), "kor");
        assert_eq!(language_map(Lang::En)["eng"], "English");
    }

    #[test]
    fn foreign_ratings_name_their_country() {
        let rating = |country: &str, label: &str| Rating {
            system: "x".into(),
            country: Some(country.into()),
            value: None,
            label: Some(label.into()),
            min_age: 0,
        };
        let labels = rating_labels(&[rating("RU", "0+"), rating("DE", "FSK 0")], "DE");
        assert_eq!(labels, ["RU 0+", "FSK 0"]);
    }
}
