use super::{CONTROL, PICTURES, Reply, Request, Result, Session, fragments, picture::History};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::task::JoinSet;

// An opt-in set of picture paths belongs to one page and one authenticated
// worker. The page sends its random binding inside each DTLS channel only.
struct Group {
    joined: Vec<bool>,
    binding: Option<[u8; 32]>,
    ready: bool,
}

impl Group {
    fn new(count: usize) -> Self {
        Self { joined: vec![false; count], binding: None, ready: false }
    }

    fn join(&mut self, slot: usize, data: &[u8]) -> Result<()> {
        if self.joined.get(slot) != Some(&false) || data.first() != Some(&(slot as u8)) {
            return Err("unexpected picture path".into());
        }
        let binding = data[1..].try_into()?;
        if *self.binding.get_or_insert(binding) != binding {
            return Err("mixed picture paths".into());
        }
        self.joined[slot] = true;
        Ok(())
    }

    fn update(&mut self, peers: &mut [Option<Peer>]) -> Result<bool> {
        if peers.iter().any(Option::is_none) {
            return Ok(false);
        }
        if !self.ready && self.joined.iter().all(|joined| *joined) {
            let first = peers[0].as_mut().ok_or("closed")?;
            first.channels.send(&mut first.rtc, Reply::Control("ready".into()))?;
            self.binding = None;
            self.ready = true;
        }
        Ok(true)
    }
}

#[derive(Default)]
struct Channels {
    control: Option<ChannelId>,
    pictures: Option<ChannelId>,
    probe: Option<ChannelId>,
    last_echo: Option<Instant>,
}

impl Channels {
    fn fixed(rtc: &mut Rtc) {
        let channels = [
            (CONTROL, Reliability::Reliable),
            (PICTURES, Reliability::MaxRetransmits { retransmits: 2 }),
            ("opry-probe", Reliability::MaxRetransmits { retransmits: 0 }),
        ];
        for (index, (label, reliability)) in channels.into_iter().enumerate() {
            rtc.direct_api().create_data_channel(ChannelConfig {
                label: label.to_owned(),
                ordered: index == 0,
                reliability,
                negotiated: Some(index as u16),
                ..ChannelConfig::default()
            });
        }
    }

    fn open(&mut self, rtc: &mut Rtc, id: ChannelId) -> Result<()> {
        let channel = rtc.channel(id).ok_or("missing channel")?;
        let config = channel.config().ok_or("missing config")?;
        if config.negotiated.is_none() {
            return Err("unexpected channel negotiation".into());
        }
        match (config.label.as_str(), config.ordered, &config.reliability) {
            (CONTROL, true, Reliability::Reliable) if self.control.is_none() => self.control = Some(id),
            (PICTURES, false, Reliability::MaxRetransmits { retransmits: 2 }) if self.pictures.is_none() => self.pictures = Some(id),
            ("opry-probe", false, Reliability::MaxRetransmits { retransmits: 0 }) if self.probe.is_none() => self.probe = Some(id),
            _ => return Err("invalid channel".into()),
        }
        Ok(())
    }

