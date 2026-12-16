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

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::flow::{FLOW_SPEED_MAX_MS, FLOW_SPEED_MIN_MS};
use crate::types::{
    clean_scene_name, Result, Rgb, Scene, SceneColor, BRIGHTNESS_MAX, BRIGHTNESS_MIN, CT_MAX,
    CT_MIN,
};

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
    pub fn load_from(path: &Path) -> Preferences {
        let mut prefs = Preferences::default();
        let Ok(text) = fs::read_to_string(path) else {
            return prefs;
        };
        let Ok(Value::Object(loaded)) = serde_json::from_str::<Value>(&text) else {
            return prefs;
        };
        if let Some(Value::String(room)) = loaded.get("room") {
            let room: String = room.chars().take(ROOM_NAME_MAX).collect();
            if !room.trim().is_empty() {
                prefs.room = room;
            }
        }
        if let Some(speed) = loaded.get("speed").and_then(json_number) {
            prefs.speed = clamp_to(speed, FLOW_SPEED_MIN_MS, FLOW_SPEED_MAX_MS);
        }
        if let Some(intensity) = loaded.get("intensity").and_then(json_number) {
            prefs.intensity = clamp_to(intensity, BRIGHTNESS_MIN, BRIGHTNESS_MAX);
        }
        if let Some(Value::Array(scenes)) = loaded.get("scenes") {
            prefs.scenes = scenes
                .iter()
                .filter_map(|v| v.as_object().and_then(parse_scene))
                .collect();
        }
        prefs
    }

    /// Save to [`Preferences::path`], creating the directory; atomic
    /// (temp file in the same directory + rename), pretty-printed.
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    /// As [`Preferences::save`], to an explicit path.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        #[derive(Serialize)]
        struct OnDisk<'a> {
            room: &'a str,
            scenes: &'a [Scene],
            speed: u32,
            intensity: u8,
        }
        let mut json = serde_json::to_string_pretty(&OnDisk {
            room: &self.room,
            scenes: &self.scenes,
            speed: self.speed,
            intensity: self.intensity,
        })?;
        json.push('\n');

        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        fs::create_dir_all(dir)?;
        let file_name = path
            .file_name()
            .map_or_else(|| PREFS_FILE.into(), |n| n.to_string_lossy().into_owned());
        let tmp = dir.join(format!(".{file_name}.{}.tmp", std::process::id()));
        let written = (|| {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        Ok(written?)
    }
}

// ---------------------------------------------------------------------------
// Lenient parsing, mirroring the legacy loader
// ---------------------------------------------------------------------------

/// A JSON number as the legacy loader accepted it for `speed`/`intensity`
/// (`int` or finite `float`, truncated toward zero).
fn json_number(value: &Value) -> Option<i128> {
    match value {
        Value::Number(_) => py_int(value),
        _ => None,
    }
}

/// Python's `int(value)` for JSON values: integers as-is, floats truncated,
/// booleans as 0/1, strings parsed as decimal integers; anything else fails.
fn py_int(value: &Value) -> Option<i128> {
    match value {
        Value::Bool(b) => Some(i128::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i128)
            }),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Python truthiness of a JSON value (for the legacy `x or default` idiom).
fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `int(obj.get(key) or default)`: a missing or falsy value gives `default`.
fn int_or(obj: &Map<String, Value>, key: &str, default: i128) -> Option<i128> {
    match obj.get(key) {
        Some(v) if py_truthy(v) => py_int(v),
        _ => Some(default),
    }
}

fn clamp_to<T: TryFrom<i128> + Into<i128> + Copy>(value: i128, lo: T, hi: T) -> T {
    T::try_from(value.clamp(lo.into(), hi.into())).unwrap_or(lo)
}

