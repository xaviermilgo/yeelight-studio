//! Thin wrappers over NetworkManager's `nmcli` and iproute2's `ip`, run as
//! the current user. Command runners return `Error::Command` when the
//! program is missing, times out, or exits non-zero.
//!
//! Owner: `feat/provisioning`.
//!
//! The `parse_*` functions are pure, so they can be unit-tested against
//! captured output. `nmcli -t` escapes `:` and `\` inside fields as `\:` and
//! `\\`; parsers must unescape.
//!
//! Every child runs with `LC_ALL=C`, because nmcli translates values such
//! as the `ACTIVE` column's `yes`/`no`.

use std::io::Read;
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::types::{Error, Result};

/// Default timeout for an `nmcli` invocation.
pub const NMCLI_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for `nmcli device wifi connect`.
pub const WIFI_CONNECT_TIMEOUT: Duration = Duration::from_secs(45);

/// Timeout for `ip`, which answers from the kernel immediately.
const IP_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a running child is polled for exit.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// One access point in range. A network has a row per access point, so one
/// name can be on several frequencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleNetwork {
    pub ssid: String,
    /// This computer is joined to it.
    pub active: bool,
    pub freq_mhz: u32,
    /// 0 to 100.
    pub signal: u8,
    /// Such as `WPA2`; empty for an open network.
    pub security: String,
}

impl VisibleNetwork {
    /// On 2.4 GHz, the only band the bulb's radio has.
    pub fn is_2_4ghz(&self) -> bool {
        (2400..=2500).contains(&self.freq_mhz)
    }
}

/// Whether the bulb could join a network, judged by what is in range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// On 2.4 GHz, whatever else it is on too.
    Joinable,
    /// In range, but not on 2.4 GHz.
    WrongBand,
    /// Hidden, out of range or misspelt: there is no telling.
    NotVisible,
}

/// Whether the bulb could join the network called `ssid`.
pub fn reach(networks: &[VisibleNetwork], ssid: &str) -> Reach {
    let mut reach = Reach::NotVisible;
    for network in networks.iter().filter(|n| n.ssid == ssid) {
        if network.is_2_4ghz() {
            return Reach::Joinable;
        }
        reach = Reach::WrongBand;
    }
    reach
}

/// Names of the networks the bulb could join, strongest first, without the
/// setup networks of bulbs.
pub fn joinable_ssids(networks: &[VisibleNetwork]) -> Vec<String> {
    let mut usable: Vec<_> = networks
        .iter()
        .filter(|n| n.is_2_4ghz() && !is_bulb_ap(&n.ssid))
        .collect();
    usable.sort_by_key(|n| std::cmp::Reverse(n.signal));
    let mut names: Vec<String> = Vec::new();
    for network in usable {
        if !names.contains(&network.ssid) {
            names.push(network.ssid.clone());
        }
    }
    names
}

/// True for a Yeelight pairing AP: starts with `yeelink-` or contains
/// `yeelight` (case-insensitive).
pub fn is_bulb_ap(ssid: &str) -> bool {
    let lower = ssid.to_lowercase();
    lower.starts_with("yeelink-") || lower.contains("yeelight")
}

/// Visible SSIDs (`nmcli -t -f SSID,SIGNAL device wifi list`), non-empty,
/// in nmcli's order.
///
/// nmcli lists one row per access point, so an SSID served by several
/// access points appears once, at its first position.
pub fn wifi_ssids() -> Result<Vec<String>> {
    let out = nmcli(&["-t", "-f", "SSID,SIGNAL", "device", "wifi", "list"])?;
    Ok(parse_ssid_list(&out))
}

/// The first visible SSID for which [`is_bulb_ap`] holds.
pub fn find_bulb_ap() -> Result<Option<String>> {
    Ok(wifi_ssids()?.into_iter().find(|s| is_bulb_ap(s)))
}

/// Every access point in range that gives its name
/// (`nmcli -t -f ACTIVE,SSID,FREQ,SIGNAL,SECURITY device wifi list`).
/// nmcli scans first when its last scan is more than 30 s old.
pub fn visible_networks() -> Result<Vec<VisibleNetwork>> {
    let out = nmcli(&[
        "-t",
        "-f",
        "ACTIVE,SSID,FREQ,SIGNAL,SECURITY",
        "device",
        "wifi",
        "list",
    ])?;
    Ok(parse_networks(&out))
}

/// SSID this machine is currently joined to
/// (`nmcli -t -f ACTIVE,SSID device wifi list`).
///
/// Uses `--rescan no`: the active network is known without a fresh scan.
pub fn current_ssid() -> Result<Option<String>> {
    let out = nmcli(&[
        "-t",
        "-f",
        "ACTIVE,SSID",
        "device",
        "wifi",
        "list",
        "--rescan",
        "no",
    ])?;
    Ok(parse_active_ssid(&out))
}

