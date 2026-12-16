//! The rules behind the interface that need no window: how drags are sent
//! to the bulb, how the window's optimistic state is reconciled with what
//! the bulb reports, how the two rhythms exclude each other, and how a
//! colour is described in words.

use std::time::{Duration, Instant};

use yeelight_core::{ColorMode, LightState, Rgb};

// ---------------------------------------------------------------------------
// Coalescing
// ---------------------------------------------------------------------------

/// Shortest gap between two values sent while a control is being dragged.
pub const SEND_INTERVAL: Duration = Duration::from_millis(250);

/// Collects the values a control produces while it is dragged and hands out
/// only the latest one, at most once per `interval`, plus always the final
/// value once the control is released.
#[derive(Debug, Clone)]
pub struct Coalescer<T> {
    interval: Duration,
    pending: Option<T>,
    last_sent: Option<(Instant, T)>,
    flush: bool,
}

impl<T: Clone + PartialEq> Coalescer<T> {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            pending: None,
            last_sent: None,
            flush: false,
        }
    }

    /// A new value from the control; replaces any value not yet sent.
    pub fn push(&mut self, value: T) {
        self.pending = Some(value);
    }

    /// The control was let go: the latest value goes out at the next poll,
    /// regardless of the interval.
    pub fn release(&mut self) {
        self.flush = true;
    }

    /// True while a value is waiting to be sent.
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The value to send now, if any.
    pub fn poll(&mut self, now: Instant) -> Option<T> {
        let value = self.pending.as_ref()?;
        let due = match &self.last_sent {
            None => true,
            Some((at, _)) => self.flush || now.saturating_duration_since(*at) >= self.interval,
        };
        if !due {
            return None;
        }
        let value = value.clone();
        self.pending = None;
        let was_flush = std::mem::take(&mut self.flush);
        // A drag that settles on the value already sent needs no new command,
        // except on release, where the bulb may have been told something else
        // since (by a scene, the tray, the daylight rhythm).
        if !was_flush && matches!(&self.last_sent, Some((_, v)) if *v == value) {
            return None;
        }
        self.last_sent = Some((now, value.clone()));
        Some(value)
    }

    /// How long until [`poll`](Self::poll) may return something, for
    /// scheduling a repaint. `None` when nothing is pending.
    pub fn due_in(&self, now: Instant) -> Option<Duration> {
        self.pending.as_ref()?;
        if self.flush {
            return Some(Duration::ZERO);
        }
        Some(match &self.last_sent {
            None => Duration::ZERO,
            Some((at, _)) => self
                .interval
                .saturating_sub(now.saturating_duration_since(*at)),
        })
    }
}

// ---------------------------------------------------------------------------
// Reconciliation
// ---------------------------------------------------------------------------

/// The newest command sequence number that touched each part of the light.
/// Sequence numbers come from the worker handle and increase by one per
/// command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Touched {
    pub power: u64,
    pub brightness: u64,
    pub color: u64,
    pub flow: u64,
}

impl Touched {
    /// Everything was touched by command `seq` (a scene, a rhythm).
    pub fn all(&mut self, seq: u64) {
        *self = Touched {
            power: seq,
            brightness: seq,
            color: seq,
            flow: seq,
        };
    }
}

/// Parts of the light the user is holding right now (dragging, or a value
/// waiting in a coalescer), which the bulb's reports must not move.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub brightness: bool,
    pub color: bool,
}

/// Merge a report from the bulb into the window's state.
///
/// `done` is the newest command the worker had finished when it read the
/// report. Each part of the light follows the report unless the user is
/// holding it, or a command for it is still on its way (its sequence number
/// is newer than `done`), in which case the window keeps its own value. Once
/// every command for a part has been carried out, the bulb's word is final,
/// even if it differs from what the window asked for.
pub fn reconcile(
    local: &LightState,
    report: &LightState,
    done: u64,
    touched: &Touched,
    held: Held,
) -> LightState {
    let mut out = report.clone();
    if touched.power > done {
        out.power = local.power;
    }
    if held.brightness || touched.brightness > done {
        out.brightness = local.brightness;
    }
    if held.color || touched.color > done {
        out.ct = local.ct;
        out.rgb = local.rgb;
        out.color_mode = local.color_mode;
    }
    if touched.flow > done {
        out.flowing = local.flowing;
    }
    out
}

// ---------------------------------------------------------------------------
// Rhythm
// ---------------------------------------------------------------------------

