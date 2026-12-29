//! Admin API routes for household accounts and overlapping groups.
//! Enforces strict anti-escalation: a `GroupAdmin` manages memberships inside their own group(s)
//! only and may modify/reset/delete a user only if `!target.is_super_admin` and every group
//! `target` belongs to is managed by that `GroupAdmin`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::CACHE_CONTROL;
use axum::response::IntoResponse;
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::password::{check_credential_policy, checked_display_name, checked_email, checked_username, random_id};
use super::routes::validate_and_hash;
use super::scope::require_super_admin;
use super::{AuthService, Principal};
use crate::api::{Body, Problem};
use crate::stamp::Stamp;
use crate::store::db::{AccountChange, CredentialKind, DEFAULT_GROUP_ID, GroupRecord, GroupRole, MembershipRecord, Sessions, UserRecord};

/// Account and group administration routes mounted under `/api`.
pub fn routes(auth: Arc<AuthService>) -> Router {
    Router::new()
        .route("/v1/groups", get(list_groups).post(create_group))
        .route("/v1/groups/{id}", axum::routing::patch(update_group).delete(delete_group))
        .route("/v1/groups/{id}/browsers", put(set_group_browsers))
        .route("/v1/groups/{id}/direct-accounts", put(set_group_direct_accounts))
        .route("/v1/users", get(list_users).post(create_user))
        .route("/v1/users/{id}", axum::routing::patch(update_user).delete(delete_user))
        .with_state(auth)
}

