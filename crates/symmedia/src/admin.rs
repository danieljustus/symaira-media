//! Account administration and invitations (R49 to R55, ADR 0011). Management only via web session.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::permissions::{GrantError, PermissionSet, Template, can_grant};

use crate::access::SESSION_COOKIE;
use crate::accounts::{AccountKind, Caller};
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::invitations::AcceptError;
use crate::server::{AppState, Credentials, set_cookie, signed_in};

pub const INVITATION_DEFAULT_DAYS: u32 = 7;
pub const INVITATION_MAX_DAYS: u32 = 30;

fn grant_error(error: GrantError) -> ApiError {
    let details = match &error {
        GrantError::OwnerImmutable => json!({ "reason": "owner_immutable" }),
        GrantError::MissingUsersManage => json!({ "reason": "missing_users_manage" }),
        GrantError::ExceedsOwnRights(rights) => {
            json!({ "reason": "exceeds_own_rights", "permissions": rights })
        }
        GrantError::ExceedsOwnLibraries => json!({ "reason": "exceeds_own_libraries" }),
        GrantError::ExceedsOwnLimits => json!({ "reason": "exceeds_own_limits" }),
    };
    ApiError::forbidden().with_details(details)
}

fn owner_immutable() -> ApiError {
    ApiError::conflict(
        "owner_immutable",
        "the owner account cannot be changed this way",
    )
}

