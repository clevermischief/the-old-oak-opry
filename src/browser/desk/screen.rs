//! The virtual display: pictures of it, and the keyboard and mouse a person would use on it.
use super::keys::{self, Keys};
use super::picture;
use crate::browser::cdp::invalid;
use std::{io, time::Duration};
use tokio::time::sleep;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{self, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, ImageFormat, MapState, WindowClass};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

const WHEEL_STEP: i32 = 120; // what one click of the wheel scrolls
const MOST_CLICKS: i32 = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// The part of this rectangle that is on a screen of the given size.
    pub fn within(self, (width, height): (i32, i32)) -> Option<Self> {
        let (x, y) = (self.x.max(0), self.y.max(0));
        let (w, h) = ((self.x + self.w).min(width) - x, (self.y + self.h).min(height) - y);
        (w > 0 && h > 0).then_some(Self { x, y, w, h })
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.w > 0 && self.h > 0 && self.x < other.x + other.w && other.x < self.x + self.w && self.y < other.y + other.h && other.y < self.y + self.h
    }

    pub fn centre(self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

/// The browser's own keyboard shortcuts that Opry presses for a parent.
pub(super) enum Shortcut {
    Address,
    Reload,
    Back,
    CloseTab,
    Downloads,
}

/// How many clicks of the wheel, and which way, cover a distance in page pixels.
pub(super) fn wheel_clicks(delta: i32) -> (u8, i32) {
    let clicks = ((delta.abs() + WHEEL_STEP / 2) / WHEEL_STEP).clamp(1, MOST_CLICKS);
    (if delta < 0 { 4 } else { 5 }, clicks)
}

pub(super) struct Screen {
    conn: RustConnection,
    root: u32,
    size: (i32, i32),
    keys: Keys,
}

fn other<E: std::error::Error + Send + Sync + 'static>(error: E) -> io::Error {
    io::Error::other(error)
}

impl Screen {
    pub fn connect() -> io::Result<Self> {
        let (conn, number) = RustConnection::connect(None).map_err(other)?;
        let screen = conn.setup().roots.get(number).ok_or_else(invalid)?;
        let (root, size) = (screen.root, (i32::from(screen.width_in_pixels), i32::from(screen.height_in_pixels)));
        let keys = Keys::load(&conn)?;
        Ok(Self { conn, root, size, keys })
    }

    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    fn fake(&self, kind: u8, detail: u8, at: (i32, i32), wait: u32) -> io::Result<()> {
        let (x, y) = (i16::try_from(at.0).map_err(|_| invalid())?, i16::try_from(at.1).map_err(|_| invalid())?);
        self.conn.xtest_fake_input(kind, detail, wait, self.root, x, y, 0).map_err(other)?;
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.conn.flush().map_err(other)
    }

    pub(super) fn pixels(&self, area: Rect) -> io::Result<Vec<u8>> {
        let size = |n: i32| u16::try_from(n).map_err(|_| invalid());
        let place = |n: i32| i16::try_from(n).map_err(|_| invalid());
        let cookie = self.conn.get_image(ImageFormat::Z_PIXMAP, self.root, place(area.x)?, place(area.y)?, size(area.w)?, size(area.h)?, !0).map_err(other)?;
        let image = cookie.reply().map_err(other)?;
        Ok(image.data)
    }

    pub async fn picture(&self, area: Rect) -> io::Result<String> {
        let width = usize::try_from(area.w).map_err(|_| invalid())?;
        let height = usize::try_from(area.h).map_err(|_| invalid())?;
        picture::encode(&self.pixels(area)?, width, height, picture::VIEW_QUALITY).await
    }