async fn list_groups(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>) -> impl IntoResponse {
    let groups = auth.db.list_groups().unwrap_or_default();
    let visible = principal.visible_groups();
    let rows: Vec<Value> = groups
        .into_iter()
        .filter(|g| visible.as_ref().is_none_or(|allowed| allowed.contains(&g.id)))
        .map(|g| {
            let browsers = auth.db.browsers_for_group(&g.id).unwrap_or_default();
            let direct_accounts = auth.db.direct_accounts_for_group(&g.id).unwrap_or_default();
            let members = auth.db.memberships_for_group(&g.id).unwrap_or_default().len();
            json!({
                "id": g.id,
                "name": g.name,
                "external_names": g.external_names,
                "browsers": browsers,
                "direct_accounts": direct_accounts,
                "members_count": members,
                "created_at": g.created_at,
                "can_admin": principal.can_admin_group(&g.id),
            })
        })
        .collect();
    ([(CACHE_CONTROL, "no-store")], Json(json!({ "groups": rows })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupInput {
    name: String,
    #[serde(default)]
    external_names: Vec<String>,
    #[serde(default)]
    browsers: Vec<String>,
}

async fn create_group(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Body(input): Body<GroupInput>,
) -> Result<impl IntoResponse, Problem> {
    require_super_admin(&principal)?;
    let name = checked_display_name(&input.name, "").map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    if name.is_empty() {
        return Err(Problem::new(StatusCode::BAD_REQUEST, "Enter a group name."));
    }
    if auth.db.group_by_name(&name).ok().flatten().is_some() {
        return Err(Problem::new(StatusCode::CONFLICT, "A group with that name already exists."));
    }
    let id = random_id("g").map_err(|m| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, &m))?;
    let record = GroupRecord { id: id.clone(), name, external_names: clean_ext_names(input.external_names), created_at: Stamp::now() };
    auth.db.create_group(&record, &input.browsers).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not create group."))?;
    tracing::info!(group_id = %id, "household group created");
    Ok((StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(json!(record))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateGroupInput {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    external_names: Option<Vec<String>>,
}

async fn update_group(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(input): Body<UpdateGroupInput>,
) -> Result<impl IntoResponse, Problem> {
    require_super_admin(&principal)?;
    let mut group = auth.db.group_by_id(&id).ok().flatten().ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, "Group not found."))?;
    if let Some(name) = input.name {
        let clean = checked_display_name(&name, "").map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
        if clean.is_empty() {
            return Err(Problem::new(StatusCode::BAD_REQUEST, "Enter a group name."));
        }
        if auth.db.group_by_name(&clean).ok().flatten().is_some_and(|other| other.id != id) {
            return Err(Problem::new(StatusCode::CONFLICT, "Another group already has that name."));
        }
        group.name = clean;
    }
    if let Some(ext) = input.external_names {
        group.external_names = clean_ext_names(ext);
    }
    auth.db.update_group(&group).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not update group."))?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(json!(group))))
}

async fn delete_group(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    require_super_admin(&principal)?;
    if id == DEFAULT_GROUP_ID && auth.db.list_groups().unwrap_or_default().len() <= 1 {
        return Err(Problem::new(StatusCode::CONFLICT, "Cannot delete the only household group."));
    }
    if !auth.db.delete_group(&id).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not delete group."))? {
        return Err(Problem::new(StatusCode::NOT_FOUND, "Group not found."));
    }
    tracing::info!(group_id = %id, "household group deleted");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdList {
    ids: Vec<String>,
}

async fn set_group_browsers(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(input): Body<IdList>,
) -> Result<StatusCode, Problem> {
    require_super_admin(&principal)?;
    if auth.db.group_by_id(&id).ok().flatten().is_none() {
        return Err(Problem::new(StatusCode::NOT_FOUND, "Group not found."));
    }
    auth.db.set_group_browsers(&id, &input.ids).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not update group browsers."))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_group_direct_accounts(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(input): Body<IdList>,
) -> Result<StatusCode, Problem> {
    require_super_admin(&principal)?;
    if auth.db.group_by_id(&id).ok().flatten().is_none() {
        return Err(Problem::new(StatusCode::NOT_FOUND, "Group not found."));
    }
    auth.db.set_group_direct_accounts(&id, &input.ids).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not update group accounts."))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_users(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>) -> Result<impl IntoResponse, Problem> {
    if !principal.can_manage_any_group() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin or group admin can view accounts."));
    }
    let managed = principal.managed_groups();
    let users = auth.db.list_users().unwrap_or_default();
    let mut rows = Vec::new();
    for u in users {
        let mems = auth.db.memberships_for_user(&u.id).unwrap_or_default();
        if let Some(allowed) = &managed
            && !mems.iter().any(|m| allowed.contains(&m.group_id))
        {
            continue;
        }
        let can_modify = principal.can_modify_user(&u, &mems);
        let visible_mems: Vec<&MembershipRecord> = match &managed {
            None => mems.iter().collect(),
            Some(allowed) => mems.iter().filter(|m| allowed.contains(&m.group_id)).collect(),
        };
        rows.push(json!({
            "id": u.id,
            "username": u.username,
            "display_name": u.display_name,
            "email": u.email,
            "is_super_admin": u.is_super_admin,
            "credential_kind": u.credential_kind,
            "disabled": u.disabled,
            "locked": u.locked_until.is_some_and(|until| until.0 > Stamp::now().0),
            "memberships": visible_mems,
            "can_modify": can_modify,
            "created_at": u.created_at,
        }));
    }
    Ok(([(CACHE_CONTROL, "no-store")], Json(json!({ "users": rows }))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MembershipInput {
    group_id: String,
    role: GroupRole,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateUserInput {
    username: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    is_super_admin: bool,
    credential_kind: CredentialKind,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    memberships: Vec<MembershipInput>,
}

async fn create_user(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Body(input): Body<CreateUserInput>,
) -> Result<impl IntoResponse, Problem> {
    if !principal.can_manage_any_group() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin or group admin can add accounts."));
    }
    if input.is_super_admin && !principal.is_super_admin() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin can grant super admin rights."));
    }
    let memberships = checked_memberships(&auth, &principal, input.memberships)?;
    if memberships.is_empty() && !input.is_super_admin {
        return Err(Problem::new(StatusCode::BAD_REQUEST, "Assign the account to at least one group."));
    }
    let username = checked_username(&input.username).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    if auth.db.user_by_username(&username).ok().flatten().is_some() {
        return Err(Problem::new(StatusCode::CONFLICT, "That username is already taken."));
    }
    let display_name = checked_display_name(&input.display_name, &username).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let email = checked_email(input.email.as_deref()).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let max_role = memberships.iter().map(|(_, r)| *r).max().unwrap_or(GroupRole::Library);
    check_credential_policy(input.credential_kind, input.is_super_admin, max_role, auth.runtime_env).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let hash = validate_and_hash(input.credential_kind, &input.secret).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let now = Stamp::now();
    let id = random_id("u").map_err(|m| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, &m))?;
    let record = UserRecord {
        id: id.clone(),
        username,
        display_name,
        email,
        email_verified: false,
        is_super_admin: input.is_super_admin,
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
    auth.db.create_account(&record, &memberships).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not save account."))?;
    tracing::info!(user_id = %id, "household account created");
    Ok((StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(json!({ "id": id }))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateUserInput {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<Option<String>>,
    #[serde(default)]
    is_super_admin: Option<bool>,
    #[serde(default)]
    disabled: Option<bool>,
    #[serde(default)]
    unlock: bool,
    #[serde(default)]
    credential_kind: Option<CredentialKind>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    memberships: Option<Vec<MembershipInput>>,
}

async fn update_user(
    State(auth): State<Arc<AuthService>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(mut input): Body<UpdateUserInput>,
) -> Result<StatusCode, Problem> {
    if !principal.can_manage_any_group() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin or group admin can edit accounts."));
    }
    let original = auth.db.user_by_id(&id).map_err(account_error)?.ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, "Account not found."))?;
    let mut user = original.clone();
    let existing_mems = auth.db.memberships_for_user(&id).map_err(account_error)?;
    let wants_account_change = input.display_name.is_some()
        || input.email.is_some()
        || input.disabled.is_some()
        || input.unlock
        || input.credential_kind.is_some()
        || input.secret.is_some();
    if input.is_super_admin.is_some() && !principal.is_super_admin() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin can change super admin rights."));
    }
    if wants_account_change && !principal.can_modify_user(&user, &existing_mems) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot modify an account that belongs to other groups or is a super admin."));
    }
    let roles = input.memberships.take().map(|requested| proposed_roles(&auth, &principal, &user, &existing_mems, requested)).transpose()?;
    let max_role = match &roles {
        Some(roles) => roles.iter().map(|(_, role)| *role).max(),
        None => existing_mems.iter().map(|m| m.role).max(),
    }
    .unwrap_or(GroupRole::Library);
    let sessions = apply_user_field_updates(&auth, &mut user, input, max_role)?;
    let change = AccountChange { original: &original, memberships: &existing_mems, updated: &user, replace_roles: roles.as_deref(), sessions };
    if !auth.db.save_account(change).map_err(account_error)? {
        return Err(Problem::new(StatusCode::CONFLICT, "Account changed. Reload and try again."));
    }
    tracing::info!(user_id = %user.id, "household account updated");
    Ok(StatusCode::NO_CONTENT)
}

fn account_error(_: std::io::Error) -> Problem {
    Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not complete the account change.")
}

fn proposed_roles(
    auth: &AuthService,
    principal: &Principal,
    target: &UserRecord,
    existing: &[MembershipRecord],
    requested: Vec<MembershipInput>,
) -> Result<Vec<(String, GroupRole)>, Problem> {
    if target.is_super_admin && !principal.is_super_admin() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin can change a super admin's memberships."));
    }
    let mut roles = checked_memberships(auth, principal, requested)?;
    if let Some(managed) = principal.managed_groups() {
        roles.extend(existing.iter().filter(|m| !managed.contains(&m.group_id)).map(|m| (m.group_id.clone(), m.role)));
    }
    Ok(roles)
}

fn apply_user_field_updates(auth: &AuthService, user: &mut UserRecord, input: UpdateUserInput, max_role: GroupRole) -> Result<Sessions<'static>, Problem> {
    if let Some(super_admin) = input.is_super_admin {
        if user.is_super_admin && !super_admin && auth.db.super_admin_count().unwrap_or(0) <= 1 {
            return Err(Problem::new(StatusCode::CONFLICT, "Cannot remove super admin rights from the last super admin."));
        }
        user.is_super_admin = super_admin;
    }
    if let Some(disabled) = input.disabled {
        if disabled && user.is_super_admin && !user.disabled && auth.db.super_admin_count().unwrap_or(0) <= 1 {
            return Err(Problem::new(StatusCode::CONFLICT, "Cannot disable the last active super admin."));
        }
        user.disabled = disabled;
    }
    if let Some(name) = input.display_name {
        user.display_name = checked_display_name(&name, &user.username).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    }
    if let Some(email) = input.email {
        user.email = checked_email(email.as_deref()).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    }
    if input.unlock {
        user.failed_attempts = 0;
        user.locked_until = None;
    }
    let next_kind = input.credential_kind.unwrap_or(user.credential_kind);
    check_credential_policy(next_kind, user.is_super_admin, max_role, auth.runtime_env).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
    let mut revoke = user.disabled;
    if input.credential_kind.is_some() || input.secret.is_some() {
        let hash = validate_and_hash(next_kind, input.secret.as_deref().unwrap_or_default()).map_err(|m| Problem::new(StatusCode::BAD_REQUEST, &m))?;
        user.credential_kind = next_kind;
        user.credential_hash = hash;
        user.failed_attempts = 0;
        user.locked_until = None;
        revoke = true;
    }
    user.updated_at = Stamp::now();
    Ok(if revoke { Sessions::RevokeExcept(None) } else { Sessions::Keep })
}

