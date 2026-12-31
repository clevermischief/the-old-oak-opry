//! The trunk's settings, read from the environment.

use std::collections::BTreeSet;
use std::path::PathBuf;

use tracing::Level;

use crate::browser::{DEFAULT_LANES, DEFAULT_POOL, MOST_LANES, PoolConfig, valid_pool_name};
use crate::homenet::{self, Policy};
use crate::trunk::MOST_ACTIVITY_DAYS;

/// Defaults keep every door on this machine only.
pub const DEFAULT_DATA_DIR: &str = "data";
pub const DEFAULT_FRONT_ADDR: &str = "127.0.0.1:7460";
pub const DEFAULT_API_ADDR: &str = "127.0.0.1:7461";
pub const DEFAULT_ROOTS_ADDR: &str = "127.0.0.1:7462";
/// How long a finished visit is kept for the Activity page, unless the household says otherwise.
pub const DEFAULT_ACTIVITY_DAYS: u32 = 30;
/// Default interval (in minutes) between automatic background syncs of direct personal servers.
pub const DEFAULT_DIRECT_SYNC_MINUTES: u32 = 15;
/// Maximum allowed interval (in minutes) for automatic direct server syncs (24 hours).
pub const MAX_DIRECT_SYNC_MINUTES: u32 = 1440;

/// How the front-door parent boundary authenticates callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    /// Local household mode without per-phone sign-in (for private LAN testing only).
    LocalOwner,
    /// Full boundary authentication required on every parent route.
    Required,
}

/// Deployment environment mode used by fail-closed startup guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeEnv {
    Development,
    Production,
}

/// The plaintext compatibility mode is selected only when no TLS settings are present.
#[derive(Clone, Debug)]
pub enum Transport {
    Legacy,
    Tls { cert: PathBuf, key: PathBuf, proxy: bool },
}

/// How one trunk is set up.
#[derive(Clone, Debug)]
pub struct Config {
    pub data_dir: PathBuf,
    /// The front door: stream addresses and Opry's pages. The one port a proxy needs.
    pub front_addr: String,
    pub transport: Transport,
    pub stream_addr: Option<String>,
    /// The private door; never passed by the proxy.
    pub api_addr: String,
    /// The add-on port; local only.
    pub roots_addr: String,
    /// Socket mounted only in the trunk and its default browser container.
    pub browser_socket: Option<String>,
    /// How many recordings the default browser may play at once, each in its own tab.
    pub browser_streams: usize,
    /// Configured browser pools (`OPRY_BROWSER_SOCKETS`, or single `default` pool from `OPRY_BROWSER_SOCKET`).
    pub browser_pools: Vec<PoolConfig>,
    /// The HTTPS name speakers use, without a trailing slash. Empty when unset.
    pub public_url: String,
    /// Trusted origin for passkeys when speakers use a separate listener.
    pub phone_origin: Option<String>,
    pub ffmpeg: String,
    pub home: Policy,
    pub log_level: Level,
    /// Days of finished visits kept for the Activity page, until a parent chooses on the Settings page.
    /// Zero keeps no history at all.
    pub activity_days: u32,
    /// Boundary authentication mode for parent routes (`OPRY_AUTH_MODE`).
    pub auth_mode: AuthMode,
    /// Deployment environment (`OPRY_ENV`).
    pub runtime_env: RuntimeEnv,
    /// Explicit opt-in allowing `local-owner` mode on non-loopback LAN bind addresses (`OPRY_ALLOW_LAN_NO_AUTH`).
    pub allow_lan_no_auth: bool,
    /// Whether Admin 24h/7d/30d system usage metrics are sampled (`OPRY_METRICS_ENABLED`, default true).
    pub metrics_enabled: bool,
    /// The home network's own name servers, asked what a listener's address is called (`OPRY_HOME_DNS`).
    /// Empty asks those this machine lists that are themselves on the home network.
    pub home_dns: Vec<std::net::IpAddr>,
    /// Interval in minutes for periodic background syncs of direct personal servers (`OPRY_DIRECT_SYNC_MINUTES`, 0 = off).
    pub direct_sync_minutes: u32,
    /// Optional trusted reverse-proxy identity header (`OPRY_AUTH_PROXY_USER_HEADER`), ignored unless peer is in `OPRY_TRUSTED_PROXIES`.
    pub auth_proxy_user_header: Option<String>,
    /// Optional trusted reverse-proxy groups header (`OPRY_AUTH_PROXY_GROUPS_HEADER`).
    pub auth_proxy_groups_header: Option<String>,
}

