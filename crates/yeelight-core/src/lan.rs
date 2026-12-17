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
//! * A reply that is late by [`NUDGE_AFTER`] is prompted with [`NUDGE`].
//! * `state()` fails fast for an unreachable bulb instead of waiting out the
//!   socket timeout: with no open connection it first runs
//!   [`crate::discovery::probe`] with [`STATE_PROBE_TIMEOUT`]; with an open
//!   connection it sends `get_prop` on it with [`STATE_PROBE_TIMEOUT`] as
//!   the reply deadline, and only probes if that fails. (Probing on every
//!   poll costs the bulb one of its four connection slots each time, and
//!   the bulb is slow to release them.)
//! * Setters turn the light on first when it is off (the bulb rejects them
//!   otherwise), per the [`LightBackend`] contract.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::backend::LightBackend;
use crate::discovery::{self, probe_addr, remember_ip};
use crate::flow::Flow;
use crate::types::{
    clamp_brightness, clamp_ct, BulbInfo, ColorMode, Error, LightState, Power, Result, Rgb,
    HUE_MAX, SAT_MAX,
};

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

/// How long to wait for a reply before sending [`NUDGE`]. A healthy bulb
/// answers within about 100 ms.
const NUDGE_AFTER: Duration = Duration::from_millis(500);

/// An empty line, sent once when a reply is late. The bulb can get into a
/// state (seen to last for over an hour) where it holds back its answer
/// to the first request on every new connection until something else
/// arrives on that connection; later requests on the same connection are
/// answered at once. Any line releases it. The bulb answers the empty line
/// itself with `{"id":0,"error":{..."invalid command"}}`, which is skipped
/// like any reply to another request.
const NUDGE: &[u8] = b"\r\n";

/// Properties read by `state()`, in the order [`state_from_props`] expects.
const STATE_PROPS: [&str; 9] = [
    "power",
    "bright",
    "ct",
    "rgb",
    "hue",
    "sat",
    "color_mode",
    "flowing",
    "name",
];

/// A line longer than this without a newline means the peer is not a bulb.
const MAX_LINE: usize = 64 * 1024;

/// A connected Yeelight bulb. Not `Clone`: it owns the TCP connection.
#[derive(Debug)]
pub struct LanBulb {
    info: BulbInfo,
    transition_ms: u32,
    /// `info.ip:55443` in production; an ephemeral loopback port in tests.
    addr: SocketAddrV4,
    /// `None` after an I/O failure; reopened by the next command.
    conn: Option<Conn>,
    next_id: u64,
    /// What we last learnt about the bulb, from replies and `props`
    /// notifications on the current connection. Reset on reconnect.
    known: Known,
    /// Reply deadline for [`LanBulb::call`]: [`IO_TIMEOUT`], shortened in
    /// tests.
    reply_timeout: Duration,
}

/// Cached bulb facts used to avoid redundant commands. Only trusted while
/// the connection that observed them is open: the bulb pushes a `props`
/// notification for every change, whoever made it, to every connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    power: Power,
    flowing: Option<bool>,
}

impl Known {
    const NOTHING: Known = Known {
        power: Power::Unknown,
        flowing: None,
    };

    /// Apply a `props` notification's `params` object.
    fn fold(&mut self, props: &Map<String, Value>) {
        if let Some(power) = props.get("power").and_then(parse_power) {
            self.power = power;
        }
        if let Some(flowing) = props.get("flowing").and_then(parse_int) {
            self.flowing = Some(flowing == 1);
        }
    }
}

impl LanBulb {
    /// Open a TCP connection to `ip:55443` (timeout [`CONNECT_TIMEOUT`]) and
    /// record `ip` in the saved config. Does not read state.
    ///
    /// A failed connection is reported as [`Error::Unreachable`].
    pub fn connect(ip: Ipv4Addr) -> Result<LanBulb> {
        let bulb = Self::open(SocketAddrV4::new(ip, LAN_PORT), BulbInfo::unnamed(ip))?;
        remember_ip(ip);
        Ok(bulb)
    }

    /// [`crate::discovery::discover`] with
    /// [`crate::discovery::DEFAULT_TIMEOUT`], then [`LanBulb::connect`],
    /// keeping the discovered name/model in [`LanBulb::info`].
    /// `Err(Error::NotFound)` when discovery finds nothing.
    pub fn discover_and_connect() -> Result<LanBulb> {
        let info = discovery::discover(discovery::DEFAULT_TIMEOUT)?.ok_or(Error::NotFound)?;
        let mut bulb = Self::connect(info.ip)?;
        bulb.info = info;
        Ok(bulb)
    }

    /// Connect to an explicit address without touching the config.
    fn open(addr: SocketAddrV4, info: BulbInfo) -> Result<LanBulb> {
        let mut bulb = LanBulb {
            info,
            transition_ms: DEFAULT_TRANSITION_MS,
            addr,
            conn: None,
            next_id: 1,
            known: Known::NOTHING,
            reply_timeout: IO_TIMEOUT,
        };
        bulb.ensure_conn()?;
        Ok(bulb)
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

    // -- connection ---------------------------------------------------------

    fn ensure_conn(&mut self) -> Result<&mut Conn> {
        if self.conn.is_none() {
            let conn = Conn::open(self.addr).map_err(|e| {
                log::debug!("connect to {} failed: {e}", self.addr);
                Error::Unreachable(*self.addr.ip())
            })?;
            self.known = Known::NOTHING;
            self.conn = Some(conn);
        }
        Ok(self.conn.as_mut().expect("connection was just opened"))
    }

    fn drop_conn(&mut self) {
        self.conn = None;
        self.known = Known::NOTHING;
    }

    /// Fold any notifications already waiting on the socket into `known`,
    /// without blocking. A dead connection is dropped quietly; the next
    /// command reconnects.
    fn sync_notifications(&mut self) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        match conn.drain() {
            Ok(lines) => {
                for line in lines {
                    if let Some(Incoming::Props(props)) = parse_message(&line) {
                        self.known.fold(&props);
                    }
                }
            }
            Err(e) => {
                log::debug!("connection to {} lost while idle: {e}", self.addr);
                self.drop_conn();
            }
        }
    }

