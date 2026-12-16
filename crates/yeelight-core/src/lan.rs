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
    /// once if the first attempt fails with an I/O error.
    fn call(&mut self, method: &str, params: &[Value]) -> Result<Vec<Value>> {
        match self.call_once(method, params) {
            Err(Error::Io(e)) => {
                log::info!("{method} to {} failed ({e}); reconnecting", self.addr);
                self.drop_conn();
                let retry = self.call_once(method, params);
                if matches!(retry, Err(Error::Io(_))) {
                    self.drop_conn();
                }
                retry
            }
            other => other,
        }
    }

    fn call_once(&mut self, method: &str, params: &[Value]) -> Result<Vec<Value>> {
        self.sync_notifications();
        let id = self.next_id;
        self.next_id += 1;
        let mut request = json!({"id": id, "method": method, "params": params}).to_string();
        request.push_str("\r\n");

        let conn = self.ensure_conn()?;
        conn.send(request.as_bytes())?;
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            let line = self.conn.as_mut().expect("connected").read_line(deadline)?;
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
        // The socket timeouts are generous; this turns a missing bulb into
        // a one-second failure for the UI's poll loop.
        if !probe_addr(self.addr, STATE_PROBE_TIMEOUT) {
            self.drop_conn();
            return Err(Error::Unreachable(*self.addr.ip()));
        }
        let params: Vec<Value> = STATE_PROPS.iter().map(|&p| p.into()).collect();
        let values = self.call("get_prop", &params)?;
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

