//! Self-service: profiles, second factor, consent (ADR 0011, D48 to D50).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::totp;

use crate::access::SessionToken;
use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::profiles::ProfileError;
use crate::server::AppState;

pub const TOTP_ISSUER: &str = "Symaira Media";

pub(crate) async fn list_profiles(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let profiles = state
        .with_store(|s| s.list_profiles(caller.account.id))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(
        json!({ "profiles": profiles, "active_profile_id": caller.profile }),
    ))
}

#[derive(Deserialize)]
pub(crate) struct NewProfile {
    name: String,
    #[serde(default)]
    is_child: bool,
    max_age: Option<u8>,
    pin: Option<String>,
    #[serde(default)]
    languages: Vec<String>,
}

/// ISO 639-2 codes as ffprobe reports them (`ger`, `eng`).
pub(crate) fn valid_languages(languages: &[String]) -> bool {
    languages.len() <= 8
        && languages
            .iter()
            .all(|l| l.len() == 3 && l.bytes().all(|b| b.is_ascii_lowercase()))
}

#[derive(Deserialize)]
pub(crate) struct ProfileUpdate {
    languages: Vec<String>,
}

pub(crate) async fn update_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<ProfileUpdate>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    if !valid_languages(&body.languages) {
        return Err(ApiError::invalid(
            "languages must be ISO 639-2 codes such as ger or eng",
        ));
    }
    let found = state
        .with_store(|s| s.set_profile_languages(caller.account.id, id, &body.languages))?
        .map_err(ApiError::internal)?;
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

fn valid_pin(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

async fn hash_blocking(secret: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || auth::hash_password(&secret))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)
}

async fn verify_blocking(secret: String, hash: String) -> Result<bool, ApiError> {
    tokio::task::spawn_blocking(move || auth::verify_password(&secret, &hash))
        .await
        .map_err(ApiError::internal)
}

pub(crate) async fn create_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<NewProfile>,
) -> Result<Response, ApiError> {
    let name = api::clean_name(&body.name, 64)?;
    if !valid_languages(&body.languages) {
        return Err(ApiError::invalid(
            "languages must be ISO 639-2 codes such as ger or eng",
        ));
    }
    let pin_hash = match body.pin {
        Some(pin) if valid_pin(&pin) => Some(hash_blocking(pin).await?),
        Some(_) => return Err(ApiError::invalid("pin must be 4 to 8 digits")),
        None => None,
    };
    let id = state
        .with_store(|s| {
            s.create_profile(
                caller.account.id,
                &name,
                body.is_child,
                body.max_age,
                pin_hash.as_deref(),
            )
        })?
        .map_err(ApiError::internal)?
        .map_err(|_| ApiError::conflict("name_taken", "a profile with this name exists"))?;
    state
        .with_store(|s| s.set_profile_languages(caller.account.id, id, &body.languages))?
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, api::ok(json!({ "id": id }))).into_response())
}

pub(crate) async fn delete_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    match state
        .with_store(|s| s.delete_profile(caller.account.id, id))?
        .map_err(ApiError::internal)?
    {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(ProfileError::NotFound) => Err(ApiError::not_found()),
        Err(ProfileError::LastProfile) => Err(ApiError::conflict(
            "last_profile",
            "an account keeps at least one profile",
        )),
        Err(ProfileError::NameTaken) => {
            Err(ApiError::internal("unexpected name conflict on delete"))
        }
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct SwitchProfile {
    pin: Option<String>,
    password: Option<String>,
}

/// Leaving a child profile needs the target's PIN, or the account password if it has none (D22).
pub(crate) async fn switch_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(SessionToken(token)): Extension<SessionToken>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<SwitchProfile>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let account_id = caller.account.id;
    let (current, target) = state
        .with_store(|s| -> Result<_, crate::store::StoreError> {
            let current = match caller.profile {
                Some(p) => s.profile(account_id, p)?,
                None => None,
            };
            Ok((current, s.profile(account_id, id)?))
        })?
        .map_err(ApiError::internal)?;
    let (target, target_pin) = target.ok_or_else(ApiError::not_found)?;
    let needs_unlock = current.is_some_and(|(cur, _)| {
        cur.is_child
            && (!target.is_child
                || target_pin.is_some()
                || match (cur.max_age, target.max_age) {
                    (Some(cur_age), Some(target_age)) => target_age > cur_age,
                    (Some(_), None) => true,
                    _ => false,
                })
    });
    if needs_unlock {
        let unlocked = match (target_pin, body.pin, body.password) {
            (Some(hash), Some(pin), _) => verify_blocking(pin, hash).await?,
            (None, _, Some(password)) => {
                verify_blocking(password, caller.account.password_hash.clone()).await?
            }
            _ => false,
        };
        if !unlocked {
            return Err(ApiError::forbidden().with_details(json!({ "reason": "pin_required" })));
        }
    }
    state
        .with_store(|s| s.set_session_profile(&token, id))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "active_profile_id": id })))
}

