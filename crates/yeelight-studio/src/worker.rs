//! The background thread that owns the light.
//!
//! The UI thread never touches the network: it sends [`Command`]s over a
//! channel and receives [`Event`]s back, and the worker asks for a repaint
//! after each event. The worker
//!
//! * finds and connects to the bulb through a [`Connector`] (the real LAN
//!   one, or the demo one), and runs the setup sequence when asked;
//! * carries out commands, merging queued ones so only the latest value of
//!   each kind is sent, and keeps under the bulb's limit of about 60
//!   commands a minute with a sliding-window [`Budget`];
//! * reads the bulb's state every couple of seconds while connected,
//!   reporting it with the newest command it had finished (see
//!   [`crate::model::reconcile`]);
//! * re-applies the daylight curve about once a minute while that rhythm
//!   is on.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use yeelight_core::chrono::NaiveTime;
use yeelight_core::{
    BulbInfo, DetectedState, Error, Flow, LightBackend, LightState, ProvisionOutcome, Result, Rgb,
    Scene, WifiCreds,
};

use crate::setup::{cause, explain, Notice, Stage};

/// How often the bulb's state is read while connected.
pub const POLL_EVERY: Duration = Duration::from_secs(2);
/// How soon after a burst of writes the state is read back.
pub const READ_BACK_AFTER: Duration = Duration::from_millis(500);
/// How often the daylight curve is re-applied.
pub const DAYLIGHT_EVERY: Duration = Duration::from_secs(60);
/// Commands allowed in any 60 s window (the bulb drops clients above ~60).
pub const BUDGET_PER_MINUTE: usize = 48;
/// Polls are skipped when fewer than this many commands are left in the
/// window, so the user's changes always have room.
pub const POLL_RESERVE: usize = 16;
/// Failed reads in a row before the bulb counts as lost.
pub const LOST_AFTER: u32 = 2;

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// What the UI asks of the worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Power(bool),
    Brightness(u8),
    Ct(u16),
    Hsv(u16, u8),
    Rgb(Rgb),
    Scene(Scene),
    StartFlow(Flow),
    StopFlow,
    /// Turn the daylight rhythm on or off.
    Daylight(bool),
    /// Look for the light (step 1 of setup).
    Search,
    /// Put the light on this Wi-Fi (step 2), then connect (step 3).
    Provision {
        ssid: String,
        password: String,
    },
    /// Connect to a light that should already be on the LAN (step 3 again).
    Connect,
}

impl Command {
    /// Commands whose only effect is to set one part of the light: of
    /// several queued commands in the same class, only the last matters.
    fn class(&self) -> Option<u8> {
        match self {
            Command::Brightness(_) => Some(0),
            Command::Ct(_) | Command::Hsv(..) | Command::Rgb(_) => Some(1),
            Command::StartFlow(_) => Some(2),
            _ => None,
        }
    }
}

/// A command and its sequence number.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    pub seq: u64,
    pub cmd: Command,
}

/// What the worker tells the UI.
#[derive(Debug, Clone)]
pub enum Event {
    /// A fresh reading. `done` is the newest command finished before it.
    State { state: LightState, done: u64 },
    /// Connected (at start-up, after setup, or after finding the light again).
    Connected {
        info: BulbInfo,
        state: LightState,
        done: u64,
    },
    /// Where setup has got to.
    Setup(Stage),
    /// A line for the details log.
    Log(String),
    /// A command could not be carried out; the light is still connected.
    Failed(Notice),
}

/// Wakes the UI. The egui context changes each time the window is
/// re-created, so it is looked up on every call.
#[derive(Clone, Default)]
pub struct Waker(Arc<Mutex<Option<egui::Context>>>);

impl Waker {
    pub fn set(&self, ctx: Option<egui::Context>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = ctx;
    }

    pub fn wake(&self) {
        if let Some(ctx) = &*self.0.lock().unwrap_or_else(|e| e.into_inner()) {
            ctx.request_repaint();
        }
    }
}

/// The UI's end of the worker.
pub struct WorkerHandle {
    tx: Sender<Envelope>,
    rx: Receiver<Event>,
    next_seq: u64,
}

