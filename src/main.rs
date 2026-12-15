use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use netbond::{client, crypto, net, server};

#[derive(Parser)]
#[command(
    version,
    about = "Bond several internet connections into one through your own server"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print a new secret key. Use the same one on the server and the client.
    Genkey,
    /// List the network adapters on this computer.
    Links,
    /// Run on your VPS.
    Server {
        #[arg(long, default_value = "0.0.0.0:5151")]
        listen: SocketAddr,
        #[command(flatten)]
        key: KeyArgs,
    },
    /// Run on your PC.
    Client {
        /// Your server as host:port
        #[arg(long)]
        server: String,
        /// Adapter to use (repeat for each). Default: all that have internet.
        #[arg(long = "link")]
        links: Vec<String>,
        /// Send all internet traffic through the tunnel.
        #[arg(long)]
        route_all: bool,
        /// DNS server used with --route-all on Windows.
        #[arg(long, default_value = "1.1.1.1")]
        dns: Ipv4Addr,
        #[command(flatten)]
        key: KeyArgs,
    },
}

#[derive(Args)]
struct KeyArgs {
    /// File holding the key from `netbond genkey`.
    #[arg(long)]
    key_file: Option<PathBuf>,
    /// The key itself (better: use --key-file or the variable).
    #[arg(long, env = "NETBOND_KEY", hide_env_values = true)]
    key: Option<String>,
}

impl KeyArgs {
    fn load(self) -> Result<crypto::Key> {
        let text = match self.key_file {
            Some(path) => std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?,
            None => self.key.context("give --key-file or set NETBOND_KEY")?,
        };
        crypto::parse_key(&text)
    }
}

fn print_event(event: client::Event) {
    use client::{Event, LinkState};
    match event {
        Event::Log(text) => println!("{text}"),
        Event::Connected | Event::Waiting => {}
        Event::Stats { links, down, up } => {
            let parts: Vec<String> = links
                .iter()
                .map(|l| match l.state {
                    LinkState::Active => format!(
                        "{}: {} ms, down {:.1}, up {:.1}",
                        l.name,
                        l.ping_ms.unwrap_or(0),
                        l.down,
                        l.up
                    ),
                    LinkState::Silent => format!("{}: no connection", l.name),
                    LinkState::Missing => format!("{}: not connected", l.name),
                })
                .collect();
            println!(
                "{} | total down {down:.1}, up {up:.1} Mbps",
                parts.join(" | ")
            );
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Genkey => println!("{}", crypto::new_key()?),
        Command::Links => {
            for a in net::adapters() {
                let state = if a.up { "up" } else { "down" };
                let gateway = a
                    .gateway
                    .map_or("no internet gateway".into(), |g| format!("gateway {g}"));
                println!(
                    "{:<40} {state:<5} {:<16} {gateway}",
                    a.name,
                    a.ip.to_string()
                );
            }
        }
        Command::Server { listen, key } => server::run(listen, key.load()?).await?,
        Command::Client {
            server,
            links,
            route_all,
            dns,
            key,
        } => {
            let key = key.load()?;
            let options = client::Options {
                server,
                key,
                links,
                route_all,
                dns,
            };
            let stop = async {
                let _ = tokio::signal::ctrl_c().await;
            };
            client::run(options, print_event, stop).await?
        }
    }
    Ok(())
}
