//! Connection lifecycle: classify the bulb's situation, put a factory-reset
//! bulb onto this machine's Wi-Fi (MiIO), and connect over the LAN.
//!
//! Owner: `feat/provisioning`.
//!
//! Every function here blocks (seconds to minutes) and is meant to run on a
//! worker thread. Human-readable progress lines are streamed through
//! `progress`, which may be called any number of times, including zero.

pub mod miio;
pub mod nmcli;

use std::net::Ipv4Addr;
use std::time::Duration;

use crate::lan::LanBulb;
use crate::types::{BulbInfo, LightState, Result};

/// Attempts made by [`wait_and_connect`] before giving up.
pub const WAIT_TRIES: u32 = 10;
/// Pause between [`wait_and_connect`] attempts.
pub const WAIT_DELAY: Duration = Duration::from_secs(3);
/// After this long, [`provision`] forces a reconnect to the original Wi-Fi
/// even if a step hangs.
pub const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(180);

/// Where the bulb is, as far as we can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedState {
    /// Found on the LAN (by [`crate::discovery::discover`]).
    Connected(BulbInfo),
    /// Not on the LAN, but its pairing access point (`yeelink-light-*`) is
    /// visible: it needs provisioning.
    ApMode { ssid: String },
    /// Not found anywhere, but an IP is saved from a previous session (bulb
    /// off, or on another network).
    Lost { ip: Ipv4Addr },
    /// Nothing found and nothing saved.
    NotFound,
}

/// The Wi-Fi this machine is on, for one-click provisioning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiCreds {
    pub ssid: String,
    /// `None` when NetworkManager would not reveal the saved PSK (keyring or
    /// polkit refusal, or an open network); the UI then asks for it.
    pub password: Option<String>,
}

/// What [`provision`] did, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionOutcome {
    /// The bulb's pairing AP SSID that was joined.
    pub ap_ssid: String,
    /// The bulb's address on its own AP (usually `192.168.4.1`).
    pub gateway: Ipv4Addr,
    /// The Wi-Fi the bulb was told to join.
    pub ssid: String,
}

/// Classify the bulb: LAN discovery first, then a Wi-Fi scan for its pairing
/// AP, then the saved IP. Errors only when discovery itself errors; a
/// missing `nmcli` is reported through `progress` and the AP check skipped.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn detect_state(progress: &mut dyn FnMut(&str)) -> Result<DetectedState> {
    todo!("feat/provisioning")
}

/// The SSID and saved password of the Wi-Fi this machine is connected to.
/// `Ok(None)` when not on Wi-Fi or when connected to a bulb's pairing AP.
/// `Err` when `nmcli` cannot be run.
pub fn current_wifi_creds() -> Result<Option<WifiCreds>> {
    todo!("feat/provisioning")
}

/// One-shot provisioning, mirroring the legacy `setup.sh` flow:
/// find the bulb AP → remember the current Wi-Fi → join the AP → MiIO
/// handshake, `set_ps cfg_lan_ctrl 1`, then `miIO.config_router` exactly
/// once → rejoin the original Wi-Fi (always, via a guard, plus a
/// [`WATCHDOG_TIMEOUT`] watchdog) → save `ssid` to the config.
///
/// Errors with [`crate::Error::Provision`] (user-facing message) when no AP
/// is visible or a step fails; the original Wi-Fi is restored either way.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn provision(
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<ProvisionOutcome> {
    todo!("feat/provisioning")
}

/// Connect to the bulb and verify with a real state read. With `ip`, connect
/// there directly; with `None`, discover first. Errors with
/// [`crate::Error::NotFound`] when discovery fails, or the read's error
/// (for example LAN control still disabled).
#[allow(unused_variables)] // stub: remove with the implementation
pub fn connect_and_verify(
    ip: Option<Ipv4Addr>,
    progress: &mut dyn FnMut(&str),
) -> Result<(LanBulb, LightState)> {
    todo!("feat/provisioning")
}

/// After [`provision`]: poll discovery up to [`WAIT_TRIES`] times,
/// [`WAIT_DELAY`] apart, until the bulb rejoins the LAN, then
/// [`connect_and_verify`] it. [`crate::Error::NotFound`] if it never appears.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn wait_and_connect(progress: &mut dyn FnMut(&str)) -> Result<(LanBulb, LightState)> {
    todo!("feat/provisioning")
}
