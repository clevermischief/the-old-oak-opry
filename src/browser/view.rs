//! Phone gestures expressed in CSS pixels. Screenshots and typed text live for one request.
use super::{
    Gesture,
    cdp::{Pipe, invalid},
    fields::Fields,
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::sleep;

pub(super) const FIXTURE: &str = "file:///opt/opry/fixture.html";

pub(super) struct View {
    pub pipe: Pipe,
    frame: u64,
    width: u32,
    height: u32,
    top: f64,
    document: String,
    fields: Fields,
    next_edit: u64,
}

impl View {
    pub fn new(pipe: Pipe) -> io::Result<Self> {
        let seed = u64::from(getrandom::u32().map_err(io::Error::other)?) << 16;
        Ok(Self { pipe, frame: seed, width: 0, height: 0, top: 0.0, document: String::new(), fields: Fields::default(), next_edit: seed })
    }

    pub async fn gesture(&mut self, action: Gesture) -> io::Result<Value> {
        if self.pipe.select_page().await? {
            self.frame += 1;
            self.width = 0;
            self.fields = Fields::default();
        }
        match action {
            Gesture::Picture { width, height, live } => return self.picture(width, height, live).await,
            Gesture::Focus { x, y, frame, field } => {
                self.check_frame(frame).await?;
                self.fields.blur();
                self.tap(x, y + self.top).await?;
                self.next_edit += 1;
                return self.fields.begin(&mut self.pipe, field, self.next_edit).await;
            }
            Gesture::Text { text, edit } if text.len() <= 8192 => {
                self.check_edit(edit).await?;
                self.pipe.call("Input.insertText", json!({"text":text})).await?;
                return Ok(json!({"ok":true}));
            }
            Gesture::Key { key, edit: Some(edit) } => {
                self.check_edit(edit).await?;
                self.key(&key).await?;
                return Ok(json!({"ok":true}));
            }
            other => self.page_action(other).await?,
        }
        self.fields.blur();
        self.frame += 1;
        Ok(json!({"ok":true}))
    }

    async fn page_action(&mut self, action: Gesture) -> io::Result<()> {
        match action {
            Gesture::Tap { x, y, frame } => {
                self.check_frame(frame).await?;
                self.tap(x, y + self.top).await?;
            }
            Gesture::Scroll { delta } => self.wheel(f64::from(delta.clamp(-4000, 4000))).await?,
            Gesture::Key { key, edit: None } if matches!(key.as_str(), "Tab" | "Enter" | "Escape") => self.key(&key).await?,
            Gesture::Open { address } if web_address(&address) => self.navigate(&address).await?,
            Gesture::Fixture => self.navigate(FIXTURE).await?,
            Gesture::Reload => {
                self.pipe.call("Page.reload", json!({})).await?;
            }
            Gesture::Back => self.back().await?,
            _ => return Err(invalid()),
        }
        Ok(())
    }

    async fn picture(&mut self, width: u32, height: u32, live: bool) -> io::Result<Value> {
        let (width, height) = (width.clamp(280, 1280), height.clamp(280, 1600));
        if (width, height) != (self.width, self.height) {
            self.pipe.call("Emulation.setDeviceMetricsOverride", json!({"width":width,"height":height,"deviceScaleFactor":1,"mobile":false})).await?;
            (self.width, self.height) = (width, height);
            self.frame += 1;
        }
        let page = self.main_frame().await?;
        let document = page["loaderId"].as_str().ok_or_else(invalid)?;
        if self.document != document {
            self.document = document.into();
            self.fields = Fields::default();
            self.frame += 1;
        }
        let layout = self.pipe.call("Page.getLayoutMetrics", json!({})).await?;
        let scroll = layout["cssVisualViewport"]["pageY"].as_f64().ok_or_else(invalid)?;
        let top = if live { scroll } else { 0.0 };
        let full = layout["cssContentSize"]["height"].as_f64().unwrap_or(f64::from(height));
        let extent = if live { f64::from(height) } else { full.clamp(1.0, 8192.0) };
        let params = if live {
            json!({"format":"jpeg","quality":55,"captureBeyondViewport":false})
        } else {
            json!({"format":"jpeg","quality":78,"captureBeyondViewport":true,"clip":{"x":0,"y":0,"width":width,"height":extent,"scale":1}})
        };
        let mut shot = self.pipe.call("Page.captureScreenshot", params).await?;
        let fields = match self.fields.picture(&mut self.pipe, scroll - top, extent).await {
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                self.fields = Fields::default();
                return Err(e);
            }
            result => result?,
        };
        if self.main_frame().await?["loaderId"] != document {
            return Err(invalid());
        }
        let origin = if page["url"] == FIXTURE { "Sound check" } else { page["securityOrigin"].as_str().unwrap_or("") };
        if self.top != top {
            self.frame += 1;
        }
        self.top = top;
        Ok(
            json!({"ok":true,"image":shot["data"].take(),"origin":origin,"frame":self.frame,"fields":fields,"width":width,"height":extent,"cropped":!live && full>extent}),
        )
    }

    async fn main_frame(&mut self) -> io::Result<Value> {
        let mut tree = self.pipe.call("Page.getFrameTree", json!({})).await?;
        Ok(tree["frameTree"]["frame"].take())
    }

    async fn check_frame(&mut self, frame: u64) -> io::Result<()> {
        if frame != self.frame || self.main_frame().await?["loaderId"] != self.document {
            return Err(invalid());
        }
        Ok(())
    }

    async fn check_edit(&mut self, edit: u64) -> io::Result<()> {
        if self.main_frame().await?["loaderId"] != self.document {
            return Err(invalid());
        }
        self.fields.check(&mut self.pipe, edit).await
    }

    async fn tap(&mut self, x: f64, y: f64) -> io::Result<()> {
        if !(0.0..f64::from(self.width)).contains(&x) || !y.is_finite() {
            return Err(invalid());
        }
        let mut top = self.offset().await?;
        if !(top..top + f64::from(self.height)).contains(&y) {
            self.wheel(y - top - f64::from(self.height) / 2.0).await?;
            top = self.offset().await?;
        }
        let local = y - top;
        if !(0.0..f64::from(self.height)).contains(&local) {
            return Err(invalid());
        }
        for kind in ["mousePressed", "mouseReleased"] {
            self.pipe.call("Input.dispatchMouseEvent", json!({"type":kind,"x":x,"y":local,"button":"left","clickCount":1})).await?;
        }
        Ok(())
    }

    async fn offset(&mut self) -> io::Result<f64> {
        let layout = self.pipe.call("Page.getLayoutMetrics", json!({})).await?;
        layout["cssVisualViewport"]["pageY"].as_f64().ok_or_else(invalid)
    }

    async fn wheel(&mut self, delta: f64) -> io::Result<()> {
        self.pipe.call("Input.dispatchMouseEvent", json!({"type":"mouseWheel","x":self.width/2,"y":self.height/2,"deltaX":0,"deltaY":delta})).await?;
        sleep(Duration::from_millis(100)).await;
        Ok(())
    }

    async fn key(&mut self, key: &str) -> io::Result<()> {
        let code = match key {
            "Enter" => 13,
            "Backspace" => 8,
            "Tab" => 9,
            "Escape" => 27,
            "Delete" => 46,
            "ArrowLeft" => 37,
            "ArrowUp" => 38,
            "ArrowRight" => 39,
            "ArrowDown" => 40,
            _ => return Err(invalid()),
        };
        let mut event = json!({"key":key,"code":key,"windowsVirtualKeyCode":code,"type":"rawKeyDown"});
        if key == "Enter" {
            event["type"] = json!("keyDown");
            event["text"] = json!("\r");
        }
        self.pipe.call("Input.dispatchKeyEvent", event).await?;
        self.pipe.call("Input.dispatchKeyEvent", json!({"type":"keyUp","key":key,"code":key,"windowsVirtualKeyCode":code})).await?;
        Ok(())
    }

    async fn navigate(&mut self, url: &str) -> io::Result<()> {
        let result = self.pipe.call("Page.navigate", json!({"url":url})).await?;
        if result.get("errorText").is_some() {
            return Err(invalid());
        }
        Ok(())
    }

    async fn back(&mut self) -> io::Result<()> {
        let history = self.pipe.call("Page.getNavigationHistory", json!({})).await?;
        let index = history["currentIndex"].as_u64().and_then(|n| n.checked_sub(1)).ok_or_else(invalid)?;
        let id = history["entries"][index as usize]["id"].as_i64().ok_or_else(invalid)?;
        self.pipe.call("Page.navigateToHistoryEntry", json!({"entryId":id})).await?;
        Ok(())
    }
}

pub(super) fn web_address(address: &str) -> bool {
    address.len() <= 8192
        && address
            .parse::<axum::http::Uri>()
            .ok()
            .is_some_and(|uri| matches!(uri.scheme_str(), Some("https" | "http")) && uri.host().is_some_and(|s| !s.is_empty()))
}