    // -- requests -----------------------------------------------------------

    /// Send one command and wait for its reply, reconnecting and retrying
    /// once if the first attempt fails with an I/O error. Safe to repeat:
    /// every request this client sends is idempotent (reads, absolute
    /// setters, `start_cf`, `stop_cf`; never the bulb's own `toggle`).
    fn call(&mut self, method: &str, params: &[Value]) -> Result<Vec<Value>> {
        match self.call_once(method, params, self.reply_timeout) {
            Err(Error::Io(e)) => {
                log::info!("{method} to {} failed ({e}); reconnecting", self.addr);
                self.drop_conn();
                let retry = self.call_once(method, params, self.reply_timeout);
                if matches!(retry, Err(Error::Io(_))) {
                    self.drop_conn();
                }
                retry
            }
            other => other,
        }
    }

    fn call_once(
        &mut self,
        method: &str,
        params: &[Value],
        timeout: Duration,
    ) -> Result<Vec<Value>> {
        self.sync_notifications();
        let id = self.next_id;
        self.next_id += 1;
        let mut request = json!({"id": id, "method": method, "params": params}).to_string();
        request.push_str("\r\n");

        let conn = self.ensure_conn()?;
        conn.send(request.as_bytes())?;
        let start = Instant::now();
        let deadline = start + timeout;
        let mut nudge_at = Some(start + NUDGE_AFTER).filter(|&at| at < deadline);
        loop {
            let conn = self.conn.as_mut().expect("connected");
            let line = match nudge_at {
                Some(at) => match conn.read_line(at) {
                    Err(e) if is_timeout(&e) => {
                        log::debug!("no reply to {method} yet; nudging the bulb");
                        nudge_at = None;
                        conn.send(NUDGE)?;
                        continue;
                    }
                    other => other?,
                },
                None => conn.read_line(deadline)?,
            };
            match parse_message(&line) {
                Some(Incoming::Reply { id: got, outcome }) if got == id => return outcome,
                Some(Incoming::Reply { id: got, .. }) => {
                    // A late answer to an earlier request that timed out.
                    log::debug!("skipping reply to stale request {got}");
                }
                Some(Incoming::Props(props)) => self.known.fold(&props),
                None => log::debug!(
                    "skipping unrecognised line from bulb: {}",
                    String::from_utf8_lossy(&line)
                ),
            }
        }
    }

    /// `["smooth", ms]` or `["sudden", 30]` for the current transition.
    fn effect(&self) -> [Value; 2] {
        if self.transition_ms == 0 {
            ["sudden".into(), MIN_TRANSITION_MS.into()]
        } else {
            [
                "smooth".into(),
                self.transition_ms.max(MIN_TRANSITION_MS).into(),
            ]
        }
    }

    fn send_power(&mut self, on: bool) -> Result<()> {
        let [effect, duration] = self.effect();
        let word = if on { "on" } else { "off" };
        self.call("set_power", &[word.into(), effect, duration])?;
        self.known.power = if on { Power::On } else { Power::Off };
        if !on {
            self.known.flowing = Some(false);
        }
        Ok(())
    }

    /// Run a command the bulb only accepts while on (`set_bright`,
    /// `set_ct_abx`, `set_rgb`, `set_hsv`, `start_cf`), as the legacy app's
    /// `auto_on=True` did, but without a `get_prop` per write: the power
    /// state comes from the last read and the bulb's own notifications.
    ///
    /// * Unknown or off: send `set_power on` first.
    /// * Believed on but the bulb rejects the command anyway (the cached
    ///   state was stale): turn on and retry once.
    /// * With `end_flow`, a flow known to be running is stopped first.
    fn write_on(&mut self, method: &str, params: &[Value], end_flow: bool) -> Result<()> {
        self.sync_notifications();
        let mut powered = false;
        if self.known.power != Power::On {
            self.send_power(true)?;
            powered = true;
        }
        if end_flow && self.known.flowing == Some(true) {
            self.stop_flow()?;
        }
        match self.call(method, params) {
            Err(Error::Bulb { code, message }) if !powered && !is_quota_error(&message) => {
                log::debug!(
                    "{method} rejected ({code}: {message}); turning the bulb on and retrying"
                );
                self.send_power(true)?;
                self.call(method, params)?;
            }
            other => {
                other?;
            }
        }
        self.known.power = Power::On;
        if end_flow {
            // Any direct colour/brightness change ends a flow on the bulb.
            self.known.flowing = Some(false);
        }
        Ok(())
    }
}

impl LightBackend for LanBulb {
    fn state(&mut self) -> Result<LightState> {
        let params: Vec<Value> = STATE_PROPS.iter().map(|&p| p.into()).collect();

        // Fast path: ask on the open connection with a short deadline, so a
        // bulb that vanished costs about a second without opening a probe
        // connection on every poll. Only an I/O failure falls through.
        self.sync_notifications();
        let mut fast = None;
        if self.conn.is_some() {
            match self.call_once("get_prop", &params, STATE_PROBE_TIMEOUT) {
                Err(Error::Io(e)) => {
                    log::debug!("get_prop on the open connection failed ({e})");
                    self.drop_conn();
                }
                other => fast = Some(other),
            }
        }
        let values = match fast {
            Some(result) => result?,
            None => {
                // No usable connection: probe before (re)connecting, since
                // the connect and socket timeouts are generous.
                if !probe_addr(self.addr, STATE_PROBE_TIMEOUT) {
                    return Err(Error::Unreachable(*self.addr.ip()));
                }
                self.call("get_prop", &params)?
            }
        };
        let state = state_from_props(&values)?;
        self.known.power = state.power;
        self.known.flowing = Some(state.flowing);
        if let Some(name) = &state.name {
            self.info.name.clone_from(name);
        }
        Ok(state)
    }

