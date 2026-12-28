//! What the worker costs the light: the real worker and the real LAN client
//! against a fake bulb on loopback, over simulated hours.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use yeelight_core::fake::FakeBulb;

use super::*;

const MIN: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

type Action = Box<dyn FnMut() -> Option<Command> + Send>;

/// Time that passes only when the worker waits. At set times it runs an
/// action, which may be a command from the window; at `end` the app quits.
struct SimClock {
    now: Arc<Mutex<Instant>>,
    end: Instant,
    script: VecDeque<(Instant, Action)>,
    seq: u64,
}

impl Clock for SimClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap()
    }
    fn sleep(&mut self, duration: Duration) {
        *self.now.lock().unwrap() += duration;
    }
    fn wait(
        &mut self,
        _: &Receiver<Envelope>,
        timeout: Duration,
    ) -> std::result::Result<Envelope, RecvTimeoutError> {
        let until = self.now() + timeout;
        while self.script.front().is_some_and(|(at, _)| *at <= until) {
            let (at, mut action) = self.script.pop_front().unwrap();
            let now = self.now().max(at);
            *self.now.lock().unwrap() = now;
            if let Some(cmd) = action() {
                self.seq += 1;
                return Ok(Envelope { seq: self.seq, cmd });
            }
        }
        if until >= self.end {
            return Err(RecvTimeoutError::Disconnected);
        }
        *self.now.lock().unwrap() = until;
        Err(RecvTimeoutError::Timeout)
    }
}

/// Reaches the fake bulb as `LanConnector` does a real one, and notes when.
struct SimConnector {
    bulb: Arc<FakeBulb>,
    on_network: Arc<AtomicBool>,
    now: Arc<Mutex<Instant>>,
    attempts: Arc<Mutex<Vec<Instant>>>,
}

impl Connector for SimConnector {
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
    fn provision(&mut self, _: &str, _: &str, _: &mut dyn FnMut(&str)) -> Result<ProvisionOutcome> {
        Err(Error::Provision("not in tests".into()))
    }
    fn connect(&mut self, _: &mut dyn FnMut(&str)) -> Result<Link> {
        self.attempts
            .lock()
            .unwrap()
            .push(*self.now.lock().unwrap());
        if !self.on_network.load(SeqCst) {
            return Err(Error::NotFound);
        }
        let mut bulb = self.bulb.try_connect()?;
        bulb.set_reply_timeout(Duration::from_millis(60));
        let state = bulb.state()?;
        Ok(lan_link(bulb, state))
    }
    fn wait_and_connect(&mut self, p: &mut dyn FnMut(&str)) -> Result<Link> {
        self.connect(p)
    }
}

struct Sim {
    bulb: Arc<FakeBulb>,
    on_network: Arc<AtomicBool>,
    script: Vec<(Duration, Action)>,
}

struct Outcome {
    events: Vec<Event>,
    /// When each attempt to connect was made, in seconds from the start.
    attempts: Vec<u64>,
}

impl Sim {
    fn new() -> Self {
        Self {
            bulb: Arc::new(FakeBulb::simple("on")),
            on_network: Arc::new(AtomicBool::new(true)),
            script: Vec::new(),
        }
    }

    fn command(&mut self, at: Duration, cmd: Command) {
        self.script.push((at, Box::new(move || Some(cmd.clone()))));
    }

    /// Something happens to the bulb. Real time then passes for it to reach
    /// the client's socket.
    fn happens(&mut self, at: Duration, what: impl Fn(&FakeBulb, &AtomicBool) + Send + 'static) {
        let (bulb, on_network) = (Arc::clone(&self.bulb), Arc::clone(&self.on_network));
        self.script.push((
            at,
            Box::new(move || {
                what(&bulb, &on_network);
                thread::sleep(Duration::from_millis(20));
                None
            }),
        ));
    }

    /// Run the worker for `length`, quit, and check that it left nothing
    /// open and never held more than one connection.
    fn run(&mut self, length: Duration) -> Outcome {
        let start = Instant::now();
        let now = Arc::new(Mutex::new(start));
        let attempts = Arc::new(Mutex::new(Vec::new()));
        self.script.sort_by_key(|(at, _)| *at);
        let clock = SimClock {
            now: Arc::clone(&now),
            end: start + length,
            script: self
                .script
                .drain(..)
                .map(|(at, action)| (start + at, action))
                .collect(),
            seq: 0,
        };
        let connector = SimConnector {
            bulb: Arc::clone(&self.bulb),
            on_network: Arc::clone(&self.on_network),
            now,
            attempts: Arc::clone(&attempts),
        };
        let (out, events) = mpsc::channel();
        let (_tx, rx) = mpsc::channel();
        Worker::new(
            Box::new(connector),
            out,
            Waker::default(),
            BUDGET_PER_MINUTE,
            Retry::default(),
            Box::new(clock),
        )
        .run(rx);

        thread::sleep(Duration::from_millis(50));
        assert_eq!(self.bulb.open_now(), 0, "a connection was left open");
        assert_eq!(self.bulb.resets(), 0, "a connection was reset");
        assert!(self.bulb.most_open() <= 1, "more than one at a time");
        let attempts = attempts.lock().unwrap();
        Outcome {
            events: events.try_iter().collect(),
            attempts: attempts.iter().map(|t| (*t - start).as_secs()).collect(),
        }
    }
}

