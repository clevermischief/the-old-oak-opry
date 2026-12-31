//! Decides whether a request came from inside the home.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// A network: an address and how many of its leading bits are fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefix {
    addr: IpAddr,
    len: u8,
}

impl Prefix {
    /// Reads `10.0.0.0/8`, `fd00::/8`, or a bare address, which means that one address.
    pub fn parse(item: &str) -> Result<Self, String> {
        let bad = || format!("{item:?} is not a network or an address");
        let (addr, len) = match item.split_once('/') {
            Some((addr, len)) => (addr, Some(len.parse::<u8>().map_err(|_| bad())?)),
            None => (item, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| bad())?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let len = len.unwrap_or(max);
        if len > max {
            return Err(bad());
        }
        Ok(Self { addr: mask(addr, len), len })
    }

    /// A terminating proxy can assert identities. Authorize individual hosts only.
    pub(crate) fn is_host(&self) -> bool {
        self.len == if self.addr.is_ipv4() { 32 } else { 128 }
    }

    /// Reports whether the network holds an address.
    pub fn contains(&self, addr: IpAddr) -> bool {
        let addr = addr.to_canonical();
        addr.is_ipv4() == self.addr.is_ipv4() && mask(addr, self.len) == self.addr
    }

    /// Reports whether every address inside this prefix lies within private, loopback or link-local home space.
    pub fn is_private_home(&self) -> bool {
        default_home().into_iter().any(|home| self.addr.is_ipv4() == home.addr.is_ipv4() && self.len >= home.len && home.contains(self.addr))
    }
}

impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.len)
    }
}

fn mask(addr: IpAddr, len: u8) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let keep = if len == 0 { 0 } else { u32::MAX << (32 - u32::from(len.min(32))) };
            IpAddr::V4((a.to_bits() & keep).into())
        }
        IpAddr::V6(a) => {
            let keep = if len == 0 { 0 } else { u128::MAX << (128 - u32::from(len.min(128))) };
            IpAddr::V6((a.to_bits() & keep).into())
        }
    }
}

/// Reads a comma-separated list of networks.
pub fn parse_prefixes(list: &str) -> Result<Vec<Prefix>, String> {
    list.split(',').map(str::trim).filter(|item| !item.is_empty()).map(Prefix::parse).collect()
}

/// Loopback plus the private and link-local ranges.
pub fn default_home() -> Vec<Prefix> {
    ["127.0.0.0/8", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "::1/128", "fc00::/7", "fe80::/10"]
        .into_iter()
        .filter_map(|p| Prefix::parse(p).ok())
        .collect()
}

/// Says which reverse proxies are believed and which addresses are home.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    /// Proxies whose `X-Forwarded-For` is believed.
    pub trusted: Vec<Prefix>,
    /// Addresses that count as the home network.
    pub home: Vec<Prefix>,
}

/// Who a request came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    /// The caller's address, when it could be worked out.
    pub addr: Option<IpAddr>,
    /// Whether that address is a home address.
    pub home: bool,
}

const UNKNOWN: Caller = Caller { addr: None, home: false };

impl Policy {
    /// The same home, with Opry's own machine always part of it: its command line and health
    /// checks use the private door whatever networks the household listed.
    #[must_use]
    pub fn with_loopback(&self) -> Self {
        let mut own = self.clone();
        own.home.extend(default_home().into_iter().filter(|p| p.addr.is_loopback()));
        own
    }

    /// Works out the caller from the connection's peer and the request's forwarding headers.
    ///
    /// A trusted proxy's `X-Forwarded-For` is believed. A forwarded request from anything else
    /// is refused outright: it passed through a proxy nobody vouched for, so its origin is
    /// unknown.
    pub fn caller(&self, peer: IpAddr, forwarded_for: &[&str], other_forwarding: bool) -> Caller {
        let peer = peer.to_canonical();
        let addr = if contains(&self.trusted, peer) {
            match self.forwarded_client(forwarded_for) {
                Some(addr) => addr,
                None => return UNKNOWN,
            }
        } else if !forwarded_for.is_empty() || other_forwarding {
            return UNKNOWN;
        } else {
            peer
        };
        Caller { addr: Some(addr), home: contains(&self.home, addr) }
    }

