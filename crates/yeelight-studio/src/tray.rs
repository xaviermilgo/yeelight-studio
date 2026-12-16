//! System tray icon and menu (StatusNotifierItem over D-Bus, via `ksni`).
//!
//! Owner: `feat/tray`. The types and signatures in this file are the UI↔tray
//! contract and are fixed; `feat/ui` codes against them without waiting for
//! the implementation.
//!
//! Threading: `spawn` starts the tray on its own thread
//! (`ksni::blocking::TrayMethods::spawn`). Menu clicks become [`TrayEvent`]s
//! sent on an `mpsc` channel, and each send is followed by a call to
//! `repaint` so the egui app wakes up and drains [`TrayHandle::events`].
//! The tray never touches the bulb itself: power, brightness and scenes go
//! through the app, which owns the backend.
//!
//! Expected menu (from the legacy app): Open studio · Toggle power ·
//! Brightness ▸ 10/25/50/75/100 % · Scenes ▸ the built-in moods
//! (`yeelight_core::MOOD_NAMES`) · Quit. Activating the icon sends
//! `ShowWindow`; middle-click / secondary activate sends `TogglePower`. The
//! icon is a disc in `yeelight_core::state_color(state)`, rendered in-process
//! as ARGB32 pixmaps (no icon files on disk).

use std::sync::mpsc::Receiver;

use yeelight_core::{LightState, Rgb};

/// Something the user did in the tray, for the app to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // stub: constructed once feat/tray implements `spawn`
pub enum TrayEvent {
    /// Show and focus the main window. (While a tray is running, the app
    /// hides its window on close instead of exiting, so it can come back.)
    ShowWindow,
    /// Flip the bulb's power.
    TogglePower,
    /// Set brightness to this percentage (`1..=100`).
    Brightness(u8),
    /// Apply the scene with this name: a built-in mood
    /// (`yeelight_core::mood`) first, then the user's saved scenes.
    Scene(String),
    /// Quit the whole application.
    Quit,
}

/// The app's end of a running tray. Dropping it shuts the tray down
/// (`feat/tray` adds a `Drop` impl calling `ksni::blocking::Handle::shutdown`,
/// since dropping a ksni handle alone leaves the service running).
pub struct TrayHandle {
    events: Receiver<TrayEvent>,
    // feat/tray adds the `ksni::blocking::Handle<...>` (and anything else) here.
}

impl TrayHandle {
    /// Reflect `state` in the icon, tooltip and menu (e.g. "Light off",
    /// "On · 40 % · 2700 K", "Not connected" when `!state.is_known()`).
    /// Safe to call every frame: the implementation compares against the
    /// last state it showed and returns immediately when nothing visible
    /// changed. Otherwise it blocks briefly while the tray thread applies
    /// the change (`ksni::blocking::Handle::update`).
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn update(&self, state: &LightState) {
        todo!("feat/tray")
    }

    /// Events from the tray, in click order. Drain with `try_iter()` each
    /// frame; the channel is disconnected if the tray thread dies.
    pub fn events(&self) -> &Receiver<TrayEvent> {
        &self.events
    }
}

/// Start the tray. `repaint` is called (from the tray thread) after every
/// event is queued. Returns `None`, after logging why, when no
/// StatusNotifier host is available (no D-Bus session, or a desktop without
/// tray support); the app then runs window-only, and closing the window
/// quits.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn spawn(repaint: impl Fn() + Send + 'static) -> Option<TrayHandle> {
    log::info!("tray: not implemented yet (feat/tray); running window-only");
    None
}

// ---------------------------------------------------------------------------
// Icon rendering
// ---------------------------------------------------------------------------

/// Neutral grey for the off / not-connected ring: readable on both light
/// (about 4:1) and dark (about 5:1) top bars.
const RING_GREY: Rgb = Rgb::new(128, 128, 134);
/// Outline around the lit disc, so pale colours still read on light bars.
const OUTLINE: Rgb = Rgb::new(24, 24, 28);

/// Icon sizes rendered for the host to pick from, in pixels.
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

/// What the icon looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconLook {
    On(Rgb),
    Off,
    NotConnected,
}

fn render_icons(look: IconLook) -> Vec<ksni::Icon> {
    ICON_SIZES
        .iter()
        .map(|&size| render_icon(look, size))
        .collect()
}

/// Render one `size`×`size` icon as ARGB32 (network byte order, straight
/// alpha), as the StatusNotifierItem `IconPixmap` property expects.
fn render_icon(look: IconLook, size: u32) -> ksni::Icon {
    let s = size as f32;
    let c = s / 2.0;
    let radius = s * 0.44;
    let stroke = (s * 0.09).max(1.25);

    let mut canvas = Canvas::new(size);
    match look {
        IconLook::On(color) => {
            canvas.fill(|x, y| dist(x, y, c, c) <= radius, OUTLINE, 0.8);
            canvas.fill(|x, y| dist(x, y, c, c) <= radius - stroke, color, 1.0);
            // A soft highlight, so it reads as a lamp rather than a dot.
            let (hx, hy, hr) = (c - radius * 0.3, c - radius * 0.3, radius * 0.28);
            canvas.fill(|x, y| dist(x, y, hx, hy) <= hr, Rgb::WHITE, 0.35);
        }
        IconLook::Off => {
            canvas.fill(|x, y| dist(x, y, c, c) <= radius, RING_GREY, 0.22);
            let inner = radius - stroke * 1.3;
            canvas.fill(
                |x, y| (inner..=radius).contains(&dist(x, y, c, c)),
                RING_GREY,
                1.0,
            );
        }
        IconLook::NotConnected => {
            let inner = radius - stroke;
            canvas.fill(
                |x, y| (inner..=radius).contains(&dist(x, y, c, c)),
                RING_GREY,
                0.9,
            );
            let reach = radius * 0.72;
            let (a, b) = ((c - reach, c - reach), (c + reach, c + reach));
            canvas.fill(
                |x, y| dist_to_segment((x, y), a, b) <= stroke * 0.65,
                RING_GREY,
                0.9,
            );
        }
    }
    canvas.into_icon()
}