/// One saved scene, or `None` if the legacy loader would have skipped it.
fn parse_scene(obj: &Map<String, Value>) -> Option<Scene> {
    let Some(Value::String(raw_name)) = obj.get("name") else {
        return None;
    };
    let brightness = clamp_to(int_or(obj, "bright", 50)?, BRIGHTNESS_MIN, BRIGHTNESS_MAX);
    let kind = if let Some(rgb) = obj.get("rgb") {
        SceneColor::Rgb(parse_rgb(rgb)?)
    } else {
        SceneColor::Ct(clamp_to(int_or(obj, "ct", 4000)?, CT_MIN, CT_MAX))
    };
    let name = clean_scene_name(raw_name);
    if name.is_empty() {
        return None;
    }
    Some(Scene {
        name,
        brightness,
        kind,
    })
}

/// The legacy `rgb_from_state` plus range check: `[r, g, b]` with every
/// channel in `0..=255`, a packed `0xRRGGBB` integer, or null/"" for white.
fn parse_rgb(value: &Value) -> Option<Rgb> {
    match value {
        Value::Null => Some(Rgb::WHITE),
        Value::String(s) if s.is_empty() => Some(Rgb::WHITE),
        Value::Array(items) => {
            let channels: Vec<u8> = items
                .iter()
                .map(|c| py_int(c).and_then(|c| u8::try_from(c).ok()))
                .collect::<Option<_>>()?;
            <[u8; 3]>::try_from(channels).ok().map(Rgb::from)
        }
        other => {
            // `value >> 16 & 255` etc. on Python's unbounded integers.
            let packed = py_int(other)?;
            let byte = |shift: u32| ((packed >> shift) & 0xFF) as u8;
            Some(Rgb::new(byte(16), byte(8), byte(0)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A unique scratch directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "yeelight-prefs-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, contents: &str) -> PathBuf {
            let path = self.0.join(PREFS_FILE);
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn load_str(contents: &str) -> Preferences {
        let dir = TempDir::new();
        Preferences::load_from(&dir.file(contents))
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = TempDir::new();
        let prefs = Preferences::load_from(&dir.0.join("nope").join(PREFS_FILE));
        assert_eq!(prefs, Preferences::default());
        assert_eq!(prefs.room, "My space");
        assert_eq!((prefs.speed, prefs.intensity), (1200, 70));
        assert!(prefs.scenes.is_empty());
    }

    #[test]
    fn round_trip() {
        let dir = TempDir::new();
        let path = dir.0.join("nested").join("yeelight").join(PREFS_FILE);
        let prefs = Preferences {
            room: "Studio — ☀".to_owned(),
            scenes: vec![
                Scene::ct("Evening", 3435, 74),
                Scene::rgb("Sunset", Rgb::new(255, 128, 0), 60),
            ],
            speed: 300,
            intensity: 1,
        };
        prefs.save_to(&path).unwrap();
        assert_eq!(Preferences::load_from(&path), prefs);

        // Exactly the legacy on-disk shape, and no temp file left behind.
        let json: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "room": "Studio — ☀",
                "scenes": [
                    {"name": "Evening", "bright": 74, "ct": 3435},
                    {"name": "Sunset", "bright": 60, "rgb": [255, 128, 0]}
                ],
                "speed": 300,
                "intensity": 1
            })
        );
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(entries.len(), 1);

        // Overwriting an existing file works too.
        let changed = Preferences {
            room: "Office".to_owned(),
            ..prefs
        };
        changed.save_to(&path).unwrap();
        assert_eq!(Preferences::load_from(&path), changed);
    }

    #[test]
    fn legacy_file_loads_losslessly() {
        // As written by the legacy app (`json.dumps(data, indent=2)`).
        let legacy = r#"{
  "room": "Living room",
  "scenes": [
    {
      "name": "Evening",
      "bright": 74,
      "ct": 3435
    },
    {
      "name": "Sunset",
      "bright": 60,
      "rgb": [
        255,
        128,
        0
      ]
    },
    {
      "name": "Exactly forty characters long, no more!!",
      "bright": 1,
      "ct": 6500
    }
  ],
  "speed": 2400,
  "intensity": 100
}"#;
        let prefs = load_str(legacy);
        assert_eq!(
            prefs,
            Preferences {
                room: "Living room".to_owned(),
                scenes: vec![
                    Scene::ct("Evening", 3435, 74),
                    Scene::rgb("Sunset", Rgb::new(255, 128, 0), 60),
                    Scene::ct("Exactly forty characters long, no more!!", 6500, 1),
                ],
                speed: 2400,
                intensity: 100,
            }
        );

        // Re-saving keeps every value.
        let dir = TempDir::new();
        let path = dir.0.join(PREFS_FILE);
        prefs.save_to(&path).unwrap();
        let resaved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let original: Value = serde_json::from_str(legacy).unwrap();
        assert_eq!(resaved, original);
    }

    #[test]
    fn malformed_files_give_defaults() {
        for contents in [
            "",
            "not json",
            "{\"room\": ",
            "null",
            "42",
            "\"text\"",
            "[]",
            "[{\"room\": \"x\"}]",
            "{}",
        ] {
            assert_eq!(load_str(contents), Preferences::default(), "{contents:?}");
        }
        // A directory where the file should be.
        let dir = TempDir::new();
        assert_eq!(Preferences::load_from(&dir.0), Preferences::default());
    }

    #[test]
    fn top_level_fields_are_validated_individually() {
        // (json, room, speed, intensity)
        let table: [(&str, &str, u32, u8); 14] = [
            (
                r#"{"room": 5, "speed": "fast", "intensity": null}"#,
                "My space",
                1200,
                70,
            ),
            (
                r#"{"room": "", "speed": [], "intensity": {}}"#,
                "My space",
                1200,
                70,
            ),
            (r#"{"room": "   "}"#, "My space", 1200, 70),
            (
                r#"{"speed": true, "intensity": false}"#,
                "My space",
                1200,
                70,
            ),
            (r#"{"speed": 0, "intensity": 0}"#, "My space", 300, 1),
            (r#"{"speed": -50, "intensity": -1}"#, "My space", 300, 1),
            (
                r#"{"speed": 99999, "intensity": 1000}"#,
                "My space",
                5000,
                100,
            ),
            (
                r#"{"speed": 18446744073709551615, "intensity": 1e300}"#,
                "My space",
                5000,
                100,
            ),
            (
                r#"{"speed": 1500.9, "intensity": 33.7}"#,
                "My space",
                1500,
                33,
            ),
            (r#"{"speed": 299.99, "intensity": 0.5}"#, "My space", 300, 1),
            (
                r#"{"room": "Den", "speed": 800, "intensity": 55}"#,
                "Den",
                800,
                55,
            ),
            (r#"{"room": " Den "}"#, " Den ", 1200, 70),
            (r#"{"scenes": "nope", "room": "Den"}"#, "Den", 1200, 70),
            (
                r#"{"scenes": {"name": "x"}, "speed": 900}"#,
                "My space",
                900,
                70,
            ),
        ];
        for (json, room, speed, intensity) in table {
            let prefs = load_str(json);
            assert_eq!(
                (prefs.room.as_str(), prefs.speed, prefs.intensity),
                (room, speed, intensity),
                "{json}"
            );
            assert!(prefs.scenes.is_empty(), "{json}");
        }
        let long = format!(r#"{{"room": "{}"}}"#, "é".repeat(60));
        assert_eq!(load_str(&long).room, "é".repeat(ROOM_NAME_MAX));
    }

    #[test]
    fn scenes_are_validated_individually() {
        // Each entry next to a valid one: Some(expected) if kept.
        let rose = Scene::rgb("Rose", Rgb::new(255, 0, 128), 34);
        let table: Vec<(&str, Option<Scene>)> = vec![
            // shape
            (r#"42"#, None),
            (r#"null"#, None),
            (r#"["Rose", 34]"#, None),
            (r#"{"bright": 40, "ct": 2700}"#, None),
            (r#"{"name": 7, "bright": 40, "ct": 2700}"#, None),
            (r#"{"name": "", "bright": 40, "ct": 2700}"#, None),
            (r#"{"name": "   ", "bright": 40, "ct": 2700}"#, None),
            // brightness: clamped, legacy `int(x or 50)`
            (
                r#"{"name": "a", "bright": 0, "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 50)),
            ),
            (
                r#"{"name": "a", "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 50)),
            ),
            (
                r#"{"name": "a", "bright": null, "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 50)),
            ),
            (
                r#"{"name": "a", "bright": -5, "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 1)),
            ),
            (
                r#"{"name": "a", "bright": 500, "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 100)),
            ),
            (
                r#"{"name": "a", "bright": 40.8, "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 40)),
            ),
            (
                r#"{"name": "a", "bright": "40", "ct": 2700}"#,
                Some(Scene::ct("a", 2700, 40)),
            ),
            (r#"{"name": "a", "bright": "bright", "ct": 2700}"#, None),
            (r#"{"name": "a", "bright": [40], "ct": 2700}"#, None),
            (r#"{"name": "a", "bright": {"v": 1}, "ct": 2700}"#, None),
            // colour temperature: clamped, legacy `int(x or 4000)`
            (
                r#"{"name": "a", "bright": 40}"#,
                Some(Scene::ct("a", 4000, 40)),
            ),
            (
                r#"{"name": "a", "bright": 40, "ct": 0}"#,
                Some(Scene::ct("a", 4000, 40)),
            ),
            (
                r#"{"name": "a", "bright": 40, "ct": 100}"#,
                Some(Scene::ct("a", 1700, 40)),
            ),
            (
                r#"{"name": "a", "bright": 40, "ct": 99999}"#,
                Some(Scene::ct("a", 6500, 40)),
            ),
            (r#"{"name": "a", "bright": 40, "ct": "warm"}"#, None),
            (r#"{"name": "a", "bright": 40, "ct": [2700]}"#, None),
            // rgb
            (
                r#"{"name": "Rose", "bright": 34, "rgb": [255, 0, 128]}"#,
                Some(rose.clone()),
            ),
            (
                r#"{"name": "Rose", "bright": 34, "rgb": [255.9, 0, "128"]}"#,
                Some(rose.clone()),
            ),
            (
                r#"{"name": "Rose", "bright": 34, "rgb": 16711808}"#,
                Some(rose.clone()),
            ),
            (
                r#"{"name": "a", "bright": 34, "rgb": null}"#,
                Some(Scene::rgb("a", Rgb::WHITE, 34)),
            ),
            (r#"{"name": "a", "bright": 34, "rgb": [255, 0]}"#, None),
            (
                r#"{"name": "a", "bright": 34, "rgb": [255, 0, 128, 0]}"#,
                None,
            ),
            (r#"{"name": "a", "bright": 34, "rgb": []}"#, None),
            (r#"{"name": "a", "bright": 34, "rgb": [256, 0, 0]}"#, None),
            (r#"{"name": "a", "bright": 34, "rgb": [-1, 0, 0]}"#, None),
            (r#"{"name": "a", "bright": 34, "rgb": ["red", 0, 0]}"#, None),
            (r#"{"name": "a", "bright": 34, "rgb": [null, 0, 0]}"#, None),
            (r#"{"name": "a", "bright": 34, "rgb": {"r": 1}}"#, None),
            (r#"{"name": "a", "bright": 34, "rgb": "pink"}"#, None),
            // rgb wins over ct when both are present, as in the legacy app
            (
                r#"{"name": "Rose", "bright": 34, "ct": 2700, "rgb": [255, 0, 128]}"#,
                Some(rose.clone()),
            ),
            // names: trimmed and truncated
            (
                r#"{"name": "  Padded  ", "bright": 40, "ct": 2700}"#,
                Some(Scene::ct("Padded", 2700, 40)),
            ),
        ];
        let valid = Scene::ct("Keep", 3000, 50);
        for (entry, want) in table {
            let json =
                format!(r#"{{"scenes": [{entry}, {{"name": "Keep", "bright": 50, "ct": 3000}}]}}"#);
            let got = load_str(&json).scenes;
            let expected: Vec<Scene> = want.into_iter().chain([valid.clone()]).collect();
            assert_eq!(got, expected, "{entry}");
        }

        let long = format!(
            r#"{{"scenes": [{{"name": "{}", "bright": 40, "ct": 2700}}]}}"#,
            "x".repeat(100)
        );
        assert_eq!(load_str(&long).scenes[0].name, "x".repeat(40));
    }
}
