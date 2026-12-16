//! Connection config at `$XDG_CONFIG_HOME/yeelight/config.json`
//! (default `~/.config/yeelight/config.json`), shared with the legacy app.
//!
//! Owner: `feat/lan-client`. [`config_dir`] is implemented now because
//! `prefs.rs` (`feat/domain`) needs it too.
//!
//! File shape: `{"ip": "192.168.1.50", "ssid": "HomeWifi", ...}`. Unknown
//! keys are kept in [`Config::extra`] and written back unchanged.

use std::fs;
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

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
    pub fn load_from(path: &Path) -> Config {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("cannot read {}: {e}", path.display());
                }
                return Config::default();
            }
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => Self::from_map(map),
            Ok(_) => {
                log::warn!("{} is not a JSON object; ignoring it", path.display());
                Config::default()
            }
            Err(e) => {
                log::warn!("{} is not valid JSON ({e}); ignoring it", path.display());
                Config::default()
            }
        }
    }

    /// Split a top-level JSON object into the typed fields and `extra`.
    /// A known key with an unusable value (e.g. `"ip": "garbage"`) is dropped
    /// rather than kept in `extra`, so it cannot shadow the typed field.
    fn from_map(mut map: Map<String, Value>) -> Config {
        let ip = map
            .remove("ip")
            .and_then(|v| v.as_str().and_then(|s| s.trim().parse::<Ipv4Addr>().ok()));
        let ssid = map
            .remove("ssid")
            .and_then(|v| v.as_str().map(str::to_owned));
        Config {
            ip,
            ssid,
            extra: map,
        }
    }

    /// The JSON object written to disk: `extra`, then the typed fields.
    fn to_map(&self) -> Map<String, Value> {
        let mut map = self.extra.clone();
        match self.ip {
            Some(ip) => map.insert("ip".to_owned(), Value::String(ip.to_string())),
            None => map.remove("ip"),
        };
        match &self.ssid {
            Some(ssid) => map.insert("ssid".to_owned(), Value::String(ssid.clone())),
            None => map.remove("ssid"),
        };
        map
    }

    /// Write to [`Config::path`], creating the directory. `None` fields are
    /// omitted. The write is atomic (temp file in the same dir + rename).
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    /// As [`Config::save`], to an explicit path.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(&Value::Object(self.to_map()))?;
        bytes.push(b'\n');
        write_atomic(path, &bytes)?;
        Ok(())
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

/// Write `bytes` to `path` atomically: write a temp file in the same
/// directory, fsync it, then rename it over `path`. Creates the parent
/// directory. If `path` already exists its permissions are kept, and if it
/// is a symlink the link's target is replaced rather than the link itself.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir)?;

    let file_name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
        .to_string_lossy();
    let tmp = dir.join(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        if let Ok(meta) = fs::metadata(&target) {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "yeelight-config-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn file(&self) -> PathBuf {
            self.0.join("yeelight").join(CONFIG_FILE)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn missing_file_is_default() {
        let dir = TempDir::new();
        assert_eq!(Config::load_from(&dir.file()), Config::default());
    }

    #[test]
    fn malformed_files_are_default() {
        let dir = TempDir::new();
        let path = dir.file();
        for text in ["", "{", "not json", "[1,2]", "\"ip\"", "null", "42"] {
            write(&path, text);
            assert_eq!(Config::load_from(&path), Config::default(), "{text:?}");
        }
    }

    #[test]
    fn legacy_python_file_loads() {
        // json.dump(data, f) output from the Python app: compact, ip only.
        let dir = TempDir::new();
        let path = dir.file();
        write(&path, r#"{"ip": "192.168.1.50"}"#);
        let config = Config::load_from(&path);
        assert_eq!(config.ip, Some(Ipv4Addr::new(192, 168, 1, 50)));
        assert_eq!(config.ssid, None);
        assert!(config.extra.is_empty());
    }

    #[test]
    fn bad_known_values_load_as_none() {
        let dir = TempDir::new();
        let path = dir.file();
        write(&path, r#"{"ip": "not-an-ip", "ssid": 7, "keep": true}"#);
        let config = Config::load_from(&path);
        assert_eq!(config.ip, None);
        assert_eq!(config.ssid, None);
        assert_eq!(config.extra.get("keep"), Some(&Value::Bool(true)));
        assert!(!config.extra.contains_key("ip"));
    }

    #[test]
    fn round_trip_preserves_unknown_keys() {
        let dir = TempDir::new();
        let path = dir.file();
        write(
            &path,
            r#"{"ip":"10.0.0.7","ssid":"Home","token":"abc","nested":{"a":[1,2,{"b":null}]},"n":1.5}"#,
        );
        let mut config = Config::load_from(&path);
        assert_eq!(config.ip, Some(Ipv4Addr::new(10, 0, 0, 7)));
        assert_eq!(config.ssid.as_deref(), Some("Home"));
        assert_eq!(config.extra.len(), 3);

        config.ip = Some(Ipv4Addr::new(10, 0, 0, 8));
        config.save_to(&path).unwrap();

        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            raw,
            serde_json::json!({
                "ip": "10.0.0.8",
                "ssid": "Home",
                "token": "abc",
                "nested": {"a": [1, 2, {"b": null}]},
                "n": 1.5
            })
        );
        assert_eq!(Config::load_from(&path), config);
    }

    #[test]
    fn none_fields_are_omitted() {
        let dir = TempDir::new();
        let path = dir.file();
        let mut config = Config {
            ip: Some(Ipv4Addr::new(10, 0, 0, 7)),
            ssid: None,
            extra: Map::new(),
        };
        // A stray "ssid" in extra must not survive when the typed field is None.
        config
            .extra
            .insert("ssid".to_owned(), Value::String("old".to_owned()));
        config.save_to(&path).unwrap();
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw, serde_json::json!({"ip": "10.0.0.7"}));
    }

    #[test]
    fn save_creates_directory_and_leaves_no_temp_files() {
        let dir = TempDir::new();
        let path = dir.file();
        assert!(!path.parent().unwrap().exists());
        Config::default().save_to(&path).unwrap();
        Config::default().save_to(&path).unwrap();
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec![CONFIG_FILE.to_owned()]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let path = dir.file();
        write(&path, "{}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        Config::default().save_to(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn save_through_symlink_replaces_target() {
        let dir = TempDir::new();
        let real = dir.0.join("real.json");
        fs::write(&real, "{}").unwrap();
        let link = dir.0.join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        Config {
            ip: Some(Ipv4Addr::new(10, 0, 0, 9)),
            ..Config::default()
        }
        .save_to(&link)
        .unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            Config::load_from(&real).ip,
            Some(Ipv4Addr::new(10, 0, 0, 9))
        );
    }
}
