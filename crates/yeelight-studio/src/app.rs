//! The studio's state and everything the user can do to it, independent of
//! how it is drawn: the optimistic light state, the coalescers that feed the
//! worker, rhythms, scenes, preferences, and the tray.
//!
//! [`Studio`] outlives any one window: when a tray is running, closing the
//! window destroys it (see `main.rs`) while the studio, its worker and the
//! tray carry on, and a new window is made for it on `ShowWindow`.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use yeelight_core::chrono::NaiveTime;
use yeelight_core::{
    flow::{FLOW_SPEED_MAX_MS, FLOW_SPEED_MIN_MS},
    prefs::ROOM_NAME_MAX,
    BulbInfo, ColorMode, Flow, LightState, Power, Preferences, Rgb, Scene, SceneColor,
};

use crate::contrast::Lin;
use crate::field::{self, FieldAnimator};
use crate::model::{Coalescer, Ended, Held, Rhythm, RhythmEffect, Touched, SEND_INTERVAL};
use crate::setup::Stage;
use crate::tray::{TrayEvent, TrayHandle};
use crate::wifi::WifiForm;
use crate::worker::{Command, Event, WorkerHandle};

/// How long a note stays in place.
pub const NOTE_FOR: Duration = Duration::from_secs(8);
/// How long a removed scene can be brought back.
pub const UNDO_FOR: Duration = Duration::from_secs(10);
/// Lines kept in the details log.
pub const LOG_LINES: usize = 200;
/// Quiet time after the last scroll step before the value counts as final.
pub const SCROLL_SETTLE: Duration = Duration::from_millis(220);

/// A colour change on its way to the bulb.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColorCmd {
    Ct(u16),
    Hue(u16),
    Rgb(Rgb),
}

/// Where the connection stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Conn {
    Connected(BulbInfo),
    Setup(Stage),
}

/// Why the app is quitting, for its log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quit {
    Tray,
    Request,
    WindowClosed,
    TrayGone,
}

impl std::fmt::Display for Quit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Quit::Tray => "Quit was chosen in the tray menu",
            Quit::Request => "another launch asked with --quit",
            Quit::WindowClosed => "the window was closed and there is no tray",
            Quit::TrayGone => "the tray stopped while the window was closed",
        })
    }
}

/// A short note shown in place (a rhythm that ended, a change that failed).
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub text: String,
    pub at: Instant,
}

pub struct Studio {
    pub worker: WorkerHandle,
    pub tray: Option<TrayHandle>,
    /// Requests from later launches of the app (see `instance.rs`), acted on
    /// exactly like tray clicks.
    pub remote: Option<Receiver<TrayEvent>>,
    /// Flip the light once, as soon as it is connected (`--toggle`).
    pub toggle_on_connect: bool,
    pub prefs: Preferences,
    /// Save preferences to disk (off in demo and screenshot modes).
    pub persist: bool,

    /// The light as the window shows it (optimistic).
    pub light: LightState,
    pub touched: Touched,
    /// Controls the user has hold of right now.
    pub dragging: Held,
    pub brightness_out: Coalescer<u8>,
    pub color_out: Coalescer<ColorCmd>,
    pub flow_out: Coalescer<Flow>,
    pub scroll_settle_at: Option<Instant>,
    /// Hue last chosen, so the hue ribbon keeps its place in white mode.
    pub last_hue: u16,

    pub conn: Conn,
    pub pairing_network: Option<String>,
    pub provisioned: bool,
    pub wifi: WifiForm,
    pub log: VecDeque<String>,
    pub last_heard: Option<Instant>,

    pub rhythm: Rhythm,
    pub flow: Option<(Flow, Instant)>,
    pub note: Option<Note>,

    pub field: FieldAnimator,
    field_target: Option<(Lin, bool)>,

    // Window-only state that survives re-creating the window.
    pub details_open: bool,
    pub setup_details_open: bool,
    pub show_password: bool,
    pub room_edit: Option<String>,
    pub naming: Option<String>,
    pub removed: Option<(usize, Scene, Instant)>,
    pub hex_edit: Option<String>,
    pub hex_invalid: bool,
    /// Set once the app is to quit.
    pub quit: Option<Quit>,
    pub window_size: Option<egui::Vec2>,
    /// Whether the window had focus last frame; `None` before its first.
    had_focus: Option<bool>,
    tray_shown: Option<LightState>,

