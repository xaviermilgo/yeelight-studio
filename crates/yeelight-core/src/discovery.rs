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

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::lan::{LAN_PORT, STATE_PROBE_TIMEOUT};
use crate::types::{BulbInfo, Result, DEFAULT_BULB_NAME};

/// SSDP multicast group and port used by Yeelight bulbs.
pub const SSDP_ADDR: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1982);
/// Timeout used by callers that have no better value (UI, `discover_and_connect`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
/// Per-host connect timeout in the /24 scan.
pub const SCAN_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// Concurrent connection attempts in the /24 scan.
const SCAN_WORKERS: usize = 64;

/// The search request, byte for byte as the spec requires (the start line
/// and header values are case sensitive; every line ends in CRLF).
const M_SEARCH: &str = "M-SEARCH * HTTP/1.1\r\n\
                        HOST: 239.255.255.250:1982\r\n\
                        MAN: \"ssdp:discover\"\r\n\
                        ST: wifi_bulb\r\n\r\n";

/// A bulb and, if finding it took a TCP connection, that connection, so the
/// caller can use it instead of costing the bulb a second one.
#[derive(Debug)]
pub(crate) struct Found {
    pub info: BulbInfo,
    pub stream: Option<TcpStream>,
}

/// Run the three discovery layers. `timeout` bounds the SSDP wait; probe and
/// scan use their own short timeouts, so the worst case is roughly
/// `timeout + 1 s + a few seconds of scan`.
///
/// `Ok(None)` when nothing is found. `Err` only for local failures that make
/// every layer impossible (for example, no IPv4 socket can be created).
pub fn discover(timeout: Duration) -> Result<Option<BulbInfo>> {
    Ok(locate(timeout)?.map(|found| found.info))
}

/// [`discover`], keeping the connection.
pub(crate) fn locate(timeout: Duration) -> Result<Option<Found>> {
    // SSDP stops at the first answer instead of waiting out `timeout`.
    let found = locate_with(
        || ssdp_collect(SSDP_ADDR.into(), timeout, true),
        Config::load().ip,
        LAN_PORT,
        scan_subnet,
    )?;
    if let Some(found) = &found {
        remember_ip(found.info.ip);
    }
    Ok(found)
}

fn locate_with(
    ssdp: impl FnOnce() -> Result<Vec<BulbInfo>>,
    saved: Option<Ipv4Addr>,
    port: u16,
    scan: impl FnOnce() -> Option<(Ipv4Addr, TcpStream)>,
) -> Result<Option<Found>> {
    // 1. SSDP, which needs no connection.
    let ssdp_error = match ssdp() {
        Ok(found) => {
            if let Some(info) = found.into_iter().next() {
                log::info!("found {} ({}) via SSDP", info.ip, info.name);
                return Ok(Some(Found { info, stream: None }));
            }
            None
        }
        Err(e) => {
            // Common on filtered networks or without a multicast route.
            log::debug!("SSDP search failed: {e}");
            Some(e)
        }
    };

    // 2. The saved address.
    if let Some(ip) = saved {
        if let Some(stream) = dial(SocketAddrV4::new(ip, port), STATE_PROBE_TIMEOUT) {
            log::info!("found {ip} at the saved address");
            return Ok(Some(Found {
                info: BulbInfo::unnamed(ip),
                stream: Some(stream),
            }));
        }
        log::debug!("saved address {ip} does not answer");
    }

    // 3. Scan the local /24.
    if let Some((ip, stream)) = scan() {
        log::info!("found {ip} by scanning the local subnet");
        return Ok(Some(Found {
            info: BulbInfo::unnamed(ip),
            stream: Some(stream),
        }));
    }

    // Every layer came up empty. Only report an error when even the UDP
    // socket could not be made and there is no local address to scan from,
    // i.e. nothing could have been tried at all.
    match ssdp_error {
        Some(e) if local_ipv4().is_none() => Err(e),
        _ => Ok(None),
    }
}

