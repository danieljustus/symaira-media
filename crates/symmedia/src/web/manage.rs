//! Management pages: media folders and matching, accounts and invitations, server settings.

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use maud::{Html, html};
use serde::Deserialize;
use symmedia_domain::permissions::{PermissionSet, Template};

use super::pages::{api_form, field, library_card, library_form};
use super::{Ctx, Head, Nav, PageError, icon, redirect, shell, time};
use crate::accounts::{AccountKind, AccountSummary};
use crate::admin::INVITATION_DEFAULT_DAYS;
use crate::discovery::{CHECK_TIMEOUT, Reached};
use crate::invitations::InvitationState;

/// Shown per unmatched file; the rest is reachable through the API.
const UNMATCHED_SHOWN: usize = 200;

#[derive(Deserialize)]
struct StoredCandidate {
    source: String,
    id: String,
    #[serde(default)]
    years: Vec<i32>,
}

fn candidate_link(c: &StoredCandidate) -> String {
    match c.source.as_str() {
        "tvmaze" => format!("https://www.tvmaze.com/shows/{}", c.id),
        _ => format!("https://www.wikidata.org/wiki/{}", c.id),
    }
}

pub(crate) async fn libraries(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let caller = ctx.caller()?;
    let scope = caller.effective.libraries.clone();
    let (libraries, unmatched, proposals) = ctx.store(|s| {
        let mut proposals = Vec::new();
        for command in s.commands(Some("proposed"))? {
            let file_id = command.payload["file_id"].as_i64().unwrap_or(-1);
            if let (Some(library), Some(path)) =
                (s.file_library(file_id)?, s.file_rel_path(file_id)?)
                && scope.allows(library)
            {
                proposals.push((command, path));
            }
        }
        Ok((
            s.list_libraries(&scope)?,
            s.files(&scope, None, true)?,
            proposals,
        ))
    })?;
    let running: std::collections::HashSet<i64> =
        ctx.store(|s| -> Result<_, crate::store::StoreError> {
            let mut busy = std::collections::HashSet::new();
            for l in &libraries {
                if s.job_open(&crate::jobs::scan_key(l.id))?
                    || s.job_open(&crate::jobs::match_key(l.id))?
                {
                    busy.insert(l.id);
                }
            }
            Ok(busy)
        })?;
    let content = html! {
        @for library in &libraries {
            (library_card(&ctx, library, running.contains(&library.id), html! {
                div.actions {
                    (api_form(&format!("/api/v1/libraries/{}/scan", library.id), "POST", "reload", html! {
                        button.btn.secondary type="submit" { (icon("scan")) (t.scan_now) }
                    }))
                }
                details {
                    summary { (if ctx.lang == super::Lang::De { "Weitere Aktionen" } else { "More actions" }) }
                    div.actions {
                        (api_form(&format!("/api/v1/libraries/{}/match", library.id), "POST", "reload", html! {
                            input type="hidden" name="again" value="true" data-type="json";
                            button.btn.secondary type="submit" { (icon("refresh")) (t.match_again) }
                        }))
                        form data-api=(format!("/api/v1/libraries/{}", library.id)) data-method="DELETE" data-next="reload" data-confirm=(t.remove_library_confirm) {
                            button.btn.secondary type="submit" { (icon("delete")) (t.remove_library) }
                            p.form-status role="status" aria-live="polite" {}
                        }
                    }
                }
            }))
        }
        details.card {
            summary { h2.card-heading { (t.library_add_section) } }
            (library_form(&ctx, true))
        }
        details.card #proposals {
            summary { h2.card-heading { (t.proposals_title) " · " (proposals.len()) } }
            p.caption { (t.proposals_footer) }
            @if proposals.is_empty() {
                p.caption { (t.proposals_empty) }
            } @else {
                table.list {
                    thead { tr { th { (t.file) } th { (t.candidates) } th { (t.reason) } th { (t.proposed_by) } th {} } }
                    tbody {
                        @for (command, path) in &proposals {
                            @let target = command.payload["wikidata_id"].as_str().map(|q| (q.to_owned(), format!("https://www.wikidata.org/wiki/{q}")))
                                .or_else(|| command.payload["tvmaze_id"].as_i64().map(|id| (id.to_string(), format!("https://www.tvmaze.com/shows/{id}"))));
                            tr {
                                td.code { (path) }
                                td {
                                    @if let Some((label, link)) = &target {
                                        a href=(link) target="_blank" rel="noopener noreferrer" { (label) }
                                    }
                                }
                                td { (command.reason) }
                                td.caption {
                                    (command.proposed_by.as_deref().unwrap_or("–"))
                                    @if command.via_agent { " · " (t.via_agent) }
                                    " · " (time(command.created_at))
                                }
                                td {
                                    div.actions {
                                        (api_form(&format!("/api/v1/commands/{}/approve", command.id), "POST", "reload", html! {
                                            button.btn.primary.small type="submit" { (icon("confirm")) (t.proposal_approve) }
                                        }))
                                        (api_form(&format!("/api/v1/commands/{}/reject", command.id), "POST", "reload", html! {
                                            button.btn.secondary.small type="submit" { (icon("close")) (t.proposal_reject) }
                                        }))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        details.card #unmatched {
            summary { h2.card-heading { (t.unmatched_title) " · " (unmatched.len()) } }
            p.caption { (t.unmatched_footer) }
            @if unmatched.is_empty() {
                p { (icon("success")) (t.unmatched_empty) }
            } @else {
                table.list {
                    thead { tr { th { (t.file) } th { (t.reason) } th { (t.candidates) } th { (t.manual_id) } } }
                    tbody {
                        @for file in unmatched.iter().take(UNMATCHED_SHOWN) {
                            @let candidates: Vec<StoredCandidate> = serde_json::from_value(file.match_candidates.clone()).unwrap_or_default();
                            // An unreadable file cannot be matched; it shows why, and a new scan reads it again.
                            @if let Some(error) = &file.probe_error {
                                tr {
                                    td.code { (file.rel_path) }
                                    td.caption { (t.unmatched_unreadable) br; span.code { (error) } }
                                    td {}
                                    td {}
                                }
                            } @else {
                            tr {
                                td.code { (file.rel_path) }
                                td.caption { (file.match_reason.as_deref().unwrap_or("–")) }
                                td {
                                    @for c in candidates.iter().take(3) {
                                        div.candidate {
                                            a href=(candidate_link(c)) target="_blank" rel="noopener noreferrer" {
                                                (c.id) @if let Some(y) = c.years.first() { " (" (y) ")" }
                                            }
                                            (api_form(&format!("/api/v1/files/{}/match", file.id), "POST", "reload", html! {
                                                input type="hidden" name="ref" value=(c.id) data-type="ref";
                                                button.btn.secondary.small type="submit" { (t.take_candidate) }
                                            }))
                                        }
                                    }
                                }
                                td {
                                    (api_form(&format!("/api/v1/files/{}/match", file.id), "POST", "reload", html! {
                                        div.inline-field {
                                            input type="text" name="ref" data-type="ref" required placeholder=(t.manual_id_hint) aria-label=(t.manual_id);
                                            button.btn.secondary.small type="submit" { (t.assign) }
                                        }
                                    }))
                                }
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
            title: t.libraries_title,
            subtitle: Some(t.libraries_subtitle),
            nav: Nav::Libraries,
            scripts: &[],
        },
        content,
    ))
}

/// The template whose rights equal the account's, if any.
fn template_of(set: &PermissionSet) -> Option<Template> {
    Template::ALL
        .into_iter()
        .find(|t| t.permission_set().rights == set.rights)
}

fn template_select(ctx: &Ctx, selected: Option<Template>) -> Html {
    html! {
        select name="template" aria-label=(ctx.t.rights) {
            @if selected.is_none() { option value="" selected disabled { (ctx.t.custom_rights) } }
            @for template in Template::ALL.into_iter().filter(|t| *t != Template::Owner) {
                option value=(serde_json::to_value(template).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default())
                    selected[selected == Some(template)] { (ctx.t.template(template)) }
            }
        }
    }
}

fn kind_name(ctx: &Ctx, kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Owner => ctx.t.kind_owner,
        AccountKind::Household => ctx.t.kind_household,
        AccountKind::Guest => ctx.t.kind_guest,
    }
}

fn account_row(ctx: &Ctx, account: &AccountSummary, own_id: i64) -> Html {
    let advanced = ctx.advanced();
    let t = ctx.t;
    let template = template_of(&account.permissions);
    let active = account.status == "active";
    let editable = account.kind != AccountKind::Owner && account.id != own_id;
    html! {
        tr {
            td { strong { (account.name) } }
            td { (kind_name(ctx, account.kind)) }
            @if advanced { td {
                @if account.kind == AccountKind::Owner { (t.kind_owner) }
                @else if editable {
                    (api_form(&format!("/api/v1/accounts/{}", account.id), "PATCH", "reload", html! {
                        div.inline-field {
                            (template_select(ctx, template))
                            button.btn.secondary.small type="submit" { (t.save_rights) }
                        }
                    }))
                } @else {
                    (template.map_or(t.custom_rights, |tpl| t.template(tpl)))
                }
            } }
            td {
                @if active { span.tone-positive { (icon("success")) (t.status_active) } }
                @else { span.tone-warning { (icon("lock")) (t.status_disabled) } }
            }
            @if advanced {
                td { (if account.totp_enabled { t.yes } else { t.no }) }
                td { (if account.history_visible_to_admin { t.yes } else { t.no }) }
            }
            td {
                @if editable {
                    div.actions {
                        @if active {
                            (api_form(&format!("/api/v1/accounts/{}/disable", account.id), "POST", "reload", html! {
                                button.btn.secondary.small type="submit" { (t.disable_account) }
                            }))
                        } @else {
                            (api_form(&format!("/api/v1/accounts/{}/enable", account.id), "POST", "reload", html! {
                                button.btn.secondary.small type="submit" { (t.enable_account) }
                            }))
                        }
                        form data-api=(format!("/api/v1/accounts/{}", account.id)) data-method="DELETE" data-next="reload" data-confirm=(t.delete_account_confirm) {
                            button.btn.secondary.small type="submit" { (icon("delete")) (t.delete_account) }
                            p.form-status role="status" aria-live="polite" {}
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn accounts(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let own_id = ctx.caller()?.account.id;
    let now = crate::auth::now();
    let (accounts, invitations, remote) = ctx.store(|s| {
        Ok((
            s.list_accounts()?,
            s.list_invitations()?,
            // The link names the address from outside only with remote access on and set (#41).
            s.server_policy()?.remote_access_enabled && s.remote_url()?.is_some(),
        ))
    })?;
    let state_name = |state: InvitationState| match state {
        InvitationState::Open => t.state_open,
        InvitationState::Accepted => t.state_accepted,
        InvitationState::Revoked => t.state_revoked,
        InvitationState::Expired => t.state_expired,
    };
    let advanced = ctx.advanced();
    let default_template = serde_json::to_value(Template::WatchAndRequest)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let content = html! {
        section.card {
            h2.card-heading { (t.accounts_title) }
            table.list.wrapping {
                thead { tr {
                    th { (t.account) } th { (t.kind) }
                    @if advanced { th { (t.rights) } }
                    th { (t.status) }
                    @if advanced { th { (t.second_factor) } th { (t.history_shared) } }
                    th {}
                } }
                tbody { @for account in &accounts { (account_row(&ctx, account, own_id)) } }
            }
        }
        section.card {
            h2.card-heading { (t.invite_section) }
            form data-api="/api/v1/invitations" data-method="POST" data-fill="url:#invite-link,qr:#invite-qr,app_link:#invite-app" data-reveal="#invite-result" novalidate {
                @if advanced {
                    (field(t.rights, None, template_select(&ctx, Some(Template::WatchAndRequest))))
                } @else {
                    // Simple view (D76): watch and wish, the template most households want.
                    input type="hidden" name="template" value=(default_template);
                }
                div.field {
                    span.field-label { (t.kind) }
                    div.segmented role="radiogroup" aria-label=(t.kind) {
                        label { input type="radio" name="kind" value="household" checked; span { (t.kind_household) } }
                        label { input type="radio" name="kind" value="guest"; span { (t.kind_guest) } }
                    }
                }
                @if advanced {
                    (field(t.invite_days, None, html! { input type="number" name="expires_in_days" value=(INVITATION_DEFAULT_DAYS) min="1" max="30" data-type="int"; }))
                    (field(t.invite_note, Some(t.invite_note_hint), html! { input type="text" name="note" maxlength="200"; }))
                }
                p.caption { (t.invite_footer) }
                div.actions { button.btn.primary type="submit" { (icon("user-add")) (t.invite_create) } }
                p.form-status role="status" aria-live="polite" {}
            }
            div #invite-result hidden {
                label.field {
                    span.field-label { (t.invite_link) }
                    div.inline-field {
                        input #invite-link type="text" readonly;
                        button.btn.secondary type="button" data-copy="#invite-link" { (icon("copy")) (t.copy_link) }
                    }
                    @if !remote { span.field-hint { (t.invite_link_local) } }
                }
                img #invite-qr.qr alt=(t.qr_alt) hidden;
                p { a #invite-app href="#" { (icon("link")) (t.open_in_app) } }
            }
        }
        section.card {
            h2.card-heading { (t.invitations) }
            @if invitations.is_empty() {
                p.caption { (t.invitations_empty) }
            } @else {
                table.list.wrapping {
                    thead { tr {
                        th { (t.invite_note) } th { (t.kind) }
                        @if advanced { th { (t.rights) } }
                        th { (t.status) } th { (t.expires) } th {}
                    } }
                    tbody {
                        @for invitation in &invitations {
                            @let state = invitation.state(now);
                            tr {
                                td { (invitation.note.as_deref().unwrap_or("–")) }
                                td { (kind_name(&ctx, invitation.kind)) }
                                @if advanced { td { (template_of(&invitation.permissions).map_or(t.custom_rights, |tpl| t.template(tpl))) } }
                                td { (state_name(state)) }
                                td { (time(invitation.expires_at)) }
                                td {
                                    @if state == InvitationState::Open {
                                        (api_form(&format!("/api/v1/invitations/{}", invitation.id), "DELETE", "reload", html! {
                                            button.btn.secondary.small type="submit" { (t.revoke) }
                                        }))
                                    }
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
            title: t.accounts_title,
            subtitle: Some(t.accounts_subtitle),
            nav: Nav::Accounts,
            scripts: &[],
        },
        content,
    ))
}

/// Outcome of "Check" next to the address from outside; `None` inside means none is saved.
type Checked = Option<Option<Reached>>;

pub(crate) async fn server(ctx: Ctx) -> Result<Response, PageError> {
    server_page(ctx, None)
}

fn is_owner(ctx: &Ctx) -> Result<bool, PageError> {
    Ok(ctx.caller()?.account.kind == AccountKind::Owner)
}

/// "Check" (#36): a plain form, so it works without JavaScript. The session cookie is
/// `SameSite=Strict`; a browser that names another origin is turned away too. Only the owner
/// makes the server call out, and only to the saved address: the request's body is not read.
pub(crate) async fn check_address(ctx: Ctx, headers: HeaderMap) -> Result<Response, PageError> {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none")
    {
        return Err(ctx.err(StatusCode::FORBIDDEN, "forbidden"));
    }
    if !is_owner(&ctx)? {
        return Ok(redirect("/manage/server"));
    }
    let (address, server_id) = ctx.store(|s| Ok((s.remote_url()?, s.server_id()?)))?;
    let reached = match address {
        Some(address) => Some(
            tokio::task::spawn_blocking(move || {
                crate::discovery::reach(&address, &server_id, CHECK_TIMEOUT)
            })
            .await
            .map_err(|_| ctx.err(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?,
        ),
        None => None,
    };
    server_page(ctx, Some(reached))
}

fn check_result(ctx: &Ctx, reached: Option<Reached>) -> Html {
    let t = ctx.t;
    let (name, text) = match reached {
        None => ("unset", t.remote_check_unset),
        Some(Reached::ThisServer) => ("this", t.remote_check_this),
        Some(Reached::OtherServer) => ("other", t.remote_check_other),
        Some(Reached::LoginPortal) => ("portal", t.remote_check_portal),
        Some(Reached::Silent) => ("silent", t.remote_check_silent),
    };
    let good = reached == Some(Reached::ThisServer);
    html! {
        p.notice role="status" data-check=(name) {
            (icon(if good { "success" } else { "warning" })) (text)
        }
    }
}

fn server_page(ctx: Ctx, checked: Checked) -> Result<Response, PageError> {
    let t = ctx.t;
    let owner = is_owner(&ctx)?;
    let (remote, remote_url, language, country, server_name, tmdb_set, posters_missing) = ctx
        .store(|s| {
            Ok((
                s.server_policy()?.remote_access_enabled,
                s.remote_url()?,
                s.language()?,
                s.country()?,
                s.server_name()?,
                s.tmdb_key_set()?,
                s.posters_need_tmdb_key()?,
            ))
        })?;
    let transcoding = ctx.state.transcoding().clone();
    let content = html! {
        section.card {
            h2.card-heading { (t.server_general) }
            (api_form("/api/v1/settings", "PATCH", "saved", html! {
                (field(t.server_name, Some(t.server_name_hint), html! {
                    input type="text" name="server_name" value=(server_name) maxlength="63" required;
                }))
                (field(t.ui_language, None, html! {
                    select name="language" {
                        option value="de" selected[language == "de"] { "Deutsch" }
                        option value="en" selected[language == "en"] { "English" }
                    }
                }))
                (field(t.country, Some(t.country_hint), html! {
                    input type="text" name="country" value=(country) maxlength="2" data-type="upper";
                }))
                label.check { input type="checkbox" name="remote_access_enabled" checked[remote]; span { (t.remote_access) } }
                p.caption { (t.remote_access_footer) }
                @if remote && remote_url.is_none() {
                    p.notice data-remote="missing" { (icon("warning")) (t.remote_missing) }
                }
                (field(t.remote_url, Some(t.remote_url_hint), html! {
                    input type="url" name="remote_url" value=(remote_url.as_deref().unwrap_or_default())
                        placeholder="https://media.example.org" data-type="clearable";
                }))
                // Belongs to the form below the settings; forms cannot nest.
                @if owner {
                    div.actions {
                        button.btn.secondary type="submit" form="check-address" { (icon("refresh")) (t.remote_check) }
                    }
                    p.caption { (t.remote_check_hint) }
                    @if let Some(reached) = checked { (check_result(&ctx, reached)) }
                }
                div.actions { button.btn.primary type="submit" { (t.save_settings) } }
            }))
            @if owner { form #check-address method="post" action="/manage/server" {} }
        }
        section.card {
            h2.card-heading { (t.transcoding) }
            dl.facts {
                dt { (t.encoder) } dd { (transcoding.encoder.as_deref().unwrap_or(t.encoder_none)) }
                dt { (t.max_video) } dd { (transcoding.max_video) }
                dt { (t.max_audio) } dd { (transcoding.max_audio) }
                dt { (t.version) } dd { (env!("CARGO_PKG_VERSION")) }
            }
            p.caption { (t.transcoding_footer) }
        }
        // The key lives on the services page with the other outside services (D103).
        section.card #artwork {
            h2.card-heading { (t.artwork_heading) }
            @if posters_missing { p.notice { (icon("warning")) (t.posters_missing_notice) } }
            p.caption { (if tmdb_set { t.artwork_key_set } else { t.artwork_key_unset }) }
            p { a href="/manage/services#tmdb" { (t.open_artwork_key) } }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.server_title,
            subtitle: Some(t.server_subtitle),
            nav: Nav::Server,
            scripts: &[],
        },
        content,
    ))
}
