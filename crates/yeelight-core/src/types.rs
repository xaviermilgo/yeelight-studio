//! Shared value types, limits, and the crate error type.
//!
//! Owner: complete in the skeleton (no feature branch). Changes here affect
//! every branch, so extend rather than reshape.

use std::fmt;
use std::net::Ipv4Addr;
use std::ops::RangeInclusive;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Warmest colour temperature the bulb accepts, in kelvin.
pub const CT_MIN: u16 = 1700;
/// Coolest colour temperature the bulb accepts, in kelvin.
pub const CT_MAX: u16 = 6500;
/// `CT_MIN..=CT_MAX`, handy for sliders.
pub const CT_RANGE: RangeInclusive<u16> = CT_MIN..=CT_MAX;

/// Lowest brightness percentage (the bulb has no 0; use power off instead).
pub const BRIGHTNESS_MIN: u8 = 1;
/// Highest brightness percentage.
pub const BRIGHTNESS_MAX: u8 = 100;
/// `BRIGHTNESS_MIN..=BRIGHTNESS_MAX`, handy for sliders.
pub const BRIGHTNESS_RANGE: RangeInclusive<u8> = BRIGHTNESS_MIN..=BRIGHTNESS_MAX;

/// Largest hue in degrees accepted by `set_hsv` (0..=359).
pub const HUE_MAX: u16 = 359;
/// Largest saturation percentage accepted by `set_hsv` (0..=100).
pub const SAT_MAX: u8 = 100;

/// Maximum length, in characters, of a scene name (longer names are truncated).
pub const SCENE_NAME_MAX: usize = 40;

/// Name shown for a bulb that has not reported one.
pub const DEFAULT_BULB_NAME: &str = "Yeelight";

/// Clamp a brightness percentage into `1..=100`.
pub const fn clamp_brightness(pct: u8) -> u8 {
    if pct < BRIGHTNESS_MIN {
        BRIGHTNESS_MIN
    } else if pct > BRIGHTNESS_MAX {
        BRIGHTNESS_MAX
    } else {
        pct
    }
}

/// Clamp a colour temperature into `1700..=6500` K.
pub const fn clamp_ct(kelvin: u16) -> u16 {
    if kelvin < CT_MIN {
        CT_MIN
    } else if kelvin > CT_MAX {
        CT_MAX
    } else {
        kelvin
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Every fallible operation in this crate returns this error.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Socket, file, or process I/O failure (timeouts surface as
    /// `std::io::ErrorKind::TimedOut` / `WouldBlock`).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Malformed JSON from the bulb or on disk.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Discovery found no bulb (SSDP, saved IP and subnet scan all failed).
    #[error("no Yeelight bulb found on the network (is LAN control enabled?)")]
    NotFound,

    /// The bulb's address is known but nothing answers on the LAN port.
    #[error("the bulb at {0} is not reachable")]
    Unreachable(Ipv4Addr),

    /// The bulb answered a LAN command with an error object.
    #[error("bulb error {code}: {message}")]
    Bulb { code: i64, message: String },

    /// The bulb (LAN or MiIO) sent something we could not interpret.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// A caller-supplied value was rejected (e.g. a malformed hex colour).
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// An external program (`nmcli`, `ip`) failed or is missing.
    #[error("{program} failed: {message}")]
    Command { program: String, message: String },

    /// MiIO (UDP 54321) handshake/encryption/command failure.
    #[error("MiIO: {0}")]
    Miio(String),

    /// The network is in range but not on 2.4 GHz, the only band the bulb
    /// has; the message is user-facing.
    #[error("“{ssid}” isn't on 2.4 GHz, and the bulb only joins 2.4 GHz Wi-Fi")]
    WrongBand { ssid: String },

    /// A provisioning step failed; the message is user-facing.
    #[error("provisioning failed: {0}")]
    Provision(String),
}

impl Error {
    /// The bulb took the connection but never answered on it: it ran out of
    /// time, or hung up. It is on the network, so this is not the same as
    /// [`Error::Unreachable`] or [`Error::NotFound`], and trying again soon
    /// only adds to its load.
    pub fn is_silence(&self) -> bool {
        use std::io::ErrorKind::*;
        matches!(self, Error::Io(e) if matches!(
            e.kind(),
            TimedOut | WouldBlock | UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe
        ))
    }
}

/// `std::result::Result` specialised to this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

// ---------------------------------------------------------------------------
// Rgb
// ---------------------------------------------------------------------------

/// An sRGB colour. Serialises as a `[r, g, b]` array (the legacy on-disk shape).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(from = "[u8; 3]", into = "[u8; 3]")]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const WHITE: Rgb = Rgb::new(255, 255, 255);
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Unpack `0xRRGGBB` (the bulb's `rgb` property). Bits above 24 are ignored.
    pub const fn from_u32(value: u32) -> Self {
        Self {
            r: ((value >> 16) & 0xFF) as u8,
            g: ((value >> 8) & 0xFF) as u8,
            b: (value & 0xFF) as u8,
        }
    }

    /// Pack as `0xRRGGBB` (what `set_rgb` sends to the bulb).
    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// Parse `"#RRGGBB"` or `"RRGGBB"` (case-insensitive, surrounding
    /// whitespace ignored). Anything else is [`Error::InvalidInput`].
    pub fn from_hex(text: &str) -> Result<Self> {
        let digits = text.trim();
        let digits = digits.strip_prefix('#').unwrap_or(digits);
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidInput(format!(
                "expected a six-digit hex colour such as #FF9966, got {text:?}"
            )));
        }
        let value = u32::from_str_radix(digits, 16)
            .map_err(|e| Error::InvalidInput(format!("{text:?}: {e}")))?;
        Ok(Self::from_u32(value))
    }

    /// Format as uppercase `"#RRGGBB"`.
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Full-value HSV to RGB. `hue` is degrees (wrapped modulo 360),
    /// `sat` is a percentage (clamped to 0..=100). Used to represent HSV-mode
    /// bulb state as a displayable colour.
    pub fn from_hsv(hue: u16, sat: u8) -> Self {
        let h = f32::from(hue % 360) / 60.0;
        let s = f32::from(sat.min(SAT_MAX)) / 100.0;
        let c = s; // value is 1.0
        let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
        let m = 1.0 - c;
        let (r, g, b) = match h as u8 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
        Self::new(to(r), to(g), to(b))
    }
}

