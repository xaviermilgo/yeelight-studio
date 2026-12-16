//! The circadian (time-of-day) lighting curve.
//!
//! Owner: `feat/domain`.
//!
//! Legacy keyframes (hour, kelvin, brightness %), wrapping at midnight and
//! eased between neighbours with smoothstep:
//! 0:00 2200/6, 5:00 2400/15, 7:00 3200/40, 9:00 4300/75, 12:00 5600/100,
//! 15:00 5000/95, 17:00 4200/70, 19:00 3000/40, 21:00 2600/20, 23:00 2300/8.

use chrono::{NaiveTime, Timelike};

/// Minutes in a day; the curve's x axis runs over `0.0..MINUTES_PER_DAY`.
pub const MINUTES_PER_DAY: f32 = 1440.0;

/// Keyframes `(hour, kelvin, brightness %)`, as in the legacy app.
const KEYFRAMES: [(f64, f64, f64); 10] = [
    (0.0, 2200.0, 6.0),
    (5.0, 2400.0, 15.0),
    (7.0, 3200.0, 40.0),
    (9.0, 4300.0, 75.0),
    (12.0, 5600.0, 100.0),
    (15.0, 5000.0, 95.0),
    (17.0, 4200.0, 70.0),
    (19.0, 3000.0, 40.0),
    (21.0, 2600.0, 20.0),
    (23.0, 2300.0, 8.0),
];

fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The curve at `minutes` since midnight (wrapped into `0..1440`).
///
/// Mirrors the legacy loop: the first segment whose closed interval contains
/// the minute wins, values are rounded half-to-even like Python's `round`.
fn target_at_minutes(minutes: f64) -> (u16, u8) {
    let minutes = minutes.rem_euclid(f64::from(MINUTES_PER_DAY));
    let first = KEYFRAMES[0];
    let wrapped = (first.0 + 24.0, first.1, first.2);
    let points = KEYFRAMES.iter().copied().chain(std::iter::once(wrapped));
    let next = KEYFRAMES
        .iter()
        .copied()
        .skip(1)
        .chain(std::iter::once(wrapped));
    for ((h0, ct0, b0), (h1, ct1, b1)) in points.zip(next) {
        let (m0, m1) = (h0 * 60.0, h1 * 60.0);
        if (m0..=m1).contains(&minutes) {
            let f = smoothstep((minutes - m0) / (m1 - m0).max(1e-6));
            let ct = (ct0 + (ct1 - ct0) * f).round_ties_even();
            let br = (b0 + (b1 - b0) * f).round_ties_even();
            return (ct as u16, br as u8);
        }
    }
    // Unreachable for wrapped input; the legacy fallback.
    (2700, 50)
}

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
pub fn circadian_target(time: NaiveTime) -> (u16, u8) {
    let minutes =
        f64::from(time.hour()) * 60.0 + f64::from(time.minute()) + f64::from(time.second()) / 60.0;
    target_at_minutes(minutes)
}

/// [`circadian_target`] for the current local time.
pub fn circadian_now() -> (u16, u8) {
    circadian_target(chrono::Local::now().time())
}

/// `samples` evenly spaced points from 00:00 (inclusive) to 24:00
/// (exclusive), for drawing the curve. `samples == 0` returns an empty vec.
pub fn circadian_curve(samples: usize) -> Vec<CircadianSample> {
    (0..samples)
        .map(|i| {
            let minute = i as f64 * f64::from(MINUTES_PER_DAY) / samples as f64;
            let (ct, brightness) = target_at_minutes(minute);
            CircadianSample {
                minute: minute as f32,
                ct,
                brightness,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: u32, m: u32, s: u32) -> (u16, u8) {
        circadian_target(NaiveTime::from_hms_opt(h, m, s).unwrap())
    }

    #[test]
    fn matches_legacy_curve() {
        // Expected values computed with the legacy Python `circadian_target`
        // (note half-to-even rounding, e.g. 10.5 -> 10 and 57.5 -> 58).
        let table = [
            // control points
            ((0, 0, 0), (2200, 6)),
            ((5, 0, 0), (2400, 15)),
            ((7, 0, 0), (3200, 40)),
            ((9, 0, 0), (4300, 75)),
            ((12, 0, 0), (5600, 100)),
            ((15, 0, 0), (5000, 95)),
            ((17, 0, 0), (4200, 70)),
            ((19, 0, 0), (3000, 40)),
            ((21, 0, 0), (2600, 20)),
            ((23, 0, 0), (2300, 8)),
            // midway between neighbours
            ((2, 30, 0), (2300, 10)),
            ((6, 0, 0), (2800, 28)),
            ((8, 0, 0), (3750, 58)),
            ((10, 30, 0), (4950, 88)),
            ((13, 30, 0), (5300, 98)),
            ((16, 0, 0), (4600, 82)),
            ((18, 0, 0), (3600, 55)),
            ((20, 0, 0), (2800, 30)),
            ((22, 0, 0), (2450, 14)),
            // across midnight
            ((23, 30, 0), (2250, 7)),
            ((23, 59, 59), (2200, 6)),
            ((0, 0, 1), (2200, 6)),
            // arbitrary, with seconds
            ((3, 17, 42), (2346, 13)),
            ((14, 5, 30), (5132, 96)),
        ];
        for ((h, m, s), want) in table {
            assert_eq!(at(h, m, s), want, "{h:02}:{m:02}:{s:02}");
        }
    }

    #[test]
    fn curve_sampling() {
        assert!(circadian_curve(0).is_empty());
        let curve = circadian_curve(48);
        assert_eq!(curve.len(), 48);
        assert_eq!(curve[0].minute, 0.0);
        assert_eq!((curve[0].ct, curve[0].brightness), (2200, 6));
        assert_eq!(curve[1].minute, 30.0);
        assert_eq!(curve[24].minute, 720.0);
        assert_eq!((curve[24].ct, curve[24].brightness), (5600, 100));
        assert_eq!(curve[47].minute, 1410.0);
        assert_eq!((curve[47].ct, curve[47].brightness), (2250, 7));
        assert!(curve.windows(2).all(|w| w[0].minute < w[1].minute));
        assert_eq!(circadian_curve(1).len(), 1);
    }
}