    fn set_power(&mut self, on: bool) -> Result<()> {
        self.send_power(on)
    }

    fn set_brightness(&mut self, pct: u8) -> Result<()> {
        let [effect, duration] = self.effect();
        let params = [clamp_brightness(pct).into(), effect, duration];
        self.write_on("set_bright", &params, true)
    }

    fn set_ct(&mut self, kelvin: u16) -> Result<()> {
        let [effect, duration] = self.effect();
        let params = [clamp_ct(kelvin).into(), effect, duration];
        self.write_on("set_ct_abx", &params, true)
    }

    fn set_rgb(&mut self, rgb: Rgb) -> Result<()> {
        let [effect, duration] = self.effect();
        let params = [rgb.to_u32().into(), effect, duration];
        self.write_on("set_rgb", &params, true)
    }

    fn set_hsv(&mut self, hue: u16, sat: u8) -> Result<()> {
        let [effect, duration] = self.effect();
        let params = [
            hue.min(HUE_MAX).into(),
            sat.min(SAT_MAX).into(),
            effect,
            duration,
        ];
        self.write_on("set_hsv", &params, true)
    }

    fn start_flow(&mut self, flow: &Flow) -> Result<()> {
        if flow.steps.is_empty() {
            return Err(Error::InvalidInput("a flow needs at least one step".into()));
        }
        let params = [
            flow.protocol_count().into(),
            flow.end.code().into(),
            flow.expression().into(),
        ];
        // start_cf replaces a running flow, so no stop_cf first.
        self.write_on("start_cf", &params, false)?;
        self.known.flowing = Some(true);
        Ok(())
    }

    fn stop_flow(&mut self) -> Result<()> {
        match self.call("stop_cf", &[]) {
            Ok(_) => {}
            // Nothing to stop (or the bulb is off): not an error, as in the
            // legacy app. I/O failures still propagate.
            Err(Error::Bulb { code, message }) => {
                log::debug!("stop_cf rejected ({code}: {message}); treating as stopped");
            }
            Err(e) => return Err(e),
        }
        self.known.flowing = Some(false);
        Ok(())
    }
}

/// A read that ran out of time: `WouldBlock` on Linux, `TimedOut` elsewhere.
fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// The bulb's answer when a connection exceeds its command quota; retrying
/// would only make it worse.
fn is_quota_error(message: &str) -> bool {
    message.to_ascii_lowercase().contains("quota")
}

// ---------------------------------------------------------------------------
// Wire format
// ---------------------------------------------------------------------------

/// One line from the bulb, classified.
#[derive(Debug)]
enum Incoming {
    /// `{"id":N,"result":[...]}` or `{"id":N,"error":{...}}`.
    Reply {
        id: u64,
        outcome: Result<Vec<Value>>,
    },
    /// `{"method":"props","params":{...}}`.
    Props(Map<String, Value>),
}

/// Classify one line. `None` for blank lines, invalid JSON and messages we
/// do not understand (they are skipped, never mistaken for a reply).
fn parse_message(line: &[u8]) -> Option<Incoming> {
    let Ok(Value::Object(mut msg)) = serde_json::from_slice::<Value>(line) else {
        return None;
    };
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let outcome = if let Some(result) = msg.remove("result") {
            match result {
                Value::Array(values) => Ok(values),
                other => Err(Error::Protocol(format!("result is not an array: {other}"))),
            }
        } else if let Some(error) = msg.get("error") {
            Err(Error::Bulb {
                code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_owned(),
            })
        } else {
            Err(Error::Protocol(format!(
                "reply {id} has neither result nor error"
            )))
        };
        return Some(Incoming::Reply { id, outcome });
    }
    if msg.get("method").and_then(Value::as_str) == Some("props") {
        if let Some(Value::Object(params)) = msg.remove("params") {
            return Some(Incoming::Props(params));
        }
    }
    None
}

/// An integer property. The spec sends strings, but some firmware sends
/// numbers; both are accepted. Empty or non-numeric is `None`.
fn parse_int(value: &Value) -> Option<i64> {
    match value {
        Value::String(s) => {
            let s = s.trim();
            s.parse::<i64>().ok().or_else(|| {
                s.parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(|f| f.round() as i64)
            })
        }
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.round() as i64)
        }),
        _ => None,
    }
}

fn parse_power(value: &Value) -> Option<Power> {
    match value.as_str()?.trim() {
        s if s.eq_ignore_ascii_case("on") => Some(Power::On),
        s if s.eq_ignore_ascii_case("off") => Some(Power::Off),
        _ => None,
    }
}