async fn delete_user(State(auth): State<Arc<AuthService>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    if !principal.can_manage_any_group() {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin or group admin can remove accounts."));
    }
    let user = auth.db.user_by_id(&id).ok().flatten().ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, "Account not found."))?;
    let mems = auth.db.memberships_for_user(&id).map_err(account_error)?;
    if !principal.can_modify_user(&user, &mems) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot remove an account that belongs to other groups or is a super admin."));
    }
    if user.is_super_admin && !user.disabled && auth.db.super_admin_count().unwrap_or(0) <= 1 {
        return Err(Problem::new(StatusCode::CONFLICT, "Cannot delete the last active super admin."));
    }
    if !auth.db.delete_user(&id).map_err(account_error)? {
        return Err(Problem::new(StatusCode::CONFLICT, "Cannot remove this account."));
    }
    tracing::info!(user_id = %id, "household account deleted");
    Ok(StatusCode::NO_CONTENT)
}

fn checked_memberships(auth: &AuthService, principal: &Principal, raw: Vec<MembershipInput>) -> Result<Vec<(String, GroupRole)>, Problem> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        if !principal.can_admin_group(&item.group_id) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "You can only assign memberships in groups you administer."));
        }
        if auth.db.group_by_id(&item.group_id).ok().flatten().is_none() {
            return Err(Problem::new(StatusCode::NOT_FOUND, "Unknown household group."));
        }
        if out.iter().any(|(id, _)| id == &item.group_id) {
            return Err(Problem::new(StatusCode::BAD_REQUEST, "Choose one role per group."));
        }
        out.push((item.group_id, item.role));
    }
    Ok(out)
}

fn clean_ext_names(raw: Vec<String>) -> Vec<String> {
    raw.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty() && s.len() <= 80 && !s.chars().any(char::is_control)).take(16).collect()
}