/// Reads the `OPRY_` settings. Anything unset keeps its default.
pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Result<Config, String> {
    if !cfg!(feature = "webrtc") && (env("OPRY_WEBRTC_UDP").is_some() || env("OPRY_WEBRTC_HTTP_PROXY").is_some()) {
        return Err("WebRTC settings require an Opry build with the webrtc feature.".into());
    }
    let get = |name: &str| env(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let mut config = Config {
        data_dir: PathBuf::from(get("OPRY_DATA_DIR").unwrap_or_else(|| DEFAULT_DATA_DIR.to_owned())),
        front_addr: get("OPRY_FRONT_ADDR").unwrap_or_else(|| DEFAULT_FRONT_ADDR.to_owned()),
        transport: Transport::Legacy,
        stream_addr: get("OPRY_STREAM_ADDR"),
        api_addr: get("OPRY_API_ADDR").unwrap_or_else(|| DEFAULT_API_ADDR.to_owned()),
        roots_addr: get("OPRY_ROOTS_ADDR").unwrap_or_else(|| DEFAULT_ROOTS_ADDR.to_owned()),
        browser_socket: get("OPRY_BROWSER_SOCKET"),
        browser_streams: DEFAULT_LANES,
        browser_pools: Vec::new(),
        public_url: String::new(),
        phone_origin: get("OPRY_PHONE_ORIGIN").map(|s| phone_origin(&s)).transpose()?,
        ffmpeg: get("OPRY_FFMPEG").unwrap_or_else(|| "ffmpeg".to_owned()),
        home: Policy { trusted: Vec::new(), home: homenet::default_home() },
        log_level: Level::INFO,
        activity_days: DEFAULT_ACTIVITY_DAYS,
        auth_mode: AuthMode::LocalOwner,
        runtime_env: RuntimeEnv::Development,
        allow_lan_no_auth: false,
        metrics_enabled: true,
        home_dns: Vec::new(),
        direct_sync_minutes: DEFAULT_DIRECT_SYNC_MINUTES,
        auth_proxy_user_header: get("OPRY_AUTH_PROXY_USER_HEADER"),
        auth_proxy_groups_header: get("OPRY_AUTH_PROXY_GROUPS_HEADER"),
    };
    apply_runtime_options(&get, &mut config)?;
    apply_browser_pools(&get, &mut config)?;
    if let Some(raw) = get("OPRY_HOME_DNS") {
        config.home_dns = crate::hostnames::home_servers(&raw)?;
    }
    validate_auth_guard(&config)?;
    configure_transport(env, &mut config)?;
    Ok(config)
}

fn configure_transport(env: &dyn Fn(&str) -> Option<String>, cfg: &mut Config) -> Result<(), String> {
    let Some(mode) = env("OPRY_TRANSPORT") else {
        if ["OPRY_TLS_CERT", "OPRY_TLS_KEY", "OPRY_STREAM_ADDR"].iter().any(|name| env(name).is_some()) {
            return Err("Set OPRY_TRANSPORT=https or proxy with TLS settings".into());
        }
        return Ok(());
    };
    let proxy = match mode.trim() {
        "https" => false,
        "proxy" => true,
        _ => return Err("OPRY_TRANSPORT must be https or proxy".into()),
    };
    let has_trusted_peers = !cfg.home.trusted.is_empty();
    if proxy != has_trusted_peers {
        return Err("Only proxy mode requires OPRY_TRUSTED_PROXIES. Leave it unset for direct HTTPS or passthrough.".into());
    }
    if cfg.home.trusted.iter().any(|peer| !peer.is_host()) {
        return Err("In proxy mode list individual proxy addresses in OPRY_TRUSTED_PROXIES.".into());
    }
    if !proxy && (cfg.auth_proxy_user_header.is_some() || cfg.auth_proxy_groups_header.is_some()) {
        return Err("Proxy identity headers require proxy mode".into());
    }
    let file = |name| env(name).filter(|s| !s.trim().is_empty()).map(PathBuf::from).ok_or_else(|| format!("{name} is required for TLS"));
    cfg.transport = Transport::Tls { cert: file("OPRY_TLS_CERT")?, key: file("OPRY_TLS_KEY")?, proxy };
    Ok(())
}

fn apply_runtime_options(get: &dyn Fn(&str) -> Option<String>, config: &mut Config) -> Result<(), String> {
    if let Some(raw) = get("OPRY_BROWSER_STREAMS") {
        let wrong = || format!("OPRY_BROWSER_STREAMS is how many recordings the browser plays at once, from 1 to {MOST_LANES}");
        config.browser_streams = raw.parse().ok().filter(|streams| (1..=MOST_LANES).contains(streams)).ok_or_else(wrong)?;
    }
    if let Some(raw) = get("OPRY_PUBLIC_URL") {
        config.public_url = public_url(&raw)?;
    }
    if let Some(raw) = get("OPRY_TRUSTED_PROXIES") {
        config.home.trusted = homenet::parse_prefixes(&raw).map_err(|e| format!("OPRY_TRUSTED_PROXIES: {e}"))?;
    }
    if let Some(raw) = get("OPRY_HOME_NETWORKS") {
        config.home.home = homenet::parse_prefixes(&raw).map_err(|e| format!("OPRY_HOME_NETWORKS: {e}"))?;
    }
    if let Some(raw) = get("OPRY_LOG_LEVEL") {
        config.log_level = raw.parse().map_err(|_| "OPRY_LOG_LEVEL is debug, info, warn or error".to_owned())?;
    }
    if let Some(raw) = get("OPRY_ACTIVITY_DAYS") {
        let wrong = || format!("OPRY_ACTIVITY_DAYS is a number of days from 0 to {MOST_ACTIVITY_DAYS}; 0 keeps no history");
        config.activity_days = raw.parse().ok().filter(|days| *days <= MOST_ACTIVITY_DAYS).ok_or_else(wrong)?;
    }
    apply_auth_and_metric_flags(get, config)
}

fn apply_auth_and_metric_flags(get: &dyn Fn(&str) -> Option<String>, config: &mut Config) -> Result<(), String> {
    if let Some(raw) = get("OPRY_AUTH_MODE") {
        config.auth_mode = match raw.to_ascii_lowercase().as_str() {
            "local-owner" => AuthMode::LocalOwner,
            "required" => AuthMode::Required,
            _ => return Err("OPRY_AUTH_MODE must be 'local-owner' or 'required'".to_owned()),
        };
    }
    if let Some(raw) = get("OPRY_ENV") {
        config.runtime_env = match raw.to_ascii_lowercase().as_str() {
            "development" | "dev" | "home" => RuntimeEnv::Development,
            "production" | "prod" => RuntimeEnv::Production,
            _ => return Err("OPRY_ENV must be 'development', 'home' or 'production'".to_owned()),
        };
    }
    if let Some(raw) = get("OPRY_ALLOW_LAN_NO_AUTH") {
        config.allow_lan_no_auth = parse_bool("OPRY_ALLOW_LAN_NO_AUTH", &raw)?;
    }
    if let Some(raw) = get("OPRY_METRICS_ENABLED") {
        config.metrics_enabled = parse_bool("OPRY_METRICS_ENABLED", &raw)?;
    }
    if let Some(raw) = get("OPRY_DIRECT_SYNC_MINUTES") {
        let wrong = || format!("OPRY_DIRECT_SYNC_MINUTES is a number of minutes from 0 to {MAX_DIRECT_SYNC_MINUTES}; 0 disables auto-sync");
        config.direct_sync_minutes = raw.parse().ok().filter(|mins| *mins <= MAX_DIRECT_SYNC_MINUTES).ok_or_else(wrong)?;
    }
    Ok(())
}

fn apply_browser_pools(get: &dyn Fn(&str) -> Option<String>, config: &mut Config) -> Result<(), String> {
    if let Some(raw) = get("OPRY_BROWSER_SOCKETS") {
        let pools = parse_browser_pools(&raw, config.browser_streams)?;
        if let Some(default_pool) = pools.iter().find(|p| p.id == DEFAULT_POOL) {
            config.browser_socket = Some(default_pool.socket.clone());
            config.browser_streams = default_pool.lanes;
        }
        config.browser_pools = pools;
    } else if let Some(socket) = &config.browser_socket {
        config.browser_pools = vec![PoolConfig { id: DEFAULT_POOL.to_owned(), socket: socket.clone(), lanes: config.browser_streams }];
    }
    Ok(())
}

/// Parses `name=/path/to.sock[:lanes],...` into validated browser pool configs.
pub fn parse_browser_pools(raw: &str, default_lanes: usize) -> Result<Vec<PoolConfig>, String> {
    let mut seen = BTreeSet::new();
    let mut pools = Vec::new();
    for entry in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, target) = entry.split_once('=').ok_or_else(|| format!("OPRY_BROWSER_SOCKETS entry {entry:?} must be name=/path[:lanes]"))?;
        let name = name.trim().to_ascii_lowercase();
        if !valid_pool_name(&name) {
            return Err(format!("OPRY_BROWSER_SOCKETS pool name {name:?} must be 'default' or [a-z][a-z0-9_]{{0,23}}"));
        }
        if !seen.insert(name.clone()) {
            return Err(format!("OPRY_BROWSER_SOCKETS lists pool {name:?} more than once"));
        }
        let (socket, lanes) = split_socket_and_lanes(target.trim(), default_lanes)?;
        if socket.is_empty() {
            return Err(format!("OPRY_BROWSER_SOCKETS pool {name:?} needs a socket path"));
        }
        pools.push(PoolConfig { id: name, socket, lanes });
    }
    if pools.is_empty() {
        return Err("OPRY_BROWSER_SOCKETS must list at least one pool".to_owned());
    }
    Ok(pools)
}