/// Name of the active NetworkManager Wi-Fi connection profile
/// (`nmcli -t -f NAME,TYPE connection show --active`).
pub fn active_wifi_connection() -> Result<Option<String>> {
    let out = nmcli(&["-t", "-f", "NAME,TYPE", "connection", "show", "--active"])?;
    Ok(parse_active_wifi_connection(&out))
}

/// Saved PSK of a connection profile
/// (`nmcli -s -g 802-11-wireless-security.psk connection show <name>`).
/// `Ok(None)` when empty or not revealed.
///
/// The result is a secret: callers must not log it.
pub fn connection_psk(connection: &str) -> Result<Option<String>> {
    let out = nmcli(&[
        "-s",
        "-g",
        "802-11-wireless-security.psk",
        "connection",
        "show",
        "id",
        connection,
    ])?;
    Ok(parse_psk(&out))
}

/// `nmcli device wifi connect <ssid>` with `timeout`.
pub fn connect_wifi(ssid: &str, timeout: Duration) -> Result<()> {
    // `--wait` lets nmcli give up cleanly a little before we would kill it.
    let wait = timeout.as_secs().saturating_sub(2).max(1).to_string();
    run(
        "nmcli",
        &["--wait", &wait, "device", "wifi", "connect", ssid],
        timeout,
    )
    .map(drop)
}

/// Default IPv4 gateway (`ip -4 route show default`).
pub fn gateway_ip() -> Result<Option<Ipv4Addr>> {
    let out = run("ip", &["-4", "route", "show", "default"], IP_TIMEOUT)?;
    Ok(parse_default_gateway(&out))
}

/// The default gateway reached through a Wi-Fi interface, falling back to
/// [`gateway_ip`]. On a machine with both Ethernet and Wi-Fi, the first
/// default route is usually the wired one, not the bulb's AP.
pub(crate) fn wifi_gateway_ip() -> Result<Option<Ipv4Addr>> {
    let routes = run("ip", &["-4", "route", "show", "default"], IP_TIMEOUT)?;
    let devices = nmcli(&["-t", "-f", "DEVICE,TYPE", "device", "status"]).unwrap_or_default();
    let wifi = parse_wifi_devices(&devices);
    Ok(parse_default_routes(&routes)
        .iter()
        .find(|(_, dev)| dev.as_deref().is_some_and(|d| wifi.iter().any(|w| w == d)))
        .map(|(gw, _)| *gw)
        .or_else(|| parse_default_gateway(&routes)))
}

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

/// Split one line of `nmcli -t` output into unescaped fields.
fn split_terse(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    fields.last_mut().expect("never empty").push(next);
                }
            }
            ':' => fields.push(String::new()),
            _ => fields.last_mut().expect("never empty").push(c),
        }
    }
    fields
}

/// Parse `SSID:SIGNAL` lines into SSIDs (unescaped, empty ones dropped).
pub fn parse_ssid_list(output: &str) -> Vec<String> {
    let mut ssids: Vec<String> = Vec::new();
    for line in output.lines() {
        let Some(ssid) = split_terse(line).into_iter().next() else {
            continue;
        };
        if !ssid.is_empty() && !ssids.contains(&ssid) {
            ssids.push(ssid);
        }
    }
    ssids
}

/// Parse `ACTIVE:SSID:FREQ:SIGNAL:SECURITY` lines, where `FREQ` looks like
/// `2437 MHz`. Rows without a name or a readable frequency are dropped.
pub fn parse_networks(output: &str) -> Vec<VisibleNetwork> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = split_terse(line).into_iter();
            let active = fields.next()? == "yes";
            let ssid = fields.next().filter(|s| !s.is_empty())?;
            let freq_mhz = fields.next()?.split_whitespace().next()?.parse().ok()?;
            Some(VisibleNetwork {
                ssid,
                active,
                freq_mhz,
                signal: fields.next()?.parse().unwrap_or(0),
                security: fields.next().unwrap_or_default(),
            })
        })
        .collect()
}

/// Parse `ACTIVE:SSID` lines; the SSID of the first `yes:` line.
pub fn parse_active_ssid(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut fields = split_terse(line).into_iter();
        let active = fields.next()?;
        let ssid = fields.next()?;
        (active == "yes" && !ssid.is_empty()).then_some(ssid)
    })
}

/// Parse `NAME:TYPE` lines; the name of the first wireless profile.
pub fn parse_active_wifi_connection(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut fields = split_terse(line).into_iter();
        let name = fields.next()?;
        let kind = fields.next()?;
        (kind == "802-11-wireless" || kind == "wifi")
            .then_some(name)
            .filter(|n| !n.is_empty())
    })
}

/// Parse `default via A.B.C.D ...`.
pub fn parse_default_gateway(output: &str) -> Option<Ipv4Addr> {
    parse_default_routes(output).first().map(|(gw, _)| *gw)
}