    pub fn click(&self, at: (i32, i32)) -> io::Result<()> {
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, at, 0)?;
        self.fake(xproto::BUTTON_PRESS_EVENT, 1, (0, 0), 40)?;
        self.fake(xproto::BUTTON_RELEASE_EVENT, 1, (0, 0), 60)?;
        self.flush()
    }

    pub fn wheel(&self, at: (i32, i32), delta: i32) -> io::Result<()> {
        let (button, clicks) = wheel_clicks(delta);
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, at, 0)?;
        for _ in 0..clicks {
            self.fake(xproto::BUTTON_PRESS_EVENT, button, (0, 0), 10)?;
            self.fake(xproto::BUTTON_RELEASE_EVENT, button, (0, 0), 10)?;
        }
        self.flush()
    }

    pub(super) fn move_pointer(&self, at: (i32, i32)) -> io::Result<()> {
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, at, 0)?;
        self.flush()
    }

    fn code(&self, sym: u32) -> io::Result<u8> {
        self.keys.find(sym).map(|(code, _)| code).ok_or_else(invalid)
    }

    /// Hold the modifier keys, press and release one key, let the modifiers go.
    fn chord(&self, held: &[u32], code: u8) -> io::Result<()> {
        for &sym in held {
            self.fake(xproto::KEY_PRESS_EVENT, self.code(sym)?, (0, 0), 0)?;
        }
        self.fake(xproto::KEY_PRESS_EVENT, code, (0, 0), 5)?;
        self.fake(xproto::KEY_RELEASE_EVENT, code, (0, 0), 20)?;
        for &sym in held.iter().rev() {
            self.fake(xproto::KEY_RELEASE_EVENT, self.code(sym)?, (0, 0), 0)?;
        }
        self.flush()
    }

    pub fn key(&self, name: &str) -> io::Result<()> {
        self.chord(&[], self.code(keys::named(name).ok_or_else(invalid)?)?)
    }

    pub fn shortcut(&self, which: Shortcut) -> io::Result<()> {
        let (held, sym): (&[u32], u32) = match which {
            Shortcut::Reload => (&[], keys::F5),
            Shortcut::Address => (&[keys::CONTROL], u32::from(b'l')),
            Shortcut::Back => (&[keys::ALT], keys::LEFT),
            Shortcut::Downloads => (&[keys::CONTROL], u32::from(b'j')),
            Shortcut::CloseTab => (&[keys::CONTROL], u32::from(b'w')),
        };
        self.chord(held, self.code(sym)?)
    }

    /// Type text as key presses, one character at a time. Nothing is kept.
    pub async fn type_text(&mut self, text: &str) -> io::Result<()> {
        for sym in text.chars().filter_map(keys::symbol) {
            let (code, shift) = match self.keys.find(sym) {
                Some(found) => found,
                None => {
                    let (code, changed) = self.keys.lend(&self.conn, sym)?;
                    if changed {
                        // The browser has to hear about the new key before it is pressed.
                        self.flush()?;
                        sleep(Duration::from_millis(90)).await;
                    }
                    (code, false)
                }
            };
            self.chord(if shift { &[keys::SHIFT] } else { &[] }, code)?;
            sleep(Duration::from_millis(12)).await;
        }
        // Keyboard changes are announced to every program on the display, this one included.
        while self.conn.poll_for_event().map_err(other)?.is_some() {}
        Ok(())
    }

    /// The ordinary windows on this display: the browser's, and any it opened for a page.
    pub(super) fn windows(&self) -> io::Result<Vec<(u32, Rect)>> {
        let mut found = Vec::new();
        for child in self.conn.query_tree(self.root).map_err(other)?.reply().map_err(other)?.children {
            let about = self.conn.get_window_attributes(child).map_err(other)?.reply().map_err(other)?;
            if about.map_state != MapState::VIEWABLE || about.override_redirect || about.class != WindowClass::INPUT_OUTPUT {
                continue;
            }
            let shape = self.conn.get_geometry(child).map_err(other)?.reply().map_err(other)?;
            if shape.width < 100 || shape.height < 100 {
                continue;
            }
            found.push((child, Rect { x: i32::from(shape.x), y: i32::from(shape.y), w: i32::from(shape.width), h: i32::from(shape.height) }));
        }
        Ok(found)
    }

    pub(super) fn focus_window(&self) -> io::Result<()> {
        let windows = self.windows()?;
        let [(window, _)] = windows.as_slice() else {
            return Err(invalid());
        };
        self.conn.set_input_focus(xproto::InputFocus::PARENT, *window, x11rb::CURRENT_TIME).map_err(other)?.check().map_err(other)?;
        self.flush()
    }

    /// Ask every window to close, as the button on its title bar would.
    pub fn close_windows(&self) -> io::Result<()> {
        let atom = |name: &[u8]| Ok::<_, io::Error>(self.conn.intern_atom(false, name).map_err(other)?.reply().map_err(other)?.atom);
        let (protocols, delete) = (atom(b"WM_PROTOCOLS")?, atom(b"WM_DELETE_WINDOW")?);
        for (window, _) in self.windows()? {
            let request = ClientMessageEvent::new(32, window, protocols, [delete, 0, 0, 0, 0]);
            self.conn.send_event(false, window, EventMask::NO_EVENT, request).map_err(other)?;
        }
        self.flush()
    }

    /// Put the window at the corner with this size. True when it had to move or change.
    pub fn place(&self, (w, h): (i32, i32)) -> io::Result<bool> {
        let wanted = Rect { x: 0, y: 0, w, h };
        // Only the main window is sized. With a second window open, leave both as they are.
        let &[(window, now)] = self.windows()?.as_slice() else { return Ok(false) };
        if now == wanted {
            return Ok(false);
        }
        let (w, h) = (u32::try_from(w).map_err(|_| invalid())?, u32::try_from(h).map_err(|_| invalid())?);
        self.conn.configure_window(window, &ConfigureWindowAux::new().x(0).y(0).width(w).height(h)).map_err(other)?;
        self.flush()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rectangle_is_cut_to_the_screen() {
        let screen = (1280, 1024);
        assert_eq!(Rect { x: 0, y: 87, w: 500, h: 700 }.within(screen), Some(Rect { x: 0, y: 87, w: 500, h: 700 }));
        assert_eq!(Rect { x: -10, y: 900, w: 500, h: 700 }.within(screen), Some(Rect { x: 0, y: 900, w: 490, h: 124 }));
        assert_eq!(Rect { x: 1300, y: 0, w: 50, h: 50 }.within(screen), None);
    }

    #[test]
    fn rectangles_overlap_only_when_they_share_area() {
        let page = Rect { x: 0, y: 87, w: 500, h: 700 };
        assert!(Rect { x: 20, y: 700, w: 100, h: 200 }.overlaps(page));
        assert!(!Rect { x: 20, y: 3072, w: 177, h: 21 }.overlaps(page));
        assert!(!Rect { x: 20, y: 100, w: 0, h: 21 }.overlaps(page));
    }

    #[test]
    fn scrolling_rounds_to_whole_wheel_clicks_and_never_none() {
        assert_eq!(wheel_clicks(400), (5, 3));
        assert_eq!(wheel_clicks(-400), (4, 3));
        assert_eq!(wheel_clicks(10), (5, 1));
        assert_eq!(wheel_clicks(-4000), (4, 33));
        assert_eq!(wheel_clicks(100_000), (5, 40));
    }
}
