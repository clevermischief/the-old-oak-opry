//! Bounded in-memory cache for direct-library cover images.
//! Holds only image bytes (never audio) in memory with strict entry/byte/TTL caps.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 512;
const MAX_BYTES: usize = 24 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(3600);

#[derive(Clone)]
struct Entry {
    mime: String,
    body: Vec<u8>,
    expires: Instant,
}

#[derive(Default)]
struct Cache {
    map: HashMap<(String, String), Entry>,
    order: VecDeque<(String, String)>,
    total_bytes: usize,
}

impl Cache {
    fn get(&mut self, server: &str, item: &str) -> Option<(String, Vec<u8>)> {
        let key = (server.to_owned(), item.to_owned());
        let now = Instant::now();
        if let Some(entry) = self.map.get(&key)
            && entry.expires > now
        {
            return Some((entry.mime.clone(), entry.body.clone()));
        }
        if let Some(removed) = self.map.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
        }
        None
    }

    fn put(&mut self, server: &str, item: &str, mime: String, body: Vec<u8>) {
        if body.len() > MAX_BYTES / 4 {
            return;
        }
        let key = (server.to_owned(), item.to_owned());
        if let Some(old) = self.map.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.body.len());
        }
        let now = Instant::now();
        while self.map.len() >= MAX_ENTRIES || self.total_bytes.saturating_add(body.len()) > MAX_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.map.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(body.len());
        self.map.insert(key.clone(), Entry { mime, body, expires: now + TTL });
        self.order.push_back(key);
    }

    fn clear_server(&mut self, server: &str) {
        self.map.retain(|(srv, _), entry| {
            if srv == server {
                self.total_bytes = self.total_bytes.saturating_sub(entry.body.len());
                false
            } else {
                true
            }
        });
        self.order.retain(|(srv, _)| srv != server);
    }
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

pub(super) fn get(server: &str, item: &str) -> Option<(String, Vec<u8>)> {
    crate::lock(cache()).get(server, item)
}

pub(super) fn put(server: &str, item: &str, mime: String, body: Vec<u8>) {
    crate::lock(cache()).put(server, item, mime, body);
}

pub(super) fn clear_server(server: &str) {
    crate::lock(cache()).clear_server(server);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_stores_evicts_and_clears_by_server() {
        let mut c = Cache::default();
        c.put("https://a.home", "book1", "image/webp".into(), vec![1, 2, 3]);
        c.put("https://b.home", "book1", "image/jpeg".into(), vec![4, 5]);
        assert_eq!(c.get("https://a.home", "book1"), Some(("image/webp".into(), vec![1, 2, 3])));
        assert_eq!(c.total_bytes, 5);
        c.clear_server("https://a.home");
        assert_eq!(c.get("https://a.home", "book1"), None);
        assert_eq!(c.get("https://b.home", "book1"), Some(("image/jpeg".into(), vec![4, 5])));
        assert_eq!(c.total_bytes, 2);
    }
}
