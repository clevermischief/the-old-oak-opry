//! HTTP routes for authentication (`/auth/*`) and caller self-service (`/api/v1/me*`).
//! Usernames, emails, PINs, passwords, hashes, and cookies are never logged.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::header::{CACHE_CONTROL, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::password::{
    check_credential_policy, checked_display_name, checked_email, checked_password, checked_pin, checked_username, hash_secret, random_id, verify_secret,
};
use super::providers::{IdentityProvider, LocalAuthOutcome, LocalProvider};
use super::session::{PhoneHttps, clear_cookie_header, extract_cookie, hash_token, set_cookie_header};
use super::{AuthService, Principal};
use crate::api::{Body, Problem};
use crate::config::RuntimeEnv;
use crate::net::Peer;
use crate::stamp::Stamp;
use crate::store::db::{AccountChange, CredentialKind, GroupRole, Sessions, UserRecord};

/// Public (home-network only) authentication routes mounted before session enforcement.
pub fn public_routes(auth: Arc<AuthService>, sign_in_required: bool) -> Router {
    Router::new()
        .route(
            "/auth/status",
            get(
                move |Extension(PhoneHttps(https)): Extension<PhoneHttps>,
                      State(svc): State<Arc<AuthService>>,
                      Extension(trunk): Extension<crate::trunk::Trunk>| { status(svc, https, sign_in_required, trunk) },
            ),
        )
        .route("/auth/setup", post(setup))
        .route("/auth/login", post(login))
        .route("/auth/passkeys", post(super::passkeys::verify))
        .route("/auth/logout", post(logout))
        .route("/auth/mfa/verify", post(not_implemented_mfa))
        .route("/auth/webauthn/begin", post(not_implemented_mfa))
        .route("/auth/webauthn/finish", post(not_implemented_mfa))
        .route("/auth/oidc/login", get(not_implemented_oidc))
        .route("/auth/oidc/callback", get(not_implemented_oidc))
        .with_state(auth)
}

/// Authenticated self-service routes mounted under `/api` (guarded by `require_principal`).
pub fn me_routes(auth: Arc<AuthService>) -> Router {
    Router::new()
        .route("/v1/me", get(me))
        .route("/v1/me/passkeys", post(super::passkeys::begin))
        .route("/v1/me/passkeys/finish", post(super::passkeys::finish))
        .route("/v1/me/credential", put(update_credential))
        .route("/v1/me/sessions", get(list_sessions).delete(revoke_other_sessions))
        .route("/v1/me/sessions/{prefix}", delete(revoke_one_session))
        .with_state(auth)
}

