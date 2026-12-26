//! Book pages (Stufe 2 phase 4): formats on the title page, continue cards on the library, the
//! reader `/read/{file}` and the audiobook player `/listen/{title}`.

use axum::extract::Path;
use axum::response::Response;
use maud::{Html, html};

use super::pages::{empty, still};
use super::{Ctx, Head, Nav, PageError, duration, icon, parse_id, shell};
use crate::book_works::{self, WorkFormat};
use crate::books::Format;
use crate::catalog::TitleFile;
use crate::reading::{BookProgress, ContinueBook, Offer};

fn href(title_id: i64, format: &WorkFormat) -> String {
    match format.format {
        Format::Ebook => format!("/read/{}", format.files[0]),
        Format::Audiobook => format!("/listen/{title_id}"),
    }
}

fn label(ctx: &Ctx, format: &WorkFormat, files: &[TitleFile]) -> String {
    match format.format {
        Format::Ebook => {
            let container = files
                .iter()
                .find(|f| f.id == format.files[0])
                .and_then(|f| f.container.as_deref())
                .unwrap_or("")
                .to_uppercase();
            format!("{} · {container}", ctx.t.ebook)
        }
        Format::Audiobook => match format.duration.filter(|d| *d > 0.0) {
            Some(d) => format!("{} · {}", ctx.t.audiobook, duration(d)),
            None => ctx.t.audiobook.to_owned(),
        },
    }
}

