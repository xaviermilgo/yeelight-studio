//! `yeelightctl`: quick terminal control for the bulb.
//!
//! Owner: `feat/cli`. The subcommands mirror the legacy `yeelightctl.py`;
//! the owner may reshape them freely.

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "yeelightctl",
    version,
    about = "Control a Yeelight bulb on your LAN"
)]
struct Cli {
    /// Bulb address; skips discovery.
    #[arg(long, global = true)]
    ip: Option<std::net::Ipv4Addr>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[allow(dead_code)] // stub: fields are read once `run` is implemented
enum Command {
    /// Print power, brightness, temperature, mode, colour and name.
    Status,
    /// Turn the light on.
    On,
    /// Turn the light off.
    Off,
    /// Toggle power.
    Toggle,
    /// Set brightness (1-100 %).
    Bright { percent: u8 },
    /// Set white colour temperature (1700-6500 K).
    Ct { kelvin: u16 },
    /// Set an RGB colour, e.g. `#FF9966`.
    Rgb { color: yeelight_core::Rgb },
    /// Apply a built-in mood (Relax, Reading, Focus, Energize, Movie, Night).
    Mood { name: String },
    /// Apply the circadian (time-of-day) target.
    Auto,
    /// Start the looping party colour flow.
    Party,
    /// Stop a running flow.
    Stop,
    /// Find the bulb and print its address, name and model.
    Discover,
}

fn main() -> anyhow::Result<()> {
    run(Cli::parse())
}

#[allow(unused_variables)] // stub: remove with the implementation
fn run(cli: Cli) -> anyhow::Result<()> {
    todo!("feat/cli")
}
