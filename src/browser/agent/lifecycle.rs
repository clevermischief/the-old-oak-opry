use super::{Driver, Gesture, Work, idle_player};
use crate::browser::TransferStep;
use crate::browser::stage::stage;
use crate::browser::status::Window;
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{
    process::Child,
    sync::{mpsc, watch},
    time::{Instant, timeout},
};

#[derive(Clone)]
pub(super) struct Activity {
    pub(super) window: watch::Sender<Window>,
    last_use: watch::Sender<Instant>,
}

impl Activity {
    pub(super) fn new() -> Self {
        Self { window: watch::channel(Window::Closed).0, last_use: watch::channel(Instant::now()).0 }
    }

    pub(super) fn touch(&self) {
        self.last_use.send_replace(Instant::now());
    }
}

pub(super) struct Desktop {
    privacy: Option<super::privacy::Journal>,
    session: Option<(Driver, Child)>,
    activity: Activity,
    /// Idle period before individual silent tabs are closed.
    idle: Duration,
    /// Idle period before the whole browser process sleeps (longer by default to avoid cold Chrome starts).
    sleep_after: Duration,
}

impl Desktop {
    pub(super) fn new(activity: Activity) -> io::Result<Self> {
        let explicit_idle = std::env::var("OPRY_BROWSER_IDLE_SECONDS").ok();
        let seconds = match &explicit_idle {
            Some(v) => v.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(super::invalid)?,
            None => 300,
        };
        let sleep_seconds = match std::env::var("OPRY_BROWSER_SLEEP_SECONDS") {
            Ok(v) => v.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(super::invalid)?,
            // Respect explicit OPRY_BROWSER_IDLE_SECONDS for sleep tests; otherwise keep Chrome warm for 30 min.
            Err(_) => {
                if explicit_idle.is_some() {
                    seconds
                } else {
                    seconds.max(1800)
                }
            }
        };
        let privacy = super::privacy::Journal::load().ok();
        Ok(Self { privacy, session: None, activity, idle: Duration::from_secs(seconds), sleep_after: Duration::from_secs(sleep_seconds) })
    }

