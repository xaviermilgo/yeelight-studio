//! A scripted bulb on 127.0.0.1, for tests here and (through the
//! `fake-bulb` feature) in the crates built on this one. Never part of a
//! normal build.
//!
//! It counts everything a client costs a real bulb: connections accepted,
//! connections open, commands, and how each connection ended.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::lan::LanBulb;
use crate::types::{BulbInfo, Result};

/// What the script does with one request.
pub enum Reply {
    /// Write these lines (each gets `\r\n`) in a single write. No lines:
    /// stay silent.
    Lines(Vec<String>),
    /// Write these raw pieces with a short pause between them.
    Chunks(Vec<String>),
    /// Close the connection without answering.
    Hangup,
}

#[derive(Default)]
struct Seen {
    accepted: usize,
    /// Each request with the index of its connection.
    requests: Vec<(usize, Value)>,
    /// Empty lines received.
    nudges: usize,
    open: HashMap<usize, TcpStream>,
    most_open: usize,
    /// Connections the client reset instead of closing with a FIN.
    resets: usize,
    /// Take connections and requests but answer nothing.
    silent: bool,
}

/// The bulb. Every connection gets an index; each request is logged with
/// its connection's index and answered by the script.
pub struct FakeBulb {
    addr: SocketAddrV4,
    seen: Arc<Mutex<Seen>>,
}

fn lock(seen: &Mutex<Seen>) -> MutexGuard<'_, Seen> {
    seen.lock().unwrap_or_else(|e| e.into_inner())
}

impl FakeBulb {
    pub fn start(script: impl FnMut(&Value) -> Reply + Send + 'static) -> FakeBulb {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Seen>> = Arc::default();
        let script = Arc::new(Mutex::new(script));
        let accept_seen = Arc::clone(&seen);
        thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                let Ok(stream) = stream else { return };
                {
                    let mut seen = lock(&accept_seen);
                    seen.accepted += 1;
                    seen.open.insert(index, stream.try_clone().unwrap());
                    seen.most_open = seen.most_open.max(seen.open.len());
                }
                let (seen, script) = (Arc::clone(&accept_seen), Arc::clone(&script));
                thread::spawn(move || {
                    let ended = serve(stream, index, &seen, |r| (script.lock().unwrap())(r));
                    let mut seen = lock(&seen);
                    seen.open.remove(&index);
                    if ended.is_err() {
                        seen.resets += 1;
                    }
                });
            }
        });
        FakeBulb {
            addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port),
            seen,
        }
    }

    /// A well-behaved bulb in `power`, answering `ok` to every write.
    pub fn simple(power: &'static str) -> FakeBulb {
        Self::start(move |req| match method(req) {
            "get_prop" => Reply::Lines(vec![get_prop_reply(req, power)]),
            _ => Reply::Lines(vec![ok(req)]),
        })
    }

    pub fn addr(&self) -> SocketAddrV4 {
        self.addr
    }

    /// Open the one connection a [`LanBulb`] has, without touching the
    /// saved config.
    pub fn connect(&self) -> LanBulb {
        self.try_connect().unwrap()
    }

    pub fn try_connect(&self) -> Result<LanBulb> {
        LanBulb::open(self.addr, BulbInfo::unnamed(Ipv4Addr::LOCALHOST))
    }

    /// Send `line` on every open connection, as the bulb does with its
    /// notifications.
    pub fn push(&self, line: &str) {
        for stream in lock(&self.seen).open.values_mut() {
            let _ = stream.write_all(format!("{line}\r\n").as_bytes());
        }
    }

    /// Announce changed properties to every client.
    pub fn announce(&self, props: &[(&str, &str)]) {
        let props = props.iter().map(|&(k, v)| (k.to_owned(), v.into()));
        self.push(&notification(Value::Object(props.collect())));
    }

    /// Stop (or start again) answering, as an unwell bulb does: it still
    /// accepts connections.
    pub fn set_silent(&self, silent: bool) {
        lock(&self.seen).silent = silent;
    }

    /// Hang up on every client.
    pub fn hang_up(&self) {
        for stream in lock(&self.seen).open.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub fn requests(&self) -> Vec<Value> {
        let seen = lock(&self.seen);
        seen.requests.iter().map(|(_, r)| r.clone()).collect()
    }

    pub fn methods(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|r| method(r).to_owned())
            .collect()
    }

    /// Indices of the connections that carried requests, in order.
    pub fn connections_used(&self) -> Vec<usize> {
        let seen = lock(&self.seen);
        let mut used: Vec<usize> = seen.requests.iter().map(|(c, _)| *c).collect();
        used.dedup();
        used
    }

    /// Connections accepted so far, used or not.
    pub fn accepted(&self) -> usize {
        lock(&self.seen).accepted
    }

    pub fn open_now(&self) -> usize {
        lock(&self.seen).open.len()
    }

    /// The most connections open at once.
    pub fn most_open(&self) -> usize {
        lock(&self.seen).most_open
    }

    pub fn resets(&self) -> usize {
        lock(&self.seen).resets
    }

    pub fn nudges(&self) -> usize {
        lock(&self.seen).nudges
    }
}

/// Answer requests until the connection ends: `Ok` after a FIN or our own
/// hang-up, `Err` after a reset.
fn serve(
    stream: TcpStream,
    index: usize,
    seen: &Mutex<Seen>,
    mut script: impl FnMut(&Value) -> Reply,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        assert!(line.ends_with("\r\n"), "request not CRLF-terminated");
        if line.trim().is_empty() {
            lock(seen).nudges += 1;
            continue;
        }
        let request: Value = serde_json::from_str(line.trim()).unwrap();
        {
            let mut seen = lock(seen);
            seen.requests.push((index, request.clone()));
            if seen.silent {
                continue;
            }
        }
        match script(&request) {
            Reply::Lines(lines) => {
                let out: String = lines.iter().map(|l| format!("{l}\r\n")).collect();
                let _ = writer.write_all(out.as_bytes());
            }
            Reply::Chunks(chunks) => {
                for c in chunks {
                    let _ = writer.write_all(c.as_bytes());
                    thread::sleep(Duration::from_millis(30));
                }
            }
            Reply::Hangup => return Ok(()),
        }
    }
}

pub fn method(req: &Value) -> &str {
    req["method"].as_str().unwrap()
}

pub fn ok(req: &Value) -> String {
    json!({"id": req["id"], "result": ["ok"]}).to_string()
}

pub fn get_prop_reply(req: &Value, power: &str) -> String {
    json!({
        "id": req["id"],
        "result": [power, "80", "3000", "16711680", "0", "0", "2", "0", "Lamp"]
    })
    .to_string()
}

pub fn notification(props: Value) -> String {
    json!({"method": "props", "params": props}).to_string()
}
