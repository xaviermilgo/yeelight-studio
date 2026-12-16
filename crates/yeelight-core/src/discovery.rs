//! Finding the bulb on the LAN.
//!
//! Owner: `feat/lan-client`.
//!
//! [`discover`] tries, in order:
//! 1. SSDP: `M-SEARCH` to `239.255.255.250:1982` with `ST: wifi_bulb`;
//!    the reply headers carry `Location: yeelight://ip:55443`, `name`, `model`.
//! 2. The IP saved in [`crate::Config`], if [`probe`] succeeds.
//! 3. A parallel scan of the local /24 for an open port 55443
//!    (about 64 concurrent probes, [`SCAN_PROBE_TIMEOUT`] each).
//!
//! A bulb found by any layer has its IP saved to the config.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use crate::types::{BulbInfo, Result};

/// SSDP multicast group and port used by Yeelight bulbs.
pub const SSDP_ADDR: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1982);
/// Timeout used by callers that have no better value (UI, `discover_and_connect`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
/// Per-host connect timeout in the /24 scan.
pub const SCAN_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// Run the three discovery layers. `timeout` bounds the SSDP wait; probe and
/// scan use their own short timeouts, so the worst case is roughly
/// `timeout + 1 s + a few seconds of scan`.
///
/// `Ok(None)` when nothing is found. `Err` only for local failures that make
/// every layer impossible (for example, no IPv4 socket can be created).
#[allow(unused_variables)] // stub: remove with the implementation
pub fn discover(timeout: Duration) -> Result<Option<BulbInfo>> {
    todo!("feat/lan-client")
}

/// Layer 1 alone: every distinct bulb that answers SSDP within `timeout`.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn ssdp_search(timeout: Duration) -> Result<Vec<BulbInfo>> {
    todo!("feat/lan-client")
}

/// Parse one SSDP response (a `HTTP/1.1 200 OK` header block). `None` if it
/// is not a Yeelight response or has no usable `Location`. Missing `name`
/// becomes [`crate::DEFAULT_BULB_NAME`]; missing `model` becomes `""`.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn parse_ssdp_response(response: &str) -> Option<BulbInfo> {
    todo!("feat/lan-client")
}

/// Layer 3 alone: the first host on the local /24 with port 55443 open.
pub fn scan_subnet() -> Option<Ipv4Addr> {
    todo!("feat/lan-client")
}

/// True if a TCP connection to `ip:55443` succeeds within `timeout`.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn probe(ip: Ipv4Addr, timeout: Duration) -> bool {
    todo!("feat/lan-client")
}

/// This machine's primary IPv4 address (the source address of the default
/// route), without sending any packets.
pub fn local_ipv4() -> Option<Ipv4Addr> {
    todo!("feat/lan-client")
}
