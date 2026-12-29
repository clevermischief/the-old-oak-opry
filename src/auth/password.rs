//! Credential validation, Argon2id password/PIN hashing, and role-credential policy checks.

use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};

use crate::config::RuntimeEnv;
use crate::store::db::{CredentialKind, GroupRole};

const MIN_USERNAME: usize = 2;
const MAX_USERNAME: usize = 32;
const MAX_DISPLAY_NAME: usize = 64;
const MIN_PIN: usize = 4;
const MAX_PIN: usize = 12;
const MIN_PASSWORD: usize = 8;
pub(crate) const MAX_PASSWORD: usize = 128;
const MAX_EMAIL: usize = 120;

/// Normalizes and validates a household username (`[a-z0-9][a-z0-9._-]{1,31}`).
pub fn checked_username(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() < MIN_USERNAME || trimmed.len() > MAX_USERNAME {
        return Err(format!("Username must be {MIN_USERNAME} to {MAX_USERNAME} characters."));
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() || !bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')) {
        return Err("Username may contain letters, numbers, dots, underscores, and dashes.".to_owned());
    }
    Ok(trimmed)
}

/// Validates a display name (1..=64 non-control characters).
pub fn checked_display_name(raw: &str, fallback: &str) -> Result<String, String> {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = if cleaned.is_empty() { fallback.to_owned() } else { cleaned };
    if name.chars().count() > MAX_DISPLAY_NAME || name.chars().any(char::is_control) {
        return Err(format!("Display name must be at most {MAX_DISPLAY_NAME} characters."));
    }
    Ok(name)
}

/// Validates an optional email stub (never logged).
pub fn checked_email(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    if raw.len() > MAX_EMAIL || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Enter a valid email address or leave it blank.".to_owned());
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return Err("Enter a valid email address or leave it blank.".to_owned());
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err("Enter a valid email address or leave it blank.".to_owned());
    }
    Ok(Some(raw.to_ascii_lowercase()))
}

/// Validates a numeric PIN (4..=12 ASCII digits).
pub fn checked_pin(pin: &str) -> Result<(), String> {
    if pin.len() < MIN_PIN || pin.len() > MAX_PIN || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("PIN must be {MIN_PIN} to {MAX_PIN} digits."));
    }
    Ok(())
}

/// Validates a password (8..=128 non-control characters).
pub fn checked_password(password: &str) -> Result<(), String> {
    let len = password.chars().count();
    if !(MIN_PASSWORD..=MAX_PASSWORD).contains(&len) || password.chars().any(char::is_control) {
        return Err(format!("Password must be {MIN_PASSWORD} to {MAX_PASSWORD} characters."));
    }
    Ok(())
}

/// Enforces credential policy for an account's privileges and runtime environment.
pub fn check_credential_policy(kind: CredentialKind, is_super_admin: bool, max_role: GroupRole, env: RuntimeEnv) -> Result<(), String> {
    match kind {
        CredentialKind::None => {
            if env == RuntimeEnv::Production {
                return Err("Passwordless profiles are not allowed in production mode.".to_owned());
            }
            if is_super_admin || max_role != GroupRole::Library {
                return Err("Only Library-only accounts may sign in without a PIN or password.".to_owned());
            }
            Ok(())
        }
        CredentialKind::Pin => {
            if env == RuntimeEnv::Production && is_super_admin {
                return Err("Super admin accounts require a full password in production mode.".to_owned());
            }
            Ok(())
        }
        CredentialKind::Password | CredentialKind::External => Ok(()),
    }
}

/// Hashes a password or PIN using Argon2id with a fresh OS-random salt.
pub fn hash_secret(secret: &str) -> Result<String, String> {
    let hash = Argon2::default().hash_password(secret.as_bytes()).map_err(|_| "Could not secure the credential.".to_owned())?;
    Ok(hash.to_string())
}

/// Verifies a plaintext password or PIN against a stored Argon2id PHC string in constant time.
pub fn verify_secret(secret: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default().verify_password(secret.as_bytes(), &parsed).is_ok()
}

/// Generates a short opaque random identifier with `prefix` (e.g. `u_a1b2c3d4e5f6`).
pub fn random_id(prefix: &str) -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "Could not generate a random identifier.".to_owned())?;
    let mut out = String::with_capacity(prefix.len() + 17);
    out.push_str(prefix);
    out.push('_');
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_hash_round_trips_and_rejects_wrong_secret() {
        let h = hash_secret("correct-horse-battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_secret("correct-horse-battery", &h));
        assert!(!verify_secret("wrong-secret", &h));
    }

    #[test]
    fn credential_policy_restricts_none_and_production_super_admin_pin() {
        assert!(check_credential_policy(CredentialKind::None, false, GroupRole::Library, RuntimeEnv::Development).is_ok());
        assert!(check_credential_policy(CredentialKind::None, false, GroupRole::Library, RuntimeEnv::Production).is_err());
        assert!(check_credential_policy(CredentialKind::None, false, GroupRole::Integrations, RuntimeEnv::Development).is_err());
        assert!(check_credential_policy(CredentialKind::None, false, GroupRole::GroupAdmin, RuntimeEnv::Development).is_err());
        assert!(check_credential_policy(CredentialKind::None, true, GroupRole::Library, RuntimeEnv::Development).is_err());
        assert!(check_credential_policy(CredentialKind::Pin, true, GroupRole::GroupAdmin, RuntimeEnv::Development).is_ok());
        assert!(check_credential_policy(CredentialKind::Pin, true, GroupRole::GroupAdmin, RuntimeEnv::Production).is_err());
    }
}
