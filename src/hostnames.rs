//! What the home's own name server calls a listener's address, for the Activity page.
//!
//! Opry asks only a name server that is itself on the home network, and only about an address
//! on the home network. An answer is kept in memory for a few minutes and never written down.
//! A name server on Opry's own machine is not asked: it passes questions on to servers Opry
//! cannot see. A household whose machine lists only such a server names its own (`OPRY_HOME_DNS`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::time::timeout;

use crate::lock;

const RESOLVERS: &str = "/etc/resolv.conf";
const PATIENCE: Duration = Duration::from_millis(400);
const KEPT: Duration = Duration::from_secs(600);
const MOST_KEPT: usize = 256;
const PTR: u16 = 12;

type Remembered = HashMap<IpAddr, (Instant, Option<String>)>;

fn remembered() -> &'static Mutex<Remembered> {
    static KEPT_NAMES: OnceLock<Mutex<Remembered>> = OnceLock::new();
    KEPT_NAMES.get_or_init(Mutex::default)
}

/// The name servers the household named for this, if it named any.
static NAMED: OnceLock<Vec<SocketAddr>> = OnceLock::new();

/// Reads the household's own list (`OPRY_HOME_DNS`): up to three addresses on the home network.
pub fn home_servers(raw: &str) -> Result<Vec<IpAddr>, String> {
    let wrong = || "OPRY_HOME_DNS lists up to three name servers on the home network, as private addresses separated by commas".to_owned();
    let servers = raw.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| s.parse::<IpAddr>().map_err(|_| wrong())).collect::<Result<Vec<_>, _>>()?;
    if servers.is_empty() || servers.len() > 3 || !servers.iter().all(|ip| at_home(*ip)) {
        return Err(wrong());
    }
    Ok(servers)
}

/// Takes up the household's own name servers, once, as the bridge starts.
pub fn configure(servers: &[IpAddr]) {
    let _ = NAMED.set(servers.iter().map(|ip| SocketAddr::new(*ip, 53)).collect());
}

/// The name servers to ask: the household's own list, or else those this machine is set up
/// with that are themselves on the home network.
fn resolvers() -> &'static [SocketAddr] {
    if let Some(named) = NAMED.get().filter(|named| !named.is_empty()) {
        return named;
    }
    static FOUND: OnceLock<Vec<SocketAddr>> = OnceLock::new();
    FOUND.get_or_init(|| std::fs::read_to_string(RESOLVERS).map(|text| listed(&text)).unwrap_or_default())
}

fn listed(text: &str) -> Vec<SocketAddr> {
    let servers = text.lines().filter_map(|line| line.trim().strip_prefix("nameserver")).filter_map(|rest| rest.trim().parse::<IpAddr>().ok());
    servers.filter(|ip| at_home(*ip)).take(3).map(|ip| SocketAddr::new(ip, 53)).collect()
}

/// Whether an address is one a home network gives out, and never one on the internet.
fn at_home(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.segments()[0] & 0xfe00 == 0xfc00 || v6.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// The name a reverse lookup asks about: the address backwards, as the name servers file it.
fn filed_under(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            format!("{d}.{c}.{b}.{a}.in-addr.arpa")
        }
        IpAddr::V6(v6) => {
            let nibbles: Vec<String> = v6.octets().iter().rev().flat_map(|byte| [byte & 15, byte >> 4]).map(|nibble| format!("{nibble:x}")).collect();
            format!("{}.ip6.arpa", nibbles.join("."))
        }
    }
}

/// One question for a name server: what is this address called?
fn question(id: u16, ip: IpAddr) -> Vec<u8> {
    let mut packet = Vec::with_capacity(96);
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]); // answer wanted in full; one question
    for label in filed_under(ip).split('.') {
        packet.push(u8::try_from(label.len()).unwrap_or(0));
        packet.extend_from_slice(label.as_bytes());
    }
    packet.push(0);
    packet.extend_from_slice(&PTR.to_be_bytes());
    packet.extend_from_slice(&[0, 1]); // the internet class
    packet
}