impl WorkerHandle {
    /// Queue a command; returns its sequence number.
    pub fn send(&mut self, cmd: Command) -> u64 {
        self.next_seq += 1;
        let seq = self.next_seq;
        if self.tx.send(Envelope { seq, cmd }).is_err() {
            log::error!("worker: thread has stopped");
        }
        seq
    }

    /// The next event, if one is waiting.
    pub fn try_event(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    /// Wait up to `timeout` for one event (used while the window is closed).
    pub fn wait_event(&self, timeout: Duration) -> Option<Event> {
        self.rx.recv_timeout(timeout).ok()
    }
}

// ---------------------------------------------------------------------------
// Connectors
// ---------------------------------------------------------------------------

/// A connected light with what we know about it.
pub type Link = (Box<dyn LightBackend>, BulbInfo, LightState);

/// How the worker finds, sets up and connects to a light.
pub trait Connector: Send {
    /// Quick reconnect to the last known light, if there is one.
    fn reconnect(&mut self, progress: &mut dyn FnMut(&str)) -> Option<Link>;
    fn detect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<DetectedState>;
    fn wifi_creds(&mut self) -> Result<Option<WifiCreds>>;
    fn provision(
        &mut self,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<ProvisionOutcome>;
    fn connect(&mut self, ip: Option<Ipv4Addr>, progress: &mut dyn FnMut(&str)) -> Result<Link>;
    fn wait_and_connect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<Link>;
    /// The time of day for the daylight curve.
    fn time_of_day(&self) -> NaiveTime {
        yeelight_core::chrono::Local::now().time()
    }
}

/// The real light on the LAN.
pub struct LanConnector;

fn lan_link(bulb: yeelight_core::LanBulb, state: LightState) -> Link {
    let mut info = bulb.info().clone();
    if let Some(name) = &state.name {
        info.name = name.clone();
    }
    (Box::new(bulb), info, state)
}

impl Connector for LanConnector {
    fn reconnect(&mut self, progress: &mut dyn FnMut(&str)) -> Option<Link> {
        let ip = yeelight_core::Config::load().ip?;
        progress("Trying the light's last address.");
        match yeelight_core::provision::connect_and_verify(Some(ip), progress) {
            Ok((bulb, state)) => Some(lan_link(bulb, state)),
            Err(e) => {
                progress(&format!("No answer at the last address: {}.", cause(&e)));
                None
            }
        }
    }

    fn detect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<DetectedState> {
        yeelight_core::provision::detect_state(progress)
    }

    fn wifi_creds(&mut self) -> Result<Option<WifiCreds>> {
        yeelight_core::provision::current_wifi_creds()
    }

