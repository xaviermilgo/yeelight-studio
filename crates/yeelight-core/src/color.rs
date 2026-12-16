//! Colour maths for display: colour temperature to sRGB, and the colour a
//! given [`LightState`] should be drawn with (tray icon, previews).
//!
//! Owner: `feat/domain`.

use crate::types::{ColorMode, LightState, Rgb};

/// Colour used to draw a light that is off or unknown.
pub const OFF_COLOR: Rgb = Rgb::new(58, 58, 62);

/// Lowest brightness factor applied by [`dim`], so a 1 % light stays visible.
pub const MIN_DIM_FACTOR: f32 = 0.06;

/// Approximate a black-body colour temperature as sRGB (Tanner Helland's
/// fit, as in the legacy app). Input is clamped to `1000..=40000` K.
pub fn kelvin_to_rgb(kelvin: u16) -> Rgb {
    // Same constants, branch boundaries and truncation as the legacy
    // `kelvin_to_rgb`, computed in f64 so the results match it exactly.
    let k = f64::from(kelvin.clamp(1000, 40000)) / 100.0;
    let r = if k <= 66.0 {
        255.0
    } else {
        329.698_727_446 * (k - 60.0).powf(-0.133_204_759_2)
    };
    let g = if k <= 66.0 {
        99.470_802_586_1 * k.ln() - 161.119_568_166_1
    } else {
        288.122_169_528_3 * k.powf(-0.075_514_849_2)
    };
    let b = if k >= 66.0 {
        255.0
    } else if k <= 19.0 {
        0.0
    } else {
        138.517_731_223_1 * (k - 10.0).ln() - 305.044_792_730_7
    };
    // Truncate like Python's `int()` after clamping.
    let channel = |v: f64| v.clamp(0.0, 255.0) as u8;
    Rgb::new(channel(r), channel(g), channel(b))
}

/// The hue of the light, ignoring brightness: [`OFF_COLOR`] unless on;
/// `state.rgb` in RGB/HSV mode; `kelvin_to_rgb(state.ct)` in temperature mode.
pub fn state_color(state: &LightState) -> Rgb {
    if !state.is_on() {
        return OFF_COLOR;
    }
    match state.color_mode {
        ColorMode::Rgb | ColorMode::Hsv => state.rgb,
        ColorMode::Temperature => kelvin_to_rgb(state.ct),
    }
}

/// [`state_color`] dimmed by `state.brightness` when the light is on.
pub fn effective_color(state: &LightState) -> Rgb {
    if state.is_on() {
        dim(state_color(state), state.brightness)
    } else {
        OFF_COLOR
    }
}

/// Scale each channel by `pct / 100`, never below [`MIN_DIM_FACTOR`].
pub fn dim(rgb: Rgb, pct: u8) -> Rgb {
    let factor = (f32::from(pct.min(100)) / 100.0).max(MIN_DIM_FACTOR);
    let scale = |c: u8| (f32::from(c) * factor).round().clamp(0.0, 255.0) as u8;
    Rgb::new(scale(rgb.r), scale(rgb.g), scale(rgb.b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Power;

    #[test]
    fn kelvin_matches_legacy_formula() {
        // Expected values computed with the legacy Python `kelvin_to_rgb`.
        let table: [(u16, [u8; 3]); 13] = [
            (0, [255, 67, 0]),
            (1000, [255, 67, 0]),
            (1700, [255, 120, 0]),
            (1900, [255, 131, 0]),
            (2000, [255, 136, 13]),
            (2700, [255, 166, 87]),
            (4000, [255, 205, 166]),
            (5000, [255, 228, 205]),
            (6500, [255, 254, 250]),
            (6600, [255, 255, 255]),
            (10000, [201, 203, 255]),
            (40000, [151, 183, 255]),
            (u16::MAX, [151, 183, 255]),
        ];
        for (kelvin, rgb) in table {
            assert_eq!(kelvin_to_rgb(kelvin), Rgb::from(rgb), "{kelvin} K");
        }
    }

    #[test]
    fn dim_scales_with_floor() {
        let table = [
            (Rgb::WHITE, 100, Rgb::WHITE),
            (Rgb::WHITE, 200, Rgb::WHITE),
            (Rgb::WHITE, 50, Rgb::new(128, 128, 128)),
            (Rgb::new(200, 100, 0), 50, Rgb::new(100, 50, 0)),
            (Rgb::WHITE, 1, Rgb::new(15, 15, 15)),
            (Rgb::WHITE, 0, Rgb::new(15, 15, 15)),
            (Rgb::BLACK, 70, Rgb::BLACK),
        ];
        for (rgb, pct, want) in table {
            assert_eq!(dim(rgb, pct), want, "{rgb} at {pct}%");
        }
    }

    #[test]
    fn state_and_effective_colour() {
        let mut s = LightState::unknown();
        assert_eq!(state_color(&s), OFF_COLOR);
        assert_eq!(effective_color(&s), OFF_COLOR);
        s.power = Power::Off;
        assert_eq!(effective_color(&s), OFF_COLOR);

        s.power = Power::On;
        s.brightness = 100;
        s.ct = 2700;
        s.color_mode = ColorMode::Temperature;
        assert_eq!(state_color(&s), Rgb::new(255, 166, 87));
        assert_eq!(effective_color(&s), Rgb::new(255, 166, 87));

        s.color_mode = ColorMode::Rgb;
        s.rgb = Rgb::new(200, 100, 0);
        s.brightness = 50;
        assert_eq!(state_color(&s), Rgb::new(200, 100, 0));
        assert_eq!(effective_color(&s), Rgb::new(100, 50, 0));

        s.color_mode = ColorMode::Hsv;
        assert_eq!(state_color(&s), Rgb::new(200, 100, 0));
    }
}
