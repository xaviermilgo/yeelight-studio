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

use yeelight_core::LightState;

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
