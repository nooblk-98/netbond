//! The side that runs on your PC: one UDP socket per adapter, one tunnel.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::crypto::{Initiator, Key, RESP};
use crate::net::{self, Adapter};
use crate::session::{Output, Session, MAX_DATAGRAM, MAX_LINKS};
use crate::{device, CLIENT_IP};

const REPORT_EVERY: Duration = Duration::from_secs(2);
const SERVER_SILENT: Duration = Duration::from_secs(6);

pub struct Options {
    /// `host:port` of your server.
    pub server: String,
    pub key: Key,
    /// Adapter names. Empty means every adapter that has a gateway.
    pub links: Vec<String>,
    /// Send all internet traffic through the tunnel.
    pub route_all: bool,
    pub dns: Ipv4Addr,
}

struct Link {
    id: u8,
    name: String,
    socket: Option<(Ipv4Addr, Arc<UdpSocket>, JoinHandle<()>)>,
    reported: (u64, u64),
}

impl Link {
    /// Opens, reopens or closes the socket to follow what the adapter is doing
    /// (cable pulled, phone plugged back in, new address).
    fn refresh(
        &mut self,
        adapters: &[Adapter],
        server: SocketAddr,
        incoming: &mpsc::Sender<(u8, Vec<u8>)>,
    ) {
        let adapter = adapters.iter().find(|a| a.up && a.matches(&self.name));
        if self.socket.as_ref().map(|s| s.0) == adapter.map(|a| a.ip) {
            return;
        }
        if let Some((_, _, reader)) = self.socket.take() {
            reader.abort();
            println!("{}: disconnected", self.name);
        }
        let Some(adapter) = adapter else { return };
        match net::socket_on(adapter, server) {
            Ok(socket) => {
                let socket = Arc::new(socket);
                let reader = tokio::spawn(read(self.id, socket.clone(), incoming.clone()));
                println!("{}: using address {}", self.name, adapter.ip);
                self.socket = Some((adapter.ip, socket, reader));
            }
            Err(e) => eprintln!("{}: cannot open a socket: {e}", self.name),
        }
    }

    /// A full send buffer or a dead link just loses the datagram, as networks do.
    fn send(&self, datagram: &[u8]) {
        if let Some((_, socket, _)) = &self.socket {
            let _ = socket.try_send(datagram);
        }
    }
}