async fn status(auth: Arc<AuthService>, https: bool, sign_in_required: bool, trunk: crate::trunk::Trunk) -> impl IntoResponse {
    let body = json!({
        "auth_mode": if sign_in_required { "required" } else { "local-owner" },
        "setup_required": sign_in_required && auth.setup_required(),
        "activity_days": (sign_in_required && auth.setup_required()).then(|| trunk.retention_days()),
        "setup_token_required": sign_in_required && auth.setup_required() && auth.setup_token_required(),
        "oidc_enabled": auth.oidc_provider.enabled(),
        "proxy_auth_enabled": auth.proxy_provider.enabled(),
        "plain_http_warning": !https,
        "production": auth.runtime_env == RuntimeEnv::Production,
    });
    ([(CACHE_CONTROL, "no-store")], Json(body))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupInput {
    #[serde(default)]
    no_history: bool,
    #[serde(default)]
    token: String,
    username: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    email: Option<String>,
    credential_kind: CredentialKind,
    secret: String,
    #[serde(default)]
    device_label: String,
}

async fn setup(
    State(auth): State<Arc<AuthService>>,
    Extension(trunk): Extension<crate::trunk::Trunk>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
    Extension(PhoneHttps(secure)): Extension<PhoneHttps>,
    Body(input): Body<SetupInput>,
) -> Result<Response, Problem> {
    if !auth.setup_required() {
        return Err(Problem::new(StatusCode::CONFLICT, "Initial setup has already been completed."));
    }
    if !auth.failed_attempts.allow(peer.ip().to_canonical(), Instant::now()) {
        return Err(Problem::new(StatusCode::TOO_MANY_REQUESTS, "Too many setup attempts. Try again shortly."));
    }
    let username = checked_username(&input.username).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let display_name = checked_display_name(&input.display_name, &username).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let email = checked_email(input.email.as_deref()).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    check_credential_policy(input.credential_kind, true, GroupRole::GroupAdmin, auth.runtime_env).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let hash = validate_and_hash(input.credential_kind, &input.secret).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    if auth.setup_token_required() && !auth.consume_bootstrap_token(input.token.trim()) {
        auth.note_failure();
        return Err(Problem::new(StatusCode::FORBIDDEN, "The setup token is invalid or has expired."));
    }
    let now = Stamp::now();
    let user_id = random_id("u").map_err(|m| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, &m))?;
    let user = UserRecord {
        id: user_id.clone(),
        username,
        display_name,
        email,
        email_verified: false,
        is_super_admin: true,
        credential_kind: input.credential_kind,
        credential_hash: hash,
        external_provider: None,
        external_subject: None,
        disabled: false,
        failed_attempts: 0,
        locked_until: None,
        created_at: now,
        updated_at: now,
    };
    let created = auth.db.insert_initial_super_admin(&user).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not create account."))?;
    if !created {
        return Err(Problem::new(StatusCode::CONFLICT, "Initial setup has already been completed."));
    }
    tracing::info!(user_id = %user_id, "initial super admin account created");
    if input.no_history && trunk.keep_activity(0).is_err() {
        return Err(Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Account created. Sign in and check Activity history in Settings."));
    }
    let (cookie_token, _) = auth.create_session(&user_id, &input.device_label).map_err(|m| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, &m))?;
    let body = json!({ "status": "authenticated", "user_id": user_id });
    Ok(([(CACHE_CONTROL, "no-store")], [(SET_COOKIE, set_cookie_header(&cookie_token, secure))], Json(body)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginInput {
    username: String,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    device_label: String,
}

async fn login(
    State(auth): State<Arc<AuthService>>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
    Extension(PhoneHttps(secure)): Extension<PhoneHttps>,
    Body(input): Body<LoginInput>,
) -> Result<Response, Problem> {
    let now = Stamp::now();
    match LocalProvider::authenticate(&auth.db, &input.username, input.secret.as_deref(), auth.runtime_env, now) {
        LocalAuthOutcome::Authenticated(user) => {
            let (cookie_token, _) = auth.create_session(&user.id, &input.device_label).map_err(|m| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, &m))?;
            tracing::info!(user_id = %user.id, "household user signed in");
            let body = json!({ "status": "authenticated", "user_id": user.id, "credential_kind": user.credential_kind.as_str() });
            Ok(([(CACHE_CONTROL, "no-store")], [(SET_COOKIE, set_cookie_header(&cookie_token, secure))], Json(body)).into_response())
        }
        LocalAuthOutcome::MfaRequired { user_id, methods } => {
            if methods.iter().any(|m| m == "webauthn") {
                return super::passkeys::challenge(&auth, &user_id, secure, input.device_label);
            }
            tracing::info!(user_id = %user_id, "second factor required");
            Ok(([(CACHE_CONTROL, "no-store")], Json(json!({ "status": "mfa_required", "methods": methods }))).into_response())
        }
        LocalAuthOutcome::Locked { retry_after_secs } => {
            auth.note_failure();
            auth.note_lockout();
            Err(Problem::new(StatusCode::TOO_MANY_REQUESTS, &format!("Too many failed attempts. Try again in {retry_after_secs} seconds.")))
        }
        LocalAuthOutcome::Invalid => {
            auth.note_failure();
            if !auth.failed_attempts.allow(peer.ip().to_canonical(), Instant::now()) {
                return Err(Problem::new(StatusCode::TOO_MANY_REQUESTS, "Too many failed sign-in attempts. Try again shortly."));
            }
            Err(Problem::new(StatusCode::UNAUTHORIZED, "Username or PIN/password did not match."))
        }
    }
}

fn session_error(_: std::io::Error) -> Problem {
    Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not update sessions. Try again.")
}

async fn logout(State(auth): State<Arc<AuthService>>, Extension(PhoneHttps(secure)): Extension<PhoneHttps>, headers: HeaderMap) -> Result<Response, Problem> {
    if let Some(raw) = extract_cookie(&headers) {
        auth.db.delete_session(&hash_token(&raw)).map_err(session_error)?;
    }
    Ok(([(CACHE_CONTROL, "no-store")], [(SET_COOKIE, clear_cookie_header(secure))], StatusCode::NO_CONTENT).into_response())
}

async fn not_implemented_mfa() -> Problem {
    Problem::new(StatusCode::NOT_IMPLEMENTED, "Multi-factor authentication verification is not yet enabled on this server.")
}

async fn not_implemented_oidc() -> Problem {
    Problem::new(StatusCode::NOT_IMPLEMENTED, "External OpenID Connect sign-in is not yet configured on this server.")
}

async fn me(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>) -> impl IntoResponse {
    let groups_map: std::collections::BTreeMap<String, String> = auth.db.list_groups().unwrap_or_default().into_iter().map(|g| (g.id, g.name)).collect();
    let mut payload: Value = match &principal {
        Principal::User(u) => {
            let email = auth.db.user_by_id(&u.user_id).ok().flatten().and_then(|rec| rec.email);
            let mfa = auth.db.mfa_factors_for_user(&u.user_id).unwrap_or_default();
            let memberships: Vec<Value> = u
                .memberships
                .iter()
                .map(|m| json!({ "group_id": m.group_id, "group_name": groups_map.get(&m.group_id).cloned().unwrap_or_else(|| m.group_id.clone()), "role": m.role }))
                .collect();
            json!({
                "auth_mode": "required",
                "production": auth.runtime_env == RuntimeEnv::Production,
                "user_id": u.user_id,
                "passkey_origin": auth.passkeys.origin(),
                "username": u.username,
                "display_name": u.display_name,
                "email": email,
                "is_super_admin": u.is_super_admin,
                "credential_kind": u.credential_kind,
                "memberships": memberships,
                "mfa_factors": mfa.into_iter().map(|f| json!({ "id": f.id, "kind": f.kind, "label": f.label })).collect::<Vec<_>>(),
                "capabilities": capabilities_json(&principal),
            })
        }
        Principal::LocalOwner => json!({
            "auth_mode": "local-owner",
            "user_id": null,
            "username": "local-owner",
            "display_name": "Household owner",
            "is_super_admin": true,
            "credential_kind": "none",
            "memberships": [],
            "mfa_factors": [],
            "capabilities": capabilities_json(&principal),
        }),
        Principal::Authenticated | Principal::PrivateApi { .. } => json!({
            "auth_mode": if principal.sign_in_active() { "required" } else { "local-owner" },
            "user_id": null,
            "username": "api-key",
            "display_name": "API Key",
            "is_super_admin": true,
            "credential_kind": "external",
            "memberships": [],
            "mfa_factors": [],
            "capabilities": capabilities_json(&principal),
        }),
    };
    payload["trusted_proxy"] = json!(!auth.trusted_proxies.is_empty());
    payload["http_speakers"] = json!(auth.http_speakers);
    ([(CACHE_CONTROL, "no-store")], Json(payload))
}

fn capabilities_json(principal: &Principal) -> Value {
    json!({
        "super_admin": principal.is_super_admin(),
        "manage_users": principal.can_manage_any_group(),
        "manage_integrations": principal.can_manage_any_integrations(),
        "view_stats": principal.is_super_admin(),
        "view_speakers": true,
        "sound_check": true,
        "manage_speakers": principal.is_super_admin(),
        "disconnect_speakers": principal.is_super_admin(),
        "manage_apps": principal.is_super_admin(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateCredentialInput {
    #[serde(default)]
    current_secret: Option<String>,
    credential_kind: CredentialKind,
    #[serde(default)]
    new_secret: Option<String>,
}

async fn update_credential(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Body(input): Body<UpdateCredentialInput>,
) -> Result<StatusCode, Problem> {
    let Principal::User(u) = principal else {
        return Err(Problem::new(StatusCode::BAD_REQUEST, "Sign in with a household account to change credentials."));
    };
    let mut user = auth
        .db
        .user_by_id(&u.user_id)
        .map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not load account."))?
        .ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, "Account not found."))?;
    if matches!(user.credential_kind, CredentialKind::Pin | CredentialKind::Password) {
        let current = input.current_secret.as_deref().unwrap_or_default();
        if !user.credential_hash.as_deref().is_some_and(|h| verify_secret(current, h)) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "Current PIN or password did not match."));
        }
    }
    let max_role = u.memberships.iter().map(|m| m.role).max().unwrap_or(GroupRole::Library);
    check_credential_policy(input.credential_kind, user.is_super_admin, max_role, auth.runtime_env).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let hash = match input.credential_kind {
        CredentialKind::None => None,
        CredentialKind::Pin | CredentialKind::Password => {
            validate_and_hash(input.credential_kind, input.new_secret.as_deref().unwrap_or_default()).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?
        }
        CredentialKind::External => return Err(Problem::new(StatusCode::BAD_REQUEST, "External credentials are managed by your identity provider.")),
    };
    let original = user.clone();
    user.credential_kind = input.credential_kind;
    user.credential_hash = hash;
    user.updated_at = Stamp::now();
    let change = AccountChange {
        original: &original,
        memberships: &u.memberships,
        updated: &user,
        replace_roles: None,
        sessions: Sessions::RevokeExcept(u.session_hash.as_deref()),
    };
    if !auth.db.save_account(change).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not save credential."))? {
        return Err(Problem::new(StatusCode::CONFLICT, "Account changed. Reload and try again."));
    }
    tracing::info!(user_id = %user.id, "household user updated their credential");
    Ok(StatusCode::NO_CONTENT)
}

