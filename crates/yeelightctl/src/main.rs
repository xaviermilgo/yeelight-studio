//! `yeelightctl`: quick terminal control for the bulb.
//!
//! `main` only parses arguments, connects and hands over to
//! [`commands`], which is written against [`LightBackend`] and tested with
//! [`yeelight_core::MockBulb`].

mod cli;
mod commands;
mod error;

use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use yeelight_core::{chrono, LanBulb, LightBackend, Preferences};

use crate::cli::{Cli, Command};
use crate::commands::Context;
use crate::error::CliError;

/// How long `discover` waits for SSDP replies (the legacy CLI used 3 s).
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(3);

fn main() -> ExitCode {
    let cli = Cli::parse();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let result = dispatch(&cli, &mut out).and_then(|()| out.flush().map_err(CliError::from));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.is_broken_pipe() => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(cli: &Cli, out: &mut dyn Write) -> Result<(), CliError> {
    match &cli.command {
        Command::Discover => {
            let found = yeelight_core::discover(DISCOVER_TIMEOUT)
                .map_err(|source| CliError::Connect { ip: None, source })?;
            commands::print_discovered(found, out, cli.json)
        }
        Command::Scenes => commands::list_scenes(&Preferences::load().scenes, out, cli.json),
        Command::Bulb(command) => {
            let mut bulb = connect(cli.ip)?;
            let ctx = Context {
                json: cli.json,
                prefs: Preferences::load(),
                now: chrono::Local::now().time(),
            };
            commands::run(command, &mut bulb as &mut dyn LightBackend, out, &ctx)
        }
    }
}

/// Connect to `ip`, or find the bulb first when no address was given.
fn connect(ip: Option<Ipv4Addr>) -> Result<LanBulb, CliError> {
    match ip {
        Some(ip) => LanBulb::connect(ip),
        None => LanBulb::discover_and_connect(),
    }
    .map_err(|source| CliError::Connect { ip, source })
}
