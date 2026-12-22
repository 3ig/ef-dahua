//! Starts the app on macOS, Windows and Linux.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use clap::Parser;
use dh_app::Start;

#[derive(Parser)]
#[command(
    name = "ef-dahua",
    version,
    about = "Live view for Dahua cameras and recorders"
)]
struct Options {
    /// Play recordings in the device's own format instead, one per tile.
    #[arg(long, num_args = 1..=16)]
    file: Vec<PathBuf>,
    /// Connect to a simulated recorder at this port of this computer.
    #[cfg(debug_assertions)]
    #[arg(long, hide = true)]
    simulator: Option<u16>,
    /// Look for new versions at this address instead of GitHub.
    #[cfg(debug_assertions)]
    #[arg(long, hide = true)]
    update_server: Option<String>,
}

fn main() -> anyhow::Result<()> {
    let options = Options::parse();
    #[allow(unused_mut)]
    let mut start = Start {
        files: options.file,
        ..Start::default()
    };
    #[cfg(debug_assertions)]
    {
        let password = || std::env::var("SIMULATOR_PASSWORD").unwrap_or_default();
        start.simulator = options.simulator.map(|port| (port, password()));
        start.update_server = options.update_server;
    }
    dh_app::run(start)
}
