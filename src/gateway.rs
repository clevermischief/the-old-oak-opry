//! Browser web access. The browser has loopback only. A separate service accepts
//! a bounded CONNECT request over a per-pool Unix socket and pins a public peer.
//! TLS stays between the browser and the website. No headers or URLs are logged.
pub(crate) mod policy;
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream, UnixListener, UnixStream, lookup_host},
    sync::Semaphore,
    time::timeout,
};

const SOCKET: &str = "/run/opry-web/access.sock";
const HANDSHAKE: Duration = Duration::from_secs(10);
const LEASE: Duration = Duration::from_secs(6 * 3600);
const MAX_HEADER: usize = 8192;
const BUSY: &[u8] = b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";

fn denied() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => !matches!(
            v.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0 | 168, ..]
                | [192, 88, 99, _]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        // Only ordinary global unicast. Exclude transition and documentation ranges.
        IpAddr::V6(v) => {
            matches!(v.segments(), [0x2000..=0x3fff, ..]) && !matches!(v.segments(), [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..])
        }
    }
}

fn hostname(header: &[u8]) -> io::Result<&str> {
    let line = std::str::from_utf8(header).map_err(|_| denied())?.split("\r\n").next().ok_or_else(denied)?;
    let host = line.strip_prefix("CONNECT ").and_then(|s| s.strip_suffix(":443 HTTP/1.1")).ok_or_else(denied)?;
    let label = |s: &str| (1..=63).contains(&s.len()) && !s.starts_with('-') && !s.ends_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if host.len() > 253 || !host.contains('.') || !host.split('.').all(label) || host.parse::<IpAddr>().is_ok() {
        return Err(denied());
    }
    Ok(host)
}

fn checked(peers: impl Iterator<Item = SocketAddr>) -> io::Result<Vec<SocketAddr>> {
    let peers = peers.take(33).collect::<Vec<_>>();
    if peers.is_empty() || peers.len() > 32 || peers.iter().any(|a| a.port() != 443 || !public(a.ip())) {
        return Err(denied());
    }
    Ok(peers)
}

async fn connect(stream: &mut UnixStream, policy: &policy::Policy) -> io::Result<(TcpStream, policy::Permission)> {
    let mut header = [0; MAX_HEADER];
    let mut used = 0;
    while !header[..used].ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut header[used..]).await?;
        if n == 0 {
            return Err(denied());
        }
        used += n;
    }
    let host = hostname(&header[..used])?;
    let host = host.to_ascii_lowercase();
    policy.allow_name(&host)?;
    let answers = lookup_host((host.as_str(), 443)).await?;
    let (peers, permission) = policy.peers(&host, answers)?;
    Ok((TcpStream::connect(&peers[..]).await?, permission))
}

async fn handle(mut stream: UnixStream, policy: Arc<policy::Policy>) -> io::Result<()> {
    let Ok(Ok((mut peer, permission))) = timeout(HANDSHAKE, connect(&mut stream, &policy)).await else {
        return stream.write_all(BUSY).await;
    };
    stream.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
    tokio::select! {
        done = copy_bidirectional(&mut stream, &mut peer) => { done?; },
        () = permission.revoked() => {}
    }
    Ok(())
}

pub(crate) async fn serve() -> io::Result<()> {
    let policy = Arc::new(policy::Policy::configured()?);
    tokio::select! {
        done = policy.admin() => done,
        done = connections(&policy) => done,
    }
}

async fn connections(policy: &Arc<policy::Policy>) -> io::Result<()> {
    if let Err(e) = std::fs::remove_file(SOCKET)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    let listener = UnixListener::bind(SOCKET)?;
    let slots = Arc::new(Semaphore::new(192));
    loop {
        let permit = slots.clone().acquire_owned().await.map_err(|_| denied())?;
        let (stream, _) = listener.accept().await?;
        let policy = policy.clone();
        tokio::spawn(async move {
            let _slot = permit;
            let _ = timeout(LEASE, handle(stream, policy)).await;
        });
    }
}

pub(crate) async fn healthy() -> bool {
    matches!(timeout(Duration::from_secs(2), UnixStream::connect(SOCKET)).await, Ok(Ok(_)))
}

/// This adapter runs in the networkless browser, with no DNS or destination selection.
pub(crate) async fn local() -> io::Result<()> {
    if !std::env::var("OPRY_WEB_GATEWAY").is_ok_and(|v| v == "1") {
        return std::future::pending().await;
    }
    let local = TcpListener::bind("127.0.0.1:7499").await?;
    let slots = Arc::new(Semaphore::new(192));
    loop {
        let permit = slots.clone().acquire_owned().await.map_err(|_| denied())?;
        let (mut client, _) = local.accept().await?;
        tokio::spawn(async move {
            let _slot = permit;
            if let Ok(Ok(mut outside)) = timeout(HANDSHAKE, UnixStream::connect(SOCKET)).await {
                let _ = timeout(LEASE, copy_bidirectional(&mut outside, &mut client)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_public_https_name_and_unambiguous_answers_are_accepted() {
        assert_eq!(hostname(b"CONNECT media.example.org:443 HTTP/1.1\r\n\r\n").ok(), Some("media.example.org"));
        for authority in ["localhost:443", "127.0.0.1:443", "a.test:80", "a.test:443/x", "user@a.test:443", "a..test:443"] {
            assert!(hostname(format!("CONNECT {authority} HTTP/1.1\r\n\r\n").as_bytes()).is_err());
        }
        let good = SocketAddr::from(([1, 1, 1, 1], 443));
        assert!(checked([good].into_iter()).is_ok());
        for ip in ["127.0.0.1", "10.1.1.1", "172.20.1.1", "192.168.10.1", "100.64.0.1", "169.254.1.1", "::ffff:192.168.1.1", "::1", "fd01::1", "fe80::1"] {
            let denied = SocketAddr::new(ip.parse().unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)), 443);
            assert!(checked([good, denied].into_iter()).is_err(), "{ip}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_handshake_is_bounded() -> io::Result<()> {
        let (mut client, service) = UnixStream::pair()?;
        let job = tokio::spawn(handle(service, Arc::default()));
        client.write_all(b"CONNECT ").await?;
        let mut bytes = vec![];
        client.read_to_end(&mut bytes).await?;
        job.await??;
        assert_eq!(bytes, BUSY);
        Ok(())
    }
}
