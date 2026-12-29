//! The trunk's end of the add-on port.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;

use super::{Channel, CommandLine, HELLO_TIMEOUT, Hello, LINE_LIMIT, Reply, StateLine, VERSION, read_json, write_line};
use crate::pcm;
use crate::trunk::{Command, Control, RootReport, Trunk};

/// Accepts roots on `listener` for as long as it is polled. Dropping it closes every
/// connection it accepted.
pub async fn serve(listener: TcpListener, trunk: Trunk) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    connections.spawn(handle(stream, trunk.clone()));
                }
            }
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn handle(stream: TcpStream, trunk: Trunk) {
    let from = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::with_capacity(LINE_LIMIT, read);
    let hello = match tokio::time::timeout(HELLO_TIMEOUT, read_json::<Hello>(&mut read)).await {
        Ok(Ok(hello)) => hello,
        _ => return refuse(&mut write, "the first line must be a hello").await,
    };
    if hello.opry != VERSION {
        return refuse(&mut write, &format!("this trunk speaks version {VERSION}")).await;
    }
    if !trunk.check_roots_key(hello.key.reveal()) {
        tracing::warn!(from = %from, "a root was refused: wrong key");
        return refuse(&mut write, "wrong key").await;
    }
    match hello.channel {
        Channel::Control => control(read, write, &hello, &trunk).await,
        Channel::Sound => sound(read, write, &hello, &trunk).await,
    }
}

async fn refuse(write: &mut OwnedWriteHalf, why: &str) {
    let _ = write_line(write, &Reply { ok: false, error: why.to_owned() }).await;
}

/// Registers the root, then reads its state reports until the connection closes.
async fn control(mut read: BufReader<OwnedReadHalf>, mut write: OwnedWriteHalf, hello: &Hello, trunk: &Trunk) {
    let (tx, mut rx) = mpsc::channel::<Command>(8);
    let closer = Arc::new(Notify::new());
    let handle = Box::new(Handle { tx, closer: closer.clone() });
    let token = match trunk.root_up(&hello.root, &hello.can, handle) {
        Ok(token) => token,
        Err(e) => return refuse(&mut write, &e.to_string()).await,
    };
    let _down = Down { trunk, root: &hello.root, token };
    if write_line(&mut write, &Reply { ok: true, error: String::new() }).await.is_err() {
        return;
    }
    // Commands go out from their own task. Reading a line is not safe to abandon half-way,
    // so the read below is never raced against anything it would have to carry on after.
    let closed = closer.clone();
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        while let Some(cmd) = rx.recv().await {
            if write_line(&mut write, &CommandLine { cmd }).await.is_err() {
                break;
            }
        }
        closed.notify_one(); // the root stopped reading, or the trunk let go of it
    });
    let reports = async {
        while let Ok(line) = read_json::<StateLine>(&mut read).await {
            if let Err(e) = trunk.root_state(&hello.root, token, RootReport { state: line.state, title: &line.title, artist: &line.artist }) {
                tracing::debug!(root = %hello.root, err = %e, "a state report was not taken");
            }
        }
    };
    tokio::select! {
        () = closer.notified() => {}
        () = reports => {}
    }
}

/// Tells the trunk the root is down when the control connection ends, however it ends.
struct Down<'a> {
    trunk: &'a Trunk,
    root: &'a str,
    token: u64,
}

impl Drop for Down<'_> {
    fn drop(&mut self) {
        self.trunk.root_down(self.root, self.token);
    }
}

/// Feeds whole frames to the trunk until the connection closes or is replaced.
async fn sound(mut read: BufReader<OwnedReadHalf>, mut write: OwnedWriteHalf, hello: &Hello, trunk: &Trunk) {
    let sink = match trunk.sound_sink(&hello.root) {
        Ok(sink) => sink,
        Err(e) => return refuse(&mut write, &e.to_string()).await,
    };
    if write_line(&mut write, &Reply { ok: true, error: String::new() }).await.is_err() {
        return;
    }
    let mut buf = vec![0u8; LINE_LIMIT];
    let mut carry = 0;
    loop {
        let Ok(n) = read.read(&mut buf[carry..]).await else { return };
        if n == 0 {
            return;
        }
        let total = carry + n;
        let whole = total - total % pcm::BYTES_PER_FRAME;
        if whole > 0 && !sink.feed(&buf[..whole]) {
            return;
        }
        buf.copy_within(whole..total, 0);
        carry = total - whole;
    }
}

/// What the trunk holds to reach a root.
struct Handle {
    tx: mpsc::Sender<Command>,
    closer: Arc<Notify>,
}

impl Control for Handle {
    /// Queues a command. It never blocks: a root that is not reading loses the command.
    fn send(&self, cmd: Command) -> Result<(), String> {
        self.tx.try_send(cmd).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => "the root is not reading".to_owned(),
            mpsc::error::TrySendError::Closed(_) => "the connection has closed".to_owned(),
        })
    }

    /// Ends the connection; the trunk is then told the root is down.
    fn close(&self) {
        self.closer.notify_one();
    }
}