/// The formats of a work with progress, chapters and offers from the other format (D65).
pub(crate) fn formats(
    ctx: &Ctx,
    title_id: i64,
    files: &[TitleFile],
    progress: &[BookProgress],
    offers: &[Offer],
) -> Html {
    let t = ctx.t;
    let list = book_works::formats(files);
    html! {
        @for format in &list {
            @let link = href(title_id, format);
            @let own = progress.iter().find(|p| {
                p.format == format.format
                    && p.file_id.is_none_or(|id| format.files.contains(&id))
            });
            @let started = own.filter(|p| !p.finished && p.fraction > 0.0);
            section.card.book-format {
                div.file-row {
                    div.file-info {
                        h2 { (label(ctx, format, files)) }
                        span.card-meta {
                            (format.chapters.len()) " " (t.chapters)
                            @if own.is_some_and(|p| p.finished) { " · " (icon("confirm")) (t.finished) }
                        }
                        @if let Some(p) = started { progress value=(p.fraction) max="1" {} }
                    }
                    @if format.drm {
                        span.badge.tone-warning { (icon("lock")) (t.drm_protected) }
                    } @else {
                        a.btn.primary href=(link) {
                            @match (format.format, started.is_some()) {
                                (Format::Ebook, false) => { (icon("bookmark")) (t.read) }
                                (Format::Ebook, true) => { (icon("bookmark")) (t.continue_reading) }
                                (Format::Audiobook, false) => { (icon("play")) (t.listen) }
                                (Format::Audiobook, true) => { (icon("play")) (t.continue_listening) }
                            }
                        }
                    }
                }
                @if !format.drm {
                    @for offer in offers.iter().filter(|o| o.format == format.format && format.files.contains(&o.file_id)) {
                        p.offer {
                            (icon("forward"))
                            a href=(format!("{link}?chapter={}", offer.chapter)) {
                                (label(ctx, format, files)) ": " (t.offer_continue) " „" (offer.title) "“"
                            }
                        }
                    }
                    @if !format.chapters.is_empty() {
                        details.chapters {
                            summary { (icon("list")) (t.chapters) }
                            ol.chapter-list {
                                @for (i, chapter) in format.chapters.iter().enumerate() {
                                    li {
                                        a href=(format!("{link}?chapter={i}")) { (chapter.title) }
                                        @if let Some(offset) = chapter.offset { span.caption { (duration(offset)) } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "Weiterlesen" and "Weiterhören" on the library page.
pub(crate) fn continue_cards(ctx: &Ctx, books: &[ContinueBook]) -> Html {
    let t = ctx.t;
    let section = |format: Format, heading: &str| {
        let items: Vec<&ContinueBook> = books
            .iter()
            .filter(|b| b.progress.format == format)
            .collect();
        html! {
            @if !items.is_empty() {
                h2.section-label { (heading) }
                div.shelf {
                    @for item in items {
                        @let link = match (format, item.progress.file_id) {
                            (Format::Ebook, Some(file)) => format!("/read/{file}"),
                            _ => format!("/listen/{}", item.title_id),
                        };
                        a.card.continue href=(link) {
                            (still(item.poster.as_deref(), if format == Format::Ebook { "bookmark" } else { "audio" }, Some(item.progress.fraction)))
                            span.card-kind { (if format == Format::Ebook { t.ebook } else { t.audiobook }) }
                            span.card-title { (item.title) }
                            span.card-meta { (item.authors.join(", ")) }
                        }
                    }
                }
            }
        }
    };
    html! {
        (section(Format::Ebook, t.continue_reading))
        (section(Format::Audiobook, t.continue_listening))
    }
}

/// `/read/{file}`: one e-book file; EPUB chapter by chapter, PDF in the browser's viewer.
pub(crate) async fn read(ctx: Ctx, Path(key): Path<String>) -> Result<Response, PageError> {
    let t = ctx.t;
    let file_id = parse_id(&ctx, &key)?;
    let caller = ctx.caller()?;
    let found = ctx.store(|s| {
        let Some(file) = s.book_file(file_id, &caller.effective)? else {
            return Ok(None);
        };
        let Some(title_id) = file.title_id else {
            return Ok(None);
        };
        let name = s
            .title(title_id, &caller.effective)?
            .map(|t| t.summary.name);
        Ok(name.map(|name| (file, title_id, name)))
    })?;
    let (file, title_id, name) = found
        .filter(|(f, _, _)| f.book.format == Format::Ebook)
        .ok_or_else(|| ctx.not_found())?;
    let content = html! {
        a.back href=(format!("/titles/{title_id}")) { (icon("back")) (t.back_to_title) }
        @if file.book.drm {
            (empty("lock", t.drm_protected, &file.book.authors.join(", "), None))
        } @else {
            div #reader.reader data-file-id=(file.id) data-title-id=(title_id) {
                div.reader-bar {
                    label.inline-field.epub-only {
                        span.field-label { (t.reader_toc) }
                        select #reader-toc {}
                    }
                    div.actions {
                        button #reader-prev.btn.secondary.small.epub-only type="button" { (icon("back")) (t.reader_prev) }
                        button #reader-next.btn.secondary.small.epub-only type="button" { (t.reader_next) (icon("forward")) }
                        button #reader-smaller.btn.secondary.small.epub-only type="button" aria-label=(t.reader_smaller) title=(t.reader_smaller) { "A−" }
                        button #reader-larger.btn.secondary.small.epub-only type="button" aria-label=(t.reader_larger) title=(t.reader_larger) { "A+" }
                        button #reader-read.btn.secondary.small type="button" { (icon("confirm")) (t.mark_read) }
                    }
                }
                iframe #reader-frame.reader-frame sandbox="allow-same-origin" title=(name) {}
                div.player-bar {
                    p #reader-status.caption role="status" aria-live="polite" { (t.reader_loading) }
                    p.caption.epub-only { (t.reader_keys) }
                }
                div #reader-error.notice.tone-critical role="alert" hidden {}
            }
        }
    };
    let subtitle = file.book.authors.join(", ");
    Ok(shell(
        &ctx,
        Head {
            title: &name,
            subtitle: Some(&subtitle),
            nav: Nav::Library,
            scripts: &["/assets/reader.js"],
        },
        content,
    ))
}

/// `/listen/{title}`: the audiobook format of a work as one stream of chapters.
pub(crate) async fn listen(ctx: Ctx, Path(key): Path<String>) -> Result<Response, PageError> {
    let t = ctx.t;
    let title_id = parse_id(&ctx, &key)?;
    let caller = ctx.caller()?;
    let found = ctx.store(|s| {
        let Some(title) = s
            .title(title_id, &caller.effective)?
            .filter(|t| t.summary.kind == "book")
        else {
            return Ok(None);
        };
        let files = s.title_files(title_id, &caller.effective.libraries, false)?;
        Ok(Some((title, files)))
    })?;
    let (title, files) = found.ok_or_else(|| ctx.not_found())?;
    let format = book_works::formats(&files)
        .into_iter()
        .find(|f| f.format == Format::Audiobook)
        .ok_or_else(|| ctx.not_found())?;
    let content = html! {
        a.back href=(format!("/titles/{title_id}")) { (icon("back")) (t.back_to_title) }
        div #listen data-title-id=(title_id) {
            section.card.listen-card {
                audio #listen-audio controls preload="metadata" {}
                div.toolbar {
                    div.actions {
                        button #listen-back.btn.secondary.small type="button" { (icon("back")) (t.listen_back) }
                        button #listen-forward.btn.secondary.small type="button" { (t.listen_forward) (icon("forward")) }
                    }
                    label.inline-field {
                        span.field-label { (t.listen_speed) }
                        select #listen-speed {
                            @for speed in ["0.75", "1", "1.25", "1.5", "1.75", "2"] {
                                option value=(speed) { (speed.replace('.', if ctx.lang == super::Lang::De { "," } else { "." })) "×" }
                            }
                        }
                    }
                }
                p #listen-status.caption role="status" aria-live="polite" {
                    (format.duration.map(duration).unwrap_or_default())
                }
            }
            section.card {
                h2.card-heading { (t.chapters) }
                ol #listen-chapters.chapter-list {}
            }
            div #listen-error.notice.tone-critical role="alert" hidden {}
        }
    };
    let subtitle = title.summary.authors.join(", ");
    Ok(shell(
        &ctx,
        Head {
            title: &title.summary.name,
            subtitle: Some(&subtitle),
            nav: Nav::Library,
            scripts: &["/assets/listen.js"],
        },
        content,
    ))
}