    /// Walks `X-Forwarded-For` from the right and returns the first address that is not one
    /// of the trusted proxies.
    fn forwarded_client(&self, values: &[&str]) -> Option<IpAddr> {
        let joined = values.join(",");
        for hop in joined.rsplit(',') {
            let addr = hop.trim().parse::<IpAddr>().ok()?.to_canonical();
            if !contains(&self.trusted, addr) {
                return Some(addr);
            }
        }
        None
    }
}

fn contains(list: &[Prefix], addr: IpAddr) -> bool {
    list.iter().any(|p| p.contains(addr))
}

/// Reports whether a `host:port` bind address targets loopback only (`127.0.0.0/8`, `::1`, or `localhost`).
pub fn is_loopback_bind(addr: &str) -> bool {
    let trimmed = addr.trim();
    let host = if let Some(rest) = trimmed.strip_prefix('[') { rest.split_once("]:").map(|(h, _)| h) } else { trimmed.rsplit_once(':').map(|(h, _)| h) };
    let Some(host) = host else { return false };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// Default internal Opry ports that outbound user-supplied URLs must never dial on loopback.
pub const OPRY_INTERNAL_PORTS: [u16; 3] = [7460, 7461, 7462];

fn runtime_ports() -> &'static Mutex<Vec<u16>> {
    static PORTS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    PORTS.get_or_init(|| Mutex::new(OPRY_INTERNAL_PORTS.to_vec()))
}

/// Records the active internal ports (private door and add-on port) so outbound SSRF checks
/// block custom runtime ports in addition to the defaults.
pub fn set_internal_ports(ports: &[u16]) {
    let mut list = crate::lock(runtime_ports());
    list.clear();
    list.extend_from_slice(&OPRY_INTERNAL_PORTS);
    for &port in ports {
        if port != 0 && !list.contains(&port) {
            list.push(port);
        }
    }
}

/// Returns the internal loopback ports currently blocked for outbound user-supplied URLs.
pub fn internal_ports() -> Vec<u16> {
    crate::lock(runtime_ports()).clone()
}

/// Guards an individual IP address against SSRF to metadata, unspecified, multicast or internal ports.
pub fn check_outbound_ip(ip: IpAddr, port: Option<u16>, blocked_loopback_ports: &[u16]) -> Result<(), &'static str> {
    let ip = ip.to_canonical();
    if ip.is_unspecified() || ip.is_multicast() || is_metadata_ip(ip) {
        return Err("that IP address is not allowed for an outbound connection");
    }
    if ip.is_loopback() && port.is_some_and(|p| blocked_loopback_ports.contains(&p)) {
        return Err("that loopback port is reserved for Opry's internal services");
    }
    Ok(())
}

/// Guards outbound parent-configured URLs against SSRF to metadata endpoints, unspecified/multicast IPs,
/// or Opry's own local private/add-on ports.
pub fn check_outbound_target(host: &str, port: Option<u16>, blocked_loopback_ports: &[u16]) -> Result<(), &'static str> {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if bare.is_empty() || matches!(bare.as_str(), "metadata.google.internal" | "metadata.goog" | "instance-data") {
        return Err("that address is not allowed for an outbound connection");
    }
    if bare == "localhost" && port.is_some_and(|p| blocked_loopback_ports.contains(&p)) {
        return Err("that loopback port is reserved for Opry's internal services");
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        check_outbound_ip(ip, port, blocked_loopback_ports)?;
    }
    Ok(())
}

/// Resolves non-IP hostnames before dialing, failing closed on DNS failure and returning validated targets.
pub async fn check_outbound_resolved(host: &str, port: Option<u16>, blocked_loopback_ports: &[u16]) -> Result<Vec<SocketAddr>, &'static str> {
    check_outbound_target(host, port, blocked_loopback_ports)?;
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    let resolved_port = port.unwrap_or(80);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, resolved_port)]);
    }
    let resolved = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((bare, resolved_port))).await;
    let Ok(Ok(addrs)) = resolved else {
        return Err("could not resolve that outbound address");
    };
    let mut validated = Vec::new();
    for addr in addrs {
        check_outbound_ip(addr.ip(), port.or(Some(addr.port())), blocked_loopback_ports)?;
        validated.push(addr);
    }
    if validated.is_empty() {
        return Err("could not resolve that outbound address");
    }
    Ok(validated)
}

fn is_metadata_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_broadcast() || matches!(v4.octets(), [169, 254, 169, 254] | [169, 254, 170, 2]),
        IpAddr::V6(v6) => v6.segments() == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254],
    }
}
