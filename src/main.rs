mod app;
mod log2state;
mod meshcore;
mod meshtastic;
mod repository;
mod serde;
mod service;
mod state;
mod types;
mod ui;

use anyhow::{Context, Result, bail};
use etcetera::BaseStrategy;
use meshcore::{aio, companion};
use std::env;

pub const APP_NAME: &str = env!("CARGO_PKG_NAME");
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_REPO: &str = env!("CARGO_PKG_REPOSITORY");

const DEFAULT_ENDPOINT: &str = "127.0.0.1:5000";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let (endpoint, probe) = match args.next().as_deref() {
        None => (DEFAULT_ENDPOINT.to_owned(), false),
        Some("--tcp") => (args.next().context("--tcp needs HOST:PORT")?, false),
        Some("--aio") => {
            let mut channels = Vec::new();
            while let Some(flag) = args.next() {
                if flag != "--channel" {
                    bail!("Unexpected AIO argument {flag:?}. Use --channel NAME.");
                }
                channels.push(args.next().context("--channel needs a channel name")?);
            }
            let bridge = aio::Bridge::start(&channels)?;
            let result = open_client(DEFAULT_ENDPOINT, false).await;
            drop(bridge);
            return result;
        }
        Some("--probe") => (args.next().unwrap_or_else(|| DEFAULT_ENDPOINT.to_owned()), true),
        Some("--help" | "-h") => {
            println!(
                "termtastic-mc {}\n\nUsage: termtastic-mc [--tcp HOST:PORT | --probe [HOST:PORT] | --aio [--channel NAME]]\nDefault: {DEFAULT_ENDPOINT}\n--aio starts the onboard radio bridge and stops it when the app exits.\n--probe reads the companion identity without sending LoRa traffic.",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        Some("--version" | "-V") => {
            println!("termtastic-mc {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(arg) => bail!("Unexpected argument {arg:?}. See --help."),
    };
    if args.next().is_some() {
        bail!("Too many arguments. See --help.");
    }

    open_client(&endpoint, probe).await
}

async fn open_client(endpoint: &str, probe: bool) -> Result<()> {
    if probe {
        let companion = companion::Companion::connect(endpoint)?;
        println!("Connected to MeshCore companion {:?}", companion.name);
        return Ok(());
    }
    let xdg = etcetera::choose_base_strategy().map_err(|e| anyhow::anyhow!("{e}"))?;
    app::run(
        xdg.data_dir().join(APP_NAME),
        xdg.config_dir().join(APP_NAME),
        endpoint.parse()?,
    )
    .await;
    Ok(())
}