    /// Screenshots pin the flow's phase so the image is repeatable.
    pub pinned_flow_phase: Option<Duration>,
    /// Screenshots pin how far the setup sequence is scrolled.
    pub pinned_scroll: Option<f32>,
    /// Screenshots pin the time of day for the daylight horizon.
    pub clock: Option<NaiveTime>,
}

impl Studio {
    pub fn new(
        worker: WorkerHandle,
        tray: Option<TrayHandle>,
        prefs: Preferences,
        persist: bool,
        reduced_motion: bool,
    ) -> Self {
        Self {
            worker,
            tray,
            remote: None,
            toggle_on_connect: false,
            prefs,
            persist,
            light: LightState::unknown(),
            touched: Touched::default(),
            dragging: Held::default(),
            brightness_out: Coalescer::new(SEND_INTERVAL),
            color_out: Coalescer::new(SEND_INTERVAL),
            flow_out: Coalescer::new(Duration::from_millis(600)),
            scroll_settle_at: None,
            last_hue: 30,
            conn: Conn::Setup(Stage::Searching),
            pairing_network: None,
            provisioned: false,
            wifi: WifiForm::default(),
            log: VecDeque::new(),
            last_heard: None,
            rhythm: Rhythm::Still,
            flow: None,
            note: None,
            field: FieldAnimator::new(field::dusk_peak(), reduced_motion),
            field_target: None,
            details_open: false,
            setup_details_open: false,
            show_password: false,
            room_edit: None,
            naming: None,
            removed: None,
            hex_edit: None,
            hex_invalid: false,
            quit: None,
            window_size: None,
            had_focus: None,
            tray_shown: None,
            pinned_flow_phase: None,
            pinned_scroll: None,
            clock: None,
        }
    }

    pub fn time_of_day(&self) -> NaiveTime {
        self.clock
            .unwrap_or_else(|| yeelight_core::chrono::Local::now().time())
    }

    pub fn connected(&self) -> bool {
        matches!(self.conn, Conn::Connected(_))
    }

    /// The light as far as the field and tray are concerned: unknown when
    /// not connected.
    pub fn shown_light(&self) -> LightState {
        if self.connected() {
            self.light.clone()
        } else {
            LightState::unknown()
        }
    }

    fn held(&self) -> Held {
        Held {
            brightness: self.dragging.brightness || self.brightness_out.is_pending(),
            color: self.dragging.color || self.color_out.is_pending(),
        }
    }

    pub fn push_log(&mut self, line: String) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    pub fn set_note(&mut self, text: impl Into<String>) {
        self.note = Some(Note {
            text: text.into(),
            at: Instant::now(),
        });
    }

    fn save_prefs(&mut self) {
        if !self.persist {
            return;
        }
        if let Err(e) = self.prefs.save() {
            log::warn!("could not save preferences: {e}");
            self.set_note("Your change is in place but couldn't be saved for next time.");
        }
    }

    // -----------------------------------------------------------------------
    // Manual changes
    // -----------------------------------------------------------------------

    /// Any change the user makes to the light ends a running rhythm.
    fn manual_change(&mut self) {
        let (ended, fx) = self.rhythm.manual_change();
        self.run_effects(fx);
        if let Some(ended) = ended {
            if ended == Ended::Flow {
                self.flow = None;
                self.flow_out = Coalescer::new(Duration::from_millis(600));
            }
            self.set_note(ended.note());
        }
    }

    pub fn toggle_power(&mut self) {
        if !self.connected() {
            return;
        }
        self.manual_change();
        let on = !self.light.is_on();
        self.light.power = if on { Power::On } else { Power::Off };
        if !on {
            self.light.flowing = false;
        }
        let seq = self.worker.send(Command::Power(on));
        self.touched.power = seq;
        self.touched.flow = seq;
    }

    /// Brightness from a drag, scroll or key; `last` when the gesture ends.
    pub fn set_brightness(&mut self, pct: u8, last: bool) {
        if !self.connected() {
            return;
        }
        let pct = pct.clamp(1, 100);
        self.manual_change();
        self.light.brightness = pct;
        self.light.power = Power::On;
        self.light.flowing = false;
        self.brightness_out.push(pct);
        if last {
            self.brightness_out.release();
        }
    }

