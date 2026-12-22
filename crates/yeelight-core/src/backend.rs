//! The [`LightBackend`] trait every frontend talks to, plus [`MockBulb`], an
//! in-memory backend for tests and demo mode.
//!
//! Owner: complete in the skeleton (no feature branch).

use std::collections::VecDeque;
use std::net::Ipv4Addr;

use crate::flow::Flow;
use crate::types::{
    clamp_brightness, clamp_ct, ColorMode, Error, LightState, Power, Result, Rgb, Scene,
    SceneColor, HUE_MAX, SAT_MAX,
};

/// A controllable light. Implemented by [`crate::LanBulb`] (the real bulb)
/// and [`MockBulb`]; the UI and CLI are written against this trait only.
///
/// Contract for implementors:
/// * Out-of-range arguments are clamped, never rejected
///   (brightness `1..=100`, kelvin `1700..=6500`, hue `0..=359`, sat `0..=100`).
/// * `set_brightness`, `set_ct`, `set_rgb`, `set_hsv` leave the light **on**,
///   turning it on first if needed, and end any running flow.
/// * `stop_flow` returns `Ok(())` when no flow is running.
/// * `state` never returns `Power::Unknown` on success; an unreachable bulb is
///   an `Err` (typically [`Error::Unreachable`]).
pub trait LightBackend: Send {
    /// Read the current state from the light.
    fn state(&mut self) -> Result<LightState>;

    /// What the light has announced by itself since the last call or
    /// [`state`](Self::state) read: the whole state with the changes in it,
    /// or `None` if nothing changed. Never sends anything and never waits.
    ///
    /// `Err` once when the light turns out to have hung up; the next
    /// command or read reconnects. Announcements start after the first
    /// `state` read on a connection.
    fn pushed(&mut self) -> Result<Option<LightState>>;

    fn set_power(&mut self, on: bool) -> Result<()>;

    /// Flip power based on a fresh [`state`](Self::state) read.
    fn toggle(&mut self) -> Result<()> {
        let on = self.state()?.is_on();
        self.set_power(!on)
    }

    /// Percent, clamped to `1..=100`.
    fn set_brightness(&mut self, pct: u8) -> Result<()>;

    /// Kelvin, clamped to `1700..=6500`.
    fn set_ct(&mut self, kelvin: u16) -> Result<()>;

    fn set_rgb(&mut self, rgb: Rgb) -> Result<()>;

    /// Hue in degrees (`0..=359`), saturation in percent (`0..=100`).
    fn set_hsv(&mut self, hue: u16, sat: u8) -> Result<()>;

    /// Stop any flow, turn on, set the scene's colour, then its brightness
    /// (in that order, as the legacy app did).
    fn apply_scene(&mut self, scene: &Scene) -> Result<()> {
        self.stop_flow()?;
        self.set_power(true)?;
        match scene.kind {
            SceneColor::Ct(kelvin) => self.set_ct(kelvin)?,
            SceneColor::Rgb(rgb) => self.set_rgb(rgb)?,
        }
        self.set_brightness(scene.brightness)
    }

    /// Turn the light on and start `flow` on the bulb.
    fn start_flow(&mut self, flow: &Flow) -> Result<()>;

    /// Stop a running flow (the light keeps its current output).
    fn stop_flow(&mut self) -> Result<()>;
}

impl<B: LightBackend + ?Sized> LightBackend for Box<B> {
    fn state(&mut self) -> Result<LightState> {
        (**self).state()
    }
    fn pushed(&mut self) -> Result<Option<LightState>> {
        (**self).pushed()
    }
    fn set_power(&mut self, on: bool) -> Result<()> {
        (**self).set_power(on)
    }
    fn toggle(&mut self) -> Result<()> {
        (**self).toggle()
    }
    fn set_brightness(&mut self, pct: u8) -> Result<()> {
        (**self).set_brightness(pct)
    }
    fn set_ct(&mut self, kelvin: u16) -> Result<()> {
        (**self).set_ct(kelvin)
    }
    fn set_rgb(&mut self, rgb: Rgb) -> Result<()> {
        (**self).set_rgb(rgb)
    }
    fn set_hsv(&mut self, hue: u16, sat: u8) -> Result<()> {
        (**self).set_hsv(hue, sat)
    }
    fn apply_scene(&mut self, scene: &Scene) -> Result<()> {
        (**self).apply_scene(scene)
    }
    fn start_flow(&mut self, flow: &Flow) -> Result<()> {
        (**self).start_flow(flow)
    }
    fn stop_flow(&mut self) -> Result<()> {
        (**self).stop_flow()
    }
}

/// A call recorded by [`MockBulb`], with arguments after clamping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockCall {
    State,
    SetPower(bool),
    SetBrightness(u8),
    SetCt(u16),
    SetRgb(Rgb),
    SetHsv(u16, u8),
    StartFlow(Flow),
    StopFlow,
}

