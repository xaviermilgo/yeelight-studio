//! Yeelight control without a GUI: LAN protocol client, discovery,
//! provisioning, and the lighting domain (moods, circadian curve, flows,
//! preferences).
//!
//! Everything is blocking (`std::net` + threads); run slow calls off the UI
//! thread. Frontends program against [`LightBackend`]; [`LanBulb`] is the
//! real bulb and [`MockBulb`] an in-memory stand-in.
//!
//! Module ownership (who implements the `todo!()`s):
//!
//! | module | owner |
//! |---|---|
//! | [`types`], [`backend`] | complete |
//! | [`lan`], [`discovery`], [`config`] | `feat/lan-client` |
//! | [`color`], [`moods`], [`circadian`], [`flow`], [`prefs`] | `feat/domain` |
//! | [`provision`] | `feat/provisioning` |

pub mod backend;
pub mod circadian;
pub mod color;
pub mod config;
pub mod discovery;
#[cfg(any(test, feature = "fake-bulb"))]
pub mod fake;
pub mod flow;
pub mod lan;
pub mod moods;
pub mod prefs;
pub mod provision;
pub mod types;

/// Re-exported so callers can build [`chrono::NaiveTime`] for
/// [`circadian_target`] without their own dependency.
pub use chrono;

pub use backend::{LightBackend, MockBulb, MockCall};
pub use circadian::{circadian_curve, circadian_now, circadian_target, CircadianSample};
pub use color::{effective_color, kelvin_to_rgb, state_color};
pub use config::Config;
pub use discovery::{discover, probe};
pub use flow::{party_flow, Flow, FlowEnd, FlowStep};
pub use lan::LanBulb;
pub use moods::{mood, moods, MOOD_NAMES};
pub use prefs::Preferences;
pub use provision::{DetectedState, ProvisionOutcome, WifiCreds};
pub use types::{
    clamp_brightness, clamp_ct, BulbInfo, ColorMode, Error, LightState, Power, Result, Rgb, Scene,
    SceneColor, BRIGHTNESS_MAX, BRIGHTNESS_MIN, BRIGHTNESS_RANGE, CT_MAX, CT_MIN, CT_RANGE,
    DEFAULT_BULB_NAME, HUE_MAX, SAT_MAX, SCENE_NAME_MAX,
};
