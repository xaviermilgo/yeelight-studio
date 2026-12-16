//! `yeelightctl`: quick terminal control for the bulb.

#[allow(dead_code)] // the parsed command is executed in a later commit
mod cli;
#[allow(dead_code)] // used once commands are wired up
mod error;

use clap::Parser;

fn main() {
    let cli = cli::Cli::parse();
    todo!("feat/cli: run {cli:?}")
}
