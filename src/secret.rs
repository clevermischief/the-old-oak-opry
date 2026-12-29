//! Values that must never reach a log line.

use std::fmt;
use std::io;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use subtle::ConstantTimeEq;

const REDACTED: &str = "[redacted]";

/// The length of a short key.
pub const SHORT_LEN: usize = 8;

/// A random door key. Printing or logging it shows a placeholder; `reveal` returns the value.
#[derive(Clone, Default)]
pub struct Key(String);

impl Key {
    /// Makes a key from 32 random bytes: 43 characters that are safe in a URL.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(format!("read random bytes: {e}")))?;
        Ok(Self(base64url(&bytes)))
    }

    /// Makes a short key for a stream address: 8 letters and digits, about 47 bits of
    /// randomness. Enough for an address only the home network can reach, where wrong
    /// guesses are also slowed down.
    pub fn short() -> io::Result<Self> {
        const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let mut out = String::with_capacity(SHORT_LEN);
        while out.len() < SHORT_LEN {
            let mut byte = [0u8; 1];
            getrandom::fill(&mut byte).map_err(|e| io::Error::other(format!("read random bytes: {e}")))?;
            // 248 is the largest multiple of 62 below 256: anything above would favour some letters.
            if byte[0] < 248 {
                out.push(char::from(ALPHABET[usize::from(byte[0] % 62)]));
            }
        }
        Ok(Self(out))
    }

    /// Wraps a value that is already a key, such as one read from the environment.
    pub fn from_value(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the key itself. Use it only where the key must leave the program on purpose.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    /// Reports whether no key is set.
    pub fn is_unset(&self) -> bool {
        self.0.is_empty()
    }

    /// Compares a candidate in constant time. An unset key matches nothing.
    pub fn matches(&self, candidate: &str) -> bool {
        !self.0.is_empty() && bool::from(self.0.as_bytes().ct_eq(candidate.as_bytes()))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Writes the real value: the state file and the private door must carry it.
impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self)
    }
}

/// Returns a short random id for a branch, such as `b3f9a2c1d`. It is a name, not a secret.
pub fn branch_id() -> io::Result<String> {
    let n = getrandom::u32().map_err(|e| io::Error::other(format!("read random bytes: {e}")))?;
    Ok(format!("b{n:08x}"))
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(chunk[0]) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> shift) & 63) as usize]));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64url;

    #[test]
    fn base64url_matches_the_standard_vectors() {
        // RFC 4648 section 10, without padding.
        for (plain, want) in [("", ""), ("f", "Zg"), ("fo", "Zm8"), ("foo", "Zm9v"), ("foob", "Zm9vYg"), ("fooba", "Zm9vYmE"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64url(plain.as_bytes()), want);
        }
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
    }
}
