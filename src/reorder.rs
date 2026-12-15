//! Puts packets that arrived over different links back into their original order.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const CAPACITY: usize = 4096;

#[derive(Default)]
pub struct Reorder {
    next: u64,
    waiting: BTreeMap<u64, (Vec<u8>, Instant)>,
    /// Numbers we stopped waiting for. Anything else that old is a second copy.
    skipped: BTreeSet<u64>,
}

impl Reorder {
    /// Adds packet number `seq` (counted from 0) and appends what is ready to `out`.
    pub fn push(&mut self, seq: u64, packet: Vec<u8>, now: Instant, out: &mut Vec<Vec<u8>>) {
        if seq < self.next {
            // Came after we stopped waiting. Late is still better than lost,
            // but never hand over the same packet twice.
            if self.skipped.remove(&seq) {
                out.push(packet);
            }
            return;
        }
        self.waiting.insert(seq, (packet, now));
        self.drain(out);
        if self.waiting.len() > CAPACITY {
            self.skip_gap(out);
        }
    }

    /// Stops waiting for packets that have been missing longer than `hold`.
    pub fn expire(&mut self, hold: Duration, now: Instant, out: &mut Vec<Vec<u8>>) {
        while self
            .waiting
            .first_key_value()
            .is_some_and(|(_, (_, at))| now.saturating_duration_since(*at) >= hold)
        {
            self.skip_gap(out);
        }
    }

    fn skip_gap(&mut self, out: &mut Vec<Vec<u8>>) {
        if let Some((&seq, _)) = self.waiting.first_key_value() {
            let from = self.next.max(seq.saturating_sub(CAPACITY as u64));
            self.skipped.extend(from..seq);
            while self.skipped.len() > CAPACITY {
                self.skipped.pop_first();
            }
            self.next = seq;
            self.drain(out);
        }
    }

    fn drain(&mut self, out: &mut Vec<Vec<u8>>) {
        while let Some((packet, _)) = self.waiting.remove(&self.next) {
            out.push(packet);
            self.next += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_order_and_skips_lost_packets() {
        let mut r = Reorder::default();
        let now = Instant::now();
        let mut out = Vec::new();
        r.push(1, vec![1], now, &mut out);
        assert!(out.is_empty());
        r.push(0, vec![0], now, &mut out);
        assert_eq!(out, [vec![0], vec![1]]);

        out.clear();
        r.push(3, vec![3], now, &mut out);
        r.expire(
            Duration::from_millis(50),
            now + Duration::from_millis(10),
            &mut out,
        );
        assert!(out.is_empty());
        r.expire(
            Duration::from_millis(50),
            now + Duration::from_millis(60),
            &mut out,
        );
        assert_eq!(out, [vec![3]]);

        out.clear();
        r.push(2, vec![2], now, &mut out);
        assert_eq!(out, [vec![2]], "late packets are still delivered");

        out.clear();
        r.push(2, vec![2], now, &mut out);
        r.push(0, vec![0], now, &mut out);
        assert!(out.is_empty(), "second copies are dropped");
    }
}