    pub(super) async fn close(&mut self) {
        if let Some((driver, child)) = &mut self.session {
            self.activity.window.send_replace(Window::Closing);
            driver.close().await;
            if timeout(Duration::from_secs(5), child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
        }
        self.session = None;
        self.activity.window.send_replace(Window::Closed);
    }

    pub(super) async fn open(&mut self) -> io::Result<&mut Driver> {
        self.open_at(None).await
    }

    async fn open_at(&mut self, initial_url: Option<&str>) -> io::Result<&mut Driver> {
        self.activity.touch();
        if self.session.is_none() {
            self.privacy.as_mut().ok_or_else(super::invalid)?.opening()?;
            self.activity.window.send_replace(Window::Opening);
            match timeout(Duration::from_secs(22), Driver::launch_at(initial_url)).await {
                Ok(Ok(session)) => self.session = Some(session),
                _ => {
                    self.activity.window.send_replace(Window::Failed);
                    return Err(super::invalid());
                }
            }
            self.activity.window.send_replace(Window::Open);
        }
        self.session.as_mut().map(|(d, _)| d).ok_or_else(super::invalid)
    }

    async fn tick(&mut self) -> io::Result<()> {
        let Some((driver, child)) = &mut self.session else { return Ok(()) };
        if child.try_wait()?.is_some() {
            self.session = None;
            self.activity.window.send_replace(Window::Failed);
            return Ok(());
        }
        if driver.watching() {
            self.activity.touch();
            return driver.tick_watch().await;
        }
        if self.activity.last_use.borrow().elapsed() >= self.sleep_after {
            // The browser sleeps once nothing has been used or heard for the sleep period.
            let quiet = if stage().routed { !stage().heard_within(std::time::Instant::now(), self.sleep_after) } else { idle_player().await? };
            if quiet {
                self.close().await;
            } else {
                self.activity.touch();
            }
            return Ok(());
        }
        // Close idle content tabs after `self.idle` (5 min) while keeping the warm browser ready.
        let _ = driver.tend(self.idle).await;
        Ok(())
    }

    async fn view(&mut self, lane: &str, action: Gesture) -> io::Result<Value> {
        // What was asked of which lane. Never an address, a title or what was typed.
        if !matches!(action, Gesture::ViewPresent | Gesture::Picture { .. } | Gesture::BookAt { .. }) {
            let asked = serde_json::to_value(&action).ok().and_then(|value| value["action"].as_str().map(str::to_owned)).unwrap_or_default();
            let command = serde_json::to_value(&action).ok().and_then(|value| value["cmd"].as_str().map(str::to_owned)).unwrap_or_default();
            tracing::info!(lane, asked, command, "gesture");
        }
        if matches!(action, Gesture::ViewPresent) {
            self.activity.touch();
            // A parent is looking at the tab in front, so it is in use.
            if let Some(tab) = stage().showing() {
                tab.used = std::time::Instant::now();
            }
            return Ok(json!({"ok":true}));
        }
        if let Gesture::Transfer { step, .. } = &action {
            // Only its first step opens the browser. A file that is arriving keeps it awake.
            if self.session.is_none() && *step != TransferStep::Offer {
                return Ok(json!({"ok":false}));
            }
            self.activity.touch();
            if *step == TransferStep::Hold {
                return Ok(json!({"ok":true}));
            }
        }
        let passive = matches!(action, Gesture::InspectBook { .. } | Gesture::BookAt { .. } | Gesture::RetireBook { .. } | Gesture::Outline);
        if self.session.is_none() && passive {
            return Ok(json!({"ok":true,"matched":false,"gone":true}));
        }
        // Cold-launching directly on the target URL skips the fixture tab and a second desk.sh launch.
        if self.session.is_none()
            && let Gesture::Open { address } | Gesture::CatalogOpen { address } | Gesture::OpenIdle { address } = &action
            && crate::browser::view::web_address(address)
        {
            let driver = self.open_at(Some(address)).await?;
            if driver.claim_initial_tab(lane).await? {
                return Ok(json!({"ok":true}));
            }
        }
        if !passive {
            self.open().await?;
        }
        let (driver, _) = self.session.as_mut().ok_or_else(super::invalid)?;
        driver.gesture(lane, action).await
    }

    async fn privacy(&mut self, mut request: crate::browser::sites::Request) -> io::Result<Value> {
        if !std::env::var("OPRY_BROWSER_DRIVER").is_ok_and(|s| s == "desk") {
            return Err(super::invalid());
        }
        let open = self.session.is_some();
        request.execute &= !stage().heard_within(std::time::Instant::now(), Duration::from_secs(3));
        let journal = self.privacy.as_mut().ok_or_else(super::invalid)?;
        let job = journal.apply(&request, open)?;
        let report = json!(journal.report(&request, open));
        if let Some(domain) = job {
            self.close().await;
            let success = maintenance(&domain).await.inspect_err(|e| tracing::debug!(kind=?e.kind(), "site controls unavailable")).is_ok();
            self.privacy.as_mut().ok_or_else(super::invalid)?.finish(&domain, success)?;
        }
        Ok(report)
    }

    async fn tracked_view(&mut self, lane: &str, action: Gesture) -> io::Result<Value> {
        if matches!(action, Gesture::Open { .. } | Gesture::Tap { .. } | Gesture::Text { .. } | Gesture::Key { .. } | Gesture::Focus { .. }) {
            self.privacy.as_mut().ok_or_else(super::invalid)?.interaction()?;
        }
        if !self.privacy.as_ref().is_some_and(super::privacy::Journal::tracking) {
            return self.view(lane, action).await;
        }
        let mut playing = false;
        let address = match &action {
            Gesture::Open { address } => Some(address.clone()),
            Gesture::InspectBook { addresses, .. } => {
                playing = true;
                addresses.first().cloned()
            }
            Gesture::Tap { .. } | Gesture::Text { .. } | Gesture::Key { .. } | Gesture::Focus { .. } | Gesture::Scroll { .. } => match &self.session {
                Some((Driver::Desk(desk), _)) => desk.active_address().await,
                _ => None,
            },
            _ => None,
        };
        let answer = self.view(lane, action).await?;
        if let Some(address) = address
            && answer["ok"] == true
            && (!playing || (answer["matched"] == true && answer["playing"] == true))
        {
            self.privacy.as_mut().ok_or_else(super::invalid)?.touch(&address)?;
        }
        Ok(answer)
    }

    async fn privacy_request(&mut self, request: crate::browser::sites::Request, reply: super::Reply) -> io::Result<()> {
        let result = match self.privacy(request).await {
            Ok(report) => report,
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => json!({"conflict":true}),
            Err(e) => return Err(e),
        };
        let _ = reply.send(result);
        Ok(())
    }

    pub(super) async fn run(&mut self, mut recv: mpsc::Receiver<Work>) -> io::Result<u8> {
        let mut tick = tokio::time::interval(Duration::from_millis(600));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let work = tokio::select! {
                _ = tick.tick() => { self.tick().await?; continue; }
                next = recv.recv() => next,
            };
            match work {
                Some(Work::Privacy(request, reply)) => {
                    self.privacy_request(request, reply).await?;
                }
                Some(Work::View(_, Gesture::Wipe, reply)) => {
                    let _ = reply.send(json!({"ok":true}));
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    return Ok(75);
                }
                Some(Work::Media(lane, play, reply)) => {
                    let done = match self.session.as_mut() {
                        Some((driver, _)) => driver.media(&lane, play).await.unwrap_or(false),
                        None => false,
                    };
                    let _ = reply.send(json!(done));
                }
                Some(Work::View(lane, action, reply)) => {
                    if reply.is_closed() {
                        continue;
                    }
                    let value = match self.tracked_view(&lane, action).await {
                        Ok(value) => value,
                        Err(e) if e.kind() == io::ErrorKind::InvalidInput => json!({"ok":false}),
                        Err(e) => return Err(e),
                    };
                    let _ = reply.send(value);
                }
                Some(Work::Wake(reply)) => {
                    let _ = reply.send(json!(self.open().await.is_ok()));
                }
                Some(Work::Watch(output)) => self.open().await?.start_watch(output).await?,
                None => return Ok(0),
            }
        }
    }
}

async fn maintenance(domain: &str) -> io::Result<()> {
    let (mut desk, mut child) = timeout(Duration::from_secs(20), super::Desk::launch_at("about:blank")).await??;
    let result = desk.forget_site(domain).await;
    desk.leave();
    let stopped = timeout(Duration::from_secs(5), child.wait()).await??;
    if !stopped.success() {
        return Err(super::invalid());
    }
    result
}