/// Reads a name from a reply, following the short-hand a reply uses to avoid repeating itself.
fn name_at(reply: &[u8], mut at: usize) -> Option<String> {
    let mut labels: Vec<String> = Vec::new();
    for _ in 0..32 {
        let length = usize::from(*reply.get(at)?);
        if length == 0 {
            return Some(labels.join("."));
        }
        if length & 0xc0 == 0xc0 {
            at = (length & 0x3f) << 8 | usize::from(*reply.get(at + 1)?);
            continue;
        }
        let label = reply.get(at + 1..at + 1 + length)?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        at += 1 + length;
    }
    None
}

/// Steps over a name in a reply and returns where the next thing starts.
fn after_name(reply: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = usize::from(*reply.get(at)?);
        if length & 0xc0 == 0xc0 {
            return Some(at + 2);
        }
        if length == 0 {
            return Some(at + 1);
        }
        at += 1 + length;
    }
}

/// The name in a reply to our question, if the server gave one. A name is only ever letters,
/// digits, hyphens and dots, and the home's own ending is left on for the page to show.
fn answer(reply: &[u8], id: u16) -> Option<String> {
    let header = reply.get(..12)?;
    let (answered, failed) = (u16::from_be_bytes([header[6], header[7]]), header[3] & 15 != 0);
    if header[..2] != id.to_be_bytes() || header[2] & 0x80 == 0 || failed || answered == 0 {
        return None;
    }
    let mut at = after_name(reply, 12)? + 4; // past our own question
    for _ in 0..answered.min(8) {
        at = after_name(reply, at)?;
        let fixed = reply.get(at..at + 10)?;
        let (kind, length) = (u16::from_be_bytes([fixed[0], fixed[1]]), usize::from(u16::from_be_bytes([fixed[8], fixed[9]])));
        if kind == PTR {
            let name = name_at(reply, at + 10)?;
            let plain = !name.is_empty() && name.len() <= 253 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_');
            return plain.then_some(name);
        }
        at += 10 + length;
    }
    None
}

async fn ask(server: SocketAddr, ip: IpAddr) -> Option<String> {
    let local: SocketAddr = if server.is_ipv4() { (Ipv4Addr::UNSPECIFIED, 0).into() } else { (Ipv6Addr::UNSPECIFIED, 0).into() };
    let socket = UdpSocket::bind(local).await.ok()?;
    socket.connect(server).await.ok()?;
    let id = u16::try_from(getrandom::u32().ok()? & 0xffff).ok()?;
    socket.send(&question(id, ip)).await.ok()?;
    let mut reply = [0u8; 512];
    let length = timeout(PATIENCE, socket.recv(&mut reply)).await.ok()?.ok()?;
    answer(&reply[..length], id)
}

/// What the home's name server calls an address, or nothing: no name server at home, no name
/// on record, or no answer in time.
async fn name_of(ip: IpAddr) -> Option<String> {
    if !at_home(ip) {
        return None;
    }
    if let Some((when, name)) = lock(remembered()).get(&ip)
        && when.elapsed() < KEPT
    {
        return name.clone();
    }
    let mut found = None;
    for server in resolvers() {
        found = ask(*server, ip).await;
        if found.is_some() {
            break;
        }
    }
    let mut kept = lock(remembered());
    if kept.len() >= MOST_KEPT {
        kept.clear();
    }
    kept.insert(ip, (Instant::now(), found.clone()));
    found
}

