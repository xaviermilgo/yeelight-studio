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
//! Menu: a status line ("On, 40 %, 2700 K"), Open, Turn on / Turn off,
//! Brightness ▸ 10/25/50/75/100 %, Scenes ▸ the built-in moods
//! (`yeelight_core::MOOD_NAMES`), Quit. Activating the icon sends
//! `ShowWindow`; middle-click / secondary activate sends `TogglePower`. The
//! icon is a disc in `yeelight_core::state_color(state)`, rendered in-process
//! as ARGB32 pixmaps (no icon files on disk); a grey ring when off and a
//! struck-through ring when not connected.

use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use ksni::blocking::TrayMethods as _;
use yeelight_core::{ColorMode, LightState, Power, Rgb, MOOD_NAMES};

/// Something the user did in the tray, for the app to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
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
/// (`ksni::blocking::Handle::shutdown`, since dropping a ksni handle alone
/// leaves the service running).
pub struct TrayHandle {
    events: Receiver<TrayEvent>,
    handle: ksni::blocking::Handle<StudioTray>,
    /// What the tray currently shows, so `update` can skip no-op frames.
    shown: Mutex<TrayView>,
}

impl TrayHandle {
    /// Reflect `state` in the icon, tooltip and menu (e.g. "Off",
    /// "On, 40 %, 2700 K", "Not connected" when `!state.is_known()`).
    /// Safe to call every frame: the implementation compares against the
    /// last state it showed and returns immediately when nothing visible
    /// changed. Otherwise it blocks briefly while the tray thread applies
    /// the change (`ksni::blocking::Handle::update`).
    pub fn update(&self, state: &LightState) {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if shown.matches(state) {
            return;
        }
        let view = TrayView::from_state(state);
        let icons = render_icons(view.look());
        let next = view.clone();
        if self
            .handle
            .update(move |tray| tray.show(next, icons))
            .is_none()
        {
            log::debug!("tray: service has stopped; update ignored");
        }
        *shown = view;
    }

    /// Events from the tray, in click order. Drain with `try_iter()` each
    /// frame; the channel is disconnected if the tray thread dies.
    pub fn events(&self) -> &Receiver<TrayEvent> {
        &self.events
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.handle.shutdown().wait();
    }
}

/// How long `spawn` waits for the tray to register before giving up.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Start the tray. `repaint` is called (from the tray thread) after every
/// event is queued. Returns `None`, after logging why, when no
/// StatusNotifier host is available (no D-Bus session, or a desktop without
/// tray support); the app then runs window-only, and closing the window
/// quits.
pub fn spawn(repaint: impl Fn() + Send + 'static) -> Option<TrayHandle> {
    if let Err(why) = session_bus_reachable(
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR")
            .as_deref()
            .map(Path::new),
    ) {
        log::warn!("tray: {why}; running window-only");
        return None;
    }

    let (events_tx, events) = mpsc::channel();
    let initial = TrayView::not_connected();
    let tray = StudioTray::new(initial.clone(), events_tx, Box::new(repaint));

    // ksni connects and registers synchronously. Do that on a helper thread
    // with a deadline so a wedged bus can never hang the app's startup.
    let (done_tx, done_rx) = mpsc::sync_channel(1);
    let starter = thread::Builder::new()
        .name("tray-start".into())
        .spawn(move || {
            let _ = done_tx.send(tray.spawn());
        });
    if let Err(e) = starter {
        log::warn!("tray: could not start a thread ({e}); running window-only");
        return None;
    }

    match done_rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(handle)) => {
            log::info!("tray: registered with the StatusNotifier host");
            Some(TrayHandle {
                events,
                handle,
                shown: Mutex::new(initial),
            })
        }
        Ok(Err(e)) => {
            log::warn!("tray: unavailable ({e}); running window-only");
            None
        }
        Err(RecvTimeoutError::Timeout) => {
            log::warn!(
                "tray: no answer from D-Bus within {}s; running window-only",
                START_TIMEOUT.as_secs()
            );
            // If registration completes later, take the tray down again
            // instead of leaving an icon nobody listens to.
            let _ = thread::Builder::new()
                .name("tray-reaper".into())
                .spawn(move || {
                    if let Ok(Ok(handle)) = done_rx.recv() {
                        handle.shutdown().wait();
                    }
                });
            None
        }
        Err(RecvTimeoutError::Disconnected) => {
            log::warn!("tray: start-up thread died; running window-only");
            None
        }
    }
}

