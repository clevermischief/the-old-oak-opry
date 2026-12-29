//! Move to a verified chapter, then seek its native audio. Preparation stays off the speaker stream.
use super::{
    Desk, book_player,
    book_seek::{self, position},
    contents,
    reader::Obj,
};
use crate::browser::{cdp::invalid, quiet_seek::QuietSeek, same_chapter_label};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::{sleep, timeout};

struct Player<'a> {
    desk: &'a Desk,
    addresses: &'a [String],
    title: &'a str,
    page: Obj,
}

impl Player<'_> {
    async fn check_page(&self) -> io::Result<()> {
        if book_player::named_page(&self.desk.reader, self.addresses, self.title).await? != self.page {
            return Err(invalid());
        }
        Ok(())
    }

    async fn state(&self) -> io::Result<Value> {
        self.check_page().await?;
        let s = book_player::report(&self.desk.reader, self.addresses, self.title).await?;
        if s["matched"] != true {
            return Err(invalid());
        }
        Ok(s)
    }

    async fn transport(&self, playing: bool) -> io::Result<Value> {
        let state = self.state().await?;
        if state["playing"] == playing {
            return Ok(state);
        }
        if state["visible_transport"] != true {
            return Err(invalid());
        }
        let reader = &self.desk.reader;
        let label = if playing { "Play" } else { "Pause" };
        let mut found = None;
        for node in super::catalog::nodes(reader, &self.page, &[43]).await? {
            if reader.name(&node).await?.eq_ignore_ascii_case(label) && found.replace(node).is_some() {
                return Err(invalid());
            }
        }
        let btn = found.ok_or_else(invalid)?;
        self.check_page().await?;
        if !reader.name(&btn).await?.eq_ignore_ascii_case(label) || !reader.ask::<_, bool>(&btn, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
            return Err(invalid());
        }
        for _ in 0..16 {
            sleep(Duration::from_millis(80)).await;
            let s = self.state().await?;
            if s["playing"] == playing {
                return Ok(s);
            }
        }
        Err(invalid())
    }

    async fn until_segment(&self, after: Option<i64>) -> io::Result<()> {
        self.transport(true).await?;
        for _ in 0..50 {
            sleep(Duration::from_millis(100)).await;
            let s = self.state().await?;
            if let Some((first, _)) = book_seek::bounds(&s).await
                && after.is_none_or(|old| first > old + 2)
            {
                return Ok(());
            }
        }
        Err(invalid())
    }

    async fn local(&self, dest: u32) -> io::Result<bool> {
        self.check_page().await?;
        match book_seek::local(&self.desk.reader, self.addresses, self.title, dest).await? {
            None => Ok(false),
            Some(v) if v["confirmed"] == true => Ok(true),
            Some(_) => Err(invalid()),
        }
    }

    async fn position_in_chapter(&self, dest: u32) -> io::Result<()> {
        loop {
            let s = self.transport(false).await?;
            if position(&s) == Some(dest) || self.local(dest).await? {
                return Ok(());
            }
            match book_seek::bounds(&s).await {
                None => self.until_segment(None).await?,
                Some((first, last)) if i64::from(dest) > last => {
                    let edge = u32::try_from((last - 1).max(first)).map_err(|_| invalid())?;
                    if !self.local(edge).await? {
                        return Err(invalid());
                    }
                    self.until_segment(Some(first)).await?;
                }
                _ => return Err(invalid()),
            }
        }
    }

    async fn move_to(&self, dest: u32, playing: bool) -> io::Result<Value> {
        contents::dismiss(self.desk, &self.page, self.addresses, self.title).await?;
        self.transport(false).await?;
        if !self.local(dest).await? {
            let chapter = contents::choose(self.desk, self.addresses, self.title, dest).await?;
            let mut landed = false;
            for _ in 0..18 {
                sleep(Duration::from_millis(90)).await;
                if let Ok(s) = self.state().await
                    && s["chapter"].as_str().is_some_and(|name| same_chapter_label(name, &chapter.label))
                    && position(&s).is_some_and(|p| p.abs_diff(chapter.start_seconds) <= 2)
                {
                    landed = true;
                    break;
                }
            }
            if !landed {
                return Err(invalid());
            }
            self.position_in_chapter(dest).await?;
        }
        let paused = self.state().await?;
        if paused["playing"] != false || position(&paused) != Some(dest) {
            return Err(invalid());
        }
        let result = self.transport(playing).await?;
        if !position(&result).is_some_and(|p| p.abs_diff(dest) <= if playing { 2 } else { 0 }) {
            return Err(invalid());
        }
        Ok(book_seek::confirmed(&result))
    }
}

pub(super) async fn jump(desk: &Desk, addresses: &[String], title: &str, initial: &Value, dest: u32) -> io::Result<Value> {
    let before = position(initial).ok_or_else(invalid)?;
    let playing = initial["playing"].as_bool().ok_or_else(invalid)?;
    let page = book_player::named_page(&desk.reader, addresses, title).await?;
    let player = Player { desk, addresses, title, page };
    let quiet = QuietSeek::begin(playing).await?;
    let attempt = timeout(Duration::from_secs(21), player.move_to(dest, playing)).await;
    let result = if let Ok(Ok(confirmed)) = attempt {
        confirmed
    } else if matches!(timeout(Duration::from_secs(18), player.move_to(before, playing)).await, Ok(Ok(_))) {
        json!({"ok":true,"confirmed":false,"restored":true})
    } else {
        // If the recorder is still running and its pause cannot be verified, the agent exits
        // with capture muted. Closing the dedicated browser also stops its player.
        player.transport(false).await.map_err(|_| io::Error::other("could not stop browser preparation"))?;
        json!({"ok":true,"confirmed":false})
    };
    quiet.finish().await?;
    Ok(result)
}
