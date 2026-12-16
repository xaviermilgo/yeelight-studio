//! Thin wrappers over NetworkManager's `nmcli` and iproute2's `ip`, run as
//! the current user. Command runners return `Error::Command` when the
//! program is missing, times out, or exits non-zero.
//!
//! Owner: `feat/provisioning`.
//!
//! The `parse_*` functions are pure, so they can be unit-tested against
//! captured output. `nmcli -t` escapes `:` and `\` inside fields as `\:` and
//! `\\`; parsers must unescape.

use std::net::Ipv4Addr;
use std::time::Duration;

use crate::types::Result;

/// Default timeout for an `nmcli` invocation.
pub const NMCLI_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for `nmcli device wifi connect`.
pub const WIFI_CONNECT_TIMEOUT: Duration = Duration::from_secs(45);

/// True for a Yeelight pairing AP: starts with `yeelink-` or contains
/// `yeelight` (case-insensitive).
#[allow(unused_variables)] // stub: remove with the implementation
pub fn is_bulb_ap(ssid: &str) -> bool {
    todo!("feat/provisioning")
}

/// Visible SSIDs (`nmcli -t -f SSID,SIGNAL device wifi list`), non-empty,
/// in nmcli's order.
pub fn wifi_ssids() -> Result<Vec<String>> {
    todo!("feat/provisioning")
}

/// The first visible SSID for which [`is_bulb_ap`] holds.
pub fn find_bulb_ap() -> Result<Option<String>> {
    todo!("feat/provisioning")
}

/// SSID this machine is currently joined to
/// (`nmcli -t -f ACTIVE,SSID device wifi list`).
pub fn current_ssid() -> Result<Option<String>> {
    todo!("feat/provisioning")
}

/// Name of the active NetworkManager Wi-Fi connection profile
/// (`nmcli -t -f NAME,TYPE connection show --active`).
pub fn active_wifi_connection() -> Result<Option<String>> {
    todo!("feat/provisioning")
}

/// Saved PSK of a connection profile
/// (`nmcli -s -g 802-11-wireless-security.psk connection show <name>`).
/// `Ok(None)` when empty or not revealed.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn connection_psk(connection: &str) -> Result<Option<String>> {
    todo!("feat/provisioning")
}

/// `nmcli device wifi connect <ssid>` with `timeout`.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn connect_wifi(ssid: &str, timeout: Duration) -> Result<()> {
    todo!("feat/provisioning")
}

/// Default IPv4 gateway (`ip -4 route show default`).
pub fn gateway_ip() -> Result<Option<Ipv4Addr>> {
    todo!("feat/provisioning")
}

/// Parse `SSID:SIGNAL` lines into SSIDs (unescaped, empty ones dropped).
#[allow(unused_variables)] // stub: remove with the implementation
pub fn parse_ssid_list(output: &str) -> Vec<String> {
    todo!("feat/provisioning")
}

/// Parse `ACTIVE:SSID` lines; the SSID of the first `yes:` line.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn parse_active_ssid(output: &str) -> Option<String> {
    todo!("feat/provisioning")
}

/// Parse `NAME:TYPE` lines; the name of the first wireless profile.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn parse_active_wifi_connection(output: &str) -> Option<String> {
    todo!("feat/provisioning")
}

/// Parse `default via A.B.C.D ...`.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn parse_default_gateway(output: &str) -> Option<Ipv4Addr> {
    todo!("feat/provisioning")
}
