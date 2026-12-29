//! What a screen reader is told: where the page is and which controls take typing. Read only.
use super::screen::Rect;
use crate::browser::cdp::invalid;
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::HashMap, io, time::Duration};
use tokio::time::timeout;
use zbus::{Connection, DynamicType, OwnedObjectPath, Type, Variant};

/// One thing on the accessibility bus: who owns it and where.
pub(in crate::browser) type Obj = (String, OwnedObjectPath);
type Rule = (Vec<i32>, i32, HashMap<String, String>, i32, Vec<i32>, i32, Vec<String>, i32, bool);

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
// Roles and states as the accessibility interface numbers them.
const FRAME: u32 = 23;
pub(super) const PAGE_TAB: u32 = 37;
pub(super) const PASSWORD: u32 = 40;
pub(super) const DOCUMENT: u32 = 95;
pub(super) const EDITABLE: u32 = 7;
const FOCUSABLE: u32 = 11;
const FOCUSED: u32 = 12;
pub(super) const SELECTED: u32 = 23;
const ALL: i32 = 1;
const ANY: i32 = 2;
const MOST_FIELDS: i32 = 96;

pub(super) struct Target {
    pub frame: Obj,
    pub page: Option<Obj>,
    pub window: Rect,
    pub area: Rect,
    pub address: String,
}

impl Target {
    /// How much of the window is the browser's own bars.
    pub fn bars(&self) -> (i32, i32) {
        (self.window.w - self.area.w, self.window.h - self.area.h)
    }
}

pub(super) struct Seen {
    pub obj: Obj,
    pub password: bool,
    pub area: Rect,
}

#[derive(Clone)]
pub(in crate::browser) struct Reader {
    bus: Connection,
}

/// A control or page that has gone away is the phone's cue to look again, not a failure.
fn gone(error: zbus::Error) -> io::Error {
    match error {
        zbus::Error::MethodError(..) | zbus::Error::FDO(_) => invalid(),
        other => io::Error::other(other),
    }
}

pub(super) fn unless_gone<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn bits(set: &[u32], words: usize) -> Vec<i32> {
    let mut out = vec![0u32; words];
    for &bit in set {
        if let Some(word) = out.get_mut(bit as usize / 32) {
            *word |= 1 << (bit % 32);
        }
    }
    out.into_iter().map(|word| i32::from_ne_bytes(word.to_ne_bytes())).collect()
}

pub(super) fn has(words: &[u32], bit: u32) -> bool {
    words.get(bit as usize / 32).is_some_and(|word| word >> (bit % 32) & 1 == 1)
}

