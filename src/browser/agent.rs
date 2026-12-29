//! Container-local socket. The browser and the sound monitor run as child processes.
mod lifecycle;
mod privacy;
use super::stage::{self, stage};
use super::status::{Status, Window};
use super::{
    Gesture,
    cdp::{Pipe, invalid},
    desk::Desk,
    view::View,
};
use lifecycle::{Activity, Desktop};
use serde_json::{Value, json};
use std::{
    io,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

pub(super) const SOCKET: &str = "/run/opry-view/browser.sock";
type Reply = oneshot::Sender<Value>;
enum Work {
    Privacy(super::sites::Request, Reply),
    /// A gesture for one lane.
    View(String, Gesture, Reply),
    Watch(mpsc::Sender<String>),
    Wake(Reply),
    /// Play or pause one lane.
    Media(String, bool, Reply),
}

/// Two ways to drive the same browser. The install file picks one with `OPRY_BROWSER_DRIVER`.
enum Driver {
    Pipe(Box<View>),
    Desk(Box<Desk>),
}

impl Driver {
    async fn launch_at(initial_url: Option<&str>) -> io::Result<(Self, Child)> {
        if std::env::var("OPRY_BROWSER_DRIVER").is_ok_and(|name| name == "desk") {
            let (desk, child) = match initial_url {
                Some(url) => Desk::launch_at(url).await?,
                None => Desk::launch().await?,
            };
            return Ok((Self::Desk(Box::new(desk)), child));
        }
        let (pipe, child) = Pipe::launch().await?;
        Ok((Self::Pipe(Box::new(View::new(pipe)?)), child))
    }

    async fn claim_initial_tab(&mut self, lane: &str) -> io::Result<bool> {
        match self {
            Self::Desk(desk) => desk.claim_initial_tab(lane).await.map(|()| true),
            Self::Pipe(_) => Ok(false),
        }
    }

    async fn gesture(&mut self, lane: &str, action: Gesture) -> io::Result<Value> {
        let action = match action {
            Gesture::BookAt { .. }
            | Gesture::RetireBook { .. }
            | Gesture::InspectBook { .. }
            | Gesture::ReadContents { .. }
            | Gesture::ChooseChapter { .. }
            | Gesture::BookSpeed { .. }
            | Gesture::SeekBook { .. }
            | Gesture::ControlBook { .. }
            | Gesture::BookDetails { .. }
            | Gesture::CatalogOpen { .. }
            | Gesture::CatalogRead { .. }
            | Gesture::SavedBooks { .. }
            | Gesture::ShelfPage { .. }
            | Gesture::ShelfRows { .. }
            | Gesture::ReadTracks { .. }
            | Gesture::ChooseTrack { .. }
            | Gesture::MusicControl { .. }
            | Gesture::InspectLibrary { .. }
            | Gesture::LibraryArt { .. }
            | Gesture::ShowTab { .. }
            | Gesture::CloseTab { .. }
            | Gesture::Outline
            | Gesture::Transfer { .. }
                if matches!(self, Self::Pipe(_)) =>
            {
                return Ok(json!({"ok":true,"unsupported":true}));
            }
            Gesture::OpenIdle { address } | Gesture::CatalogOpen { address } => {
                if !lane_idle(lane).await.map_err(|_| invalid())? {
                    return Err(invalid());
                }
                Gesture::Open { address }
            }
            other => other,
        };
        match self {
            Self::Pipe(view) => view.gesture(action).await,
            Self::Desk(desk) => desk.gesture(lane, action).await,
        }
    }

    async fn media(&mut self, lane: &str, play: bool) -> io::Result<bool> {
        match self {
            Self::Pipe(_) => Ok(media(if play { "play" } else { "pause" }).await.is_ok()),
            Self::Desk(desk) => desk.lane_media(lane, play).await,
        }
    }

    /// Close tabs that have gone unused, and tell apart tabs that began together.
    async fn tend(&mut self, idle: Duration) -> io::Result<()> {
        match self {
            Self::Pipe(_) => Ok(()),
            Self::Desk(desk) => {
                desk.close_idle(idle).await?;
                desk.settle().await
            }
        }
    }

    fn watching(&self) -> bool {
        matches!(self, Self::Pipe(view) if view.pipe.watching())
    }

    async fn tick_watch(&mut self) -> io::Result<()> {
        match self {
            Self::Pipe(view) => view.pipe.tick_watch().await,
            Self::Desk(_) => Ok(()),
        }
    }

    async fn start_watch(&mut self, output: mpsc::Sender<String>) -> io::Result<()> {
        match self {
            Self::Pipe(view) => view.pipe.start_watch(output).await,
            Self::Desk(_) => {
                let _ = output.try_send("A playback capture needs the pipe driver.".into());
                Ok(())
            }
        }
    }

    /// A normal browser exit flushes its cookie store.
    async fn close(&mut self) {
        match self {
            Self::Pipe(view) => {
                let _ = timeout(Duration::from_secs(2), view.pipe.close()).await;
            }
            Self::Desk(desk) => desk.leave(),
        }
    }
}

pub async fn serve() -> io::Result<u8> {
    // The agent's log says which stream went to which lane. Never a title, an address or what was typed.
    let level = std::env::var("OPRY_LOG_LEVEL").ok().and_then(|word| word.parse().ok()).unwrap_or(tracing::Level::INFO);
    let _ = tracing_subscriber::fmt().with_max_level(level).with_writer(std::io::stderr).with_ansi(false).with_target(false).try_init();
    match std::fs::remove_file(SOCKET) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let activity = Activity::new();
    let mut desktop = Desktop::new(activity.clone())?;
    let listener = UnixListener::bind(SOCKET)?;
    let (send, recv) = mpsc::channel(8);
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let result = tokio::select! {
        done = desktop.run(recv) => done,
        done = crate::gateway::local() => done.map(|()| 1),
        done = accept(listener,send,activity) => done.map(|()| 1),
        _ = stop.recv() => Ok(0),
    };
    desktop.close().await;
    result
}

async fn accept(listener: UnixListener, send: mpsc::Sender<Work>, activity: Activity) -> io::Result<()> {
    let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(64));
    loop {
        let permit = slots.clone().acquire_owned().await.map_err(|_| invalid())?;
        let (stream, _) = listener.accept().await?;
        let send = send.clone();
        let activity = activity.clone();
        tokio::spawn(async move {
            let _slot = permit;
            let _ = handle(stream, send, activity).await;
        });
    }
}

