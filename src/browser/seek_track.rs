//! Apply a qualified seek to the identified recording, then serve its ordinary title branch.
use super::{BookCommand, Gesture, SeekTarget, forward};
use crate::trunk::{Error, Listener, RemoteRequest};
use std::{sync::Arc, time::Duration};
use tokio::sync::oneshot;

type Reply = oneshot::Sender<Result<Listener, Error>>;

pub(crate) fn seek_track(target: RemoteRequest, socket: Arc<str>, seek: SeekTarget) -> oneshot::Receiver<Result<Listener, Error>> {
    let (reply, result) = oneshot::channel();
    tokio::spawn(run(target, socket, seek, reply));
    result
}

async fn run(target: RemoteRequest, socket: Arc<str>, seek: SeekTarget, mut reply: Reply) {
    tokio::select! {()=tokio::time::sleep(target.qualification_wait())=>(),()=reply.closed()=>return}
    let navigation = match target.navigation() {
        Ok(navigation) => navigation,
        Err(error) => {
            let _ = reply.send(Err(error));
            return;
        }
    };
    let _lock = tokio::select! {lock=navigation.write()=>lock,()=reply.closed()=>return};
    if reply.is_closed() {
        return;
    }
    let result = apply(&target, &socket, seek, &reply).await;
    let _ = reply.send(result);
}

async fn apply(target: &RemoteRequest, socket: &str, seek: SeekTarget, reply: &Reply) -> Result<Listener, Error> {
    let Some((title, addresses)) = target.begin_seek(seek)? else {
        return target.listen_after_seek(None);
    };
    let address = locate(socket, &title, &addresses, reply).await.ok_or_else(unavailable)?;
    if reply.is_closed() {
        return Err(Error::Closed);
    }
    // Once sent, finish verification even if the speaker leaves. A retry cannot send it again.
    let before_seek = || {
        if reply.is_closed() {
            return Err(Error::Closed);
        }
        target.mark_seek_sent(seek)
    };
    super::seeking::perform(socket, target.recording(), (&title, std::slice::from_ref(&address)), seek, before_seek).await?;
    target.seek_confirmed(seek);
    if reply.is_closed() {
        return Err(Error::Closed);
    }
    target.listen_after_seek(Some(&address))
}

fn unavailable() -> Error {
    Error::Cannot("The player could not confirm the seek.".into())
}

async fn locate(socket: &str, title: &str, addresses: &[String], reply: &Reply) -> Option<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(22);
    for address in addresses {
        if reply.is_closed() || tokio::time::Instant::now() >= deadline {
            return None;
        }
        if identified(socket, address, title).await.is_some() {
            return Some(address.clone());
        }
    }
    // The remembered page may have been replaced. Reopen only a currently available copy.
    for address in addresses {
        if reply.is_closed() || tokio::time::Instant::now() >= deadline {
            return None;
        }
        if forward(socket, &Gesture::CatalogOpen { address: address.clone() }).await.is_err() {
            return None;
        }
        for _ in 0..20 {
            if let Some(playing) = identified(socket, address, title).await {
                if playing && !pause_opened(socket, address, title).await {
                    return None;
                }
                return Some(address.clone());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
    None
}

async fn pause_opened(socket: &str, address: &str, title: &str) -> bool {
    let pause = Gesture::ControlBook { addresses: vec![address.into()], title: title.into(), cmd: BookCommand::Pause };
    if !forward(socket, &pause).await.is_ok_and(|v| v["matched"] == true) {
        return false;
    }
    for _ in 0..10 {
        if identified(socket, address, title).await == Some(false) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn identified(socket: &str, address: &str, title: &str) -> Option<bool> {
    let state = forward(socket, &Gesture::BookAt { address: address.into(), title: title.into(), fresh: false }).await.ok()?;
    (state["matched"] == true && state["timing"]["scope"] == "book" && state["timing"]["position_seconds"].is_u64())
        .then(|| state["playing"].as_bool())
        .flatten()
}