/// Save `ip` as the last known bulb address unless it already is.
/// Failures are logged, not returned: discovery still succeeded.
pub(crate) fn remember_ip(ip: Ipv4Addr) {
    if Config::load().ip == Some(ip) {
        return;
    }
    if let Err(e) = Config::update(|c| c.ip = Some(ip)) {
        log::warn!(
            "could not save the bulb address to {}: {e}",
            Config::path().display()
        );
    }
}

/// Layer 1 alone: every distinct bulb that answers SSDP within `timeout`.
pub fn ssdp_search(timeout: Duration) -> Result<Vec<BulbInfo>> {
    ssdp_collect(SSDP_ADDR.into(), timeout, false)
}

/// Send the M-SEARCH to `target` and collect distinct (by IP) responders
/// until `timeout`, or until the first one when `first_only`.
fn ssdp_collect(target: SocketAddr, timeout: Duration, first_only: bool) -> Result<Vec<BulbInfo>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_multicast_ttl_v4(2)?;
    // UDP multicast over Wi-Fi is lossy; a second copy is cheap insurance.
    for _ in 0..2 {
        socket.send_to(M_SEARCH.as_bytes(), target)?;
    }

    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut buf = [0u8; 2048];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(remaining))?;
        let len = match socket.recv_from(&mut buf) {
            Ok((len, _)) => len,
            Err(e) if is_timeout(&e) => break,
            Err(e) => return Err(e.into()),
        };
        let text = String::from_utf8_lossy(&buf[..len]);
        if let Some(info) = parse_ssdp_response(&text) {
            if seen.insert(info.ip) {
                found.push(info);
                if first_only {
                    break;
                }
            }
        }
    }
    Ok(found)
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Parse one SSDP response (a `HTTP/1.1 200 OK` header block). `None` if it
/// is not a Yeelight response or has no usable `Location`. Missing `name`
/// becomes [`crate::DEFAULT_BULB_NAME`]; missing `model` becomes `""`.
///
/// The bulb's periodic `NOTIFY * HTTP/1.1` advertisement carries the same
/// headers and is accepted too.
pub fn parse_ssdp_response(response: &str) -> Option<BulbInfo> {
    let mut lines = response.lines();
    let start = lines.next()?.trim();
    if !(start.eq_ignore_ascii_case("HTTP/1.1 200 OK") || start.starts_with("NOTIFY * HTTP/1.1")) {
        return None;
    }

    let (mut location, mut name, mut model) = (None, None, None);
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "location" => location = Some(value),
            "name" => name = Some(value),
            "model" => model = Some(value),
            _ => {}
        }
    }

    // yeelight://192.168.1.239:55443
    let host_port = location?.strip_prefix("yeelight://")?;
    let host = host_port.split(['/', ':']).next()?;
    let ip = host.parse::<Ipv4Addr>().ok()?;
    if ip.is_unspecified() {
        return None;
    }

    Some(BulbInfo {
        ip,
        name: name
            .filter(|n| !n.is_empty())
            .unwrap_or(DEFAULT_BULB_NAME)
            .to_owned(),
        model: model.unwrap_or_default().to_owned(),
    })
}

/// Layer 3 alone: the first host on the local /24 with port 55443 open, and
/// the connection to it.
fn scan_subnet() -> Option<(Ipv4Addr, TcpStream)> {
    let local = local_ipv4()?;
    let [a, b, c, _] = local.octets();
    let hosts: Vec<Ipv4Addr> = (1..=254)
        .map(|d| Ipv4Addr::new(a, b, c, d))
        .filter(|ip| *ip != local)
        .collect();
    scan_hosts(&hosts, LAN_PORT, SCAN_PROBE_TIMEOUT, SCAN_WORKERS)
}

