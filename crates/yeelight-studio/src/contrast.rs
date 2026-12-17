//! Colour arithmetic for a window whose background can be any colour.
//!
//! The light field is the bulb's colour, so nothing about the background can
//! be assumed. Text and control strokes use one of two tones, [`Tone::Ink`]
//! or [`Tone::Paper`], chosen from the field's luminance. Some fields
//! (saturated colours at middling brightness) sit in a dead zone where
//! neither tone reaches 4.5:1, so [`fit_field`] moves the field out of that
//! zone instead of putting a box behind the text: it darkens or lightens the
//! colour along its own chromaticity until every point of the field works
//! with one tone.

use eframe::egui::Color32;
#[cfg(test)]
use yeelight_core::Rgb;

/// WCAG contrast the field and its text must reach. The floor is 4.5:1; the
/// extra margin absorbs 8-bit rounding of the field and the muted text tone.
pub const TARGET_CONTRAST: f32 = 4.75;

/// The field is darkest at its edges: this fraction of the peak luminance.
/// [`crate::field::falloff`] never returns less.
pub const FALLOFF_MIN: f32 = 0.56;

/// A colour in linear-light sRGB, components `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lin {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

impl Lin {
    pub const WHITE: Lin = Lin::new(1.0, 1.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }

    pub fn from_srgb8(r: u8, g: u8, b: u8) -> Self {
        let f = |v: u8| srgb_to_linear(f32::from(v) / 255.0);
        Self::new(f(r), f(g), f(b))
    }

    #[cfg(test)]
    pub fn from_rgb(c: Rgb) -> Self {
        Self::from_srgb8(c.r, c.g, c.b)
    }

    pub fn from_color32(c: Color32) -> Self {
        Self::from_srgb8(c.r(), c.g(), c.b())
    }

    /// Quantise to 8-bit sRGB.
    pub fn to_srgb8(self) -> [u8; 3] {
        let q = |v: f32| (linear_to_srgb(v) * 255.0).round().clamp(0.0, 255.0) as u8;
        [q(self.r), q(self.g), q(self.b)]
    }

    pub fn to_color32(self) -> Color32 {
        let [r, g, b] = self.to_srgb8();
        Color32::from_rgb(r, g, b)
    }

    /// WCAG relative luminance.
    pub fn luminance(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    pub fn max_channel(self) -> f32 {
        self.r.max(self.g).max(self.b)
    }

    pub fn scale(self, k: f32) -> Self {
        Self::new(self.r * k, self.g * k, self.b * k)
    }

    pub fn lerp(self, other: Lin, t: f32) -> Self {
        Self::new(
            self.r + (other.r - self.r) * t,
            self.g + (other.g - self.g) * t,
            self.b + (other.b - self.b) * t,
        )
    }

    pub fn clamp(self) -> Self {
        Self::new(
            self.r.clamp(0.0, 1.0),
            self.g.clamp(0.0, 1.0),
            self.b.clamp(0.0, 1.0),
        )
    }
}

/// WCAG contrast ratio between two relative luminances (order-free).
pub fn contrast(l1: f32, l2: f32) -> f32 {
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Contrast of two 8-bit colours.
#[cfg(test)]
pub fn contrast_color32(a: Color32, b: Color32) -> f32 {
    contrast(
        Lin::from_color32(a).luminance(),
        Lin::from_color32(b).luminance(),
    )
}

/// The two text tones. Ink is a deep indigo (the same family as the dusk
/// field), paper a warm white, so both feel like part of the light rather
/// than pure black and white laid over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ink,
    Paper,
}

pub const INK: Color32 = Color32::from_rgb(0x15, 0x19, 0x2B);
pub const PAPER: Color32 = Color32::from_rgb(0xFF, 0xFA, 0xF2);

impl Tone {
    pub fn color(self) -> Color32 {
        match self {
            Tone::Ink => INK,
            Tone::Paper => PAPER,
        }
    }

    pub fn opposite(self) -> Tone {
        match self {
            Tone::Ink => Tone::Paper,
            Tone::Paper => Tone::Ink,
        }
    }