    fn provision(
        &mut self,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<ProvisionOutcome> {
        yeelight_core::provision::provision(ssid, password, progress)
    }

    fn connect(&mut self, ip: Option<Ipv4Addr>, progress: &mut dyn FnMut(&str)) -> Result<Link> {
        yeelight_core::provision::connect_and_verify(ip, progress)
            .map(|(bulb, state)| lan_link(bulb, state))
    }

    fn wait_and_connect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<Link> {
        yeelight_core::provision::wait_and_connect(progress)
            .map(|(bulb, state)| lan_link(bulb, state))
    }
}

// ---------------------------------------------------------------------------
// Rate budget and batching
// ---------------------------------------------------------------------------

/// A sliding one-minute window of commands sent to the bulb.
#[derive(Debug, Clone)]
pub struct Budget {
    limit: usize,
    window: Duration,
    sent: VecDeque<Instant>,
}

impl Budget {
    pub fn new(limit: usize, window: Duration) -> Self {
        Self {
            limit,
            window,
            sent: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        while let Some(&t) = self.sent.front() {
            if now.saturating_duration_since(t) >= self.window {
                self.sent.pop_front();
            } else {
                break;
            }
        }
    }

    /// Commands that may still be sent in the current window.
    pub fn available(&mut self, now: Instant) -> usize {
        self.prune(now);
        self.limit.saturating_sub(self.sent.len())
    }

    /// How long to wait before `n` commands fit.
    pub fn wait_for(&mut self, n: usize, now: Instant) -> Duration {
        self.prune(now);
        let n = n.min(self.limit);
        let excess = (self.sent.len() + n).saturating_sub(self.limit);
        if excess == 0 {
            return Duration::ZERO;
        }
        let t = self.sent[excess - 1];
        (t + self.window).saturating_duration_since(now)
    }

    pub fn spend(&mut self, n: usize, now: Instant) {
        for _ in 0..n {
            self.sent.push_back(now);
        }
    }
}

/// Bulb commands a [`Command`] costs.
fn cost(cmd: &Command) -> usize {
    match cmd {
        // stop_flow, power, colour, brightness
        Command::Scene(_) => 4,
        Command::Daylight(true) => 2,
        Command::Daylight(false)
        | Command::Search
        | Command::Provision { .. }
        | Command::Connect => 0,
        _ => 1,
    }
}

/// Merge a batch of queued commands: within each class (brightness,
/// colour, flow start) only the last survives, in the position of that
/// last one. A scene replaces earlier brightness and colour commands.
/// Everything else is kept in order.
pub fn coalesce(batch: Vec<Envelope>) -> Vec<Envelope> {
    let mut out: Vec<Envelope> = Vec::with_capacity(batch.len());
    for env in batch {
        if let Some(class) = env.cmd.class() {
            out.retain(|e| e.cmd.class() != Some(class));
        }
        if matches!(env.cmd, Command::Scene(_)) {
            out.retain(|e| !matches!(e.cmd.class(), Some(0 | 1)));
        }
        out.push(env);
    }
    out
}

// ---------------------------------------------------------------------------
// The thread
// ---------------------------------------------------------------------------

/// Start the worker. It begins by looking for the light.
pub fn spawn(connector: Box<dyn Connector>, waker: Waker) -> WorkerHandle {
    spawn_with_budget(connector, waker, BUDGET_PER_MINUTE)
}

/// [`spawn`] with a different command budget (the screenshot run changes
/// the in-memory light far faster than a person would).
pub fn spawn_with_budget(
    connector: Box<dyn Connector>,
    waker: Waker,
    per_minute: usize,
) -> WorkerHandle {
    let (tx, cmd_rx) = mpsc::channel();
    let (ev_tx, rx) = mpsc::channel();
    let worker = Worker {
        connector,
        bulb: None,
        out: ev_tx,
        waker,
        budget: Budget::new(per_minute, Duration::from_secs(60)),
        done: 0,
        daylight: false,
        last_daylight: None,
        next_poll: Instant::now(),
        failures: 0,
    };
    thread::Builder::new()
        .name("light-worker".into())
        .spawn(move || worker.run(cmd_rx))
        .expect("spawn worker thread");
    WorkerHandle {
        tx,
        rx,
        next_seq: 0,
    }
}

struct Worker {
    connector: Box<dyn Connector>,
    bulb: Option<(Box<dyn LightBackend>, BulbInfo)>,
    out: Sender<Event>,
    waker: Waker,
    budget: Budget,
    done: u64,
    daylight: bool,
    last_daylight: Option<Instant>,
    next_poll: Instant,
    failures: u32,
}

impl Worker {
    fn emit(&self, event: Event) {
        let _ = self.out.send(event);
        self.waker.wake();
    }

    fn progress_sink(&self) -> impl FnMut(&str) + 'static {
        let out = self.out.clone();
        let waker = self.waker.clone();
        move |line: &str| {
            log::info!("setup: {line}");
            let _ = out.send(Event::Log(line.to_owned()));
            waker.wake();
        }
    }

