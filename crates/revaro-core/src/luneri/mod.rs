//! Personal game metadata; game data continues to belong to the file workspace.
use serde::{Deserialize, Serialize};

use crate::Timestamp;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    pub id: String,
    /// Base62-encoded Snowflake. Kept as text across JSON/JavaScript boundaries.
    pub short_id: String,
    pub file_id: String,
    pub name: String,
    pub source_name: String,
    pub directory: bool,
    pub available: bool,
    pub engine: String,
    pub entry: String,
    pub key_config: Option<String>,
    pub has_cover: bool,
    pub updated_at: String,
    /// Last explicit launch from the private game player.
    #[serde(default)]
    pub last_opened: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_completed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveGame {
    pub file_id: String,
    pub name: String,
    pub engine: String,
    pub entry: String,
    pub key_config: Option<String>,
    /// A new manual cover; omitted to keep the current cover.
    pub cover: Option<String>,
    #[serde(default)]
    pub reset_cover: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSource {
    pub name: String,
    pub entries: Vec<String>,
}

pub mod engines;
pub mod sharing;
