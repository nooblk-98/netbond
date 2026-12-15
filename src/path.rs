//! State of one link in one direction pair: how much may be in flight on it,
//! how long it takes, and what we have received over it.
//!
//! The window grows while the round trip stays near its minimum and shrinks
//! when a queue builds up, so each link gets traffic in proportion to its speed.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const MSS: f64 = 1400.0;
const MIN_WINDOW: f64 = 8.0 * MSS;
const MAX_WINDOW: f64 = 16.0 * 1024.0 * 1024.0;
const INITIAL_WINDOW: f64 = 16.0 * MSS;
const MIN_RTT_LIFETIME: Duration = Duration::from_secs(30);
const ALIVE_TIMEOUT: Duration = Duration::from_secs(2);
const UNKNOWN_RTT: Duration = Duration::from_millis(100);

struct Sent {
    seq: u64,
    at: Instant,
    packet: Outgoing,
}

/// An IP packet on its way, kept until the other side confirms it.
pub struct Outgoing {
    /// Position in the whole tunnel, the same when sent again.
    pub data_seq: u64,
    pub bytes: Vec<u8>,
    /// How often it has been sent again.
    pub retries: u8,
}

pub struct Path {
    next_seq: u64,
    flight: VecDeque<Sent>,
    inflight: usize,
    window: f64,
    srtt: Option<Duration>,
    min_rtt: Option<(Duration, Instant)>,
    starting: bool,
    last_cut: Option<Instant>,
    loss: f64,
    last_heard: Option<Instant>,
    pub last_ping: Option<Instant>,

    rx_highest: u64,
    /// Bit `i` set: packet `rx_highest - i` has arrived.
    rx_seen: u64,
    rx_unacked: u32,

    pub sent_bytes: u64,
    pub received_bytes: u64,
}

impl Default for Path {
    fn default() -> Self {
        Self {
            next_seq: 0,
            flight: VecDeque::new(),
            inflight: 0,
            window: INITIAL_WINDOW,
            srtt: None,
            min_rtt: None,
            starting: true,
            last_cut: None,
            loss: 0.0,
            last_heard: None,
            last_ping: None,
            rx_highest: 0,
            rx_seen: 0,
            rx_unacked: 0,
            sent_bytes: 0,
            received_bytes: 0,
        }
    }
}

impl Path {
    pub fn heard(&mut self, now: Instant) {
        self.last_heard = Some(now);
    }

    pub fn alive(&self, now: Instant) -> bool {
        self.last_heard
            .is_some_and(|t| now.saturating_duration_since(t) < ALIVE_TIMEOUT)
    }

    pub fn has_room(&self) -> bool {
        (self.inflight as f64) < self.window
    }

    pub fn srtt(&self) -> Option<Duration> {
        self.srtt
    }

    /// Lower is better: roughly when a packet sent now would arrive.
    pub fn cost(&self) -> f64 {
        let rtt = self.srtt.unwrap_or(UNKNOWN_RTT).as_secs_f64();
        rtt * (0.5 + self.inflight as f64 / self.window)
    }

    /// Registers an outgoing data packet and returns its number on this link.
    pub fn on_send(&mut self, packet: Outgoing, now: Instant) -> u64 {
        self.next_seq += 1;
        let bytes = packet.bytes.len();
        self.flight.push_back(Sent {
            seq: self.next_seq,
            at: now,
            packet,
        });
        self.inflight += bytes;
        self.sent_bytes += bytes as u64;
        self.next_seq
    }

    /// Registers an incoming data packet. Returns true when an ack is due now.
    pub fn on_data(&mut self, seq: u64, bytes: usize) -> bool {
        if seq > self.rx_highest {
            let shift = seq - self.rx_highest;
            self.rx_seen = if shift < 64 { self.rx_seen << shift } else { 0 };
            self.rx_highest = seq;
        }
        if self.rx_highest - seq < 64 {
            self.rx_seen |= 1 << (self.rx_highest - seq);
        }
        self.rx_unacked += 1;
        self.received_bytes += bytes as u64;
        self.rx_unacked >= 4
    }

    /// `(highest number seen, which of the last 64 arrived)` if something is unacknowledged.
    pub fn take_ack(&mut self) -> Option<(u64, u64)> {
        if self.rx_unacked == 0 {
            return None;
        }
        self.rx_unacked = 0;
        Some((self.rx_highest, self.rx_seen))
    }

