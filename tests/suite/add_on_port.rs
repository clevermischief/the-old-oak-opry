//! The add-on port, over real connections on this machine.

use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::routing::get;
use bytes::Bytes;
use futures_util::stream;
use opry::net::{Guarded, Peer};
use opry::rootlink::{self, Client, StateLine};
use opry::trunk::{Command, RootState, RootView};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::common::{Harness, ROOTS_KEY, collect, loud, sound};

struct Fixture {
    h: Harness,
    client: Client,
    root: String,
    server: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fixture() -> Fixture {
    let h = Harness::new();
    let root = h.root("Library books");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = tokio::spawn(rootlink::serve(listener, h.trunk.clone()));
    Fixture { h, client: Client { addr, root: root.clone(), key: opry::secret::Key::from_value(ROOTS_KEY) }, root, server }
}

impl Fixture {
    fn view(&self) -> RootView {
        self.h.trunk.snapshot().roots.remove(0)
    }

    async fn wait_for(&self, what: &str, cond: impl Fn(&RootView) -> bool) {
        for _ in 0..300 {
            if cond(&self.view()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}: {:?}", self.view());
    }
}

fn line(state: RootState, title: &str) -> StateLine {
    StateLine { state, title: title.to_owned(), artist: String::new() }
}

#[tokio::test]
async fn a_root_dials_in_reports_and_takes_commands() {
    let f = fixture().await;

    let (mut reader, mut writer) = f.client.control(&[Command::Play, Command::Pause]).await.unwrap();
    f.wait_for("the root to show as connected", |v| v.connected).await;
    assert_eq!(f.view().can, [Command::Play, Command::Pause]);

    writer.report(&line(RootState::Playing, "A title")).await.unwrap();
    f.wait_for("the state to arrive", |v| v.state == RootState::Playing && v.title == "A title").await;

    f.h.trunk.command(&f.root, Command::Pause).unwrap();
    assert_eq!(reader.next().await.unwrap(), Command::Pause);

    drop((reader, writer));
    f.wait_for("the root to show as gone", |v| !v.connected && v.state == RootState::Unknown).await;
}

#[tokio::test]
async fn a_root_is_refused_without_the_key_or_a_real_name() {
    let f = fixture().await;
    let with = |root: &str, key: &str| Client { addr: f.client.addr.clone(), root: root.to_owned(), key: opry::secret::Key::from_value(key) };
    for (name, client) in [("a wrong key", with(&f.root, "wrong")), ("no key", with(&f.root, "")), ("an unknown root", with("nobody", ROOTS_KEY))] {
        let refused = |e: std::io::Error| e.to_string().contains("refused");
        assert!(client.control(&[]).await.is_err_and(refused), "{name}: the control connection was not refused");
        assert!(client.sound().await.is_err_and(refused), "{name}: the sound connection was not refused");
    }
    assert!(!f.view().connected, "a refused root shows as connected");
}

#[tokio::test]
async fn sound_sent_in_odd_pieces_stays_in_whole_frames() {
    let f = fixture().await;
    let (_, key) = f.h.branch(&f.root);
    let (_reader, mut writer) = f.client.control(&[]).await.unwrap();
    let mut wire = f.client.sound().await.unwrap();
    writer.report(&line(RootState::Playing, "")).await.unwrap();
    f.wait_for("the state to arrive", |v| v.state == RootState::Playing).await;
    let mut listener = f.h.attach(&key);
    let sending = tokio::spawn(async move {
        // One continuous run of frames, written 3527 bytes at a time: never a whole number
        // of frames. It stops for a while in the middle, so the stream runs dry and the
        // trunk has to pad with silence.
        let stream = sound(40 * 3527 + 4);
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        for (n, piece) in stream.chunks(3527).enumerate() {
            tick.tick().await;
            if n == 21 {
                // 21 pieces is not a whole number of frames: three bytes are left waiting.
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            if wire.write_all(piece).await.is_err() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await; // keep the connection open
    });

    let heard = collect(&mut listener, Duration::from_millis(2500)).await;

    sending.abort();
    // The stream starts on a frame, and silence may only be added between frames. So each
    // byte of the test sound has one place it may be, however the writes were cut.
    let pattern = [0x11u8, 0x22, 0x33, 0x44];
    let split = heard.iter().enumerate().find(|(at, byte)| **byte != 0 && **byte != pattern[at % 4]);
    assert!(split.is_none(), "a frame was split: byte {split:?} of {}", heard.len());
    // Sound, then a gap, then sound again: otherwise the test did not run dry at all.
    let first = heard.iter().position(|b| *b != 0).expect("no sound reached the listener");
    let gap = first + heard[first..].chunks(4).position(|frame| frame == [0, 0, 0, 0]).expect("the stream never ran dry") * 4;
    assert!(loud(&heard[gap..]), "no sound came back after the gap");
    let real = heard.iter().filter(|b| **b != 0).count();
    assert!(real >= 39 * 3527, "sound was lost: {real} bytes heard of {}", 40 * 3527 + 4);
}

#[tokio::test]
async fn a_newer_control_connection_replaces_the_older() {
    let f = fixture().await;
    let (mut older, _older_writer) = f.client.control(&[Command::Pause]).await.unwrap();
    let (mut newer, mut newer_writer) = f.client.control(&[Command::Pause]).await.unwrap();

    assert!(older.next().await.is_err(), "the older connection was left open");
    f.wait_for("the newer connection to be the root", |v| v.connected).await;
    newer_writer.report(&line(RootState::Playing, "")).await.unwrap();
    f.wait_for("the newer connection's state", |v| v.state == RootState::Playing).await;
    f.h.trunk.command(&f.root, Command::Pause).unwrap();
    assert_eq!(newer.next().await.unwrap(), Command::Pause);
}

/// Opens a control connection by hand, so a test can write half a line.
async fn raw_control(f: &Fixture) -> TcpStream {
    let mut stream = TcpStream::connect(&f.client.addr).await.unwrap();
    let hello = format!("{{\"opry\":1,\"channel\":\"control\",\"root\":\"{}\",\"key\":\"{ROOTS_KEY}\",\"can\":[\"pause\"]}}\n", f.root);
    stream.write_all(hello.as_bytes()).await.unwrap();
    assert_eq!(read_some(&mut stream).await, "{\"ok\":true}\n");
    stream
}

async fn read_some(stream: &mut TcpStream) -> String {
    let mut buf = [0u8; 256];
    let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf)).await.unwrap().unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[tokio::test]
async fn a_report_cut_in_two_by_a_command_still_arrives() {
    let f = fixture().await;
    let mut stream = raw_control(&f).await;
    f.wait_for("the root to show as connected", |v| v.connected).await;

    stream.write_all(b"{\"state\":\"play").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.h.trunk.command(&f.root, Command::Pause).unwrap(); // the trunk writes while half a line is in
    assert_eq!(read_some(&mut stream).await, "{\"cmd\":\"pause\"}\n");
    stream.write_all(b"ing\",\"title\":\"Whole\"}\n").await.unwrap();

    f.wait_for("the whole report", |v| v.state == RootState::Playing && v.title == "Whole").await;
}

#[tokio::test]
async fn a_stranger_on_the_port_is_dropped() {
    let f = fixture().await;
    let mut stream = TcpStream::connect(&f.client.addr).await.unwrap();
    stream.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();

    let mut said = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut said)).await.expect("the connection was left open");
    assert!(said.is_empty() || said.contains("\"ok\":false"), "a stranger got {said:?}");
    assert!(!f.view().connected);
}

#[tokio::test]
async fn a_root_that_never_says_hello_is_dropped() {
    let f = fixture().await;
    let mut stream = TcpStream::connect(&f.client.addr).await.unwrap();

    let mut said = String::new();
    let done = tokio::time::timeout(Duration::from_secs(8), stream.read_to_string(&mut said)).await;
    assert!(done.is_ok(), "a silent connection was kept for more than eight seconds");
}

#[tokio::test]
async fn a_caller_that_stops_reading_is_dropped() {
    // An endless, fast answer, served through the guarded listener every door uses.
    let endless = || async { Body::from_stream(stream::repeat_with(|| Ok::<_, Infallible>(Bytes::from(vec![0u8; 64 * 1024])))) };
    let listener = Guarded::bind("127.0.0.1:0", Duration::from_millis(300)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route("/", get(endless)).into_make_service_with_connect_info::<Peer>();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let mut caller = TcpStream::connect(addr).await.unwrap();
    caller.write_all(b"GET / HTTP/1.1\r\nHost: opry.test\r\n\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await; // connected, but not reading

    let drained = tokio::time::timeout(Duration::from_secs(20), async {
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0usize;
        loop {
            match caller.read(&mut buf).await {
                Ok(0) | Err(_) => return total,
                Ok(n) => total += n,
            }
        }
    })
    .await;
    server.abort();
    let total = drained.expect("the answer never ended: a caller that stopped reading was kept");
    assert!(total > 0, "nothing was sent at all");
}