#[test]
fn an_idle_hour_in_the_tray() {
    let mut sim = Sim::new();
    sim.command(Duration::ZERO, Command::Window(false));
    sim.run(HOUR);
    // The read on connecting, then one every five minutes.
    let commands = sim.bulb.methods();
    assert!((12..=13).contains(&commands.len()), "{}", commands.len());
    assert!(commands.iter().all(|m| m == "get_prop"));
    assert_eq!(sim.bulb.accepted(), 1);
}

#[test]
fn an_idle_hour_with_the_window_open() {
    let mut sim = Sim::new();
    sim.run(HOUR);
    let commands = sim.bulb.methods().len();
    assert!((59..=61).contains(&commands), "{commands}");
    assert_eq!(sim.bulb.accepted(), 1);
}

#[test]
fn opening_the_window_again_and_again_reads_no_more_often() {
    let mut sim = Sim::new();
    for s in 0..1800 {
        sim.command(2 * s * SEC, Command::Window(s % 2 == 1));
    }
    sim.run(HOUR);
    assert!(sim.bulb.methods().len() <= 61);
}

#[test]
fn an_idle_hour_with_lost_connections() {
    let mut sim = Sim::new();
    sim.command(Duration::ZERO, Command::Window(false));
    // Two hang-ups the bulb recovers from at once...
    sim.happens(10 * MIN, |bulb, _| bulb.hang_up());
    sim.happens(20 * MIN, |bulb, _| bulb.hang_up());
    // ...and one where it stops answering, then is power-cycled.
    sim.happens(31 * MIN, |bulb, _| bulb.set_silent(true));
    sim.happens(40 * MIN, |bulb, network| {
        network.store(false, SeqCst);
        bulb.set_silent(false);
    });
    sim.happens(41 * MIN, |_, network| network.store(true, SeqCst));
    let outcome = sim.run(HOUR);

    // First connection, two replacements; at 35 min the read fails on the
    // old connection and on a new one; attempts 30 s, 1 and 2 min apart; and
    // the one that succeeds.
    assert!(sim.bulb.accepted() <= 8, "{}", sim.bulb.accepted());
    // One command per connection beyond the twelve reads.
    let commands = sim.bulb.methods().len();
    assert!(commands <= 13 + 7, "{commands}");
    let back = outcome.events.iter().filter(|e| is_connected(e)).count();
    assert_eq!(back, 2);
}

#[test]
fn a_light_that_keeps_hanging_up_is_redialled_once_a_minute_at_most() {
    let mut sim = Sim::new();
    for n in 1..60 {
        sim.happens(n * 10 * SEC, |bulb, _| bulb.hang_up());
    }
    sim.run(10 * MIN);
    assert!(sim.bulb.accepted() <= 11, "{}", sim.bulb.accepted());
}

const SILENT_HOUR: [u64; 10] = [0, 30, 90, 210, 510, 1110, 1710, 2310, 2910, 3510];

#[test]
fn a_silent_light_is_left_alone() {
    let mut sim = Sim::new();
    sim.bulb.set_silent(true);
    let outcome = sim.run(HOUR);
    assert_eq!(outcome.attempts, SILENT_HOUR);
    assert_eq!(sim.bulb.accepted(), SILENT_HOUR.len(), "one each");
    assert_eq!(sim.bulb.methods().len(), SILENT_HOUR.len(), "one each");

    // The window says so once, and doesn't flicker on each attempt.
    let stages: Vec<_> = outcome
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Setup(stage) => Some(stage),
            _ => None,
        })
        .collect();
    assert_eq!(stages.len(), 2, "{stages:?}");
    assert!(matches!(
        stages[1],
        Stage::ConnectFailed(n) if n.what.contains("isn't answering") && n.next.contains("wall")
    ));
}

