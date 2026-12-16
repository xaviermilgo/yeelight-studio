//! `yeelightctl`: quick terminal control for the bulb.

#[allow(dead_code)] // the parsed command is executed in a later commit
mod cli;

use clap::Parser;

fn main() {
    let cli = cli::Cli::parse();
    todo!("feat/cli: run {cli:?}")
}