fn dist(x: f32, y: f32, cx: f32, cy: f32) -> f32 {
    (x - cx).hypot(y - cy)
}

fn dist_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    dist(p.0, p.1, a.0 + t * dx, a.1 + t * dy)
}

/// A tiny premultiplied-RGBA canvas with 4×4 supersampled shape fills.
struct Canvas {
    size: u32,
    /// Premultiplied `[r, g, b, a]` in `0.0..=1.0`, row-major.
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    const SAMPLES: u32 = 4;

    fn new(size: u32) -> Self {
        Self {
            size,
            pixels: vec![[0.0; 4]; (size * size) as usize],
        }
    }

    /// Composite `color` at `alpha` over every pixel, weighted by how much
    /// of the pixel lies `inside` the shape (coordinates in pixels).
    fn fill(&mut self, inside: impl Fn(f32, f32) -> bool, color: Rgb, alpha: f32) {
        let n = Self::SAMPLES;
        let rgb = [color.r, color.g, color.b].map(|v| f32::from(v) / 255.0);
        for y in 0..self.size {
            for x in 0..self.size {
                let mut hits = 0;
                for sy in 0..n {
                    for sx in 0..n {
                        let px = x as f32 + (sx as f32 + 0.5) / n as f32;
                        let py = y as f32 + (sy as f32 + 0.5) / n as f32;
                        hits += u32::from(inside(px, py));
                    }
                }
                if hits == 0 {
                    continue;
                }
                let a = alpha * hits as f32 / (n * n) as f32;
                let dst = &mut self.pixels[(y * self.size + x) as usize];
                for i in 0..3 {
                    dst[i] = rgb[i] * a + dst[i] * (1.0 - a);
                }
                dst[3] = a + dst[3] * (1.0 - a);
            }
        }
    }

    fn into_icon(self) -> ksni::Icon {
        let to_byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        let data = self
            .pixels
            .iter()
            .flat_map(|&[r, g, b, a]| {
                if a <= 0.0 {
                    [0; 4]
                } else {
                    [to_byte(a), to_byte(r / a), to_byte(g / a), to_byte(b / a)]
                }
            })
            .collect();
        ksni::Icon {
            width: self.size as i32,
            height: self.size as i32,
            data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `[a, r, g, b]` of the pixel at `(x, y)`.
    fn pixel(icon: &ksni::Icon, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * icon.width + x) * 4) as usize;
        icon.data[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn icons_have_every_size_and_argb_layout() {
        for look in [
            IconLook::On(Rgb::new(255, 160, 60)),
            IconLook::Off,
            IconLook::NotConnected,
        ] {
            let icons = render_icons(look);
            assert_eq!(icons.len(), ICON_SIZES.len());
            for (icon, &size) in icons.iter().zip(&ICON_SIZES) {
                assert_eq!((icon.width, icon.height), (size as i32, size as i32));
                assert_eq!(icon.data.len(), (size * size * 4) as usize);
                // Corners are fully transparent.
                assert_eq!(pixel(icon, 0, 0), [0; 4]);
                let last = size as i32 - 1;
                assert_eq!(pixel(icon, last, last), [0; 4]);
            }
        }
    }

    #[test]
    fn lit_icon_is_filled_with_the_light_colour() {
        let color = Rgb::new(255, 0, 128);
        let icon = render_icon(IconLook::On(color), 32);
        // Below-right of centre, away from the highlight: the exact colour.
        assert_eq!(pixel(&icon, 20, 20), [255, 255, 0, 128]);
        // The rim is the dark outline, so white light reads on a light bar.
        let rim = pixel(&icon, 16, 2);
        assert!(rim[0] > 150 && rim[1] < 60, "rim {rim:?}");
    }

    #[test]
    fn off_and_not_connected_icons_look_different() {
        let lit = render_icon(IconLook::On(Rgb::WHITE), 32);
        let off = render_icon(IconLook::Off, 32);
        let gone = render_icon(IconLook::NotConnected, 32);
        // Off: a solid grey ring around a faint centre.
        assert_eq!(pixel(&off, 16, 2), [255, 128, 128, 134]);
        assert!(pixel(&off, 16, 16)[0] < 80);
        assert!(pixel(&lit, 16, 16)[0] == 255);
        // Not connected: the slash crosses the centre; off has none.
        assert!(pixel(&gone, 16, 16)[0] > 200);
        assert_ne!(off.data, gone.data);
        assert_ne!(lit.data, off.data);
    }
}