    pub fn set_ct(&mut self, kelvin: u16, last: bool) {
        self.set_color(ColorCmd::Ct(yeelight_core::clamp_ct(kelvin)), last);
    }

    pub fn set_hue(&mut self, hue: u16, last: bool) {
        self.set_color(ColorCmd::Hue(hue % 360), last);
    }

    pub fn set_rgb(&mut self, rgb: Rgb) {
        self.set_color(ColorCmd::Rgb(rgb), true);
    }

    fn set_color(&mut self, cmd: ColorCmd, last: bool) {
        if !self.connected() {
            return;
        }
        self.manual_change();
        self.light.power = Power::On;
        self.light.flowing = false;
        match cmd {
            ColorCmd::Ct(k) => {
                self.light.ct = k;
                self.light.color_mode = ColorMode::Temperature;
            }
            ColorCmd::Hue(h) => {
                self.last_hue = h;
                self.light.rgb = Rgb::from_hsv(h, 100);
                self.light.color_mode = ColorMode::Hsv;
            }
            ColorCmd::Rgb(rgb) => {
                self.last_hue = crate::model::hue_sat(rgb).0.round() as u16 % 360;
                self.light.rgb = rgb;
                self.light.color_mode = ColorMode::Rgb;
            }
        }
        self.color_out.push(cmd);
        if last {
            self.color_out.release();
        }
    }

    pub fn apply_scene(&mut self, scene: &Scene) {
        if !self.connected() {
            return;
        }
        self.manual_change();
        // Drop anything a drag still had queued: the scene supersedes it.
        self.brightness_out = Coalescer::new(SEND_INTERVAL);
        self.color_out = Coalescer::new(SEND_INTERVAL);
        self.light.power = Power::On;
        self.light.flowing = false;
        self.light.brightness = scene.brightness;
        match scene.kind {
            SceneColor::Ct(k) => {
                self.light.ct = k;
                self.light.color_mode = ColorMode::Temperature;
            }
            SceneColor::Rgb(rgb) => {
                self.light.rgb = rgb;
                self.light.color_mode = ColorMode::Rgb;
                self.last_hue = crate::model::hue_sat(rgb).0.round() as u16 % 360;
            }
        }
        let seq = self.worker.send(Command::Scene(scene.clone()));
        self.touched.all(seq);
    }

    /// Built-in moods, then the user's scenes: the shelf's order.
    pub fn shelf(&self) -> Vec<Scene> {
        let mut all = yeelight_core::moods();
        all.extend(self.prefs.scenes.iter().cloned());
        all
    }

    /// Apply the `n`th scene on the shelf (0-based), for the digit keys.
    pub fn apply_nth_scene(&mut self, n: usize) {
        if let Some(scene) = self.shelf().get(n).cloned() {
            self.apply_scene(&scene);
        }
    }

