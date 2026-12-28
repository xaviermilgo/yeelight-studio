//! `--screenshot <dir>`: render a fixed set of states against the demo
//! light, save one PNG per state with egui's viewport screenshot, and exit.
//!
//! Runs unattended. Images are taken at twice the logical size (a 400 x 620
//! window gives an 800 x 1240 image). Under a headless X server:
//! `env -u WAYLAND_DISPLAY xvfb-run -a -s "-screen 0 2800x2000x24" yeelight-studio --screenshot shots`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Context, UserData, ViewportCommand};
use yeelight_core::chrono::NaiveTime;
use yeelight_core::{BulbInfo, Error, Preferences, Rgb, Scene};

use crate::app::{Conn, Studio};
use crate::mock::{self, DemoConnector, Scenario};
use crate::setup::{explain, During, Stage};
use crate::ui::{controls, light, setup};
use crate::wifi::Choice;
use crate::window::{DEFAULT_SIZE, MIN_SIZE};
use crate::worker::{self, Waker};

/// Pixels per logical point in the saved images.
const SCALE: f32 = 2.0;
/// Frames to let a state settle (worker round trip, layout, field) before
/// capturing.
const SETTLE_FRAMES: u32 = 14;
/// Wall time to let a state settle (a state read follows writes after
/// half a second).
const SETTLE_TIME: Duration = Duration::from_millis(900);
/// Give up on the whole run after this long.
const TIMEOUT: Duration = Duration::from_secs(120);

/// The time of day the screenshots show.
fn evening() -> NaiveTime {
    NaiveTime::from_hms_opt(19, 40, 0).expect("valid time")
}

/// The shot with the list of networks open.
const NETWORK_LIST: &str = "setup-wifi-list";

struct Shot {
    name: &'static str,
    size: [f32; 2],
    prepare: fn(&mut Studio, &Context, &mut bool),
}

const fn shot(name: &'static str, prepare: fn(&mut Studio, &Context, &mut bool)) -> Shot {
    sized(name, DEFAULT_SIZE, prepare)
}

const fn sized(
    name: &'static str,
    size: [f32; 2],
    prepare: fn(&mut Studio, &Context, &mut bool),
) -> Shot {
    Shot {
        name,
        size,
        prepare,
    }
}

/// The light's own network is in range and wants the home Wi-Fi's details.
fn wifi_step(s: &mut Studio, scenario: Scenario) {
    let creds = Some(mock::demo_creds(scenario));
    let networks = mock::demo_networks(scenario);
    s.pairing_network = Some(mock::DEMO_PAIRING_NETWORK.to_owned());
    s.wifi.refresh(networks.clone(), creds.clone());
    s.conn = Conn::Setup(Stage::NeedsWifi {
        pairing_network: mock::DEMO_PAIRING_NETWORK.to_owned(),
        creds,
        networks,
    });
}

/// The same with a name typed under "Other…".
fn typed_network(s: &mut Studio, name: &str) {
    wifi_step(s, Scenario::Setup);
    s.wifi.choose(Choice::Other);
    s.wifi.typed = name.to_owned();
    s.wifi.password = mock::DEMO_PASSWORD.to_owned();
}

/// The light took the details and was never seen again.
fn never_joined(s: &mut Studio) {
    s.pairing_network = Some(mock::DEMO_PAIRING_NETWORK.to_owned());
    s.conn = Conn::Setup(Stage::NeverJoined);
}

/// The connection details with a few lines of log.
fn details(s: &mut Studio) {
    s.apply_scene(&Scene::ct("", 3400, 60));
    s.details_open = true;
    s.log.clear();
    for line in [
        "Looking for the light on this network.".to_owned(),
        format!("Found Reading lamp at {}.", mock::DEMO_IP),
        "Connected.".to_owned(),
        "A change didn't reach the light: the light didn't reply in time.".to_owned(),
        "Sent it again; the light has it now.".to_owned(),
    ] {
        s.push_log(line);
    }
}

fn running_flow(s: &mut Studio) {
    s.apply_scene(&Scene::ct("", 3000, 70));
    s.pinned_flow_phase = Some(Duration::from_millis(5600));
    s.toggle_flow();
    s.start_flow();
}

fn naming(s: &mut Studio, ctx: &Context) {
    s.apply_scene(&Scene::rgb("", Rgb::new(255, 120, 70), 30));
    s.naming = Some("Evening reading".to_owned());
    ctx.memory_mut(|m| m.request_focus(crate::ui::shelf::naming_id()));
}

