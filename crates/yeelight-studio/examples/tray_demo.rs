//! Try the tray without the app or a bulb.
//!
//! ```sh
//! RUST_LOG=debug cargo run -p yeelight-studio --example tray_demo [seconds]
//! ```
//!
//! Spawns the real tray, cycles fake light states through
//! `TrayHandle::update` (calling it every "frame", like the UI does), and
//! prints every event it receives. Click the icon and its menu while it
//! runs; choose Quit, or wait `seconds` (default 60), to stop.

#[path = "../src/tray.rs"]
mod tray;

use std::time::{Duration, Instant};

use yeelight_core::{ColorMode, LightState, Power, Rgb};

fn states() -> Vec<(&'static str, LightState)> {
    let base = LightState::unknown();
    let on = LightState {
        power: Power::On,
        brightness: 40,
        ct: 2700,
        name: Some("Demo lamp".into()),
        ..base.clone()
    };
    vec![
        ("not connected", base.clone()),
        (
            "off",
            LightState {
                power: Power::Off,
                ..on.clone()
            },
        ),
        ("warm white", on.clone()),
        (
            "cool white",
            LightState {
                brightness: 100,
                ct: 6500,
                ..on.clone()
            },
        ),
        (
            "pink",
            LightState {
                brightness: 75,
                color_mode: ColorMode::Rgb,
                rgb: Rgb::new(255, 0, 128),
                ..on.clone()
            },
        ),
        (
            "blue flow",
            LightState {
                brightness: 60,
                color_mode: ColorMode::Hsv,
                rgb: Rgb::from_hsv(220, 100),
                flowing: true,
                ..on
            },
        ),
    ]
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);

    let Some(tray) = tray::spawn(|| println!("repaint requested")) else {
        eprintln!("no tray available (see the log above)");
        std::process::exit(2);
    };
    println!(
        "tray running for {seconds}s (pid {}); click it",
        std::process::id()
    );

    let states = states();
    let started = Instant::now();
    let frame = Duration::from_millis(16);
    let mut shown = usize::MAX;
    let mut frames = 0u64;
    let mut slow_frames = 0u64;
    while started.elapsed() < Duration::from_secs(seconds) {
        let index = (started.elapsed().as_secs() / 4) as usize % states.len();
        let (label, state) = &states[index];
        if index != shown {
            println!("state: {label}");
            shown = index;
        }

        let t = Instant::now();
        tray.update(state);
        if t.elapsed() > Duration::from_millis(2) {
            slow_frames += 1;
        }
        frames += 1;

        for event in tray.events().try_iter() {
            println!("event: {event:?}");
            if event == tray::TrayEvent::Quit {
                println!("quit requested");
                return;
            }
        }
        std::thread::sleep(frame);
    }
    println!("{frames} frames, {slow_frames} took over 2 ms (state changes)");
    drop(tray);
    println!("tray shut down");
}