async fn packet(stream: &mut UnixStream) -> io::Result<Value> {
    let mut line = Vec::new();
    timeout(Duration::from_secs(3), BufReader::new(stream.take(24 * 1024)).read_until(b'\n', &mut line)).await??;
    if line.last() != Some(&b'\n') {
        return Err(invalid());
    }
    Ok(serde_json::from_slice(&line)?)
}

async fn handle(mut stream: UnixStream, send: mpsc::Sender<Work>, activity: Activity) -> io::Result<()> {
    let packet = packet(&mut stream).await?;
    let lane = match packet.get("lane") {
        None => super::ROOT,
        Some(word) => match word.as_str().and_then(stage::lane_name) {
            Some(valid) => valid,
            None => {
                tracing::warn!("browser agent rejected unknown lane");
                return Err(invalid());
            }
        },
    }
    .to_owned();
    if packet["health"] == true {
        let available = desktop_ready().await;
        let status = Status::new(available, *activity.window.borrow());
        return stream.write_all(&serde_json::to_vec(&status)?).await;
    }
    if packet.get("sound") == Some(&Value::Bool(true)) {
        if lane == stage::FILES_LANE {
            return Err(invalid());
        }
        return capture(stream, activity.window.subscribe(), lane).await;
    }
    if packet.get("watch") == Some(&Value::Bool(true)) {
        return watch_socket(stream, send).await;
    }
    let answer = answer(packet, lane, send, activity).await?;
    timeout(Duration::from_secs(5), stream.write_all(&serde_json::to_vec(&answer)?)).await?
}