fn shots() -> Vec<Shot> {
    vec![
        shot("on-warm-dim", |s, _, _| {
            s.apply_scene(&Scene::ct("", 2700, 12));
        }),
        shot("on-daylight-bright", |s, _, _| {
            s.apply_scene(&Scene::ct("", 5600, 100));
        }),
        shot("on-color-red", |s, _, _| {
            s.apply_scene(&Scene::rgb("", Rgb::new(255, 0, 0), 100));
        }),
        shot("on-color-green-mid", |s, _, _| {
            s.apply_scene(&Scene::rgb("", Rgb::new(0, 255, 0), 50));
        }),
        shot("off", |s, _, _| {
            s.apply_scene(&Scene::ct("", 2700, 40));
            s.toggle_power();
        }),
        shot("flow-running", |s, _, _| running_flow(s)),
        shot("daylight-rhythm", |s, _, _| {
            s.toggle_daylight();
        }),
        shot("daylight-ended-note", |s, _, _| {
            s.toggle_daylight();
            s.set_brightness(64, true);
        }),
        shot("scene-naming", |s, ctx, _| naming(s, ctx)),
        shot("keyboard-focus", |s, ctx, nav| {
            s.apply_scene(&Scene::rgb("", Rgb::new(70, 110, 255), 80));
            *nav = true;
            ctx.memory_mut(|m| m.request_focus(light::hue_id()));
        }),
        shot("setup-not-found", |s, _, _| {
            s.log.clear();
            for line in [
                "Searching the local network.",
                "No light answered on the local network.",
                "Scanning for the light's own network.",
                "No light's own network in range.",
            ] {
                s.push_log(line.to_owned());
            }
            s.conn = Conn::Setup(Stage::NotFound { last_seen: None });
        }),
        shot("setup-not-answering", |s, _, _| {
            s.conn = Conn::Setup(Stage::ConnectFailed(explain(
                &Error::Io(std::io::ErrorKind::TimedOut.into()),
                During::Connecting,
            )));
        }),
        shot("setup-wifi-step", |s, _, _| wifi_step(s, Scenario::Setup)),
        shot(NETWORK_LIST, |s, _, _| wifi_step(s, Scenario::Setup)),
        shot("setup-wifi-5ghz", |s, _, _| {
            wifi_step(s, Scenario::Setup5Ghz);
        }),
        shot("setup-wifi-refused", |s, _, _| {
            typed_network(s, mock::DEMO_SSID_5GHZ);
        }),
        shot("setup-wifi-unchecked", |s, _, _| {
            typed_network(s, "Larkspur attic");
        }),
        shot("setup-never-joined", |s, _, _| never_joined(s)),
        shot("setup-error", |s, _, _| {
            s.pairing_network = Some(mock::DEMO_PAIRING_NETWORK.to_owned());
            s.wifi.refresh(
                mock::demo_networks(Scenario::Setup),
                Some(mock::demo_creds(Scenario::Setup)),
            );
            s.setup_details_open = true;
            s.log.clear();
            for line in [
                format!("Found {}.", mock::DEMO_PAIRING_NETWORK),
                format!("Joining {}.", mock::DEMO_PAIRING_NETWORK),
                "Talking to the light.".to_owned(),
                "No answer to the handshake after 7 tries.".to_owned(),
                format!("Back on {}.", mock::DEMO_SSID),
                "Wi-Fi setup stopped: the light's pairing handshake didn't finish.".to_owned(),
            ] {
                s.push_log(line);
            }
            s.conn = Conn::Setup(Stage::ProvisionFailed(explain(
                &Error::Miio("handshake timed out".into()),
                During::Provisioning,
            )));
        }),
        shot("connected-details", |s, _, _| details(s)),
        sized("small-window", [360.0, 480.0], |s, _, _| {
            s.apply_scene(&Scene::ct("", 2200, 30));
        }),
        sized("small-window-daylight", [360.0, 480.0], |s, _, _| {
            s.toggle_daylight();
        }),
        sized("small-window-flow", [360.0, 480.0], |s, _, _| {
            running_flow(s);
        }),
        sized("smallest-window", MIN_SIZE, |s, _, _| {
            s.apply_scene(&Scene::ct("", 4000, 100));
        }),
        sized("smallest-window-off", MIN_SIZE, |s, _, _| {
            s.toggle_power();
        }),
        sized("smallest-window-note", MIN_SIZE, |s, _, _| {
            s.toggle_daylight();
            s.set_brightness(64, true);
        }),
        sized("smallest-window-flow", MIN_SIZE, |s, _, _| {
            running_flow(s);
        }),
        sized("smallest-window-naming", MIN_SIZE, |s, ctx, _| {
            naming(s, ctx);
        }),
        sized("smallest-window-details", MIN_SIZE, |s, _, _| details(s)),
        sized("smallest-window-setup", MIN_SIZE, |s, _, _| {
            s.conn = Conn::Setup(Stage::NotFound { last_seen: None });
        }),
        sized("smallest-window-wifi", MIN_SIZE, |s, _, _| {
            wifi_step(s, Scenario::Setup);
        }),
        sized("smallest-window-wifi-form", MIN_SIZE, |s, _, _| {
            wifi_step(s, Scenario::Setup);
            s.pinned_scroll = Some(110.0);
        }),
        sized("smallest-window-wifi-5ghz", MIN_SIZE, |s, _, _| {
            wifi_step(s, Scenario::Setup5Ghz);
            s.pinned_scroll = Some(110.0);
        }),
        sized("smallest-window-wifi-refused", MIN_SIZE, |s, _, _| {
            typed_network(s, mock::DEMO_SSID_5GHZ);
            s.pinned_scroll = Some(170.0);
        }),
        sized("smallest-window-never-joined", MIN_SIZE, |s, _, _| {
            never_joined(s);
        }),
        sized("smallest-window-never-joined-end", MIN_SIZE, |s, _, _| {
            never_joined(s);
            s.pinned_scroll = Some(110.0);
        }),
        sized("wide-window", [1280.0, 800.0], |s, _, _| {
            s.apply_scene(&Scene::ct("", 4300, 75));
        }),
        sized("wide-short-window", [800.0, 400.0], |s, _, _| {
            s.apply_scene(&Scene::rgb("", Rgb::new(150, 90, 255), 55));
        }),
    ]
}

