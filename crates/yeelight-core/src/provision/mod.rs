//! Connection lifecycle: classify the bulb's situation, put a factory-reset
//! bulb onto this machine's Wi-Fi (MiIO), and connect over the LAN.
//!
//! Owner: `feat/provisioning`.
//!
//! Every function here blocks (seconds to minutes) and is meant to run on a
//! worker thread. Human-readable progress lines are streamed through
//! `progress`, which may be called any number of times, including zero.
//!
//! Progress lines and logs never contain the Wi-Fi password or the bulb's
//! MiIO token.

pub mod miio;
pub mod nmcli;

use std::fmt;
use std::net::Ipv4Addr;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::backend::LightBackend;
use crate::config::Config;
use crate::lan::LanBulb;
use crate::types::{Error, LightState, Power, Result};
use nmcli::{Reach, VisibleNetwork};

/// Attempts made by [`wait_and_connect`] before giving up.
pub const WAIT_TRIES: u32 = 10;
/// Pause between [`wait_and_connect`] attempts.
pub const WAIT_DELAY: Duration = Duration::from_secs(3);
/// After this long, [`provision`] forces a reconnect to the original Wi-Fi
/// even if a step hangs.
pub const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(180);

/// Pause after joining the bulb's AP, for DHCP to settle.
const AP_SETTLE_DELAY: Duration = Duration::from_secs(3);

/// Where a bulb that is not on the LAN is, as far as we can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedState {
    /// Its pairing access point (`yeelink-light-*`) is visible: it needs
    /// provisioning.
    ApMode { ssid: String },
    /// Not found anywhere, but an IP is saved from a previous session (bulb
    /// off, or on another network).
    Lost { ip: Ipv4Addr },
    /// Nothing found and nothing saved.
    NotFound,
}

/// The Wi-Fi this machine is on, for one-click provisioning.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiCreds {
    pub ssid: String,
    /// `None` when NetworkManager would not reveal the saved PSK (keyring or
    /// polkit refusal, or an open network); the UI then asks for it.
    pub password: Option<String>,
}

/// Leaves the password out, so that no log line can contain it.
impl fmt::Debug for WifiCreds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WifiCreds")
            .field("ssid", &self.ssid)
            .field("password", &self.password.as_ref().map(|_| "(hidden)"))
            .finish()
    }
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

// ---------------------------------------------------------------------------
// The system calls the orchestration makes, behind a trait so the logic can
// be tested without touching the network.
// ---------------------------------------------------------------------------

trait System: Send + Sync + 'static {
    fn saved_ip(&self) -> Option<Ipv4Addr>;
    fn find_bulb_ap(&self) -> Result<Option<String>>;
    fn visible_networks(&self) -> Result<Vec<VisibleNetwork>>;
    fn current_ssid(&self) -> Result<Option<String>>;
    fn active_wifi_connection(&self) -> Result<Option<String>>;
    fn connection_psk(&self, connection: &str) -> Result<Option<String>>;
    fn connect_wifi(&self, ssid: &str) -> Result<()>;
    fn ap_gateway(&self) -> Result<Option<Ipv4Addr>>;
    fn provision_bulb(
        &self,
        gateway: Ipv4Addr,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()>;
    fn save_ssid(&self, ssid: &str) -> Result<()>;
    fn sleep(&self, duration: Duration);
}

/// The real machine.
struct Host;

