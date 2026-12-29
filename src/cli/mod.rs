//! The `opry` command: run the trunk, manage roots and branches, run the test tone.

mod client;
mod commands;
mod serve;
mod tone;
mod users;

use std::io::Write;

/// The version in `opry version` and `GET /v1/info`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The Git revision embedded at build time (`build.rs`).
pub const REVISION: &str = env!("OPRY_BUILD_REV");

const USAGE: &str = "opry: The Old Oak Opry, a home audio bridge

  opry trunk                               run the bridge
  opry status                              what is playing and who is listening
  opry key                                 show the two keys again

  opry root add <kind> <name>              add a source; kind is receiver, browser or tone
  opry root rm <id>                        remove a source and its branches
  opry root on|off <id>                    switch a source on or off
  opry root rename <id> <name>
  opry root play|pause|next|previous <id>  a parent's button
  opry root run tone <id> [-hz 440] [-playing]
                                           run the test source: a steady tone

  opry branch add <root-id> [label]        make a stream address for a speaker
  opry branch rm <branch-id>               remove one; its key stops working at once
  opry branch listening <branch-id> playing|paused|gone [speaker]
                                           pass on a hint, as a controller would

  opry user list|add|reset|rm ...          manage household accounts locally in opry.db
  opry user add <username> [--super-admin] --password-stdin
  opry user reset <username> --password-stdin
                                           pipe one UTF-8 password or use --pin-stdin for a PIN
                                           reset enables the account, unlocks it and ends its sessions
  opry group list|add ...                  manage household groups locally in opry.db

Settings come from the environment: OPRY_DATA_DIR, OPRY_FRONT_ADDR, OPRY_API_ADDR,
OPRY_TRANSPORT, OPRY_TLS_CERT, OPRY_TLS_KEY, OPRY_STREAM_ADDR,
OPRY_ROOTS_ADDR, OPRY_PUBLIC_URL, OPRY_TRUSTED_PROXIES, OPRY_HOME_NETWORKS, OPRY_FFMPEG,
OPRY_LOG_LEVEL, OPRY_AUTH_MODE, OPRY_ENV, OPRY_ALLOW_LAN_NO_AUTH. The commands also read
OPRY_URL, OPRY_API_KEY and OPRY_ROOTS_KEY; without them they use the keys in the data
directory.
";

/// Reads one setting from the environment.
pub type Env<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

/// Why a command did not run.
pub(crate) enum Failure {
    /// The command line was not understood.
    Usage,
    /// Anything else, in plain words.
    Other(String),
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

/// Runs one command and returns the process's exit code.
pub async fn run(env: Env<'_>, args: &[String]) -> u8 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words.as_slice() {
        #[cfg(unix)]
        ["web-access"] => crate::gateway::serve().await.map_err(|_| Failure::Other("browser web access stopped".into())),
        #[cfg(unix)]
        ["web-health"] => return u8::from(!crate::gateway::healthy().await),
        #[cfg(unix)]
        ["browser-health"] => return u8::from(!crate::browser::health_check().await),
        #[cfg(unix)]
        ["browser-watch"] => crate::browser::watch_playback().await.map_err(|_| Failure::Other("browser capture unavailable".into())),
        #[cfg(unix)]
        ["browser-agent"] => match crate::browser::serve().await {
            Ok(code) => return code,
            Err(_) => Err(Failure::Other("browser agent stopped".into())),
        },
        ["trunk"] => serve::trunk(env).await.map_err(Failure::Other),
        ["status"] => commands::status(env).await,
        ["key"] => commands::key(env),
        ["root", rest @ ..] => commands::root(env, rest).await,
        ["branch", rest @ ..] => commands::branch(env, rest).await,
        ["user", rest @ ..] => users::user(env, rest),
        ["group", rest @ ..] => users::group(env, rest),
        ["version"] => {
            say(&format!("{VERSION} ({REVISION})"));
            Ok(())
        }
        ["help" | "-h" | "--help"] => {
            say(USAGE.trim_end());
            Ok(())
        }
        _ => Err(Failure::Usage),
    };
    match done {
        Ok(()) => 0,
        Err(Failure::Usage) => {
            complain(USAGE.trim_end());
            2
        }
        Err(Failure::Other(why)) => {
            complain(&format!("opry: {why}"));
            1
        }
    }
}

/// Writes a line to standard output.
pub(crate) fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

/// Writes a line to standard error.
pub fn complain(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}