/// What the light is doing on its own, if anything. Follow daylight and
/// colour flow exclude each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rhythm {
    #[default]
    Still,
    /// The light follows the daylight curve.
    Daylight,
    /// Colour flow is chosen and its options are showing, not yet started.
    FlowReady,
    /// Colour flow is running on the bulb.
    FlowRunning,
}

/// What the worker must do after a rhythm change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RhythmEffect {
    StartDaylight,
    StopDaylight,
    StartFlow,
    StopFlow,
}

/// Which rhythm was ended by a manual change, for the note shown in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Daylight,
    Flow,
}

impl Ended {
    pub fn note(self) -> &'static str {
        match self {
            Ended::Daylight => "Follow daylight is off because you changed the light.",
            Ended::Flow => "Colour flow stopped because you changed the light.",
        }
    }
}

impl Rhythm {
    pub fn daylight(self) -> bool {
        self == Rhythm::Daylight
    }

    pub fn flow_chosen(self) -> bool {
        matches!(self, Rhythm::FlowReady | Rhythm::FlowRunning)
    }

    fn leave(self) -> Vec<RhythmEffect> {
        match self {
            Rhythm::Daylight => vec![RhythmEffect::StopDaylight],
            Rhythm::FlowRunning => vec![RhythmEffect::StopFlow],
            Rhythm::Still | Rhythm::FlowReady => vec![],
        }
    }

    /// The "Follow daylight" toggle.
    pub fn toggle_daylight(&mut self) -> Vec<RhythmEffect> {
        let mut fx = self.leave();
        if *self == Rhythm::Daylight {
            *self = Rhythm::Still;
        } else {
            *self = Rhythm::Daylight;
            fx.push(RhythmEffect::StartDaylight);
        }
        fx
    }

    /// The "Colour flow" toggle: choosing it shows the options without
    /// starting; un-choosing it stops a running flow.
    pub fn toggle_flow(&mut self) -> Vec<RhythmEffect> {
        let fx = self.leave();
        *self = if self.flow_chosen() {
            Rhythm::Still
        } else {
            Rhythm::FlowReady
        };
        fx
    }

    /// "Start flow" (or a change of options while it runs, which restarts it).
    pub fn start_flow(&mut self) -> Vec<RhythmEffect> {
        let mut fx = self.leave();
        fx.retain(|e| *e != RhythmEffect::StopFlow);
        *self = Rhythm::FlowRunning;
        fx.push(RhythmEffect::StartFlow);
        fx
    }

    /// "Stop flow": back to the options.
    pub fn stop_flow(&mut self) -> Vec<RhythmEffect> {
        if *self == Rhythm::FlowRunning {
            *self = Rhythm::FlowReady;
            vec![RhythmEffect::StopFlow]
        } else {
            vec![]
        }
    }

    /// The user changed the light by hand (power, brightness, colour, a
    /// scene, the tray). A running rhythm ends; the bulb itself already
    /// stops a flow when it gets a manual command, so only daylight needs
    /// telling the worker.
    pub fn manual_change(&mut self) -> (Option<Ended>, Vec<RhythmEffect>) {
        match *self {
            Rhythm::Daylight => {
                *self = Rhythm::Still;
                (Some(Ended::Daylight), vec![RhythmEffect::StopDaylight])
            }
            Rhythm::FlowRunning => {
                *self = Rhythm::FlowReady;
                (Some(Ended::Flow), vec![])
            }
            Rhythm::Still | Rhythm::FlowReady => (None, vec![]),
        }
    }