async fn answer(packet: Value, lane: String, send: mpsc::Sender<Work>, activity: Activity) -> io::Result<Value> {
    let value = if let Some(request) = packet.get("privacy") {
        let (reply, done) = oneshot::channel();
        send.try_send(Work::Privacy(serde_json::from_value(request.clone())?, reply)).map_err(|_| invalid())?;
        done.await.map_err(|_| invalid())?
    } else if let Some(action) = packet.get("view") {
        let gesture = serde_json::from_value(action.clone())?;
        let (reply, done) = oneshot::channel();
        send.try_send(Work::View(lane, gesture, reply)).map_err(|_| invalid())?;
        done.await.map_err(|_| invalid())?
    } else if packet.get("status") == Some(&Value::Bool(true)) {
        status(&lane, &activity).await?
    } else if packet.get("tabs") == Some(&Value::Bool(true)) {
        json!({"ok":true,"tabs":stage().list(),"memory":memory()})
    } else {
        transport(&packet, &activity, send, lane).await?
    };
    Ok(value)
}

/// What a lane's root tells the trunk. A tab's state comes from the tab strip, never from the page.
async fn status(lane: &str, activity: &Activity) -> io::Result<Value> {
    let open = *activity.window.borrow() == Window::Open;
    if let Some(word) = super::quiet_seek::reported(lane) {
        return Ok(json!(word));
    }
    if stage().routed {
        if open {
            super::native::refresh().await;
        }
        return Ok(json!(if open { stage().status(lane, Instant::now()) } else { "nothing" }));
    }
    let sample = if open && lane == super::ROOT { media("status").await? } else { Vec::new() };
    Ok(json!(match sample.as_slice() {
        b"Playing\n" => "playing",
        b"Paused\n" => "paused",
        _ => "nothing",
    }))
}

/// The browser container's own memory, as its control group counts it, in megabytes.
fn memory() -> Value {
    let read = |name: &str| std::fs::read_to_string(format!("/sys/fs/cgroup/{name}")).ok();
    let number = |text: Option<String>| text.and_then(|t| t.trim().parse::<u64>().ok());
    let idle_files = read("memory.stat").and_then(|stat| stat.lines().find_map(|line| line.strip_prefix("inactive_file ")?.trim().parse::<u64>().ok()));
    let used = number(read("memory.current")).map(|bytes| bytes.saturating_sub(idle_files.unwrap_or(0)) >> 20);
    json!({"used_mb":used,"limit_mb":number(read("memory.max")).map(|bytes| bytes >> 20)})
}

async fn transport(packet: &Value, activity: &Activity, send: mpsc::Sender<Work>, lane: String) -> io::Result<Value> {
    let play = match packet["media"].as_str() {
        Some("play") => true,
        Some("pause") => false,
        _ => return Err(invalid()),
    };
    if play && *activity.window.borrow() != Window::Open {
        let (reply, done) = oneshot::channel();
        send.try_send(Work::Wake(reply)).map_err(|_| invalid())?;
        if done.await.map_err(|_| invalid())? != true {
            return Ok(json!(false));
        }
    }
    if *activity.window.borrow() != Window::Open {
        return Ok(json!(false));
    }
    let (reply, done) = oneshot::channel();
    send.try_send(Work::Media(lane, play, reply)).map_err(|_| invalid())?;
    done.await.map_err(|_| invalid())
}

async fn watch_socket(mut stream: UnixStream, send: mpsc::Sender<Work>) -> io::Result<()> {
    let (output, mut lines) = mpsc::channel(128);
    send.try_send(Work::Watch(output)).map_err(|_| invalid())?;
    let mut end = [0; 1];
    loop {
        let line = tokio::select! {
            result = stream.read(&mut end) => { result?; break; }
            line = lines.recv() => match line { Some(line) => line, None => break }
        };
        timeout(Duration::from_secs(2), stream.write_all(format!("{line}\n").as_bytes())).await??;
    }
    Ok(())
}

/// A read-only operator command inside the browser container. Only classified events cross the socket.
pub async fn watch_playback() -> io::Result<()> {
    let mut stream = UnixStream::connect(SOCKET).await?;
    stream.write_all(b"{\"watch\":true}\n").await?;
    let mut lines = BufReader::new(stream).lines();
    let mut received = false;
    while let Some(line) = lines.next_line().await? {
        received = true;
        crate::cli::say(&line);
    }
    if !received {
        return Err(io::Error::other("capture unavailable"));
    }
    Ok(())
}