impl System for Host {
    fn saved_ip(&self) -> Option<Ipv4Addr> {
        Config::load().ip
    }
    fn find_bulb_ap(&self) -> Result<Option<String>> {
        nmcli::find_bulb_ap()
    }
    fn visible_networks(&self) -> Result<Vec<VisibleNetwork>> {
        nmcli::visible_networks()
    }
    fn current_ssid(&self) -> Result<Option<String>> {
        nmcli::current_ssid()
    }
    fn active_wifi_connection(&self) -> Result<Option<String>> {
        nmcli::active_wifi_connection()
    }
    fn connection_psk(&self, connection: &str) -> Result<Option<String>> {
        nmcli::connection_psk(connection)
    }
    fn connect_wifi(&self, ssid: &str) -> Result<()> {
        nmcli::connect_wifi(ssid, nmcli::WIFI_CONNECT_TIMEOUT)
    }
    fn ap_gateway(&self) -> Result<Option<Ipv4Addr>> {
        nmcli::wifi_gateway_ip()
    }
    fn provision_bulb(
        &self,
        gateway: Ipv4Addr,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        miio::provision_bulb(gateway, ssid, password, progress)
    }
    fn save_ssid(&self, ssid: &str) -> Result<()> {
        Config::update(|c| c.ssid = Some(ssid.to_owned())).map(drop)
    }
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

// ---------------------------------------------------------------------------
// Detection and credentials
// ---------------------------------------------------------------------------

/// Classify a bulb that LAN discovery did not find: a Wi-Fi scan for its
/// pairing AP, then the saved IP. A missing `nmcli` is reported through
/// `progress` and the AP check skipped.
pub fn detect_state(progress: &mut dyn FnMut(&str)) -> DetectedState {
    detect_state_with(&Host, progress)
}

fn detect_state_with(sys: &dyn System, progress: &mut dyn FnMut(&str)) -> DetectedState {
    progress("Not on the network. Scanning Wi-Fi for the bulb's setup network…");
    match sys.find_bulb_ap() {
        Ok(Some(ssid)) => return DetectedState::ApMode { ssid },
        Ok(None) => {}
        Err(e) => {
            log::warn!("Wi-Fi scan skipped: {e}");
            progress(&format!("Could not scan Wi-Fi, so skipped that check: {e}"));
        }
    }

    // Discovery already tried the saved IP, so it is not answering.
    match sys.saved_ip() {
        Some(ip) => DetectedState::Lost { ip },
        None => DetectedState::NotFound,
    }
}

/// The SSID and saved password of the Wi-Fi this machine is connected to.
/// `Ok(None)` when not on Wi-Fi or when connected to a bulb's pairing AP.
/// `Err` when `nmcli` cannot be run.
pub fn current_wifi_creds() -> Result<Option<WifiCreds>> {
    current_wifi_creds_with(&Host)
}

fn current_wifi_creds_with(sys: &dyn System) -> Result<Option<WifiCreds>> {
    let Some(ssid) = sys.current_ssid()? else {
        return Ok(None);
    };
    // Never offer the bulb's own pairing AP as the home network.
    if nmcli::is_bulb_ap(&ssid) {
        return Ok(None);
    }
    let password = match sys.active_wifi_connection()? {
        // A refusal to reveal the secret is not an error: the UI asks.
        Some(name) => sys.connection_psk(&name).unwrap_or_else(|e| {
            log::debug!("saved Wi-Fi password not available: {e}");
            None
        }),
        None => None,
    };
    Ok(Some(WifiCreds { ssid, password }))
}

// ---------------------------------------------------------------------------
// Provisioning
// ---------------------------------------------------------------------------

/// Refuse a network that is in range but not on 2.4 GHz: the bulb would
/// accept its details, restart, and never be seen again. One that is not
/// visible passes, since it may be hidden.
pub fn check_network(networks: &[VisibleNetwork], ssid: &str) -> Result<()> {
    match nmcli::reach(networks, ssid) {
        Reach::WrongBand => Err(Error::WrongBand { ssid: ssid.into() }),
        Reach::Joinable | Reach::NotVisible => Ok(()),
    }
}

/// Delays used by [`provision`]; shortened in tests.
#[derive(Debug, Clone, Copy)]
struct Timing {
    ap_settle: Duration,
    watchdog: Duration,
}

const REAL_TIMING: Timing = Timing {
    ap_settle: AP_SETTLE_DELAY,
    watchdog: WATCHDOG_TIMEOUT,
};

/// One-shot provisioning, mirroring the legacy `setup.sh` flow:
/// [`check_network`] → find the bulb AP → remember the current Wi-Fi → join the AP → MiIO
/// handshake, `set_ps cfg_lan_ctrl 1`, then `miIO.config_router` exactly
/// once → rejoin the original Wi-Fi (always, via a guard, plus a
/// [`WATCHDOG_TIMEOUT`] watchdog) → save `ssid` to the config.
///
/// Errors with [`crate::Error::WrongBand`], before anything is changed or
/// sent, when the bulb could not join `ssid`.
///
/// Errors with [`crate::Error::Provision`] (user-facing message) when no AP
/// is visible or a step fails; the original Wi-Fi is restored either way.
pub fn provision(
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<ProvisionOutcome> {
    provision_with(Arc::new(Host), ssid, password, progress, REAL_TIMING)
}

fn provision_with<S: System>(
    sys: Arc<S>,
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
    timing: Timing,
) -> Result<ProvisionOutcome> {
    if ssid.is_empty() {
        return Err(Error::InvalidInput(
            "the Wi-Fi network name is empty".into(),
        ));
    }

    check_network(&sys.visible_networks()?, ssid)?;

    // Nothing below changes this machine's network until the AP is joined.
    let ap_ssid = sys.find_bulb_ap()?.ok_or_else(|| {
        Error::Provision(
            "The bulb's setup network (yeelink-light-…) is not visible. Put the \
             bulb into pairing mode by switching it off and on five times, about \
             two seconds each, until it pulses colours, then search again."
                .into(),
        )
    })?;
    progress(&format!("Found the bulb's setup network “{ap_ssid}”."));

    // Never "restore" onto a bulb AP we happen to be on already.
    let home = sys.current_ssid()?.filter(|s| !nmcli::is_bulb_ap(s));
    match &home {
        Some(home) => progress(&format!(
            "This computer is on “{home}” and will reconnect to it afterwards."
        )),
        None => {
            progress("This computer is not on Wi-Fi; there is nothing to reconnect to afterwards.")
        }
    }

    // From here on, the guard puts this machine back on `home` however the
    // steps end (error, panic), and the watchdog does so even if one hangs.
    let mut guard = RestoreGuard::start(Arc::clone(&sys), home, timing.watchdog);
    let result = join_ap_and_send(&*sys, &ap_ssid, ssid, password, progress, timing);
    guard.restore(progress);

    let gateway = result?;
    if let Err(e) = sys.save_ssid(ssid) {
        log::warn!("could not save the Wi-Fi name to the config: {e}");
    }
    progress(&format!(
        "Wi-Fi settings sent. The bulb will restart and join “{ssid}”."
    ));
    Ok(ProvisionOutcome {
        ap_ssid,
        gateway,
        ssid: ssid.to_owned(),
    })
}

/// The part of [`provision`] that runs while joined to the bulb's AP.
fn join_ap_and_send(
    sys: &dyn System,
    ap_ssid: &str,
    ssid: &str,
    password: &str,
    progress: &mut dyn FnMut(&str),
    timing: Timing,
) -> Result<Ipv4Addr> {
    progress("Joining the bulb's setup network…");
    sys.connect_wifi(ap_ssid)
        .map_err(|e| Error::Provision(format!("Could not join the bulb's setup network: {e}")))?;
    sys.sleep(timing.ap_settle);

    let gateway = match sys.ap_gateway() {
        Ok(Some(gw)) => gw,
        Ok(None) => miio::DEFAULT_AP_GATEWAY,
        Err(e) => {
            log::debug!("no gateway on the bulb AP ({e}); using the default");
            miio::DEFAULT_AP_GATEWAY
        }
    };
    progress(&format!("The bulb is at {gateway}."));

    // The MiIO sequence. Its order (LAN control before the Wi-Fi settings,
    // and the Wi-Fi settings exactly once) is enforced in miio.rs.
    sys.provision_bulb(gateway, ssid, password, progress)
        .map_err(|e| match e {
            Error::Provision(_) => e,
            other => Error::Provision(other.to_string()),
        })?;
    Ok(gateway)
}

/// Puts this machine back on its original Wi-Fi: explicitly through
/// [`RestoreGuard::restore`], from `Drop` if a step panics, and from a
/// watchdog thread if the steps are still running after the timeout.
struct RestoreGuard<S: System> {
    sys: Arc<S>,
    home: Option<String>,
    /// Set (and notified) when the steps have finished.
    done: Arc<(Mutex<bool>, Condvar)>,
    watchdog: Option<JoinHandle<()>>,
    restored: bool,
}

impl<S: System> RestoreGuard<S> {
    fn start(sys: Arc<S>, home: Option<String>, timeout: Duration) -> Self {
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let watchdog = home.clone().map(|home| {
            let (sys, done) = (Arc::clone(&sys), Arc::clone(&done));
            std::thread::spawn(move || {
                let (lock, cvar) = &*done;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                let (finished, _) = cvar
                    .wait_timeout_while(guard, timeout, |finished| !*finished)
                    .unwrap_or_else(|e| e.into_inner());
                if !*finished {
                    drop(finished);
                    log::warn!("provisioning watchdog fired; reconnecting to the original Wi-Fi");
                    if let Err(e) = sys.connect_wifi(&home) {
                        log::warn!("watchdog could not reconnect: {e}");
                    }
                }
            })
        });
        RestoreGuard {
            sys,
            home,
            done,
            watchdog,
            restored: false,
        }
    }

    fn restore(&mut self, progress: &mut dyn FnMut(&str)) {
        if self.restored {
            return;
        }
        self.restored = true;
        self.stop_watchdog();
        let Some(home) = self.home.as_deref() else {
            return;
        };
        progress(&format!("Reconnecting to “{home}”…"));
        match self.sys.connect_wifi(home) {
            Ok(()) => progress(&format!("Back on “{home}”.")),
            Err(e) => {
                log::warn!("could not restore Wi-Fi: {e}");
                progress(&format!(
                    "Could not reconnect to “{home}” automatically ({e}). \
                     Reconnect from your network settings."
                ));
            }
        }
    }

    fn stop_watchdog(&mut self) {
        let (lock, cvar) = &*self.done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_all();
        if let Some(handle) = self.watchdog.take() {
            let _ = handle.join();
        }
    }
}

impl<S: System> Drop for RestoreGuard<S> {
    fn drop(&mut self) {
        self.restore(&mut |line| log::info!("{line}"));
    }
}

// ---------------------------------------------------------------------------
// LAN connection
// ---------------------------------------------------------------------------

/// Connect to the bulb and verify with a real state read. With `ip`, connect
/// there directly; with `None`, discover first. Errors with
/// [`crate::Error::NotFound`] when discovery fails, or the read's error
/// (for example LAN control still disabled).
///
/// Costs the bulb one TCP connection at most, whatever happens.
pub fn connect_and_verify(
    ip: Option<Ipv4Addr>,
    progress: &mut dyn FnMut(&str),
) -> Result<(LanBulb, LightState)> {
    let bulb = match ip {
        Some(ip) => {
            progress(&format!("Connecting to the bulb at {ip}…"));
            LanBulb::connect(ip)?
        }
        None => {
            progress("Looking for the bulb on the local network…");
            let bulb = LanBulb::discover_and_connect()?;
            progress(&format!("Found “{}” at {}.", bulb.info().name, bulb.ip()));
            bulb
        }
    };
    verify(bulb, progress)
}

fn verify(mut bulb: LanBulb, progress: &mut dyn FnMut(&str)) -> Result<(LanBulb, LightState)> {
    let state = bulb.state()?;
    if !state.is_known() {
        return Err(Error::Protocol(
            "the bulb accepted the connection but did not report its state \
             (LAN control may still be off)"
                .into(),
        ));
    }
    progress(&describe(&state));
    Ok((bulb, state))
}

fn describe(state: &LightState) -> String {
    match state.power {
        Power::On => format!("Connected. The light is on at {} %.", state.brightness),
        Power::Off => "Connected. The light is off.".to_owned(),
        Power::Unknown => "Connected.".to_owned(),
    }
}

/// After [`provision`]: look for the bulb up to [`WAIT_TRIES`] times,
/// [`WAIT_DELAY`] apart, until it rejoins the LAN, then verify it as
/// [`connect_and_verify`] does. [`crate::Error::NotFound`] if it never
/// appears.
pub fn wait_and_connect(progress: &mut dyn FnMut(&str)) -> Result<(LanBulb, LightState)> {
    let bulb = wait_for_bulb(
        &Host,
        LanBulb::discover_and_connect,
        progress,
        WAIT_TRIES,
        WAIT_DELAY,
    )?;
    progress(&format!("Found “{}” at {}.", bulb.info().name, bulb.ip()));
    verify(bulb, progress)
}

fn wait_for_bulb<T>(
    sys: &dyn System,
    mut find: impl FnMut() -> Result<T>,
    progress: &mut dyn FnMut(&str),
    tries: u32,
    delay: Duration,
) -> Result<T> {
    progress("Waiting for the bulb to join the network…");
    for attempt in 1..=tries {
        match find() {
            Ok(found) => return Ok(found),
            // Joining and leaving networks can briefly break discovery.
            Err(e) => {
                log::debug!("discovery attempt {attempt} failed: {e}");
                progress(&format!("Not there yet ({attempt} of {tries})…"));
            }
        }
        if attempt < tries {
            sys.sleep(delay);
        }
    }
    Err(Error::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A scripted machine that records what was asked of it.
    #[derive(Default)]
    struct Fake {
        saved_ip: Option<Ipv4Addr>,
        bulb_ap: Mutex<Option<Result<Option<String>>>>,
        networks: Vec<VisibleNetwork>,
        current_ssid: Option<String>,
        active_connection: Option<String>,
        psk: Mutex<Option<Result<Option<String>>>>,
        fail_join_ap: bool,
        provision_result: Mutex<Option<Result<()>>>,
        /// `provision_bulb` blocks until the watchdog has reconnected.
        hang_until_watchdog: bool,
        calls: Mutex<Vec<String>>,
        reconnected: AtomicBool,
    }

    fn command_error() -> Error {
        Error::Command {
            program: "nmcli".into(),
            message: "not found".into(),
        }
    }

    impl Fake {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
        fn record(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }
    }

    impl System for Fake {
        fn saved_ip(&self) -> Option<Ipv4Addr> {
            self.saved_ip
        }
        fn find_bulb_ap(&self) -> Result<Option<String>> {
            self.record("find_bulb_ap".into());
            self.bulb_ap.lock().unwrap().take().unwrap_or(Ok(None))
        }
        fn visible_networks(&self) -> Result<Vec<VisibleNetwork>> {
            Ok(self.networks.clone())
        }
        fn current_ssid(&self) -> Result<Option<String>> {
            Ok(self.current_ssid.clone())
        }
        fn active_wifi_connection(&self) -> Result<Option<String>> {
            Ok(self.active_connection.clone())
        }
        fn connection_psk(&self, connection: &str) -> Result<Option<String>> {
            self.record(format!("psk {connection}"));
            self.psk.lock().unwrap().take().unwrap_or(Ok(None))
        }
        fn connect_wifi(&self, ssid: &str) -> Result<()> {
            self.record(format!("connect {ssid}"));
            if nmcli::is_bulb_ap(ssid) && self.fail_join_ap {
                return Err(command_error());
            }
            if !nmcli::is_bulb_ap(ssid) {
                self.reconnected.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
        fn ap_gateway(&self) -> Result<Option<Ipv4Addr>> {
            Ok(None)
        }
        fn provision_bulb(
            &self,
            gateway: Ipv4Addr,
            ssid: &str,
            _password: &str,
            _progress: &mut dyn FnMut(&str),
        ) -> Result<()> {
            self.record(format!("provision {gateway} {ssid}"));
            if self.hang_until_watchdog {
                while !self.reconnected.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            self.provision_result
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Ok(()))
        }
        fn save_ssid(&self, ssid: &str) -> Result<()> {
            self.record(format!("save {ssid}"));
            Ok(())
        }
        fn sleep(&self, _duration: Duration) {}
    }

    const FAST: Timing = Timing {
        ap_settle: Duration::ZERO,
        watchdog: Duration::from_secs(30),
    };

    // -- detect_state --------------------------------------------------------

    #[test]
    fn detect_ap_mode_beats_saved_ip() {
        let fake = Fake {
            bulb_ap: Mutex::new(Some(Ok(Some("yeelink-light-color1_miapabcd".into())))),
            saved_ip: Some(Ipv4Addr::new(10, 0, 0, 9)),
            ..Default::default()
        };
        assert_eq!(
            detect_state_with(&fake, &mut |_| {}),
            DetectedState::ApMode {
                ssid: "yeelink-light-color1_miapabcd".into()
            }
        );
    }

    #[test]
    fn detect_lost_and_not_found() {
        let lost = Fake {
            saved_ip: Some(Ipv4Addr::new(10, 0, 0, 9)),
            ..Default::default()
        };
        assert_eq!(
            detect_state_with(&lost, &mut |_| {}),
            DetectedState::Lost {
                ip: Ipv4Addr::new(10, 0, 0, 9)
            }
        );
        assert_eq!(
            detect_state_with(&Fake::default(), &mut |_| {}),
            DetectedState::NotFound
        );
    }

    #[test]
    fn detect_reports_missing_nmcli_and_continues() {
        let fake = Fake {
            bulb_ap: Mutex::new(Some(Err(command_error()))),
            saved_ip: Some(Ipv4Addr::new(10, 0, 0, 9)),
            ..Default::default()
        };
        let mut lines = Vec::new();
        let state = detect_state_with(&fake, &mut |l| lines.push(l.to_owned()));
        assert_eq!(
            state,
            DetectedState::Lost {
                ip: Ipv4Addr::new(10, 0, 0, 9)
            }
        );
        assert!(lines.iter().any(|l| l.contains("nmcli")), "{lines:?}");
    }

    // -- current_wifi_creds --------------------------------------------------

    #[test]
    fn creds_with_password() {
        let fake = Fake {
            current_ssid: Some("Attic: 5GHz".into()),
            active_connection: Some("Attic profile".into()),
            psk: Mutex::new(Some(Ok(Some("s3cret".into())))),
            ..Default::default()
        };
        assert_eq!(
            current_wifi_creds_with(&fake).unwrap(),
            Some(WifiCreds {
                ssid: "Attic: 5GHz".into(),
                password: Some("s3cret".into())
            })
        );
        assert_eq!(fake.calls(), ["psk Attic profile"]);
    }

    #[test]
    fn creds_without_revealed_password() {
        let fake = Fake {
            current_ssid: Some("CafeNet".into()),
            active_connection: Some("CafeNet".into()),
            psk: Mutex::new(Some(Err(command_error()))),
            ..Default::default()
        };
        assert_eq!(
            current_wifi_creds_with(&fake).unwrap(),
            Some(WifiCreds {
                ssid: "CafeNet".into(),
                password: None
            })
        );
    }

    #[test]
    fn creds_never_offer_the_bulb_ap() {
        let fake = Fake {
            current_ssid: Some("yeelink-light-color1_miapabcd".into()),
            active_connection: Some("yeelink-light-color1_miapabcd".into()),
            ..Default::default()
        };
        assert_eq!(current_wifi_creds_with(&fake).unwrap(), None);
        assert!(fake.calls().is_empty(), "must not even read its secret");
        assert_eq!(current_wifi_creds_with(&Fake::default()).unwrap(), None);
    }

    #[test]
    fn creds_are_printed_without_the_password() {
        let creds = WifiCreds {
            ssid: "Home".into(),
            password: Some("s3cret".into()),
        };
        let text = format!("{creds:?}");
        assert!(text.contains("Home") && !text.contains("s3cret"), "{text}");
    }

    // -- provision -----------------------------------------------------------

    const AP: &str = "yeelink-light-color1_miapabcd";

    fn provisionable() -> Fake {
        Fake {
            bulb_ap: Mutex::new(Some(Ok(Some(AP.into())))),
            current_ssid: Some("HomeNet".into()),
            ..Default::default()
        }
    }

    #[test]
    fn provision_happy_path() {
        let fake = Arc::new(provisionable());
        let mut lines = Vec::new();
        let outcome = provision_with(
            Arc::clone(&fake),
            "HomeNet",
            "hunter2-secret",
            &mut |l| lines.push(l.to_owned()),
            FAST,
        )
        .unwrap();
        assert_eq!(
            outcome,
            ProvisionOutcome {
                ap_ssid: AP.into(),
                gateway: miio::DEFAULT_AP_GATEWAY,
                ssid: "HomeNet".into()
            }
        );
        assert_eq!(
            fake.calls(),
            [
                "find_bulb_ap".to_owned(),
                format!("connect {AP}"),
                "provision 192.168.4.1 HomeNet".to_owned(),
                "connect HomeNet".to_owned(),
                "save HomeNet".to_owned(),
            ]
        );
        assert!(
            lines.iter().all(|l| !l.contains("hunter2-secret")),
            "{lines:?}"
        );
    }

    #[test]
    fn provision_restores_wifi_when_the_bulb_step_fails() {
        let fake = Arc::new(Fake {
            provision_result: Mutex::new(Some(Err(Error::Miio("boom".into())))),
            ..provisionable()
        });
        let err =
            provision_with(Arc::clone(&fake), "HomeNet", "pw", &mut |_| {}, FAST).unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        let calls = fake.calls();
        assert_eq!(calls.last().map(String::as_str), Some("connect HomeNet"));
        assert!(!calls.iter().any(|c| c.starts_with("save")), "{calls:?}");
    }

    #[test]
    fn provision_restores_wifi_when_joining_the_ap_fails() {
        let fake = Arc::new(Fake {
            fail_join_ap: true,
            ..provisionable()
        });
        let err =
            provision_with(Arc::clone(&fake), "HomeNet", "pw", &mut |_| {}, FAST).unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        assert_eq!(
            fake.calls(),
            [
                "find_bulb_ap".to_owned(),
                format!("connect {AP}"),
                "connect HomeNet".to_owned()
            ]
        );
    }

    #[test]
    fn provision_restores_wifi_when_a_step_panics() {
        struct Panicky(Fake);
        impl System for Panicky {
            fn saved_ip(&self) -> Option<Ipv4Addr> {
                None
            }
            fn find_bulb_ap(&self) -> Result<Option<String>> {
                self.0.find_bulb_ap()
            }
            fn visible_networks(&self) -> Result<Vec<VisibleNetwork>> {
                self.0.visible_networks()
            }
            fn current_ssid(&self) -> Result<Option<String>> {
                self.0.current_ssid()
            }
            fn active_wifi_connection(&self) -> Result<Option<String>> {
                Ok(None)
            }
            fn connection_psk(&self, _: &str) -> Result<Option<String>> {
                Ok(None)
            }
            fn connect_wifi(&self, ssid: &str) -> Result<()> {
                self.0.connect_wifi(ssid)
            }
            fn ap_gateway(&self) -> Result<Option<Ipv4Addr>> {
                Ok(None)
            }
            fn provision_bulb(
                &self,
                _: Ipv4Addr,
                _: &str,
                _: &str,
                _: &mut dyn FnMut(&str),
            ) -> Result<()> {
                panic!("simulated bug in a provisioning step")
            }
            fn save_ssid(&self, _: &str) -> Result<()> {
                Ok(())
            }
            fn sleep(&self, _: Duration) {}
        }
        let sys = Arc::new(Panicky(provisionable()));
        let inner = Arc::clone(&sys);
        let joined = std::thread::spawn(move || {
            let _ = provision_with(inner, "HomeNet", "pw", &mut |_| {}, FAST);
        })
        .join();
        assert!(joined.is_err(), "the panic propagates");
        assert_eq!(
            sys.0.calls().last().map(String::as_str),
            Some("connect HomeNet")
        );
    }

    #[test]
    fn provision_watchdog_reconnects_when_a_step_hangs() {
        let fake = Arc::new(Fake {
            hang_until_watchdog: true,
            ..provisionable()
        });
        let timing = Timing {
            watchdog: Duration::from_millis(50),
            ..FAST
        };
        // The fake "hangs" until something reconnects to HomeNet; only the
        // watchdog can do that while the step is still running.
        provision_with(Arc::clone(&fake), "HomeNet", "pw", &mut |_| {}, timing).unwrap();
        let reconnects = fake
            .calls()
            .iter()
            .filter(|c| *c == "connect HomeNet")
            .count();
        assert_eq!(
            reconnects,
            2,
            "watchdog, then the guard: {:?}",
            fake.calls()
        );
    }

    #[test]
    fn provision_without_ap_changes_nothing() {
        let fake = Arc::new(Fake {
            current_ssid: Some("HomeNet".into()),
            ..Default::default()
        });
        let err =
            provision_with(Arc::clone(&fake), "HomeNet", "pw", &mut |_| {}, FAST).unwrap_err();
        assert!(matches!(err, Error::Provision(_)), "{err:?}");
        assert_eq!(fake.calls(), ["find_bulb_ap"]);
    }

    #[test]
    fn provision_does_not_restore_onto_a_bulb_ap() {
        let fake = Arc::new(Fake {
            current_ssid: Some(AP.into()),
            ..provisionable()
        });
        provision_with(Arc::clone(&fake), "HomeNet", "pw", &mut |_| {}, FAST).unwrap();
        let connects: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("connect"))
            .collect();
        assert_eq!(connects, [format!("connect {AP}")]);
    }

    /// `Home` on both bands and `Home-5G` on 5 GHz only.
    fn two_bands() -> Vec<VisibleNetwork> {
        nmcli::parse_networks(
            "yes:Home-5G:5765 MHz:90:WPA2\nno:Home:5180 MHz:80:WPA2\nno:Home:2437 MHz:55:WPA2\n",
        )
    }

    #[test]
    fn provision_refuses_a_5ghz_network_before_touching_anything() {
        let fake = Arc::new(Fake {
            networks: two_bands(),
            ..provisionable()
        });
        let mut lines = 0;
        let err = provision_with(
            Arc::clone(&fake),
            "Home-5G",
            "pw",
            &mut |_| lines += 1,
            FAST,
        )
        .unwrap_err();
        assert!(
            matches!(&err, Error::WrongBand { ssid } if ssid == "Home-5G"),
            "{err:?}"
        );
        assert!(err.to_string().contains("2.4 GHz"), "{err}");
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
        assert_eq!(lines, 0);
    }

    #[test]
    fn provision_accepts_a_name_on_both_bands_and_a_hidden_one() {
        for ssid in ["Home", "Hidden"] {
            let fake = Arc::new(Fake {
                networks: two_bands(),
                ..provisionable()
            });
            provision_with(Arc::clone(&fake), ssid, "pw", &mut |_| {}, FAST).unwrap();
            assert!(fake
                .calls()
                .contains(&format!("provision 192.168.4.1 {ssid}")));
        }
    }

    #[test]
    fn provision_rejects_empty_ssid() {
        let fake = Arc::new(provisionable());
        assert!(matches!(
            provision_with(Arc::clone(&fake), "", "pw", &mut |_| {}, FAST),
            Err(Error::InvalidInput(_))
        ));
        assert!(fake.calls().is_empty());
    }

    // -- wait_for_bulb -------------------------------------------------------

    #[test]
    fn wait_finds_bulb_after_retries() {
        let mut results = vec![Err(Error::NotFound), Err(command_error()), Ok(7)].into_iter();
        let find = || results.next().unwrap();
        let found = wait_for_bulb(&Fake::default(), find, &mut |_| {}, 10, Duration::ZERO);
        assert_eq!(found.unwrap(), 7);
        assert_eq!(results.count(), 0);
    }

    #[test]
    fn wait_gives_up() {
        let mut tries = 0;
        let find = || -> Result<()> {
            tries += 1;
            Err(Error::NotFound)
        };
        let found = wait_for_bulb(&Fake::default(), find, &mut |_| {}, 4, Duration::ZERO);
        assert!(matches!(found, Err(Error::NotFound)));
        assert_eq!(tries, 4);
    }
}
