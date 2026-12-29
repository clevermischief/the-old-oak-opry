//! Chromium speaks NUL-terminated JSON on inherited descriptors. One worker owns both ends.
use super::diagnostics::{Watch, feature};
use serde_json::{Value, json};
use std::{io, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

pub(super) struct Pipe {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
    session: String,
    target: String,
    watch: Option<Watch>,
}

#[track_caller]
pub(super) fn invalid() -> io::Error {
    // Where a gesture was refused, for whoever reads the agent's log at debug level. Never what was on the page.
    tracing::debug!(at = %std::panic::Location::caller(), "refused");
    io::Error::new(io::ErrorKind::InvalidInput, "browser action unavailable")
}

impl Pipe {
    pub async fn launch() -> io::Result<(Self, Child)> {
        let mut child =
            Command::new("sh").arg("/opt/opry/chromium.sh").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
        let input = child.stdin.take().ok_or_else(invalid)?;
        let output = BufReader::new(child.stdout.take().ok_or_else(invalid)?);
        let mut pipe = Self { input, output, id: 0, session: String::new(), target: String::new(), watch: None };
        for _ in 0..30 {
            if pipe.select_page().await.is_ok() {
                return Ok((pipe, child));
            }
            if child.try_wait()?.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(io::Error::other("browser did not open its page"))
    }

    pub async fn select_page(&mut self) -> io::Result<bool> {
        let listing = self.exchange("Target.getTargets", json!({}), false).await?;
        let mut pages = listing["targetInfos"].as_array().ok_or_else(invalid)?.iter().filter(|v| v["type"] == "page");
        let target = pages
            .clone()
            .find(|p| p["openerId"].as_str() == Some(self.target.as_str()))
            .or_else(|| pages.clone().find(|p| p["targetId"] == self.target))
            .or_else(|| pages.next())
            .and_then(|p| p["targetId"].as_str())
            .ok_or_else(invalid)?;
        if target == self.target {
            return Ok(false);
        }
        if !self.session.is_empty() {
            let _ = self.exchange("Target.detachFromTarget", json!({"sessionId":self.session}), false).await;
        }
        let reply = self.exchange("Target.attachToTarget", json!({"targetId":target,"flatten":true}), false).await?;
        self.session = reply["sessionId"].as_str().ok_or_else(invalid)?.into();
        self.target = target.into();
        self.call("Page.bringToFront", json!({})).await?;
        if self.watch.is_some() {
            self.detach_watch().await?;
            self.attach_watch().await?;
        }
        Ok(true)
    }

    pub async fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.exchange(method, params, true).await
    }

    pub async fn close(&mut self) -> io::Result<Value> {
        self.exchange("Browser.close", json!({}), false).await
    }

    async fn exchange(&mut self, method: &str, params: Value, page: bool) -> io::Result<Value> {
        self.exchange_session(method, params, page.then(|| self.session.clone())).await
    }

    async fn exchange_session(&mut self, method: &str, params: Value, session: Option<String>) -> io::Result<Value> {
        self.id += 1;
        let mut msg = json!({"id":self.id,"method":method,"params":params});
        if let Some(session) = session {
            msg["sessionId"] = json!(session);
        }
        let mut raw = serde_json::to_vec(&msg)?;
        raw.push(0);
        timeout(Duration::from_secs(6), async {
            self.input.write_all(&raw).await?;
            loop {
                let Some(data) = self.read_message().await? else {
                    continue;
                };
                if data["id"] == self.id {
                    return data.get("result").cloned().ok_or_else(invalid);
                }
                if let Some(watch) = &mut self.watch {
                    watch.observe(&data);
                }
            }
        })
        .await?
    }

    async fn read_message(&mut self) -> io::Result<Option<Value>> {
        let mut reply = Vec::new();
        let mut oversized = false;
        loop {
            let bytes = self.output.fill_buf().await?;
            if bytes.is_empty() {
                return Err(io::Error::other("browser pipe closed"));
            }
            let end = bytes.iter().position(|&b| b == 0);
            let n = end.unwrap_or(bytes.len());
            oversized |= reply.len() + n > 8_000_000;
            if !oversized {
                reply.extend_from_slice(&bytes[..n]);
            }
            self.output.consume(n + usize::from(end.is_some()));
            if end.is_some() {
                return if oversized { Ok(None) } else { Ok(Some(serde_json::from_slice(&reply)?)) };
            }
        }
    }

    pub fn watching(&self) -> bool {
        self.watch.is_some()
    }

    pub async fn start_watch(&mut self, output: tokio::sync::mpsc::Sender<String>) -> io::Result<()> {
        if self.watch.is_some() {
            let _ = output.try_send("A playback capture is already running.".into());
            return Ok(());
        }
        self.watch = Some(Watch::new(output));
        if let Err(err) = self.attach_watch().await {
            self.detach_watch().await?;
            if let Some(watch) = self.watch.take() {
                watch.send("Capture could not attach.");
            }
            if err.kind() != io::ErrorKind::InvalidInput {
                return Err(err);
            }
        }
        Ok(())
    }

    async fn attach_watch(&mut self) -> io::Result<()> {
        let info = self.exchange("SystemInfo.getInfo", json!({}), false).await?;
        let gpu = &info["gpu"]["featureStatus"];
        let reply = self.exchange("Target.attachToTarget", json!({"targetId":self.target,"flatten":true}), false).await?;
        let session = reply["sessionId"].as_str().ok_or_else(invalid)?.to_owned();
        let watch = self.watch.as_mut().ok_or_else(invalid)?;
        watch.session.clone_from(&session);
        watch.send(&format!("WebGL {}, WebGL2 {}, video decode {}", feature(&gpu["webgl"]), feature(&gpu["webgl2"]), feature(&gpu["video_decode"])));
        for domain in ["Inspector", "Console", "Log", "Media", "Network"] {
            let params = if domain == "Network" { json!({"maxTotalBufferSize":0,"maxResourceBufferSize":0,"maxPostDataSize":0}) } else { json!({}) };
            if let Err(err) = self.exchange_session(&format!("{domain}.enable"), params, Some(session.clone())).await {
                if err.kind() != io::ErrorKind::InvalidInput {
                    return Err(err);
                }
                self.watch.as_ref().ok_or_else(invalid)?.send(&format!("{domain} diagnostics unavailable"));
            }
        }
        let watch = self.watch.as_mut().ok_or_else(invalid)?;
        watch.flush();
        watch.send("Capture ready. Earlier observations can include browser history from this tab.");
        Ok(())
    }

    async fn detach_watch(&mut self) -> io::Result<()> {
        let session = self.watch.as_mut().map(|w| std::mem::take(&mut w.session)).unwrap_or_default();
        if !session.is_empty() {
            match self.exchange("Target.detachFromTarget", json!({"sessionId":session}), false).await {
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => (),
                result => {
                    result?;
                }
            }
        }
        Ok(())
    }

    pub async fn tick_watch(&mut self) -> io::Result<()> {
        // The round trip drains events even if the user closes the view or switches to a still.
        self.exchange("Browser.getVersion", json!({}), false).await?;
        let watch = self.watch.as_mut().ok_or_else(invalid)?;
        watch.flush();
        if watch.finished() {
            watch.send("Capture finished.");
            self.detach_watch().await?;
            self.watch = None;
        }
        Ok(())
    }
}