enum Phase {
    /// Waiting for the demo light to connect.
    Connecting,
    Prepare,
    Settle(u32),
    Capturing,
    Done,
}

/// Drives the window through the shots, one step per frame.
pub struct Script {
    dir: PathBuf,
    shots: Vec<Shot>,
    index: usize,
    phase: Phase,
    info: Option<BulbInfo>,
    started: Instant,
    pub failed: bool,
    scale_set: bool,
    prepared_at: Instant,
}

impl Script {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            shots: shots(),
            index: 0,
            phase: Phase::Connecting,
            info: None,
            started: Instant::now(),
            failed: false,
            scale_set: false,
            prepared_at: Instant::now(),
        }
    }

    pub fn initial_size(&self) -> [f32; 2] {
        let [w, h] = self.shots[0].size;
        [w * SCALE, h * SCALE]
    }

    fn native_ppp(ctx: &Context) -> f32 {
        ctx.input(|i| i.viewport().native_pixels_per_point)
            .unwrap_or(1.0)
    }

    /// Put the studio back to a plain connected state between shots.
    fn reset(&self, studio: &mut Studio) {
        if let Some(info) = &self.info {
            studio.conn = Conn::Connected(info.clone());
        }
        if studio.rhythm.daylight() {
            studio.toggle_daylight();
        }
        if studio.rhythm.flow_chosen() {
            studio.toggle_flow();
        }
        studio.note = None;
        studio.details_open = false;
        studio.setup_details_open = false;
        studio.naming = None;
        studio.removed = None;
        studio.room_edit = None;
        studio.hex_edit = None;
        studio.pinned_flow_phase = None;
        // Unpinned, the sequence would stay where the last shot left it.
        studio.pinned_scroll = Some(0.0);
        studio.wifi = Default::default();
    }

    pub fn step(&mut self, ctx: &Context, studio: &mut Studio, keyboard_nav: &mut bool) {
        ctx.request_repaint();
        if self.started.elapsed() > TIMEOUT {
            log::error!("screenshots: timed out");
            self.failed = true;
            self.phase = Phase::Done;
        }
        if !self.scale_set {
            // Render at SCALE physical pixels per point whatever the
            // display's own scale.
            let native = Self::native_ppp(ctx);
            ctx.set_zoom_factor(SCALE / native);
            self.scale_set = true;
        }
        match self.phase {
            Phase::Connecting => {
                if let Conn::Connected(info) = &studio.conn {
                    self.info = Some(info.clone());
                    log::info!("screenshots: connected to the demo light");
                    self.phase = Phase::Prepare;
                }
            }
            Phase::Prepare => {
                self.reset(studio);
                egui::Popup::close_all(ctx);
                *keyboard_nav = false;
                ctx.memory_mut(|m| m.surrender_focus(m.focused().unwrap_or(egui::Id::NULL)));
                let shot = &self.shots[self.index];
                // In points, which the zoom factor already scales.
                let [w, h] = shot.size;
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(w, h)));
                (shot.prepare)(studio, ctx, keyboard_nav);
                self.prepared_at = Instant::now();
                self.phase = Phase::Settle(0);
            }
            Phase::Settle(n) => {
                // Hold keyboard focus on the hue ribbon for this shot, as a
                // Tab press would leave it.
                if self.shots[self.index].name == "keyboard-focus" {
                    *keyboard_nav = true;
                    ctx.memory_mut(|m| m.request_focus(light::hue_id()));
                }
                if self.shots[self.index].name == NETWORK_LIST {
                    egui::Popup::open_id(ctx, controls::choice_list(setup::network_id()));
                }
                let [w, h] = self.shots[self.index].size;
                let rect = ctx.content_rect();
                let sized = (rect.width() - w).abs() < 1.0 && (rect.height() - h).abs() < 1.0;
                let idle = !studio.brightness_out.is_pending() && !studio.color_out.is_pending();
                if n % 30 == 29 {
                    log::info!(
                        "screenshot {}: waiting (size {:?}, idle {idle})",
                        self.shots[self.index].name,
                        rect.size()
                    );
                }
                let waited = self.prepared_at.elapsed() >= SETTLE_TIME;
                if n >= SETTLE_FRAMES && sized && idle && waited {
                    ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::new(self.index)));
                    self.phase = Phase::Capturing;
                } else {
                    self.phase = Phase::Settle(n + 1);
                }
            }
            Phase::Capturing => {
                let image = ctx.input(|i| {
                    i.events.iter().find_map(|e| match e {
                        egui::Event::Screenshot { image, .. } => Some(image.clone()),
                        _ => None,
                    })
                });
                if let Some(image) = image {
                    let name = self.shots[self.index].name;
                    match save(&self.dir, name, &image) {
                        Ok(path) => log::info!("screenshot: {}", path.display()),
                        Err(e) => {
                            log::error!("screenshot {name}: {e}");
                            self.failed = true;
                        }
                    }
                    self.index += 1;
                    self.phase = if self.index < self.shots.len() {
                        Phase::Prepare
                    } else {
                        Phase::Done
                    };
                }
            }
            Phase::Done => {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }
}

