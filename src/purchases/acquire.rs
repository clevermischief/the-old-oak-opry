use super::{Arrived, Directory, POLICY, Purchase, STORAGE, Selection, filename};
use crate::{
    browser::{TransferStep, transfer},
    direct::files::Refusal,
    trunk::Trunk,
};
use serde_json::{Value, json};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    process::Command,
    time::{Instant, sleep},
};

const QUOTA: u64 = 3 * 1024 * 1024 * 1024;
/// A running browser reads a changed policy after about five seconds.
const POLICY_TAKES: Duration = Duration::from_secs(8);
/// A file that has not begun by then is asked for once more.
const BEGINS_IN: Duration = Duration::from_secs(25);
const STALLED: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(3600);
const RESERVE: u64 = 128 * 1024 * 1024;
const UNAVAILABLE: Refusal = Refusal::Unavailable("Open the integration, check the sign-in and the book's Files menu, then sync again.");
fn invalid() -> io::Error {
    io::Error::other("Purchased file unavailable.")
}

struct Policy;
impl Drop for Policy {
    fn drop(&mut self) {
        let _ = fs::remove_file(POLICY);
    }
}
pub(crate) fn initialize() -> io::Result<()> {
    // A restart may also turn this feature off. Remove any policy left by the old
    // process before the ordinary household browser can be used again.
    for path in [PathBuf::from(POLICY), Path::new(POLICY).with_extension("new")] {
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    let entries = match fs::read_dir(STORAGE) {
        Err(e) if !super::enabled() && matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => return Ok(()),
        result => result?,
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().and_then(|s| s.strip_prefix("job-")).is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            && entry.file_type()?.is_dir()
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

async fn free_space() -> io::Result<u64> {
    let out = Command::new("df").args(["--output=avail", "-B1", STORAGE]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output().await?;
    String::from_utf8_lossy(&out.stdout).lines().last().and_then(|s| s.trim().parse().ok()).filter(|_| out.status.success()).ok_or_else(invalid)
}

/// Lets the running browser save a file, into this job's own folder. The setting covers the whole
/// browser, so any file but the expected one ends the job and is deleted with it.
fn policy(directory: &Path) -> io::Result<Policy> {
    let config = json!({"DownloadRestrictions":4,"DownloadDirectory":directory,"PromptForDownloadLocation":false});
    let temp = Path::new(POLICY).with_extension("new");
    fs::write(&temp, serde_json::to_vec(&config)?)?;
    fs::rename(temp, POLICY)?;
    Ok(Policy)
}

fn progress(dir: &Path, name: &str, limit: u64) -> io::Result<(u64, Option<u64>)> {
    let mut total = 0u64;
    let mut done = None;
    let mut partial = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let stat = fs::symlink_metadata(entry.path())?;
        if !stat.is_file() || stat.nlink() != 1 {
            return Err(invalid());
        }
        total = total.checked_add(stat.len()).filter(|n| *n <= limit).ok_or_else(invalid)?;
        if entry.file_name() == name {
            done = Some(stat.len());
        } else if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.ends_with(".crdownload") || s.starts_with(".com.google.Chrome.") || s.starts_with(".org.chromium.Chromium."))
        {
            partial = true;
        } else {
            return Err(invalid());
        }
    }
    Ok((total, done.filter(|n| *n > 0 && !partial)))
}

enum Arrival {
    Whole,
    Nothing,
    Unwanted,
}

/// One file on its way: its folder, its name and the most it may take.
struct Job<'a> {
    trunk: &'a Trunk,
    selection: &'a Selection,
    link: String,
    name: String,
    incoming: PathBuf,
    budget: u64,
    arrived: &'a Arrived,
}

impl Job<'_> {
    async fn step(&self, step: TransferStep) -> io::Result<Value> {
        transfer::step(self.trunk, step, self.selection, Some(&self.link)).await.ok_or_else(invalid)
    }

    async fn arrive(&self, wanted: &impl Fn() -> bool) -> io::Result<Arrival> {
        let begun = Instant::now();
        let (mut bytes, mut changed, mut held) = (0, begun, begun);
        while begun.elapsed() < LONGEST {
            sleep(Duration::from_millis(250)).await;
            if !wanted() {
                return Ok(Arrival::Unwanted);
            }
            let (now, whole) = progress(&self.incoming, &self.name, self.budget)?;
            if whole.is_some() {
                return Ok(Arrival::Whole);
            }
            self.arrived.received(now);
            if bytes != now {
                (bytes, changed) = (now, Instant::now());
            }
            if bytes == 0 && begun.elapsed() > BEGINS_IN {
                return Ok(Arrival::Nothing);
            }
            if changed.elapsed() > STALLED {
                return Err(invalid());
            }
            if held.elapsed() > Duration::from_secs(20) {
                // Transfers keep the browser from going to sleep.
                self.step(TransferStep::Hold).await?;
                held = Instant::now();
            }
        }
        Err(invalid())
    }

    /// Ok(false): the app no longer wants it.
    async fn collect(&self, original: &Path, wanted: &impl Fn() -> bool) -> io::Result<bool> {
        let _policy = policy(&self.incoming)?;
        sleep(POLICY_TAKES).await;
        for _ in 0..2 {
            let begun = self.step(TransferStep::Start).await?;
            // The browser's own figure is the delivery's. Without one, the size beside the site's link stands.
            if let Some(size) = begun["size"].as_u64() {
                self.arrived.expect(size);
            }
            match self.arrive(wanted).await? {
                Arrival::Nothing => {}
                Arrival::Unwanted => return Ok(false),
                Arrival::Whole => {
                    // The file stays in place while Chrome says where it came from.
                    if let Err(err) = self.step(TransferStep::Receipt).await {
                        tracing::warn!("purchased file receipt check failed");
                        return Err(err);
                    }
                    fs::rename(self.incoming.join(&self.name), original)?;
                    return Ok(true);
                }
            }
        }
        Err(invalid())
    }
}

