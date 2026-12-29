//! Gateway settings live outside the browser's mounts. Only the trunk can use the
//! control socket. Even an admin can toggle only the exact pre-provisioned peer.
use super::{checked, denied};
use crate::{
    auth::session::hash_token,
    homenet::{Prefix, parse_prefixes},
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::watch,
    time::timeout,
};

const CONTROL: &str = "/run/opry-control";
const SETTINGS: &str = "approved.json";
const BUDGET: Duration = Duration::from_secs(2);

pub(super) struct Permission(Option<watch::Receiver<bool>>);

impl Permission {
    pub(super) async fn revoked(self) {
        match self.0 {
            Some(mut lease) => {
                let _ = lease.changed().await;
            }
            None => std::future::pending().await,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    pub preview: String,
    pub enable: bool,
    pub confirm: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    pub pool: String,
    hosts: Vec<String>,
    media: Option<(String, Ipv4Addr)>,
    pub enabled: bool,
    preview: String,
}

pub(super) struct Policy {
    pool: String,
    hosts: Vec<String>,
    deny: Vec<Prefix>,
    home: Vec<Prefix>,
    media: Option<(String, Ipv4Addr)>,
    allow: watch::Sender<bool>,
}

impl Default for Policy {
    fn default() -> Self {
        Self { pool: String::new(), hosts: vec![], deny: vec![], home: vec![], media: None, allow: watch::channel(false).0 }
    }
}

fn bridge(ip: Ipv4Addr) -> io::Result<bool> {
    let table = std::fs::read_to_string("/proc/net/route")?;
    let gateways = table.lines().skip(1).filter_map(|line| u32::from_str_radix(line.split_whitespace().nth(2)?, 16).ok());
    Ok(gateways.into_iter().any(|g| g.to_le_bytes() == ip.octets()))
}

fn valid(name: &str) -> bool {
    super::hostname(format!("CONNECT {name}:443 HTTP/1.1\r\n\r\n").as_bytes()).is_ok_and(|word| word == name)
}

impl Policy {
    pub(super) fn configured() -> io::Result<Self> {
        let env = |name| std::env::var(name).unwrap_or_default();
        let pool = env("OPRY_WEB_POOL");
        let hosts: Vec<_> = env("OPRY_WEB_HOSTS").split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).collect();
        if !crate::browser::valid_pool_name(&pool) || hosts.len() > 64 || !hosts.iter().all(|h| valid(h)) {
            return Err(denied());
        }
        let mut deny = parse_prefixes(&env("OPRY_WEB_DENY")).map_err(|_| denied())?;
        let server = env("OPRY_WEB_SERVER");
        deny.push(Prefix::parse(&server).map_err(|_| denied())?);
        let home = parse_prefixes(&env("OPRY_HOME_NETWORKS")).map_err(|_| denied())?;
        let mut policy = Self { pool, hosts, deny, home, ..Default::default() };
        let target = env("OPRY_WEB_MEDIA");
        if !target.is_empty() {
            let (host, ip) = target.split_once('=').ok_or_else(denied)?;
            let ip: Ipv4Addr = ip.parse().map_err(|_| denied())?;
            if !valid(host)
                || !ip.is_private()
                || !policy.home.iter().any(|p| p.contains(ip.into()))
                || bridge(ip)?
                || policy.denied(ip.into())
                || server.parse::<IpAddr>().map_err(|_| denied())?.is_unspecified()
            {
                return Err(denied());
            }
            policy.media = Some((host.to_ascii_lowercase(), ip));
            let grant = std::fs::read(Path::new(CONTROL).join(SETTINGS)).ok().and_then(|b| serde_json::from_slice::<String>(&b).ok());
            policy.allow.send_replace(grant == Some(policy.grant()));
        } else if let Err(e) = std::fs::remove_file(Path::new(CONTROL).join(SETTINGS))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        Ok(policy)
    }

    fn denied(&self, ip: IpAddr) -> bool {
        self.deny.iter().any(|p| p.contains(ip.to_canonical()))
    }

    fn grant(&self) -> String {
        hash_token(&serde_json::json!([self.pool, self.media, self.hosts]).to_string())
    }

    pub(super) fn allow_name(&self, host: &str) -> io::Result<()> {
        if self.media.as_ref().is_some_and(|(name, _)| name == host) {
            if !*self.allow.borrow() {
                return Err(denied());
            }
        } else if !self.hosts.is_empty() && !self.hosts.iter().any(|name| name == host) {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) fn peers(&self, host: &str, answers: impl Iterator<Item = SocketAddr>) -> io::Result<(Vec<SocketAddr>, Permission)> {
        self.allow_name(host)?;
        let peers: Vec<_> = answers.take(33).collect();
        if peers.is_empty() || peers.len() > 32 || peers.iter().any(|p| self.denied(p.ip()) || p.port() != 443) {
            return Err(denied());
        }
        if let Some((name, ip)) = &self.media
            && name == host
        {
            let lease = self.allow.subscribe();
            if !*lease.borrow() || !peers.iter().all(|p| p.ip() == IpAddr::V4(*ip)) {
                return Err(denied());
            }
            return Ok((peers, Permission(Some(lease))));
        }
        if peers.iter().any(|p| self.home.iter().any(|net| net.contains(p.ip()))) {
            return Err(denied());
        }
        Ok((checked(peers.into_iter())?, Permission(None)))
    }

    async fn control(&self, mut socket: UnixStream, preview: &mut String) -> io::Result<()> {
        let mut raw = Vec::new();
        (&mut socket).take(1025).read_to_end(&mut raw).await?;
        if raw.len() > 1024 {
            return Err(denied());
        }
        let enabled = *self.allow.borrow();
        if let Some(change) = serde_json::from_slice::<Option<Change>>(&raw)? {
            if !change.confirm || self.media.is_none() || change.preview != *preview || change.enable == enabled {
                return Err(denied());
            }
            let grant = if change.enable { self.grant() } else { String::new() };
            let next = crate::auth::session::generate_token().map_err(io::Error::other)?.0;
            crate::store::site_data::save_at(Path::new(CONTROL), SETTINGS, &grant)?;
            *preview = next;
            self.allow.send_replace(change.enable);
        }
        let enabled = *self.allow.borrow();
        let report = Report { pool: self.pool.clone(), hosts: self.hosts.clone(), media: self.media.clone(), enabled, preview: preview.clone() };
        socket.write_all(&serde_json::to_vec(&report)?).await
    }

    pub(super) async fn admin(&self) -> io::Result<()> {
        let path = Path::new(CONTROL).join("policy.sock");
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        let listener = UnixListener::bind(path)?;
        let mut preview = crate::auth::session::generate_token().map_err(io::Error::other)?.0;
        loop {
            let (stream, _) = listener.accept().await?;
            let _ = timeout(BUDGET, self.control(stream, &mut preview)).await;
        }
    }
}

pub(crate) async fn request(pool: &str, change: Option<Change>) -> io::Result<Report> {
    if !crate::browser::valid_pool_name(pool) {
        return Err(denied());
    }
    timeout(BUDGET, async {
        let mut stream = UnixStream::connect(format!("/run/opry-gateways/{pool}/policy.sock")).await?;
        stream.write_all(&serde_json::to_vec(&change)?).await?;
        stream.shutdown().await?;
        let mut raw = vec![];
        stream.take(32768).read_to_end(&mut raw).await?;
        let report: Report = serde_json::from_slice(&raw)?;
        if report.pool != pool {
            return Err(denied());
        }
        Ok(report)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn approved_media_is_exact_and_withdrawal_ends_the_tunnel() -> io::Result<()> {
        let ip = Ipv4Addr::new(192, 168, 4, 10);
        let endpoint = SocketAddr::new(ip.into(), 443);
        let policy = Policy { media: Some(("media.test".into(), ip)), hosts: vec!["public.test".into()], ..Default::default() };
        let allowed = || policy.peers("media.test", [endpoint].into_iter());
        assert!(allowed().is_err());
        policy.allow.send_replace(true);
        assert!(policy.allow_name("other.test").is_err());
        assert!(policy.peers("public.test", [endpoint].into_iter()).is_err());
        assert!(policy.peers("media.test", [endpoint, SocketAddr::from(([192, 168, 4, 11], 443))].into_iter()).is_err());
        let (_, lease) = allowed()?;
        policy.allow.send_replace(false);
        timeout(BUDGET, lease.revoked()).await?;
        assert!(allowed().is_err());
        Ok(())
    }
}