impl From<[u8; 3]> for Rgb {
    fn from([r, g, b]: [u8; 3]) -> Self {
        Self { r, g, b }
    }
}

impl From<Rgb> for [u8; 3] {
    fn from(c: Rgb) -> Self {
        [c.r, c.g, c.b]
    }
}

impl FromStr for Rgb {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::from_hex(s)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

// ---------------------------------------------------------------------------
// Light state
// ---------------------------------------------------------------------------

/// Bulb power. `Unknown` means "no successful reading" (not yet connected or
/// unreachable); backends never return it from a successful `state()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    On,
    Off,
    #[default]
    Unknown,
}

impl Power {
    pub const fn is_on(self) -> bool {
        matches!(self, Power::On)
    }
}

/// Which colour property the bulb is currently showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    /// `color_mode = 1`.
    Rgb,
    /// `color_mode = 2` (white, colour temperature).
    #[default]
    Temperature,
    /// `color_mode = 3`.
    Hsv,
}

impl ColorMode {
    /// From the bulb's numeric `color_mode` property (1, 2, 3).
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Rgb),
            2 => Some(Self::Temperature),
            3 => Some(Self::Hsv),
            _ => None,
        }
    }

    /// The bulb's numeric `color_mode` value.
    pub const fn code(self) -> u8 {
        match self {
            Self::Rgb => 1,
            Self::Temperature => 2,
            Self::Hsv => 3,
        }
    }
}

/// A snapshot of the bulb.
///
/// Field invariants (backends must uphold them): `brightness` in `1..=100`,
/// `ct` in `1700..=6500`. In [`ColorMode::Hsv`], `rgb` holds the HSV colour
/// converted with [`Rgb::from_hsv`] so `rgb` is always displayable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightState {
    pub power: Power,
    /// Percent, `1..=100`.
    pub brightness: u8,
    /// Kelvin, `1700..=6500`.
    pub ct: u16,
    pub rgb: Rgb,
    pub color_mode: ColorMode,
    /// A colour flow is running on the bulb.
    pub flowing: bool,
    /// The bulb's user-assigned name, if it reported a non-empty one.
    pub name: Option<String>,
}

impl LightState {
    /// The placeholder shown before the first successful read: power
    /// `Unknown`, 50 %, 4000 K, white, temperature mode, no flow, no name.
    pub fn unknown() -> Self {
        Self {
            power: Power::Unknown,
            brightness: 50,
            ct: 4000,
            rgb: Rgb::WHITE,
            color_mode: ColorMode::Temperature,
            flowing: false,
            name: None,
        }
    }

    pub const fn is_on(&self) -> bool {
        self.power.is_on()
    }

    /// False for the `unknown()` placeholder (power `Unknown`).
    pub const fn is_known(&self) -> bool {
        !matches!(self.power, Power::Unknown)
    }
}

impl Default for LightState {
    fn default() -> Self {
        Self::unknown()
    }
}

/// A bulb found on the LAN.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BulbInfo {
    pub ip: Ipv4Addr,
    /// User-assigned name, or [`DEFAULT_BULB_NAME`] when unknown.
    pub name: String,
    /// Model string from SSDP (e.g. `"color"`), or empty when unknown.
    pub model: String,
}

