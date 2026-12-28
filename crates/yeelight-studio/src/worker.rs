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
//! * listens for the changes the bulb announces by itself, which costs the
//!   bulb nothing, and reads its state after a change of our own and now and
//!   then in case an announcement was missed. Each report carries the newest
//!   command finished before it (see [`crate::model::reconcile`]);
//! * keeps looking for a light that is gone, and leaves one that is there
//!   but silent mostly alone, on the schedules in [`Retry`];
//! * checks the daylight curve about once a minute while that rhythm is on.
//!
//! The bulb is a small device that stops answering when it is asked too
//! much, so the worker holds one connection to it and an attempt to reach it
//! opens at most one more.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use yeelight_core::chrono::NaiveTime;
use yeelight_core::provision::nmcli::VisibleNetwork;
use yeelight_core::{
    BulbInfo, ColorMode, DetectedState, Error, Flow, LightBackend, LightState, ProvisionOutcome,
    Result, Rgb, Scene, WifiCreds,
};

use crate::setup::{cause, explain, During, Notice, Stage};

/// How often to check for announcements from the bulb. Nothing is sent.
pub const LISTEN_EVERY: Duration = Duration::from_millis(250);
/// How often the bulb's state is read, in case an announcement was missed,
/// while a window is open.
pub const RESYNC_WINDOW: Duration = Duration::from_secs(60);
/// The same with only the tray showing.
pub const RESYNC_TRAY: Duration = Duration::from_secs(5 * 60);
/// Shortest life of a connection before one the bulb closed is replaced
/// without the user asking for anything.
pub const REDIAL_GAP: Duration = Duration::from_secs(60);
/// How soon after a burst of writes the state is read back.
pub const READ_BACK_AFTER: Duration = Duration::from_millis(500);
/// How often the daylight curve is checked.
pub const DAYLIGHT_EVERY: Duration = Duration::from_secs(60);
/// Commands allowed in any 60 s window (the bulb drops clients above ~60).
pub const BUDGET_PER_MINUTE: usize = 48;
/// Polls are skipped when fewer than this many commands are left in the
/// window, so the user's changes always have room.
pub const POLL_RESERVE: usize = 16;
/// Unreadable answers in a row before the bulb counts as lost. (No answer at
/// all counts at once: the read has already tried a second connection.)
pub const LOST_AFTER: u32 = 2;
/// Pauses between attempts to find a light that is gone; the last repeats.
pub const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(40),
    Duration::from_secs(60),
];
/// Quiet time after any attempt before the window may ask for another.
pub const LOOK_NOW_GAP: Duration = Duration::from_secs(5);
/// [`RETRY_DELAYS`] for a light that is on the network but doesn't answer.
/// Only time or the wall switch helps it, and attempts may do harm.
pub const SILENT_DELAYS: [Duration; 5] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(2 * 60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(10 * 60),
];
/// [`LOOK_NOW_GAP`] for such a light.
pub const SILENT_LOOK_GAP: Duration = Duration::from_secs(60);
/// How long quitting waits for the worker to close its connection.
const STOP_WAIT: Duration = Duration::from_secs(2);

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
    Provision(WifiCreds),
    /// Connect to a light that should already be on the LAN (step 3 again).
    Connect,
    /// The user is looking at the window: if the light is gone, try it now
    /// rather than at the next scheduled retry.
    LookNow,
    /// Whether a window is open, which decides how often to resync.
    Window(bool),
}

