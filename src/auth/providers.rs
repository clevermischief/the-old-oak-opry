//! Pluggable identity provider seam:
//! - `LocalProvider`: username + `None`/`Pin`/`Password` against `opry.db` with Argon2id + lockout.
//! - `ProxyHeaderProvider`: opt-in trusted reverse-proxy headers (Authelia/Caddy) strictly gated on `OPRY_TRUSTED_PROXIES`.
//! - `OidcProvider`: typed configuration stub for future Keycloak/Authelia OIDC integration.

use std::collections::BTreeSet;
use std::net::IpAddr;

use axum::http::HeaderMap;

use super::password::{checked_username, random_id, verify_secret};
use super::session::{locked_remaining, lockout_seconds};
use crate::config::RuntimeEnv;
use crate::homenet::Prefix;
use crate::stamp::Stamp;
use crate::store::db::{CredentialKind, DEFAULT_GROUP_ID, Db, GroupRole, UserRecord};

/// Outcome of a local authentication attempt.
#[derive(Debug)]
pub enum LocalAuthOutcome {
    Authenticated(UserRecord),
    /// User has enrolled MFA factors (TOTP/WebAuthn stub) requiring a second step.
    MfaRequired {
        user_id: String,
        methods: Vec<String>,
    },
    /// Invalid username, disabled account, or wrong credential (uniform error message).
    Invalid,
    /// Account temporarily locked after repeated failed attempts.
    Locked {
        retry_after_secs: i64,
    },
}

/// Pluggable provider abstraction for future OIDC / external identity backends.
pub trait IdentityProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn enabled(&self) -> bool;
}

/// Local SQLite-backed username + No-password / PIN / Password provider.
pub struct LocalProvider;

impl IdentityProvider for LocalProvider {
    fn id(&self) -> &'static str {
        "local"
    }

    fn enabled(&self) -> bool {
        true
    }
}

impl LocalProvider {
    /// Verifies a local login attempt, updating per-account lockout counters on failure.
    pub fn authenticate(db: &Db, username: &str, secret: Option<&str>, env: RuntimeEnv, now: Stamp) -> LocalAuthOutcome {
        let Ok(clean) = checked_username(username) else {
            return LocalAuthOutcome::Invalid;
        };
        let Ok(Some(user)) = db.user_by_username(&clean) else {
            return LocalAuthOutcome::Invalid;
        };
        if user.disabled {
            return LocalAuthOutcome::Invalid;
        }
        if let Some(rem) = locked_remaining(user.locked_until, now) {
            return LocalAuthOutcome::Locked { retry_after_secs: rem };
        }
        let ok = match user.credential_kind {
            CredentialKind::None => env != RuntimeEnv::Production && !user.is_super_admin && all_library(db, &user.id),
            CredentialKind::Pin | CredentialKind::Password => {
                let candidate = secret.unwrap_or_default();
                user.credential_hash.as_deref().is_some_and(|hash| verify_secret(candidate, hash))
            }
            CredentialKind::External => false,
        };
        if !ok {
            let attempts = user.failed_attempts.saturating_add(1);
            let locked_until = lockout_seconds(attempts).map(|secs| Stamp(now.0 + secs));
            let _ = db.record_auth_failure(&user.id, attempts, locked_until, now);
            if let Some(secs) = locked_until.map(|s| s.0 - now.0) {
                tracing::warn!(user_id = %user.id, "account temporarily locked after repeated failed sign-ins");
                return LocalAuthOutcome::Locked { retry_after_secs: secs };
            }
            return LocalAuthOutcome::Invalid;
        }
        if user.failed_attempts > 0 || user.locked_until.is_some() {
            let _ = db.clear_auth_failures(&user.id, now);
        }
        let Ok(mfa) = db.mfa_factors_for_user(&user.id) else { return LocalAuthOutcome::Invalid };
        if !mfa.is_empty() {
            let methods = mfa.into_iter().map(|f| f.kind.as_str().to_owned()).collect::<BTreeSet<_>>().into_iter().collect();
            return LocalAuthOutcome::MfaRequired { user_id: user.id, methods };
        }
        LocalAuthOutcome::Authenticated(user)
    }
}

