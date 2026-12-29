//! Strongly typed database records for users, groups, sessions, MFA stubs, speakers, and metrics.

use serde::{Deserialize, Serialize};

use crate::stamp::Stamp;

/// Default household group created automatically on first database open.
pub const DEFAULT_GROUP_ID: &str = "default";
pub const DEFAULT_GROUP_NAME: &str = "Household";

/// Primary authentication credential kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// Username-only LAN sign-in (strictly `library`-only, refused in production).
    None,
    /// Numeric PIN hashed with Argon2id + progressive lockout.
    Pin,
    /// Password hashed with Argon2id.
    Password,
    /// External identity provider (trusted reverse-proxy header or OIDC).
    External,
}

impl CredentialKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pin => "pin",
            Self::Password => "password",
            Self::External => "external",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(Self::None),
            "pin" => Some(Self::Pin),
            "password" => Some(Self::Password),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

/// Per-group household role. Global `SuperAdmin` is tracked on `UserRecord.is_super_admin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupRole {
    Library,
    Integrations,
    GroupAdmin,
}

impl GroupRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::Integrations => "integrations",
            Self::GroupAdmin => "group_admin",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "library" => Some(Self::Library),
            "integrations" => Some(Self::Integrations),
            "group_admin" => Some(Self::GroupAdmin),
            _ => None,
        }
    }
}

/// Multi-factor authentication method stub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MfaKind {
    Totp,
    Webauthn,
}

impl MfaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Totp => "totp",
            Self::Webauthn => "webauthn",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "totp" => Some(Self::Totp),
            "webauthn" => Some(Self::Webauthn),
            _ => None,
        }
    }
}

/// One household account stored in `opry.db`. Never logged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRecord {
    pub id: String,
    pub username: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub email_verified: bool,
    pub is_super_admin: bool,
    pub credential_kind: CredentialKind,
    #[serde(skip_serializing)]
    pub credential_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_subject: Option<String>,
    pub disabled: bool,
    pub failed_attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_until: Option<Stamp>,
    pub created_at: Stamp,
    pub updated_at: Stamp,
}

/// One household group. Groups may overlap across users, browsers, and direct accounts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub id: String,
    pub name: String,
    /// External IdP group names mapped to this group for future OIDC / proxy-header sync.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_names: Vec<String>,
    pub created_at: Stamp,
}

/// Membership of one user in one group with a specific role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipRecord {
    pub user_id: String,
    pub group_id: String,
    pub role: GroupRole,
}

/// Stored browser session (keyed by SHA-256 hash of the opaque cookie token).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub user_id: String,
    pub label: String,
    pub created_at: Stamp,
    pub last_seen: Stamp,
    pub expires_at: Stamp,
}

/// Stored MFA factor stub (TOTP or WebAuthn/Passkey).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MfaFactorRecord {
    pub id: String,
    pub user_id: String,
    pub kind: MfaKind,
    pub label: String,
    #[serde(skip_serializing)]
    pub payload: String,
    pub created_at: Stamp,
}

/// One time-bucketed system usage rollup row (`metrics_1m`, `metrics_15m`, `metrics_1h`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricRow {
    pub ts: i64,
    pub active_streams: f64,
    pub active_listeners: f64,
    pub tx_bytes_per_sec: f64,
    pub browser_lanes_used: f64,
    pub ffmpeg_procs: f64,
    pub dropped_pcm_bytes: f64,
    pub rss_bytes: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub http_req_rate: f64,
    pub http_err_5xx: f64,
    pub http_p95_ms: f64,
    pub auth_failures: f64,
    pub auth_lockouts: f64,
}

/// Metric rollup resolution table selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricBucket {
    OneMinute,
    FifteenMinutes,
    OneHour,
}

impl MetricBucket {
    pub fn table_name(self) -> &'static str {
        match self {
            Self::OneMinute => "metrics_1m",
            Self::FifteenMinutes => "metrics_15m",
            Self::OneHour => "metrics_1h",
        }
    }

    pub fn width_secs(self) -> i64 {
        match self {
            Self::OneMinute => 60,
            Self::FifteenMinutes => 900,
            Self::OneHour => 3600,
        }
    }
}
