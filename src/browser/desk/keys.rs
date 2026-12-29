//! Which key makes which character on this display's keyboard, with spare keys for the rest.
use crate::browser::cdp::invalid;
use std::io;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

pub(super) const SHIFT: u32 = 0xffe1;
pub(super) const CONTROL: u32 = 0xffe3;
pub(super) const ALT: u32 = 0xffe9;
pub(super) const TAB: u32 = 0xff09;
pub(super) const LEFT: u32 = 0xff51;
pub(super) const F5: u32 = 0xffc2;
const SPARES: usize = 8;

pub(super) struct Keys {
    first: u8,
    per: usize,
    map: Vec<u32>,
    spare: Vec<u8>,
    lent: Vec<u32>,
    turn: usize,
}

/// The key symbol that types a character. Control characters other than newline and tab have none.
pub(super) fn symbol(ch: char) -> Option<u32> {
    match ch {
        '\n' => Some(0xff0d),
        '\t' => Some(TAB),
        ' '..='~' | '\u{a0}'..='\u{ff}' => Some(ch as u32),
        c if c.is_control() => None,
        c => Some(0x0100_0000 | c as u32),
    }
}

/// The few named keys a phone may send.
pub(super) fn named(key: &str) -> Option<u32> {
    Some(match key {
        "Enter" => 0xff0d,
        "Backspace" => 0xff08,
        "Tab" => TAB,
        "Escape" => 0xff1b,
        "Delete" => 0xffff,
        "ArrowLeft" => LEFT,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        _ => return None,
    })
}

impl Keys {
    pub fn new(first: u8, per: usize, map: Vec<u32>) -> Self {
        let rows = map.len().checked_div(per).unwrap_or(0);
        let empty = |row: &usize| map.iter().skip(row * per).take(per).all(|&sym| sym == 0);
        let spare: Vec<u8> = (0..rows).rev().filter(empty).take(SPARES).filter_map(|row| u8::try_from(row).ok()?.checked_add(first)).collect();
        Self { first, per, lent: vec![0; spare.len()], map, spare, turn: 0 }
    }

    pub fn load(conn: &RustConnection) -> io::Result<Self> {
        let (first, last) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let count = last.saturating_sub(first).saturating_add(1);
        let reply = conn.get_keyboard_mapping(first, count).map_err(io::Error::other)?.reply().map_err(io::Error::other)?;
        Ok(Self::new(first, usize::from(reply.keysyms_per_keycode), reply.keysyms))
    }

    /// The key for a symbol, and whether Shift is held with it.
    pub fn find(&self, sym: u32) -> Option<(u8, bool)> {
        self.map.chunks(self.per.max(1)).enumerate().find_map(|(row, syms)| {
            let level = syms.iter().take(2).position(|&s| s == sym)?;
            Some((u8::try_from(row).ok()?.checked_add(self.first)?, level == 1))
        })
    }

    /// Lend a spare key to a symbol this keyboard lacks. True when the keyboard just changed.
    pub fn lend(&mut self, conn: &RustConnection, sym: u32) -> io::Result<(u8, bool)> {
        if let Some(slot) = self.lent.iter().position(|&s| s == sym) {
            return Ok((self.spare[slot], false));
        }
        if self.spare.is_empty() {
            return Err(invalid());
        }
        let slot = self.turn % self.spare.len();
        self.turn += 1;
        let per = u8::try_from(self.per).map_err(|_| invalid())?;
        conn.change_keyboard_mapping(1, self.spare[slot], per, &vec![sym; self.per]).map_err(io::Error::other)?;
        self.lent[slot] = sym;
        Ok((self.spare[slot], true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_uses_its_own_code_and_other_writing_a_unicode_symbol() {
        assert_eq!(symbol('a'), Some(0x61));
        assert_eq!(symbol('~'), Some(0x7e));
        assert_eq!(symbol('é'), Some(0xe9));
        assert_eq!(symbol('日'), Some(0x0100_65e5));
        assert_eq!(symbol('\u{1F600}'), Some(0x0101_f600));
        assert_eq!(symbol('\n'), Some(0xff0d));
        assert_eq!(symbol('\u{7}'), None);
        assert_eq!(symbol('\u{9b}'), None);
    }

    #[test]
    fn a_key_is_found_with_shift_only_for_its_second_symbol() {
        // Three keys from code 10: "1 !", "a A", and an empty one.
        let keys = Keys::new(10, 4, vec![0x31, 0x21, 0, 0, 0x61, 0x41, 0x61, 0x41, 0, 0, 0, 0]);
        assert_eq!(keys.find(0x31), Some((10, false)));
        assert_eq!(keys.find(0x21), Some((10, true)));
        assert_eq!(keys.find(0x41), Some((11, true)));
        assert_eq!(keys.find(0xe9), None);
        assert_eq!(keys.spare, vec![12]);
    }

    #[test]
    fn only_the_fixed_named_keys_are_known() {
        assert_eq!(named("Backspace"), Some(0xff08));
        assert_eq!(named("F5"), None);
        assert_eq!(named("w"), None);
    }
}