/// Probe `hosts` on `port` with up to `workers` connections in flight and
/// return the first that accepts. Workers stop picking up new hosts once one
/// is found, so the call returns within about one `timeout` of the hit.
fn scan_hosts(
    hosts: &[Ipv4Addr],
    port: u16,
    timeout: Duration,
    workers: usize,
) -> Option<(Ipv4Addr, TcpStream)> {
    let next = AtomicUsize::new(0);
    let done = AtomicBool::new(false);
    let hit = Mutex::new(None);
    thread::scope(|scope| {
        for _ in 0..workers.clamp(1, hosts.len().max(1)) {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let Some(&ip) = hosts.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if let Some(stream) = dial(SocketAddrV4::new(ip, port), timeout) {
                        let mut hit = hit.lock().unwrap_or_else(|e| e.into_inner());
                        hit.get_or_insert((ip, stream));
                        done.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    hit.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// True if a TCP connection to `ip:55443` succeeds within `timeout`.
pub fn probe(ip: Ipv4Addr, timeout: Duration) -> bool {
    dial(SocketAddrV4::new(ip, LAN_PORT), timeout).is_some()
}

fn dial(addr: SocketAddrV4, timeout: Duration) -> Option<TcpStream> {
    TcpStream::connect_timeout(&addr.into(), timeout).ok()
}

/// This machine's primary IPv4 address (the source address of the default
/// route), without sending any packets.
pub fn local_ipv4() -> Option<Ipv4Addr> {
    // Connecting a UDP socket only selects a route and source address.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(addr) if !addr.ip().is_unspecified() && !addr.ip().is_loopback() => {
            Some(*addr.ip())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const SPEC_RESPONSE: &str = "HTTP/1.1 200 OK\r\n\
        Cache-Control: max-age=3600\r\n\
        Date: \r\n\
        Ext: \r\n\
        Location: yeelight://192.168.1.239:55443\r\n\
        Server: POSIX UPnP/1.0 YGLC/1\r\n\
        id: 0x000000000015243f\r\n\
        model: color\r\n\
        fw_ver: 18\r\n\
        support: get_prop set_default set_power toggle set_bright start_cf stop_cf\r\n\
        power: on\r\n\
        bright: 100\r\n\
        color_mode: 2\r\n\
        ct: 4000\r\n\
        rgb: 16711680\r\n\
        hue: 100\r\n\
        sat: 35\r\n\
        name: my_bulb\r\n\r\n";

    #[test]
    fn m_search_matches_spec() {
        assert_eq!(
            M_SEARCH,
            "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1982\r\nMAN: \"ssdp:discover\"\r\nST: wifi_bulb\r\n\r\n"
        );
    }

    #[test]
    fn parses_spec_example() {
        let info = parse_ssdp_response(SPEC_RESPONSE).unwrap();
        assert_eq!(info.ip, Ipv4Addr::new(192, 168, 1, 239));
        assert_eq!(info.name, "my_bulb");
        assert_eq!(info.model, "color");
    }

    #[test]
    fn header_names_are_case_insensitive_and_lf_only_is_fine() {
        let text =
            "HTTP/1.1 200 OK\nLOCATION: yeelight://10.0.0.5:55443\nMODEL: mono\nNAME: Desk lamp\n";
        let info = parse_ssdp_response(text).unwrap();
        assert_eq!(info.ip, Ipv4Addr::new(10, 0, 0, 5));
        assert_eq!(info.model, "mono");
        assert_eq!(info.name, "Desk lamp");
    }

    #[test]
    fn missing_or_empty_name_and_model_use_defaults() {
        let info = parse_ssdp_response(
            "HTTP/1.1 200 OK\r\nLocation: yeelight://10.0.0.5:55443\r\nname: \r\n",
        )
        .unwrap();
        assert_eq!(info.name, DEFAULT_BULB_NAME);
        assert_eq!(info.model, "");
    }

    #[test]
    fn accepts_notify_advertisement() {
        let text = "NOTIFY * HTTP/1.1\r\nHost: 239.255.255.250:1982\r\nLocation: yeelight://10.0.0.6:55443\r\nNTS: ssdp:alive\r\n";
        assert_eq!(
            parse_ssdp_response(text).unwrap().ip,
            Ipv4Addr::new(10, 0, 0, 6)
        );
    }

    #[test]
    fn rejects_non_yeelight_responses() {
        for text in [
            "",
            "garbage",
            // Our own M-SEARCH echoed back by multicast loopback.
            M_SEARCH,
            // Some other SSDP device.
            "HTTP/1.1 200 OK\r\nLocation: http://192.168.1.1:1900/desc.xml\r\nST: upnp:rootdevice\r\n",
            // No location.
            "HTTP/1.1 200 OK\r\nmodel: color\r\n",
            // Unusable location.
            "HTTP/1.1 200 OK\r\nLocation: yeelight://bulb.local:55443\r\n",
            "HTTP/1.1 200 OK\r\nLocation: yeelight://0.0.0.0:55443\r\n",
            "HTTP/1.1 404 Not Found\r\nLocation: yeelight://10.0.0.5:55443\r\n",
        ] {
            assert_eq!(parse_ssdp_response(text), None, "{text:?}");
        }
    }

    /// A fake bulb answering the M-SEARCH over loopback UDP: checks the
    /// request text and replies twice (duplicates must be folded).
    #[test]
    fn ssdp_round_trip_against_fake_responder() {
        let responder = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        responder
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let target = responder.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let mut buf = [0u8; 1024];
            let (len, from) = responder.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..len], M_SEARCH.as_bytes());
            for _ in 0..2 {
                responder.send_to(SPEC_RESPONSE.as_bytes(), from).unwrap();
            }
        });
        let found = ssdp_collect(target, Duration::from_millis(500), false).unwrap();
        handle.join().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "my_bulb");
    }

    #[test]
    fn ssdp_times_out_empty() {
        // Nothing listens here; the reply never comes.
        let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let target = silent.local_addr().unwrap();
        let start = Instant::now();
        let found = ssdp_collect(target, Duration::from_millis(200), true).unwrap();
        assert!(found.is_empty());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn probe_and_scan_find_the_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        assert!(dial(addr, Duration::from_secs(1)).is_some());

        // Other loopback addresses refuse this port, so only 127.0.0.1 hits.
        let hosts: Vec<Ipv4Addr> = (2..=40)
            .map(|d| Ipv4Addr::new(127, 0, 0, d))
            .chain([Ipv4Addr::LOCALHOST])
            .collect();
        let scan = |hosts: &[Ipv4Addr]| {
            scan_hosts(hosts, port, Duration::from_millis(300), 8).map(|(ip, _)| ip)
        };
        assert_eq!(scan(&hosts), Some(Ipv4Addr::LOCALHOST));
        drop(listener);
        assert!(dial(addr, Duration::from_millis(300)).is_none());
        assert_eq!(scan(&hosts), None);
        assert_eq!(scan(&[]), None);
    }

    #[test]
    fn finding_a_bulb_costs_at_most_one_connection() {
        let fake = crate::fake::FakeBulb::simple("on");
        let ip = *fake.addr().ip();
        let port = fake.addr().port();
        let no_scan = || panic!("scanned although the bulb was found");

        // SSDP's answer is enough by itself.
        let ssdp = || Ok(vec![BulbInfo::unnamed(ip)]);
        let found = locate_with(ssdp, Some(ip), port, no_scan).unwrap().unwrap();
        assert!(found.stream.is_none());

        // The saved address hands over the connection it was found with.
        let quiet = || Ok(Vec::new());
        let found = locate_with(quiet, Some(ip), port, no_scan)
            .unwrap()
            .unwrap();
        assert!(found.stream.is_some());
        // The accept count is the bulb's, which runs behind the client.
        thread::sleep(Duration::from_millis(50));
        assert_eq!(fake.accepted(), 1);
    }
}
