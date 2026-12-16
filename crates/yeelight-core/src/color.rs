//! Colour maths for display: colour temperature to sRGB, and the colour a
//! given [`LightState`] should be drawn with (tray icon, previews).
//!
//! Owner: `feat/domain`.

use crate::types::{LightState, Rgb};

/// Colour used to draw a light that is off or unknown.
pub const OFF_COLOR: Rgb = Rgb::new(58, 58, 62);

/// Lowest brightness factor applied by [`dim`], so a 1 % light stays visible.
pub const MIN_DIM_FACTOR: f32 = 0.06;

/// Approximate a black-body colour temperature as sRGB (Tanner Helland's
/// fit, as in the legacy app). Input is clamped to `1000..=40000` K.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn kelvin_to_rgb(kelvin: u16) -> Rgb {
    todo!("feat/domain")
}

/// The hue of the light, ignoring brightness: [`OFF_COLOR`] unless on;
/// `state.rgb` in RGB/HSV mode; `kelvin_to_rgb(state.ct)` in temperature mode.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn state_color(state: &LightState) -> Rgb {
    todo!("feat/domain")
}

/// [`state_color`] dimmed by `state.brightness` when the light is on.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn effective_color(state: &LightState) -> Rgb {
    todo!("feat/domain")
}

/// Scale each channel by `pct / 100`, never below [`MIN_DIM_FACTOR`].
#[allow(unused_variables)] // stub: remove with the implementation
pub fn dim(rgb: Rgb, pct: u8) -> Rgb {
    todo!("feat/domain")
}