    fn luminance(self) -> f32 {
        Lin::from_color32(self.color()).luminance()
    }
}

/// Brightest field luminance that paper text still reads on.
pub fn paper_max_luminance() -> f32 {
    (Tone::Paper.luminance() + 0.05) / TARGET_CONTRAST - 0.05
}

/// Darkest field luminance that ink text still reads on.
pub fn ink_min_luminance() -> f32 {
    TARGET_CONTRAST * (Tone::Ink.luminance() + 0.05) - 0.05
}

/// A field ready to paint: the colour at its brightest point (the falloff
/// only ever scales it down to [`FALLOFF_MIN`] of that) and the tone every
/// piece of text and every stroke uses on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FittedField {
    pub peak: Lin,
    pub tone: Tone,
}

impl FittedField {
    /// Luminance range the field covers, darkest first.
    pub fn luminance_range(&self) -> (f32, f32) {
        let l = self.peak.luminance();
        (l * FALLOFF_MIN, l)
    }

    /// The text colour for secondary text: the tone pulled toward the field
    /// as far as it can go while still reaching [`TARGET_CONTRAST`] against
    /// the least favourable point of the field.
    pub fn muted(&self) -> Color32 {
        let (lo, hi) = self.luminance_range();
        let tone = Lin::from_color32(self.tone.color());
        // The worst point for paper text is the brightest; for ink, the darkest.
        let worst = match self.tone {
            Tone::Paper => self.peak,
            Tone::Ink => self.peak.scale(FALLOFF_MIN),
        };
        let worst_l = match self.tone {
            Tone::Paper => hi,
            Tone::Ink => lo,
        };
        let mut best = tone;
        let mut t = 0.0;
        while t <= 0.40 {
            let candidate = tone.lerp(worst, t);
            let c = Lin::from_color32(candidate.to_color32());
            if contrast(c.luminance(), worst_l) < TARGET_CONTRAST {
                break;
            }
            best = c;
            t += 0.02;
        }
        best.to_color32()
    }
}

