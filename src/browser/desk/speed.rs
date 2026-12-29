//! Read and operate the playback-speed controls of the identified recording.
use super::{
    Desk,
    book_player::named_page as page,
    catalog::{names, nodes},
    reader::{Obj, Reader},
};
use crate::browser::cdp::invalid;
use serde_json::{Value, json};
use std::{collections::HashMap, io, time::Duration};
use tokio::time::sleep;
use zbus::{OwnedVariant, Variant};

const VALUE: &str = "org.a11y.atspi.Value";
const PROPS: &str = "org.freedesktop.DBus.Properties";

fn percent(rate: f64) -> Option<u16> {
    let n = rate * 100.0;
    ((1.0..=1000.001).contains(&n) && (n - n.round()).abs() < 0.001).then(|| n.round() as u16)
}

fn spoken(text: &str) -> Option<u16> {
    if text == "Normal speed" {
        return Some(100);
    }
    percent(text.strip_suffix(" times")?.parse().ok()?)
}

async fn one(reader: &Reader, page: &Obj, role: u32, label: &str) -> io::Result<Obj> {
    let mut found = None;
    for node in nodes(reader, page, &[role]).await? {
        if reader.name(&node).await? == label && found.replace(node).is_some() {
            return Err(invalid());
        }
    }
    found.ok_or_else(invalid)
}

async fn rate(reader: &Reader, button: &Obj) -> io::Result<u16> {
    let v: OwnedVariant = reader.ask(button, PROPS, "Get", &("org.a11y.atspi.Accessible", "Description")).await?;
    spoken(<&str>::try_from(&v).map_err(|_| invalid())?).ok_or_else(invalid)
}

pub(super) async fn current(reader: &Reader, addresses: &[String], title: &str) -> Option<u16> {
    let p = page(reader, addresses, title).await.ok()?;
    let button = one(reader, &p, 43, "Playback Speed").await.ok()?;
    rate(reader, &button).await.ok()
}

async fn slider(reader: &Reader, p: &Obj) -> io::Result<Obj> {
    one(reader, p, 83, "Playback Speed").await?;
    one(reader, p, 51, "Fine-tune playback speed").await
}

async fn wait_slider(reader: &Reader, p: &Obj) -> io::Result<Obj> {
    for _ in 0..8 {
        if let Ok(s) = slider(reader, p).await {
            return Ok(s);
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(invalid())
}

struct Scale {
    min: u16,
    max: u16,
    step: u16,
    current: u16,
}

impl Scale {
    fn includes(&self, n: u16) -> bool {
        (self.min..=self.max).contains(&n) && (n - self.min).is_multiple_of(self.step)
    }
}

async fn scale(reader: &Reader, p: &Obj, control: &Obj) -> io::Result<Scale> {
    let props: HashMap<String, OwnedVariant> = reader.ask(control, PROPS, "GetAll", &(VALUE,)).await?;
    let value = |key: &str| props.get(key).and_then(|v| f64::try_from(v).ok()).and_then(percent);
    let (min, max, current) =
        (value("MinimumValue").ok_or_else(invalid)?, value("MaximumValue").ok_or_else(invalid)?, value("CurrentValue").ok_or_else(invalid)?);
    let labels = names(reader, p, &[116]).await?;
    let mut declared = labels.iter().filter_map(|s| s.split_once("-percent increments, between ")).filter_map(|(step, bounds)| {
        let (low, high) = bounds.strip_suffix('.')?.split_once(" and ")?;
        (percent(low.parse().ok()?) == Some(min) && percent(high.parse().ok()?) == Some(max)).then(|| step.parse::<u16>().ok()).flatten()
    });
    let step = value("MinimumIncrement").or_else(|| declared.next()).filter(|n| *n > 0).ok_or_else(invalid)?;
    let scale = Scale { min, max, step, current };
    if min >= max || !scale.includes(current) || !scale.includes(max) {
        return Err(invalid());
    }
    Ok(scale)
}

async fn change(reader: &Reader, p: &Obj, control: &Obj, wanted: Option<u16>) -> io::Result<Value> {
    let mut s = scale(reader, p, control).await?;
    if let Some(n) = wanted {
        if !s.includes(n) {
            return Ok(json!({"ok":true,"outside":true}));
        }
        if s.current != n {
            reader.ask::<_, ()>(control, PROPS, "Set", &(VALUE, "CurrentValue", Variant::F64(f64::from(n) / 100.0))).await?;
            for _ in 0..6 {
                sleep(Duration::from_millis(90)).await;
                s = scale(reader, p, control).await?;
                if s.current == n {
                    break;
                }
            }
            if s.current != n {
                return Err(invalid());
            }
        }
    }
    Ok(json!({"ok":true,"percent":s.current,"min_percent":s.min,"max_percent":s.max,"step_percent":s.step}))
}

async fn close_and_read(desk: &Desk, addresses: &[String], title: &str, control: &Obj) -> io::Result<u16> {
    let p = page(&desk.reader, addresses, title).await?;
    if slider(&desk.reader, &p).await? != *control {
        return Err(invalid());
    }
    desk.screen.key("Escape")?;
    for _ in 0..8 {
        sleep(Duration::from_millis(100)).await;
        if let Some(actual) = current(&desk.reader, addresses, title).await {
            return Ok(actual);
        }
    }
    Err(invalid())
}

async fn open(desk: &Desk, p: &Obj, addresses: &[String], title: &str) -> io::Result<Obj> {
    let r = &desk.reader;
    let button = one(r, p, 43, "Playback Speed").await?;
    rate(r, &button).await?;
    let area = r.area(&button).await?;
    if area.w <= 0 || area.h <= 0 || area.within(desk.screen.size()) != Some(area) {
        return Err(invalid());
    }
    if names(r, p, &[116]).await?.iter().any(|s| s.starts_with("You are in a dialog")) {
        return Err(invalid());
    }
    if page(r, addresses, title).await? != *p || !r.ask::<_, bool>(&button, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
        return Err(invalid());
    }
    wait_slider(r, p).await
}

pub(super) async fn operate(desk: &Desk, addresses: &[String], title: &str, wanted: Option<u16>) -> io::Result<Value> {
    if let [address] = addresses
        && let Some(setup) = crate::integrations::SavedBooks::for_address(address)
    {
        if setup.paged.is_some() {
            let target = desk.reader.target().await?;
            if target.address != *address {
                return Err(invalid());
            }
            return super::track_menu::speed(desk, &target, title, &setup, wanted).await;
        }
        return super::saved_transport::speed(&desk.reader, address, title, &setup, wanted).await;
    }
    let r = &desk.reader;
    let p = page(r, addresses, title).await?;
    let already_open = slider(r, &p).await.ok();
    let opened = already_open.is_none();
    let control = if let Some(control) = already_open { control } else { open(desk, &p, addresses, title).await? };
    if page(r, addresses, title).await? != p {
        return Err(invalid());
    }
    let answer = change(r, &p, &control, wanted).await;
    if page(r, addresses, title).await? != p {
        return Err(invalid());
    }
    if opened {
        let actual = close_and_read(desk, addresses, title, &control).await?;
        if answer.as_ref().ok().and_then(|v| v["percent"].as_u64()).is_some_and(|n| n != u64::from(actual)) {
            return Err(invalid());
        }
    }
    answer
}
