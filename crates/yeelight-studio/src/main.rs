//! `yeelight-studio`: the desktop lighting studio plus its tray icon.
//!
//! ```text
//! yeelight-studio                    control the light on this network
//! yeelight-studio --demo             a light that lives in memory; no network at all
//! yeelight-studio --demo-setup       the same, starting with the setup sequence
//! yeelight-studio --demo-setup-5ghz  the same, with this computer on a 5 GHz network
//! yeelight-studio --screenshot DIR   save the review screenshots into DIR and exit
//! yeelight-studio --reduced-motion   no easing or bloom (also YEELIGHT_REDUCED_MOTION=1)
//! yeelight-studio --toggle           turn the light on or off
//! yeelight-studio --quit             quit the running studio
//! yeelight-studio --no-menu-entry    do not add the app to the applications menu
//! ```
//!
//! Only one studio runs at a time: a second launch passes its request to the
//! first and exits (see `instance.rs`).
//!
//! Owner: `feat/ui` (the tray is spawned here and its handle passed to the
//! studio, so `feat/tray` never edits this file).

mod app;
mod contrast;
mod desktop_entry;
mod field;
mod instance;
mod mock;
mod model;
mod screenshot;
mod setup;
mod theme;
mod tray;
mod ui;
mod wifi;
mod window;
mod worker;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use yeelight_core::Preferences;

use crate::app::{Quit, Studio};
use crate::instance::{Claim, Command, Primary};
use crate::mock::{DemoConnector, Scenario};
use crate::tray::TrayEvent;
use crate::worker::{Connector, LanConnector, Waker};

const USAGE: &str = "\
Usage: yeelight-studio [--demo | --demo-setup | --demo-setup-5ghz | --screenshot DIR]
                       [--reduced-motion] [--toggle | --quit] [--no-menu-entry]

  --demo             run against a light that lives in memory (no network)
  --demo-setup       as --demo, starting with the setup sequence
  --demo-setup-5ghz  as --demo-setup, with this computer on a 5 GHz network
  --screenshot DIR   save one PNG per review state into DIR, then exit
  --reduced-motion   change colours instantly (or set YEELIGHT_REDUCED_MOTION=1)
  --toggle           turn the light on or off, starting the app if needed
  --quit             quit the app if it is running
  --no-menu-entry    do not add the app to the applications menu";

#[derive(Debug, Default, PartialEq)]
struct Args {
    demo: Option<Scenario>,
    screenshot: Option<PathBuf>,
    reduced_motion: bool,
    /// What to ask of a studio that is already running (default: show).
    command: Option<Command>,
    no_menu_entry: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => out.demo = Some(Scenario::Connected),
            "--demo-setup" => out.demo = Some(Scenario::Setup),
            "--demo-setup-5ghz" => out.demo = Some(Scenario::Setup5Ghz),
            "--reduced-motion" => out.reduced_motion = true,
            "--toggle" | "--quit" => {
                let command = if arg == "--quit" {
                    Command::Quit
                } else {
                    Command::Toggle
                };
                if out.command.replace(command).is_some_and(|c| c != command) {
                    return Err("--toggle and --quit cannot be combined".to_owned());
                }
            }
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

    let instance = match claim_instance(&args) {
        Ok(instance) => instance,
        Err(code) => return code,
    };

    // Only the studio that stays: a launch that handed over has exited above.
    if args.demo.is_none() && !args.no_menu_entry {
        desktop_entry::ensure();
    }

    match run_studio(&args, instance) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("yeelight-studio: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Become the running studio, or pass the request to the one there is and
/// return the code to exit with. `Ok(None)`: carry on without the check,
/// because a studio that may run twice beats one that will not start.
fn claim_instance(args: &Args) -> Result<Option<Primary>, ExitCode> {
    let command = args.command.unwrap_or(Command::Show);
    let claim =
        instance::socket_path(args.demo.is_some()).and_then(|path| instance::claim(&path, command));
    match claim {
        Ok(Claim::Primary(primary)) => Ok(Some(primary)),
        Ok(Claim::Accepted) => {
            eprintln!("{}", command.accepted());
            Err(ExitCode::SUCCESS)
        }
        Ok(Claim::NothingToQuit) => {
            eprintln!("Yeelight Studio is not running; nothing to quit.");
            Err(ExitCode::SUCCESS)
        }
        Ok(Claim::Unanswered(e)) => {
            eprintln!("Yeelight Studio is already running but did not respond: {e}.");
            Err(ExitCode::FAILURE)
        }
        Err(e) if command == Command::Quit => {
            eprintln!("yeelight-studio: could not look for a running studio: {e}");
            Err(ExitCode::FAILURE)
        }
        Err(e) => {
            log::warn!("cannot tell whether the studio is already running: {e}");
            Ok(None)
        }
    }
}

fn run_studio(args: &Args, mut instance: Option<Primary>) -> eframe::Result {
    let reduced_motion = args.reduced_motion || reduced_motion_from_env();
    let waker = Waker::default();

    let (requests, remote) = mpsc::channel();
    if let Some(primary) = &mut instance {
        let waker = waker.clone();
        let listening = primary.listen(move |command| {
            let _ = requests.send(TrayEvent::from(command));
            waker.wake();
        });
        if let Err(e) = listening {
            log::warn!("cannot listen for later launches: {e}");
            instance = None;
        }
    }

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
    studio.remote = Some(remote);
    studio.toggle_on_connect = args.command == Some(Command::Toggle);

    loop {
        if let Err(e) = window::run(&mut studio, &waker, None) {
            log::info!("quitting: the window failed");
            return Err(e);
        }
        if studio.quit.is_some() || studio.tray.is_none() {
            break;
        }
        log::info!("window closed; still running in the tray");
        if !studio.run_without_window() {
            break;
        }
        log::info!("opening the window again");
    }
    log::info!("quitting: {}", studio.quit.unwrap_or(Quit::WindowClosed));
    // Before the tray and worker wind down, so a launch from here on starts
    // afresh instead of talking to a studio that is leaving.
    drop(instance);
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
        assert_eq!(
            parse(&["--demo", "--toggle"]).unwrap().command,
            Some(Command::Toggle)
        );
        assert_eq!(parse(&["--quit"]).unwrap().command, Some(Command::Quit));
        assert!(parse(&["--toggle", "--quit"]).is_err());
        assert!(parse(&["--no-menu-entry"]).unwrap().no_menu_entry);
    }
}
