//! A minimal MiIO (Xiaomi UDP 54321) client: enough to read the token from
//! a bulb in pairing mode and send it two commands.
//!
//! Owner: `feat/provisioning`.
//!
//! Packet: 32-byte header (magic `0x2131`, length, unknown `0`, device id,
//! stamp, 16-byte checksum) + AES-128-CBC/PKCS#7 payload. Key = MD5(token),
//! IV = MD5(key ‖ token). Checksum = MD5(header with token in the checksum
//! field ‖ payload). The handshake is a header-only packet of `0xFF`s; the
//! reply's checksum field *is* the token while the bulb is unprovisioned.

use std::net::{Ipv4Addr, UdpSocket};
use std::time::Duration;

use serde_json::Value;

use crate::types::Result;

/// MiIO UDP port.
pub const MIIO_PORT: u16 = 54321;
/// Address of a bulb on its own pairing AP when no gateway is found.
pub const DEFAULT_AP_GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
/// Per-packet receive timeout.
pub const MIIO_TIMEOUT: Duration = Duration::from_secs(5);
/// Handshake attempts before [`provision_bulb`] gives up (2 s apart).
pub const HANDSHAKE_ATTEMPTS: u32 = 7;

/// A device's 16-byte MiIO token.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token(pub [u8; 16]);

impl Token {
    /// Lowercase hex, as other MiIO tools print it.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Token({})", self.to_hex())
    }
}

/// An open MiIO session with one device.
#[derive(Debug)]
pub struct MiioClient {
    // feat/provisioning: extend these private fields freely
    // (device id, stamp/time offset, message id counter...).
    #[allow(dead_code)] // stub: read by the implementation
    socket: UdpSocket,
    #[allow(dead_code)] // stub: read by the implementation
    token: Option<Token>,
}

impl MiioClient {
    /// Bind a UDP socket aimed at `ip:54321` with the given receive timeout.
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn new(ip: Ipv4Addr, timeout: Duration) -> Result<MiioClient> {
        todo!("feat/provisioning")
    }

    /// Send a hello packet, learn device id and stamp, and store and return
    /// the token from the reply.
    pub fn handshake(&mut self) -> Result<Token> {
        todo!("feat/provisioning")
    }

    /// Send `{"id": N, "method": method, "params": params}` and return the
    /// reply's `"result"` (or `Error::Miio` for an `"error"` reply).
    /// Requires a prior [`MiioClient::handshake`].
    #[allow(unused_variables)] // stub: remove with the implementation
    pub fn send(&mut self, method: &str, params: Value) -> Result<Value> {
        todo!("feat/provisioning")
    }
}

/// AES-128-CBC encrypt a payload with the token-derived key and IV.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn encrypt(token: &Token, plaintext: &[u8]) -> Vec<u8> {
    todo!("feat/provisioning")
}

/// Inverse of [`encrypt`]; `Error::Miio` on bad length or padding.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn decrypt(token: &Token, ciphertext: &[u8]) -> Result<Vec<u8>> {
    todo!("feat/provisioning")
}

/// MiIO "ok" arrives as `0`, `"ok"`, `["ok"]`, `{"result": 0}`, `null`...
/// True for all of those (lists: every element ok).
#[allow(unused_variables)] // stub: remove with the implementation
pub fn is_ok(result: &Value) -> bool {
    todo!("feat/provisioning")
}

/// The provisioning sequence against a bulb in AP mode at `gateway`:
/// handshake (up to [`HANDSHAKE_ATTEMPTS`]), `set_ps ["cfg_lan_ctrl","1"]`,
/// wait 1 s, then `miIO.config_router {"ssid","passwd"}` exactly once
/// (a repeat scrambles the token). Errors if the handshake never succeeds or
/// `config_router` is not ok.
#[allow(unused_variables)] // stub: remove with the implementation
pub fn provision_bulb(
    gateway: Ipv4Addr,
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    todo!("feat/provisioning")
}