/// The names of the addresses given, for those that have one. A dozen at most are asked about,
/// all at once, and the page is not kept waiting for a name server that does not answer.
pub async fn names(addresses: Vec<String>) -> HashMap<String, String> {
    let mut wanted: Vec<IpAddr> = addresses.iter().filter_map(|address| address.parse().ok()).collect();
    wanted.sort_unstable();
    wanted.dedup();
    let mut asking = tokio::task::JoinSet::new();
    for ip in wanted.into_iter().take(12) {
        asking.spawn(async move { (ip, name_of(ip).await) });
    }
    let mut out = HashMap::new();
    let gather = async {
        while let Some(done) = asking.join_next().await {
            if let Ok((ip, Some(name))) = done {
                out.insert(ip.to_string(), name);
            }
        }
    };
    let _ = timeout(Duration::from_millis(1500), gather).await;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_server_at_home_is_asked() {
        let found = listed("# made by the system\nnameserver 8.8.8.8\nnameserver 10.10.10.1\n nameserver 127.0.0.11 \nnameserver fd00::1\nsearch home.arpa\n");
        let wanted: Vec<SocketAddr> = ["10.10.10.1:53", "[fd00::1]:53"].iter().map(|s| s.parse().unwrap()).collect();
        assert_eq!(found, wanted, "a server on this machine passes questions on, so it is not asked");
        assert!(at_home("192.168.1.20".parse().unwrap()) && at_home("fe80::1".parse().unwrap()));
        assert!(!at_home("203.0.113.9".parse().unwrap()) && !at_home("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn a_household_names_only_name_servers_at_home() {
        let named: Vec<IpAddr> = ["192.168.1.1", "fd00::53"].iter().map(|s| s.parse().unwrap()).collect();
        assert_eq!(home_servers(" 192.168.1.1, fd00::53 "), Ok(named));
        for wrong in ["", " , ", "1.1.1.1", "192.168.1.1,8.8.8.8", "127.0.0.1", "router.home.arpa", "10.0.0.1,10.0.0.2,10.0.0.3,10.0.0.4"] {
            assert!(home_servers(wrong).is_err(), "{wrong:?} is not a list of name servers at home");
        }
    }

    #[test]
    fn an_address_is_asked_about_backwards() {
        assert_eq!(filed_under("10.10.10.66".parse().unwrap()), "66.10.10.10.in-addr.arpa");
        assert!(filed_under("fd00::12".parse().unwrap()).starts_with("2.1.0.0.") && filed_under("fd00::12".parse().unwrap()).ends_with(".0.0.d.f.ip6.arpa"));
        let asked = question(0x1234, "10.10.10.66".parse().unwrap());
        assert_eq!(&asked[..12], &[0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&asked[12..15], b"\x0266");
        assert_eq!(&asked[asked.len() - 4..], &[0, 12, 0, 1]);
    }

    /// A reply as a name server gives it: our question again, then one answer that points back at it.
    fn reply(id: u16, name: &[u8]) -> Vec<u8> {
        let asked = question(id, "10.10.10.66".parse().unwrap());
        let mut out = asked.clone();
        out[2] = 0x81;
        out[3] = 0x80;
        out[7] = 1;
        out.extend_from_slice(&[0xc0, 12, 0, 12, 0, 1, 0, 0, 0, 60]);
        out.extend_from_slice(&u16::try_from(name.len()).unwrap().to_be_bytes());
        out.extend_from_slice(name);
        out
    }

    #[test]
    fn a_reply_gives_the_name_and_a_wrong_or_odd_one_gives_nothing() {
        let named = reply(7, b"\x0dkitchen-radio\x04home\x04arpa\x00");
        assert_eq!(answer(&named, 7).as_deref(), Some("kitchen-radio.home.arpa"));
        assert_eq!(answer(&named, 8), None, "a reply to some other question");
        assert_eq!(answer(&named[..named.len() - 3], 7), None, "a reply cut short");
        assert_eq!(answer(&reply(7, b"\x05<b>hi\x00"), 7), None, "a name that is not a name");
        let mut refused = named.clone();
        refused[3] = 0x83;
        assert_eq!(answer(&refused, 7), None, "no such name");
        let mut looping = reply(7, b"\xc0\x00");
        let end = looping.len();
        looping[end - 1] = u8::try_from(end - 2).unwrap();
        assert_eq!(answer(&looping, 7), None, "a reply that points at itself");
    }
}