    fn run(mut self, rx: Receiver<Envelope>) {
        self.start_up();
        loop {
            let timeout = self
                .next_deadline()
                .saturating_duration_since(Instant::now());
            let mut batch = Vec::new();
            match rx.recv_timeout(timeout) {
                Ok(env) => batch.push(env),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            batch.extend(rx.try_iter());
            let mut wrote = false;
            for env in coalesce(batch) {
                wrote |= self.execute(env);
            }
            if wrote {
                self.next_poll = Instant::now() + READ_BACK_AFTER;
            }
            self.tick();
        }
    }

    fn next_deadline(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(5);
        if self.bulb.is_some() {
            t = t.min(self.next_poll);
            if self.daylight {
                let due = self
                    .last_daylight
                    .map_or_else(Instant::now, |at| at + DAYLIGHT_EVERY);
                t = t.min(due);
            }
        }
        t
    }

    fn start_up(&mut self) {
        let mut progress = self.progress_sink();
        self.emit(Event::Setup(Stage::Searching));
        if let Some(link) = self.connector.reconnect(&mut progress) {
            self.connected(link);
            return;
        }
        self.search();
    }

    fn connected(&mut self, (bulb, info, state): Link) {
        self.emit(Event::Log(format!(
            "Connected to {} at {}.",
            info.name, info.ip
        )));
        self.bulb = Some((bulb, info.clone()));
        self.failures = 0;
        self.next_poll = Instant::now() + POLL_EVERY;
        self.emit(Event::Connected {
            info,
            state,
            done: self.done,
        });
    }

    fn search(&mut self) {
        let mut progress = self.progress_sink();
        self.bulb = None;
        self.emit(Event::Setup(Stage::Searching));
        match self.connector.detect(&mut progress) {
            Ok(DetectedState::Connected(info)) => {
                self.emit(Event::Setup(Stage::Connecting));
                match self.connector.connect(Some(info.ip), &mut progress) {
                    Ok(link) => self.connected(link),
                    Err(e) => {
                        progress(&format!("Connecting stopped: {}.", cause(&e)));
                        self.emit(Event::Setup(Stage::ConnectFailed(explain(
                            &e,
                            crate::setup::During::Connecting,
                        ))));
                    }
                }
            }
            Ok(DetectedState::ApMode { ssid }) => {
                let creds = match self.connector.wifi_creds() {
                    Ok(creds) => creds,
                    Err(e) => {
                        progress(&format!(
                            "Couldn't read this computer's Wi-Fi details: {}.",
                            cause(&e)
                        ));
                        None
                    }
                };
                self.emit(Event::Setup(Stage::NeedsWifi {
                    pairing_network: ssid,
                    creds,
                }));
            }
            Ok(DetectedState::Lost { ip }) => self.emit(Event::Setup(Stage::NotFound {
                last_seen: Some(ip),
            })),
            Ok(DetectedState::NotFound) => {
                self.emit(Event::Setup(Stage::NotFound { last_seen: None }))
            }
            Err(e) => {
                progress(&format!("The search stopped: {}.", cause(&e)));
                self.emit(Event::Setup(Stage::SearchFailed(explain(
                    &e,
                    crate::setup::During::Searching,
                ))));
            }
        }
    }

    fn provision(&mut self, ssid: &str, password: &str) {
        let mut progress = self.progress_sink();
        self.emit(Event::Setup(Stage::Provisioning));
        match self.connector.provision(ssid, password, &mut progress) {
            Ok(outcome) => {
                progress(&format!(
                    "The light accepted the Wi-Fi details for {}.",
                    outcome.ssid
                ));
                self.wait_and_connect();
            }
            Err(e) => {
                progress(&format!("Wi-Fi setup stopped: {}.", cause(&e)));
                self.emit(Event::Setup(Stage::ProvisionFailed(explain(
                    &e,
                    crate::setup::During::Provisioning,
                ))));
            }
        }
    }

    fn wait_and_connect(&mut self) {
        let mut progress = self.progress_sink();
        self.emit(Event::Setup(Stage::Connecting));
        match self.connector.wait_and_connect(&mut progress) {
            Ok(link) => self.connected(link),
            Err(e) => {
                progress(&format!("Connecting stopped: {}.", cause(&e)));
                self.emit(Event::Setup(Stage::ConnectFailed(explain(
                    &e,
                    crate::setup::During::Connecting,
                ))));
            }
        }
    }

    /// Carry out one command. Returns true if it wrote to the bulb.
    fn execute(&mut self, env: Envelope) -> bool {
        let Envelope { seq, cmd } = env;
        match cmd {
            Command::Search => {
                self.search();
                self.done = seq;
                return false;
            }
            Command::Provision { ssid, password } => {
                self.provision(&ssid, &password);
                self.done = seq;
                return false;
            }
            Command::Connect => {
                self.wait_and_connect();
                self.done = seq;
                return false;
            }
            Command::Daylight(on) => {
                self.daylight = on;
                self.last_daylight = None;
                self.done = seq;
                return false;
            }
            _ => {}
        }
        if self.bulb.is_none() {
            self.done = seq;
            return false;
        }
        let n = cost(&cmd);
        let wait = self.budget.wait_for(n, Instant::now());
        if !wait.is_zero() {
            log::debug!("worker: rate budget full, holding a command for {wait:?}");
            thread::sleep(wait);
        }
        self.budget.spend(n, Instant::now());
        let Some((bulb, _)) = self.bulb.as_mut() else {
            return false;
        };
        let result = match &cmd {
            Command::Power(on) => bulb.set_power(*on),
            Command::Brightness(pct) => bulb.set_brightness(*pct),
            Command::Ct(k) => bulb.set_ct(*k),
            Command::Hsv(h, s) => bulb.set_hsv(*h, *s),
            Command::Rgb(rgb) => bulb.set_rgb(*rgb),
            Command::Scene(scene) => bulb.apply_scene(scene),
            Command::StartFlow(flow) => bulb.start_flow(flow),
            Command::StopFlow => bulb.stop_flow(),
            _ => Ok(()),
        };
        self.done = seq;
        if let Err(e) = result {
            self.write_failed(&e);
        } else {
            self.failures = 0;
        }
        true
    }

    fn write_failed(&mut self, e: &Error) {
        log::warn!("worker: command failed: {e}");
        self.emit(Event::Log(format!(
            "A change didn't reach the light: {}.",
            cause(e)
        )));
        self.failures += 1;
        if is_link_error(e) {
            self.lost();
        } else {
            self.emit(Event::Failed(explain(e, crate::setup::During::Controlling)));
        }
    }

    fn lost(&mut self) {
        let mut progress = self.progress_sink();
        progress("Lost touch with the light; looking for it again.");
        let ip = self.bulb.as_ref().map(|(_, info)| info.ip);
        self.bulb = None;
        self.emit(Event::Setup(Stage::Searching));
        // One quick try at the same address before the full search.
        if let Ok(link) = self.connector.connect(ip, &mut progress) {
            self.connected(link);
            return;
        }
        self.search();
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.bulb.is_none() {
            return;
        }
        if self.daylight
            && self
                .last_daylight
                .is_none_or(|at| now.saturating_duration_since(at) >= DAYLIGHT_EVERY)
        {
            self.last_daylight = Some(now);
            let (ct, brightness) = yeelight_core::circadian_target(self.connector.time_of_day());
            let wait = self.budget.wait_for(2, now);
            if wait.is_zero() {
                self.budget.spend(2, now);
                if let Some((bulb, _)) = self.bulb.as_mut() {
                    let r = bulb
                        .set_ct(ct)
                        .and_then(|()| bulb.set_brightness(brightness));
                    match r {
                        Ok(()) => {
                            self.emit(Event::Log(format!("Daylight: {ct} K at {brightness} %.")));
                            self.next_poll = now;
                        }
                        Err(e) => self.write_failed(&e),
                    }
                }
            } else {
                // Try again shortly.
                self.last_daylight = Some(now - DAYLIGHT_EVERY + wait);
            }
        }
        if now >= self.next_poll {
            self.poll(now);
        }
    }

    fn poll(&mut self, now: Instant) {
        self.next_poll = now + POLL_EVERY;
        if self.budget.available(now) < POLL_RESERVE {
            return;
        }
        self.budget.spend(1, now);
        let Some((bulb, _)) = self.bulb.as_mut() else {
            return;
        };
        match bulb.state() {
            Ok(state) => {
                self.failures = 0;
                self.emit(Event::State {
                    state,
                    done: self.done,
                });
            }
            Err(e) => {
                self.failures += 1;
                log::warn!("worker: state read failed ({}): {e}", self.failures);
                if self.failures >= LOST_AFTER {
                    self.lost();
                }
            }
        }
    }
}

/// Errors that mean the connection itself is gone.
fn is_link_error(e: &Error) -> bool {
    matches!(e, Error::Io(_) | Error::Unreachable(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(seq: u64, cmd: Command) -> Envelope {
        Envelope { seq, cmd }
    }

    #[test]
    fn coalesce_keeps_the_latest_of_each_kind() {
        let batch = vec![
            env(1, Command::Brightness(10)),
            env(2, Command::Ct(2700)),
            env(3, Command::Brightness(20)),
            env(4, Command::Power(true)),
            env(5, Command::Hsv(120, 100)),
            env(6, Command::Brightness(30)),
        ];
        let out: Vec<u64> = coalesce(batch).into_iter().map(|e| e.seq).collect();
        assert_eq!(out, vec![4, 5, 6]);
    }

    #[test]
    fn coalesce_lets_a_scene_replace_earlier_setters() {
        let scene = Scene::ct("Relax", 2700, 40);
        let batch = vec![
            env(1, Command::Brightness(10)),
            env(2, Command::Rgb(Rgb::new(1, 2, 3))),
            env(3, Command::Scene(scene.clone())),
            env(4, Command::Brightness(50)),
        ];
        let out = coalesce(batch);
        assert_eq!(
            out,
            vec![
                env(3, Command::Scene(scene)),
                env(4, Command::Brightness(50))
            ]
        );
    }

    #[test]
    fn budget_holds_to_the_limit() {
        let t0 = Instant::now();
        let mut b = Budget::new(3, Duration::from_secs(60));
        assert_eq!(b.wait_for(1, t0), Duration::ZERO);
        b.spend(3, t0);
        assert_eq!(b.available(t0), 0);
        assert_eq!(
            b.wait_for(1, t0 + Duration::from_secs(10)),
            Duration::from_secs(50)
        );
        assert_eq!(b.available(t0 + Duration::from_secs(60)), 3);
    }

    /// A connector over a mock bulb, for driving the real worker thread.
    struct TestConnector(yeelight_core::MockBulb);

    impl Connector for TestConnector {
        fn reconnect(&mut self, _: &mut dyn FnMut(&str)) -> Option<Link> {
            let info = BulbInfo::unnamed(self.0.ip);
            let state = self.0.state.clone();
            Some((Box::new(self.0.clone()), info, state))
        }
        fn detect(&mut self, _: &mut dyn FnMut(&str)) -> Result<DetectedState> {
            Ok(DetectedState::NotFound)
        }
        fn wifi_creds(&mut self) -> Result<Option<WifiCreds>> {
            Ok(None)
        }
        fn provision(
            &mut self,
            _: &str,
            _: &str,
            _: &mut dyn FnMut(&str),
        ) -> Result<ProvisionOutcome> {
            Err(Error::Provision("not in tests".into()))
        }
        fn connect(&mut self, _: Option<Ipv4Addr>, p: &mut dyn FnMut(&str)) -> Result<Link> {
            self.reconnect(p).ok_or(Error::NotFound)
        }
        fn wait_and_connect(&mut self, p: &mut dyn FnMut(&str)) -> Result<Link> {
            self.connect(None, p)
        }
    }

    #[test]
    fn worker_connects_applies_and_reports_with_sequence() {
        let mut handle = spawn(
            Box::new(TestConnector(yeelight_core::MockBulb::new())),
            Waker::default(),
        );
        let first = handle.wait_event(Duration::from_secs(2));
        assert!(matches!(first, Some(Event::Setup(Stage::Searching))));
        // Skip the log line.
        let mut connected = false;
        while let Some(ev) = handle.wait_event(Duration::from_secs(2)) {
            if matches!(ev, Event::Connected { .. }) {
                connected = true;
                break;
            }
        }
        assert!(connected);
        handle.send(Command::Brightness(10));
        let last = handle.send(Command::Brightness(64));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "no state report");
            if let Some(Event::State { state, done }) =
                handle.wait_event(Duration::from_millis(200))
            {
                if done >= last {
                    assert_eq!(state.brightness, 64);
                    assert!(state.is_on());
                    break;
                }
            }
        }
    }
}