    /// The bulb reports its flow stopped (someone else changed the light,
    /// or it was switched off at the wall) after our own start was carried
    /// out.
    pub fn flow_ended_elsewhere(&mut self) -> bool {
        if *self == Rhythm::FlowRunning {
            *self = Rhythm::FlowReady;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

/// A plain name for a colour temperature.
pub fn kelvin_words(kelvin: u16) -> &'static str {
    match kelvin {
        0..=1999 => "candlelight",
        2000..=2999 => "warm white",
        3000..=3999 => "soft white",
        4000..=4999 => "neutral white",
        5000..=5999 => "daylight",
        _ => "cool daylight",
    }
}

/// Hue in degrees and saturation `0..=1` of an sRGB colour.
pub fn hue_sat(rgb: Rgb) -> (f32, f32) {
    let r = f32::from(rgb.r) / 255.0;
    let g = f32::from(rgb.g) / 255.0;
    let b = f32::from(rgb.b) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    if d <= f32::EPSILON {
        return (0.0, 0.0);
    }
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h.rem_euclid(360.0), d / max)
}

/// A plain name for a colour.
pub fn color_words(rgb: Rgb) -> String {
    let (h, s) = hue_sat(rgb);
    if s < 0.12 {
        return "white".to_owned();
    }
    let name = match h {
        h if h < 12.0 => "red",
        h if h < 40.0 => "orange",
        h if h < 66.0 => "yellow",
        h if h < 95.0 => "lime",
        h if h < 150.0 => "green",
        h if h < 178.0 => "teal",
        h if h < 200.0 => "cyan",
        h if h < 245.0 => "blue",
        h if h < 275.0 => "indigo",
        h if h < 300.0 => "violet",
        h if h < 330.0 => "magenta",
        h if h < 348.0 => "pink",
        _ => "red",
    };
    if s < 0.45 {
        format!("pale {name}")
    } else {
        name.to_owned()
    }
}

/// The line beneath the numeral: "2700 K, warm white", or the hex value
/// and a name in colour mode. Empty when the light is off.
pub fn describe(state: &LightState) -> String {
    if !state.is_on() {
        return String::new();
    }
    match state.color_mode {
        ColorMode::Temperature => format!("{} K, {}", state.ct, kelvin_words(state.ct)),
        ColorMode::Rgb | ColorMode::Hsv => {
            format!("{}, {}", state.rgb.to_hex(), color_words(state.rgb))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeelight_core::Power;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn coalescer_sends_latest_at_most_once_per_interval() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(ms(250));
        c.push(10u8);
        assert_eq!(c.poll(t0), Some(10));
        // A burst of drag values inside the interval: nothing goes out.
        for (i, v) in [11, 12, 13, 14].into_iter().enumerate() {
            c.push(v);
            assert_eq!(c.poll(t0 + ms(40 * (i as u64 + 1))), None);
        }
        assert_eq!(c.due_in(t0 + ms(200)), Some(ms(50)));
        // Once the interval has passed, only the latest value.
        assert_eq!(c.poll(t0 + ms(250)), Some(14));
        assert_eq!(c.poll(t0 + ms(600)), None);
        assert!(!c.is_pending());
    }

    #[test]
    fn coalescer_always_sends_the_final_value_on_release() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(ms(250));
        c.push(1u8);
        assert_eq!(c.poll(t0), Some(1));
        c.push(2);
        c.push(3);
        c.release();
        // Released inside the interval: still goes out at once.
        assert_eq!(c.poll(t0 + ms(10)), Some(3));
        // Releasing on the value already sent sends it again: the bulb may
        // have been changed by something else since.
        c.push(3);
        c.release();
        assert_eq!(c.poll(t0 + ms(20)), Some(3));
    }

    #[test]
    fn coalescer_skips_unchanged_values_mid_drag() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(ms(250));
        c.push(5u8);
        assert_eq!(c.poll(t0), Some(5));
        c.push(5);
        assert_eq!(c.poll(t0 + ms(300)), None);
    }

    #[test]
    fn coalesced_rate_stays_under_the_bulb_limit() {
        // Dragging continuously for a minute at 60 fps.
        let t0 = Instant::now();
        let mut c = Coalescer::new(SEND_INTERVAL);
        let mut sent = 0;
        for frame in 0..3600u64 {
            c.push((frame % 100) as u8);
            if c.poll(t0 + ms(frame * 1000 / 60)).is_some() {
                sent += 1;
            }
        }
        assert!(sent <= 241, "{sent}");
    }

    fn on(brightness: u8, ct: u16) -> LightState {
        LightState {
            power: Power::On,
            brightness,
            ct,
            ..LightState::unknown()
        }
    }

    #[test]
    fn reconcile_keeps_held_values_under_the_finger() {
        let local = on(70, 2700);
        let report = on(40, 2700);
        let touched = Touched {
            brightness: 3,
            ..Default::default()
        };
        // Command 3 is done, but the user is still dragging.
        let held = Held {
            brightness: true,
            color: false,
        };
        assert_eq!(reconcile(&local, &report, 3, &touched, held).brightness, 70);
    }

    #[test]
    fn reconcile_waits_for_commands_in_flight() {
        let local = on(70, 5600);
        let report = on(40, 2700);
        let touched = Touched {
            brightness: 5,
            color: 2,
            ..Default::default()
        };
        let out = reconcile(&local, &report, 4, &touched, Held::default());
        assert_eq!(out.brightness, 70, "command 5 not yet carried out");
        assert_eq!(out.ct, 2700, "colour command 2 done: the bulb wins");
    }

