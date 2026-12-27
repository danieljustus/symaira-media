//! "Was gucken wir heute?" page (M4 phase 3, R17): choose who watches, get the candidate list
//! with reasons. Read only; the list comes from `tonight::Store::tonight`.

use axum::extract::RawQuery;
use axum::response::Response;
use maud::html;

use super::pages::empty;
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::tonight::{self, Reason};

/// `p=<profile id>` per ticked box and `kind=movie|series`; ids and kinds need no decoding.
fn parse_query(raw: Option<&str>) -> (Vec<String>, Option<String>) {
    let mut ids = Vec::new();
    let mut kind = None;
    for pair in raw.unwrap_or("").split('&') {
        match pair.split_once('=') {
            Some(("p", v)) if !v.is_empty() => ids.push(v.to_owned()),
            Some(("kind", v)) if !v.is_empty() => kind = Some(v.to_owned()),
            _ => {}
        }
    }
    (ids, kind)
}

fn reason_text(ctx: &Ctx, reason: &Reason) -> String {
    let t = ctx.t;
    match reason.code {
        "watchlist" => format!("{} {}", t.reason_watchlist, reason.profiles.join(", ")),
        "stars" => {
            let value = format!("{:.1}", reason.value.unwrap_or(0.0));
            // German writes a decimal comma.
            let value = if ctx.lang == super::Lang::De {
                value.replace('.', ",")
            } else {
                value
            };
            format!("{} {value} / 5", t.reason_stars)
        }
        "history" => reason.genre.clone().unwrap_or_default(),
        "new" => t.reason_new.to_owned(),
        _ => t.reason_unseen.to_owned(),
    }
}

pub(crate) async fn page(ctx: Ctx, raw: RawQuery) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?.clone();
    let (ids, kind) = parse_query(raw.0.as_deref());
    let joined = (!ids.is_empty()).then(|| ids.join(","));
    let kind = tonight::parse_kind(kind.as_deref()).map_err(|_| ctx.not_found())?;
    let (own, chosen, candidates) = ctx.store(|s| {
        let own = s.list_profiles(caller.account.id)?;
        let chosen = tonight::chosen_profiles(s, &caller, joined.as_deref()).ok();
        let candidates = match &chosen {
            Some(c) => s.tonight(&caller.effective, c, kind)?,
            None => Vec::new(),
        };
        Ok((own, chosen.unwrap_or_default(), candidates))
    })?;
    let content = html! {
        form.toolbar method="get" action="/tonight" {
            // Filters and their button as one group, so the button stays next to what it applies.
            div.actions {
                div.labeled {
                    span.caption id="tonight-who" { (t.tonight_who) }
                    div.segmented role="group" aria-labelledby="tonight-who" {
                        @for profile in &own {
                            label {
                                input type="checkbox" name="p" value=(profile.id)
                                    checked[chosen.iter().any(|c| c.id == profile.id)];
                                span { (profile.name) }
                            }
                        }
                    }
                }
                div.segmented role="radiogroup" aria-label=(t.titles) {
                    @for (value, label) in [(None, t.filter_all), (Some("movie"), t.filter_movies), (Some("series"), t.filter_series)] {
                        label {
                            input type="radio" name="kind" value=(value.unwrap_or("")) checked[kind == value];
                            span { (label) }
                        }
                    }
                }
                button.btn.primary type="submit" { (icon("team")) (t.tonight_show) }
            }
        }
        @if candidates.is_empty() {
            (empty("time", t.tonight_empty_title, t.tonight_empty_text, Some(("/", t.library_title))))
        } @else {
            h2.section-label { (t.titles) " · " (candidates.len()) }
            div.grid {
                @for c in &candidates {
                    a.card.title-card href=(format!("/titles/{}", c.title_id)) {
                        span.card-kind { (if c.kind == "series" { t.series } else { t.movie }) }
                        span.card-title { (c.name) }
                        span.card-meta { @if let Some(year) = c.year { (year) } }
                        div.badges {
                            @for reason in &c.reasons {
                                span.badge { (reason_text(&ctx, reason)) }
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
            title: t.tonight_title,
            subtitle: Some(t.tonight_subtitle),
            nav: Nav::Library,
            scripts: &[],
        },
        content,
    ))
}