/// Cheap pre-check mirroring how D-Bus clients find the session bus: an
/// explicit address, or the per-user socket under `$XDG_RUNTIME_DIR`.
fn session_bus_reachable(
    address: Option<&std::ffi::OsStr>,
    runtime_dir: Option<&Path>,
) -> Result<(), &'static str> {
    if address.is_some_and(|a| !a.is_empty()) {
        return Ok(());
    }
    match runtime_dir {
        Some(dir) if dir.join("bus").exists() => Ok(()),
        _ => Err("no D-Bus session (DBUS_SESSION_BUS_ADDRESS unset and no user bus socket)"),
    }
}

// ---------------------------------------------------------------------------
// What the tray shows
// ---------------------------------------------------------------------------

const APP_NAME: &str = "Yeelight Studio";

/// Brightness presets offered in the menu, in percent.
const BRIGHTNESS_PRESETS: [u8; 5] = [10, 25, 50, 75, 100];

/// Icon sizes rendered for the host to pick from, in pixels.
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

/// The visible part of a [`LightState`]: two states with the same view
/// render identically, so `update` can skip them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayView {
    light: Light,
    name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Light {
    NotConnected,
    Off,
    On {
        brightness: u8,
        shade: Shade,
        /// Icon fill, from `yeelight_core::state_color`.
        color: Rgb,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shade {
    Kelvin(u16),
    Color(Rgb),
    Flow,
}

/// What the icon looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconLook {
    On(Rgb),
    Off,
    NotConnected,
}

impl TrayView {
    fn not_connected() -> Self {
        Self {
            light: Light::NotConnected,
            name: None,
        }
    }

    fn from_state(state: &LightState) -> Self {
        let light = light_of(state);
        let name = match light {
            Light::NotConnected => None,
            _ => clean_name(state.name.as_deref()).map(str::to_owned),
        };
        Self { light, name }
    }

    /// `from_state(state) == *self`, without allocating (called every frame).
    fn matches(&self, state: &LightState) -> bool {
        let light = light_of(state);
        light == self.light
            && (light == Light::NotConnected
                || self.name.as_deref() == clean_name(state.name.as_deref()))
    }

    fn connected(&self) -> bool {
        !matches!(self.light, Light::NotConnected)
    }

    fn is_on(&self) -> bool {
        matches!(self.light, Light::On { .. })
    }

    fn look(&self) -> IconLook {
        match self.light {
            Light::NotConnected => IconLook::NotConnected,
            Light::Off => IconLook::Off,
            Light::On { color, .. } => IconLook::On(color),
        }
    }

    /// One-line status: "On, 40 %, 2700 K", "Off", "Not connected".
    fn status_text(&self) -> String {
        match self.light {
            Light::NotConnected => "Not connected".to_owned(),
            Light::Off => "Off".to_owned(),
            Light::On {
                brightness, shade, ..
            } => {
                let shade = match shade {
                    Shade::Kelvin(k) => format!("{k} K"),
                    Shade::Color(rgb) => format!("colour {rgb}"),
                    Shade::Flow => "colour flow".to_owned(),
                };
                format!("On, {brightness} %, {shade}")
            }
        }
    }

    fn tooltip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.name.clone().unwrap_or_else(|| APP_NAME.to_owned()),
            description: self.status_text(),
            ..Default::default()
        }
    }
}

fn light_of(state: &LightState) -> Light {
    match state.power {
        Power::Unknown => Light::NotConnected,
        Power::Off => Light::Off,
        Power::On => Light::On {
            brightness: state.brightness,
            shade: if state.flowing {
                Shade::Flow
            } else {
                match state.color_mode {
                    ColorMode::Temperature => Shade::Kelvin(state.ct),
                    ColorMode::Rgb | ColorMode::Hsv => Shade::Color(state.rgb),
                }
            },
            color: yeelight_core::state_color(state),
        },
    }
}

/// A bulb name worth showing: trimmed, non-empty.
fn clean_name(name: Option<&str>) -> Option<&str> {
    name.map(str::trim).filter(|n| !n.is_empty())
}

// ---------------------------------------------------------------------------
// The ksni tray
// ---------------------------------------------------------------------------

