//! FFmpeg's decoded sound from one file of a recording, and how Opry starts FFmpeg.
use super::client::invalid;
use crate::trunk::Error;
use tokio::{io::AsyncReadExt, process::Command};

pub(super) struct Reader {
    pub codec: String,
    pub bits: u32,
    pub rate: u32,
    pub channels: u16,
    pub child: tokio::process::Child,
    pub pipe: tokio::process::ChildStdout,
}
impl Reader {
    pub(super) async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Error> {
        let mut got = 0;
        while got < buffer.len() {
            let n = self.pipe.read(&mut buffer[got..]).await.map_err(|_| invalid())?;
            if n == 0 {
                if !self.child.wait().await.map_err(|_| invalid())?.success() {
                    return Err(invalid());
                }
                break;
            }
            got += n;
        }
        Ok(got)
    }
}
pub(super) fn command(name: &str) -> Command {
    let path = std::env::var_os("OPRY_FFMPEG").map(std::path::PathBuf::from);
    let binary = match (name, path) {
        ("ffmpeg", Some(path)) => path,
        ("ffprobe", Some(mut path)) => {
            path.set_file_name(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" });
            path
        }
        _ => name.into(),
    };
    let mut c = Command::new(binary);
    c.stderr(std::process::Stdio::null()).kill_on_drop(true);
    c
}
