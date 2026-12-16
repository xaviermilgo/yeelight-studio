//! Connection config at `$XDG_CONFIG_HOME/yeelight/config.json`
//! (default `~/.config/yeelight/config.json`), shared with the legacy app.
//!
//! Owner: `feat/lan-client`. [`config_dir`] is implemented now because
//! `prefs.rs` (`feat/domain`) needs it too.
//!
//! File shape: `{"ip": "192.168.1.50", "ssid": "HomeWifi", ...}`. Unknown
//! keys are kept in [`Config::extra`] and written back unchanged.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use crate::types::Result;

/// File name of the connection config inside [`config_dir`].
pub const CONFIG_FILE: &str = "config.json";

/// `$XDG_CONFIG_HOME/yeelight` when that variable is set to an absolute
/// path, otherwise `~/.config/yeelight` (the platform config dir elsewhere).
/// Does not create the directory.
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("yeelight")
}

/// Saved connection settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// Last bulb address that worked. A missing or unparsable `"ip"` loads as `None`.
    pub ip: Option<Ipv4Addr>,
    /// Wi-Fi the bulb was last provisioned onto.
    pub ssid: Option<String>,
    /// Every other top-level key, preserved verbatim on save.
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Config {
    /// `config_dir()/config.json`.
    pub fn path() -> PathBuf {
        config_dir().join(CONFIG_FILE)
    }

    /// Load from [`Config::path`]. Never fails: a missing, unreadable or
    /// non-object file yields `Config::default()`.
    pub fn load() -> Config {
        Self::load_from(&Self::path())
    }

    /// As [`Config::load`], from an explicit path (used by tests).
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn load_from(path: &Path) -> Config {
        todo!("feat/lan-client")
    }

    /// Write to [`Config::path`], creating the directory. `None` fields are
    /// omitted. The write is atomic (temp file in the same dir + rename).
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    /// As [`Config::save`], to an explicit path.
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn save_to(&self, path: &Path) -> Result<()> {
        todo!("feat/lan-client")
    }

    /// Load, apply `edit`, save, and return the saved config: the
    /// read-modify-write used whenever an IP or SSID is recorded.
    pub fn update(edit: impl FnOnce(&mut Config)) -> Result<Config> {
        let mut config = Self::load();
        edit(&mut config);
        config.save()?;
        Ok(config)
    }
}
