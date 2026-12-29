//! Authentication, principals, capability checks, and anti-escalation guardrails.

pub mod admin_routes;
pub(crate) mod passkeys;
pub mod password;
pub mod providers;
pub mod routes;
pub mod scope;
pub mod session;

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderMap;
use subtle::ConstantTimeEq;

use crate::config::RuntimeEnv;
use crate::homenet::Prefix;
use crate::lock;
use crate::request_id::RateLimiter;
use crate::stamp::Stamp;
use crate::store::db::{CredentialKind, Db, GroupRole, MembershipRecord, SessionRecord, UserRecord};

use self::providers::{IdentityProvider, OidcProvider, ProxyHeaderProvider};

/// Authenticated household user attached to a request by the front-door boundary middleware.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPrincipal {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub is_super_admin: bool,
    pub credential_kind: CredentialKind,
    pub memberships: Vec<MembershipRecord>,
    pub session_hash: Option<String>,
}

/// Verified caller identity injected at the parent-door or private-door boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    /// Fixed local household owner injected when `OPRY_AUTH_MODE=local-owner`.
    LocalOwner,
    /// Caller authenticated via bearer API key on the front door (`OPRY_AUTH_MODE=required`).
    Authenticated,
    /// Caller authenticated via a household user session or trusted reverse-proxy header (`OPRY_AUTH_MODE=required`).
    User(UserPrincipal),
    /// Caller authenticated against the private door key (`api::router`), recording whether front-door sign-in is active.
    PrivateApi { front_sign_in: bool },
}

impl Principal {
    /// An open event feed can outlive a session or a role change. Never renew a session here.
    pub(crate) fn feed_access_current(&self, db: &Db) -> bool {
        let Self::User(user) = self else { return true };
        if let Some(hash) = &user.session_hash
            && !matches!(db.session_by_hash(hash, Stamp::now()), Ok(Some(session)) if session.user_id == user.user_id)
        {
            return false;
        }
        matches!(db.user_by_id(&user.user_id), Ok(Some(current)) if !current.disabled && current.is_super_admin == user.is_super_admin)
            && db.memberships_for_user(&user.user_id).is_ok_and(|groups| groups == user.memberships)
    }

    /// Whether this caller has global SuperAdmin privileges (including `LocalOwner`, bearer `Authenticated`, and `PrivateApi`).
    pub fn is_super_admin(&self) -> bool {
        match self {
            Self::LocalOwner | Self::Authenticated | Self::PrivateApi { .. } => true,
            Self::User(u) => u.is_super_admin,
        }
    }

    /// Whether page sign-in is active for `/v1/info`.
    pub fn sign_in_active(&self) -> bool {
        matches!(self, Self::Authenticated | Self::User(_) | Self::PrivateApi { front_sign_in: true })
    }

    /// Returns `None` when the caller may see all groups, or `Some(group_ids)` when scoped to specific groups.
    pub fn visible_groups(&self) -> Option<BTreeSet<String>> {
        if self.is_super_admin() {
            return None;
        }
        match self {
            Self::User(u) => Some(u.memberships.iter().map(|m| m.group_id.clone()).collect()),
            _ => None,
        }
    }

    /// Groups where the caller has `GroupAdmin` rights (`None` = all groups for `SuperAdmin`).
    pub fn managed_groups(&self) -> Option<BTreeSet<String>> {
        if self.is_super_admin() {
            return None;
        }
        match self {
            Self::User(u) => Some(u.memberships.iter().filter(|m| m.role == GroupRole::GroupAdmin).map(|m| m.group_id.clone()).collect()),
            _ => None,
        }
    }

    /// Groups where the caller has `GroupAdmin` or `Integrations` rights (`None` = all groups for `SuperAdmin`).
    pub fn integration_groups(&self) -> Option<BTreeSet<String>> {
        if self.is_super_admin() {
            return None;
        }
        match self {
            Self::User(u) => {
                Some(u.memberships.iter().filter(|m| matches!(m.role, GroupRole::GroupAdmin | GroupRole::Integrations)).map(|m| m.group_id.clone()).collect())
            }
            _ => None,
        }
    }

    pub fn can_admin_group(&self, group_id: &str) -> bool {
        self.managed_groups().is_none_or(|groups| groups.contains(group_id))
    }

    pub fn can_manage_any_group(&self) -> bool {
        self.managed_groups().is_none_or(|groups| !groups.is_empty())
    }

    pub fn can_manage_integrations_in(&self, group_id: &str) -> bool {
        self.integration_groups().is_none_or(|groups| groups.contains(group_id))
    }

    pub fn can_manage_any_integrations(&self) -> bool {
        self.integration_groups().is_none_or(|groups| !groups.is_empty())
    }

    /// Anti-escalation check: a `GroupAdmin` may reset/disable/delete `target` ONLY if
    /// `!target.is_super_admin` and EVERY group `target` belongs to is managed by this `GroupAdmin`.
    pub fn can_modify_user(&self, target: &UserRecord, target_memberships: &[MembershipRecord]) -> bool {
        if self.is_super_admin() {
            return true;
        }
        if target.is_super_admin {
            return false;
        }
        let Some(managed) = self.managed_groups() else {
            return true;
        };
        !managed.is_empty() && !target_memberships.is_empty() && target_memberships.iter().all(|m| managed.contains(&m.group_id))
    }

    /// Returns the caller's user record ID when authenticated as a household user.
    pub fn user_id(&self) -> Option<&str> {
        match self {
            Self::User(u) => Some(&u.user_id),
            _ => None,
        }
    }
}

