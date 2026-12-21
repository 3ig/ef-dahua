//! Headless tool for exercising the protocol stack against a real device.

#![forbid(unsafe_code)]

use std::time::Duration;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use dh_transport::Endpoint;

#[derive(Parser)]
#[command(name = "dh", version, about = "Command-line client for Dahua devices")]
struct Cli {
    /// Device serial number (P2P).
    #[arg(long, global = true, conflicts_with = "host")]
    serial: Option<String>,
    /// Device host name or IP address.
    #[arg(long, global = true)]
    host: Option<String>,
    /// Device service port, used with --host.
    #[arg(long, global = true, default_value_t = 37777)]
    port: u16,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open a transport to the device and close it again.
    Connect,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let endpoint = match (cli.serial, cli.host) {
        (Some(serial), None) => Endpoint::P2p { serial },
        (None, Some(host)) => Endpoint::Direct {
            host,
            port: cli.port,
        },
        _ => bail!("give either --serial or --host"),
    };
    match cli.command {
        Command::Connect => {
            dh_transport::connect(&endpoint, Duration::from_secs(10))
                .await
                .context("could not reach the device")?;
            println!("transport opened");
        }
    }
    Ok(())
}
