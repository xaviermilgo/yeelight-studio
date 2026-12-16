//! Studio preferences at `$XDG_CONFIG_HOME/yeelight/studio.json`
//! (default `~/.config/yeelight/studio.json`), compatible with the legacy app.
//!
//! Owner: `feat/domain`.
//!
//! File shape: `{"room": "My space", "scenes": [<Scene>...], "speed": 1200,
//! "intensity": 70}`, where each scene uses [`Scene`]'s serde shape.
//! Loading is lenient, as in the legacy app: a bad or missing file gives the
//! defaults; within a good file, each invalid field falls back to its
//! default, out-of-range numbers are clamped, and invalid scene entries
//! (bad shape, empty name, out-of-range colour) are dropped individually.

use std::path::{Path, PathBuf};

use crate::types::{Result, Scene};

/// File name of the preferences inside [`crate::config::config_dir`].
pub const PREFS_FILE: &str = "studio.json";
/// Room name used when none is set (or the saved one is blank).
pub const DEFAULT_ROOM: &str = "My space";
/// Maximum room name length in characters.
pub const ROOM_NAME_MAX: usize = 40;
/// Default party-flow transition per colour, in ms.
pub const DEFAULT_SPEED_MS: u32 = 1200;
/// Default party-flow brightness, in percent.
pub const DEFAULT_INTENSITY: u8 = 70;

/// User preferences for the studio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences {
    /// Display name of the room, at most [`ROOM_NAME_MAX`] characters.
    pub room: String,
    /// User-saved scenes, in display order.
    pub scenes: Vec<Scene>,
    /// Party-flow transition per colour in ms, within
    /// [`FLOW_SPEED_MIN_MS`](crate::flow::FLOW_SPEED_MIN_MS)`..=`[`FLOW_SPEED_MAX_MS`](crate::flow::FLOW_SPEED_MAX_MS).
    pub speed: u32,
    /// Party-flow brightness percent, `1..=100`.
    pub intensity: u8,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            room: DEFAULT_ROOM.to_owned(),
            scenes: Vec::new(),
            speed: DEFAULT_SPEED_MS,
            intensity: DEFAULT_INTENSITY,
        }
    }
}

impl Preferences {
    /// `config_dir()/studio.json`.
    pub fn path() -> PathBuf {
        crate::config::config_dir().join(PREFS_FILE)
    }

    /// Load from [`Preferences::path`]; never fails (see module docs).
    pub fn load() -> Preferences {
        Self::load_from(&Self::path())
    }

    /// As [`Preferences::load`], from an explicit path (used by tests).
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn load_from(path: &Path) -> Preferences {
        todo!("feat/domain")
    }

    /// Save to [`Preferences::path`], creating the directory; atomic
    /// (temp file in the same directory + rename), pretty-printed.
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    /// As [`Preferences::save`], to an explicit path.
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn save_to(&self, path: &Path) -> Result<()> {
        todo!("feat/domain")
    }
}