fn all_library(db: &Db, user_id: &str) -> bool {
    let Ok(memberships) = db.memberships_for_user(user_id) else {
        return false;
    };
    !memberships.is_empty() && memberships.iter().all(|m| m.role == GroupRole::Library)
}

/// Trusted reverse-proxy header provider (e.g. Authelia `Remote-User` / `Remote-Groups`).
/// Strictly ignored unless the direct TCP peer address is in `OPRY_TRUSTED_PROXIES`.
#[derive(Clone, Debug)]
pub struct ProxyHeaderProvider {
    pub user_header: Option<String>,
    pub groups_header: Option<String>,
}

impl IdentityProvider for ProxyHeaderProvider {
    fn id(&self) -> &'static str {
        "proxy_header"
    }

    fn enabled(&self) -> bool {
        self.user_header.is_some()
    }
}

impl ProxyHeaderProvider {
    /// Resolves a user from trusted reverse-proxy headers, returning `None` if unconfigured or untrusted.
    pub fn resolve(&self, db: &Db, headers: &HeaderMap, (peer, trusted_proxies): (IpAddr, &[Prefix]), now: Stamp) -> Option<UserRecord> {
        let user_header = self.user_header.as_deref()?;
        if !trusted_proxies.iter().any(|p| p.contains(peer.to_canonical())) {
            return None;
        }
        let raw_user = headers.get(user_header).and_then(|v| v.to_str().ok())?;
        let username = checked_username(raw_user).ok()?;
        let user = match db.user_by_username(&username).ok()? {
            Some(existing) if !existing.disabled => existing,
            Some(_) => return None,
            None => provision_external_user(db, &username, now)?,
        };
        if let Some(groups_header) = self.groups_header.as_deref()
            && let Some(raw_groups) = headers.get(groups_header).and_then(|v| v.to_str().ok())
        {
            sync_external_groups(db, &user.id, raw_groups);
        }
        Some(user)
    }
}

fn provision_external_user(db: &Db, username: &str, now: Stamp) -> Option<UserRecord> {
    let id = random_id("u").ok()?;
    let user = UserRecord {
        id: id.clone(),
        username: username.to_owned(),
        display_name: username.to_owned(),
        email: None,
        email_verified: false,
        is_super_admin: false,
        credential_kind: CredentialKind::External,
        credential_hash: None,
        external_provider: Some("proxy_header".to_owned()),
        external_subject: Some(username.to_owned()),
        disabled: false,
        failed_attempts: 0,
        locked_until: None,
        created_at: now,
        updated_at: now,
    };
    db.create_account(&user, &[(DEFAULT_GROUP_ID.to_owned(), GroupRole::Library)]).ok()?;
    Some(user)
}

fn sync_external_groups(db: &Db, user_id: &str, raw_groups: &str) {
    let external: BTreeSet<String> = raw_groups.split([',', ';']).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
    if external.is_empty() {
        return;
    }
    let Ok(groups) = db.list_groups() else { return };
    for group in groups {
        let matched = group.external_names.iter().any(|name| external.contains(&name.to_ascii_lowercase()));
        if matched {
            let existing = db.memberships_for_user(user_id).unwrap_or_default();
            if !existing.iter().any(|m| m.group_id == group.id) {
                let _ = db.set_membership(user_id, &group.id, GroupRole::Library);
            }
        }
    }
}

/// Typed stub for future OIDC / Keycloak / Authelia login.
#[derive(Clone, Debug, Default)]
pub struct OidcProvider {
    pub issuer: Option<String>,
}

impl IdentityProvider for OidcProvider {
    fn id(&self) -> &'static str {
        "oidc"
    }

    fn enabled(&self) -> bool {
        self.issuer.is_some()
    }
}
