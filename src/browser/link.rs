//! Only this trunk-side adapter has the add-on key. The agent shares a Unix socket.
use std::{io, time::Duration};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::{sleep, timeout};

use crate::rootlink::{Client, ControlReader, ControlWriter, StateLine};
use crate::secret::Key;
use crate::store::Kind;
use crate::trunk::{Command, RootState, Trunk};

/// A lane's address is the agent's socket, a bar, and the lane's name. The name goes inside the message.
async fn dial(address: &str, msg: &Value) -> io::Result<UnixStream> {
    let (path, lane) = address.split_once('|').map_or((address, None), |(path, lane)| (path, Some(lane)));
    let mut msg = msg.clone();
    if let (Some(lane), Some(fields)) = (lane, msg.as_object_mut()) {
        fields.insert("lane".to_owned(), json!(lane));
    }
    let mut stream = UnixStream::connect(path).await?;
    stream.write_all(msg.to_string().as_bytes()).await?;
    stream.write_all(b"\n").await?;
    Ok(stream)
}

fn picture(reply: &Value) -> bool {
    let Some(fields) = reply["fields"].as_array() else { return false };
    let coordinate = |v: &Value| v.as_f64().is_some_and(|x| x.abs() <= 1_000_000.0);
    let Some(row) = reply.as_object() else { return false };
    row.keys().all(|k| matches!(k.as_str(), "ok" | "width" | "height" | "frame" | "origin" | "fields" | "cropped" | "image"))
        && reply["width"].as_u64().is_some_and(|n| (1..=1280).contains(&n))
        && reply["height"].as_f64().is_some_and(|n| (1.0..=8192.0).contains(&n))
        && reply["frame"].is_u64()
        && reply["cropped"].is_boolean()
        && reply["origin"].as_str().is_some_and(|s| s.len() <= 1024)
        && reply["image"].as_str().is_some_and(|s| s.starts_with("/9j/") && s.len() <= 7_900_000)
        && fields.len() <= 256
        && fields.iter().all(|f| {
            f.as_object().is_some_and(|m| m.len() == 6)
                && f["id"].is_u64()
                && f["password"].is_boolean()
                && ["x", "y", "width", "height"].iter().all(|k| coordinate(&f[*k]))
        })
}

pub(super) async fn request(path: &str, msg: &Value) -> io::Result<Value> {
    let action = &msg["view"]["action"];
    let seconds = if action == "saved_books" && msg["view"]["scan"] == true {
        115
    } else if action == "seek_book" || action == "transfer" || action == "shelf_rows" || msg.get("privacy").is_some() {
        55
    } else if msg.get("view").is_some() || msg["media"] == "play" {
        32
    } else {
        9
    };
    timeout(Duration::from_secs(seconds), async {
        let mut data = Vec::new();
        let limit = if msg.get("view").is_some() { 8_000_000 } else { 64_000 };
        dial(path, msg).await?.take(limit + 1).read_to_end(&mut data).await?;
        if data.len() as u64 > limit {
            return Err(io::Error::other("browser reply too large"));
        }
        let reply: Value = serde_json::from_slice(&data).map_err(io::Error::other)?;
        if action == "picture" && reply["ok"] == true && reply["waiting"] != true && !picture(&reply) {
            return Err(io::Error::other("invalid browser picture"));
        }
        Ok(reply)
    })
    .await?
}

pub async fn supervise(trunk: Trunk, root: String, socket: String, addr: String, key: Key) {
    let link = Client { addr, root, key };
    loop {
        if trunk.snapshot().roots.iter().any(|r| r.id == link.root && r.kind == Kind::Browser) {
            let _ = session(&socket, &link, &trunk).await;
        }
        sleep(Duration::from_secs(1)).await;
    }
}