async fn list_sessions(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>) -> Result<impl IntoResponse, Problem> {
    let Principal::User(u) = principal else {
        return Ok(([(CACHE_CONTROL, "no-store")], Json(json!({ "sessions": [] }))));
    };
    let sessions = auth.db.sessions_for_user(&u.user_id, Stamp::now()).unwrap_or_default();
    let items: Vec<Value> = sessions
        .into_iter()
        .map(|s| {
            let prefix = s.token_hash.chars().take(12).collect::<String>();
            let current = u.session_hash.as_deref() == Some(s.token_hash.as_str());
            json!({ "id": prefix, "label": s.label, "created_at": s.created_at, "last_seen": s.last_seen, "expires_at": s.expires_at, "current": current })
        })
        .collect();
    Ok(([(CACHE_CONTROL, "no-store")], Json(json!({ "sessions": items }))))
}

async fn revoke_other_sessions(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>) -> Result<StatusCode, Problem> {
    let Principal::User(u) = principal else {
        return Ok(StatusCode::NO_CONTENT);
    };
    auth.db.revoke_user_sessions(&u.user_id, u.session_hash.as_deref()).map_err(session_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_one_session(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Path(prefix): Path<String>,
) -> Result<StatusCode, Problem> {
    let Principal::User(u) = principal else {
        return Err(Problem::new(StatusCode::NOT_FOUND, "Session not found."));
    };
    let sessions = auth.db.sessions_for_user(&u.user_id, Stamp::now()).unwrap_or_default();
    let matched = sessions.into_iter().find(|s| s.token_hash.starts_with(&prefix) && prefix.len() >= 8);
    let Some(target) = matched else {
        return Err(Problem::new(StatusCode::NOT_FOUND, "Session not found."));
    };
    auth.db.delete_session(&target.token_hash).map_err(session_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn validate_and_hash(kind: CredentialKind, secret: &str) -> Result<Option<String>, String> {
    match kind {
        CredentialKind::None => Ok(None),
        CredentialKind::Pin => {
            checked_pin(secret)?;
            Ok(Some(hash_secret(secret)?))
        }
        CredentialKind::Password => {
            checked_password(secret)?;
            Ok(Some(hash_secret(secret)?))
        }
        CredentialKind::External => Err("External credentials cannot be set directly.".to_owned()),
    }
}
