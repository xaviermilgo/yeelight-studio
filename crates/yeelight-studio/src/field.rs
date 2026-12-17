//! The light field: the whole window painted as the bulb's light falling
//! on a wall, brightest a little above the centre and falling off toward
//! the edges, with a slight unevenness so it never reads as a flat fill.
//!
//! This is also the app's only motion: the field eases to a new colour over
//! [`EASE`], and blooms outward from the light point once when the light
//! turns on.

use std::time::{Duration, Instant};

use eframe::egui::{self, Mesh, Pos2, Rect};
use yeelight_core::{Flow, FlowStep, LightState, Rgb};

use crate::contrast::{fit_field, FittedField, Lin, FALLOFF_MIN};
use crate::theme::DUSK;

/// How long the field takes to settle on a new colour.
pub const EASE: Duration = Duration::from_millis(400);
/// How long the bloom takes to reach the corners.
pub const BLOOM: Duration = Duration::from_millis(650);

/// Where the light falls brightest, as a fraction of the window.
pub const LIGHT_POINT: (f32, f32) = (0.5, 0.36);

/// Brightness of the field at `(u, v)` (fractions of the window), as a
/// factor of the peak in `FALLOFF_MIN..=1.0`.
pub fn falloff(u: f32, v: f32) -> f32 {
    let dx = (u - LIGHT_POINT.0) / 0.78;
    let dy = (v - LIGHT_POINT.1) / 0.92;
    let glow = (-(dx * dx + dy * dy) * 2.6).exp();
    // A low, irregular ripple so the light reads as falling on a surface.
    let ripple = 0.045 * (u * 4.3 + 0.6).sin() * (v * 3.1 + 2.2).sin()
        + 0.025 * ((u * 1.7 - v * 2.3) * 3.0 + 1.0).sin();
    let f = FALLOFF_MIN + (1.0 - FALLOFF_MIN) * glow + ripple * glow * (1.0 - glow) * 2.0;
    f.clamp(FALLOFF_MIN, 1.0)
}

/// sRGB value the field's peak reaches at `pct` brightness: never fully
/// dark (a 1 % light still colours the room), close to full at 100 %.
pub fn brightness_level(pct: u8) -> f32 {
    let b = f32::from(pct.clamp(1, 100)) / 100.0;
    0.46 + 0.54 * b.powf(0.8)
}

/// The field's peak for a colour shown at `pct` brightness.
pub fn peak_for(rgb: Rgb, pct: u8) -> Lin {
    let max = f32::from(rgb.r.max(rgb.g).max(rgb.b)).max(1.0);
    let level = brightness_level(pct);
    // A dim light looks deeper in colour, not greyer: strengthen the
    // chroma as brightness falls (2700 K at 10 % reads amber, not brown).
    let b = f32::from(pct.clamp(1, 100)) / 100.0;
    let depth = 1.0 + 0.8 * (1.0 - b);
    let ch = |c: u8| crate::contrast::srgb_to_linear((f32::from(c) / max).powf(depth) * level);
    Lin::new(ch(rgb.r), ch(rgb.g), ch(rgb.b))
}

/// The dusk field, used whenever the light is off or not connected.
pub fn dusk_peak() -> Lin {
    // DUSK is the colour at a typical point; the peak is slightly brighter.
    Lin::from_color32(DUSK).scale(1.18)
}

/// The field's peak for a light state.
pub fn peak_for_state(state: &LightState) -> Lin {
    if !state.is_on() {
        return dusk_peak();
    }
    peak_for(yeelight_core::state_color(state), state.brightness)
}

