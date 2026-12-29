//! One private browser connection. No HTTP client, cookie or persistent state.
mod original;
mod pack;
mod phone;
mod picture;
use serde::Deserialize;
use std::net::Ipv4Addr;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_REPLY: usize = 4 << 20;
const FRAGMENT: usize = 12288;
const CONTROL: &str = "opry-view";
const PICTURES: &str = "opry-pictures";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u32,
    reference: Option<u32>,
    lane: Option<String>,
    gesture: serde_json::Value,
}

impl Request {
    fn consume(bytes: &[u8], last: &mut u32) -> Result<Self> {
        if bytes.len() > 16384 {
            return Err("oversize request".into());
        }
        let request: Self = serde_json::from_slice(bytes)?;
        if last.checked_add(1) != Some(request.id) {
            return Err("unexpected sequence".into());
        }
        if request.reference.is_some_and(|id| id >= request.id || request.gesture["action"] != "picture") {
            return Err("invalid picture reference".into());
        }
        *last = request.id;
        Ok(request)
    }
}

#[derive(Clone)]
struct Session {
    phone: Ipv4Addr,
}

enum Reply {
    Control(String),
    Picture { id: u32, body: Vec<u8>, compact: bool },
}

fn fragments(id: u32, body: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let count = body.len().div_ceil(FRAGMENT) as u16;
    body.chunks(FRAGMENT).enumerate().map(move |(position, data)| {
        let mut bytes = Vec::with_capacity(data.len() + 8);
        bytes.extend(id.to_be_bytes());
        bytes.extend((position as u16).to_be_bytes());
        bytes.extend(count.to_be_bytes());
        bytes.extend(data);
        bytes
    })
}

impl Session {
    fn dispatch(&self, request: Request) -> Result<Reply> {
        phone::call(request)
    }
}

fn main() -> std::process::ExitCode {
    if phone::start().is_ok() { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_parts_bind_sequence_and_zero_based_position() {
        let bytes = vec![42; FRAGMENT + 1];
        let parts = fragments(257, &bytes).collect::<Vec<_>>();
        assert_eq!(parts.len(), 2);
        assert_eq!(&parts[0][..8], &[0, 0, 1, 1, 0, 0, 0, 2]);
        assert_eq!(&parts[1], &[0, 0, 1, 1, 0, 1, 0, 2, 42]);
        assert_eq!(parts[0].len(), FRAGMENT + 8);
    }

    #[test]
    fn consume_once_before_dispatch() {
        let first = br#"{"id":1,"gesture":{"action":"picture"}}"#;
        let mut last = 0;
        assert!(Request::consume(first, &mut last).is_ok());
        assert!(Request::consume(first, &mut last).is_err());
        assert!(Request::consume(br#"{"id":3,"gesture":{}}"#, &mut last).is_err());
        assert!(Request::consume(br#"{"id":2,"gesture":{},"path":"/"}"#, &mut last).is_err());
        assert_eq!(last, 1);
        assert!(Request::consume(br#"{"id":2,"gesture":{"action":"picture"},"reference":2}"#, &mut last).is_err());
        assert!(Request::consume(br#"{"id":2,"gesture":{"action":"key"},"reference":1}"#, &mut last).is_err());
        assert!(Request::consume(br#"{"id":2,"gesture":{}}"#, &mut last).is_ok());
    }
}
