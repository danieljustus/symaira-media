//! History and watchlist pages of the active profile (M4 phase 5, R16). Read only; stars and
//! the watchlist mark are set on the title page, provider entries are matched in the app.

use axum::response::Response;
use maud::{Html, html};

use super::pages::{api_form, empty};
use super::{Ctx, Head, Nav, PageError, icon, shell, time};

/// Display name of a history source: the own library or a provider (`provider_history::PROVIDERS`).
pub(crate) fn source_name(ctx: &Ctx, source: &str) -> String {
    match source {
        crate::history::SOURCE_LOCAL => ctx.t.source_local.to_owned(),
        crate::history::SOURCE_MANUAL => ctx.t.source_manual.to_owned(),
        "netflix" => "Netflix".to_owned(),
        "prime_video" => "Prime Video".to_owned(),
        "crunchyroll" => "Crunchyroll".to_owned(),
        "mubi" => "MUBI".to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn stars_badge(ctx: &Ctx, rating: Option<f64>) -> Html {
    html! {
        @if let Some(rating) = rating {
            @let n = stars_text(ctx, rating);
            span.badge aria-label=(format!("{n} {}", ctx.t.stars_of_five)) { (n) " ★" }
        }
    }
}

/// "4", or with a half "3,5" in German and "3.5" in English.
pub(super) fn stars_text(ctx: &Ctx, rating: f64) -> String {
    let text = if rating.fract() == 0.0 {
        format!("{rating:.0}")
    } else {
        format!("{rating:.1}")
    };
    if ctx.lang == super::Lang::De {
        text.replace('.', ",")
    } else {
        text
    }
}

fn kind_label(ctx: &Ctx, kind: &str) -> &'static str {
    if kind == "series" {
        ctx.t.series
    } else {
        ctx.t.movie
    }
}

/// Library, history and watchlist as one segmented navigation; the current page is marked.
fn toolbar(ctx: &Ctx, current: &str) -> Html {
    let t = ctx.t;
    html! {
        div.toolbar {
            nav.segmented aria-label=(t.library_title) {
                @for (href, label) in [("/", t.library_title), ("/history", t.history_title), ("/watchlist", t.watchlist_title)] {
                    a href=(href) aria-current=[(href == current).then_some("page")] { (label) }
                }
            }
            a.btn.secondary href="/tonight" { (icon("team")) (t.tonight_title) }
        }
    }
}

pub(crate) async fn history(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?.clone();
    let (items, open) = match caller.profile {
        Some(p) => ctx.store(|s| Ok((s.history(p, &caller.effective, 500)?, s.open_groups(p)?)))?,
        None => (Vec::new(), Vec::new()),
    };
    let content = html! {
        (toolbar(&ctx, "/history"))
        @if caller.profile.is_none() {
            (empty("user", t.history_title, t.no_profile_text, Some(("/account", t.account_title))))
        } @else {
            @if !open.is_empty() {
                p.notice { (icon("warning")) (open.len()) " " (t.history_open) }
            }
            @if items.is_empty() {
                (empty("history", t.history_empty_title, t.history_empty_text, Some(("/", t.library_title))))
            } @else {
                h2.section-label { (t.titles) " · " (items.len()) }
                div.grid {
                    @for item in &items {
                        @let body = html! {
                            span.card-kind { (kind_label(&ctx, &item.kind)) }
                            span.card-title { (item.name) }
                            span.card-meta {
                                @if let Some(year) = item.year { (year) " · " }
                                (time(item.last_watched_at))
                                @if item.views > 1 { " · " (item.views) (t.history_views) }
                            }
                            div.badges {
                                @for source in &item.sources {
                                    span.badge { (source_name(&ctx, source)) }
                                }
                                (stars_badge(&ctx, item.rating))
                                @if item.on_watchlist { span.badge { (t.on_watchlist) } }
                                @if !item.in_library { span.badge.tone-warning { (t.not_in_library) } }
                            }
                        };
                        // Titles outside the library have no title page.
                        @if item.in_library {
                            a.card.title-card href=(format!("/titles/{}", item.title_id)) { (body) }
                        } @else {
                            div.card.title-card { (body) }
                        }
                    }
                }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.history_title,
            subtitle: Some(t.history_subtitle),
            nav: Nav::Library,
            scripts: &[],
        },
        content,
    ))
}

pub(crate) async fn watchlist(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?.clone();
    let items = match caller.profile {
        Some(p) => ctx.store(|s| s.watchlist(p, &caller.effective))?,
        None => Vec::new(),
    };
    let content = html! {
        (toolbar(&ctx, "/watchlist"))
        @if caller.profile.is_none() {
            (empty("user", t.watchlist_title, t.no_profile_text, Some(("/account", t.account_title))))
        } @else if items.is_empty() {
            (empty("time", t.watchlist_empty_title, t.watchlist_empty_text, Some(("/", t.library_title))))
        } @else {
            h2.section-label { (t.titles) " · " (items.len()) }
            div.grid {
                @for item in &items {
                    @if item.in_library {
                        a.card.title-card href=(format!("/titles/{}", item.title_id)) {
                            span.card-kind { (kind_label(&ctx, &item.kind)) }
                            span.card-title { (item.name) }
                            span.card-meta { @if let Some(year) = item.year { (year) } }
                            div.badges { (stars_badge(&ctx, item.rating)) }
                        }
                    } @else {
                        // No title page outside the library: removing happens here.
                        div.card.title-card {
                            span.card-kind { (kind_label(&ctx, &item.kind)) }
                            span.card-title { (item.name) }
                            span.card-meta { @if let Some(year) = item.year { (year) } }
                            div.badges {
                                (stars_badge(&ctx, item.rating))
                                span.badge.tone-warning { (t.not_in_library) }
                            }
                            (api_form(&format!("/api/v1/watchlist/{}", item.title_id), "DELETE", "reload", html! {
                                button.btn.secondary.small type="submit" { (t.watchlist_remove) }
                            }))
                        }
                    }
                }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.watchlist_title,
            subtitle: Some(t.watchlist_subtitle),
            nav: Nav::Library,
            scripts: &[],
        },
        content,
    ))
}