fn save(dir: &Path, name: &str, image: &egui::ColorImage) -> anyhow::Result<PathBuf> {
    let [w, h] = image.size;
    let bytes: Vec<u8> = image
        .pixels
        .iter()
        .flat_map(|c| [c.r(), c.g(), c.b(), 255])
        .collect();
    let buffer = image::RgbaImage::from_raw(w as u32, h as u32, bytes)
        .ok_or_else(|| anyhow::anyhow!("image size mismatch"))?;
    let path = dir.join(format!("{name}.png"));
    buffer.save(&path)?;
    Ok(path)
}

/// Run the whole screenshot set into `dir`.
pub fn run(dir: PathBuf) -> anyhow::Result<()> {
    std::fs::create_dir_all(&dir)?;
    let waker = Waker::default();
    let mut connector = DemoConnector::new(Scenario::Connected, Duration::ZERO);
    connector.time = Some(evening());
    let worker = worker::spawn_with_budget(Box::new(connector), waker.clone(), 10_000);
    let prefs = Preferences {
        room: "Living room".to_owned(),
        scenes: mock::demo_scenes(),
        ..Preferences::default()
    };
    let mut studio = Studio::new(worker, None, prefs, false, true);
    studio.clock = Some(evening());
    let mut script = Script::new(dir);
    crate::window::run(&mut studio, &waker, Some(&mut script))
        .map_err(|e| anyhow::anyhow!("window: {e}"))?;
    if script.failed {
        anyhow::bail!("some screenshots were not saved");
    }
    Ok(())
}
