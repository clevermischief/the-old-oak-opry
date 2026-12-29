use serde::{Deserialize, Serialize};

use crate::secret::Key;
use crate::stamp::Stamp;

/// Another program in the home that may read the collection, added by a parent. It
/// answers to no product name here: Opry knows it only by the label a parent gave it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub label: String,
    /// The key Opry issued to it. It opens the catalog door and nothing else.
    pub key: Key,
    /// The sources it may see. None is every source, including ones set up later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<String>>,
    /// The household groups it may see. None is every group, including ones added later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
    /// Whether it may see what is playing now. A grant of its own, off until a parent
    /// turns it on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sessions: bool,
    /// Whether it may copy the files of a title whose source allows it. Off until a
    /// parent turns it on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub files: bool,
    /// Whether it may report listening, which Opry writes at the source. Off until a
    /// parent turns it on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listening: bool,
    /// Whether it may control what is playing: play, pause, skip, chapter or song, and speed. Off until a parent turns it on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub controls: bool,
    pub created_at: Stamp,
}