/// Shared authentication service wired into the front door and `/auth/*` routes.
#[derive(Clone)]
pub struct AuthService {
    pub(crate) passkeys: Arc<passkeys::Service>,
    pub(crate) http_speakers: bool,
    pub db: Arc<Db>,
    pub runtime_env: RuntimeEnv,
    pub trusted_proxies: Vec<Prefix>,
    pub proxy_provider: ProxyHeaderProvider,
    pub oidc_provider: OidcProvider,
    pub bootstrap_token: Arc<Mutex<Option<String>>>,
    pub failed_attempts: RateLimiter,
    pub auth_failures: Arc<AtomicU64>,
    pub auth_lockouts: Arc<AtomicU64>,
}

impl AuthService {
    pub fn new(
        db: Arc<Db>,
        runtime_env: RuntimeEnv,
        trusted_proxies: Vec<Prefix>,
        proxy_user_header: Option<String>,
        proxy_groups_header: Option<String>,
    ) -> Self {
        let token =
            if runtime_env == RuntimeEnv::Production && db.user_count().unwrap_or(1) == 0 { session::generate_token().ok().map(|(raw, _)| raw) } else { None };
        Self {
            passkeys: Arc::default(),
            http_speakers: false,
            db,
            runtime_env,
            trusted_proxies,
            proxy_provider: ProxyHeaderProvider { user_header: proxy_user_header, groups_header: proxy_groups_header },
            oidc_provider: OidcProvider::default(),
            bootstrap_token: Arc::new(Mutex::new(token)),
            failed_attempts: RateLimiter::new(20, Duration::from_secs(60)),
            auth_failures: Arc::new(AtomicU64::new(0)),
            auth_lockouts: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Whether first-run `/setup` requires the CLI bootstrap token (`OPRY_ENV=production` only).
    /// Under `OPRY_ENV=home` or `development`, `/setup` is open directly from a phone on the home LAN.
    pub fn setup_token_required(&self) -> bool {
        self.runtime_env == RuntimeEnv::Production
    }

    /// Returns the active one-time `/setup` token when zero users exist in `production` mode.
    pub fn bootstrap_token(&self) -> Option<String> {
        if !self.setup_token_required() || self.db.user_count().unwrap_or(1) > 0 {
            return None;
        }
        lock(&self.bootstrap_token).clone()
    }

    /// Verifies and consumes the one-time `/setup` token in constant time.
    pub fn consume_bootstrap_token(&self, candidate: &str) -> bool {
        let mut guard = lock(&self.bootstrap_token);
        let Some(expected) = guard.as_deref() else {
            return false;
        };
        let matched = expected.len() == candidate.len() && bool::from(expected.as_bytes().ct_eq(candidate.as_bytes()));
        if matched {
            *guard = None;
        }
        matched
    }

    /// Whether first-run `/setup` is required (zero users in `opry.db`).
    pub fn setup_required(&self) -> bool {
        self.db.user_count().unwrap_or(0) == 0
    }

    /// Resolves a `Principal::User` from a session cookie or trusted reverse-proxy header.
    pub fn resolve_request(&self, headers: &HeaderMap, peer: IpAddr) -> Option<Principal> {
        let now = Stamp::now();
        if let Some(raw_token) = session::extract_cookie(headers) {
            let token_hash = session::hash_token(&raw_token);
            if let Ok(Some(sess)) = self.db.session_by_hash(&token_hash, now)
                && let Ok(Some(user)) = self.db.user_by_id(&sess.user_id)
                && !user.disabled
            {
                let memberships = self.db.memberships_for_user(&user.id).unwrap_or_default();
                if now.0 - sess.last_seen.0 >= 300 {
                    let _ = self.db.touch_session(&token_hash, now, Stamp(now.0 + session::SESSION_TTL_SECS));
                }
                return Some(Principal::User(UserPrincipal {
                    user_id: user.id,
                    username: user.username,
                    display_name: user.display_name,
                    is_super_admin: user.is_super_admin,
                    credential_kind: user.credential_kind,
                    memberships,
                    session_hash: Some(token_hash),
                }));
            }
        }
        if self.proxy_provider.enabled()
            && let Some(user) = self.proxy_provider.resolve(&self.db, headers, (peer, &self.trusted_proxies), now)
            && self.db.mfa_factors_for_user(&user.id).is_ok_and(|f| f.is_empty())
        {
            let memberships = self.db.memberships_for_user(&user.id).unwrap_or_default();
            return Some(Principal::User(UserPrincipal {
                user_id: user.id,
                username: user.username,
                display_name: user.display_name,
                is_super_admin: user.is_super_admin,
                credential_kind: user.credential_kind,
                memberships,
                session_hash: None,
            }));
        }
        None
    }

    /// Issues a new session in `opry.db` and returns `(raw_cookie_token, session_hash)`.
    pub fn create_session(&self, user_id: &str, label: &str) -> Result<(String, String), String> {
        self.checked_session(user_id, label, None)
    }

    fn checked_session(&self, user_id: &str, label: &str, proof: Option<(&crate::store::db::MfaFactorRecord, &str, &str)>) -> Result<(String, String), String> {
        let (token, hash) = session::generate_token()?;
        let now = Stamp::now();
        let clean_label: String = label.chars().filter(|c| !c.is_control()).take(64).collect();
        let record = SessionRecord {
            token_hash: hash.clone(),
            user_id: user_id.to_owned(),
            label: clean_label,
            created_at: now,
            last_seen: now,
            expires_at: Stamp(now.0 + session::SESSION_TTL_SECS),
        };
        self.db.checked_session(&record, proof).map_err(|_| "Could not start the session.".to_owned())?;
        Ok((token, hash))
    }

    pub fn note_failure(&self) {
        self.auth_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn note_lockout(&self) {
        self.auth_lockouts.fetch_add(1, Ordering::Relaxed);
    }
}