#[test]
fn a_light_that_falls_silent_costs_one_more_connection_then_the_schedule() {
    let mut sim = Sim::new();
    sim.command(Duration::ZERO, Command::Window(false));
    sim.happens(MIN, |bulb, _| bulb.set_silent(true));
    let outcome = sim.run(HOUR);
    // The read at 5 min fails twice; the schedule runs from there.
    let expected: Vec<u64> = std::iter::once(0)
        .chain(SILENT_HOUR[1..].iter().map(|s| s + 300))
        .filter(|s| *s < 3600)
        .collect();
    assert_eq!(outcome.attempts, expected);
    assert_eq!(sim.bulb.accepted(), expected.len() + 1);
}

#[test]
fn turning_to_the_window_tries_a_silent_light_once_a_minute_at_most() {
    let mut sim = Sim::new();
    sim.bulb.set_silent(true);
    for n in 0..720 {
        sim.command(n * 5 * SEC, Command::LookNow);
    }
    let outcome = sim.run(HOUR);
    let gaps: Vec<u64> = outcome.attempts.windows(2).map(|w| w[1] - w[0]).collect();
    // The first scheduled attempt comes 30 s after the light was lost.
    assert_eq!(gaps[0], 30);
    assert!(gaps[1..].iter().all(|gap| *gap >= 60), "{gaps:?}");
    assert_eq!(sim.bulb.accepted(), outcome.attempts.len());
}

#[test]
fn an_absent_light_is_looked_for_as_before() {
    let mut sim = Sim::new();
    sim.on_network.store(false, SeqCst);
    let outcome = sim.run(5 * MIN);
    // At start-up the last address, then the search.
    assert_eq!(outcome.attempts, [0, 0, 5, 15, 35, 75, 135, 195, 255]);
    assert_eq!(sim.bulb.accepted(), 0);
}

#[test]
fn a_silent_light_that_goes_away_is_reported_and_looked_for_sooner() {
    let mut sim = Sim::new();
    sim.bulb.set_silent(true);
    // Switched off at the wall, and on again later.
    sim.happens(100 * SEC, |bulb, network| {
        network.store(false, SeqCst);
        bulb.set_silent(false);
    });
    sim.happens(218 * SEC, |_, network| network.store(true, SeqCst));
    let outcome = sim.run(5 * MIN);
    assert_eq!(outcome.attempts, [0, 30, 90, 210, 215, 225]);
    assert!(outcome.events.iter().any(not_found));
    assert!(outcome.events.iter().any(is_connected));
}

#[test]
fn announcements_reach_the_window_without_a_command() {
    let mut sim = Sim::new();
    sim.happens(10 * SEC, |bulb, _| bulb.announce(&[("bright", "10")]));
    sim.happens(20 * SEC, |bulb, _| bulb.announce(&[("power", "off")]));
    let outcome = sim.run(30 * SEC);
    let seen: Vec<_> = outcome
        .events
        .iter()
        .filter_map(|e| match e {
            Event::State { state, .. } => Some((state.is_on(), state.brightness)),
            _ => None,
        })
        .collect();
    assert_eq!(seen, [(true, 10), (false, 10)]);
    assert_eq!(sim.bulb.methods(), ["get_prop"]);
}

#[test]
fn a_change_is_read_back_once() {
    let mut sim = Sim::new();
    sim.command(10 * SEC, Command::Brightness(80));
    sim.run(30 * SEC);
    assert_eq!(sim.bulb.methods(), ["get_prop", "set_bright", "get_prop"]);
}

#[test]
fn quitting_closes_the_connection() {
    let bulb = Arc::new(FakeBulb::simple("on"));
    let connector = SimConnector {
        bulb: Arc::clone(&bulb),
        on_network: Arc::new(AtomicBool::new(true)),
        now: Arc::new(Mutex::new(Instant::now())),
        attempts: Arc::default(),
    };
    let handle = spawn(Box::new(connector), Waker::default());
    wait_for(&handle, "connected", is_connected);
    assert_eq!(bulb.open_now(), 1);
    drop(handle);
    thread::sleep(Duration::from_millis(50));
    assert_eq!((bulb.open_now(), bulb.resets()), (0, 0));
}

#[test]
fn daylight_leaves_a_light_that_already_shows_it() {
    let mut state = yeelight_core::MockBulb::new().state;
    (state.ct, state.brightness) = (3000, 80);
    assert!(!shows(&state, 3000, 80), "it is off");
    state.power = yeelight_core::Power::On;
    assert!(shows(&state, 3000, 80));
    assert!(!shows(&state, 3000, 81));
    state.color_mode = ColorMode::Rgb;
    assert!(!shows(&state, 3000, 80));
}