pub(super) async fn media(word: &str) -> io::Result<Vec<u8>> {
    // The media keys go to whichever tab played last. A command is sent only when that is the
    // tab being acted on, so that one title's pause can never stop another.
    if word != "status" && !super::native::reaches_active().await {
        return Err(invalid());
    }
    let out =
        timeout(Duration::from_secs(2), Command::new("playerctl").arg(word).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output()).await??;
    if word != "status" && !out.status.success() {
        return Err(io::Error::other("The player did not accept the media command."));
    }
    Ok(out.stdout)
}

/// Whether a lane has nothing playing, so that an address may be opened in it.
async fn lane_idle(lane: &str) -> io::Result<bool> {
    if stage().routed {
        super::native::refresh().await;
        return Ok(!stage().plays(lane));
    }
    idle_player().await
}

async fn idle_player() -> io::Result<bool> {
    let check = Command::new("playerctl").args(["--all-players", "status"]).stdin(Stdio::null()).kill_on_drop(true).output();
    let result = timeout(Duration::from_secs(2), check).await??;
    if !result.status.success() {
        return Ok(result.stderr.starts_with(b"No players found"));
    }
    let statuses = std::str::from_utf8(&result.stdout).map_err(|_| invalid())?;
    Ok(!statuses.trim().is_empty() && statuses.lines().all(|line| matches!(line, "Paused" | "Stopped")))
}

async fn desktop_ready() -> bool {
    let display = tokio::task::spawn_blocking(|| x11rb::connect(None).is_ok());
    let sink = Command::new("pactl").args(["get-source-mute", "opry.monitor"]).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn();
    let Ok(mut sink) = sink else { return false };
    timeout(Duration::from_secs(2), async {
        let (display, sink, bus) = tokio::join!(display, sink.wait(), idle_player());
        display.unwrap_or(false) && sink.is_ok_and(|s| s.success()) && bus.is_ok()
    })
    .await
    .unwrap_or(false)
}

/// Whether a lane has a tab whose sound could be wanted.
fn lane_live(lane: &str) -> bool {
    let mut stage = stage();
    if stage.routed { stage.of_lane(lane).is_some() } else { lane == super::ROOT }
}

async fn capture(mut socket: UnixStream, mut window: tokio::sync::watch::Receiver<Window>, lane: String) -> io::Result<()> {
    loop {
        if *window.borrow_and_update() == Window::Open && lane_live(&lane) {
            audio(&mut socket, &mut window, &lane).await?;
        } else {
            let bound = stage::notified();
            tokio::pin!(bound);
            if *window.borrow_and_update() == Window::Open && lane_live(&lane) {
                continue;
            }
            tokio::select! {
                changed = window.changed() => changed.map_err(|_| invalid())?,
                () = &mut bound => {}
                () = tokio::time::sleep(Duration::from_millis(400)) => {}
                // An idle trunk sends no bytes and may disconnect.
                byte = socket.read_u8() => { byte?; return Err(invalid()); }
            }
        }
    }
}

async fn audio(socket: &mut UnixStream, window: &mut tokio::sync::watch::Receiver<Window>, lane: &str) -> io::Result<()> {
    let routed = stage().routed;
    if routed {
        stage::ensure_sink(lane).await?;
    }
    let device = format!("--device={}.monitor", if routed { stage::sink(lane) } else { stage::PARKING.to_owned() });
    let mut process = Command::new("parec")
        .args([device.as_str(), "--raw", "--format=s16le", "--rate=44100", "--channels=2", "--latency-msec=40", "--process-time-msec=20"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut pcm = process.stdout.take().ok_or_else(invalid)?;
    let mut buf = [0; 3528];
    while *window.borrow_and_update() == Window::Open && lane_live(lane) {
        if pcm.read_exact(&mut buf).await.is_err() {
            return Ok(());
        }
        // Only one short block may be in flight. Allow brief X11/CPU jitter without dropping the root.
        timeout(Duration::from_millis(1500), async {
            socket.write_u16_le(buf.len() as u16).await?;
            socket.write_all(&buf).await?;
            if socket.read_u8().await? != 1 {
                return Err(invalid());
            }
            Ok(())
        })
        .await??;
    }
    Ok(())
}