/// Map a `get_prop` result for [`STATE_PROPS`] onto a [`LightState`] that
/// upholds its invariants. Properties the bulb does not support come back
/// as `""` and fall back to the [`LightState::unknown`] defaults; numbers
/// are clamped into range. Only an unreadable `power` is an error, because
/// a successful read must never report [`Power::Unknown`].
fn state_from_props(values: &[Value]) -> Result<LightState> {
    let [power, bright, ct, rgb, hue, sat, color_mode, flowing, name] = values else {
        return Err(Error::Protocol(format!(
            "get_prop returned {} values, expected {}",
            values.len(),
            STATE_PROPS.len()
        )));
    };
    let defaults = LightState::unknown();
    let power = parse_power(power)
        .ok_or_else(|| Error::Protocol(format!("bulb reported power {power}")))?;

    let brightness = parse_int(bright).map_or(defaults.brightness, |b| b.clamp(1, 100) as u8);
    let ct = parse_int(ct).map_or(defaults.ct, |k| {
        clamp_ct(k.clamp(0, i64::from(u16::MAX)) as u16)
    });
    let color_mode = parse_int(color_mode)
        .and_then(|c| u8::try_from(c).ok())
        .and_then(ColorMode::from_code)
        .unwrap_or(defaults.color_mode);
    let rgb_prop = parse_int(rgb).map(|v| Rgb::from_u32(v.clamp(0, 0xFF_FFFF) as u32));
    let rgb = match color_mode {
        ColorMode::Hsv => {
            let hue = parse_int(hue).map_or(0, |h| h.clamp(0, i64::from(HUE_MAX)) as u16);
            let sat = parse_int(sat).map_or(0, |s| s.clamp(0, i64::from(SAT_MAX)) as u8);
            Rgb::from_hsv(hue, sat)
        }
        ColorMode::Rgb | ColorMode::Temperature => rgb_prop.unwrap_or(defaults.rgb),
    };
    let flowing = parse_int(flowing) == Some(1);
    let name = name
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);

    Ok(LightState {
        power,
        brightness,
        ct,
        rgb,
        color_mode,
        flowing,
        name,
    })
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

