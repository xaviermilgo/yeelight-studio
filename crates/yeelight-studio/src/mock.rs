//! Demo mode: a light that lives in memory, so the studio runs with no
//! network access at all (`--demo`, and the screenshot mode).
//!
//! Built on `yeelight_core::MockBulb`, with a little latency per command so
//! the optimistic updates behave as they do with a real bulb. Everything
//! named here (networks, addresses) is invented.

use std::net::Ipv4Addr;
use std::thread;
use std::time::Duration;

use yeelight_core::chrono::NaiveTime;
use yeelight_core::{
    BulbInfo, ColorMode, DetectedState, Error, Flow, LightBackend, LightState, MockBulb, Power,
    ProvisionOutcome, Result, Rgb, Scene, WifiCreds,
};

use crate::worker::{Connector, Link};

/// A documentation address (TEST-NET-1), never a real one.
pub const DEMO_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 40);
/// An invented home network.
pub const DEMO_SSID: &str = "Larkspur Lane";
pub const DEMO_PASSWORD: &str = "lantern-path-42";
/// An invented pairing network, in the shape real ones have.
pub const DEMO_PAIRING_NETWORK: &str = "yeelink-light-color1_miap7C2E";

/// A mock bulb that takes a moment to answer, like a real one.
pub struct SlowMock {
    pub bulb: MockBulb,
    pub latency: Duration,
}

impl SlowMock {
    fn wait(&self) {
        if !self.latency.is_zero() {
            thread::sleep(self.latency);
        }
    }
}

impl LightBackend for SlowMock {
    fn state(&mut self) -> Result<LightState> {
        self.wait();
        self.bulb.state()
    }
    fn pushed(&mut self) -> Result<Option<LightState>> {
        self.bulb.pushed()
    }
    fn set_power(&mut self, on: bool) -> Result<()> {
        self.wait();
        self.bulb.set_power(on)
    }
    fn set_brightness(&mut self, pct: u8) -> Result<()> {
        self.wait();
        self.bulb.set_brightness(pct)
    }
    fn set_ct(&mut self, kelvin: u16) -> Result<()> {
        self.wait();
        self.bulb.set_ct(kelvin)
    }
    fn set_rgb(&mut self, rgb: Rgb) -> Result<()> {
        self.wait();
        self.bulb.set_rgb(rgb)
    }
    fn set_hsv(&mut self, hue: u16, sat: u8) -> Result<()> {
        self.wait();
        self.bulb.set_hsv(hue, sat)
    }
    fn start_flow(&mut self, flow: &Flow) -> Result<()> {
        self.wait();
        self.bulb.start_flow(flow)
    }
    fn stop_flow(&mut self) -> Result<()> {
        self.wait();
        self.bulb.stop_flow()
    }
}

/// The light the demo starts with: on, warm, fairly dim.
pub fn demo_bulb() -> MockBulb {
    let mut bulb = MockBulb::new();
    bulb.ip = DEMO_IP;
    bulb.state = LightState {
        power: Power::On,
        brightness: 42,
        ct: 2700,
        rgb: Rgb::new(255, 140, 60),
        color_mode: ColorMode::Temperature,
        flowing: false,
        name: Some("Reading lamp".to_owned()),
    };
    bulb
}

/// Scenes the demo's preferences start with (never saved to disk).
pub fn demo_scenes() -> Vec<Scene> {
    vec![
        Scene::rgb("Late tea", Rgb::new(255, 120, 70), 30),
        Scene::ct("Desk", 4600, 85),
        Scene::rgb("Aurora", Rgb::new(40, 200, 150), 55),
    ]
}

/// How the demo light behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// Found straight away.
    Connected,
    /// Walks through setup: the light is only visible as a pairing
    /// network, takes the Wi-Fi details, then appears.
    Setup,
}

/// A [`Connector`] that never touches the network.
pub struct DemoConnector {
    scenario: Scenario,
    latency: Duration,
    provisioned: bool,
    /// Pin the daylight clock (screenshots).
    pub time: Option<NaiveTime>,
}

impl DemoConnector {
    pub fn new(scenario: Scenario, latency: Duration) -> Self {
        Self {
            scenario,
            latency,
            provisioned: false,
            time: None,
        }
    }

    fn link(&self) -> Link {
        let bulb = demo_bulb();
        let state = bulb.state.clone();
        let info = BulbInfo {
            ip: bulb.ip,
            name: state.name.clone().unwrap_or_default(),
            model: "color".to_owned(),
        };
        (
            Box::new(SlowMock {
                bulb,
                latency: self.latency,
            }),
            info,
            state,
        )
    }

    fn pause(&self, ms: u64) {
        if !self.latency.is_zero() {
            thread::sleep(Duration::from_millis(ms));
        }
    }
}

impl Connector for DemoConnector {
    fn reconnect(&mut self, progress: &mut dyn FnMut(&str)) -> Option<Link> {
        match self.scenario {
            Scenario::Connected => {
                progress("Demo mode: using a light that lives in memory.");
                self.pause(300);
                Some(self.link())
            }
            Scenario::Setup => None,
        }
    }

    fn detect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<DetectedState> {
        progress("Searching the local network.");
        self.pause(900);
        if self.provisioned || self.scenario == Scenario::Connected {
            let (_, info, _) = self.link();
            return Ok(DetectedState::Connected(info));
        }
        progress("Nothing on the network; scanning for the light's own network.");
        self.pause(900);
        progress(&format!("Found {DEMO_PAIRING_NETWORK}."));
        Ok(DetectedState::ApMode {
            ssid: DEMO_PAIRING_NETWORK.to_owned(),
        })
    }

    fn wifi_creds(&mut self) -> Result<Option<WifiCreds>> {
        Ok(Some(WifiCreds {
            ssid: DEMO_SSID.to_owned(),
            password: Some(DEMO_PASSWORD.to_owned()),
        }))
    }

    fn provision(
        &mut self,
        ssid: &str,
        password: &str,
        progress: &mut dyn FnMut(&str),
    ) -> Result<ProvisionOutcome> {
        for line in [
            format!("Joining {DEMO_PAIRING_NETWORK}."),
            "Talking to the light.".to_owned(),
            "Turning on LAN control.".to_owned(),
            format!("Sending the details for {ssid}."),
            format!("Back on {DEMO_SSID}."),
        ] {
            progress(&line);
            self.pause(700);
        }
        if password.chars().count() < 8 {
            return Err(Error::Provision(
                "the light rejected the password, which is shorter than Wi-Fi allows".into(),
            ));
        }
        self.provisioned = true;
        Ok(ProvisionOutcome {
            ap_ssid: DEMO_PAIRING_NETWORK.to_owned(),
            gateway: Ipv4Addr::new(192, 168, 4, 1),
            ssid: ssid.to_owned(),
        })
    }

    fn connect(&mut self, _ip: Option<Ipv4Addr>, progress: &mut dyn FnMut(&str)) -> Result<Link> {
        progress("Connecting.");
        self.pause(400);
        Ok(self.link())
    }

    fn wait_and_connect(&mut self, progress: &mut dyn FnMut(&str)) -> Result<Link> {
        for n in 1..=3 {
            progress(&format!("Waiting for the light to join the network ({n})."));
            self.pause(900);
        }
        self.connect(None, progress)
    }

    fn time_of_day(&self) -> NaiveTime {
        self.time
            .unwrap_or_else(|| yeelight_core::chrono::Local::now().time())
    }
}