/// Move `peak` out of the luminance dead zone, keeping its chromaticity
/// where possible, and pick the tone that works across the whole field.
///
/// * Fields whose brightest point already suits paper keep paper.
/// * Fields whose darkest point already suits ink keep ink.
/// * Anything between is darkened (scaled down) until paper fits, or
///   lightened (scaled up, then mixed toward white only if a channel would
///   clip) until ink fits, whichever is the smaller change in luminance.
pub fn fit_field(peak: Lin) -> FittedField {
    let peak = peak.clamp();
    let l = peak.luminance();
    let paper_max = paper_max_luminance();
    let ink_min = ink_min_luminance() / FALLOFF_MIN;

    if l <= paper_max {
        return FittedField {
            peak,
            tone: Tone::Paper,
        };
    }
    if l >= ink_min {
        return FittedField {
            peak,
            tone: Tone::Ink,
        };
    }

    // Both candidates are measured as a ratio of luminance (perceived change
    // is roughly logarithmic).
    let darken_cost = (l / paper_max).ln();
    let lighten_cost = (ink_min / l).ln();

    let dark = FittedField {
        peak: peak.scale(paper_max / l * 0.995),
        tone: Tone::Paper,
    };
    if darken_cost <= lighten_cost {
        return dark;
    }

    // Lighten: scale up as far as the brightest channel allows, then mix
    // toward white for the rest.
    let goal = ink_min * 1.005;
    let k = goal / l;
    let light = if peak.max_channel() * k <= 1.0 {
        peak.scale(k)
    } else {
        let full = peak.scale(1.0 / peak.max_channel().max(1e-6));
        let lf = full.luminance();
        // Luminance is linear in the mix, so solve for t directly.
        let t = ((goal - lf) / (1.0 - lf)).clamp(0.0, 1.0);
        full.lerp(Lin::WHITE, t)
    };
    // Washing a strong colour out toward white loses what makes it that
    // colour; past a point darkening is the more faithful choice.
    let washed = 1.0 - light.r.min(light.g).min(light.b) / light.max_channel().max(1e-6);
    let original_sat = 1.0 - peak.r.min(peak.g).min(peak.b) / peak.max_channel().max(1e-6);
    if original_sat - washed > 0.35 {
        return dark;
    }
    FittedField {
        peak: light,
        tone: Tone::Ink,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every point of a fitted field, quantised to 8 bits as it is painted,
    /// against the full tone and the muted tone.
    fn assert_readable(input: Lin) {
        let fitted = fit_field(input);
        let tone = fitted.tone.color();
        let muted = fitted.muted();
        for step in 0..=20 {
            let f = FALLOFF_MIN + (1.0 - FALLOFF_MIN) * step as f32 / 20.0;
            let field = fitted.peak.scale(f).to_color32();
            let c = contrast_color32(tone, field);
            assert!(
                c >= 4.5,
                "{input:?} -> {fitted:?}: tone contrast {c:.2} at falloff {f:.2}"
            );
            let m = contrast_color32(muted, field);
            assert!(
                m >= 4.5,
                "{input:?} -> {fitted:?}: muted contrast {m:.2} at falloff {f:.2}"
            );
        }
    }

    #[test]
    fn tones_contrast_with_each_other() {
        assert!(contrast_color32(INK, PAPER) > 15.0);
    }

    #[test]
    fn dead_zone_exists_and_is_handled() {
        // Sanity check on the premise: some colour reaches neither tone.
        let red = Lin::from_srgb8(255, 0, 0);
        let l = red.luminance();
        assert!(contrast(l, Tone::Paper.luminance()) < 4.5);
        assert!(contrast(l, Tone::Ink.luminance()) < 4.5);
        assert_readable(red);
    }

    #[test]
    fn named_hard_cases() {
        for (r, g, b) in [
            (255, 0, 0),        // pure red
            (180, 0, 0),        // red at mid brightness
            (0, 255, 0),        // pure green
            (0, 150, 0),        // green at mid brightness
            (0, 110, 0),        // green, darker
            (0, 128, 255),      // azure
            (255, 0, 255),      // magenta
            (128, 128, 128),    // mid grey
            (0x23, 0x2B, 0x45), // dusk
            (255, 255, 255),
            (0, 0, 0),
        ] {
            assert_readable(Lin::from_srgb8(r, g, b));
        }
    }

    #[test]
    fn sweep_of_hues_and_levels() {
        for hue in (0..360).step_by(5) {
            for sat in [0u8, 25, 50, 75, 100] {
                let c = Lin::from_rgb(Rgb::from_hsv(hue, sat));
                for level in 1..=40 {
                    assert_readable(c.scale(level as f32 / 40.0));
                }
            }
        }
    }

    #[test]
    fn sweep_of_8bit_cube() {
        for r in (0..=255).step_by(17) {
            for g in (0..=255).step_by(17) {
                for b in (0..=255).step_by(17) {
                    assert_readable(Lin::from_srgb8(r as u8, g as u8, b as u8));
                }
            }
        }
    }

    #[test]
    fn mid_greens_move_to_the_nearer_side_and_stay_green() {
        // Green as the bulb shows it at 50 %: nearer the light side.
        let fitted = fit_field(Lin::from_srgb8(0, 179, 0));
        assert_eq!(fitted.tone, Tone::Ink);
        let [r, g, b] = fitted.peak.to_srgb8();
        assert!(g > 179 && r == 0 && b == 0, "{r} {g} {b}");
        // A deeper green is nearer the dark side.
        let fitted = fit_field(Lin::from_srgb8(0, 150, 0));
        assert_eq!(fitted.tone, Tone::Paper);
        let [r, g, b] = fitted.peak.to_srgb8();
        assert!(g > 100 && r == 0 && b == 0, "{r} {g} {b}");
    }

    #[test]
    fn red_is_darkened_and_stays_red() {
        let fitted = fit_field(Lin::from_srgb8(255, 0, 0));
        assert_eq!(fitted.tone, Tone::Paper);
        let [r, g, b] = fitted.peak.to_srgb8();
        assert!(r > 180 && g == 0 && b == 0, "{r} {g} {b}");
    }

    #[test]
    fn fields_outside_the_dead_zone_are_untouched() {
        for c in [Lin::from_srgb8(255, 240, 220), Lin::from_srgb8(60, 30, 10)] {
            assert_eq!(fit_field(c).peak, c);
        }
    }
}