/// Either a template or an explicit set; templates are copied, never linked (D47).
fn resolve_permissions(
    template: Option<Template>,
    permissions: Option<PermissionSet>,
) -> Result<PermissionSet, ApiError> {
    match (template, permissions) {
        (_, Some(set)) if set.quotas.iter().any(|q| q.period_days == 0) => {
            Err(ApiError::invalid("period_days must be at least 1"))
        }
        (_, Some(set)) => Ok(set),
        (Some(Template::Owner), None) => {
            Err(ApiError::invalid("the owner template cannot be granted"))
        }
        (Some(template), None) => Ok(template.permission_set()),
        (None, None) => Err(ApiError::invalid("template or permissions required")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum InviteKind {
    Household,
    Guest,
}

#[derive(Deserialize)]
pub(crate) struct CreateInvitation {
    template: Option<Template>,
    permissions: Option<PermissionSet>,
    kind: Option<InviteKind>,
    expires_in_days: Option<u32>,
    note: Option<String>,
}

pub(crate) async fn create_invitation(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: axum::http::HeaderMap,
    JsonBody(body): JsonBody<CreateInvitation>,
) -> Result<Response, ApiError> {
    let permissions = resolve_permissions(body.template, body.permissions)?;
    can_grant(&caller.account.permissions, false, &permissions).map_err(grant_error)?;
    let remote = state
        .with_store(|s| s.server_policy())?
        .map_err(ApiError::internal)?
        .remote_access_enabled;
    if permissions.requires_second_factor(remote) {
        // A new account has no second factor yet; invite with fewer rights and upgrade after setup.
        return Err(second_factor_missing(&[]));
    }
    let days = body.expires_in_days.unwrap_or(INVITATION_DEFAULT_DAYS);
    if !(1..=INVITATION_MAX_DAYS).contains(&days) {
        return Err(ApiError::invalid(format!(
            "expires_in_days must be between 1 and {INVITATION_MAX_DAYS}"
        )));
    }
    let kind = match body.kind {
        Some(InviteKind::Household) => AccountKind::Household,
        _ => AccountKind::Guest,
    };
    let note = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let token = auth::new_token().map_err(ApiError::internal)?;
    let expires_at = auth::now() + i64::from(days) * 24 * 3600;
    let (id, policy, remote_url) = state
        .with_store(|s| -> Result<_, crate::store::StoreError> {
            let id = s.create_invitation(
                &token,
                kind,
                &permissions,
                note,
                caller.account.id,
                expires_at,
            )?;
            Ok((id, s.server_policy()?, s.remote_url()?))
        })?
        .map_err(ApiError::internal)?;
    // Invited people are mostly outside the home network: the links name the address from
    // outside when the server has one (#41), else the address this page was opened with.
    let reachable_from_outside = policy.remote_access_enabled && remote_url.is_some();
    let base = remote_url
        .filter(|_| policy.remote_access_enabled)
        .or_else(|| crate::devices::request_origin(&headers));
    let url = base.as_ref().map(|b| format!("{b}/invite/{token}"));
    // The QR opens the web page (works without the app); the app link opens the app directly (D74).
    let qr = url.as_deref().and_then(crate::qr::svg_data_url);
    let app_link = base
        .as_ref()
        .map(|b| crate::devices::app_link("invite", b, &[("token", &token)]));
    let payload = api::ok(json!({
        "id": id,
        "token": token,
        "path": format!("/invite/{token}"),
        "url": url,
        "app_link": app_link,
        "qr": qr,
        "expires_at": expires_at,
        "kind": kind,
        "permissions": permissions,
        // Without remote access and an address from outside the link only works at home (R26).
        "reachable_from_outside": reachable_from_outside,
    }));
    Ok((StatusCode::CREATED, payload).into_response())
}

pub(crate) async fn list_invitations(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let now = auth::now();
    let invitations = state
        .with_store(|s| s.list_invitations())?
        .map_err(ApiError::internal)?;
    let items: Vec<Value> = invitations
        .into_iter()
        .map(|i| {
            let state = i.state(now);
            let mut value = serde_json::to_value(i).unwrap_or(Value::Null);
            value["state"] = json!(state);
            value
        })
        .collect();
    Ok(api::ok(json!({ "invitations": items })))
}

pub(crate) async fn revoke_invitation(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    let revoked = state
        .with_store(|s| s.revoke_invitation(id, auth::now()))?
        .map_err(ApiError::internal)?;
    if revoked {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

fn invitation_invalid() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "invitation_invalid",
        "invitation unknown, used, revoked or expired",
    )
}

/// What a guest sees before accepting: rights and what the admin can see (R55, D48).
pub(crate) async fn invitation_info(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let invitation = state
        .with_store(|s| s.open_invitation(&token, auth::now()))?
        .map_err(ApiError::internal)?
        .ok_or_else(invitation_invalid)?;
    Ok(api::ok(json!({
        "kind": invitation.kind,
        "permissions": invitation.permissions,
        "expires_at": invitation.expires_at,
        "admin_visibility": {
            "active_sessions": true,
            "usage_amounts": true,
            "watch_history": "only_with_your_consent",
        },
    })))
}

pub(crate) async fn accept_invitation(
    State(state): State<AppState>,
    Path(token): Path<String>,
    JsonBody(body): JsonBody<Credentials>,
) -> Result<Response, ApiError> {
    let name = body.validate()?.to_owned();
    let password = body.password.clone();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    let session = auth::new_token().map_err(ApiError::internal)?;
    state.with_store(|s| -> Result<(), ApiError> {
        let accepted = s
            .accept_invitation(&token, &name, &hash, auth::now())
            .map_err(ApiError::internal)?;
        let account_id = match accepted {
            Ok(id) => id,
            Err(AcceptError::Invalid) => return Err(invitation_invalid()),
            Err(AcceptError::NameTaken) => {
                return Err(ApiError::conflict(
                    "name_taken",
                    "this name is already in use",
                ));
            }
        };
        s.create_session(account_id, &session)
            .map_err(ApiError::internal)
    })??;
    signed_in(&state, &session, StatusCode::CREATED)
}

pub(crate) async fn list_accounts(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let accounts = state
        .with_store(|s| s.list_accounts())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "accounts": accounts })))
}

#[derive(Deserialize)]
pub(crate) struct UpdateAccount {
    template: Option<Template>,
    permissions: Option<PermissionSet>,
    /// `null` removes the expiry; absent keeps it.
    #[serde(default, with = "double_option")]
    expires_at: Option<Option<i64>>,
}

mod double_option {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<i64>>, D::Error> {
        Option::<i64>::deserialize(d).map(Some)
    }
}

