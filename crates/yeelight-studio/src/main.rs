//! `yeelight-studio`: the desktop lighting studio plus its tray icon.
//!
//! ```text
//! yeelight-studio                    control the light on this network
//! yeelight-studio --demo             a light that lives in memory; no network at all
//! yeelight-studio --demo-setup       the same, starting with the setup sequence
//! yeelight-studio --screenshot DIR   save the review screenshots into DIR and exit
//! yeelight-studio --reduced-motion   no easing or bloom (also YEELIGHT_REDUCED_MOTION=1)
//! yeelight-studio --no-menu-entry    do not add the app to the applications menu
//! ```
//!
//! Owner: `feat/ui` (the tray is spawned here and its handle passed to the
//! studio, so `feat/tray` never edits this file).

mod app;
mod contrast;
mod desktop_entry;
mod field;
mod mock;
mod model;
mod screenshot;
mod setup;
mod theme;
mod tray;
mod ui;
mod window;
mod worker;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use yeelight_core::Preferences;

use crate::app::Studio;
use crate::mock::{DemoConnector, Scenario};
use crate::worker::{Connector, LanConnector, Waker};

const USAGE: &str = "\
Usage: yeelight-studio [--demo | --demo-setup | --screenshot DIR] [--reduced-motion]
                       [--no-menu-entry]

  --demo             run against a light that lives in memory (no network)
  --demo-setup       as --demo, starting with the setup sequence
  --screenshot DIR   save one PNG per review state into DIR, then exit
  --reduced-motion   change colours instantly (or set YEELIGHT_REDUCED_MOTION=1)
  --no-menu-entry    do not add the app to the applications menu";

#[derive(Debug, Default, PartialEq)]
struct Args {
    demo: Option<Scenario>,
    screenshot: Option<PathBuf>,
    reduced_motion: bool,
    no_menu_entry: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => out.demo = Some(Scenario::Connected),
            "--demo-setup" => out.demo = Some(Scenario::Setup),
            "--reduced-motion" => out.reduced_motion = true,
            "--no-menu-entry" => out.no_menu_entry = true,
            "--screenshot" => {
                let dir = args
                    .next()
                    .ok_or("--screenshot needs a directory to save into")?;
                out.screenshot = Some(PathBuf::from(dir));
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    Ok(out)
}

fn reduced_motion_from_env() -> bool {
    std::env::var("YEELIGHT_REDUCED_MOTION").is_ok_and(|v| !v.is_empty() && v != "0")
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,zbus=warn,tracing=warn"),
    )
    .init();

    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("yeelight-studio: {message}\n");
            }
            eprintln!("{USAGE}");
            return if message.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };

    if let Some(dir) = args.screenshot {
        return match screenshot::run(dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("yeelight-studio: {e}");
                ExitCode::FAILURE
            }
        };
    }

    if args.demo.is_none() && !args.no_menu_entry {
        desktop_entry::ensure();
    }

    match run_studio(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("yeelight-studio: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_studio(args: &Args) -> eframe::Result {
    let reduced_motion = args.reduced_motion || reduced_motion_from_env();
    let waker = Waker::default();

    let connector: Box<dyn Connector> = match args.demo {
        Some(scenario) => Box::new(DemoConnector::new(scenario, Duration::from_millis(90))),
        None => Box::new(LanConnector),
    };
    let worker = worker::spawn(connector, waker.clone());

    // Demo mode never reads or writes the user's preferences.
    let (prefs, persist) = match args.demo {
        Some(_) => (
            Preferences {
                room: "Living room".to_owned(),
                scenes: mock::demo_scenes(),
                ..Preferences::default()
            },
            false,
        ),
        None => (Preferences::load(), true),
    };

    let tray = tray::spawn({
        let waker = waker.clone();
        move || waker.wake()
    });
    let mut studio = Studio::new(worker, tray, prefs, persist, reduced_motion);

    loop {
        window::run(&mut studio, &waker, None)?;
        if studio.quit || studio.tray.is_none() {
            break;
        }
        log::info!("window closed; still running in the tray");
        if !studio.run_without_window() {
            break;
        }
        log::info!("opening the window again");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn arguments() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
        assert_eq!(parse(&["--demo"]).unwrap().demo, Some(Scenario::Connected));
        assert_eq!(
            parse(&["--screenshot", "out"]).unwrap().screenshot,
            Some(PathBuf::from("out"))
        );
        assert!(parse(&["--screenshot"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["--reduced-motion"]).unwrap().reduced_motion);
        assert!(parse(&["--no-menu-entry"]).unwrap().no_menu_entry);
    }
}
