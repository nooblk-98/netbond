//! One encrypted tunnel spread over several links. Used by both client and server.
//!
//! Datagram: `DATA, session id (4), counter (8), encrypted frame`.
//! Frame: `type (1), link id (1), body`.

use std::time::{Duration, Instant};

use snow::StatelessTransportState;

use crate::crypto::{ReplayWindow, DATA};
use crate::path::{Outgoing, Path};
use crate::reorder::Reorder;

pub const MAX_LINKS: usize = 8;
pub const MAX_DATAGRAM: usize = 2048;
const HEADER: usize = 13;
const PING_INTERVAL: Duration = Duration::from_millis(200);
const MAX_RETRIES: u8 = 2;

const PACKET: u8 = 0;
const ACK: u8 = 1;
const PING: u8 = 2;
const PONG: u8 = 3;

/// What the caller has to do next.
#[derive(Default)]
pub struct Output {
    /// Datagrams to put on the network, each with the link to use.
    pub send: Vec<(u8, Vec<u8>)>,
    /// IP packets to hand to the tunnel device, in order.
    pub deliver: Vec<Vec<u8>>,
}

pub struct Session {
    pub id: u32,
    keys: StatelessTransportState,
    counter: u64,
    replay: ReplayWindow,
    paths: [Option<Path>; MAX_LINKS],
    next_data_seq: u64,
    reorder: Reorder,
    epoch: Instant,
    pub last_received: Instant,
}

impl Session {
    pub fn new(id: u32, keys: StatelessTransportState, now: Instant) -> Self {
        Self {
            id,
            keys,
            counter: 0,
            replay: ReplayWindow::default(),
            paths: Default::default(),
            next_data_seq: 0,
            reorder: Reorder::default(),
            epoch: now,
            last_received: now,
        }
    }

    pub fn add_link(&mut self, link: u8) {
        if let Some(slot) = self.paths.get_mut(link as usize) {
            slot.get_or_insert_with(Path::default);
        }
    }

    pub fn path(&self, link: u8) -> Option<&Path> {
        self.paths.get(link as usize)?.as_ref()
    }

