//! The side that runs on your VPS. Serves one client at a time.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use tokio::time::MissedTickBehavior;

use crate::crypto::{Key, Responder, INIT};
use crate::session::{Output, Session, MAX_DATAGRAM, MAX_LINKS};
use crate::{device, net, SERVER_IP};

pub async fn run(listen: SocketAddr, key: Key) -> Result<()> {
    let socket =
        net::listening_socket(listen).with_context(|| format!("cannot listen on {listen}"))?;
    let tunnel = device::create(SERVER_IP)?;
    let mut packets = device::packets(tunnel.clone());

    let mut session: Option<Session> = None;
    // Where each of the client's links was last seen.
    let mut addresses: [Option<SocketAddr>; MAX_LINKS] = [None; MAX_LINKS];
    let mut last_timestamp = 0u64;
    let mut last_handshake: (Vec<u8>, Vec<u8>) = Default::default();

    let mut buf = [0u8; MAX_DATAGRAM];
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    println!("Listening on udp {listen}");

    loop {
        let mut out = Output::default();
        let now = Instant::now();
        let can_send = session.as_ref().is_some_and(|s| s.can_send(now));

        tokio::select! {
            received = socket.recv_from(&mut buf) => {
                let Ok((len, from)) = received else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                let datagram = &buf[..len];
                if datagram.first() == Some(&INIT) {
                    if datagram == last_handshake.0 {
                        // The same request over another link, or a retry.
                        let _ = socket.try_send_to(&last_handshake.1, from);
                        continue;
                    }
                    // Anything not made with our key gets no answer at all.
                    let Ok(request) = Responder::read(&key, datagram) else { continue };
                    if request.timestamp <= last_timestamp {
                        continue;
                    }
                    last_timestamp = request.timestamp;
                    let mut id = [0u8; 4];
                    getrandom::fill(&mut id).map_err(|e| anyhow!("random generator failed: {e}"))?;
                    let id = u32::from_be_bytes(id);
                    let (reply, keys) = request.reply(id)?;
                    let _ = socket.try_send_to(&reply, from);
                    last_handshake = (datagram.to_vec(), reply);
                    session = Some(Session::new(id, keys, now));
                    addresses = [None; MAX_LINKS];
                    println!("Client connected from {from}");
                } else if let Some(session) = session.as_mut() {
                    if let Some(link) = session.receive(datagram, now, &mut out) {
                        if let Some(address) = addresses.get_mut(link as usize) {
                            if *address != Some(from) {
                                println!("link {link} is now at {from}");
                                *address = Some(from);
                            }
                        }
                    }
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
            }
            _ = &mut ctrl_c => break,
        }

        for (link, datagram) in out.send {
            if let Some(Some(address)) = addresses.get(link as usize) {
                let _ = socket.try_send_to(&datagram, *address);
            }
        }
        for packet in out.deliver {
            if let Err(e) = tunnel.send(&packet).await {
                eprintln!("writing to the tunnel adapter failed: {e}");
            }
        }
    }
    println!("Stopped.");
    Ok(())
}
