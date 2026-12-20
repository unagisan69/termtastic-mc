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
mod web;

use anyhow::{Context, Result, bail};
use etcetera::BaseStrategy;
use meshcore::{aio, companion};
use std::{env, net::Ipv4Addr};

pub const APP_NAME: &str = env!("CARGO_PKG_NAME");
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_REPO: &str = env!("CARGO_PKG_REPOSITORY");

const DEFAULT_ENDPOINT: &str = "127.0.0.1:5000";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args().skip(1).collect::<Vec<_>>();
    let web_port = args
        .iter()
        .position(|arg| arg == "--web")
        .map(|index| {
            let port = args
                .get(index + 1)
                .context("--web needs a local port")?
                .parse::<u16>()?;
            args.drain(index..=index + 1);
            Ok::<_, anyhow::Error>(port)
        })
        .transpose()?;
    let web_listener = match web_port {
        Some(port) => Some(
            tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .await
                .context("Could not start the local web interface")?,
        ),
        None => None,
    };
    let mut args = args.into_iter();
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
            let result = open_client(DEFAULT_ENDPOINT, false, web_listener).await;
            drop(bridge);
            return result;
        }
        Some("--probe") => (args.next().unwrap_or_else(|| DEFAULT_ENDPOINT.to_owned()), true),
        Some("--help" | "-h") => {
            println!(
                "termtastic-mc {}\n\nUsage: termtastic-mc [--tcp HOST:PORT | --probe [HOST:PORT] | --aio [--channel NAME]] [--web PORT]\n--web exposes the browser UI on 127.0.0.1.\nDefault: {DEFAULT_ENDPOINT}\n--aio starts the onboard radio bridge and stops it when the app exits.\n--probe reads the companion identity without sending LoRa traffic.",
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

    open_client(&endpoint, probe, web_listener).await
}

async fn open_client(endpoint: &str, probe: bool, web_listener: Option<tokio::net::TcpListener>) -> Result<()> {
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
        web_listener,
    )
    .await;
    Ok(())
}