    /// The cheapest working link that still has room.
    fn best_link(&self, now: Instant) -> Option<u8> {
        self.paths
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().map(|p| (i as u8, p)))
            .filter(|(_, p)| p.alive(now) && p.has_room())
            .min_by(|a, b| a.1.cost().total_cmp(&b.1.cost()))
            .map(|(i, _)| i)
    }

    /// False means: stop reading from the tunnel device for a moment.
    pub fn can_send(&self, now: Instant) -> bool {
        self.best_link(now).is_some()
    }

    /// Sends one IP packet. It is dropped if no link has room.
    pub fn send_packet(&mut self, packet: &[u8], now: Instant, out: &mut Output) {
        let Some(link) = self.best_link(now) else {
            return;
        };
        let packet = Outgoing {
            data_seq: self.next_data_seq,
            bytes: packet.to_vec(),
            retries: 0,
        };
        self.next_data_seq += 1;
        self.send_on(link, packet, now, out);
    }

    fn send_on(&mut self, link: u8, packet: Outgoing, now: Instant, out: &mut Output) {
        let Some(path) = self.paths[link as usize].as_mut() else {
            return;
        };
        let data_seq = packet.data_seq;
        let mut body = Vec::with_capacity(16 + packet.bytes.len());
        body.extend_from_slice(&[0; 8]);
        body.extend_from_slice(&data_seq.to_be_bytes());
        body.extend_from_slice(&packet.bytes);
        let path_seq = path.on_send(packet, now);
        body[..8].copy_from_slice(&path_seq.to_be_bytes());
        self.seal(PACKET, link, &body, out);
    }

    /// Sends lost packets again, so programs using the tunnel do not see the
    /// loss and slow down. A full window does not hold these back.
    fn resend(&mut self, lost: Vec<Outgoing>, from: u8, now: Instant, out: &mut Output) {
        for mut packet in lost {
            if packet.retries >= MAX_RETRIES {
                continue;
            }
            packet.retries += 1;
            let link = self.best_link(now).unwrap_or(from);
            self.send_on(link, packet, now, out);
        }
    }

    fn seal(&mut self, kind: u8, link: u8, body: &[u8], out: &mut Output) {
        let mut frame = Vec::with_capacity(2 + body.len());
        frame.extend_from_slice(&[kind, link]);
        frame.extend_from_slice(body);

        self.counter += 1;
        let mut datagram = vec![0u8; HEADER + frame.len() + 16];
        datagram[0] = DATA;
        datagram[1..5].copy_from_slice(&self.id.to_be_bytes());
        datagram[5..13].copy_from_slice(&self.counter.to_be_bytes());
        match self
            .keys
            .write_message(self.counter, &frame, &mut datagram[HEADER..])
        {
            Ok(len) => {
                datagram.truncate(HEADER + len);
                out.send.push((link, datagram));
            }
            Err(e) => eprintln!("encryption failed: {e}"),
        }
    }

    /// Handles a datagram from the network. Returns the link it belongs to if it
    /// is genuine and new, so the caller can remember where that link comes from.
    pub fn receive(&mut self, datagram: &[u8], now: Instant, out: &mut Output) -> Option<u8> {
        if datagram.len() < HEADER + 16 + 2 || datagram.len() > MAX_DATAGRAM || datagram[0] != DATA
        {
            return None;
        }
        if u32::from_be_bytes(datagram[1..5].try_into().ok()?) != self.id {
            return None;
        }
        let counter = u64::from_be_bytes(datagram[5..13].try_into().ok()?);
        let mut frame = vec![0u8; datagram.len() - HEADER];
        let len = self
            .keys
            .read_message(counter, &datagram[HEADER..], &mut frame)
            .ok()?;
        frame.truncate(len);
        if frame.len() < 2 || !self.replay.accept(counter) {
            return None;
        }

        let (kind, link) = (frame[0], frame[1]);
        self.add_link(link);
        let path = self.paths.get_mut(link as usize)?.as_mut()?;
        path.heard(now);
        self.last_received = now;

        let body = &frame[2..];
        match kind {
            PACKET if body.len() > 16 => {
                let path_seq = read_u64(body, 0)?;
                let data_seq = read_u64(body, 8)?;
                let packet = body[16..].to_vec();
                let ack_now = path.on_data(path_seq, packet.len());
                self.reorder.push(data_seq, packet, now, &mut out.deliver);
                if ack_now {
                    self.ack(link, out);
                }
            }
            ACK if body.len() == 16 => {
                let lost = path.on_ack(read_u64(body, 0)?, read_u64(body, 8)?, now);
                self.resend(lost, link, now, out);
            }
            PING if body.len() == 8 => {
                let stamp = body.to_vec();
                self.seal(PONG, link, &stamp, out);
            }
            PONG if body.len() == 8 => {
                let sent = self.epoch + Duration::from_micros(read_u64(body, 0)?);
                path.on_pong(now.saturating_duration_since(sent), now);
            }
            _ => {}
        }
        Some(link)
    }

    fn ack(&mut self, link: u8, out: &mut Output) {
        let Some(path) = self.paths[link as usize].as_mut() else {
            return;
        };
        if let Some((highest, seen)) = path.take_ack() {
            let mut body = [0u8; 16];
            body[..8].copy_from_slice(&highest.to_be_bytes());
            body[8..].copy_from_slice(&seen.to_be_bytes());
            self.seal(ACK, link, &body, out);
        }
    }

    /// Call every few milliseconds: sends pings and acks, applies timeouts.
    pub fn tick(&mut self, now: Instant, out: &mut Output) {
        for link in 0..MAX_LINKS as u8 {
            self.ack(link, out);
            let Some(path) = self.paths[link as usize].as_mut() else {
                continue;
            };
            path.expire(now);
            if path
                .last_ping
                .is_none_or(|t| now.saturating_duration_since(t) >= PING_INTERVAL)
            {
                path.last_ping = Some(now);
                let stamp = now.saturating_duration_since(self.epoch).as_micros() as u64;
                self.seal(PING, link, &stamp.to_be_bytes(), out);
            }
        }
        let hold = self.hold_time(now);
        self.reorder.expire(hold, now, &mut out.deliver);
    }

    /// How long to wait for a missing packet: long enough to notice the loss
    /// (one round trip on a slow link) and get the copy over a fast one.
    fn hold_time(&self, now: Instant) -> Duration {
        let rtts = self
            .paths
            .iter()
            .flatten()
            .filter(|p| p.alive(now))
            .filter_map(Path::srtt);
        let (min, max) = rtts.fold((None, Duration::ZERO), |(min, max), rtt| {
            (
                Some(min.map_or(rtt, |m: Duration| m.min(rtt))),
                max.max(rtt),
            )
        });
        (max + min.unwrap_or_default() / 2 + Duration::from_millis(30))
            .clamp(Duration::from_millis(50), Duration::from_millis(500))
    }
}

fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{Initiator, Responder};

    fn pair(now: Instant) -> (Session, Session) {
        let key = [7u8; 32];
        let mut init = Initiator::new(&key, 1).unwrap();
        let (reply, server) = Responder::read(&key, &init.datagram)
            .unwrap()
            .reply(9)
            .unwrap();
        let (id, client) = init.finish(&reply).unwrap();
        (Session::new(id, client, now), Session::new(9, server, now))
    }

    /// Passes datagrams back and forth until both sides are quiet.
    fn exchange(a: &mut Session, b: &mut Session, mut from_a: Output, now: Instant) -> Output {
        let mut at_b = Output::default();
        while !from_a.send.is_empty() {
            let mut from_b = Output::default();
            for (_, d) in from_a.send.drain(..) {
                b.receive(&d, now, &mut from_b);
            }
            at_b.deliver.append(&mut from_b.deliver);
            for (_, d) in from_b.send {
                a.receive(&d, now, &mut from_a);
            }
        }
        at_b
    }

    #[test]
    fn uses_both_links_and_keeps_order() {
        let now = Instant::now();
        let (mut client, mut server) = pair(now);
        client.add_link(0);
        client.add_link(1);
        assert!(!client.can_send(now), "no link has answered yet");

        let mut out = Output::default();
        client.tick(now, &mut out);
        exchange(&mut client, &mut server, out, now);
        assert!(client.can_send(now));

        let mut out = Output::default();
        let mut sent = 0u32;
        while client.can_send(now) {
            client.send_packet(
                &[sent.to_be_bytes().as_slice(), &[0; 1200]].concat(),
                now,
                &mut out,
            );
            sent += 1;
        }
        let links: std::collections::BTreeSet<u8> = out.send.iter().map(|(l, _)| *l).collect();
        assert_eq!(links.into_iter().collect::<Vec<_>>(), [0, 1]);

        // The second link arrives first, as with very unequal links.
        out.send.sort_by_key(|(link, _)| std::cmp::Reverse(*link));
        let got = exchange(&mut client, &mut server, out, now);
        let numbers: Vec<u32> = got
            .deliver
            .iter()
            .map(|p| u32::from_be_bytes(p[..4].try_into().unwrap()))
            .collect();
        assert_eq!(numbers, (0..sent).collect::<Vec<_>>());
    }

    #[test]
    fn resends_a_lost_packet_and_keeps_order() {
        let now = Instant::now();
        let (mut client, mut server) = pair(now);
        client.add_link(0);
        let mut out = Output::default();
        client.tick(now, &mut out);
        exchange(&mut client, &mut server, out, now);

        let mut out = Output::default();
        for number in 0..8u8 {
            client.send_packet(&[number; 100], now, &mut out);
        }
        out.send.remove(2);
        let got = exchange(&mut client, &mut server, out, now);
        let numbers: Vec<u8> = got.deliver.iter().map(|p| p[0]).collect();
        assert_eq!(numbers, (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn rejects_replayed_and_altered_datagrams() {
        let now = Instant::now();
        let (mut client, mut server) = pair(now);
        client.add_link(0);
        let mut out = Output::default();
        client.tick(now, &mut out);
        let datagram = out.send[0].1.clone();

        let mut bad = datagram.clone();
        *bad.last_mut().unwrap() ^= 1;
        let mut reply = Output::default();
        assert_eq!(server.receive(&bad, now, &mut reply), None);
        assert_eq!(server.receive(&datagram, now, &mut reply), Some(0));
        assert_eq!(server.receive(&datagram, now, &mut reply), None);
    }
}
