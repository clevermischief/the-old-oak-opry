//! The browser has one media player, and it answers for one tab at a time: the tab that started
//! playing last. Before Opry reads the player, or commands it, on a tab's behalf, it checks
//! that the player is speaking for that tab.
use super::stage::stage;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::time::timeout;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

static SESSION_BUS: OnceCell<Connection> = OnceCell::const_new();

async fn session_bus() -> Option<&'static Connection> {
    SESSION_BUS.get_or_try_init(|| async { Connection::session().await }).await.ok()
}

fn track_id(meta: &HashMap<String, OwnedVariant>) -> Option<String> {
    let raw = meta.get("mpris:trackid")?;
    if let Ok(path) = OwnedObjectPath::try_from(raw.clone()) {
        return Some(path.as_str().to_owned());
    }
    <&str>::try_from(raw).ok().map(str::to_owned)
}

/// The player's own name for the tab it speaks for, and whether it says that tab is playing.
/// Queries MPRIS2 directly over D-Bus without spawning a `playerctl` subprocess.
pub(super) async fn top() -> Option<(String, bool)> {
    let bus = session_bus().await?;
    let call = bus.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "ListNames", &());
    let names: Vec<String> = timeout(Duration::from_secs(1), call).await.ok()?.ok()?.body().deserialize().ok()?;
    let player = names.into_iter().find(|n| n.starts_with("org.mpris.MediaPlayer2."))?;
    let call = bus.call_method(
        Some(player.as_str()),
        "/org/mpris/MediaPlayer2",
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &("org.mpris.MediaPlayer2.Player",),
    );
    let props: HashMap<String, OwnedVariant> = timeout(Duration::from_secs(1), call).await.ok()?.ok()?.body().deserialize().ok()?;
    let status = props.get("PlaybackStatus").and_then(|v| <&str>::try_from(v).ok())?;
    let meta_var = props.get("Metadata")?.clone();
    let meta = HashMap::<String, OwnedVariant>::try_from(meta_var).ok()?;
    let name = track_id(&meta)?;
    let name = name.trim_matches('\'');
    (!name.is_empty()).then(|| (name.to_owned(), status == "Playing"))
}

/// Ask the media player again unless it was asked a moment ago, so that a pause or a play shows
/// at once to whoever asks after a lane, however many lanes ask.
pub(super) async fn refresh() {
    let fresh = stage().top_at.is_some_and(|at| at.elapsed() < Duration::from_millis(80));
    if fresh {
        return;
    }
    let top = top().await;
    let mut stage = stage();
    if let Some((track, _)) = &top {
        stage.name(track);
    }
    (stage.top, stage.top_at) = (top, Some(std::time::Instant::now()));
}

pub(super) async fn track() -> Option<String> {
    top().await.map(|(name, _)| name)
}

/// Whether the media player speaks for the tab the driver is acting on.
pub(super) async fn reaches_active() -> bool {
    if !stage().routed {
        return true;
    }
    let Some(track) = track().await else { return false };
    let mut stage = stage();
    let Some(lane) = stage.active.clone() else { return false };
    stage.name(&track);
    stage.tabs.iter().any(|tab| tab.track.as_deref() == Some(track.as_str()) && tab.lane.as_deref() == Some(lane.as_str()))
}