pub(super) async fn get(
    trunk: &Trunk,
    selection: &Selection,
    (chapters, arrived): (Vec<String>, &Arrived),
    wanted: impl Fn() -> bool,
) -> Result<Option<Purchase>, Refusal> {
    let setup = selection.setup().ok_or(UNAVAILABLE)?;
    let offer = transfer::step(trunk, TransferStep::Offer, selection, None).await;
    let link = offer.as_ref().and_then(|answer| answer["link"].as_str()).map(str::to_owned);
    let named = link.and_then(|link| filename(&setup, &selection.item, &link).map(|name| (link, name)));
    let Some((link, name)) = named else {
        transfer::step(trunk, TransferStep::Done, selection, None).await;
        return Err(UNAVAILABLE);
    };
    if let Some(size) = offer.as_ref().and_then(|answer| answer["size"].as_u64()) {
        arrived.expect(size);
    }
    let (dir, budget) = make_room().await?;
    let job = Job { trunk, selection, link, name, incoming: dir.0.join("incoming"), budget, arrived };
    let original = dir.0.join("original.m4b");
    let collected = job.collect(&original, &wanted).await;
    let end = if matches!(collected, Ok(true)) { TransferStep::Done } else { TransferStep::Cancel };
    if job.step(end).await.is_err() {
        tracing::debug!("a purchase's tab could not be closed");
    }
    match collected {
        Ok(true) => super::probe::inspect(dir, original, chapters).await.map(Some),
        stopped => {
            // The browser goes on saving here until it has seen the setting go.
            sleep(POLICY_TAKES).await;
            stopped.map(|_| None).map_err(|_| UNAVAILABLE)
        }
    }
}

/// A private folder for one file, and how much may go in it.
async fn make_room() -> Result<(Directory, u64), Refusal> {
    let budget = free_space().await.map_err(|_| Refusal::Away)?.saturating_sub(RESERVE).min(QUOTA);
    if budget == 0 {
        return Err(Refusal::Unavailable("There is not enough temporary space for this book."));
    }
    let id = getrandom::u64().and_then(|a| getrandom::u64().map(|b| format!("job-{a:016x}{b:016x}"))).map_err(|_| Refusal::Away)?;
    let path = Path::new(STORAGE).join(id);
    fs::create_dir(&path).map_err(|_| Refusal::Away)?;
    let dir = Directory(path);
    fs::create_dir(dir.0.join("incoming")).map_err(|_| Refusal::Away)?;
    Ok((dir, budget))
}