/// A TCP connection with a line buffer that survives partial reads, so a
/// notification split across segments is never lost or misparsed.
#[derive(Debug)]
struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl Conn {
    fn open(addr: SocketAddrV4) -> io::Result<Conn> {
        let stream = TcpStream::connect_timeout(&addr.into(), CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(Conn {
            stream,
            buf: Vec::new(),
        })
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    /// Pop one complete line (without its `\r\n`) from the buffer.
    fn take_line(&mut self) -> Option<Vec<u8>> {
        let end = self.buf.iter().position(|&b| b == b'\n')?;
        let mut line: Vec<u8> = self.buf.drain(..=end).collect();
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        Some(line)
    }

    /// One `read` into the buffer. EOF is an error: the bulb hung up.
    fn fill(&mut self) -> io::Result<()> {
        if self.buf.len() > MAX_LINE && !self.buf.contains(&b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "over-long line from bulb",
            ));
        }
        let mut chunk = [0u8; 4096];
        let n = self.stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "bulb closed the connection",
            ));
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(())
    }

    /// Next non-empty line, waiting until `deadline` at most.
    fn read_line(&mut self, deadline: Instant) -> io::Result<Vec<u8>> {
        loop {
            while let Some(line) = self.take_line() {
                if !line.is_empty() {
                    return Ok(line);
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "no reply from bulb",
                ));
            }
            self.stream.set_read_timeout(Some(remaining))?;
            self.fill()?;
        }
    }

    /// Every complete line already received, without blocking. A trailing
    /// partial line stays buffered for the next read.
    fn drain(&mut self) -> io::Result<Vec<Vec<u8>>> {
        self.stream.set_nonblocking(true)?;
        let filled = loop {
            match self.fill() {
                Ok(()) => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        self.stream.set_nonblocking(false)?;
        filled?;
        let mut lines = Vec::new();
        while let Some(line) = self.take_line() {
            if !line.is_empty() {
                lines.push(line);
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{FlowEnd, FlowStep};
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    // -- parsing --------------------------------------------------------------

    fn props(values: &[&str]) -> Vec<Value> {
        values.iter().map(|&v| Value::from(v)).collect()
    }

    #[test]
    fn parses_replies_errors_and_notifications() {
        match parse_message(br#"{"id":7,"result":["ok"]}"#) {
            Some(Incoming::Reply { id: 7, outcome }) => {
                assert_eq!(outcome.unwrap(), vec![Value::from("ok")])
            }
            other => panic!("{other:?}"),
        }
        match parse_message(br#"{"id":2, "error":{"code":-1, "message":"unsupported method"}}"#) {
            Some(Incoming::Reply {
                id: 2,
                outcome: Err(Error::Bulb { code: -1, message }),
            }) => assert_eq!(message, "unsupported method"),
            other => panic!("{other:?}"),
        }
        match parse_message(br#"{"method":"props","params":{"power":"on","bright":"10"}}"#) {
            Some(Incoming::Props(p)) => assert_eq!(p["bright"], "10"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            parse_message(br#"{"id":3}"#),
            Some(Incoming::Reply {
                outcome: Err(Error::Protocol(_)),
                ..
            })
        ));
        for junk in [
            &b""[..],
            b"not json",
            b"[1,2]",
            br#"{"method":"other","params":{}}"#,
            br#"{"method":"props","params":[1]}"#,
        ] {
            assert!(parse_message(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn maps_a_normal_reading() {
        let s = state_from_props(&props(&[
            "on", "34", "2700", "16711808", "100", "35", "2", "0", "Desk",
        ]))
        .unwrap();
        assert_eq!(
            s,
            LightState {
                power: Power::On,
                brightness: 34,
                ct: 2700,
                rgb: Rgb::new(255, 0, 128),
                color_mode: ColorMode::Temperature,
                flowing: false,
                name: Some("Desk".into()),
            }
        );
    }

    #[test]
    fn rgb_and_hsv_modes_give_displayable_rgb() {
        let rgb = state_from_props(&props(&[
            "off", "100", "4000", "255", "0", "0", "1", "1", "",
        ]))
        .unwrap();
        assert_eq!(rgb.power, Power::Off);
        assert_eq!(rgb.color_mode, ColorMode::Rgb);
        assert_eq!(rgb.rgb, Rgb::new(0, 0, 255));
        assert!(rgb.flowing);
        assert_eq!(rgb.name, None);

        let hsv = state_from_props(&props(&[
            "on", "50", "4000", "16711680", "120", "100", "3", "0", "",
        ]))
        .unwrap();
        assert_eq!(hsv.color_mode, ColorMode::Hsv);
        assert_eq!(hsv.rgb, Rgb::from_hsv(120, 100));
    }

    #[test]
    fn empty_strings_fall_back_to_defaults() {
        // A mono bulb: no colour properties at all.
        let s = state_from_props(&props(&["on", "", "", "", "", "", "", "", ""])).unwrap();
        let d = LightState::unknown();
        assert_eq!(s.power, Power::On);
        assert_eq!(s.brightness, d.brightness);
        assert_eq!(s.ct, d.ct);
        assert_eq!(s.rgb, d.rgb);
        assert_eq!(s.color_mode, ColorMode::Temperature);
        assert!(!s.flowing);
        assert_eq!(s.name, None);

        // HSV mode with hue/sat missing still yields a colour.
        let s = state_from_props(&props(&["on", "", "", "", "", "", "3", "", ""])).unwrap();
        assert_eq!(s.rgb, Rgb::WHITE);
    }

    #[test]
    fn out_of_range_and_odd_values_are_clamped() {
        let s = state_from_props(&props(&[
            " ON ", "0", "1000", "-5", "400", "250", "9", "x", "  ",
        ]))
        .unwrap();
        assert_eq!(s.power, Power::On);
        assert_eq!(s.brightness, 1);
        assert_eq!(s.ct, crate::types::CT_MIN);
        assert_eq!(s.rgb, Rgb::BLACK);
        assert_eq!(s.color_mode, ColorMode::Temperature);
        assert!(!s.flowing);
        assert_eq!(s.name, None);

        let s = state_from_props(&props(&[
            "off", "250", "99999", "99999999", "400", "250", "3", "1", "n",
        ]))
        .unwrap();
        assert_eq!(s.brightness, 100);
        assert_eq!(s.ct, 6500);
        assert_eq!(s.rgb, Rgb::from_hsv(359, 100));

        // Numbers instead of strings, and a fractional value.
        let values = vec![
            json!("on"),
            json!(42),
            json!("3500.4"),
            json!(65280),
            json!(0),
            json!(0),
            json!(1),
            json!(0),
            json!(null),
        ];
        let s = state_from_props(&values).unwrap();
        assert_eq!((s.brightness, s.ct), (42, 3500));
        assert_eq!(s.rgb, Rgb::new(0, 255, 0));
    }

    #[test]
    fn unusable_readings_are_errors() {
        assert!(matches!(
            state_from_props(&props(&["", "1", "", "", "", "", "", "", ""])),
            Err(Error::Protocol(_))
        ));
        assert!(matches!(
            state_from_props(&props(&["on", "1"])),
            Err(Error::Protocol(_))
        ));
    }

    // -- fake bulb ------------------------------------------------------------

    enum Reply {
        /// Write these lines (each gets `\r\n`) in a single write.
        Lines(Vec<String>),
        /// Write these raw pieces with a short pause between them.
        Chunks(Vec<String>),
        /// Close the connection without answering.
        Hangup,
    }

    type Log = Arc<Mutex<Vec<(usize, Value)>>>;

    /// A scripted bulb on 127.0.0.1. Every connection (including the
    /// reachability probes `state()` makes) gets an index; each request is
    /// logged with its connection index and answered by the script.
    struct FakeBulb {
        addr: SocketAddrV4,
        log: Log,
        /// Empty lines received (see [`NUDGE`]).
        nudges: Arc<Mutex<usize>>,
    }

    impl FakeBulb {
        fn start(script: impl FnMut(&Value) -> Reply + Send + 'static) -> FakeBulb {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let log: Log = Arc::default();
            let script = Arc::new(Mutex::new(script));
            let accept_log = Arc::clone(&log);
            let nudges: Arc<Mutex<usize>> = Arc::default();
            let accept_nudges = Arc::clone(&nudges);
            thread::spawn(move || {
                for (index, stream) in listener.incoming().enumerate() {
                    let Ok(stream) = stream else { return };
                    let (log, script) = (Arc::clone(&accept_log), Arc::clone(&script));
                    let nudges = Arc::clone(&accept_nudges);
                    thread::spawn(move || {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut writer = stream;
                        let mut line = String::new();
                        loop {
                            line.clear();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            assert!(line.ends_with("\r\n"), "request not CRLF-terminated");
                            if line.trim().is_empty() {
                                *nudges.lock().unwrap() += 1;
                                continue;
                            }
                            let request: Value = serde_json::from_str(line.trim()).unwrap();
                            log.lock().unwrap().push((index, request.clone()));
                            let reply = (script.lock().unwrap())(&request);
                            match reply {
                                Reply::Lines(lines) => {
                                    let mut out = String::new();
                                    for l in lines {
                                        out.push_str(&l);
                                        out.push_str("\r\n");
                                    }
                                    let _ = writer.write_all(out.as_bytes());
                                }
                                Reply::Chunks(chunks) => {
                                    for c in chunks {
                                        let _ = writer.write_all(c.as_bytes());
                                        thread::sleep(Duration::from_millis(30));
                                    }
                                }
                                Reply::Hangup => return,
                            }
                        }
                    });
                }
            });
            FakeBulb {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port),
                log,
                nudges,
            }
        }

        /// A well-behaved bulb in `power`, answering `ok` to every write.
        fn simple(power: &'static str) -> FakeBulb {
            Self::start(move |req| match method(req) {
                "get_prop" => Reply::Lines(vec![get_prop_reply(req, power)]),
                _ => Reply::Lines(vec![ok(req)]),
            })
        }

        fn connect(&self) -> LanBulb {
            LanBulb::open(self.addr, BulbInfo::unnamed(Ipv4Addr::LOCALHOST)).unwrap()
        }

        fn requests(&self) -> Vec<Value> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .map(|(_, r)| r.clone())
                .collect()
        }

        fn methods(&self) -> Vec<String> {
            self.requests()
                .iter()
                .map(|r| method(r).to_owned())
                .collect()
        }

        fn connections_used(&self) -> Vec<usize> {
            let mut used: Vec<usize> = self.log.lock().unwrap().iter().map(|(c, _)| *c).collect();
            used.dedup();
            used
        }
    }

    fn method(req: &Value) -> &str {
        req["method"].as_str().unwrap()
    }

    fn ok(req: &Value) -> String {
        json!({"id": req["id"], "result": ["ok"]}).to_string()
    }

    fn get_prop_reply(req: &Value, power: &str) -> String {
        json!({
            "id": req["id"],
            "result": [power, "80", "3000", "16711680", "0", "0", "2", "0", "Lamp"]
        })
        .to_string()
    }

    fn notification(props: Value) -> String {
        json!({"method": "props", "params": props}).to_string()
    }

    // -- client against the fake ------------------------------------------------

    #[test]
    fn state_sends_one_get_prop_and_skips_interleaved_lines() {
        let fake = FakeBulb::start(|req| {
            Reply::Lines(vec![
                notification(json!({"power": "on", "bright": "80"})),
                // A late reply to some earlier, abandoned request.
                json!({"id": 9999, "result": ["ok"]}).to_string(),
                String::new(),
                "garbage".into(),
                get_prop_reply(req, "on"),
            ])
        });
        let mut bulb = fake.connect();
        let state = bulb.state().unwrap();
        assert_eq!(state.power, Power::On);
        assert_eq!(state.brightness, 80);
        assert_eq!(state.ct, 3000);
        assert_eq!(bulb.info().name, "Lamp");

        let requests = fake.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]["params"],
            json!([
                "power",
                "bright",
                "ct",
                "rgb",
                "hue",
                "sat",
                "color_mode",
                "flowing",
                "name"
            ])
        );
    }

    #[test]
    fn reply_split_across_reads_is_reassembled() {
        let fake = FakeBulb::start(|req| {
            let full = format!(
                "{}\r\n{}\r\n",
                notification(json!({"bright": "5"})),
                get_prop_reply(req, "off")
            );
            let (a, b) = full.split_at(full.len() / 2 + 3);
            Reply::Chunks(vec![a.to_owned(), b.to_owned()])
        });
        let mut bulb = fake.connect();
        assert_eq!(bulb.state().unwrap().power, Power::Off);
    }

    #[test]
    fn dropped_connection_reconnects_and_retries_once() {
        let mut first = true;
        let fake = FakeBulb::start(move |req| {
            if std::mem::take(&mut first) {
                Reply::Hangup
            } else {
                Reply::Lines(vec![ok(req)])
            }
        });
        let mut bulb = fake.connect();
        bulb.set_power(false).unwrap();
        assert_eq!(fake.methods(), ["set_power", "set_power"]);
        assert_eq!(
            fake.connections_used().len(),
            2,
            "retry used a new connection"
        );
    }

    #[test]
    fn second_failure_is_reported() {
        let fake = FakeBulb::start(|_| Reply::Hangup);
        let mut bulb = fake.connect();
        assert!(matches!(bulb.set_power(true), Err(Error::Io(_))));
        assert_eq!(fake.methods(), ["set_power", "set_power"]);
    }

    #[test]
    fn a_silent_bulb_is_nudged_once_then_given_up_on() {
        let fake = FakeBulb::start(|_| Reply::Lines(vec![]));
        let mut bulb = fake.connect();
        bulb.reply_timeout = NUDGE_AFTER * 2;
        let start = Instant::now();
        match bulb.set_power(true) {
            Err(Error::Io(e)) => assert!(is_timeout(&e), "{e:?}"),
            other => panic!("{other:?}"),
        }
        let took = start.elapsed();
        assert_eq!(fake.methods(), ["set_power", "set_power"]);
        assert_eq!(fake.connections_used(), [0, 1]);
        // One nudge per connection, then the full deadline on each.
        assert_eq!(*fake.nudges.lock().unwrap(), 2);
        assert!(
            took >= NUDGE_AFTER * 4 && took < NUDGE_AFTER * 6,
            "{took:?}"
        );
    }

    /// A bulb in the lagging state seen on real hardware: on each
    /// connection the first request is answered only once another line
    /// arrives (answering an empty line with an `id` 0 error first); later
    /// requests are answered at once. Returns the address and a count of
    /// empty lines received.
    fn lagging_bulb() -> (SocketAddrV4, Arc<Mutex<usize>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port());
        let nudges: Arc<Mutex<usize>> = Arc::default();
        let counter = Arc::clone(&nudges);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let counter = Arc::clone(&counter);
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut writer = stream;
                    let mut held: Option<String> = None;
                    let mut first = true;
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut out = String::new();
                        if line.trim().is_empty() {
                            *counter.lock().unwrap() += 1;
                            out.push_str(
                                r#"{"id":0, "error":{"code":-1, "message":"invalid command"}}"#,
                            );
                            out.push_str("\r\n");
                        } else {
                            let req: Value = serde_json::from_str(line.trim()).unwrap();
                            let reply = match method(&req) {
                                "get_prop" => get_prop_reply(&req, "on"),
                                _ => ok(&req),
                            };
                            if std::mem::take(&mut first) {
                                held = Some(reply);
                                continue;
                            }
                            out.push_str(&reply);
                            out.push_str("\r\n");
                        }
                        if let Some(reply) = held.take() {
                            out.push_str(&reply);
                            out.push_str("\r\n");
                        }
                        let _ = writer.write_all(out.as_bytes());
                    }
                });
            }
        });
        (addr, nudges)
    }

    #[test]
    fn a_held_back_first_reply_is_released_by_a_nudge() {
        let (addr, nudges) = lagging_bulb();
        let mut bulb = LanBulb::open(addr, BulbInfo::unnamed(Ipv4Addr::LOCALHOST)).unwrap();
        let start = Instant::now();
        bulb.set_power(true).unwrap();
        let took = start.elapsed();
        assert!(took >= NUDGE_AFTER && took < IO_TIMEOUT, "{took:?}");
        assert_eq!(*nudges.lock().unwrap(), 1);

        // Later requests on the same connection need no nudge.
        let start = Instant::now();
        assert!(bulb.state().unwrap().is_on());
        bulb.set_brightness(5).unwrap();
        assert!(start.elapsed() < NUDGE_AFTER, "{:?}", start.elapsed());
        assert_eq!(*nudges.lock().unwrap(), 1);
    }

    #[test]
    fn a_prompt_bulb_is_never_nudged() {
        let fake = FakeBulb::simple("on");
        let mut bulb = fake.connect();
        bulb.state().unwrap();
        bulb.set_brightness(30).unwrap();
        assert_eq!(fake.methods(), ["get_prop", "set_bright"]);
        assert_eq!(*fake.nudges.lock().unwrap(), 0);
    }

    #[test]
    fn bulb_error_is_mapped_and_not_retried() {
        let fake = FakeBulb::start(|req| {
            Reply::Lines(vec![json!({
                "id": req["id"],
                "error": {"code": -1, "message": "unsupported method"}
            })
            .to_string()])
        });
        let mut bulb = fake.connect();
        match bulb.set_power(true) {
            Err(Error::Bulb { code, message }) => {
                assert_eq!(code, -1);
                assert_eq!(message, "unsupported method");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fake.methods(), ["set_power"]);
    }

    #[test]
    fn setters_turn_an_off_bulb_on_first() {
        let fake = FakeBulb::simple("off");
        let mut bulb = fake.connect();
        bulb.state().unwrap();
        bulb.set_brightness(40).unwrap();
        // Now known to be on: no second set_power.
        bulb.set_ct(3500).unwrap();
        assert_eq!(
            fake.methods(),
            ["get_prop", "set_power", "set_bright", "set_ct_abx"]
        );
        assert_eq!(fake.requests()[1]["params"], json!(["on", "smooth", 600]));
    }

    #[test]
    fn setters_on_a_known_on_bulb_send_one_command() {
        let fake = FakeBulb::simple("on");
        let mut bulb = fake.connect();
        bulb.state().unwrap();
        bulb.set_rgb(Rgb::new(255, 0, 128)).unwrap();
        bulb.set_hsv(400, 250).unwrap();
        bulb.set_brightness(0).unwrap();
        bulb.set_ct(9000).unwrap();
        let params: Vec<Value> = fake
            .requests()
            .iter()
            .map(|r| r["params"].clone())
            .collect();
        assert_eq!(
            params,
            [
                json!([
                    "power",
                    "bright",
                    "ct",
                    "rgb",
                    "hue",
                    "sat",
                    "color_mode",
                    "flowing",
                    "name"
                ]),
                json!([16711808, "smooth", 600]),
                json!([359, 100, "smooth", 600]),
                json!([1, "smooth", 600]),
                json!([6500, "smooth", 600]),
            ]
        );
    }

    #[test]
    fn unknown_power_after_connect_turns_on_first() {
        let fake = FakeBulb::simple("on");
        let mut bulb = fake.connect();
        bulb.set_brightness(50).unwrap();
        assert_eq!(fake.methods(), ["set_power", "set_bright"]);
    }

    #[test]
    fn power_off_notification_is_folded_into_the_next_write() {
        // The bulb is switched off by someone else right after our read.
        let fake = FakeBulb::start(|req| match method(req) {
            "get_prop" => Reply::Lines(vec![
                get_prop_reply(req, "on"),
                notification(json!({"power": "off"})),
            ]),
            _ => Reply::Lines(vec![ok(req)]),
        });
        let mut bulb = fake.connect();
        assert!(bulb.state().unwrap().is_on());
        thread::sleep(Duration::from_millis(50));
        bulb.set_rgb(Rgb::new(1, 2, 3)).unwrap();
        assert_eq!(fake.methods(), ["get_prop", "set_power", "set_rgb"]);
    }

    #[test]
    fn stale_on_belief_falls_back_to_power_on_and_retry() {
        let mut rejected = false;
        let fake = FakeBulb::start(move |req| match method(req) {
            "get_prop" => Reply::Lines(vec![get_prop_reply(req, "on")]),
            "set_bright" if !rejected => {
                rejected = true;
                Reply::Lines(vec![json!({
                    "id": req["id"],
                    "error": {"code": -1, "message": "general error"}
                })
                .to_string()])
            }
            _ => Reply::Lines(vec![ok(req)]),
        });
        let mut bulb = fake.connect();
        bulb.state().unwrap();
        bulb.set_brightness(20).unwrap();
        assert_eq!(
            fake.methods(),
            ["get_prop", "set_bright", "set_power", "set_bright"]
        );
    }

    #[test]
    fn quota_error_is_not_retried() {
        let fake = FakeBulb::start(|req| match method(req) {
            "get_prop" => Reply::Lines(vec![get_prop_reply(req, "on")]),
            _ => Reply::Lines(vec![json!({
                "id": req["id"],
                "error": {"code": -1, "message": "client quota exceeded"}
            })
            .to_string()]),
        });
        let mut bulb = fake.connect();
        bulb.state().unwrap();
        assert!(matches!(bulb.set_brightness(20), Err(Error::Bulb { .. })));
        assert_eq!(fake.methods(), ["get_prop", "set_bright"]);
    }

    #[test]
    fn transition_settings_reach_the_wire() {
        let fake = FakeBulb::simple("on");
        let mut bulb = fake.connect();
        bulb.set_transition_ms(0);
        bulb.set_power(true).unwrap();
        bulb.set_transition_ms(5);
        assert_eq!(bulb.transition_ms(), MIN_TRANSITION_MS);
        bulb.set_power(false).unwrap();
        let params: Vec<Value> = fake
            .requests()
            .iter()
            .map(|r| r["params"].clone())
            .collect();
        assert_eq!(
            params,
            [json!(["on", "sudden", 30]), json!(["off", "smooth", 30])]
        );
    }

    #[test]
    fn flows_start_and_stop() {
        let fake = FakeBulb::start(|req| match method(req) {
            "get_prop" => Reply::Lines(vec![get_prop_reply(req, "on")]),
            // A bulb that refuses stop_cf when nothing is flowing.
            "stop_cf" => Reply::Lines(vec![json!({
                "id": req["id"],
                "error": {"code": -1, "message": "no flow"}
            })
            .to_string()]),
            _ => Reply::Lines(vec![ok(req)]),
        });
        let mut bulb = fake.connect();
        bulb.state().unwrap();
        let flow = Flow {
            repeat: 2,
            end: FlowEnd::Stay,
            steps: vec![
                FlowStep::Rgb {
                    rgb: Rgb::new(255, 0, 64),
                    brightness: 100,
                    duration_ms: 600,
                },
                FlowStep::Sleep { duration_ms: 500 },
            ],
        };
        bulb.start_flow(&flow).unwrap();
        // A setter while our own flow runs stops it first.
        bulb.set_ct(4000).unwrap();
        bulb.stop_flow().unwrap();
        assert!(matches!(
            bulb.start_flow(&Flow::default()),
            Err(Error::InvalidInput(_))
        ));
        assert_eq!(
            fake.methods(),
            ["get_prop", "start_cf", "stop_cf", "set_ct_abx", "stop_cf"]
        );
        assert_eq!(
            fake.requests()[1]["params"],
            json!([4, 1, "600,1,16711744,100,500,7,0,0"])
        );
    }

    #[test]
    fn unreachable_bulb_fails_fast() {
        let port = {
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        assert!(matches!(
            LanBulb::open(addr, BulbInfo::unnamed(Ipv4Addr::LOCALHOST)),
            Err(Error::Unreachable(_))
        ));

        let mut bulb = LanBulb {
            info: BulbInfo::unnamed(Ipv4Addr::LOCALHOST),
            transition_ms: DEFAULT_TRANSITION_MS,
            addr,
            conn: None,
            next_id: 1,
            known: Known::NOTHING,
            reply_timeout: IO_TIMEOUT,
        };
        let start = Instant::now();
        assert!(matches!(bulb.state(), Err(Error::Unreachable(_))));
        assert!(matches!(bulb.set_power(true), Err(Error::Unreachable(_))));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn polling_reuses_the_open_connection() {
        let fake = FakeBulb::simple("on");
        let mut bulb = fake.connect();
        for _ in 0..3 {
            bulb.state().unwrap();
        }
        // One connection total: no reachability probe per poll.
        assert_eq!(fake.connections_used(), [0]);
        assert_eq!(fake.methods(), ["get_prop", "get_prop", "get_prop"]);
    }

    #[test]
    fn state_after_a_dropped_connection_probes_and_reconnects() {
        let mut first = true;
        let fake = FakeBulb::start(move |req| {
            if std::mem::take(&mut first) {
                Reply::Hangup
            } else {
                Reply::Lines(vec![get_prop_reply(req, "on")])
            }
        });
        let mut bulb = fake.connect();
        assert!(bulb.state().unwrap().is_on());
        // Connection 0 hung up; 1 was the probe; 2 answered.
        assert_eq!(fake.connections_used(), [0, 2]);
    }

    #[test]
    fn silent_open_connection_fails_over_quickly() {
        // The bulb accepts but never answers on the first connection, as
        // when it has gone away without a FIN; the fast path gives up after
        // STATE_PROBE_TIMEOUT instead of IO_TIMEOUT.
        let mut first = true;
        let fake = FakeBulb::start(move |req| {
            if std::mem::take(&mut first) {
                Reply::Lines(vec![])
            } else {
                Reply::Lines(vec![get_prop_reply(req, "off")])
            }
        });
        let mut bulb = fake.connect();
        let start = Instant::now();
        assert_eq!(bulb.state().unwrap().power, Power::Off);
        let took = start.elapsed();
        assert!(took >= STATE_PROBE_TIMEOUT && took < IO_TIMEOUT, "{took:?}");
    }

    #[test]
    fn dead_idle_connection_is_replaced() {
        // The connection dies while idle (reads hit EOF, as when the bulb
        // hangs up); the next state() notices during its drain and
        // transparently opens a new one.
        let fake = FakeBulb::simple("on");
        let mut bulb = fake.connect();
        bulb.conn
            .as_ref()
            .unwrap()
            .stream
            .shutdown(std::net::Shutdown::Read)
            .unwrap();
        assert!(bulb.state().unwrap().is_on());
    }
}