    /// Handles an ack and returns the packets that did not arrive.
    pub fn on_ack(&mut self, highest: u64, seen: u64, now: Instant) -> Vec<Outgoing> {
        let limited = self.inflight as f64 >= self.window / 2.0;
        let (mut packets, mut bytes, mut sent_at) = (0u64, 0usize, None);
        let mut missing = Vec::new();
        while self.flight.front().is_some_and(|s| s.seq <= highest) {
            let sent = self.flight.pop_front().expect("checked above");
            packets += 1;
            bytes += sent.packet.bytes.len();
            let age = highest - sent.seq;
            if age < 64 && seen & (1 << age) == 0 {
                missing.push(sent.packet);
            } else {
                sent_at = Some(sent.at);
            }
        }
        if packets == 0 {
            return missing;
        }
        self.inflight -= bytes;

        let lost = missing.len() as u64;
        self.loss = 0.9 * self.loss + 0.1 * (lost as f64 / packets as f64);

        let Some(sent_at) = sent_at else {
            return missing;
        };
        let rtt = now.saturating_duration_since(sent_at);
        let min = self.add_rtt(rtt, now);
        let queued = rtt.saturating_sub(min);
        let target = Duration::from_millis(40) + min / 4;

        let congested = queued > target || (lost > 0 && queued > target / 2);
        if congested || self.loss > 0.1 {
            // One cut per round trip, otherwise a single queue is punished many times.
            let wait = self.srtt.unwrap_or(UNKNOWN_RTT);
            if self
                .last_cut
                .is_none_or(|t| now.saturating_duration_since(t) > wait)
            {
                self.window *= 0.85;
                self.starting = false;
                self.last_cut = Some(now);
            }
        } else if limited {
            let bytes = bytes as f64;
            self.window += if self.starting {
                bytes
            } else {
                0.05 * bytes + MSS * bytes / self.window
            };
        }
        self.window = self.window.clamp(MIN_WINDOW, MAX_WINDOW);
        missing
    }

    /// Round trip measured by a ping while the link carries no data.
    pub fn on_pong(&mut self, rtt: Duration, now: Instant) {
        if self.flight.is_empty() {
            self.add_rtt(rtt, now);
        }
    }

    fn add_rtt(&mut self, rtt: Duration, now: Instant) -> Duration {
        self.srtt = Some(match self.srtt {
            Some(s) => (s * 7 + rtt) / 8,
            None => rtt,
        });
        let min = match self.min_rtt {
            Some((min, at))
                if rtt > min && now.saturating_duration_since(at) < MIN_RTT_LIFETIME =>
            {
                return min
            }
            _ => rtt,
        };
        self.min_rtt = Some((min, now));
        min
    }

    /// Gives up on packets that were never acknowledged.
    pub fn expire(&mut self, now: Instant) {
        let limit = (self.srtt.unwrap_or(UNKNOWN_RTT) * 4).max(Duration::from_secs(1));
        let mut expired = false;
        while self
            .flight
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) > limit)
        {
            let sent = self.flight.pop_front().expect("checked above");
            self.inflight -= sent.packet.bytes.len();
            expired = true;
        }
        if expired {
            self.window = (self.window / 2.0).max(MIN_WINDOW);
            self.starting = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(data_seq: u64) -> Outgoing {
        Outgoing {
            data_seq,
            bytes: vec![0; 1400],
            retries: 0,
        }
    }

    fn run(rtt_ms: u64, rounds: u32) -> Path {
        let mut p = Path::default();
        let mut now = Instant::now();
        for _ in 0..rounds {
            let mut last = 0;
            while p.has_room() {
                last = p.on_send(packet(0), now);
            }
            now += Duration::from_millis(rtt_ms);
            p.on_ack(last, u64::MAX, now);
        }
        p
    }

    #[test]
    fn window_grows_while_delay_is_flat() {
        assert!(run(20, 5).window > INITIAL_WINDOW * 4.0);
    }

    #[test]
    fn window_shrinks_when_a_queue_builds() {
        let mut p = run(20, 5);
        let before = p.window;
        let now = Instant::now() + Duration::from_secs(1);
        let seq = p.on_send(packet(0), now);
        p.on_ack(seq, u64::MAX, now + Duration::from_millis(400));
        assert!(p.window < before);
    }

    #[test]
    fn ack_names_the_packets_that_were_lost() {
        let (mut sender, mut receiver) = (Path::default(), Path::default());
        let now = Instant::now();
        for data_seq in 0..4 {
            let seq = sender.on_send(packet(data_seq), now);
            if data_seq != 1 {
                receiver.on_data(seq, 1400);
            }
        }
        let (highest, seen) = receiver.take_ack().unwrap();
        let lost: Vec<u64> = sender
            .on_ack(highest, seen, now)
            .iter()
            .map(|p| p.data_seq)
            .collect();
        assert_eq!(lost, [1]);
        assert_eq!(sender.inflight, 0);
    }

    #[test]
    fn unanswered_packets_are_dropped_from_flight() {
        let mut p = Path::default();
        let now = Instant::now();
        while p.has_room() {
            p.on_send(packet(0), now);
        }
        p.expire(now + Duration::from_secs(2));
        assert!(p.has_room());
        assert_eq!(p.inflight, 0);
    }
}
