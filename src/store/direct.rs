use crate::{secret::Key, store::BookDetails};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Books,
    Music,
}
impl Protocol {
    pub fn integration(self) -> crate::integrations::BuiltIn {
        match self {
            Self::Books => crate::integrations::DIRECT,
            Self::Music => crate::integrations::MUSIC,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Assignments {
    pub default_account: Option<String>,
    pub speakers: BTreeMap<std::net::IpAddr, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DirectLibrary {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub music_assignments: BTreeMap<String, Assignments>,
    pub accounts: BTreeMap<String, Account>,
    pub books: BTreeMap<String, Recording>,
    pub default_account: Option<String>,
    #[serde(default)]
    pub profiles: BTreeMap<std::net::IpAddr, Profile>,
    pub speakers: BTreeMap<std::net::IpAddr, String>,
    /// Periodic automatic sync interval in minutes (`None` uses `OPRY_DIRECT_SYNC_MINUTES`, `Some(0)` disables).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_minutes: Option<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub format: crate::encode::Format,
    pub rate: u32,
    pub bits: u8,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub selected: BTreeSet<String>,
    #[serde(default)]
    pub form_post: bool,
    pub server: String,
    pub user: String,
    pub label: String,
    pub key: Key,
    pub items: BTreeSet<String>,
    /// Whether the server lets this account download, as it said at the last connect
    /// or sync. Checked again before any copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub downloads: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recording {
    #[serde(default = "has_art")]
    pub has_art: bool,
    #[serde(default)]
    pub protocol: Protocol,
    pub server: String,
    pub item: String,
    pub title: String,
    pub details: BookDetails,
    pub key: Key,
    pub personal: BTreeMap<String, Key>,
    /// The chapter addresses a connected app has asked for, so it can list them again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<PartAddresses>,
}

/// A book's chapter addresses: `/s/<key>/chapter-<n>.mp3` under its plain key, its listeners'
/// own keys, or both. The chapters' titles are kept as the library server gave them when last asked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartAddresses {
    pub titles: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub listeners: BTreeSet<String>,
}

fn has_art() -> bool {
    true
}
