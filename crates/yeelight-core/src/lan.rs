//! The real bulb: Yeelight LAN protocol over TCP 55443.
//!
//! Owner: `feat/lan-client`.
//!
//! Protocol: newline-terminated JSON requests
//! `{"id":N,"method":"set_bright","params":[50,"smooth",600]}\r\n`, answered by
//! `{"id":N,"result":["ok"]}` or `{"id":N,"error":{"code":-1,"message":"..."}}`
//! (mapped to [`crate::Error::Bulb`]). The bulb also pushes unsolicited
//! `{"method":"props",...}` notifications, which must be skipped while
//! waiting for a reply. State reads use `get_prop` with
//! `power, bright, ct, rgb, hue, sat, color_mode, flowing, name`.
//!
//! Behaviour required by the contract:
//! * Writes use the `"smooth"` effect with [`LanBulb::transition_ms`]
//!   (default [`DEFAULT_TRANSITION_MS`]); `0` means `"sudden"`.
//! * On an I/O failure, reconnect once and retry the command once.
//! * `state()` first runs [`crate::discovery::probe`] with
//!   [`STATE_PROBE_TIMEOUT`]; failure returns `Error::Unreachable` fast
//!   instead of waiting out the socket timeout.
//! * Setters turn the light on first when it is off (the bulb rejects them
//!   otherwise), per the [`LightBackend`] contract.

use std::net::Ipv4Addr;
use std::time::Duration;

use crate::backend::LightBackend;
use crate::flow::Flow;
use crate::types::{BulbInfo, LightState, Result, Rgb};

/// The Yeelight LAN control port.
pub const LAN_PORT: u16 = 55443;
/// Default smooth-transition length for writes.
pub const DEFAULT_TRANSITION_MS: u32 = 600;
/// Shortest smooth transition the bulb accepts; shorter values are raised.
pub const MIN_TRANSITION_MS: u32 = 30;
/// TCP connect timeout for [`LanBulb::connect`] and reconnects.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Read/write timeout for one request/response round trip.
pub const IO_TIMEOUT: Duration = Duration::from_secs(3);
/// Reachability probe run before each `state()` read.
pub const STATE_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// A connected Yeelight bulb. Not `Clone`: it owns the TCP connection.
#[derive(Debug)]
pub struct LanBulb {
    // feat/lan-client: extend these private fields freely.
    info: BulbInfo,
    transition_ms: u32,
}

impl LanBulb {
    /// Open a TCP connection to `ip:55443` (timeout [`CONNECT_TIMEOUT`]) and
    /// record `ip` in the saved config. Does not read state.
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn connect(ip: Ipv4Addr) -> Result<LanBulb> {
        todo!("feat/lan-client")
    }

    /// [`crate::discovery::discover`] with
    /// [`crate::discovery::DEFAULT_TIMEOUT`], then [`LanBulb::connect`],
    /// keeping the discovered name/model in [`LanBulb::info`].
    /// `Err(Error::NotFound)` when discovery finds nothing.
    pub fn discover_and_connect() -> Result<LanBulb> {
        todo!("feat/lan-client")
    }

    /// Address, name and model. The name is updated from the bulb's `name`
    /// property after each successful `state()` read.
    pub fn info(&self) -> &BulbInfo {
        &self.info
    }

    pub fn ip(&self) -> Ipv4Addr {
        self.info.ip
    }

    /// Smooth-transition length used for writes; `0` = sudden.
    pub fn transition_ms(&self) -> u32 {
        self.transition_ms
    }

    /// Change the transition length (non-zero values below
    /// [`MIN_TRANSITION_MS`] are raised to it).
    pub fn set_transition_ms(&mut self, ms: u32) {
        self.transition_ms = if ms == 0 {
            0
        } else {
            ms.max(MIN_TRANSITION_MS)
        };
    }
}

#[allow(unused_variables)] // stub: remove with the implementation
impl LightBackend for LanBulb {
    fn state(&mut self) -> Result<LightState> {
        todo!("feat/lan-client")
    }

    fn set_power(&mut self, on: bool) -> Result<()> {
        todo!("feat/lan-client")
    }

    fn set_brightness(&mut self, pct: u8) -> Result<()> {
        todo!("feat/lan-client")
    }

    fn set_ct(&mut self, kelvin: u16) -> Result<()> {
        todo!("feat/lan-client")
    }

    fn set_rgb(&mut self, rgb: Rgb) -> Result<()> {
        todo!("feat/lan-client")
    }

    fn set_hsv(&mut self, hue: u16, sat: u8) -> Result<()> {
        todo!("feat/lan-client")
    }

    fn start_flow(&mut self, flow: &Flow) -> Result<()> {
        todo!("feat/lan-client")
    }

    fn stop_flow(&mut self) -> Result<()> {
        todo!("feat/lan-client")
    }
}