    #[test]
    fn reconcile_adopts_the_bulb_once_everything_is_done() {
        let local = on(70, 5600);
        let mut report = on(69, 5600);
        report.name = Some("Desk".into());
        let touched = Touched {
            brightness: 5,
            ..Default::default()
        };
        let out = reconcile(&local, &report, 5, &touched, Held::default());
        assert_eq!(out, report);
    }

    #[test]
    fn reconcile_keeps_power_and_flow_until_confirmed() {
        let mut local = on(50, 4000);
        local.flowing = true;
        let mut report = on(50, 4000);
        report.power = Power::Off;
        let touched = Touched {
            power: 9,
            flow: 9,
            ..Default::default()
        };
        let out = reconcile(&local, &report, 8, &touched, Held::default());
        assert!(out.is_on() && out.flowing);
        let out = reconcile(&local, &report, 9, &touched, Held::default());
        assert!(!out.is_on() && !out.flowing);
    }

    #[test]
    fn rhythms_exclude_each_other() {
        let mut r = Rhythm::Still;
        assert_eq!(r.toggle_daylight(), vec![RhythmEffect::StartDaylight]);
        assert!(r.daylight());

        // Choosing colour flow ends daylight but does not start the flow.
        assert_eq!(r.toggle_flow(), vec![RhythmEffect::StopDaylight]);
        assert_eq!(r, Rhythm::FlowReady);

        assert_eq!(r.start_flow(), vec![RhythmEffect::StartFlow]);
        assert_eq!(r, Rhythm::FlowRunning);

        // Turning daylight on stops the running flow.
        assert_eq!(
            r.toggle_daylight(),
            vec![RhythmEffect::StopFlow, RhythmEffect::StartDaylight]
        );
        assert!(r.daylight() && !r.flow_chosen());

        // And off again.
        assert_eq!(r.toggle_daylight(), vec![RhythmEffect::StopDaylight]);
        assert_eq!(r, Rhythm::Still);
    }

    #[test]
    fn restarting_a_running_flow_does_not_stop_it_first() {
        let mut r = Rhythm::FlowRunning;
        assert_eq!(r.start_flow(), vec![RhythmEffect::StartFlow]);
    }

    #[test]
    fn manual_change_ends_whichever_rhythm_is_active() {
        let mut r = Rhythm::Daylight;
        assert_eq!(
            r.manual_change(),
            (Some(Ended::Daylight), vec![RhythmEffect::StopDaylight])
        );
        assert_eq!(r, Rhythm::Still);

        let mut r = Rhythm::FlowRunning;
        assert_eq!(r.manual_change(), (Some(Ended::Flow), vec![]));
        assert_eq!(r, Rhythm::FlowReady);

        for mut r in [Rhythm::Still, Rhythm::FlowReady] {
            let before = r;
            assert_eq!(r.manual_change(), (None, vec![]));
            assert_eq!(r, before);
        }
    }

    #[test]
    fn colour_is_described_in_plain_words() {
        let mut s = on(40, 2700);
        assert_eq!(describe(&s), "2700 K, warm white");
        s.ct = 5600;
        assert_eq!(describe(&s), "5600 K, daylight");
        s.ct = 1700;
        assert_eq!(describe(&s), "1700 K, candlelight");
        s.ct = 6500;
        assert_eq!(describe(&s), "6500 K, cool daylight");
        s.color_mode = ColorMode::Rgb;
        s.rgb = Rgb::new(255, 0, 0);
        assert_eq!(describe(&s), "#FF0000, red");
        s.color_mode = ColorMode::Hsv;
        s.rgb = Rgb::new(0, 255, 0);
        assert_eq!(describe(&s), "#00FF00, green");
        s.rgb = Rgb::new(255, 200, 200);
        assert_eq!(describe(&s), "#FFC8C8, pale red");
        s.rgb = Rgb::new(250, 250, 250);
        assert_eq!(describe(&s), "#FAFAFA, white");
        s.power = Power::Off;
        assert_eq!(describe(&s), "");
    }

    #[test]
    fn every_hue_has_a_name() {
        for h in 0..360 {
            let words = color_words(Rgb::from_hsv(h, 100));
            assert!(!words.is_empty() && !words.contains("pale"), "{h}");
        }
    }
}