struct StudioTray {
    view: TrayView,
    icons: Vec<ksni::Icon>,
    events: Sender<TrayEvent>,
    repaint: Box<dyn Fn() + Send>,
}

impl StudioTray {
    fn new(view: TrayView, events: Sender<TrayEvent>, repaint: Box<dyn Fn() + Send>) -> Self {
        let icons = render_icons(view.look());
        Self {
            view,
            icons,
            events,
            repaint,
        }
    }

    fn show(&mut self, view: TrayView, icons: Vec<ksni::Icon>) {
        self.view = view;
        self.icons = icons;
    }

    /// Queue `event` for the app, then wake it.
    fn emit(&self, event: TrayEvent) {
        if self.events.send(event).is_err() {
            log::debug!("tray: app is gone; event dropped");
        }
        (self.repaint)();
    }

    fn build_menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{StandardItem, SubMenu};

        let connected = self.view.connected();
        let on = self.view.is_on();

        let item = |label: String, enabled: bool, event: TrayEvent| -> ksni::MenuItem<Self> {
            StandardItem {
                label,
                enabled,
                activate: Box::new(move |tray: &mut Self| tray.emit(event.clone())),
                ..Default::default()
            }
            .into()
        };

        let brightness = BRIGHTNESS_PRESETS
            .iter()
            .map(|&pct| item(format!("{pct} %"), on, TrayEvent::Brightness(pct)))
            .collect();
        let scenes = MOOD_NAMES
            .iter()
            .map(|&name| {
                item(
                    name.to_owned(),
                    connected,
                    TrayEvent::Scene(name.to_owned()),
                )
            })
            .collect();

        vec![
            StandardItem {
                label: self.view.status_text(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            item("Open".to_owned(), true, TrayEvent::ShowWindow),
            item(
                if on { "Turn off" } else { "Turn on" }.to_owned(),
                connected,
                TrayEvent::TogglePower,
            ),
            SubMenu {
                label: "Brightness".to_owned(),
                enabled: on,
                submenu: brightness,
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Scenes".to_owned(),
                enabled: connected,
                submenu: scenes,
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            item("Quit".to_owned(), true, TrayEvent::Quit),
        ]
    }
}

impl ksni::Tray for StudioTray {
    fn id(&self) -> String {
        "yeelight-studio".to_owned()
    }

    fn title(&self) -> String {
        APP_NAME.to_owned()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        self.view.tooltip()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        self.build_menu()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.emit(TrayEvent::ShowWindow);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        // Same rule as the menu item: nothing to toggle without a bulb.
        if self.view.connected() {
            self.emit(TrayEvent::TogglePower);
        }
    }

    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        // Keep running: the shell (or its tray extension) may come back, and
        // ksni re-registers when it does.
        log::info!("tray: StatusNotifier host went away ({reason:?}); waiting for it");
        true
    }

    fn watcher_online(&self) {
        log::info!("tray: StatusNotifier host is back");
    }
}

// ---------------------------------------------------------------------------
// Icon rendering
// ---------------------------------------------------------------------------

/// Neutral grey for the off / not-connected ring: readable on both light
/// (about 4:1) and dark (about 5:1) top bars.
const RING_GREY: Rgb = Rgb::new(128, 128, 134);
/// Outline around the lit disc, so pale colours still read on light bars.
const OUTLINE: Rgb = Rgb::new(24, 24, 28);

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
    use ksni::menu::{StandardItem, SubMenu};
    use ksni::MenuItem;

    fn on_state(brightness: u8, ct: u16) -> LightState {
        LightState {
            power: Power::On,
            brightness,
            ct,
            ..LightState::unknown()
        }
    }

    fn off_state() -> LightState {
        LightState {
            power: Power::Off,
            ..LightState::unknown()
        }
    }