impl BulbInfo {
    /// Info for a bulb known only by address (found via saved IP or scan).
    pub fn unnamed(ip: Ipv4Addr) -> Self {
        Self {
            ip,
            name: DEFAULT_BULB_NAME.to_owned(),
            model: String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------

/// The colour part of a [`Scene`]. Serialises flattened into the scene as
/// either `"ct": 2700` or `"rgb": [r, g, b]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SceneColor {
    /// White at this colour temperature (kelvin).
    Ct(u16),
    Rgb(Rgb),
}

/// A named brightness + colour preset (built-in mood or user scene).
///
/// Serde shape matches the legacy `studio.json` entries exactly:
/// `{"name": "Rose", "bright": 34, "rgb": [255, 0, 128]}` or
/// `{"name": "Relax", "bright": 40, "ct": 2700}`. Deserialisation does not
/// range-check; callers loading untrusted files must validate.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    /// Percent, `1..=100`.
    #[serde(rename = "bright")]
    pub brightness: u8,
    #[serde(flatten)]
    pub kind: SceneColor,
}

impl Scene {
    /// A white scene; clamps `kelvin` and `brightness`, trims/truncates `name`.
    pub fn ct(name: &str, kelvin: u16, brightness: u8) -> Self {
        Self {
            name: clean_scene_name(name),
            brightness: clamp_brightness(brightness),
            kind: SceneColor::Ct(clamp_ct(kelvin)),
        }
    }

    /// A colour scene; clamps `brightness`, trims/truncates `name`.
    pub fn rgb(name: &str, rgb: Rgb, brightness: u8) -> Self {
        Self {
            name: clean_scene_name(name),
            brightness: clamp_brightness(brightness),
            kind: SceneColor::Rgb(rgb),
        }
    }

    /// Capture `state` as a scene: RGB/HSV modes keep `state.rgb`,
    /// temperature mode keeps `state.ct`.
    pub fn from_state(name: &str, state: &LightState) -> Self {
        match state.color_mode {
            ColorMode::Rgb | ColorMode::Hsv => Self::rgb(name, state.rgb, state.brightness),
            ColorMode::Temperature => Self::ct(name, state.ct, state.brightness),
        }
    }
}

/// Trim whitespace and truncate to [`SCENE_NAME_MAX`] characters.
pub fn clean_scene_name(name: &str) -> String {
    name.trim().chars().take(SCENE_NAME_MAX).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_hex_round_trip() {
        let c = Rgb::from_hex(" #ff9966 ").unwrap();
        assert_eq!(c, Rgb::new(0xFF, 0x99, 0x66));
        assert_eq!(c.to_hex(), "#FF9966");
        assert_eq!("00aaFF".parse::<Rgb>().unwrap(), Rgb::new(0, 0xAA, 0xFF));
        for bad in ["", "#12345", "#1234567", "#GG0000", "+12345"] {
            assert!(Rgb::from_hex(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rgb_u32_round_trip() {
        assert_eq!(Rgb::from_u32(16711808), Rgb::new(255, 0, 128));
        assert_eq!(Rgb::new(255, 0, 128).to_u32(), 16711808);
        assert_eq!(Rgb::from_u32(0), Rgb::BLACK);
        assert_eq!(Rgb::from_u32(0xFF_FFFFFF), Rgb::WHITE);
    }

    #[test]
    fn hsv_primaries() {
        assert_eq!(Rgb::from_hsv(0, 100), Rgb::new(255, 0, 0));
        assert_eq!(Rgb::from_hsv(120, 100), Rgb::new(0, 255, 0));
        assert_eq!(Rgb::from_hsv(240, 100), Rgb::new(0, 0, 255));
        assert_eq!(Rgb::from_hsv(77, 0), Rgb::WHITE);
    }

    #[test]
    fn clamps() {
        assert_eq!(clamp_brightness(0), 1);
        assert_eq!(clamp_brightness(250), 100);
        assert_eq!(clamp_ct(1000), CT_MIN);
        assert_eq!(clamp_ct(9000), CT_MAX);
        assert_eq!(clamp_ct(4000), 4000);
    }

    #[test]
    fn scene_serde_matches_legacy_shape() {
        let rose = Scene::rgb(" Rose ", Rgb::new(255, 0, 128), 34);
        let json = serde_json::to_value(&rose).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"name": "Rose", "bright": 34, "rgb": [255, 0, 128]})
        );
        let relax: Scene =
            serde_json::from_str(r#"{"name":"Relax","ct":2700,"bright":40}"#).unwrap();
        assert_eq!(relax, Scene::ct("Relax", 2700, 40));
    }

    #[test]
    fn scene_from_state() {
        let mut s = LightState::unknown();
        s.brightness = 34;
        s.color_mode = ColorMode::Rgb;
        s.rgb = Rgb::new(1, 2, 3);
        assert_eq!(
            Scene::from_state("x", &s).kind,
            SceneColor::Rgb(Rgb::new(1, 2, 3))
        );
        s.color_mode = ColorMode::Temperature;
        s.ct = 2700;
        assert_eq!(Scene::from_state("x", &s).kind, SceneColor::Ct(2700));
        assert_eq!(
            Scene::ct(&"n".repeat(60), 2700, 40).name.len(),
            SCENE_NAME_MAX
        );
    }
}
