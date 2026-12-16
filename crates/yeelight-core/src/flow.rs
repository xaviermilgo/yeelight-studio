//! Colour flows: the step types (complete now, since [`crate::LightBackend`]
//! depends on them), their LAN-protocol encoding (complete now), and the
//! built-in party flow.
//!
//! Owner: `feat/domain` implements [`party_flow`]; everything else is fixed.

use crate::types::{clamp_brightness, clamp_ct, Rgb};

/// Shortest step the bulb accepts, in milliseconds.
pub const FLOW_MIN_STEP_MS: u32 = 50;
/// Slowest per-colour transition offered for the party flow (`Preferences::speed`).
pub const FLOW_SPEED_MAX_MS: u32 = 5000;
/// Fastest per-colour transition offered for the party flow (`Preferences::speed`).
pub const FLOW_SPEED_MIN_MS: u32 = 300;

/// One step of a [`Flow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlowStep {
    /// Transition to `rgb` at `brightness` % over `duration_ms`.
    Rgb {
        rgb: Rgb,
        brightness: u8,
        duration_ms: u32,
    },
    /// Transition to white at `kelvin` and `brightness` % over `duration_ms`.
    Ct {
        kelvin: u16,
        brightness: u8,
        duration_ms: u32,
    },
    /// Hold the current output for `duration_ms`.
    Sleep { duration_ms: u32 },
}

impl FlowStep {
    pub const fn duration_ms(&self) -> u32 {
        match *self {
            FlowStep::Rgb { duration_ms, .. }
            | FlowStep::Ct { duration_ms, .. }
            | FlowStep::Sleep { duration_ms } => duration_ms,
        }
    }

    /// The `"duration,mode,value,brightness"` tuple used by `start_cf`.
    /// Durations are raised to [`FLOW_MIN_STEP_MS`]; brightness and kelvin
    /// are clamped. Sleep steps send brightness 0, as the protocol expects.
    pub fn expression(&self) -> String {
        let d = self.duration_ms().max(FLOW_MIN_STEP_MS);
        match *self {
            FlowStep::Rgb {
                rgb, brightness, ..
            } => format!("{d},1,{},{}", rgb.to_u32(), clamp_brightness(brightness)),
            FlowStep::Ct {
                kelvin, brightness, ..
            } => format!(
                "{d},2,{},{}",
                clamp_ct(kelvin),
                clamp_brightness(brightness)
            ),
            FlowStep::Sleep { .. } => format!("{d},7,0,0"),
        }
    }
}

/// What the bulb does when a finite flow ends (`start_cf` `action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FlowEnd {
    /// Return to the state before the flow started (`0`).
    #[default]
    Recover,
    /// Stay on the last step's output (`1`).
    Stay,
    /// Turn the light off (`2`).
    TurnOff,
}

impl FlowEnd {
    pub const fn code(self) -> u8 {
        match self {
            FlowEnd::Recover => 0,
            FlowEnd::Stay => 1,
            FlowEnd::TurnOff => 2,
        }
    }
}

/// A sequence of steps run on the bulb itself (so it keeps going with no
/// traffic from us).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Flow {
    /// How many times the whole `steps` sequence plays; `0` loops forever.
    pub repeat: u32,
    /// Behaviour after the last repetition (ignored when `repeat == 0`).
    pub end: FlowEnd,
    pub steps: Vec<FlowStep>,
}

impl Flow {
    /// The `count` parameter for `start_cf`: the protocol counts individual
    /// steps, not repetitions, so this is `repeat * steps.len()` (0 = forever).
    pub fn protocol_count(&self) -> u32 {
        self.repeat
            .saturating_mul(u32::try_from(self.steps.len()).unwrap_or(u32::MAX))
    }

    /// The comma-joined `flow_expression` parameter for `start_cf`.
    pub fn expression(&self) -> String {
        self.steps
            .iter()
            .map(FlowStep::expression)
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The looping festive flow: coral → orange → yellow → mint → sky → violet →
/// coral, each transition taking `duration_ms` (clamped to
/// `FLOW_SPEED_MIN_MS..=FLOW_SPEED_MAX_MS`) at `brightness` % (clamped to
/// `1..=100`), `repeat = 0`.
pub fn party_flow(duration_ms: u32, brightness: u8) -> Flow {
    let duration_ms = duration_ms.clamp(FLOW_SPEED_MIN_MS, FLOW_SPEED_MAX_MS);
    let brightness = clamp_brightness(brightness);
    Flow {
        repeat: 0,
        end: FlowEnd::default(),
        steps: PARTY_COLORS
            .iter()
            .map(|&rgb| FlowStep::Rgb {
                rgb,
                brightness,
                duration_ms,
            })
            .collect(),
    }
}

/// The party flow's colours, in order (the first repeats at the end so the
/// loop closes smoothly).
const PARTY_COLORS: [Rgb; 7] = [
    Rgb::new(255, 0, 64),
    Rgb::new(255, 128, 0),
    Rgb::new(255, 255, 0),
    Rgb::new(0, 255, 128),
    Rgb::new(0, 128, 255),
    Rgb::new(128, 0, 255),
    Rgb::new(255, 0, 64),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expression_encoding() {
        let flow = Flow {
            repeat: 2,
            end: FlowEnd::Stay,
            steps: vec![
                FlowStep::Rgb {
                    rgb: Rgb::new(255, 0, 64),
                    brightness: 100,
                    duration_ms: 600,
                },
                FlowStep::Ct {
                    kelvin: 1000,
                    brightness: 0,
                    duration_ms: 10,
                },
                FlowStep::Sleep { duration_ms: 500 },
            ],
        };
        assert_eq!(
            flow.expression(),
            "600,1,16711744,100,50,2,1700,1,500,7,0,0"
        );
        assert_eq!(flow.protocol_count(), 6);
        assert_eq!(flow.end.code(), 1);
    }

    #[test]
    fn party_flow_matches_legacy() {
        let flow = party_flow(1200, 70);
        assert_eq!(flow.repeat, 0);
        assert_eq!(flow.protocol_count(), 0);
        assert_eq!(
            flow.expression(),
            "1200,1,16711744,70,1200,1,16744448,70,1200,1,16776960,70,\
             1200,1,65408,70,1200,1,33023,70,1200,1,8388863,70,1200,1,16711744,70"
        );
    }

    #[test]
    fn party_flow_clamps() {
        // (requested ms, requested %, effective ms, effective %)
        let table = [
            (0, 0, 300, 1),
            (299, 1, 300, 1),
            (300, 50, 300, 50),
            (600, 100, 600, 100),
            (5000, 101, 5000, 100),
            (5001, 255, 5000, 100),
            (u32::MAX, 70, 5000, 70),
        ];
        for (ms, pct, want_ms, want_pct) in table {
            let flow = party_flow(ms, pct);
            assert_eq!(flow.steps.len(), 7);
            for step in &flow.steps {
                match *step {
                    FlowStep::Rgb {
                        brightness,
                        duration_ms,
                        ..
                    } => assert_eq!((duration_ms, brightness), (want_ms, want_pct), "{ms} {pct}"),
                    other => panic!("unexpected step {other:?}"),
                }
            }
        }
    }
}