/// Every `default via A.B.C.D [dev X]` route, in order.
fn parse_default_routes(output: &str) -> Vec<(Ipv4Addr, Option<String>)> {
    output
        .lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.first() != Some(&"default") {
                return None;
            }
            let after = |key: &str| {
                words
                    .windows(2)
                    .find(|w| w[0] == key)
                    .map(|w| w[1].to_owned())
            };
            let gateway = after("via")?.parse().ok()?;
            Some((gateway, after("dev")))
        })
        .collect()
}

/// `DEVICE:TYPE` lines from `nmcli device status`; the Wi-Fi device names.
fn parse_wifi_devices(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = split_terse(line).into_iter();
            let device = fields.next()?;
            (fields.next()? == "wifi").then_some(device)
        })
        .collect()
}

/// `nmcli -g` output for one secret: the value is escaped like `-t` fields,
/// followed by a newline. Only the line ending is stripped, since spaces may
/// belong to the passphrase.
fn parse_psk(output: &str) -> Option<String> {
    let line = output.lines().next().unwrap_or("");
    let mut psk = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                psk.push(next);
            }
        } else {
            psk.push(c);
        }
    }
    (!psk.is_empty()).then_some(psk)
}

// ---------------------------------------------------------------------------
// Process execution
// ---------------------------------------------------------------------------

fn nmcli(args: &[&str]) -> Result<String> {
    run("nmcli", args, NMCLI_TIMEOUT)
}