    // The optional, unordered probe can never dispatch a gesture. A fixed
    // response leaves the reliable channel's ordering and sequence untouched.
    fn echo(&mut self, rtc: &mut Rtc, id: ChannelId, data: &[u8]) -> Result<()> {
        if data != [0] {
            return Err("invalid probe".into());
        }
        let now = Instant::now();
        if self.last_echo.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(6)) {
            self.last_echo = Some(now);
            let _ = rtc.channel(id).ok_or("closed")?.write(true, &[0])?;
        }
        Ok(())
    }

    fn send(&self, rtc: &mut Rtc, reply: Reply) -> Result<()> {
        match reply {
            Reply::Control(message) => {
                let id = self.control.ok_or("no control channel")?;
                if !rtc.channel(id).ok_or("closed")?.write(false, message.as_bytes())? {
                    return Err("full".into());
                }
            }
            Reply::Picture { id, body, compact } => {
                let pictures = self.pictures.ok_or("no picture channel")?;
                let mut channel = rtc.channel(pictures).ok_or("closed")?;
                let parts: Box<dyn Iterator<Item = Vec<u8>> + '_> = if compact && (16384..=262144).contains(&body.len()) {
                    Box::new(super::picture::blocks::<1>(id, &body))
                } else {
                    Box::new(fragments(id, &body))
                };
                for part in parts {
                    if !channel.write(true, &part)? {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

type Completion = (usize, Result<Reply>, History);

#[derive(Default)]
enum Work {
    #[default]
    Idle,
    Control,
    Picture(Option<Request>),
}

impl Work {
    // At most one active call plus one waiting. Only a superseded
    // picture can be displaced. Its ID is consumed before queueing.
    fn submit(&mut self, request: Request) -> Result<Option<Request>> {
        match self {
            Self::Idle => {
                *self = if request.gesture["action"] == "picture" { Self::Picture(None) } else { Self::Control };
                Ok(Some(request))
            }
            Self::Picture(waiting) => {
                if waiting.as_ref().is_some_and(|job| job.gesture["action"] != "picture") {
                    return Err("command waiting".into());
                }
                *waiting = Some(request);
                Ok(None)
            }
            Self::Control => Err("command still active".into()),
        }
    }

    fn finish(&mut self) -> Option<Request> {
        match std::mem::take(self) {
            Self::Picture(waiting) => waiting,
            _ => None,
        }
    }
}

struct Peer {
    slot: usize,
    rtc: Rtc,
    channels: Channels,
    session: Session,
    last: u32,
    work: Work,
    previous: History,
}

impl Peer {
    fn dispatch(&mut self, jobs: &mut JoinSet<Completion>, request: Request) -> Result<()> {
        if let Some(request) = self.work.submit(request)? {
            let slot = self.slot;
            let session = self.session.clone();
            let mut previous = std::mem::take(&mut self.previous);
            jobs.spawn_blocking(move || {
                let result = previous.dispatch(&session, request);
                (slot, result, previous)
            });
        }
        Ok(())
    }

    fn complete(&mut self, jobs: &mut JoinSet<Completion>, reply: Result<Reply>) -> Result<()> {
        let reply = reply?;
        let waiting = self.work.finish();
        if waiting.is_none() || !matches!(reply, Reply::Picture { .. }) {
            self.channels.send(&mut self.rtc, reply)?;
        }
        if let Some(request) = waiting {
            self.dispatch(jobs, request)?;
        }
        Ok(())
    }

    async fn drain(&mut self, socket: &UdpSocket, jobs: &mut JoinSet<Completion>, mut group: Option<&mut Group>) -> Result<Instant> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(deadline) => return Ok(deadline),
                Output::Transmit(packet) => {
                    if packet.destination.ip() != self.session.phone {
                        return Err("unexpected destination".into());
                    }
                    socket.send_to(&packet.contents, packet.destination).await?;
                }
                Output::Event(Event::ChannelOpen(id, _)) => self.channels.open(&mut self.rtc, id)?,
                Output::Event(Event::ChannelData(data)) if self.channels.probe == Some(data.id) && data.binary => {
                    self.channels.echo(&mut self.rtc, data.id, &data.data)?;
                }
                Output::Event(Event::ChannelData(data)) => {
                    if let Some(set) = group.as_deref_mut() {
                        if !set.ready && self.channels.control == Some(data.id) && data.binary {
                            set.join(self.slot, &data.data)?;
                            continue;
                        }
                        if !set.ready || self.slot > 1 {
                            return Err("inactive path".into());
                        }
                    }
                    if self.channels.control != Some(data.id) || self.channels.pictures.is_none() || data.binary {
                        return Err("invalid request".into());
                    }
                    let request = Request::consume(&data.data, &mut self.last)?;
                    if group.is_some() && (request.gesture["action"] == "picture") != (self.slot == 1) {
                        return Err("unexpected path".into());
                    }
                    self.dispatch(jobs, request)?;
                }
                Output::Event(Event::ChannelClose(_) | Event::IceConnectionStateChange(IceConnectionState::Disconnected)) => return Err("closed".into()),
                Output::Event(_) => {}
            }
        }
    }
}

fn receive(peers: &mut [Option<Peer>], source: SocketAddr, destination: SocketAddr, bytes: &[u8]) {
    if !peers.iter().flatten().next().is_some_and(|p| source.ip() == p.session.phone) {
        return;
    }
    let Ok(contents) = bytes.try_into() else { return };
    let packet = Receive { proto: Protocol::Udp, source, destination, contents };
    let input = Input::Receive(Instant::now(), packet);
    for slot in peers {
        let Some(peer) = slot else { continue };
        if peer.rtc.accepts(&input) {
            if peer.rtc.handle_input(input).is_err() {
                *slot = None;
            }
            break;
        }
    }
}

fn columns<const SETS: usize>(peers: &mut [Option<Peer>], id: u32, body: &[u8]) -> Result<()> {
    let parts: Vec<_> = super::picture::blocks::<SETS>(id, body).collect();
    let repair = 12 / SETS;
    for column in 0..=repair {
        for (group, chunk) in parts.chunks(12 + SETS).enumerate() {
            let path = 1 + (group + column) % (peers.len() - 1);
            let target = peers[path].as_mut().ok_or("closed")?;
            let channel = target.channels.pictures.ok_or("no picture channel")?;
            let mut channel = target.rtc.channel(channel).ok_or("closed")?;
            for part in chunk {
                let index = usize::from(u16::from_be_bytes([part[4], part[5]]));
                let parity = index >= body.len().div_ceil(1024);
                let part_column = if parity { repair } else { index % 12 / SETS };
                if column == part_column && !channel.write(true, part)? {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn complete(peers: &mut [Option<Peer>], jobs: &mut JoinSet<Completion>, done: Completion) -> Result<()> {
    let (slot, reply, previous) = done;
    let wide = peers.len() > 2;
    let Some(peer) = &mut peers[slot] else { return Ok(()) };
    peer.previous = previous;
    if wide
        && slot == 1
        && matches!(peer.work, Work::Picture(None))
        && let Ok(Reply::Picture { id, body, compact: true }) = &reply
        && super::pack::protected_size(body)
    {
        peer.work.finish();
        columns::<3>(peers, *id, body)?;
    } else if peer.complete(jobs, reply).is_err() {
        peers[slot] = None;
    }
    Ok(())
}

async fn serve(socket: std::net::UdpSocket, mut peers: Vec<Option<Peer>>, candidate: std::net::SocketAddr) -> Result<()> {
    socket.set_nonblocking(true)?;
    let socket = UdpSocket::from_std(socket)?;
    let mut buffer = [0; 2048];
    let mut jobs = JoinSet::new();
    let mut group = (peers.len() > 2).then(|| Group::new(peers.len()));
    loop {
        let mut deadline = Instant::now() + Duration::from_secs(30);
        for slot in &mut peers {
            if let Some(peer) = slot {
                peer.previous.expire(&mut deadline);
                match peer.drain(&socket, &mut jobs, group.as_mut()).await {
                    Ok(next) => deadline = deadline.min(next),
                    Err(_) => *slot = None,
                }
            }
        }
        if let Some(set) = &mut group {
            let ready = set.ready;
            if !set.update(&mut peers)? {
                break;
            }
            if !ready && set.ready {
                continue;
            }
        } else if peers.iter().all(Option::is_none) {
            break;
        }
        tokio::select! {
            result = socket.recv_from(&mut buffer) => {
                let (n, source) = result?;
                receive(&mut peers, source, candidate, &buffer[..n]);
            }
            Some(done) = jobs.join_next(), if !jobs.is_empty() => {
                complete(&mut peers, &mut jobs, done?)?;
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                for slot in &mut peers {
                    if slot.as_mut().is_some_and(|peer| peer.rtc.handle_input(Input::Timeout(Instant::now())).is_err()) {
                        *slot = None;
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn run(socket: std::net::UdpSocket, session: Session, offers: Vec<serde_json::Value>, candidate: std::net::SocketAddr) -> Result<()> {
    str0m::crypto::from_feature_flags().install_process_default();
    let mut peers = Vec::new();
    let mut answers = Vec::new();
    for offer in offers {
        let mut rtc = RtcConfig::new().set_ice_lite(true).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(candidate, "udp")?).ok_or("candidate")?;
        let answer = rtc.sdp_api().accept_offer(serde_json::from_value(offer)?)?;
        Channels::fixed(&mut rtc);
        answers.push(serde_json::to_value(answer)?);
        peers.push(Some(Peer {
            slot: peers.len(),
            rtc,
            session: session.clone(),
            work: Work::Idle,
            last: 0,
            channels: Channels::default(),
            previous: History::default(),
        }));
    }
    super::phone::write(&answers)?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(2).build()?;
    runtime.block_on(serve(socket, peers, candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: u32, action: &str) -> Request {
        Request { id, reference: None, lane: None, gesture: serde_json::json!({"action":action}) }
    }

    #[test]
    fn every_path_must_join_once_with_its_own_index_and_the_same_page_binding() -> Result<()> {
        let mut group = Group::new(6);
        let mut join = [8; 33];
        join[0] = 2;
        group.join(2, &join)?;
        assert!(group.join(2, &join).is_err());
        assert!(group.join(1, &join).is_err());
        join[0] = 1;
        assert!(group.join(1, &join[..32]).is_err());
        join[32] = 9;
        assert!(group.join(1, &join).is_err());
        assert_eq!(group.joined, [false, false, true, false, false, false]);
        let mut smaller = Group::new(3);
        join[0] = 3;
        assert!(smaller.join(3, &join).is_err());
        assert_eq!(smaller.joined, [false; 3]);
        Ok(())
    }

    #[test]
    fn only_a_picture_can_be_superseded() -> Result<()> {
        let mut work = Work::Idle;
        assert!(work.submit(request(1, "picture"))?.is_some());
        assert!(work.submit(request(2, "picture"))?.is_none());
        assert!(work.submit(request(3, "key"))?.is_none());
        assert!(work.submit(request(4, "picture")).is_err());
        let next = work.finish().ok_or("lost edit")?;
        assert_eq!(next.id, 3);
        assert!(work.submit(next)?.is_some());
        assert!(work.submit(request(5, "text")).is_err());
        assert!(work.finish().is_none());
        Ok(())
    }
}