/// The colour a running flow shows `elapsed` after it started, following
/// its steps (each step eases from the previous colour), looping.
pub fn flow_peak(flow: &Flow, elapsed: Duration) -> Option<Lin> {
    let steps: Vec<(Lin, u32)> = flow
        .steps
        .iter()
        .filter_map(|s| match *s {
            FlowStep::Rgb {
                rgb,
                brightness,
                duration_ms,
            } => Some((peak_for(rgb, brightness), duration_ms.max(50))),
            FlowStep::Ct {
                kelvin,
                brightness,
                duration_ms,
            } => Some((
                peak_for(yeelight_core::kelvin_to_rgb(kelvin), brightness),
                duration_ms.max(50),
            )),
            FlowStep::Sleep { .. } => None,
        })
        .collect();
    if steps.is_empty() {
        return None;
    }
    let total: u64 = steps.iter().map(|s| u64::from(s.1)).sum();
    let mut t = (elapsed.as_millis() as u64) % total.max(1);
    for (i, &(colour, ms)) in steps.iter().enumerate() {
        if t < u64::from(ms) {
            let prev = steps[(i + steps.len() - 1) % steps.len()].0;
            let x = t as f32 / ms as f32;
            return Some(prev.lerp(colour, smooth(x)));
        }
        t -= u64::from(ms);
    }
    Some(steps[0].0)
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn ease_out(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

/// One frame of the field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldFrame {
    pub field: FittedField,
    /// While blooming: the field being covered, and how far the bloom has
    /// spread (`0..1`).
    pub bloom: Option<(FittedField, f32)>,
}

/// Eases the field between colours and runs the bloom.
#[derive(Debug, Clone)]
pub struct FieldAnimator {
    from: Lin,
    to: Lin,
    /// When the current ease began; `None` once settled.
    start: Option<Instant>,
    bloom: Option<(Lin, Instant)>,
    reduced_motion: bool,
}

impl FieldAnimator {
    pub fn new(initial: Lin, reduced_motion: bool) -> Self {
        Self {
            from: initial,
            to: initial,
            start: None,
            bloom: None,
            reduced_motion,
        }
    }

    fn colour_at(&self, now: Instant) -> Lin {
        match self.start {
            Some(start) => {
                let x = now.saturating_duration_since(start).as_secs_f32() / EASE.as_secs_f32();
                self.from.lerp(self.to, ease_out(x))
            }
            None => self.to,
        }
    }

    /// Head toward `target`. `turned_on` starts a bloom from the current
    /// field instead of a plain ease.
    pub fn set_target(&mut self, target: Lin, turned_on: bool, now: Instant) {
        if self.reduced_motion {
            self.jump(target);
            return;
        }
        if turned_on {
            self.bloom = Some((self.colour_at(now), now));
            self.from = target;
            self.to = target;
            self.start = None;
            return;
        }
        if target == self.to {
            return;
        }
        self.from = self.colour_at(now);
        self.to = target;
        self.start = Some(now);
    }

    /// Show `target` immediately (flows, which animate themselves, and
    /// reduced motion).
    pub fn jump(&mut self, target: Lin) {
        self.from = target;
        self.to = target;
        self.start = None;
        self.bloom = None;
    }

    pub fn frame(&mut self, now: Instant) -> (FieldFrame, bool) {
        let colour = self.colour_at(now);
        let easing = match self.start {
            Some(start) if now.saturating_duration_since(start) < EASE => true,
            Some(_) => {
                self.start = None;
                false
            }
            None => false,
        };
        let bloom = match self.bloom {
            Some((from, t0)) => {
                let x = now.saturating_duration_since(t0).as_secs_f32() / BLOOM.as_secs_f32();
                if x >= 1.0 {
                    self.bloom = None;
                    None
                } else {
                    Some((fit_field(from), ease_out(x)))
                }
            }
            None => None,
        };
        let animating = easing || bloom.is_some();
        (
            FieldFrame {
                field: fit_field(colour),
                bloom,
            },
            animating,
        )
    }
}

/// Paint the field over `rect`.
pub fn paint(painter: &egui::Painter, rect: Rect, frame: &FieldFrame) {
    let cols = ((rect.width() / 22.0) as usize).clamp(12, 72);
    let rows = ((rect.height() / 22.0) as usize).clamp(16, 72);
    let light = Pos2::new(
        rect.left() + rect.width() * LIGHT_POINT.0,
        rect.top() + rect.height() * LIGHT_POINT.1,
    );
    let reach = rect.width().hypot(rect.height());
    let mut mesh = Mesh::default();
    mesh.reserve_vertices((cols + 1) * (rows + 1));
    mesh.reserve_triangles(cols * rows * 2);
    for j in 0..=rows {
        for i in 0..=cols {
            let u = i as f32 / cols as f32;
            let v = j as f32 / rows as f32;
            let pos = Pos2::new(
                rect.left() + u * rect.width(),
                rect.top() + v * rect.height(),
            );
            let f = falloff(u, v);
            let mut colour = frame.field.peak.scale(f);
            if let Some((under, progress)) = frame.bloom {
                let soft = reach * 0.22;
                let radius = progress * (reach + soft);
                let d = pos.distance(light);
                let inside = 1.0 - smooth((d - (radius - soft)) / soft);
                colour = under.peak.scale(f).lerp(colour, inside);
            }
            mesh.colored_vertex(pos, colour.to_color32());
        }
    }
    let stride = (cols + 1) as u32;
    for j in 0..rows as u32 {
        for i in 0..cols as u32 {
            let a = j * stride + i;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            mesh.add_triangle(a, b, d);
            mesh.add_triangle(a, d, c);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falloff_stays_in_range_and_peaks_near_the_light_point() {
        let mut max = (0.0, 0.0, 0.0);
        for j in 0..=100 {
            for i in 0..=100 {
                let (u, v) = (i as f32 / 100.0, j as f32 / 100.0);
                let f = falloff(u, v);
                assert!((FALLOFF_MIN..=1.0).contains(&f), "{u} {v} {f}");
                if f > max.0 {
                    max = (f, u, v);
                }
            }
        }
        assert!((max.1 - LIGHT_POINT.0).abs() < 0.15 && (max.2 - LIGHT_POINT.1).abs() < 0.15);
        assert!(falloff(0.0, 1.0) < 0.7);
    }

    #[test]
    fn dimmer_light_gives_a_darker_field() {
        let warm = Rgb::new(255, 167, 87);
        let dim = peak_for(warm, 10).luminance();
        let bright = peak_for(warm, 100).luminance();
        assert!(dim < bright * 0.3, "{dim} {bright}");
    }

    #[test]
    fn reduced_motion_is_instant() {
        let mut a = FieldAnimator::new(dusk_peak(), true);
        let target = Lin::new(0.5, 0.4, 0.3);
        a.set_target(target, true, Instant::now());
        let (frame, animating) = a.frame(Instant::now());
        assert!(!animating);
        assert!(frame.bloom.is_none());
        assert_eq!(frame.field, fit_field(target));
    }

    #[test]
    fn ease_settles_after_its_duration() {
        let t0 = Instant::now();
        let mut a = FieldAnimator::new(dusk_peak(), false);
        let target = Lin::new(0.6, 0.5, 0.4);
        a.set_target(target, false, t0);
        let (_, animating) = a.frame(t0 + EASE / 2);
        assert!(animating);
        let (frame, animating) = a.frame(t0 + EASE + Duration::from_millis(1));
        assert!(!animating);
        assert_eq!(frame.field, fit_field(target));
    }

    #[test]
    fn flow_colours_loop() {
        let red = Rgb::new(255, 0, 0);
        let blue = Rgb::new(0, 0, 255);
        let flow = Flow {
            repeat: 0,
            end: Default::default(),
            steps: vec![
                FlowStep::Rgb {
                    rgb: red,
                    brightness: 100,
                    duration_ms: 1000,
                },
                FlowStep::Rgb {
                    rgb: blue,
                    brightness: 100,
                    duration_ms: 1000,
                },
            ],
        };
        let at = |ms| flow_peak(&flow, Duration::from_millis(ms)).unwrap();
        // Each step starts from the previous colour and eases to its own.
        assert_eq!(at(1000), peak_for(red, 100));
        assert_eq!(at(1999), at(1999 + 2000));
        assert_eq!(at(2000), at(0));
    }
}