#[derive(Deserialize)]
pub(crate) struct UpdateMe {
    history_visible_to_admin: Option<bool>,
    advanced_ui: Option<bool>,
    /// For the active profile: the other accounts see its views and ratings (#1, D101).
    share_views: Option<bool>,
}

/// The account decides whether administrators may see its viewing history (D48, R55) and
/// whether its web interface shows the advanced view (D76); the active profile whether the
/// other accounts see what it saw and rated (#1, D101).
pub(crate) async fn update_me(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<UpdateMe>,
) -> Result<StatusCode, ApiError> {
    if body.history_visible_to_admin.is_none()
        && body.advanced_ui.is_none()
        && body.share_views.is_none()
    {
        return Err(ApiError::invalid(
            "send history_visible_to_admin, advanced_ui or share_views",
        ));
    }
    if body.share_views.is_some() && (caller.profile.is_none() || caller.agent_key.is_some()) {
        return Err(ApiError::conflict("no_profile", "select a profile first"));
    }
    // Who may see the history and how the web looks is decided in the web (D34, #49).
    if caller.device.is_some()
        && (body.history_visible_to_admin.is_some() || body.advanced_ui.is_some())
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "device_not_allowed",
            "a device may only change share_views",
        ));
    }
    let id = caller.account.id;
    state
        .with_store(|s| -> Result<(), crate::store::StoreError> {
            if let Some(visible) = body.history_visible_to_admin {
                s.set_history_visible(id, visible)?;
            }
            if let Some(advanced) = body.advanced_ui {
                s.set_advanced_ui(id, advanced)?;
            }
            if let (Some(share), Some(profile)) = (body.share_views, caller.profile) {
                s.set_share_views(id, profile, share)?;
            }
            Ok(())
        })?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn totp_setup(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let mut secret = [0u8; 20];
    getrandom::fill(&mut secret).map_err(ApiError::internal)?;
    state.with_store(|s| -> Result<(), ApiError> {
        if s.totp_enabled(caller.account.id)
            .map_err(ApiError::internal)?
        {
            return Err(ApiError::conflict(
                "totp_active",
                "second factor already active",
            ));
        }
        s.set_totp_pending(caller.account.id, &secret)
            .map_err(ApiError::store)
    })??;
    let uri = totp::otpauth_uri(TOTP_ISSUER, &caller.account.name, &secret);
    Ok(api::ok(json!({
        "secret": totp::base32(&secret),
        "qr": crate::qr::svg_data_url(&uri),
        "otpauth_uri": uri,
    })))
}

#[derive(Deserialize)]
pub(crate) struct TotpCode {
    code: String,
}

fn invalid_code() -> ApiError {
    ApiError::invalid("code is not valid").with_details(json!({ "reason": "invalid_code" }))
}

pub(crate) async fn totp_confirm(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<TotpCode>,
) -> Result<StatusCode, ApiError> {
    state.with_store(|s| -> Result<(), ApiError> {
        let current = s.totp_state(caller.account.id).map_err(ApiError::store)?;
        let pending = current
            .pending
            .ok_or_else(|| ApiError::conflict("totp_not_started", "start setup first"))?;
        let step =
            totp::verify(&pending, &body.code, auth::now(), None).ok_or_else(invalid_code)?;
        s.activate_totp(caller.account.id, step)
            .map_err(ApiError::store)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn totp_disable(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<TotpCode>,
) -> Result<StatusCode, ApiError> {
    state.with_store(|s| -> Result<(), ApiError> {
        let policy = s.server_policy().map_err(ApiError::internal)?;
        if caller
            .account
            .permissions
            .requires_second_factor(policy.remote_access_enabled)
        {
            return Err(ApiError::conflict(
                "second_factor_required",
                "management accounts need a second factor while remote access is on",
            ));
        }
        let current = s.totp_state(caller.account.id).map_err(ApiError::store)?;
        let secret = current
            .secret
            .ok_or_else(|| ApiError::conflict("totp_inactive", "no second factor active"))?;
        totp::verify(&secret, &body.code, auth::now(), current.last_step)
            .ok_or_else(invalid_code)?;
        s.clear_totp(caller.account.id).map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}