/// Run `program` with `args`, returning stdout. Kills the child and returns
/// `Error::Command` after `timeout`.
fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String> {
    let command_error = |message: String| Error::Command {
        program: program.to_owned(),
        message,
    };
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            command_error(if e.kind() == std::io::ErrorKind::NotFound {
                missing_program_hint(program)
            } else {
                format!("could not start it: {e}")
            })
        })?;

    // Drain both pipes on threads so a chatty child cannot block on a full
    // pipe while we wait for it.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut text);
            }
            String::from_utf8_lossy(&text).into_owned()
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(command_error(format!(
                "did not finish within {} s",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        let detail = stderr.trim();
        let detail = if detail.is_empty() {
            stdout.trim()
        } else {
            detail
        };
        Err(command_error(if detail.is_empty() {
            format!("exited with {status}")
        } else {
            detail.to_owned()
        }))
    }
}

fn missing_program_hint(program: &str) -> String {
    match program {
        "nmcli" => "not found. Wi-Fi setup needs NetworkManager's nmcli; install \
                    NetworkManager (package `network-manager` or `NetworkManager`) \
                    or set up the bulb with the Yeelight app instead"
            .to_owned(),
        "ip" => "not found. Install iproute2 (package `iproute2`)".to_owned(),
        _ => "not found on PATH".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixtures are invented; they follow the shape of nmcli 1.36 output.

    #[test]
    fn bulb_ap_names() {
        assert!(is_bulb_ap("yeelink-light-color1_miap1a2b"));
        assert!(is_bulb_ap("Yeelink-Light-mono1_miapffff"));
        assert!(is_bulb_ap("my YeeLight setup"));
        assert!(!is_bulb_ap("HomeNet"));
        assert!(!is_bulb_ap("light-yeelink"));
        assert!(!is_bulb_ap(""));
    }

    #[test]
    fn terse_split_unescapes() {
        assert_eq!(split_terse(r"a\:b:c\\d:"), ["a:b", r"c\d", ""]);
        assert_eq!(split_terse(""), [""]);
    }

    #[test]
    fn ssid_list() {
        let out = "\
CafeNet:82
:75
Lab\\:Floor\\:2:64
yeelink-light-color1_miap9f3c:58
CafeNet:41
back\\\\slash:30
";
        assert_eq!(
            parse_ssid_list(out),
            [
                "CafeNet",
                "Lab:Floor:2",
                "yeelink-light-color1_miap9f3c",
                r"back\slash"
            ]
        );
        assert!(parse_ssid_list("").is_empty());
        assert!(parse_ssid_list(":90\n:12\n").is_empty());
    }

    const NETWORKS: &str = "\
no:Home:2437 MHz:55:WPA2
yes:Home:5180 MHz:80:WPA2
no:Home-5G:5765 MHz:90:WPA2 WPA3
no:Attic\\: up\\\\down:2412 MHz:70:
no::2462 MHz:60:WPA2
no:yeelink-light-color1_miap9f3c:2437 MHz:99:
no:Home:2462 MHz:75:WPA2
no:Broken:-- MHz:50:WPA2
";

    #[test]
    fn networks_with_their_frequencies() {
        let all = parse_networks(NETWORKS);
        assert_eq!(all.len(), 6, "{all:?}");
        assert_eq!(
            all[1],
            VisibleNetwork {
                ssid: "Home".into(),
                active: true,
                freq_mhz: 5180,
                signal: 80,
                security: "WPA2".into(),
            }
        );
        assert_eq!(all[2].security, "WPA2 WPA3");
        assert_eq!(all[3].ssid, r"Attic: up\down");
        assert_eq!((all[3].freq_mhz, all[3].signal), (2412, 70));
        assert_eq!(all[3].security, "");
        assert!(parse_networks("").is_empty());
    }

    #[test]
    fn reach_goes_by_the_band() {
        let all = parse_networks(NETWORKS);
        assert_eq!(reach(&all, "Home"), Reach::Joinable, "on both bands");
        assert_eq!(reach(&all, "Home-5G"), Reach::WrongBand);
        assert_eq!(reach(&all, r"Attic: up\down"), Reach::Joinable);
        assert_eq!(reach(&all, "home"), Reach::NotVisible, "case matters");
        assert_eq!(reach(&[], "Home"), Reach::NotVisible);
    }

    #[test]
    fn joinable_names_are_strongest_first() {
        assert_eq!(
            joinable_ssids(&parse_networks(NETWORKS)),
            ["Home", r"Attic: up\down"]
        );
    }

    #[test]
    fn active_ssid() {
        let out = "no:CafeNet\nyes:Attic\\: 5GHz\nno:Other\n";
        assert_eq!(parse_active_ssid(out).as_deref(), Some("Attic: 5GHz"));
        // No active connection.
        assert_eq!(parse_active_ssid("no:CafeNet\nno:Other\n"), None);
        assert_eq!(parse_active_ssid(""), None);
        // Active but hidden (empty SSID) is not usable.
        assert_eq!(parse_active_ssid("yes:\nno:CafeNet\n"), None);
    }

    #[test]
    fn active_wifi_connection() {
        let out = "\
Wired connection 1:802-3-ethernet
Attic\\: upstairs:802-11-wireless
lo:loopback
";
        assert_eq!(
            parse_active_wifi_connection(out).as_deref(),
            Some("Attic: upstairs")
        );
        assert_eq!(
            parse_active_wifi_connection("Wired connection 1:802-3-ethernet\n"),
            None
        );
        assert_eq!(parse_active_wifi_connection(""), None);
    }

    #[test]
    fn default_gateway() {
        let out = "\
default via 10.20.30.1 dev eth0 proto dhcp metric 100
default via 192.168.4.1 dev wlan0 proto dhcp metric 600
";
        assert_eq!(
            parse_default_gateway(out),
            Some(Ipv4Addr::new(10, 20, 30, 1))
        );
        assert_eq!(
            parse_default_routes(out),
            [
                (Ipv4Addr::new(10, 20, 30, 1), Some("eth0".to_owned())),
                (Ipv4Addr::new(192, 168, 4, 1), Some("wlan0".to_owned())),
            ]
        );
        assert_eq!(parse_default_gateway(""), None);
        assert_eq!(parse_default_gateway("default dev ppp0 scope link\n"), None);
        assert_eq!(
            parse_default_gateway("10.0.0.0/8 via 10.0.0.1 dev eth0\n"),
            None
        );
    }

    #[test]
    fn wifi_devices() {
        let out = "wlan0:wifi\neth0:ethernet\np2p-dev-wlan0:wifi-p2p\nlo:loopback\n";
        assert_eq!(parse_wifi_devices(out), ["wlan0"]);
    }

    #[test]
    fn psk_output() {
        assert_eq!(parse_psk("hunter22\n").as_deref(), Some("hunter22"));
        assert_eq!(
            parse_psk("pa\\:ss\\\\word \n").as_deref(),
            Some("pa:ss\\word ")
        );
        assert_eq!(parse_psk("\n"), None);
        assert_eq!(parse_psk(""), None);
    }

    #[test]
    fn missing_program_is_a_command_error() {
        let err = run("yeelight-no-such-program", &[], Duration::from_secs(1)).unwrap_err();
        assert!(matches!(err, Error::Command { .. }), "{err:?}");
        assert!(missing_program_hint("nmcli").contains("NetworkManager"));
    }

    #[test]
    fn run_captures_output_and_failures() {
        assert_eq!(
            run("sh", &["-c", "echo hi"], Duration::from_secs(5)).unwrap(),
            "hi\n"
        );
        match run(
            "sh",
            &["-c", "echo oops >&2; exit 3"],
            Duration::from_secs(5),
        ) {
            Err(Error::Command { program, message }) => {
                assert_eq!(program, "sh");
                assert_eq!(message, "oops");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn run_times_out() {
        let started = Instant::now();
        let err = run("sleep", &["10"], Duration::from_millis(200)).unwrap_err();
        assert!(matches!(err, Error::Command { .. }), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