impl Command {
    /// Commands whose only effect is to set one part of the light: of
    /// several queued commands in the same class, only the last matters.
    fn class(&self) -> Option<u8> {
        match self {
            Command::Brightness(_) => Some(0),
            Command::Ct(_) | Command::Hsv(..) | Command::Rgb(_) => Some(1),
            Command::StartFlow(_) => Some(2),
            Command::LookNow => Some(3),
            Command::Window(_) => Some(4),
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

impl Drop for WorkerHandle {
    /// Let the worker finish and close its connection to the light properly,
    /// which it cannot do if the process ends first.
    fn drop(&mut self) {
        self.tx = mpsc::channel().0;
        let deadline = Instant::now() + STOP_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    log::info!("worker: still busy; leaving without it");
                    return;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Connectors
// ---------------------------------------------------------------------------

/// A connected light with what we know about it.
pub type Link = (Box<dyn LightBackend>, BulbInfo, LightState);

/// How the worker finds, sets up and connects to a light. Each connecting
/// call opens at most one connection to the light.
pub trait Connector: Send {
    /// Connect to the last known light, if there is one.
    fn reconnect(&mut self, progress: &mut dyn FnMut(&str)) -> Option<Result<Link>>;
    /// Where a light that [`connect`](Self::connect) didn't find may be.
    fn detect(&mut self, progress: &mut dyn FnMut(&str)) -> DetectedState;
    fn wifi_creds(&mut self) -> Result<Option<WifiCreds>>;
    /// The Wi-Fi networks in range.
    fn networks(&mut self) -> Result<Vec<VisibleNetwork>>;
    fn provision(
        &mut self,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<ProvisionOutcome>;
    /// Find the light on the network and connect to it.
    fn connect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<Link>;
    /// [`connect`](Self::connect), giving the light a while to appear.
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
    fn reconnect(&mut self, progress: &mut dyn FnMut(&str)) -> Option<Result<Link>> {
        let ip = yeelight_core::Config::load().ip?;
        progress("Trying the light's last address.");
        let link = yeelight_core::provision::connect_and_verify(Some(ip), progress)
            .map(|(bulb, state)| lan_link(bulb, state));
        if let Err(e) = &link {
            progress(&format!("No answer at the last address: {}.", cause(e)));
        }
        Some(link)
    }

    fn detect(&mut self, progress: &mut dyn FnMut(&str)) -> DetectedState {
        yeelight_core::provision::detect_state(progress)
    }

    fn wifi_creds(&mut self) -> Result<Option<WifiCreds>> {
        yeelight_core::provision::current_wifi_creds()
    }

    fn networks(&mut self) -> Result<Vec<VisibleNetwork>> {
        yeelight_core::provision::nmcli::visible_networks()
    }

    fn provision(
        &mut self,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<ProvisionOutcome> {
        yeelight_core::provision::provision(ssid, password, progress)
    }

    fn connect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<Link> {
        yeelight_core::provision::connect_and_verify(None, progress)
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
        | Command::Provision(_)
        | Command::Connect
        | Command::LookNow
        | Command::Window(_) => 0,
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
// Finding a lost light again
// ---------------------------------------------------------------------------

/// Why there is no light to talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missing {
    /// Not on the network, or not taking connections.
    Absent,
    /// On the network and taking connections, but not answering.
    Silent,
}

/// Pauses between attempts, and how far along them we are.
#[derive(Debug, Clone)]
struct Schedule {
    delays: Vec<Duration>,
    /// Quiet time after an attempt before the window may ask for another.
    gap: Duration,
    step: Option<usize>,
}

impl Schedule {
    fn new(delays: &[Duration], gap: Duration) -> Self {
        Self {
            delays: delays.to_vec(),
            gap,
            step: None,
        }
    }

    /// The next pause; the last one repeats.
    fn advance(&mut self) -> Duration {
        let step = self
            .step
            .map_or(0, |step| (step + 1).min(self.delays.len() - 1));
        self.step = Some(step);
        self.delays[step]
    }
}

/// When to try a light that is gone.
///
/// Two independent deadlines: the schedule, which backs off, and an extra
/// attempt the window can ask for. For an absent light a request only ever
/// sets the second, so nothing the user does with the window can push the
/// schedule later. For a silent one the extra attempt also counts towards
/// the quiet it is owed.
#[derive(Debug, Clone)]
struct Retry {
    absent: Schedule,
    silent: Schedule,
    /// What the last attempt found; `None` when not looking.
    why: Option<Missing>,
    /// The next scheduled attempt; `None` when not looking.
    due: Option<Instant>,
    /// The attempt the window asked for, if one is outstanding.
    asked: Option<Instant>,
    last_attempt: Option<Instant>,
}

impl Default for Retry {
    fn default() -> Self {
        Self::new(&RETRY_DELAYS, LOOK_NOW_GAP)
    }
}

impl Retry {
    /// With this schedule for an absent light.
    fn new(delays: &[Duration], gap: Duration) -> Self {
        Self {
            absent: Schedule::new(delays, gap),
            silent: Schedule::new(&SILENT_DELAYS, SILENT_LOOK_GAP),
            why: None,
            due: None,
            asked: None,
            last_attempt: None,
        }
    }

    /// Stop looking: connected, or setup needs the user.
    fn stop(&mut self) {
        self.absent.step = None;
        self.silent.step = None;
        self.why = None;
        self.due = None;
        self.asked = None;
    }

    fn schedule(&mut self, why: Missing) -> &mut Schedule {
        match why {
            Missing::Absent => &mut self.absent,
            Missing::Silent => &mut self.silent,
        }
    }

    /// An attempt ended at `now` without reaching the light. The schedule
    /// moves on only if its own deadline has passed or the reason changed.
    fn failed(&mut self, now: Instant, why: Missing) {
        self.last_attempt = Some(now);
        self.asked = None;
        let same = self.why.replace(why) == Some(why);
        match self.due {
            Some(due) if same && now < due => {
                if why == Missing::Silent {
                    self.due = Some(due.max(now + self.silent.gap));
                }
            }
            _ => self.due = Some(now + self.schedule(why).advance()),
        }
    }

    /// The window asks for an attempt: at once, or as soon as the last one
    /// is long enough ago. Asking again changes nothing.
    fn ask(&mut self, now: Instant) {
        let Some(why) = self.why else { return };
        if self.asked.is_none() {
            let gap = self.schedule(why).gap;
            self.asked = Some(self.last_attempt.map_or(now, |at| now.max(at + gap)));
        }
    }

    fn next(&self) -> Option<Instant> {
        self.due.into_iter().chain(self.asked).min()
    }
}

// ---------------------------------------------------------------------------
// The thread
// ---------------------------------------------------------------------------

/// The worker's sense of time, so that tests can run an hour in a moment.
trait Clock: Send {
    fn now(&self) -> Instant;
    fn sleep(&mut self, duration: Duration);
    /// The next command, waiting `timeout` at most.
    fn wait(
        &mut self,
        rx: &Receiver<Envelope>,
        timeout: Duration,
    ) -> std::result::Result<Envelope, RecvTimeoutError>;
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&mut self, duration: Duration) {
        thread::sleep(duration);
    }
    fn wait(
        &mut self,
        rx: &Receiver<Envelope>,
        timeout: Duration,
    ) -> std::result::Result<Envelope, RecvTimeoutError> {
        rx.recv_timeout(timeout)
    }
}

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
    spawn_with(connector, waker, per_minute, Retry::default())
}

fn spawn_with(
    connector: Box<dyn Connector>,
    waker: Waker,
    per_minute: usize,
    retry: Retry,
) -> WorkerHandle {
    let (tx, cmd_rx) = mpsc::channel();
    let (ev_tx, rx) = mpsc::channel();
    let clock = Box::new(SystemClock);
    let worker = Worker::new(connector, ev_tx, waker, per_minute, retry, clock);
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
    clock: Box<dyn Clock>,
    connector: Box<dyn Connector>,
    bulb: Option<(Box<dyn LightBackend>, BulbInfo)>,
    out: Sender<Event>,
    waker: Waker,
    budget: Budget,
    done: u64,
    daylight: bool,
    last_daylight: Option<Instant>,
    /// The light as last reported, unless we have changed it since.
    reported: Option<LightState>,
    last_ip: Option<Ipv4Addr>,
    window: bool,
    last_read: Instant,
    /// A read wanted sooner than the regular one.
    read_at: Option<Instant>,
    /// Announcements are held back until then: right after a change of ours
    /// they tell of it piecemeal, and the read that follows tells it whole.
    quiet_until: Instant,
    last_dial: Instant,
    failures: u32,
    retry: Retry,
}

impl Worker {
    fn new(
        connector: Box<dyn Connector>,
        out: Sender<Event>,
        waker: Waker,
        per_minute: usize,
        retry: Retry,
        clock: Box<dyn Clock>,
    ) -> Self {
        let now = clock.now();
        Self {
            clock,
            connector,
            bulb: None,
            out,
            waker,
            budget: Budget::new(per_minute, Duration::from_secs(60)),
            done: 0,
            daylight: false,
            last_daylight: None,
            reported: None,
            last_ip: None,
            window: true,
            last_read: now,
            read_at: None,
            quiet_until: now,
            last_dial: now,
            failures: 0,
            retry,
        }
    }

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
                .saturating_duration_since(self.clock.now());
            let mut batch = Vec::new();
            match self.clock.wait(&rx, timeout) {
                Ok(env) => batch.push(env),
                Err(RecvTimeoutError::Timeout) => {}
                // Dropping the light closes the connection to it.
                Err(RecvTimeoutError::Disconnected) => return,
            }
            batch.extend(rx.try_iter());
            let mut wrote = false;
            for env in coalesce(batch) {
                wrote |= self.execute(env);
            }
            if wrote {
                let at = self.clock.now() + READ_BACK_AFTER;
                self.read_at = Some(at);
                self.quiet_until = at;
            }
            self.tick();
        }
    }

    /// When the light's state is to be read next.
    fn next_read(&self) -> Instant {
        let every = if self.window {
            RESYNC_WINDOW
        } else {
            RESYNC_TRAY
        };
        let regular = self.last_read + every;
        self.read_at.map_or(regular, |at| at.min(regular))
    }

    fn next_deadline(&self) -> Instant {
        let now = self.clock.now();
        if self.bulb.is_some() {
            let mut t = (now + LISTEN_EVERY).min(self.next_read());
            if self.daylight {
                t = t.min(self.last_daylight.map_or(now, |at| at + DAYLIGHT_EVERY));
            }
            t
        } else {
            let t = now + Duration::from_secs(5);
            self.retry.next().map_or(t, |at| t.min(at))
        }
    }

    fn start_up(&mut self) {
        let mut progress = self.progress_sink();
        self.emit(Event::Setup(Stage::Searching));
        match self.connector.reconnect(&mut progress) {
            Some(Ok(link)) => self.connected(link),
            Some(Err(e)) if e.is_silence() => self.silent(&e, true),
            _ => self.search(),
        }
    }

    fn connected(&mut self, (bulb, info, state): Link) {
        self.emit(Event::Log(format!(
            "Connected to {} at {}.",
            info.name, info.ip
        )));
        let now = self.clock.now();
        self.bulb = Some((bulb, info.clone()));
        self.reported = Some(state.clone());
        self.last_ip = Some(info.ip);
        self.failures = 0;
        self.retry.stop();
        self.last_dial = now;
        self.last_read = now;
        self.read_at = None;
        self.emit(Event::Connected {
            info,
            state,
            done: self.done,
        });
    }

    /// The light took a connection and didn't answer on it. `show` says so
    /// in the window even if it already does.
    fn silent(&mut self, e: &Error, show: bool) {
        self.progress_sink()(&format!(
            "The light is on the network, but {}. Leaving it alone for a while.",
            cause(e)
        ));
        if show || self.retry.why != Some(Missing::Silent) {
            self.emit(Event::Setup(Stage::ConnectFailed(explain(
                e,
                During::Connecting,
            ))));
        }
        self.retry.failed(self.clock.now(), Missing::Silent);
    }

    fn absent(&mut self) {
        self.retry.failed(self.clock.now(), Missing::Absent);
    }

    /// The full search: the network, then the light's own network.
    fn search(&mut self) {
        self.bulb = None;
        self.emit(Event::Setup(Stage::Searching));
        let mut progress = self.progress_sink();
        match self.connector.connect(&mut progress) {
            Ok(link) => self.connected(link),
            Err(e) if e.is_silence() => self.silent(&e, true),
            Err(Error::NotFound) => self.search_elsewhere(),
            Err(e) => {
                // An I/O failure that is not silence is this computer's.
                let stage = if matches!(e, Error::Io(_)) {
                    progress(&format!("The search stopped: {}.", cause(&e)));
                    Stage::SearchFailed(explain(&e, During::Searching))
                } else {
                    progress(&format!("Connecting stopped: {}.", cause(&e)));
                    Stage::ConnectFailed(explain(&e, During::Connecting))
                };
                self.emit(Event::Setup(stage));
                self.absent();
            }
        }
    }

    fn search_elsewhere(&mut self) {
        let mut progress = self.progress_sink();
        let last_seen = match self.connector.detect(&mut progress) {
            DetectedState::ApMode { ssid } => {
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
                let networks = self.connector.networks().unwrap_or_else(|e| {
                    progress(&format!(
                        "Couldn't list the networks in range: {}.",
                        cause(&e)
                    ));
                    Vec::new()
                });
                self.emit(Event::Setup(Stage::NeedsWifi {
                    pairing_network: ssid,
                    creds,
                    networks,
                }));
                // Retrying now would pull the form from under the user.
                self.retry.stop();
                return;
            }
            DetectedState::Lost { ip } => Some(ip),
            DetectedState::NotFound => None,
        };
        self.emit(Event::Setup(Stage::NotFound { last_seen }));
        self.absent();
    }

    fn provision(&mut self, ssid: &str, password: &str) {
        let mut progress = self.progress_sink();
        self.retry.stop();
        self.emit(Event::Setup(Stage::Provisioning));
        match self.connector.provision(ssid, password, &mut progress) {
            Ok(outcome) => {
                progress(&format!(
                    "The light accepted the Wi-Fi details for {}.",
                    outcome.ssid
                ));
                self.wait_and_connect(true);
            }
            Err(e) => {
                progress(&format!("Wi-Fi setup stopped: {}.", cause(&e)));
                self.emit(Event::Setup(Stage::ProvisionFailed(explain(
                    &e,
                    During::Provisioning,
                ))));
            }
        }
    }

    /// `sent`: the light has only just been given its Wi-Fi details.
    fn wait_and_connect(&mut self, sent: bool) {
        let mut progress = self.progress_sink();
        self.emit(Event::Setup(Stage::Connecting));
        match self.connector.wait_and_connect(&mut progress) {
            Ok(link) => self.connected(link),
            Err(e) if e.is_silence() => self.silent(&e, true),
            Err(e) => {
                progress(&format!("Connecting stopped: {}.", cause(&e)));
                let stage = if sent && matches!(e, Error::NotFound) {
                    Stage::NeverJoined
                } else {
                    Stage::ConnectFailed(explain(&e, During::Connecting))
                };
                self.emit(Event::Setup(stage));
                self.absent();
            }
        }
    }

    /// One quiet attempt to find a light that is gone. The window keeps
    /// showing what it showed unless the reason changed, so it does not
    /// flicker on every retry, and the computer's Wi-Fi is not scanned. Every
    /// step in it has a time limit.
    fn look_again(&mut self) {
        let mut progress = self.progress_sink();
        match self.connector.connect(&mut progress) {
            Ok(link) => self.connected(link),
            Err(e) if e.is_silence() => self.silent(&e, false),
            Err(e) => {
                progress(&format!("Still no light: {}.", cause(&e)));
                if self.retry.why == Some(Missing::Silent) {
                    self.emit(Event::Setup(Stage::NotFound {
                        last_seen: self.last_ip,
                    }));
                }
                self.absent();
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
            Command::Provision(creds) => {
                self.provision(&creds.ssid, creds.password.as_deref().unwrap_or_default());
                self.done = seq;
                return false;
            }
            Command::Connect => {
                self.wait_and_connect(false);
                self.done = seq;
                return false;
            }
            Command::LookNow => {
                if self.bulb.is_none() {
                    self.retry.ask(self.clock.now());
                }
                self.done = seq;
                return false;
            }
            Command::Window(open) => {
                self.window = open;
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
        let wait = self.budget.wait_for(n, self.clock.now());
        if !wait.is_zero() {
            log::debug!("worker: rate budget full, holding a command for {wait:?}");
            self.clock.sleep(wait);
        }
        self.budget.spend(n, self.clock.now());
        self.reported = None;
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
            self.lost(e);
        } else {
            self.emit(Event::Failed(explain(e, During::Controlling)));
        }
    }

    /// The light is gone. Whatever failed has already tried a second
    /// connection, so a light that is merely silent is not tried again now.
    fn lost(&mut self, e: &Error) {
        self.progress_sink()("Lost touch with the light.");
        self.bulb = None;
        self.reported = None;
        // The window shows no rhythm after this, so none may go on.
        self.daylight = false;
        if e.is_silence() {
            self.silent(e, true);
        } else {
            self.search();
        }
    }

    fn tick(&mut self) {
        let now = self.clock.now();
        if self.bulb.is_none() {
            if self.retry.next().is_some_and(|at| now >= at) {
                self.look_again();
            }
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
            if self
                .reported
                .as_ref()
                .is_some_and(|s| shows(s, ct, brightness))
            {
                log::debug!("daylight: the light is already there");
            } else if wait.is_zero() {
                self.budget.spend(2, now);
                self.reported = None;
                if let Some((bulb, _)) = self.bulb.as_mut() {
                    let r = bulb
                        .set_ct(ct)
                        .and_then(|()| bulb.set_brightness(brightness));
                    match r {
                        Ok(()) => {
                            self.emit(Event::Log(format!("Daylight: {ct} K at {brightness} %.")));
                            self.read_at = Some(now);
                        }
                        Err(e) => self.write_failed(&e),
                    }
                }
            } else {
                // Try again shortly.
                self.last_daylight = Some(now - DAYLIGHT_EVERY + wait);
            }
        }
        if now >= self.next_read() {
            self.read(now);
        }
        if now >= self.quiet_until {
            self.listen(now);
        }
    }

    /// Take in what the light has announced. Sends nothing.
    fn listen(&mut self, now: Instant) {
        let Some((bulb, _)) = self.bulb.as_mut() else {
            return;
        };
        match bulb.pushed() {
            Ok(None) => {}
            Ok(Some(state)) => self.report(state),
            Err(e) if is_link_error(&e) => {
                // The next read reconnects. A light that keeps hanging up is
                // not redialled at the pace it does so.
                let at = now.max(self.last_dial + REDIAL_GAP);
                log::info!(
                    "worker: the light closed the connection ({e}); reconnecting in {:?}",
                    at - now
                );
                self.last_dial = at;
                self.read_at = Some(at);
            }
            Err(e) => log::warn!("worker: unreadable announcement: {e}"),
        }
    }

    fn report(&mut self, state: LightState) {
        self.reported = Some(state.clone());
        self.emit(Event::State {
            state,
            done: self.done,
        });
    }

    fn read(&mut self, now: Instant) {
        if self.budget.available(now) < POLL_RESERVE {
            let wait = self.budget.wait_for(POLL_RESERVE, now);
            self.last_read = now;
            self.read_at = Some(now + wait.max(Duration::from_secs(1)));
            return;
        }
        self.last_read = now;
        self.read_at = None;
        self.budget.spend(1, now);
        let Some((bulb, _)) = self.bulb.as_mut() else {
            return;
        };
        match bulb.state() {
            Ok(state) => {
                self.failures = 0;
                self.report(state);
            }
            Err(e) => {
                self.failures += 1;
                log::warn!("worker: state read failed ({}): {e}", self.failures);
                if is_link_error(&e) || self.failures >= LOST_AFTER {
                    self.lost(&e);
                }
            }
        }
    }
}

/// Whether `state` is already what the daylight curve asks for.
fn shows(state: &LightState, ct: u16, brightness: u8) -> bool {
    state.is_on()
        && !state.flowing
        && state.color_mode == ColorMode::Temperature
        && (state.ct, state.brightness) == (ct, brightness)
}

/// Errors that mean the connection itself is gone.
fn is_link_error(e: &Error) -> bool {
    matches!(e, Error::Io(_) | Error::Unreachable(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    mod quiet;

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
        fn reconnect(&mut self, _: &mut dyn FnMut(&str)) -> Option<Result<Link>> {
            let info = BulbInfo::unnamed(self.0.ip);
            let state = self.0.state.clone();
            Some(Ok((Box::new(self.0.clone()), info, state)))
        }
        fn detect(&mut self, _: &mut dyn FnMut(&str)) -> DetectedState {
            DetectedState::NotFound
        }
        fn wifi_creds(&mut self) -> Result<Option<WifiCreds>> {
            Ok(None)
        }
        fn networks(&mut self) -> Result<Vec<VisibleNetwork>> {
            Ok(Vec::new())
        }
        fn provision(
            &mut self,
            _: &str,
            _: &str,
            _: &mut dyn FnMut(&str),
        ) -> Result<ProvisionOutcome> {
            Err(Error::Provision("not in tests".into()))
        }
        fn connect(&mut self, p: &mut dyn FnMut(&str)) -> Result<Link> {
            self.reconnect(p).unwrap_or(Err(Error::NotFound))
        }
        fn wait_and_connect(&mut self, p: &mut dyn FnMut(&str)) -> Result<Link> {
            self.connect(p)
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

    const SEC: Duration = Duration::from_secs(1);

    fn retry_after_first_failure(t0: Instant) -> Retry {
        let mut retry = Retry::default();
        assert_eq!(retry.next(), None);
        retry.failed(t0, Missing::Absent);
        retry
    }

    #[test]
    fn retries_back_off_and_never_stop() {
        let mut now = Instant::now();
        let mut retry = retry_after_first_failure(now);
        for secs in [5, 10, 20, 40, 60, 60, 60] {
            let due = retry.next().unwrap();
            assert_eq!(due - now, secs * SEC);
            now = due;
            retry.failed(now, Missing::Absent);
        }
        retry.stop();
        assert_eq!(retry.next(), None);
    }

    #[test]
    fn asking_never_delays_the_schedule() {
        let t0 = Instant::now();
        let mut retry = retry_after_first_failure(t0);
        retry.failed(t0 + 5 * SEC, Missing::Absent);
        retry.failed(t0 + 15 * SEC, Missing::Absent);
        let due = t0 + 35 * SEC;
        assert_eq!(retry.next(), Some(due));

        // Focus every 100 ms until the scheduled attempt.
        let mut attempts = Vec::new();
        let mut now = t0 + 15 * SEC;
        while now < due {
            retry.ask(now);
            assert_eq!(retry.due, Some(due), "asking moved the schedule");
            if retry.next().unwrap() <= now {
                attempts.push(now);
                retry.failed(now, Missing::Absent);
                assert_eq!(retry.due, Some(due), "an extra attempt moved it");
            }
            now += Duration::from_millis(100);
        }
        assert_eq!(attempts, [20, 25, 30].map(|s| t0 + s * SEC));
        // The schedule then carries on from the step it had reached.
        retry.failed(due, Missing::Absent);
        assert_eq!(retry.due, Some(due + 40 * SEC));
    }

    #[test]
    fn asking_is_immediate_once_the_gap_has_passed() {
        let t0 = Instant::now();
        let mut retry = retry_after_first_failure(t0);
        for s in [5, 15, 35, 75] {
            retry.failed(t0 + s * SEC, Missing::Absent);
        }
        let now = t0 + 90 * SEC;
        assert!(retry.next().unwrap() > now);
        retry.ask(now);
        assert_eq!(retry.next(), Some(now));
    }

    #[test]
    fn asking_does_nothing_when_not_looking() {
        let mut retry = Retry::default();
        retry.ask(Instant::now());
        assert_eq!(retry.next(), None);
    }

    /// A light that is off until `present` is set; counts the attempts.
    #[derive(Clone, Default)]
    struct Absent {
        present: Arc<std::sync::atomic::AtomicBool>,
        attempts: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Absent {
        fn attempts(&self) -> u32 {
            self.attempts.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl Connector for Absent {
        fn reconnect(&mut self, p: &mut dyn FnMut(&str)) -> Option<Result<Link>> {
            Some(self.connect(p))
        }
        fn detect(&mut self, _: &mut dyn FnMut(&str)) -> DetectedState {
            DetectedState::NotFound
        }
        fn wifi_creds(&mut self) -> Result<Option<WifiCreds>> {
            Ok(None)
        }
        fn networks(&mut self) -> Result<Vec<VisibleNetwork>> {
            Ok(Vec::new())
        }
        fn provision(
            &mut self,
            _: &str,
            _: &str,
            _: &mut dyn FnMut(&str),
        ) -> Result<ProvisionOutcome> {
            Err(Error::Provision("not in tests".into()))
        }
        fn connect(&mut self, p: &mut dyn FnMut(&str)) -> Result<Link> {
            use std::sync::atomic::Ordering::SeqCst;
            self.attempts.fetch_add(1, SeqCst);
            if !self.present.load(SeqCst) {
                return Err(Error::NotFound);
            }
            TestConnector(yeelight_core::MockBulb::new()).connect(p)
        }
        fn wait_and_connect(&mut self, p: &mut dyn FnMut(&str)) -> Result<Link> {
            self.connect(p)
        }
    }

    fn spawn_absent(light: &Absent, delay: Duration, gap: Duration) -> WorkerHandle {
        spawn_with(
            Box::new(light.clone()),
            Waker::default(),
            BUDGET_PER_MINUTE,
            Retry::new(&[delay], gap),
        )
    }

    fn wait_for(handle: &WorkerHandle, what: &str, is: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + 5 * SEC;
        while !handle
            .wait_event(Duration::from_millis(20))
            .is_some_and(|e| is(&e))
        {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
        }
    }

    fn not_found(e: &Event) -> bool {
        matches!(e, Event::Setup(Stage::NotFound { .. }))
    }

    fn is_connected(e: &Event) -> bool {
        matches!(e, Event::Connected { .. })
    }

    #[test]
    fn a_missing_light_is_found_without_being_asked() {
        let light = Absent::default();
        let handle = spawn_absent(&light, Duration::from_millis(50), LOOK_NOW_GAP);
        wait_for(&handle, "not found", not_found);
        light
            .present
            .store(true, std::sync::atomic::Ordering::SeqCst);
        wait_for(&handle, "connected", is_connected);
    }

    #[test]
    fn looking_at_the_window_tries_at_once() {
        let light = Absent::default();
        // The schedule alone would take a minute.
        let mut handle = spawn_absent(&light, 60 * SEC, Duration::ZERO);
        wait_for(&handle, "not found", not_found);
        light
            .present
            .store(true, std::sync::atomic::Ordering::SeqCst);
        handle.send(Command::LookNow);
        wait_for(&handle, "connected", is_connected);
    }

    #[test]
    fn a_flood_of_requests_neither_floods_nor_starves_the_light() {
        let light = Absent::default();
        let mut handle = spawn_absent(&light, Duration::from_millis(400), 60 * SEC);
        wait_for(&handle, "not found", not_found);
        let before = light.attempts();
        // Far more often than the schedule, for longer than its delay.
        let start = Instant::now();
        while start.elapsed() < SEC {
            handle.send(Command::LookNow);
            thread::sleep(Duration::from_millis(5));
        }
        let extra = light.attempts() - before;
        assert!((1..=2).contains(&extra), "{extra} attempts");
    }
}