    /// Save the current light as a scene called `name` (replacing a saved
    /// scene of the same name).
    pub fn save_scene(&mut self, name: &str) -> bool {
        let scene = Scene::from_state(name, &self.light);
        if scene.name.is_empty() {
            return false;
        }
        if let Some(existing) = self
            .prefs
            .scenes
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(&scene.name))
        {
            *existing = scene;
        } else {
            self.prefs.scenes.push(scene);
        }
        self.removed = None;
        self.save_prefs();
        true
    }

    pub fn remove_scene(&mut self, index: usize) {
        if index < self.prefs.scenes.len() {
            let scene = self.prefs.scenes.remove(index);
            self.removed = Some((index, scene, Instant::now()));
            self.save_prefs();
        }
    }

    pub fn undo_remove(&mut self) {
        if let Some((index, scene, _)) = self.removed.take() {
            let index = index.min(self.prefs.scenes.len());
            self.prefs.scenes.insert(index, scene);
            self.save_prefs();
        }
    }

    pub fn set_room(&mut self, name: &str) {
        let name: String = name.trim().chars().take(ROOM_NAME_MAX).collect();
        let name = if name.is_empty() {
            yeelight_core::prefs::DEFAULT_ROOM.to_owned()
        } else {
            name
        };
        if name != self.prefs.room {
            self.prefs.room = name;
            self.save_prefs();
        }
    }

    // -----------------------------------------------------------------------
    // Rhythm
    // -----------------------------------------------------------------------

    pub fn toggle_daylight(&mut self) {
        let fx = self.rhythm.toggle_daylight();
        self.note = None;
        self.run_effects(fx);
    }

    pub fn toggle_flow(&mut self) {
        let fx = self.rhythm.toggle_flow();
        self.note = None;
        self.run_effects(fx);
    }

    pub fn start_flow(&mut self) {
        let fx = self.rhythm.start_flow();
        self.note = None;
        self.run_effects(fx);
    }

    pub fn stop_flow(&mut self) {
        let fx = self.rhythm.stop_flow();
        self.run_effects(fx);
    }

    /// Flow options changed (dragging their sliders). A running flow is
    /// restarted with them, coalesced like any other drag.
    pub fn set_flow_options(&mut self, speed: u32, intensity: u8, last: bool) {
        self.prefs.speed = speed.clamp(FLOW_SPEED_MIN_MS, FLOW_SPEED_MAX_MS);
        self.prefs.intensity = intensity.clamp(1, 100);
        if self.rhythm == Rhythm::FlowRunning {
            let flow = yeelight_core::party_flow(self.prefs.speed, self.prefs.intensity);
            if let Some((current, _)) = &mut self.flow {
                *current = flow.clone();
            }
            self.flow_out.push(flow);
        }
        if last {
            self.flow_out.release();
            self.save_prefs();
        }
    }

    fn run_effects(&mut self, fx: Vec<RhythmEffect>) {
        for effect in fx {
            match effect {
                RhythmEffect::StartDaylight => {
                    let seq = self.worker.send(Command::Daylight(true));
                    self.touched.all(seq);
                }
                RhythmEffect::StopDaylight => {
                    self.worker.send(Command::Daylight(false));
                }
                RhythmEffect::StartFlow => {
                    let flow = yeelight_core::party_flow(self.prefs.speed, self.prefs.intensity);
                    self.light.power = Power::On;
                    self.light.flowing = true;
                    self.flow = Some((flow.clone(), Instant::now()));
                    let seq = self.worker.send(Command::StartFlow(flow));
                    self.touched.power = seq;
                    self.touched.flow = seq;
                }
                RhythmEffect::StopFlow => {
                    self.light.flowing = false;
                    self.flow = None;
                    self.flow_out = Coalescer::new(Duration::from_millis(600));
                    let seq = self.worker.send(Command::StopFlow);
                    self.touched.flow = seq;
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Setup
    // -----------------------------------------------------------------------

    pub fn search_again(&mut self) {
        self.worker.send(Command::Search);
    }

    pub fn provision(&mut self) {
        if let Some(creds) = self.wifi.to_send() {
            self.worker.send(Command::Provision(creds));
        }
    }

    /// The user has turned to the window: if the light is gone, look for it
    /// now. The worker limits how often, and its own retries are unaffected.
    pub fn look_now(&mut self) {
        if !self.connected() {
            self.worker.send(Command::LookNow);
        }
    }

    /// Called every frame: a new window, or one gaining focus, looks for a
    /// missing light.
    pub fn note_focus(&mut self, focused: bool) {
        let before = self.had_focus.replace(focused);
        if before.is_none() || (focused && before == Some(false)) {
            self.look_now();
        }
    }

    pub fn connect_again(&mut self) {
        self.worker.send(Command::Connect);
    }

    // -----------------------------------------------------------------------
    // The loop
    // -----------------------------------------------------------------------

    /// Send what the coalescers have due, then take in the worker's news.
    /// Returns how soon the next send is due, for scheduling a repaint.
    pub fn pump(&mut self, now: Instant) -> Option<Duration> {
        if self.scroll_settle_at.is_some_and(|at| now >= at) {
            self.scroll_settle_at = None;
            self.brightness_out.release();
        }
        if let Some(pct) = self.brightness_out.poll(now) {
            let seq = self.worker.send(Command::Brightness(pct));
            self.touched.brightness = seq;
            self.touched.power = seq;
            self.touched.flow = seq;
        }
        if let Some(cmd) = self.color_out.poll(now) {
            let cmd = match cmd {
                ColorCmd::Ct(k) => Command::Ct(k),
                ColorCmd::Hue(h) => Command::Hsv(h, 100),
                ColorCmd::Rgb(rgb) => Command::Rgb(rgb),
            };
            let seq = self.worker.send(cmd);
            self.touched.color = seq;
            self.touched.power = seq;
            self.touched.flow = seq;
        }
        if let Some(flow) = self.flow_out.poll(now) {
            let seq = self.worker.send(Command::StartFlow(flow));
            self.touched.flow = seq;
        }

        while let Some(event) = self.worker.try_event() {
            self.on_event(event, now);
        }

        if self.note.as_ref().is_some_and(|n| now - n.at > NOTE_FOR) {
            self.note = None;
        }
        if self
            .removed
            .as_ref()
            .is_some_and(|(_, _, at)| now - *at > UNDO_FOR)
        {
            self.removed = None;
        }

        [
            self.brightness_out.due_in(now),
            self.color_out.due_in(now),
            self.flow_out.due_in(now),
            self.scroll_settle_at
                .map(|at| at.saturating_duration_since(now)),
            self.note
                .as_ref()
                .map(|n| (n.at + NOTE_FOR).saturating_duration_since(now)),
            self.removed
                .as_ref()
                .map(|(_, _, at)| (*at + UNDO_FOR).saturating_duration_since(now)),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn on_event(&mut self, event: Event, now: Instant) {
        match event {
            Event::State { state, done } => {
                self.last_heard = Some(now);
                self.take_report(&state, done);
            }
            Event::Connected { info, state, done } => {
                self.last_heard = Some(now);
                self.conn = Conn::Connected(info);
                self.light = state.clone();
                self.take_report(&state, done);
                if std::mem::take(&mut self.toggle_on_connect) {
                    self.toggle_power();
                }
            }
            Event::Setup(stage) => {
                if let Stage::NeedsWifi {
                    pairing_network,
                    creds,
                    networks,
                } = &stage
                {
                    self.pairing_network = Some(pairing_network.clone());
                    self.wifi.refresh(networks.clone(), creds.clone());
                }
                if stage == Stage::Connecting
                    && matches!(self.conn, Conn::Setup(Stage::Provisioning))
                {
                    self.provisioned = true;
                }
                if stage == Stage::Searching && self.connected() {
                    self.push_log("Lost touch with the light.".to_owned());
                }
                // Rhythms belong to a connected light.
                if self.connected() {
                    self.rhythm = Rhythm::Still;
                    self.flow = None;
                }
                // The light was not simply there: by the time setup is through,
                // flipping it would come as a surprise.
                if !matches!(stage, Stage::Searching | Stage::Connecting) {
                    self.toggle_on_connect = false;
                }
                self.details_open = false;
                self.conn = Conn::Setup(stage);
            }
            Event::Log(line) => self.push_log(line),
            Event::Failed(notice) => {
                self.set_note(format!("{} {}", notice.what, notice.next));
            }
        }
    }

    fn take_report(&mut self, report: &LightState, done: u64) {
        let held = self.held();
        self.light = crate::model::reconcile(&self.light, report, done, &self.touched, held);
        if !self.light.flowing && done >= self.touched.flow && self.rhythm.flow_ended_elsewhere() {
            self.flow = None;
            self.set_note("Colour flow stopped.");
        }
        if matches!(self.light.color_mode, ColorMode::Rgb | ColorMode::Hsv) && !self.dragging.color
        {
            let (h, s) = crate::model::hue_sat(self.light.rgb);
            if s > 0.05 {
                self.last_hue = h.round() as u16 % 360;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Field
    // -----------------------------------------------------------------------

    /// Where the field should be heading this frame.
    pub fn update_field(&mut self, now: Instant) {
        let light = self.shown_light();
        if let (Some((flow, started)), true) = (&self.flow, light.flowing) {
            let elapsed = self.pinned_flow_phase.unwrap_or_else(|| now - *started);
            if let Some(peak) = field::flow_peak(flow, elapsed) {
                self.field.jump(peak);
                self.field_target = Some((peak, true));
                return;
            }
        }
        let target = field::peak_for_state(&light);
        let on = light.is_on();
        let turned_on = on && self.field_target.is_some_and(|(_, was_on)| !was_on);
        if self.field_target.is_none() {
            self.field.jump(target);
        } else {
            self.field.set_target(target, turned_on, now);
        }
        self.field_target = Some((target, on));
    }

    /// Forget what belonged to the last window: the field's motion (a new
    /// window starts settled) and its focus.
    pub fn window_opening(&mut self) {
        self.field_target = None;
        self.had_focus = None;
        self.worker.send(Command::Window(true));
    }

    // -----------------------------------------------------------------------
    // Tray
    // -----------------------------------------------------------------------

    /// Act on tray clicks and on requests from later launches. Returns
    /// `ShowWindow`/`Quit` requests for the caller, which knows whether a
    /// window exists.
    pub fn drain_tray(&mut self) -> Vec<TrayEvent> {
        let remote = self.remote.iter().flat_map(Receiver::try_iter);
        let mut events: Vec<(TrayEvent, Quit)> = remote.map(|e| (e, Quit::Request)).collect();
        let mut gone = false;
        while let Some(tray) = &self.tray {
            match tray.events().try_recv() {
                Ok(event) => events.push((event, Quit::Tray)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    gone = true;
                    break;
                }
            }
        }
        if gone {
            // The tray thread is gone: carry on window-only, so closing the
            // window quits.
            log::warn!("tray stopped; closing the window will quit");
            self.tray = None;
        }
        let mut window = Vec::new();
        for (event, source) in events {
            match event {
                TrayEvent::TogglePower => self.toggle_power(),
                TrayEvent::Brightness(pct) => self.set_brightness(pct, true),
                TrayEvent::Scene(name) => {
                    let scene = yeelight_core::mood(&name).or_else(|| {
                        self.prefs
                            .scenes
                            .iter()
                            .find(|s| s.name.eq_ignore_ascii_case(&name))
                            .cloned()
                    });
                    match scene {
                        Some(scene) => self.apply_scene(&scene),
                        None => log::warn!("tray asked for unknown scene {name:?}"),
                    }
                }
                TrayEvent::ShowWindow => window.push(event),
                TrayEvent::Quit => {
                    self.quit = Some(source);
                    window.push(event);
                }
            }
        }
        window
    }

    /// Mirror the light into the tray when it changed.
    pub fn update_tray(&mut self) {
        let shown = self.shown_light();
        if self.tray_shown.as_ref() == Some(&shown) {
            return;
        }
        if let Some(tray) = &self.tray {
            tray.update(&shown);
        }
        self.tray_shown = Some(shown);
    }

    /// While the window is closed: keep the worker and tray going until the
    /// tray asks for the window again (`true`) or to quit (`false`).
    pub fn run_without_window(&mut self) -> bool {
        self.worker.send(Command::Window(false));
        loop {
            if let Some(event) = self.worker.wait_event(Duration::from_millis(200)) {
                self.on_event(event, Instant::now());
            }
            for request in self.drain_tray() {
                match request {
                    TrayEvent::ShowWindow => return true,
                    TrayEvent::Quit => return false,
                    _ => {}
                }
            }
            if self.tray.is_none() {
                self.quit = Some(Quit::TrayGone);
                return false;
            }
            // Coalescers only hold final values here (tray clicks), so they
            // go out on this pass.
            self.pump(Instant::now());
            self.update_tray();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{self, DemoConnector, Scenario};
    use crate::wifi::Choice;
    use crate::worker::{self, Waker};
    use std::sync::mpsc;

    /// A studio with no tray and no window, on the in-memory light.
    fn studio(scenario: Scenario) -> Studio {
        let connector = DemoConnector::new(scenario, Duration::ZERO);
        let worker = worker::spawn(Box::new(connector), Waker::default());
        Studio::new(worker, None, Preferences::default(), false, true)
    }

    fn pump_until(studio: &mut Studio, what: &str, done: impl Fn(&Studio) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(studio) {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            studio.pump(Instant::now());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn requests_from_other_launches_work_without_a_tray() {
        let mut studio = studio(Scenario::Connected);
        let (tx, rx) = mpsc::channel();
        studio.remote = Some(rx);
        pump_until(&mut studio, "connection", Studio::connected);
        let was_on = studio.light.is_on();

        for event in [
            TrayEvent::TogglePower,
            TrayEvent::ShowWindow,
            TrayEvent::Quit,
        ] {
            tx.send(event).unwrap();
        }
        assert_eq!(
            studio.drain_tray(),
            vec![TrayEvent::ShowWindow, TrayEvent::Quit]
        );
        assert_eq!(studio.light.is_on(), !was_on);
        assert_eq!(studio.quit, Some(Quit::Request));
    }

    #[test]
    fn toggle_on_connect_flips_the_light_once() {
        let mut plain = studio(Scenario::Connected);
        pump_until(&mut plain, "connection", Studio::connected);

        let mut toggled = studio(Scenario::Connected);
        toggled.toggle_on_connect = true;
        pump_until(&mut toggled, "connection", Studio::connected);
        assert_eq!(toggled.light.is_on(), !plain.light.is_on());
        assert!(!toggled.toggle_on_connect);
    }

    #[test]
    fn toggle_on_connect_is_dropped_when_setup_is_needed() {
        let mut studio = studio(Scenario::Setup);
        studio.toggle_on_connect = true;
        pump_until(&mut studio, "setup", |s| {
            matches!(s.conn, Conn::Setup(Stage::NeedsWifi { .. }))
        });
        assert!(!studio.toggle_on_connect);
    }

    fn at_wifi_step(s: &Studio) -> bool {
        matches!(s.conn, Conn::Setup(Stage::NeedsWifi { .. }))
    }

    #[test]
    fn setup_fills_in_a_network_the_light_can_join() {
        let mut studio = studio(Scenario::Setup);
        pump_until(&mut studio, "the form", at_wifi_step);
        assert_eq!(studio.wifi.ssid(), mock::DEMO_SSID);
        studio.provision();
        pump_until(&mut studio, "connection", Studio::connected);
    }

    #[test]
    fn a_light_that_never_joins_can_be_set_up_again() {
        let mut studio = studio(Scenario::Setup5Ghz);
        pump_until(&mut studio, "the form", at_wifi_step);
        assert_eq!(studio.wifi.choice(), &Choice::None);
        assert_eq!(studio.wifi.password, "");
        let before = studio.worker.send(Command::LookNow);
        studio.provision();
        assert_eq!(studio.worker.send(Command::LookNow), before + 1, "sent");

        studio.wifi.choose(Choice::Listed("Juniper Cottage".into()));
        studio.wifi.password = "not-the-one".into();
        studio.provision();
        pump_until(&mut studio, "the light to be given up on", |s| {
            s.conn == Conn::Setup(Stage::NeverJoined)
        });
        assert!(studio.log.iter().all(|l| !l.contains("not-the-one")));

        studio.search_again();
        pump_until(&mut studio, "the form again", at_wifi_step);
        studio.wifi.choose(Choice::Listed(mock::DEMO_SSID.into()));
        studio.wifi.password = mock::DEMO_PASSWORD.into();
        studio.provision();
        pump_until(&mut studio, "connection", Studio::connected);
    }

    /// Requests to look for the light sent to the worker while `f` runs.
    fn looks(studio: &mut Studio, f: impl FnOnce(&mut Studio)) -> u64 {
        let before = studio.worker.send(Command::LookNow);
        f(studio);
        studio.worker.send(Command::LookNow) - before - 1
    }

    #[test]
    fn turning_to_the_window_looks_for_a_missing_light() {
        let mut studio = studio(Scenario::Setup);
        assert_eq!(looks(&mut studio, |s| s.note_focus(false)), 1, "new window");
        assert_eq!(looks(&mut studio, |s| s.note_focus(false)), 0);
        assert_eq!(looks(&mut studio, |s| s.note_focus(true)), 1, "focus");
        assert_eq!(looks(&mut studio, |s| s.note_focus(true)), 0, "repaint");
        assert_eq!(looks(&mut studio, |s| s.note_focus(false)), 0, "blur");
        studio.window_opening();
        assert_eq!(looks(&mut studio, |s| s.note_focus(true)), 1, "reopened");
    }

    #[test]
    fn focus_leaves_a_connected_light_alone() {
        let mut studio = studio(Scenario::Connected);
        pump_until(&mut studio, "connection", Studio::connected);
        assert_eq!(looks(&mut studio, |s| s.note_focus(true)), 0);
    }
}
