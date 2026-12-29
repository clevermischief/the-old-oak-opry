//! Session tokens, SHA-256 hashing, transport-aware cookies, and progressive lockout schedule.

use std::fmt::Write;
use std::net::IpAddr;

use axum::http::HeaderMap;
use axum::http::header::{COOKIE, HeaderValue};
use sha2::{Digest, Sha256};

use crate::homenet::Prefix;
use crate::stamp::Stamp;

/// Browser session cookie name.
pub const COOKIE_NAME: &str = "opry_session";
/// Sliding session lifetime (30 days).
pub const SESSION_TTL_SECS: i64 = 30 * 86_400;
/// Failed attempts before an account is temporarily locked out.
pub const MAX_FAILED_ATTEMPTS: u32 = 5;

/// Generates an opaque 256-bit random session token (64 hex chars) and its SHA-256 hash.
pub fn generate_token() -> Result<(String, String), String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Could not create a session token.".to_owned())?;
    let mut token = String::with_capacity(64);
    for b in bytes {
        let _ = write!(&mut token, "{b:02x}");
    }
    let hash = hash_token(&token);
    Ok((token, hash))
}

/// Computes the hex SHA-256 digest of a session token (only the hash is persisted in `opry.db`).
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Extracts the `opry_session` cookie value from HTTP request headers, if present.
pub fn extract_cookie(headers: &HeaderMap) -> Option<String> {
    for raw in headers.get_all(COOKIE).iter().filter_map(|v| v.to_str().ok()) {
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some(value) = trimmed.strip_prefix(&format!("{COOKIE_NAME}="))
                && !value.is_empty()
                && value.len() <= 128
                && value.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// Resolved once at the home boundary. Only a TLS listener or a configured proxy
/// can establish the phone's scheme.
#[derive(Clone, Copy)]
pub struct PhoneHttps(pub bool);

/// Legacy HTTP deployments can still have a trusted TLS terminator.
pub fn is_https(headers: &HeaderMap, peer: IpAddr, trusted_proxies: &[Prefix]) -> bool {
    let from_trusted = trusted_proxies.iter().any(|p| p.contains(peer.to_canonical()));
    if from_trusted && let Some(proto) = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) {
        return proto.split(',').next().is_some_and(|p| p.trim().eq_ignore_ascii_case("https"));
    }
    false
}

/// Builds the `Set-Cookie` header for a new session (adds `Secure` only on HTTPS).
pub fn set_cookie_header(token: &str, secure: bool) -> HeaderValue {
    let suffix = if secure { "; Secure" } else { "" };
    let value = format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_TTL_SECS}{suffix}");
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("opry_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"))
}

/// Builds the `Set-Cookie` header that clears the session cookie on logout.
pub fn clear_cookie_header(secure: bool) -> HeaderValue {
    let suffix = if secure { "; Secure" } else { "" };
    let value = format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{suffix}");
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("opry_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"))
}

/// Computes the progressive lockout duration in seconds for `attempts` failed attempts.
pub fn lockout_seconds(attempts: u32) -> Option<i64> {
    match attempts {
        0..4 => None,
        4 => None,
        5 => Some(60),
        6 => Some(120),
        7 => Some(300),
        _ => Some(900),
    }
}

/// Returns remaining lockout seconds if `locked_until` is still in the future.
pub fn locked_remaining(locked_until: Option<Stamp>, now: Stamp) -> Option<i64> {
    locked_until.map(|until| until.0 - now.0).filter(|rem| *rem > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_omits_secure_on_plain_http_and_sets_it_on_trusted_https() {
        let trusted = crate::homenet::parse_prefixes("10.0.0.1/32").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(is_https(&headers, "10.0.0.1".parse().unwrap(), &trusted));
        assert!(!is_https(&headers, "192.168.1.50".parse().unwrap(), &trusted));

        let plain = set_cookie_header("abcd", false).to_str().unwrap().to_owned();
        assert!(plain.contains("HttpOnly") && plain.contains("SameSite=Lax") && !plain.contains("Secure"));
        let secure = set_cookie_header("abcd", true).to_str().unwrap().to_owned();
        assert!(secure.contains("HttpOnly") && secure.contains("SameSite=Lax") && secure.contains("; Secure"));
    }

    #[test]
    fn lockout_progresses_from_fifth_attempt() {
        assert_eq!(lockout_seconds(4), None);
        assert_eq!(lockout_seconds(5), Some(60));
        assert_eq!(lockout_seconds(6), Some(120));
        assert_eq!(lockout_seconds(7), Some(300));
        assert_eq!(lockout_seconds(8), Some(900));
    }
}