/// A template says what the account may do; the limits set for this person stay. Templates come
/// with streams and quotas of their own: those of the former one go with it. Where nobody set any,
/// with rights picked by hand too, those of the new one apply: "watch and request" without its
/// quotas would be more than the template says.
fn apply_template(now: &PermissionSet, template: PermissionSet) -> PermissionSet {
    let former = Template::of(now).map(Template::permission_set);
    let former = former.unwrap_or_default();
    PermissionSet {
        rights: template.rights,
        libraries: now.libraries.clone(),
        max_age: now.max_age,
        streams_max: if now.streams_max == former.streams_max {
            template.streams_max
        } else {
            now.streams_max
        },
        bitrate_remote_max_kbps: now.bitrate_remote_max_kbps,
        quotas: if now.quotas == former.quotas {
            template.quotas
        } else {
            now.quotas.clone()
        },
    }
}

pub(crate) async fn update_account(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<UpdateAccount>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    state.with_store(|s| -> Result<(), ApiError> {
        let target = s
            .account_by_id(id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        let permissions = match (body.template, body.permissions) {
            (None, None) => target.permissions.clone(),
            (template @ Some(_), None) => {
                apply_template(&target.permissions, resolve_permissions(template, None)?)
            }
            (template, set) => resolve_permissions(template, set)?,
        };
        can_grant(
            &caller.account.permissions,
            target.kind == AccountKind::Owner,
            &permissions,
        )
        .map_err(grant_error)?;
        let remote = s
            .server_policy()
            .map_err(ApiError::internal)?
            .remote_access_enabled;
        let has_totp = s.totp_enabled(id).map_err(ApiError::internal)?;
        if permissions.requires_second_factor(remote) && !has_totp {
            return Err(second_factor_missing(std::slice::from_ref(&target.name)));
        }
        let expires_at = body.expires_at.unwrap_or(target.expires_at);
        s.update_account(id, &permissions, expires_at)
            .map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_active(
    state: &AppState,
    caller: &Caller,
    key: &str,
    active: bool,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(key)?;
    if id == caller.account.id {
        return Err(ApiError::conflict(
            "self_change",
            "you cannot disable or enable yourself",
        ));
    }
    state.with_store(|s| -> Result<(), ApiError> {
        let target = s
            .account_by_id(id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if target.kind == AccountKind::Owner {
            return Err(owner_immutable());
        }
        s.set_account_active(id, active).map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn disable_account(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    set_active(&state, &caller, &key, false).await
}

pub(crate) async fn enable_account(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    set_active(&state, &caller, &key, true).await
}

pub(crate) async fn delete_account(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    if id == caller.account.id {
        return Err(ApiError::conflict(
            "self_change",
            "use DELETE /api/v1/me to delete your own account",
        ));
    }
    state.with_store(|s| -> Result<(), ApiError> {
        let target = s
            .account_by_id(id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if target.kind == AccountKind::Owner {
            return Err(owner_immutable());
        }
        s.delete_account(id).map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

/// Self-deletion, also required inside the app (R54, Guideline 5.1.1(v)).
pub(crate) async fn delete_me(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    if caller.account.kind == AccountKind::Owner {
        return Err(owner_immutable());
    }
    state
        .with_store(|s| s.delete_account(caller.account.id))?
        .map_err(ApiError::internal)?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(&mut response, &format!("{SESSION_COOKIE}=; Max-Age=0"))?;
    Ok(response)
}

fn second_factor_missing(names: &[String]) -> ApiError {
    ApiError::conflict(
        "second_factor_missing",
        "management rights with remote access need a second factor (TOTP) first",
    )
    .with_details(json!({ "accounts": names }))
}

pub(crate) async fn get_settings(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let policy = state
        .with_store(|s| s.server_policy())?
        .map_err(ApiError::internal)?;
    let (language, country, server_name, tmdb_set, remote_url) = state
        .with_store(|s| -> Result<_, crate::store::StoreError> {
            Ok((
                s.language()?,
                s.country()?,
                s.server_name()?,
                s.tmdb_key_set()?,
                s.remote_url()?,
            ))
        })?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({
        "remote_access_enabled": policy.remote_access_enabled,
        "remote_url": remote_url,
        "language": language,
        "country": country,
        "server_name": server_name,
        // Whether a TMDB key is stored; the key itself never leaves the secret store.
        "tmdb_api_key_set": tmdb_set,
    })))
}

pub const LANGUAGES: &[&str] = &["de", "en"];

#[derive(Deserialize)]
pub struct UpdateSettings {
    remote_access_enabled: Option<bool>,
    /// Address from outside; an empty string clears it.
    remote_url: Option<String>,
    language: Option<String>,
    country: Option<String>,
    server_name: Option<String>,
    /// TMDB key (v3 key or v4 read access token) for cover art and overviews; display only
    /// (ADR 0006). Write only.
    tmdb_api_key: Option<String>,
    #[serde(default)]
    clear_tmdb_api_key: bool,
}

/// A v3 key is 32 hex characters, a v4 read access token a JWT of a few hundred.
pub fn valid_tmdb_key(key: &str) -> bool {
    (16..=2048).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// The address from outside: HTTPS, or plain HTTP only inside a Tailscale tailnet (100.64.0.0/10
/// or a `ts.net` name), whose WireGuard tunnel already encrypts. Without a path, query or user.
pub fn valid_remote_url(url: &str) -> bool {
    let (rest, tls) = if let Some(rest) = url.strip_prefix("https://") {
        (rest, true)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (rest, false)
    } else {
        return false;
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if url.len() > 255
        || !authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:".contains(&b))
    {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok_and(|p| p > 0) => host,
        Some(_) => return false,
        None => authority,
    };
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    tls || host.to_ascii_lowercase().ends_with(".ts.net")
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]))
}

pub fn valid_country(country: &str) -> bool {
    country.len() == 2 && country.bytes().all(|b| b.is_ascii_uppercase())
}

/// Turning on remote access requires every management account to have a second factor (D50).
pub(crate) async fn update_settings(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<UpdateSettings>,
) -> Result<StatusCode, ApiError> {
    if let Some(language) = &body.language
        && !LANGUAGES.contains(&language.as_str())
    {
        return Err(ApiError::invalid("language must be de or en"));
    }
    if body.country.as_deref().is_some_and(|c| !valid_country(c)) {
        return Err(ApiError::invalid(
            "country must be an ISO 3166-1 alpha-2 code such as DE",
        ));
    }
    if body
        .server_name
        .as_deref()
        .is_some_and(|n| !crate::discovery::valid_name(n))
    {
        return Err(ApiError::invalid(
            "server_name must be 1 to 63 bytes without leading or trailing spaces",
        ));
    }
    let remote_url = body
        .remote_url
        .as_deref()
        .map(|u| u.trim().trim_end_matches('/'));
    if remote_url.is_some_and(|u| !u.is_empty() && !valid_remote_url(u)) {
        return Err(ApiError::invalid(
            "remote_url must be an https:// address, or http:// inside a Tailscale network",
        ));
    }
    let tmdb_key = body.tmdb_api_key.as_deref().map(str::trim);
    if tmdb_key.is_some_and(|k| !valid_tmdb_key(k)) {
        // The answer never repeats the key.
        return Err(ApiError::invalid(
            "tmdb_api_key must be a TMDB API key or read access token",
        ));
    }
    state.with_store(|s| -> Result<(), ApiError> {
        if let Some(enabled) = body.remote_access_enabled {
            if enabled {
                let missing = s
                    .accounts_missing_second_factor()
                    .map_err(ApiError::internal)?;
                if !missing.is_empty() {
                    return Err(second_factor_missing(&missing));
                }
            }
            s.set_remote_access(enabled).map_err(ApiError::internal)?;
        }
        if let Some(url) = remote_url {
            s.set_setting("remote_url", url)
                .map_err(ApiError::internal)?;
        }
        if let Some(language) = &body.language {
            s.set_setting("language", language)
                .map_err(ApiError::internal)?;
        }
        if let Some(country) = &body.country {
            s.set_setting("country", country)
                .map_err(ApiError::internal)?;
        }
        if let Some(name) = &body.server_name {
            s.set_setting("server_name", name)
                .map_err(ApiError::internal)?;
        }
        if tmdb_key.is_some() || body.clear_tmdb_api_key {
            // A refusal noted for the old key says nothing about the new one (D103).
            state.services().forget(crate::services::Source::Tmdb);
        }
        if let Some(key) = tmdb_key {
            s.set_tmdb_key(Some(key)).map_err(ApiError::internal)?;
        } else if body.clear_tmdb_api_key {
            s.set_tmdb_key(None).map_err(ApiError::internal)?;
        }
        Ok(())
    })??;
    if tmdb_key.is_some() {
        // Titles that lack images or text look again with the new key.
        crate::artwork::enqueue_backfill(&state);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use axum::Router;
    use symmedia_domain::permissions::{Libraries, Permission, Quota, RequestKind};

    use super::*;
    use crate::server::router;
    use crate::server::testing::*;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        send(app, request(method, uri, token, body)).await
    }

    fn member(state: &AppState, name: &str, set: &PermissionSet) -> (i64, String) {
        state
            .with_store(|s| {
                let id = s
                    .create_account(name, AccountKind::Household, "x", set)
                    .unwrap();
                let token = auth::new_token().unwrap();
                s.create_session(id, &token).unwrap();
                (id, token)
            })
            .unwrap()
    }

    /// "Save rights" in the web sends only a template: it says what the account may do, the
    /// libraries, the age and the bitrate somebody set for this person stay.
    #[tokio::test]
    async fn a_template_keeps_the_limits_of_the_account() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let limited = PermissionSet {
            libraries: Libraries::Only(BTreeSet::from([1])),
            max_age: Some(6),
            bitrate_remote_max_kbps: Some(4000),
            ..Template::WatchAndRequest.permission_set()
        };
        let (id, _) = member(&state, "Oma", &limited);
        let uri = format!("/api/v1/accounts/{id}");
        let stored = || {
            state
                .with_store(|s| s.account_by_id(id))
                .unwrap()
                .unwrap()
                .unwrap()
                .permissions
        };
        for template in [Template::WatchAndRequest, Template::Family] {
            let body = json!({ "template": template });
            let (status, answer) = call(&app, "PATCH", &uri, Some(&owner), body).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
            let expected = PermissionSet {
                libraries: limited.libraries.clone(),
                max_age: Some(6),
                bitrate_remote_max_kbps: Some(4000),
                ..template.permission_set()
            };
            assert_eq!(stored(), expected);
        }
        // Streams and requests somebody set by hand stay as well.
        let by_hand = PermissionSet {
            streams_max: Some(1),
            quotas: vec![Quota {
                kind: RequestKind::Movie,
                count: 1,
                period_days: 7,
            }],
            ..Template::WatchAndRequest.permission_set()
        };
        for body in [
            json!({ "permissions": by_hand }),
            json!({ "template": "family" }),
        ] {
            let (status, answer) = call(&app, "PATCH", &uri, Some(&owner), body).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        }
        let expected = PermissionSet {
            rights: Template::Family.permission_set().rights,
            ..by_hand
        };
        assert_eq!(stored(), expected);
        // No limit is none that was set: the template's apply, whatever the rights were before.
        let mut by_hand = Template::Family.permission_set();
        by_hand.rights.remove(&Permission::Approve);
        for body in [
            json!({ "permissions": by_hand }),
            json!({ "template": "watch_and_request" }),
        ] {
            let (status, answer) = call(&app, "PATCH", &uri, Some(&owner), body).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        }
        assert_eq!(stored(), Template::WatchAndRequest.permission_set());
        // An explicit set still says everything, also that a limit goes.
        let open = Template::Family.permission_set();
        let body = json!({ "permissions": open });
        let (status, _) = call(&app, "PATCH", &uri, Some(&owner), body).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(stored(), open);
    }

    /// An invitation gives away rights of its creator: without them it is worth nothing.
    #[tokio::test]
    async fn an_invitation_ends_with_the_rights_of_its_creator() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let invite = json!({"template": "co_admin", "kind": "household"});
        let accounts = || state.with_store(|s| s.list_accounts()).unwrap().unwrap();
        for (name, method, path, body) in [
            ("Gesperrt", "POST", "/disable", json!(null)),
            ("Weg", "DELETE", "", json!(null)),
            (
                "Herabgestuft",
                "PATCH",
                "",
                json!({"template": "watch_only"}),
            ),
            ("Abgelaufen", "PATCH", "", json!({"expires_at": 1})),
        ] {
            let (id, token) = member(&state, name, &Template::CoAdmin.permission_set());
            let (status, made) = call(
                &app,
                "POST",
                "/api/v1/invitations",
                Some(&token),
                invite.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            let link = format!("/api/v1/invitations/{}", made["token"].as_str().unwrap());
            let (status, _) = call(&app, "GET", &link, None, json!(null)).await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{name}: open while the creator is there"
            );

            let uri = format!("/api/v1/accounts/{id}{path}");
            let (status, answer) = call(&app, method, &uri, Some(&owner), body).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{name}: {answer}");
            let before = accounts().len();
            let (status, answer) = call(&app, "GET", &link, None, json!(null)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{name}: {answer}");
            let body = json!({"name": format!("{name} zwei"), "password": "geheim123"});
            let (status, answer) = call(&app, "POST", &format!("{link}/accept"), None, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{name}: {answer}");
            assert_eq!(answer["error"]["code"], "invitation_invalid");
            assert_eq!(accounts().len(), before, "{name}: no account came of it");
        }
    }

    /// Who is limited invites within these limits only, and an invitation from before the limit
    /// is worth nothing any more.
    #[tokio::test]
    async fn nobody_invites_beyond_the_own_limits() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (id, token) = member(&state, "Verwalter", &Template::CoAdmin.permission_set());
        let family = json!({ "template": "family" });
        let invite =
            async |body: Value| call(&app, "POST", "/api/v1/invitations", Some(&token), body).await;
        let (status, open) = invite(family.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{open}");
        let limited = PermissionSet {
            max_age: Some(6),
            ..Template::CoAdmin.permission_set()
        };
        let uri = format!("/api/v1/accounts/{id}");
        let body = json!({ "permissions": limited });
        let (status, answer) = call(&app, "PATCH", &uri, Some(&owner), body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");

        let link = format!("/api/v1/invitations/{}", open["token"].as_str().unwrap());
        let (status, _) = call(&app, "GET", &link, None, json!(null)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, answer) = invite(family).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(answer["error"]["details"]["reason"], "exceeds_own_limits");
        // Nor does anybody get a quota over no days at all, which would be none.
        let endless = PermissionSet {
            max_age: Some(6),
            quotas: vec![Quota {
                kind: RequestKind::Movie,
                count: 1,
                period_days: 0,
            }],
            ..Template::Family.permission_set()
        };
        let (status, answer) = invite(json!({ "permissions": endless })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let within = PermissionSet {
            max_age: Some(6),
            ..Template::Family.permission_set()
        };
        let (status, answer) = invite(json!({ "permissions": within })).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
    }

    /// D50: with remote access on, nobody gets management rights without a second factor; an
    /// invitation from before is no way around it.
    #[tokio::test]
    async fn an_old_invitation_gives_no_management_rights_once_remote_access_is_on() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let mut links = Vec::new();
        for template in ["co_admin", "watch_only"] {
            let body = json!({ "template": template });
            let (_, made) = call(&app, "POST", "/api/v1/invitations", Some(&owner), body).await;
            links.push(format!(
                "/api/v1/invitations/{}/accept",
                made["token"].as_str().unwrap()
            ));
        }
        state
            .with_store(|s| s.set_remote_access(true))
            .unwrap()
            .unwrap();
        let body = |name: &str| json!({"name": name, "password": "geheim123"});
        let (status, answer) = call(&app, "POST", &links[0], None, body("Verwalter")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        let (status, answer) = call(&app, "POST", &links[1], None, body("Gast")).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
    }
}