impl Reader {
    /// Say that assistive technology is in use. The browser decides at start whether to answer one.
    pub async fn announce() -> io::Result<()> {
        let session = Connection::session().await.map_err(io::Error::other)?;
        for flag in ["IsEnabled", "ScreenReaderEnabled"] {
            let body = ("org.a11y.Status", flag, Variant::Bool(true));
            let call = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.freedesktop.DBus.Properties"), "Set", &body);
            timeout(Duration::from_secs(5), call).await?.map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub async fn connect() -> io::Result<Self> {
        let session = Connection::session().await.map_err(io::Error::other)?;
        let call = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &());
        let reply = timeout(Duration::from_secs(5), call).await?.map_err(io::Error::other)?;
        let address: String = reply.body().deserialize().map_err(io::Error::other)?;
        let bus = zbus::connection::Builder::address(address.as_str()).build().await.map_err(io::Error::other)?;
        Ok(Self { bus })
    }

    pub(super) async fn ask<B, R>(&self, obj: &Obj, interface: &str, method: &str, body: &B) -> io::Result<R>
    where
        B: Serialize + DynamicType,
        R: DeserializeOwned + Type,
    {
        let call = self.bus.call_method(Some(obj.0.as_str()), obj.1.as_str(), Some(interface), method, body);
        let reply = timeout(Duration::from_secs(3), call).await?.map_err(gone)?;
        reply.body().deserialize().map_err(io::Error::other)
    }

    pub(super) async fn matching(&self, under: &Obj, states: &[u32], roles: &[u32], most: i32) -> io::Result<Vec<Obj>> {
        let rule: Rule = (bits(states, 2), ALL, HashMap::new(), ALL, bits(roles, 4), ANY, Vec::new(), ALL, false);
        self.ask(under, "org.a11y.atspi.Collection", "GetMatches", &(rule, 1u32, most, true)).await
    }

    pub(super) async fn children(&self, obj: &Obj) -> io::Result<Vec<Obj>> {
        self.ask(obj, ACCESSIBLE, "GetChildren", &()).await
    }

    pub(super) async fn name(&self, obj: &Obj) -> io::Result<String> {
        let value: zbus::OwnedVariant = self.ask(obj, "org.freedesktop.DBus.Properties", "Get", &(ACCESSIBLE, "Name")).await?;
        <&str>::try_from(&value).map(str::to_owned).map_err(|_| invalid())
    }

    pub(super) async fn parent(&self, obj: &Obj) -> io::Result<Obj> {
        let value: zbus::OwnedVariant = self.ask(obj, "org.freedesktop.DBus.Properties", "Get", &(ACCESSIBLE, "Parent")).await?;
        Obj::try_from(value).map_err(|_| invalid())
    }

    pub(super) async fn area(&self, obj: &Obj) -> io::Result<Rect> {
        let (x, y, w, h): (i32, i32, i32, i32) = self.ask(obj, COMPONENT, "GetExtents", &(0u32,)).await?;
        Ok(Rect { x, y, w, h })
    }

    pub(super) async fn state(&self, obj: &Obj) -> io::Result<Vec<u32>> {
        self.ask(obj, ACCESSIBLE, "GetState", &()).await
    }

    pub(super) async fn role(&self, obj: &Obj) -> io::Result<u32> {
        self.ask(obj, ACCESSIBLE, "GetRole", &()).await
    }

    async fn visible_document(&self, frame: &Obj) -> io::Result<Option<(Obj, Rect)>> {
        for page in self.matching(frame, &[], &[DOCUMENT], 0).await? {
            if let Some(area) = unless_gone(self.area(&page).await)?
                && area.w > 0
                && area.h > 0
            {
                return Ok(Some((page, area)));
            }
        }
        Ok(None)
    }

    /// A browser toolbar bubble can expose a document with zero painted pixels.
    async fn window(&self, app: &Obj) -> io::Result<(Obj, Option<(Obj, Rect)>)> {
        let mut first = None;
        for child in self.children(app).await?.into_iter().rev() {
            if unless_gone(self.role(&child).await)? != Some(FRAME) {
                continue;
            }
            let page = unless_gone(self.visible_document(&child).await)?.flatten();
            if page.is_some() {
                return Ok((child, page));
            }
            first = Some(child);
        }
        Ok((first.ok_or_else(invalid)?, None))
    }

    /// The browser itself, above its windows and bubbles.
    pub(super) async fn app(&self) -> io::Result<Obj> {
        let root = ("org.a11y.atspi.Registry".to_owned(), OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root").map_err(io::Error::other)?);
        self.children(&root).await?.into_iter().next().ok_or_else(invalid)
    }

    /// Do what a press on this control does.
    pub(super) async fn act(&self, obj: &Obj) -> io::Result<bool> {
        self.ask(obj, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await
    }

    /// The newest browser window and the page showing in it.
    pub(super) async fn target(&self) -> io::Result<Target> {
        let app = self.app().await?;
        let (frame, page) = self.window(&app).await?;
        let window = self.area(&frame).await?;
        let (page, area, address) = match page {
            Some((page, area)) => {
                let about: HashMap<String, String> = self.ask(&page, "org.a11y.atspi.Document", "GetAttributes", &()).await?;
                (Some(page), area, about.get("URI").cloned().unwrap_or_default())
            }
            None => (None, window, String::new()),
        };
        Ok(Target { frame, page, window, area, address })
    }

    /// Controls on the page that take typing, frames inside it included. Never their contents.
    pub(super) async fn fields(&self, page: &Obj) -> io::Result<Vec<Seen>> {
        let mut seen = Vec::new();
        for obj in self.matching(page, &[EDITABLE, FOCUSABLE], &[], MOST_FIELDS).await? {
            let Some(role) = unless_gone(self.role(&obj).await)? else { continue };
            let Some(area) = unless_gone(self.area(&obj).await)? else { continue };
            seen.push(Seen { obj, password: role == PASSWORD, area });
        }
        Ok(seen)
    }

    /// Whether this control has the keyboard, and if so whether it is a password field.
    pub async fn focused(&self, obj: &Obj) -> io::Result<Option<bool>> {
        let Some(state) = unless_gone(self.state(obj).await)? else { return Ok(None) };
        if !has(&state, FOCUSED) {
            return Ok(None);
        }
        Ok(unless_gone(self.role(obj).await)?.map(|role| role == PASSWORD))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_or_state_sets_one_bit_in_its_word() {
        assert_eq!(bits(&[DOCUMENT], 4), vec![0, 0, i32::MIN, 0]);
        assert_eq!(bits(&[EDITABLE, FOCUSABLE], 2), vec![(1 << 7) | (1 << 11), 0]);
        assert_eq!(bits(&[], 2), vec![0, 0]);
        assert_eq!(bits(&[400], 2), vec![0, 0]);
    }

    #[test]
    fn a_state_is_read_from_the_word_that_holds_it() {
        let state = [1 << FOCUSED, 0];
        assert!(has(&state, FOCUSED));
        assert!(!has(&state, SELECTED));
        assert!(!has(&state, 64));
    }
}
