//! A root's way in to the trunk. Every add-on uses it.

use std::io;

use tokio::io::BufReader;
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use super::{Channel, CommandLine, HELLO_TIMEOUT, Hello, LINE_LIMIT, Reply, StateLine, VERSION, read_json, write_line};
use crate::trunk::Command;

/// Where the trunk is and who is dialling.
#[derive(Clone, Debug)]
pub struct Client {
    /// The trunk's add-on port.
    pub addr: String,
    /// The root's id.
    pub root: String,
    /// The roots key.
    pub key: crate::secret::Key,
}

/// The half of a control connection that reports state.
pub struct ControlWriter(OwnedWriteHalf);

/// The half of a control connection that receives commands.
pub struct ControlReader(BufReader<OwnedReadHalf>);

impl Client {
    /// Opens the control connection and says what the root can do.
    pub async fn control(&self, can: &[Command]) -> io::Result<(ControlReader, ControlWriter)> {
        let (read, write) = self.dial(Channel::Control, can).await?;
        Ok((ControlReader(read), ControlWriter(write)))
    }

    /// Opens the sound connection. The caller writes raw sound to it in real time.
    pub async fn sound(&self) -> io::Result<OwnedWriteHalf> {
        let (_, write) = self.dial(Channel::Sound, &[]).await?;
        Ok(write)
    }

    async fn dial(&self, channel: Channel, can: &[Command]) -> io::Result<(BufReader<OwnedReadHalf>, OwnedWriteHalf)> {
        let stream = TcpStream::connect(&self.addr).await.map_err(|e| io::Error::new(e.kind(), format!("reach the trunk: {e}")))?;
        let _ = stream.set_nodelay(true);
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::with_capacity(LINE_LIMIT, read);
        let hello = Hello { opry: VERSION, channel, root: self.root.clone(), key: self.key.clone(), can: can.to_vec() };
        write_line(&mut write, &hello).await?;
        let reply: Reply = match tokio::time::timeout(HELLO_TIMEOUT, read_json(&mut read)).await {
            Ok(reply) => reply?,
            Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "the trunk did not answer the hello")),
        };
        if !reply.ok {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("the trunk refused the root: {}", reply.error)));
        }
        Ok((read, write))
    }
}

impl ControlWriter {
    /// Tells the trunk what the root is doing.
    pub async fn report(&mut self, line: &StateLine) -> io::Result<()> {
        write_line(&mut self.0, line).await
    }
}

impl ControlReader {
    /// Waits for the trunk's next command. An error means the connection is over.
    pub async fn next(&mut self) -> io::Result<Command> {
        read_json::<CommandLine>(&mut self.0).await.map(|line| line.cmd)
    }
}
