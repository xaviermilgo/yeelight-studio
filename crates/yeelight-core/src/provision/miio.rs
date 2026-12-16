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
//!
//! These details follow python-miio (`miio/protocol.py`,
//! `miio/miioprotocol.py`), which the legacy app used; the unit tests below
//! pin them against vectors produced by that library. Two python-miio
//! conventions are kept on purpose: the JSON request is followed by one NUL
//! byte before encryption, and the stamp sent is the device's stamp plus the
//! time elapsed since it was learned (python-miio sends device stamp + 1 s
//! and refreshes it from every reply; we do the same refresh).
//!
//! Unlike python-miio, [`MiioClient::send`] never retransmits a command on
//! its own: `miIO.config_router` must reach the bulb at most once.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use md5::{Digest, Md5};
use serde_json::{json, Value};

use crate::types::{Error, Result};

/// MiIO UDP port.
pub const MIIO_PORT: u16 = 54321;
/// Address of a bulb on its own pairing AP when no gateway is found.
pub const DEFAULT_AP_GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
/// Per-packet receive timeout.
pub const MIIO_TIMEOUT: Duration = Duration::from_secs(5);
/// Handshake attempts before [`provision_bulb`] gives up (2 s apart).
pub const HANDSHAKE_ATTEMPTS: u32 = 7;

/// Length of the fixed packet header.
const HEADER_LEN: usize = 32;
/// First two bytes of every MiIO packet.
const MAGIC: u16 = 0x2131;
/// Largest datagram we expect from a bulb.
const MAX_PACKET: usize = 4096;
/// Hello packets sent per handshake (python-miio sends three as well; UDP
/// on a weak pairing AP loses packets).
const HELLO_COPIES: usize = 3;
/// Message ids run `1..=MAX_MESSAGE_ID` and then wrap, as in python-miio.
const MAX_MESSAGE_ID: u32 = 9998;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

/// A device's 16-byte MiIO token.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token(pub [u8; 16]);

impl Token {
    /// Lowercase hex, as other MiIO tools print it.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Redacted: the token is the device's only secret, and `Debug` output ends
/// up in logs. Use [`Token::to_hex`] when the value is really wanted.
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

// ---------------------------------------------------------------------------
// Packet format
// ---------------------------------------------------------------------------

/// The 32-byte MiIO header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    /// Total packet length, header included.
    length: u16,
    unknown: u32,
    device_id: u32,
    stamp: u32,
    checksum: [u8; 16],
}

impl Header {
    fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0..2].copy_from_slice(&MAGIC.to_be_bytes());
        out[2..4].copy_from_slice(&self.length.to_be_bytes());
        out[4..8].copy_from_slice(&self.unknown.to_be_bytes());
        out[8..12].copy_from_slice(&self.device_id.to_be_bytes());
        out[12..16].copy_from_slice(&self.stamp.to_be_bytes());
        out[16..32].copy_from_slice(&self.checksum);
        out
    }

    /// Parse the header of a received datagram, checking the magic and that
    /// the length field matches the datagram size.
    fn decode(packet: &[u8]) -> Result<Header> {
        if packet.len() < HEADER_LEN {
            return Err(Error::Miio(format!(
                "packet too short ({} bytes)",
                packet.len()
            )));
        }
        let be16 = |i: usize| u16::from_be_bytes([packet[i], packet[i + 1]]);
        let be32 =
            |i: usize| u32::from_be_bytes([packet[i], packet[i + 1], packet[i + 2], packet[i + 3]]);
        if be16(0) != MAGIC {
            return Err(Error::Miio(format!("bad magic {:#06x}", be16(0))));
        }
        let length = be16(2);
        if usize::from(length) != packet.len() {
            return Err(Error::Miio(format!(
                "length field says {length} bytes but the packet has {}",
                packet.len()
            )));
        }
        let mut checksum = [0u8; 16];
        checksum.copy_from_slice(&packet[16..32]);
        Ok(Header {
            length,
            unknown: be32(4),
            device_id: be32(8),
            stamp: be32(12),
            checksum,
        })
    }
}

/// The handshake ("hello") packet: magic, length 32, every other byte `0xFF`.
fn hello_packet() -> [u8; HEADER_LEN] {
    Header {
        length: HEADER_LEN as u16,
        unknown: u32::MAX,
        device_id: u32::MAX,
        stamp: u32::MAX,
        checksum: [0xFF; 16],
    }
    .encode()
}

fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut hasher = Md5::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// Key = MD5(token), IV = MD5(key ‖ token).
fn key_iv(token: &Token) -> ([u8; 16], [u8; 16]) {
    let key = md5(&[&token.0]);
    let iv = md5(&[&key, &token.0]);
    (key, iv)
}

/// MD5 over the header with the token in the checksum field, then the payload.
fn packet_checksum(header: &Header, token: &Token, payload: &[u8]) -> [u8; 16] {
    let encoded = header.encode();
    md5(&[&encoded[..16], &token.0, payload])
}

/// Encrypt `plaintext` and wrap it in a checksummed packet.
fn build_packet(token: &Token, device_id: u32, stamp: u32, plaintext: &[u8]) -> Result<Vec<u8>> {
    let payload = encrypt(token, plaintext);
    let length = u16::try_from(HEADER_LEN + payload.len())
        .map_err(|_| Error::Miio("request too large for one MiIO packet".into()))?;
    let mut header = Header {
        length,
        unknown: 0,
        device_id,
        stamp,
        checksum: [0; 16],
    };
    header.checksum = packet_checksum(&header, token, &payload);
    let mut packet = header.encode().to_vec();
    packet.extend_from_slice(&payload);
    Ok(packet)
}

/// Verify a received data packet's checksum and decrypt its payload.
fn open_packet(token: &Token, packet: &[u8]) -> Result<(Header, Vec<u8>)> {
    let header = Header::decode(packet)?;
    let payload = &packet[HEADER_LEN..];
    if packet_checksum(&header, token, payload) != header.checksum {
        return Err(Error::Miio(
            "checksum mismatch: the device is using a different token".into(),
        ));
    }
    Ok((header, decrypt(token, payload)?))
}

/// Parse a decrypted reply. Devices pad JSON with trailing NUL bytes (and
/// some put junk after an embedded NUL), so cut there first.
fn parse_payload(plaintext: &[u8]) -> Result<Value> {
    let end = plaintext
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(plaintext.len());
    let text = std::str::from_utf8(&plaintext[..end])
        .map_err(|e| Error::Miio(format!("reply is not UTF-8: {e}")))?;
    Ok(serde_json::from_str(text.trim())?)
}

/// A token of all zeros or all `0xFF` is what a device sends when it will
/// not reveal its real token (already provisioned, or bound to an account).
fn is_hidden_token(bytes: &[u8; 16]) -> bool {
    bytes.iter().all(|&b| b == 0) || bytes.iter().all(|&b| b == 0xFF)
}

fn is_timeout(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn timeout_error(what: &str) -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("no reply to {what}"),
    ))
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// An open MiIO session with one device.
#[derive(Debug)]
pub struct MiioClient {
    /// Connected to the device, so only its datagrams are received.
    socket: UdpSocket,
    /// Learned in [`MiioClient::handshake`]. `Token`'s `Debug` is redacted.
    token: Option<Token>,
    timeout: Duration,
    device_id: u32,
    /// The device's stamp as last seen, and when we saw it.
    device_stamp: u32,
    stamp_seen_at: Instant,
    last_id: u32,
}

impl MiioClient {
    /// Bind a UDP socket aimed at `ip:54321` with the given receive timeout.
    pub fn new(ip: Ipv4Addr, timeout: Duration) -> Result<MiioClient> {
        Self::with_addr(SocketAddr::V4(SocketAddrV4::new(ip, MIIO_PORT)), timeout)
    }