async fn session(socket: &str, link: &Client, trunk: &Trunk) -> io::Result<()> {
    let initial = state(socket, false).await?;
    let (reader, writer) = link.control(&[Command::Play, Command::Pause]).await?;
    let dest = link.sound().await?;
    let source = dial(socket, &json!({"sound":true})).await?;
    // Each task owns its entire connection. On any failure all three connections close.
    let result = tokio::select! {
        done = super::playback::serve(trunk,socket,&link.root) => done,
        done = commands(trunk, socket, &link.root, reader) => done,
        done = reports(socket, writer, initial, trunk, &link.root) => done,
        done = audio(source, dest) => done,
    };
    let _ = request(socket, &json!({"media":"pause"})).await;
    result
}

async fn audio(mut source: UnixStream, mut dest: tokio::net::tcp::OwnedWriteHalf) -> io::Result<()> {
    let mut block = [0; 3528];
    loop {
        let size = usize::from(source.read_u16_le().await?);
        let bytes =
            block.get_mut(..size).filter(|b| !b.is_empty() && b.len().is_multiple_of(4)).ok_or_else(|| io::Error::other("invalid browser sound block"))?;
        timeout(Duration::from_millis(1500), source.read_exact(bytes)).await??;
        timeout(Duration::from_millis(1500), dest.write_all(bytes)).await??;
        timeout(Duration::from_millis(1500), source.write_u8(1)).await??;
    }
}

async fn commands(trunk: &Trunk, socket: &str, root: &str, mut reader: ControlReader) -> io::Result<()> {
    let navigation = trunk.browser_navigation(root).map_err(io::Error::other)?;
    loop {
        let cmd = reader.next().await?;
        let _lock = navigation.read().await;
        if let Some((address, title)) = trunk.last_book(root) {
            let action = match cmd {
                Command::Play => Some(super::BookCommand::Play),
                Command::Pause => Some(super::BookCommand::Pause),
                _ => None,
            };
            if let Some(action) = action
                && scoped_command(socket, &address, &title, action).await
            {
                continue;
            }
        }
        // Absence of a native media session is a refused command. Keep the root connected.
        let _ = request(socket, &json!({"media":cmd})).await?;
    }
}

async fn scoped_command(socket: &str, address: &str, title: &str, cmd: super::BookCommand) -> bool {
    for _ in 0..3 {
        let Some(reply) = super::playback::transport(socket, address, title, cmd).await else { return true };
        if reply["matched"] != true {
            return crate::integrations::SavedBooks::for_address(address).is_some() || crate::integrations::SavedBooks::music_at(address).is_some();
        }
        if reply["pending"] != true {
            return true;
        }
        sleep(Duration::from_millis(150)).await;
    }
    true
}

async fn reports(socket: &str, mut writer: ControlWriter, mut current: RootState, trunk: &Trunk, root: &str) -> io::Result<()> {
    let navigation = trunk.browser_navigation(root).map_err(io::Error::other)?;
    let mut changes = trunk.subscribe();
    let mut last = None;
    loop {
        if Some(current) != last {
            writer.report(&StateLine { state: current, title: String::new(), artist: String::new() }).await?;
            last = Some(current);
        }
        let starting = trunk.selection(root).is_some_and(|s| s.current.is_none());
        let wait = Duration::from_millis(if starting { 100 } else { 250 });
        tokio::select! {
            () = sleep(wait) => {}
            _ = changes.changed(), if current != RootState::Playing => {}
        }
        let in_use = trunk.browser_has_listener(root) || navigation.try_read().is_err();
        current = state(socket, in_use).await?;
    }
}

async fn state(path: &str, in_use: bool) -> io::Result<RootState> {
    serde_json::from_value(request(path, &json!({"status":true,"in_use":in_use})).await?).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_require_known_fields_and_bounded_dimensions() {
        let mut frame = json!({"ok":true,"width":390,"height":600.0,"origin":"https://one.test","frame":1,"fields":[],"cropped":false,"image":"/9j/test"});
        assert!(picture(&frame));
        frame["height"] = json!(8193);
        assert!(!picture(&frame));
        frame["height"] = json!(600);
        frame["fields"] = json!([{"id":1,"password":true,"value":"extra"}]);
        assert!(!picture(&frame));
    }
}