async fn read(link: u8, socket: Arc<UdpSocket>, incoming: mpsc::Sender<(u8, Vec<u8>)>) {
    let mut buf = [0u8; MAX_DATAGRAM];
    loop {
        match socket.recv(&mut buf).await {
            Ok(n) => {
                if incoming.send((link, buf[..n].to_vec())).await.is_err() {
                    return;
                }
            }
            // ICMP errors and adapters going away show up here; keep trying.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

fn choose_links(wanted: &[String], adapters: &[Adapter]) -> Result<Vec<String>> {
    let names: Vec<String> = if wanted.is_empty() {
        adapters
            .iter()
            .filter(|a| a.up && a.gateway.is_some())
            .map(|a| a.name.clone())
            .collect()
    } else {
        for name in wanted {
            if !adapters.iter().any(|a| a.matches(name)) {
                println!("{name}: not connected yet, will use it when it appears");
            }
        }
        wanted.to_vec()
    };
    if names.is_empty() {
        bail!("no connected adapter found; see `netbond links`");
    }
    if names.len() > MAX_LINKS {
        bail!("at most {MAX_LINKS} adapters can be bonded");
    }
    if names.len() == 1 {
        println!(
            "Only one adapter ({}): the tunnel works, but adds no speed.",
            names[0]
        );
    }
    Ok(names)
}

pub async fn run(options: Options) -> Result<()> {
    let server = tokio::net::lookup_host(&options.server)
        .await
        .with_context(|| format!("cannot find {} (use host:port)", options.server))?
        .find(SocketAddr::is_ipv4)
        .context("the server has no IPv4 address")?;

    let adapters = net::adapters();
    let mut links: Vec<Link> = choose_links(&options.links, &adapters)?
        .into_iter()
        .enumerate()
        .map(|(id, name)| Link {
            id: id as u8,
            name,
            socket: None,
            reported: (0, 0),
        })
        .collect();

    let (incoming_tx, mut incoming) = mpsc::channel(1024);
    for link in &mut links {
        link.refresh(&adapters, server, &incoming_tx);
    }

    let mut session: Option<Session> = None;
    let mut handshake: Option<Initiator> = None;
    let mut handshake_sent = Instant::now();
    let mut handshake_tries = 0u32;
    let mut timestamp = 0u64;
    let mut tunnel = None;
    let (_unused, mut packets) = mpsc::channel::<Vec<u8>>(1);
    let mut reported = Instant::now();

    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    println!("Connecting to {server} ...");

    loop {
        let mut out = Output::default();
        let now = Instant::now();
        let can_send = session.as_ref().is_some_and(|s| s.can_send(now));

        tokio::select! {
            Some((link, datagram)) = incoming.recv() => {
                if datagram.first() == Some(&RESP) {
                    let Some(Ok((id, keys))) = handshake.as_mut().map(|h| h.finish(&datagram)) else {
                        continue;
                    };
                    handshake = None;
                    let mut new = Session::new(id, keys, now);
                    for link in &links {
                        new.add_link(link.id);
                        // Counters restart with every new session.
                    }
                    for link in &mut links {
                        link.reported = (0, 0);
                    }
                    session = Some(new);
                    println!("Connected (first answer over {}).", links[link as usize].name);
                    if tunnel.is_none() {
                        let device = device::create(CLIENT_IP)?;
                        packets = device::packets(device.clone());
                        if options.route_all {
                            device::route_all(options.dns)?;
                            println!("All internet traffic now goes through the tunnel.");
                        }
                        tunnel = Some(device);
                    }
                } else if let Some(session) = session.as_mut() {
                    session.receive(&datagram, now, &mut out);
                }
            }
            Some(packet) = packets.recv(), if can_send => {
                if let Some(session) = session.as_mut() {
                    session.send_packet(&packet, now, &mut out);
                }
            }
            _ = tick.tick() => {
                if let Some(session) = session.as_mut() {
                    session.tick(now, &mut out);
                }
                let lost = session
                    .as_ref()
                    .is_none_or(|s| now.duration_since(s.last_received) > SERVER_SILENT);
                if !lost {
                    handshake = None;
                } else if handshake.is_none() || now.duration_since(handshake_sent) >= Duration::from_secs(1) {
                    // Reuse one attempt for a while so a slow reply still matches.
                    if handshake.is_none() || handshake_tries >= 5 {
                        let clock = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
                        timestamp = clock.max(timestamp + 1);
                        handshake = Some(Initiator::new(&options.key, timestamp)?);
                        handshake_tries = 0;
                    }
                    if let Some(attempt) = &handshake {
                        for link in &links {
                            link.send(&attempt.datagram);
                        }
                    }
                    handshake_sent = now;
                    handshake_tries += 1;
                }
                if now.duration_since(reported) >= REPORT_EVERY {
                    let adapters = net::adapters();
                    for link in &mut links {
                        link.refresh(&adapters, server, &incoming_tx);
                    }
                    if let Some(session) = &session {
                        report(&mut links, session, now.duration_since(reported), now);
                    } else {
                        println!("Still waiting for the server (check address, key and firewall).");
                    }
                    reported = now;
                }
            }
            _ = &mut ctrl_c => break,
        }

        for (link, datagram) in out.send {
            if let Some(link) = links.get(link as usize) {
                link.send(&datagram);
            }
        }
        if let Some(device) = &tunnel {
            for packet in out.deliver {
                if let Err(e) = device.send(&packet).await {
                    eprintln!("writing to the tunnel adapter failed: {e}");
                }
            }
        }
    }
    println!("Stopped.");
    Ok(())
}

fn report(links: &mut [Link], session: &Session, over: Duration, now: Instant) {
    let mbps = |bytes: u64| bytes as f64 * 8.0 / over.as_secs_f64() / 1e6;
    let mut line = Vec::new();
    let (mut total_down, mut total_up) = (0.0, 0.0);
    for link in links {
        let Some(path) = session.path(link.id) else {
            continue;
        };
        let down = mbps(path.received_bytes.saturating_sub(link.reported.0));
        let up = mbps(path.sent_bytes.saturating_sub(link.reported.1));
        link.reported = (path.received_bytes, path.sent_bytes);
        total_down += down;
        total_up += up;
        if path.alive(now) {
            let ping = path.srtt().unwrap_or_default().as_millis();
            line.push(format!(
                "{}: {ping} ms, down {down:.1}, up {up:.1}",
                link.name
            ));
        } else {
            line.push(format!("{}: no connection", link.name));
        }
    }
    println!(
        "{} | total down {total_down:.1}, up {total_up:.1} Mbps",
        line.join(" | ")
    );
}