    /// As [`MiioClient::new`] for an arbitrary address (tests use a fake
    /// device on loopback).
    fn with_addr(addr: SocketAddr, timeout: Duration) -> Result<MiioClient> {
        let bind: SocketAddr = if addr.is_ipv4() {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        } else {
            (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
        };
        let socket = UdpSocket::bind(bind)?;
        socket.connect(addr)?;
        Ok(MiioClient {
            socket,
            token: None,
            timeout,
            device_id: 0,
            device_stamp: 0,
            stamp_seen_at: Instant::now(),
            last_id: 0,
        })
    }

    /// Send a hello packet, learn device id and stamp, and store and return
    /// the token from the reply.
    pub fn handshake(&mut self) -> Result<Token> {
        let hello = hello_packet();
        for _ in 0..HELLO_COPIES {
            self.socket.send(&hello)?;
        }
        let deadline = Instant::now() + self.timeout;
        let mut buf = [0u8; MAX_PACKET];
        loop {
            let n = self.recv_until(&mut buf, deadline, "the handshake")?;
            let Ok(header) = Header::decode(&buf[..n]) else {
                log::debug!("MiIO: ignoring a malformed {n}-byte datagram");
                continue;
            };
            if n != HEADER_LEN {
                // A late reply to an earlier command; not a handshake reply.
                continue;
            }
            if is_hidden_token(&header.checksum) {
                return Err(Error::Miio(
                    "the device answered but did not reveal its token \
                     (it is probably already set up; reset it to pairing mode)"
                        .into(),
                ));
            }
            self.device_id = header.device_id;
            self.device_stamp = header.stamp;
            self.stamp_seen_at = Instant::now();
            let token = Token(header.checksum);
            self.token = Some(token);
            // Never log the token itself: it is the device's only secret.
            log::debug!(
                "MiIO: handshake with device {:08x}, stamp {}",
                self.device_id,
                self.device_stamp
            );
            return Ok(token);
        }
    }

    /// Send `{"id": N, "method": method, "params": params}` and return the
    /// reply's `"result"` (or `Error::Miio` for an `"error"` reply).
    /// Requires a prior [`MiioClient::handshake`].
    ///
    /// Sends exactly one datagram and never retries: some commands (notably
    /// `miIO.config_router`) must not reach the device twice. A missing reply
    /// is an `Error::Io` of kind `TimedOut`.
    pub fn send(&mut self, method: &str, params: Value) -> Result<Value> {
        let token = self
            .token
            .ok_or_else(|| Error::Miio(format!("cannot send {method} before a handshake")))?;
        self.last_id = self.last_id % MAX_MESSAGE_ID + 1;
        let id = self.last_id;
        let request = json!({ "id": id, "method": method, "params": params });
        let mut plaintext = serde_json::to_vec(&request)?;
        plaintext.push(0); // python-miio terminates the JSON with a NUL
        let packet = build_packet(&token, self.device_id, self.current_stamp(), &plaintext)?;
        log::debug!("MiIO: >> {method} (id {id})");
        self.socket.send(&packet)?;

        let deadline = Instant::now() + self.timeout;
        let mut buf = [0u8; MAX_PACKET];
        loop {
            let n = self.recv_until(&mut buf, deadline, method)?;
            if n == HEADER_LEN {
                // An extra handshake reply (we send several hellos).
                continue;
            }
            let (header, plain) = open_packet(&token, &buf[..n])?;
            let reply = parse_payload(&plain)?;
            if reply.get("id").and_then(Value::as_u64) != Some(u64::from(id)) {
                log::debug!("MiIO: ignoring a reply for another request");
                continue;
            }
            self.device_stamp = header.stamp;
            self.stamp_seen_at = Instant::now();
            log::debug!("MiIO: << {method} (id {id})");
            if let Some(error) = reply.get("error") {
                return Err(Error::Miio(format!("{method} was refused: {error}")));
            }
            return Ok(match reply {
                Value::Object(mut map) => map.remove("result").unwrap_or(Value::Object(map)),
                other => other,
            });
        }
    }

    /// The device's clock now, by our reckoning: its last stamp plus the
    /// time since we saw it, and at least one second ahead.
    fn current_stamp(&self) -> u32 {
        let elapsed = u32::try_from(self.stamp_seen_at.elapsed().as_secs()).unwrap_or(u32::MAX);
        self.device_stamp.wrapping_add(elapsed.max(1))
    }

    fn recv_until(&self, buf: &mut [u8], deadline: Instant, what: &str) -> Result<usize> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout_error(what));
        }
        self.socket.set_read_timeout(Some(remaining))?;
        match self.socket.recv(buf) {
            Ok(n) => Ok(n),
            Err(e) if is_timeout(&e) => Err(timeout_error(what)),
            Err(e) => Err(e.into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Crypto and result helpers
// ---------------------------------------------------------------------------

/// AES-128-CBC encrypt a payload with the token-derived key and IV.
pub fn encrypt(token: &Token, plaintext: &[u8]) -> Vec<u8> {
    let (key, iv) = key_iv(token);
    let mut out = vec![0u8; (plaintext.len() / 16 + 1) * 16];
    let len = Aes128CbcEnc::new(&key.into(), &iv.into())
        .encrypt_padded_b2b::<Pkcs7>(plaintext, &mut out)
        .expect("output buffer has room for PKCS#7 padding")
        .len();
    out.truncate(len);
    out
}

/// Inverse of [`encrypt`]; `Error::Miio` on bad length or padding.
pub fn decrypt(token: &Token, ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(Error::Miio(format!(
            "encrypted payload of {} bytes is not a whole number of AES blocks",
            ciphertext.len()
        )));
    }
    let (key, iv) = key_iv(token);
    let mut out = vec![0u8; ciphertext.len()];
    let len = Aes128CbcDec::new(&key.into(), &iv.into())
        .decrypt_padded_b2b::<Pkcs7>(ciphertext, &mut out)
        .map_err(|_| Error::Miio("bad padding in decrypted payload (wrong token?)".into()))?
        .len();
    out.truncate(len);
    Ok(out)
}

/// MiIO "ok" arrives as `0`, `"ok"`, `["ok"]`, `{"result": 0}`, `null`...
/// True for all of those (lists: every element ok).
pub fn is_ok(result: &Value) -> bool {
    match result {
        Value::Null => true,
        Value::Array(items) => items.iter().all(is_ok),
        Value::Object(map) => match map.get("result") {
            Some(inner) => is_ok(inner),
            None => false,
        },
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "ok" | "0"),
        Value::Number(n) => n.as_i64() == Some(0) || n.as_u64() == Some(0),
        Value::Bool(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Provisioning sequence
// ---------------------------------------------------------------------------

/// Delays used by the provisioning sequence; shortened in tests.
#[derive(Debug, Clone, Copy)]
struct Timing {
    recv_timeout: Duration,
    handshake_retry_delay: Duration,
    after_lan_ctrl: Duration,
}

const REAL_TIMING: Timing = Timing {
    recv_timeout: MIIO_TIMEOUT,
    handshake_retry_delay: Duration::from_secs(2),
    after_lan_ctrl: Duration::from_secs(1),
};

/// `set_ps` is idempotent, so a lost reply may be retried this many times.
const LAN_CTRL_ATTEMPTS: u32 = 3;

/// The provisioning sequence against a bulb in AP mode at `gateway`:
/// handshake (up to [`HANDSHAKE_ATTEMPTS`]), `set_ps ["cfg_lan_ctrl","1"]`,
/// wait 1 s, then `miIO.config_router {"ssid","passwd"}` exactly once
/// (a repeat scrambles the token). Errors if the handshake never succeeds or
/// `config_router` is not ok.
pub fn provision_bulb(
    gateway: Ipv4Addr,
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    let addr = SocketAddr::V4(SocketAddrV4::new(gateway, MIIO_PORT));
    provision_bulb_at(addr, ssid, password, progress, REAL_TIMING)
}

fn provision_bulb_at(
    addr: SocketAddr,
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
    timing: Timing,
) -> Result<()> {
    let mut client = MiioClient::with_addr(addr, timing.recv_timeout)?;

    // 1. Handshake: an unprovisioned bulb answers with its token.
    progress("Contacting the bulb…");
    let mut handshake_ok = false;
    for attempt in 1..=HANDSHAKE_ATTEMPTS {
        match client.handshake() {
            Ok(_token) => {
                // The token is deliberately not shown or logged.
                progress("The bulb answered.");
                handshake_ok = true;
                break;
            }
            Err(e @ Error::Miio(_)) => {
                // The device answered but refused: retrying will not help.
                return Err(Error::Provision(format!(
                    "The bulb would not start setup: {e}"
                )));
            }
            Err(e) => {
                log::debug!("MiIO handshake attempt {attempt} failed: {e}");
                progress(&format!(
                    "No answer from the bulb yet (attempt {attempt} of {HANDSHAKE_ATTEMPTS})."
                ));
                if attempt < HANDSHAKE_ATTEMPTS {
                    std::thread::sleep(timing.handshake_retry_delay);
                }
            }
        }
    }
    if !handshake_ok {
        return Err(Error::Provision(
            "The bulb did not answer. Make sure it is in pairing mode \
             (switch it off and on about five times) and try again."
                .into(),
        ));
    }

    // 2. Enable LAN control BEFORE sending the Wi-Fi settings. Once the bulb
    //    joins the home Wi-Fi it hides its token and refuses MiIO commands
    //    until it is bound to a Mi Home account, so this is the only chance:
    //    a bulb that joins without LAN control cannot be driven over the
    //    token-free LAN protocol (TCP 55443) and must be factory-reset.
    //    If this step fails we stop here, before the Wi-Fi settings are
    //    sent, so the bulb stays in pairing mode and setup can be retried.
    progress("Turning on LAN control…");
    let mut lan_ctrl = None;
    for attempt in 1..=LAN_CTRL_ATTEMPTS {
        match client.send("set_ps", json!(["cfg_lan_ctrl", "1"])) {
            Err(Error::Io(e)) if is_timeout(&e) && attempt < LAN_CTRL_ATTEMPTS => {
                log::debug!("MiIO set_ps attempt {attempt} timed out; retrying");
            }
            other => {
                lan_ctrl = Some(other);
                break;
            }
        }
    }
    match lan_ctrl.expect("the loop always records a final attempt") {
        Ok(result) if is_ok(&result) => {}
        Ok(result) => {
            // The legacy app carried on here too; the reply format is not
            // documented and a strict check could block every setup.
            log::warn!("MiIO set_ps returned an unexpected result: {result}");
            progress("The bulb gave an unexpected answer when enabling LAN control; continuing.");
        }
        Err(e) => {
            return Err(Error::Provision(format!(
                "The bulb did not turn on LAN control ({e}). \
                 Its Wi-Fi settings were not changed; try again."
            )));
        }
    }
    std::thread::sleep(timing.after_lan_ctrl);

    // 3. Send the Wi-Fi settings EXACTLY ONCE. A second config_router
    //    scrambles the token, which leaves the bulb half-configured. That is
    //    why `send` never retransmits and why a missing reply is reported
    //    rather than retried. The password is never logged or echoed.
    progress(&format!("Sending the settings for “{ssid}” to the bulb…"));
    match client.send(
        "miIO.config_router",
        json!({ "ssid": ssid, "passwd": password }),
    ) {
        Ok(result) if is_ok(&result) => {
            progress("The bulb accepted the Wi-Fi settings.");
            Ok(())
        }
        Ok(result) => Err(Error::Provision(format!(
            "The bulb gave an unexpected answer to the Wi-Fi settings: {result}"
        ))),
        Err(Error::Io(e)) if is_timeout(&e) => Err(Error::Provision(
            "The bulb did not confirm the Wi-Fi settings. It may still join the \
             network in a minute; if it does not, reset it and run setup again."
                .into(),
        )),
        Err(e) => Err(Error::Provision(format!(
            "Sending the Wi-Fi settings failed: {e}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    // Vectors computed independently with Python's `hashlib` and the
    // `cryptography` package (the AES backend python-miio uses), and
    // cross-checked with `openssl enc -aes-128-cbc`.
    const TOKEN: Token = Token([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f,
    ]);
    const KEY_HEX: &str = "1ac1ef01e96caf1be0d329331a4fc2a8";
    const IV_HEX: &str = "9ae5383e3c6e0606c15da7847fcd1d42";
    const SET_PS_PLAIN: &[u8] =
        b"{\"id\":1,\"method\":\"set_ps\",\"params\":[\"cfg_lan_ctrl\",\"1\"]}\0";
    const SET_PS_CIPHER_HEX: &str = "2c9dfc761522a115e1c2ce9e6e7485225e8e494955a7fbcf60d1c8541a00e419\
                                     ba88449bc862497abc19f4f733a693d27d6812ff062cd794b8b229edfde980f8";
    const BLOCK_CIPHER_HEX: &str =
        "5fef5cda1d483d5ccf94c94f8fd9bf02c095e22267444e6526867d0544ad885a";
    const EMPTY_CIPHER_HEX: &str = "8981acb3c07814b9950800475a43510c";
    const SET_PS_CHECKSUM_HEX: &str = "09380cd2e0343bad79bc367e10516729";
    // A full packet from python-miio 0.5.12 `Message.build` (device id
    // 01020304, stamp 0x1000, its own `json.dumps` spacing).
    const PYMIIO_PLAIN: &[u8] =
        b"{\"id\": 1, \"method\": \"set_ps\", \"params\": [\"cfg_lan_ctrl\", \"1\"]}\0";
    const PYMIIO_PACKET_HEX: &str = "213100600000000001020304000010003c8db245aeb41c0f0ae2d4eab16cdf65\
                                     4f2a76067766da8dd298ee0aa40165ec421128d1321bc24bfd9c2f1239ba5241\
                                     5bbfc692a783b0df9a79226030aa52a04c0df81f7372f9a61a506763869010df";
    // python-miio `Utils.encrypt(b'{"id":1,"result":["ok"]}\0\0', token)`.
    const PYMIIO_REPLY_HEX: &str =
        "e1870988f4616f875fbcbfc737c856e61b725329ff16309dbb02c11addcc4e25";

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn header_round_trip() {
        let header = Header {
            length: 48,
            unknown: 0,
            device_id: 0x0102_0304,
            stamp: 0x0000_1000,
            checksum: [0xAB; 16],
        };
        let bytes = header.encode();
        assert_eq!(&bytes[..16], hex("21310030000000000102030400001000"));
        let mut packet = bytes.to_vec();
        packet.extend_from_slice(&[0; 16]);
        assert_eq!(Header::decode(&packet).unwrap(), header);
    }

    #[test]
    fn header_rejects_bad_packets() {
        assert!(Header::decode(&[0x21, 0x31]).is_err());
        let mut bad_magic = hello_packet();
        bad_magic[0] = 0x22;
        assert!(Header::decode(&bad_magic).is_err());
        let mut packet = hello_packet().to_vec();
        packet.push(0); // length field says 32, datagram is 33
        assert!(Header::decode(&packet).is_err());
    }

    #[test]
    fn hello_packet_matches_python_miio() {
        assert_eq!(
            hello_packet().to_vec(),
            hex("21310020ffffffffffffffffffffffffffffffffffffffffffffffffffffffff")
        );
    }

    #[test]
    fn key_and_iv_derivation() {
        let (key, iv) = key_iv(&TOKEN);
        assert_eq!(key.to_vec(), hex(KEY_HEX));
        assert_eq!(iv.to_vec(), hex(IV_HEX));
    }

    #[test]
    fn encrypt_matches_reference_vectors() {
        assert_eq!(encrypt(&TOKEN, SET_PS_PLAIN), hex(SET_PS_CIPHER_HEX));
        // A whole block still gains a full block of padding.
        assert_eq!(encrypt(&TOKEN, b"0123456789abcdef"), hex(BLOCK_CIPHER_HEX));
        assert_eq!(encrypt(&TOKEN, b""), hex(EMPTY_CIPHER_HEX));
    }

    #[test]
    fn decrypt_round_trip_and_errors() {
        assert_eq!(
            decrypt(&TOKEN, &hex(SET_PS_CIPHER_HEX)).unwrap(),
            SET_PS_PLAIN
        );
        assert_eq!(decrypt(&TOKEN, &hex(EMPTY_CIPHER_HEX)).unwrap(), b"");
        assert!(matches!(decrypt(&TOKEN, &[0; 15]), Err(Error::Miio(_))));
        assert!(matches!(decrypt(&TOKEN, &[]), Err(Error::Miio(_))));
        let wrong = Token([0x42; 16]);
        assert!(matches!(
            decrypt(&wrong, &hex(SET_PS_CIPHER_HEX)),
            Err(Error::Miio(_))
        ));
    }

    #[test]
    fn packet_checksum_matches_reference() {
        let packet = build_packet(&TOKEN, 0x0102_0304, 0x1000, SET_PS_PLAIN).unwrap();
        assert_eq!(&packet[..16], hex("21310060000000000102030400001000"));
        assert_eq!(&packet[16..32], hex(SET_PS_CHECKSUM_HEX));
        assert_eq!(&packet[32..], hex(SET_PS_CIPHER_HEX));
    }

    #[test]
    fn packet_matches_python_miio_byte_for_byte() {
        let packet = build_packet(&TOKEN, 0x0102_0304, 0x1000, PYMIIO_PLAIN).unwrap();
        assert_eq!(packet, hex(PYMIIO_PACKET_HEX));
        let (header, plain) = open_packet(&TOKEN, &packet).unwrap();
        assert_eq!(header.stamp, 0x1000);
        assert_eq!(plain, PYMIIO_PLAIN);
    }

    #[test]
    fn open_packet_rejects_wrong_token() {
        let packet = build_packet(&TOKEN, 1, 2, b"{}").unwrap();
        assert!(matches!(
            open_packet(&Token([9; 16]), &packet),
            Err(Error::Miio(_))
        ));
    }

    #[test]
    fn payload_with_trailing_nuls() {
        let plain = decrypt(&TOKEN, &hex(PYMIIO_REPLY_HEX)).unwrap();
        assert_eq!(plain, b"{\"id\":1,\"result\":[\"ok\"]}\0\0");
        assert_eq!(
            parse_payload(&plain).unwrap(),
            json!({"id": 1, "result": ["ok"]})
        );
        assert_eq!(
            parse_payload(b"{\"id\":2}\0garbage").unwrap(),
            json!({"id": 2})
        );
        assert!(parse_payload(b"not json\0").is_err());
    }

    #[test]
    fn is_ok_variants() {
        for ok in [
            json!(0),
            json!("ok"),
            json!(" OK "),
            json!("0"),
            json!(["ok"]),
            json!(["ok", 0]),
            json!({"result": 0}),
            json!({"result": ["ok"]}),
            json!(null),
            json!([]),
        ] {
            assert!(is_ok(&ok), "{ok}");
        }
        for bad in [
            json!(1),
            json!(-1),
            json!("error"),
            json!(["ok", "fail"]),
            json!({"code": -1}),
            json!({"result": 1}),
            json!(true),
        ] {
            assert!(!is_ok(&bad), "{bad}");
        }
    }

    #[test]
    fn token_debug_is_redacted() {
        assert_eq!(format!("{TOKEN:?}"), "Token(<redacted>)");
        assert_eq!(TOKEN.to_hex(), "000102030405060708090a0b0c0d0e0f");
    }

    #[test]
    fn send_requires_handshake() {
        let mut client =
            MiioClient::with_addr("127.0.0.1:9".parse().unwrap(), Duration::from_millis(50))
                .unwrap();
        assert!(matches!(client.send("x", json!([])), Err(Error::Miio(_))));
    }

    // -- fake bulb -----------------------------------------------------------

    const FAKE_DEVICE_ID: u32 = 0x0BAD_F00D;
    const FAKE_STAMP: u32 = 5000;

    #[derive(Debug, Clone, Copy, Default)]
    struct FakeBehaviour {
        /// Ignore this many hello packets before answering one.
        drop_hellos: usize,
        /// Answer hellos with an all-0xFF token (an already-set-up bulb).
        hide_token: bool,
        /// Never answer `miIO.config_router`.
        silent_config_router: bool,
        /// Answer `set_ps` with an error object.
        refuse_set_ps: bool,
    }

    #[derive(Debug, Clone)]
    struct Received {
        method: String,
        params: Value,
        stamp: u32,
        device_id: u32,
    }

    struct FakeBulb {
        addr: SocketAddr,
        log: Arc<Mutex<Vec<Received>>>,
        hellos: Arc<Mutex<usize>>,
        handle: Option<JoinHandle<()>>,
    }

    impl FakeBulb {
        fn start(token: Token, behaviour: FakeBehaviour) -> FakeBulb {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            // The thread exits once the client stops talking.
            socket
                .set_read_timeout(Some(Duration::from_millis(1500)))
                .unwrap();
            let addr = socket.local_addr().unwrap();
            let log = Arc::new(Mutex::new(Vec::new()));
            let hellos = Arc::new(Mutex::new(0));
            let (thread_log, thread_hellos) = (Arc::clone(&log), Arc::clone(&hellos));
            let handle = std::thread::spawn(move || {
                let mut buf = [0u8; MAX_PACKET];
                let mut answered_hello = false;
                while let Ok((n, peer)) = socket.recv_from(&mut buf) {
                    let packet = &buf[..n];
                    if packet == hello_packet() {
                        let seen = {
                            let mut h = thread_hellos.lock().unwrap();
                            *h += 1;
                            *h
                        };
                        // Answer one hello per handshake burst, after the
                        // configured number of ignored ones.
                        if seen <= behaviour.drop_hellos || answered_hello {
                            continue;
                        }
                        answered_hello = true;
                        let reply = Header {
                            length: HEADER_LEN as u16,
                            unknown: 0,
                            device_id: FAKE_DEVICE_ID,
                            stamp: FAKE_STAMP,
                            checksum: if behaviour.hide_token {
                                [0xFF; 16]
                            } else {
                                token.0
                            },
                        };
                        socket.send_to(&reply.encode(), peer).unwrap();
                        // A stray duplicate, as a real bulb answering
                        // several hellos would produce.
                        socket.send_to(&reply.encode(), peer).unwrap();
                        continue;
                    }
                    let (header, plain) =
                        open_packet(&token, packet).expect("client packet must verify");
                    // The client terminates its JSON with exactly one NUL.
                    assert_eq!(plain.last(), Some(&0));
                    let request = parse_payload(&plain).unwrap();
                    let method = request["method"].as_str().unwrap().to_owned();
                    thread_log.lock().unwrap().push(Received {
                        method: method.clone(),
                        params: request["params"].clone(),
                        stamp: header.stamp,
                        device_id: header.device_id,
                    });
                    let reply = match method.as_str() {
                        "set_ps" if behaviour.refuse_set_ps => {
                            json!({"id": request["id"], "error": {"code": -1, "message": "nope"}})
                        }
                        "miIO.config_router" if behaviour.silent_config_router => continue,
                        _ => json!({"id": request["id"], "result": ["ok"]}),
                    };
                    let mut body = serde_json::to_vec(&reply).unwrap();
                    body.extend_from_slice(&[0, 0, 0]); // trailing NULs, as devices do
                    let out =
                        build_packet(&token, FAKE_DEVICE_ID, header.stamp + 1, &body).unwrap();
                    socket.send_to(&out, peer).unwrap();
                }
            });
            FakeBulb {
                addr,
                log,
                hellos,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<Received> {
            self.handle.take().unwrap().join().unwrap();
            self.log.lock().unwrap().clone()
        }
    }

    const FAST: Timing = Timing {
        recv_timeout: Duration::from_millis(300),
        handshake_retry_delay: Duration::from_millis(10),
        after_lan_ctrl: Duration::from_millis(10),
    };

    fn methods(log: &[Received]) -> Vec<&str> {
        log.iter().map(|r| r.method.as_str()).collect()
    }

    #[test]
    fn end_to_end_provisioning_against_fake_bulb() {
        let token = Token(*b"fake-bulb-token!");
        // Drop the whole first handshake burst so a retry is exercised.
        let bulb = FakeBulb::start(
            token,
            FakeBehaviour {
                drop_hellos: HELLO_COPIES,
                ..Default::default()
            },
        );
        let mut lines = Vec::new();
        provision_bulb_at(
            bulb.addr,
            "Test Net: 5G",
            "correct horse",
            &mut |l| lines.push(l.to_owned()),
            FAST,
        )
        .unwrap();
        let hellos = *bulb.hellos.lock().unwrap();
        let log = bulb.finish();

        assert_eq!(hellos, 2 * HELLO_COPIES);
        // Order matters: LAN control first, Wi-Fi settings exactly once, last.
        assert_eq!(methods(&log), ["set_ps", "miIO.config_router"]);
        assert_eq!(log[0].params, json!(["cfg_lan_ctrl", "1"]));
        assert_eq!(
            log[1].params,
            json!({"ssid": "Test Net: 5G", "passwd": "correct horse"})
        );
        for r in &log {
            assert_eq!(r.device_id, FAKE_DEVICE_ID);
            // Stamps track the device clock and never go backwards.
            assert!(
                r.stamp > FAKE_STAMP && r.stamp < FAKE_STAMP + 10,
                "{}",
                r.stamp
            );
        }
        assert!(log[1].stamp >= log[0].stamp);
        // Neither the password nor the token reaches the progress lines.
        for line in &lines {
            assert!(!line.contains("correct horse"), "{line}");
            assert!(!line.contains(&token.to_hex()), "{line}");
        }
    }

    #[test]
    fn config_router_is_not_retried_when_unanswered() {
        let token = Token([7; 16]);
        let bulb = FakeBulb::start(
            token,
            FakeBehaviour {
                silent_config_router: true,
                ..Default::default()
            },
        );
        let err = provision_bulb_at(bulb.addr, "net", "pw", &mut |_| {}, FAST).unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        let log = bulb.finish();
        assert_eq!(methods(&log), ["set_ps", "miIO.config_router"]);
    }

    #[test]
    fn refused_lan_control_stops_before_wifi_settings() {
        let bulb = FakeBulb::start(
            Token([3; 16]),
            FakeBehaviour {
                refuse_set_ps: true,
                ..Default::default()
            },
        );
        let err = provision_bulb_at(bulb.addr, "net", "pw", &mut |_| {}, FAST).unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        assert_eq!(methods(&bulb.finish()), ["set_ps"]);
    }

    #[test]
    fn hidden_token_aborts_without_commands() {
        let bulb = FakeBulb::start(
            Token([5; 16]),
            FakeBehaviour {
                hide_token: true,
                ..Default::default()
            },
        );
        let err = provision_bulb_at(bulb.addr, "net", "pw", &mut |_| {}, FAST).unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        assert!(bulb.finish().is_empty());
    }

    #[test]
    fn handshake_gives_up_after_all_attempts() {
        // Nothing listens on this socket's address once it is dropped.
        let addr = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let timing = Timing {
            recv_timeout: Duration::from_millis(20),
            ..FAST
        };
        let mut lines = Vec::new();
        let err = provision_bulb_at(addr, "net", "pw", &mut |l| lines.push(l.to_owned()), timing)
            .unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        let attempts = lines.iter().filter(|l| l.contains("attempt")).count();
        assert_eq!(attempts, HANDSHAKE_ATTEMPTS as usize);
    }
}
