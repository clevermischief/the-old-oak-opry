//! A connected app's commands for a title the household browser plays. The title's own
//! player is asked through its tab, as the phone's book sheet asks it, and what it confirms
//! is the answer.
use super::{BookCommand, Door, Gesture, MusicControl, SeekTarget, Sockets, forward};
use crate::trunk::apps::Command;
use crate::trunk::{Error, Trunk};
use serde_json::Value;
use std::time::Duration;

/// How long a command waits for the tab while something else is being done in it.
const WAIT_FOR_TAB: Duration = Duration::from_secs(5);

/// What the player said to a speed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Rated {
    /// It plays at this speed now, in percent, and offers these speeds.
    Set { percent: u16, offered: Offered },
    /// It does not offer that speed.
    Outside,
}

/// The speeds a player offers, as far as it said.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Offered {
    Range { min: u16, max: u16, step: u16 },
    Choices(Vec<u16>),
    Unsaid,
}

/// The household browser, for the catalog door. Empty where there is none.
#[derive(Clone, Default)]
pub(crate) struct Controls(Option<Door>);

impl Controls {
    pub(crate) fn new(trunk: Trunk, sockets: Sockets) -> Self {
        Self(Some(Door::primary(trunk, sockets)))
    }

    /// Asks the player of the title started in `lane` with `token` to play at `percent`.
    pub(crate) async fn rate(&self, lane: &str, token: u64, percent: u16) -> Result<Rated, Error> {
        let door = self.0.as_ref().ok_or_else(|| Error::Cannot("This installation has no household browser.".into()))?.for_root(lane)?;
        let _lock = tokio::time::timeout(WAIT_FOR_TAB, door.navigation.write()).await.map_err(|_| Error::Cannot("The browser is busy.".into()))?;
        let id = door.trunk.lane_title(lane, token).ok_or_else(|| Error::NotFound("That listening session has ended.".into()))?;
        let (title, addresses) = door.trunk.player_addresses(&id)?;
        let result = forward(&door.socket, &Gesture::BookSpeed { addresses, title, percent: Some(percent) })
            .await
            .map_err(|_| Error::Cannot("The player could not confirm its speed.".into()))?;
        let rated = read(&result).ok_or_else(|| Error::Cannot("The player could not confirm its speed.".into()))?;
        if let Rated::Set { percent, .. } = rated {
            door.trunk.note_rate(lane, token, percent);
        }
        Ok(rated)
    }

    /// Sends a media control to the player of the title started in `lane` with `token`, as
    /// the phone's own buttons send it, and answers once the player has taken it.
    pub(crate) async fn command(&self, lane: &str, token: u64, command: Command) -> Result<(), Error> {
        let door = self.0.as_ref().ok_or_else(|| Error::Cannot("This installation has no household browser.".into()))?.for_root(lane)?;
        let lock = tokio::time::timeout(WAIT_FOR_TAB, door.navigation.clone().write_owned()).await.map_err(|_| Error::Cannot("The browser is busy.".into()))?;
        let id = door.trunk.lane_title(lane, token).ok_or_else(|| Error::NotFound("That listening session has ended.".into()))?;
        let (title, addresses) = door.trunk.player_addresses(&id)?;
        // The browser stays reserved until the player has taken the control, even if the caller hangs up.
        let task = tokio::spawn(async move {
            let _lock = lock;
            let music = door.trunk.music_tracks(&id).is_some();
            match (command, music) {
                (Command::Play | Command::Pause, _) => press(&door, addresses, title, command == Command::Play).await,
                (Command::Previous, true) => step(&door, &addresses, title, MusicControl::Previous).await,
                (Command::Next, true) => step(&door, &addresses, title, MusicControl::Next).await,
                (Command::Skip(_), true) => Err(Error::Invalid("A song moves by the song.".into())),
                (Command::Skip(seconds), false) => seek(&door, &id, (&title, &addresses), SeekTarget::Relative(seconds)).await,
                (Command::Previous, false) => seek(&door, &id, (&title, &addresses), SeekTarget::PreviousChapter).await,
                (Command::Next, false) => seek(&door, &id, (&title, &addresses), SeekTarget::NextChapter).await,
            }
        });
        task.await.map_err(|_| Error::Cannot("The player was interrupted.".into()))?
    }
}

/// Play or Pause on the title's own player.
async fn press(door: &Door, addresses: Vec<String>, title: String, play: bool) -> Result<(), Error> {
    let cmd = if play { BookCommand::Play } else { BookCommand::Pause };
    let reply = forward(&door.socket, &Gesture::ControlBook { addresses, title, cmd })
        .await
        .map_err(|_| Error::Cannot("The open player did not accept the command.".into()))?;
    if reply["matched"] != true || reply["pending"] == true {
        return Err(Error::Cannot("The player changed or its control is not ready.".into()));
    }
    Ok(())
}

/// The song before or after, on music's own player.
async fn step(door: &Door, addresses: &[String], title: String, control: MusicControl) -> Result<(), Error> {
    let [address] = addresses else { return Err(Error::Cannot("The title is not ready.".into())) };
    let action = Gesture::MusicControl { address: address.clone(), title, control };
    forward(&door.socket, &action).await.map(drop).map_err(|_| Error::Cannot("The player could not confirm the control.".into()))
}

/// A skip or a chapter move, as the book sheet's buttons make it.
async fn seek(door: &Door, id: &str, (title, addresses): (&str, &[String]), target: SeekTarget) -> Result<(), Error> {
    if door.trunk.saved_contents(id).is_some() {
        return super::seeking::send(&door.socket, addresses, title, target).await.map(drop);
    }
    super::seeking::perform(&door.socket, (&door.trunk, id), (title, addresses), target, || Ok(())).await.map(drop)
}

/// The player's answer, as `desk/speed.rs` and the stores' own players give it.
fn read(result: &Value) -> Option<Rated> {
    if result["outside"] == true {
        return Some(Rated::Outside);
    }
    let number = |value: &Value| value.as_u64().and_then(|n| u16::try_from(n).ok());
    let percent = number(&result["percent"])?;
    let range = || Some(Offered::Range { min: number(&result["min_percent"])?, max: number(&result["max_percent"])?, step: number(&result["step_percent"])? });
    let choices = || result["choices"].as_array().map(|all| Offered::Choices(all.iter().filter_map(number).collect()));
    Some(Rated::Set { percent, offered: range().or_else(choices).unwrap_or(Offered::Unsaid) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_players_answer_is_read_as_it_gives_it() {
        let slider = json!({"ok":true,"percent":125,"min_percent":60,"max_percent":300,"step_percent":5});
        assert_eq!(read(&slider), Some(Rated::Set { percent: 125, offered: Offered::Range { min: 60, max: 300, step: 5 } }));
        let menu = json!({"ok":true,"percent":150,"choices":[100,125,150]});
        assert_eq!(read(&menu), Some(Rated::Set { percent: 150, offered: Offered::Choices(vec![100, 125, 150]) }));
        assert_eq!(read(&json!({"ok":true,"outside":true})), Some(Rated::Outside));
        assert_eq!(read(&json!({"ok":true})), None, "a player that confirmed no speed");
    }
}
