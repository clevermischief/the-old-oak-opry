use super::{Action, Input, Library, Playhead, Session, invalid};
use crate::{direct::music::Song, lock, trunk::Error};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Copy, Default, PartialEq, Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Repeat {
    #[default]
    Off,
    Selection,
    Track,
}

pub(super) struct Queue {
    songs: Vec<Song>,
    order: Vec<usize>,
    cursor: usize,
    shuffle: bool,
    repeat: Repeat,
}
impl Queue {
    fn new(songs: Vec<Song>) -> Result<Self, Error> {
        if songs.is_empty() {
            return Err(Error::Cannot("This selection has no tracks.".into()));
        }
        Ok(Self { order: (0..songs.len()).collect(), songs, cursor: 0, shuffle: false, repeat: Repeat::Off })
    }
    fn current(&self) -> usize {
        self.order[self.cursor]
    }
    /// The song that is playing: its place in the selection, counted from zero, and its title.
    pub(super) fn playing(&self) -> (usize, String) {
        let index = self.current();
        (index, self.songs[index].title.clone())
    }
    pub(super) fn view(&self) -> Value {
        json!({"tracks":self.songs.iter().map(|s|&s.title).collect::<Vec<_>>(),"index":self.current(),"shuffle":self.shuffle,"repeat":self.repeat})
    }
    fn pick(&mut self, index: usize) -> Result<(), Error> {
        self.cursor = self.order.iter().position(|i| *i == index).ok_or_else(invalid)?;
        Ok(())
    }
    fn shuffled(&mut self, enabled: bool) -> Result<(), Error> {
        if enabled == self.shuffle {
            return Ok(());
        }
        let current = self.current();
        let mut order: Vec<_> = (0..self.songs.len()).collect();
        if enabled {
            order.swap(0, current);
            for end in (2..order.len()).rev() {
                let j = 1 + (getrandom::u64().map_err(|_| invalid())? % end as u64) as usize;
                order.swap(end, j);
            }
        }
        self.order = order;
        self.shuffle = enabled;
        self.pick(current)
    }
    fn advance(&mut self, automatic: bool) -> bool {
        if automatic && self.repeat == Repeat::Track {
            return true;
        }
        if self.cursor + 1 < self.order.len() {
            self.cursor += 1;
            return true;
        }
        if self.repeat == Repeat::Selection {
            self.cursor = 0;
            return true;
        }
        false
    }
    fn navigate(&mut self, seek: crate::browser::SeekTarget) -> Result<(), Error> {
        use crate::browser::SeekTarget::*;
        match seek {
            NextChapter => {
                self.advance(false);
                Ok(())
            }
            PreviousChapter => {
                self.cursor = self.cursor.saturating_sub(1);
                Ok(())
            }
            Chapter { number, seconds: 0 } => self.pick(number.checked_sub(1).ok_or_else(invalid)? as usize),
            _ => Err(Error::Cannot("Choose a track in this music selection.".into())),
        }
    }
}
impl Session {
    pub(super) fn music_action(&self, p: &mut Playhead, action: Action) -> Result<(), Error> {
        match action {
            Action::Stop => p.stop = true,
            Action::Pause => p.paused = true,
            Action::Play => p.paused = false,
            action => {
                let mut queue = lock(&self.queue);
                let Some(q) = queue.as_mut() else {
                    if let Action::Navigate(s) = action {
                        *lock(&self.starting) = Some((super::Request::Seek(s), false));
                        return Ok(());
                    }
                    return Err(Error::Cannot("The track list is still opening.".into()));
                };
                match action {
                    Action::Track(i) => q.pick(i)?,
                    Action::Next => {
                        if !q.advance(false) {
                            return Ok(());
                        }
                    }
                    Action::Previous => q.cursor = q.cursor.saturating_sub(1),
                    Action::Navigate(s) => q.navigate(s)?,
                    Action::Shuffle(on) => return q.shuffled(on),
                    Action::Repeat(mode) => {
                        q.repeat = mode;
                        return Ok(());
                    }
                    _ => return Err(Error::Invalid("Unsupported music control.".into())),
                }
                p.position = 0.0;
                p.duration = q.songs[q.current()].seconds.map(f64::from).unwrap_or_default();
            }
        }
        p.generation += 1;
        self.changed.send_replace(p.generation);
        Ok(())
    }
    pub(super) async fn play_music(&self, lib: &Library) -> Result<(), Error> {
        let selection = lib.selection(&self.target.item).await?;
        let tracks = selection.songs.iter().map(|s| s.id.clone()).collect();
        let mut queue = Queue::new(selection.songs)?;
        let input = Input::new(lib.clone(), tracks).await?;
        {
            let mut p = lock(&self.state);
            if let Some((super::Request::Seek(target), _)) = lock(&self.starting).take() {
                queue.navigate(target)?;
            }
            p.duration = queue.songs[queue.current()].seconds.map(f64::from).unwrap_or_default();
            *lock(&self.queue) = Some(queue);
        }
        let mut changes = self.changed.subscribe();
        loop {
            changes.borrow_and_update();
            let (p, index) = {
                let p = lock(&self.state);
                (*p, lock(&self.queue).as_ref().ok_or_else(invalid)?.current())
            };
            if p.stop {
                break;
            }
            if self.sound.receiver_count() == 0 {
                if !self.wait_for_listener().await {
                    break;
                }
                continue;
            }
            if p.paused {
                let _ = self.sound.send(self.silence());
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let reader = crate::direct::playback::decode(&format!("{}{index}", input.base), p.position, 1.0).await?;
            if self.track(reader, (p, f64::MAX), &mut changes, None).await? && !self.next_after(p.generation)? {
                break;
            }
        }
        Ok(())
    }
    fn next_after(&self, generation: u64) -> Result<bool, Error> {
        let mut p = lock(&self.state);
        if p.generation != generation {
            return Ok(true);
        }
        let mut queue = lock(&self.queue);
        let q = queue.as_mut().ok_or_else(invalid)?;
        if !q.advance(true) {
            p.stop = true;
            return Ok(false);
        }
        p.position = 0.0;
        p.duration = q.songs[q.current()].seconds.map(f64::from).unwrap_or_default();
        Ok(true)
    }
}