    /// `[a, r, g, b]` of the pixel at `(x, y)`.
    fn pixel(icon: &ksni::Icon, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * icon.width + x) * 4) as usize;
        icon.data[i..i + 4].try_into().unwrap()
    }

    fn tray_for(view: TrayView) -> (StudioTray, Receiver<TrayEvent>, Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let (repaint_tx, repaint_rx) = mpsc::channel();
        let repaint = Box::new(move || {
            let _ = repaint_tx.send(());
        });
        (StudioTray::new(view, tx, repaint), rx, repaint_rx)
    }

    fn label(item: &MenuItem<StudioTray>) -> &str {
        match item {
            MenuItem::Standard(StandardItem { label, .. })
            | MenuItem::SubMenu(SubMenu { label, .. }) => label,
            _ => "",
        }
    }

    fn enabled(menu: &[MenuItem<StudioTray>], wanted: &str) -> bool {
        match menu.iter().find(|item| label(item) == wanted) {
            Some(MenuItem::Standard(item)) => item.enabled,
            Some(MenuItem::SubMenu(item)) => item.enabled,
            _ => panic!("no menu item {wanted:?}"),
        }
    }

    fn submenu<'a>(menu: &'a [MenuItem<StudioTray>], wanted: &str) -> &'a [MenuItem<StudioTray>] {
        match menu.iter().find(|item| label(item) == wanted) {
            Some(MenuItem::SubMenu(item)) => &item.submenu,
            _ => panic!("no submenu {wanted:?}"),
        }
    }

    /// Click the item labelled `wanted` and return what it sent.
    fn click(tray: &mut StudioTray, path: &[&str], events: &Receiver<TrayEvent>) -> TrayEvent {
        let menu = tray.build_menu();
        let mut items: &[MenuItem<StudioTray>] = &menu;
        for (depth, name) in path.iter().enumerate() {
            if depth + 1 < path.len() {
                items = submenu(items, name);
            }
        }
        let leaf = path.last().unwrap();
        let Some(MenuItem::Standard(item)) = items.iter().find(|i| label(i) == *leaf) else {
            panic!("no item {leaf:?}");
        };
        (item.activate)(tray);
        events.try_recv().expect("an event")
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

    #[test]
    fn status_text_and_tooltip() {
        let view = |s: &LightState| TrayView::from_state(s);
        assert_eq!(view(&LightState::unknown()).status_text(), "Not connected");
        assert_eq!(view(&off_state()).status_text(), "Off");
        assert_eq!(view(&on_state(40, 2700)).status_text(), "On, 40 %, 2700 K");

        let mut colour = on_state(75, 4000);
        colour.color_mode = ColorMode::Rgb;
        colour.rgb = Rgb::new(255, 0, 128);
        assert_eq!(view(&colour).status_text(), "On, 75 %, colour #FF0080");
        colour.flowing = true;
        assert_eq!(view(&colour).status_text(), "On, 75 %, colour flow");

        let tip = view(&on_state(40, 2700)).tooltip();
        assert_eq!(
            (tip.title.as_str(), tip.description.as_str()),
            (APP_NAME, "On, 40 %, 2700 K")
        );
        let mut named = off_state();
        named.name = Some("  Desk lamp ".into());
        let tip = view(&named).tooltip();
        assert_eq!(
            (tip.title.as_str(), tip.description.as_str()),
            ("Desk lamp", "Off")
        );

        for text in [
            view(&on_state(40, 2700)).status_text(),
            view(&colour).status_text(),
        ] {
            assert!(!text.contains('·'), "{text}");
        }
    }

    #[test]
    fn view_ignores_invisible_changes() {
        let mut a = off_state();
        let mut b = off_state();
        a.brightness = 10;
        b.brightness = 90;
        b.ct = 6500;
        assert_eq!(TrayView::from_state(&a), TrayView::from_state(&b));
        let mut unknown = LightState::unknown();
        unknown.name = Some("Desk".into());
        assert_eq!(TrayView::from_state(&unknown), TrayView::not_connected());
        assert_ne!(
            TrayView::from_state(&on_state(40, 2700)),
            TrayView::from_state(&on_state(41, 2700))
        );
    }

    #[test]
    fn matches_agrees_with_from_state() {
        let mut named = on_state(40, 2700);
        named.name = Some("Desk".into());
        let mut colour = on_state(40, 2700);
        colour.color_mode = ColorMode::Hsv;
        colour.rgb = Rgb::new(0, 255, 0);
        let states = [
            LightState::unknown(),
            off_state(),
            on_state(40, 2700),
            on_state(41, 2700),
            on_state(40, 6500),
            named,
            colour,
        ];
        for a in &states {
            let view = TrayView::from_state(a);
            for b in &states {
                assert_eq!(
                    view.matches(b),
                    view == TrayView::from_state(b),
                    "{a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn menu_when_on() {
        let (mut tray, events, repaints) = tray_for(TrayView::from_state(&on_state(40, 2700)));
        let menu = tray.build_menu();
        let labels: Vec<_> = menu.iter().map(label).collect();
        assert_eq!(
            labels,
            [
                "On, 40 %, 2700 K",
                "",
                "Open",
                "Turn off",
                "Brightness",
                "Scenes",
                "",
                "Quit"
            ]
        );
        assert!(!enabled(&menu, "On, 40 %, 2700 K"));
        for name in ["Open", "Turn off", "Brightness", "Scenes", "Quit"] {
            assert!(enabled(&menu, name), "{name}");
        }
        let levels: Vec<_> = submenu(&menu, "Brightness").iter().map(label).collect();
        assert_eq!(levels, ["10 %", "25 %", "50 %", "75 %", "100 %"]);
        let scenes: Vec<_> = submenu(&menu, "Scenes").iter().map(label).collect();
        assert_eq!(scenes, MOOD_NAMES);

        assert_eq!(click(&mut tray, &["Open"], &events), TrayEvent::ShowWindow);
        assert_eq!(
            click(&mut tray, &["Turn off"], &events),
            TrayEvent::TogglePower
        );
        assert_eq!(
            click(&mut tray, &["Brightness", "75 %"], &events),
            TrayEvent::Brightness(75)
        );
        assert_eq!(
            click(&mut tray, &["Scenes", "Reading"], &events),
            TrayEvent::Scene("Reading".into())
        );
        assert_eq!(click(&mut tray, &["Quit"], &events), TrayEvent::Quit);
        // Every event was followed by a repaint request.
        assert_eq!(repaints.try_iter().count(), 5);
    }

    #[test]
    fn menu_when_off() {
        let (_tray, _events, _) = tray_for(TrayView::from_state(&off_state()));
        let menu = _tray.build_menu();
        assert_eq!(label(&menu[0]), "Off");
        assert!(enabled(&menu, "Turn on"));
        assert!(
            !enabled(&menu, "Brightness"),
            "the bulb ignores brightness while off"
        );
        assert!(enabled(&menu, "Scenes"), "a scene also turns the light on");
    }

    #[test]
    fn menu_when_not_connected() {
        let (mut tray, events, repaints) = tray_for(TrayView::not_connected());
        let menu = tray.build_menu();
        assert_eq!(label(&menu[0]), "Not connected");
        assert!(enabled(&menu, "Open"));
        assert!(enabled(&menu, "Quit"));
        assert!(!enabled(&menu, "Turn on"));
        assert!(!enabled(&menu, "Brightness"));
        assert!(!enabled(&menu, "Scenes"));

        use ksni::Tray as _;
        tray.secondary_activate(0, 0);
        assert!(events.try_recv().is_err(), "nothing to toggle");
        tray.activate(0, 0);
        assert_eq!(events.try_recv(), Ok(TrayEvent::ShowWindow));
        assert_eq!(repaints.try_iter().count(), 1);
    }

    #[test]
    fn activation_events() {
        use ksni::Tray as _;
        let (mut tray, events, repaints) = tray_for(TrayView::from_state(&off_state()));
        tray.activate(0, 0);
        tray.secondary_activate(0, 0);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [TrayEvent::ShowWindow, TrayEvent::TogglePower]
        );
        assert_eq!(repaints.try_iter().count(), 2);
    }

    #[test]
    fn tray_reflects_shown_view() {
        use ksni::Tray as _;
        let (mut tray, _events, _) = tray_for(TrayView::not_connected());
        let view = TrayView::from_state(&on_state(40, 2700));
        tray.show(view.clone(), render_icons(view.look()));
        assert_eq!(tray.tool_tip().description, "On, 40 %, 2700 K");
        assert_eq!(tray.icon_pixmap().len(), ICON_SIZES.len());
        assert_eq!(label(&tray.menu()[3]), "Turn off");
    }

    #[test]
    fn session_bus_detection() {
        use std::ffi::OsStr;
        let addr = OsStr::new("unix:path=/tmp/test-bus");
        assert!(session_bus_reachable(Some(addr), None).is_ok());
        assert!(session_bus_reachable(Some(OsStr::new("")), None).is_err());
        assert!(session_bus_reachable(None, None).is_err());
        let missing = Path::new("/nonexistent-runtime-dir");
        assert!(session_bus_reachable(None, Some(missing)).is_err());
    }
}
