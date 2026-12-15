//! The side that runs on your PC: one UDP socket per adapter, one tunnel.
//!
//! `run` reports what happens through a callback, so the same engine drives the
//! command line and the Windows window.

use std::future::Future;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// The adapter is not connected.
    Missing,
    /// We can send, but the server does not answer over it.
    Silent,
    Active,
}

#[derive(Clone, Debug)]
pub struct LinkStats {
    pub name: String,
    pub state: LinkState,
    pub ping_ms: Option<u32>,
    /// Megabits per second since the last report.
    pub down: f64,
    pub up: f64,
}

/// What `run` tells its caller.
#[derive(Clone, Debug)]
pub enum Event {
    Log(String),
    /// A tunnel to the server is up.
    Connected,
    /// No tunnel yet, or the server stopped answering.
    Waiting,
    Stats {
        links: Vec<LinkStats>,
        down: f64,
        up: f64,
    },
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
        report: &mut impl FnMut(Event),
    ) {
        let adapter = adapters.iter().find(|a| a.up && a.matches(&self.name));
        if self.socket.as_ref().map(|s| s.0) == adapter.map(|a| a.ip) {
            return;
        }
        if let Some((_, _, reader)) = self.socket.take() {
            reader.abort();
            report(Event::Log(format!("{}: disconnected", self.name)));
        }
        let Some(adapter) = adapter else { return };
        match net::socket_on(adapter, server) {
            Ok(socket) => {
                let socket = Arc::new(socket);
                let reader = tokio::spawn(read(self.id, socket.clone(), incoming.clone()));
                report(Event::Log(format!(
                    "{}: using address {}",
                    self.name, adapter.ip
                )));
                self.socket = Some((adapter.ip, socket, reader));
            }
            Err(e) => report(Event::Log(format!(
                "{}: cannot open a socket: {e}",
                self.name
            ))),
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

fn choose_links(
    wanted: &[String],
    adapters: &[Adapter],
    report: &mut impl FnMut(Event),
) -> Result<Vec<String>> {
    let names: Vec<String> = if wanted.is_empty() {
        adapters
            .iter()
            .filter(|a| a.up && a.gateway.is_some())
            .map(|a| a.name.clone())
            .collect()
    } else {
        for name in wanted {
            if !adapters.iter().any(|a| a.matches(name)) {
                report(Event::Log(format!(
                    "{name}: not connected yet, will use it when it appears"
                )));
            }
        }
        wanted.to_vec()
    };
    if names.is_empty() {
        bail!("no connected adapter with internet found");
    }
    if names.len() > MAX_LINKS {
        bail!("at most {MAX_LINKS} adapters can be bonded");
    }
    if names.len() == 1 {
        report(Event::Log(format!(
            "Only one connection ({}): the tunnel works, but adds no speed.",
            names[0]
        )));
    }
    Ok(names)
}

/// Runs the tunnel until `stop` finishes. Everything it set up (adapter, routes)
/// is removed again when it returns.
pub async fn run(
    options: Options,
    mut report: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let server = tokio::net::lookup_host(&options.server)
        .await
        .with_context(|| format!("cannot find {} (use host:port)", options.server))?
        .find(SocketAddr::is_ipv4)
        .context("the server has no IPv4 address")?;

    let adapters = net::adapters();
    let mut links: Vec<Link> = choose_links(&options.links, &adapters, &mut report)?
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
        link.refresh(&adapters, server, &incoming_tx, &mut report);
    }

    let mut session: Option<Session> = None;
    let mut handshake: Option<Initiator> = None;
    let mut handshake_sent = Instant::now();
    let mut handshake_tries = 0u32;
    let mut timestamp = 0u64;
    // Declared in this order so that the routes go before the adapter does.
    let mut tunnel = None;
    let mut _routes = None;
    let (_unused, mut packets) = mpsc::channel::<Vec<u8>>(1);
    let mut reported = Instant::now();
    let mut waiting_reports = 0u32;
    let mut was_lost = true;

    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tokio::pin!(stop);
    report(Event::Log(format!("Connecting to {server} ...")));
    report(Event::Waiting);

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
                    for link in &mut links {
                        new.add_link(link.id);
                        // Counters restart with every new session.
                        link.reported = (0, 0);
                    }
                    session = Some(new);
                    was_lost = false;
                    waiting_reports = 0;
                    report(Event::Log(format!(
                        "Connected (first answer over {}).",
                        links[link as usize].name
                    )));
                    report(Event::Connected);
                    if tunnel.is_none() {
                        let device = device::create(CLIENT_IP)?;
                        packets = device::packets(device.clone());
                        if options.route_all {
                            _routes = Some(device::route_all(options.dns)?);
                            report(Event::Log("All internet traffic now goes through the tunnel.".into()));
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
                if lost && !was_lost {
                    was_lost = true;
                    report(Event::Log("The server stopped answering, reconnecting ...".into()));
                    report(Event::Waiting);
                }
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
                        link.refresh(&adapters, server, &incoming_tx, &mut report);
                    }
                    match &session {
                        Some(session) if !lost => {
                            report(stats(&mut links, session, now.duration_since(reported), now));
                        }
                        _ => {
                            waiting_reports += 1;
                            if waiting_reports % 5 == 1 {
                                report(Event::Log(
                                    "Still waiting for the server (check address, key and firewall).".into(),
                                ));
                            }
                        }
                    }
                    reported = now;
                }
            }
            _ = &mut stop => break,
        }

        for (link, datagram) in out.send {
            if let Some(link) = links.get(link as usize) {
                link.send(&datagram);
            }
        }
        if let Some(device) = &tunnel {
            for packet in out.deliver {
                if let Err(e) = device.send(&packet).await {
                    report(Event::Log(format!(
                        "writing to the tunnel adapter failed: {e}"
                    )));
                }
            }
        }
    }
    report(Event::Log("Stopped.".into()));
    Ok(())
}

fn stats(links: &mut [Link], session: &Session, over: Duration, now: Instant) -> Event {
    let mbps = |bytes: u64| bytes as f64 * 8.0 / over.as_secs_f64() / 1e6;
    let (mut total_down, mut total_up) = (0.0, 0.0);
    let mut list = Vec::new();
    for link in links {
        let mut entry = LinkStats {
            name: link.name.clone(),
            state: LinkState::Missing,
            ping_ms: None,
            down: 0.0,
            up: 0.0,
        };
        if let (Some(path), true) = (session.path(link.id), link.socket.is_some()) {
            entry.down = mbps(path.received_bytes.saturating_sub(link.reported.0));
            entry.up = mbps(path.sent_bytes.saturating_sub(link.reported.1));
            link.reported = (path.received_bytes, path.sent_bytes);
            total_down += entry.down;
            total_up += entry.up;
            if path.alive(now) {
                entry.state = LinkState::Active;
                entry.ping_ms = path.srtt().map(|rtt| rtt.as_millis() as u32);
            } else {
                entry.state = LinkState::Silent;
            }
        }
        list.push(entry);
    }
    Event::Stats {
        links: list,
        down: total_down,
        up: total_up,
    }
}
