//! `/link`: a person with a web session confirms a device login (M5 phase 1). The page is opened
//! from the QR code on the TV or typed by hand; buttons call the approve and deny API.

use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Response;
use maud::html;
use serde::Deserialize;

use super::pages::{api_form, field, platform_name};
use super::{Ctx, PageError, bare, icon};
use crate::auth;
use crate::device_login::in_child_profile;

#[derive(Deserialize)]
pub(crate) struct LinkQuery {
    code: Option<String>,
    result: Option<String>,
}

pub(crate) async fn page(ctx: Ctx, Query(query): Query<LinkQuery>) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?;
    if ctx.store(|s| in_child_profile(s, caller))? {
        return Err(ctx.err(StatusCode::FORBIDDEN, "forbidden"));
    }
    let done = |title: &str, text: &str| {
        Ok(bare(
            ctx.lang,
            StatusCode::OK,
            title,
            text,
            html! { section.card { p { a.btn.secondary href="/" { (icon("library")) (t.nav_library) } } } },
        ))
    };
    match query.result.as_deref() {
        Some("approved") => return done(t.link_approved_title, t.link_approved_text),
        Some("denied") => return done(t.link_denied_title, t.link_denied_text),
        _ => {}
    }
    let now = auth::now();
    let code = query
        .code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let mut status = StatusCode::OK;
    if let Some(code) = code {
        if ctx.state.link_failures().blocked(now) {
            return Err(ctx.err(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"));
        }
        if let Some(request) = ctx.store(|s| s.open_device_request(code, now))? {
            let typed = crate::devices::normalize_code(code);
            let hidden = || html! { input type="hidden" name="code" value=(typed); };
            let content = html! {
                section.card {
                    p { strong { (t.device) } ": " (request.device_name) " (" (platform_name(&request.platform)) ")" }
                    p { strong { (t.link_account) } ": " (caller.account.name) }
                }
                (api_form("/api/v1/auth/device-requests/approve", "POST", "/link?result=approved", html! {
                    (hidden())
                    div.actions { button.btn.primary type="submit" { (icon("confirm")) (t.link_approve) } }
                }))
                (api_form("/api/v1/auth/device-requests/deny", "POST", "/link?result=denied", html! {
                    (hidden())
                    div.actions { button.btn.secondary type="submit" { (t.link_deny) } }
                }))
            };
            return Ok(bare(
                ctx.lang,
                StatusCode::OK,
                t.link_confirm_title,
                t.link_confirm_text,
                content,
            ));
        }
        ctx.state.link_failures().record(now);
        status = StatusCode::NOT_FOUND;
    }
    let content = html! {
        form method="get" action="/link" {
            section.card {
                @if status == StatusCode::NOT_FOUND { p.form-status.critical role="alert" { (t.link_wrong) } }
                (field(t.link_code, None, html! {
                    input type="text" name="code" value=(code.unwrap_or("")) required autofocus
                        autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="12";
                }))
                div.actions { button.btn.primary type="submit" { (t.link_continue) } }
            }
        }
    };
    Ok(bare(
        ctx.lang,
        status,
        t.link_title,
        t.link_subtitle,
        content,
    ))
}
