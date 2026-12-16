//! The circadian (time-of-day) lighting curve.
//!
//! Owner: `feat/domain`.
//!
//! Legacy keyframes (hour, kelvin, brightness %), wrapping at midnight and
//! eased between neighbours with smoothstep:
//! 0:00 2200/6, 5:00 2400/15, 7:00 3200/40, 9:00 4300/75, 12:00 5600/100,
//! 15:00 5000/95, 17:00 4200/70, 19:00 3000/40, 21:00 2600/20, 23:00 2300/8.

use chrono::NaiveTime;

/// Minutes in a day; the curve's x axis runs over `0.0..MINUTES_PER_DAY`.
pub const MINUTES_PER_DAY: f32 = 1440.0;

/// One point on the sampled curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CircadianSample {
    /// Minutes since midnight, `0.0..1440.0`.
    pub minute: f32,
    /// Kelvin.
    pub ct: u16,
    /// Percent.
    pub brightness: u8,
}

/// `(kelvin, brightness %)` for a wall-clock time (second precision).
#[allow(unused_variables)] // stub: remove with the implementation
pub fn circadian_target(time: NaiveTime) -> (u16, u8) {
    todo!("feat/domain")
}

/// [`circadian_target`] for the current local time.
pub fn circadian_now() -> (u16, u8) {
    circadian_target(chrono::Local::now().time())
}

/// `samples` evenly spaced points from 00:00 (inclusive) to 24:00
/// (exclusive), for drawing the curve. `samples == 0` returns an empty vec.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn circadian_curve(samples: usize) -> Vec<CircadianSample> {
    todo!("feat/domain")
}