/// In-memory [`LightBackend`] that follows the trait contract, records every
/// call, and can simulate an unreachable bulb.
#[derive(Debug, Clone)]
pub struct MockBulb {
    /// What `state()` returns (with `power` never `Unknown`).
    pub state: LightState,
    /// Every call in order, including `State` reads.
    pub calls: Vec<MockCall>,
    /// When true, every method fails with `Error::Unreachable(ip)` and
    /// nothing changes (the failed call is still recorded).
    pub unreachable: bool,
    /// Changes made by someone else, announced one per `pushed()` call.
    pub announce: VecDeque<LightState>,
    pub ip: Ipv4Addr,
}

impl MockBulb {
    /// Off, 50 %, 4000 K, white, temperature mode, named "Mock bulb",
    /// at 127.0.0.1.
    pub fn new() -> Self {
        Self {
            state: LightState {
                power: Power::Off,
                name: Some("Mock bulb".to_owned()),
                ..LightState::unknown()
            },
            calls: Vec::new(),
            unreachable: false,
            announce: VecDeque::new(),
            ip: Ipv4Addr::LOCALHOST,
        }
    }

    fn record(&mut self, call: MockCall) -> Result<()> {
        self.calls.push(call);
        if self.unreachable {
            Err(Error::Unreachable(self.ip))
        } else {
            Ok(())
        }
    }

    fn write(&mut self, call: MockCall) -> Result<()> {
        self.record(call)?;
        self.state.power = Power::On;
        self.state.flowing = false;
        Ok(())
    }
}

impl Default for MockBulb {
    fn default() -> Self {
        Self::new()
    }
}

impl LightBackend for MockBulb {
    fn state(&mut self) -> Result<LightState> {
        self.record(MockCall::State)?;
        Ok(self.state.clone())
    }

    /// Not recorded in `calls`: it costs a light nothing.
    fn pushed(&mut self) -> Result<Option<LightState>> {
        let news = self.announce.pop_front();
        if let Some(state) = &news {
            self.state = state.clone();
        }
        Ok(news)
    }

    fn set_power(&mut self, on: bool) -> Result<()> {
        self.record(MockCall::SetPower(on))?;
        self.state.power = if on { Power::On } else { Power::Off };
        if !on {
            self.state.flowing = false;
        }
        Ok(())
    }

    fn set_brightness(&mut self, pct: u8) -> Result<()> {
        let pct = clamp_brightness(pct);
        self.write(MockCall::SetBrightness(pct))?;
        self.state.brightness = pct;
        Ok(())
    }

    fn set_ct(&mut self, kelvin: u16) -> Result<()> {
        let kelvin = clamp_ct(kelvin);
        self.write(MockCall::SetCt(kelvin))?;
        self.state.ct = kelvin;
        self.state.color_mode = ColorMode::Temperature;
        Ok(())
    }

    fn set_rgb(&mut self, rgb: Rgb) -> Result<()> {
        self.write(MockCall::SetRgb(rgb))?;
        self.state.rgb = rgb;
        self.state.color_mode = ColorMode::Rgb;
        Ok(())
    }

    fn set_hsv(&mut self, hue: u16, sat: u8) -> Result<()> {
        let (hue, sat) = (hue.min(HUE_MAX), sat.min(SAT_MAX));
        self.write(MockCall::SetHsv(hue, sat))?;
        self.state.rgb = Rgb::from_hsv(hue, sat);
        self.state.color_mode = ColorMode::Hsv;
        Ok(())
    }

    fn start_flow(&mut self, flow: &Flow) -> Result<()> {
        self.record(MockCall::StartFlow(flow.clone()))?;
        self.state.power = Power::On;
        self.state.flowing = true;
        Ok(())
    }

    fn stop_flow(&mut self) -> Result<()> {
        self.record(MockCall::StopFlow)?;
        self.state.flowing = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_applies_in_order() {
        let mut bulb = MockBulb::new();
        bulb.apply_scene(&Scene::rgb("x", Rgb::new(10, 20, 30), 42))
            .unwrap();
        assert_eq!(
            bulb.calls,
            vec![
                MockCall::StopFlow,
                MockCall::SetPower(true),
                MockCall::SetRgb(Rgb::new(10, 20, 30)),
                MockCall::SetBrightness(42),
            ]
        );
        assert!(bulb.state.is_on());
        assert_eq!(bulb.state.color_mode, ColorMode::Rgb);
    }

    #[test]
    fn toggle_reads_then_flips_through_a_box() {
        let mut bulb: Box<dyn LightBackend> = Box::new(MockBulb::new());
        bulb.toggle().unwrap();
        assert!(bulb.state().unwrap().is_on());
        bulb.toggle().unwrap();
        assert!(!bulb.state().unwrap().is_on());
    }

    #[test]
    fn setters_clamp_and_power_on() {
        let mut bulb = MockBulb::new();
        bulb.set_brightness(0).unwrap();
        bulb.set_ct(9000).unwrap();
        assert_eq!(bulb.state.brightness, 1);
        assert_eq!(bulb.state.ct, 6500);
        assert!(bulb.state.is_on());
    }

    #[test]
    fn unreachable_fails_without_changing_state() {
        let mut bulb = MockBulb::new();
        bulb.unreachable = true;
        assert!(matches!(bulb.set_power(true), Err(Error::Unreachable(_))));
        assert!(matches!(bulb.state(), Err(Error::Unreachable(_))));
        assert!(!bulb.state.is_on());
    }
}