fn split_socket_and_lanes(target: &str, default_lanes: usize) -> Result<(String, usize), String> {
    if let Some((path, suffix)) = target.rsplit_once(':')
        && !path.is_empty()
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        let lanes = suffix
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=MOST_LANES).contains(n))
            .ok_or_else(|| format!("OPRY_BROWSER_SOCKETS lanes must be between 1 and {MOST_LANES}"))?;
        return Ok((path.trim().to_owned(), lanes));
    }
    Ok((target.to_owned(), default_lanes))
}

fn parse_bool(name: &str, raw: &str) -> Result<bool, String> {
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Ok(true),
        "0" | "false" | "no" => Ok(false),
        _ => Err(format!("{name} must be 1 or 0")),
    }
}

/// Fail-closed startup guard.
fn validate_auth_guard(config: &Config) -> Result<(), String> {
    if config.auth_mode != AuthMode::LocalOwner {
        return Ok(());
    }
    if config.runtime_env == RuntimeEnv::Production {
        return Err("OPRY_AUTH_MODE=local-owner refuses to start when OPRY_ENV=production; set OPRY_AUTH_MODE=required".to_owned());
    }
    if config.home.home.iter().any(|prefix| !prefix.is_private_home()) {
        return Err("OPRY_AUTH_MODE=local-owner refuses non-private OPRY_HOME_NETWORKS; restrict to home ranges or set OPRY_AUTH_MODE=required".to_owned());
    }
    if !homenet::is_loopback_bind(&config.front_addr) && !config.allow_lan_no_auth {
        return Err(
            "OPRY_AUTH_MODE=local-owner refuses non-loopback OPRY_FRONT_ADDR without OPRY_ALLOW_LAN_NO_AUTH=1 (or set OPRY_AUTH_MODE=required)".to_owned()
        );
    }
    Ok(())
}

fn phone_origin(raw: &str) -> Result<String, String> {
    public_url(raw).ok().filter(|value| value.starts_with("https://")).ok_or_else(|| "OPRY_PHONE_ORIGIN needs an HTTPS origin.".to_owned())
}

/// Checks that a public URL is a scheme and a name, with nothing after it.
fn public_url(raw: &str) -> Result<String, String> {
    let url = raw.trim_end_matches('/');
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    match host {
        Some(host) if !host.is_empty() && !host.contains(['/', '?', '#', ' ', '@']) => Ok(url.to_owned()),
        _ => Err("OPRY_PUBLIC_URL must look like https://name, with no path".to_owned()),
    }
}
