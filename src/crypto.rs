//! Handshake (Noise NNpsk0: shared key plus fresh Diffie-Hellman) and replay protection.

use anyhow::{anyhow, bail, ensure, Result};
use snow::{Builder, HandshakeState, StatelessTransportState};

const PARAMS: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";

pub const INIT: u8 = 1;
pub const RESP: u8 = 2;
pub const DATA: u8 = 3;

pub type Key = [u8; 32];

pub fn new_key() -> Result<String> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(key.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn parse_key(text: &str) -> Result<Key> {
    let text = text.trim();
    ensure!(
        text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()),
        "the key must be 64 hex characters (make one with `netbond genkey`)"
    );
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)?;
    }
    Ok(key)
}

/// Client side of the handshake.
pub struct Initiator {
    state: Option<HandshakeState>,
    pub datagram: Vec<u8>,
}

impl Initiator {
    /// `timestamp` must grow with every attempt; the server rejects older ones.
    pub fn new(key: &Key, timestamp: u64) -> Result<Self> {
        let mut state = Builder::new(PARAMS.parse()?)
            .psk(0, key)?
            .build_initiator()?;
        let mut buf = [0u8; 256];
        let len = state.write_message(&timestamp.to_be_bytes(), &mut buf)?;
        let mut datagram = vec![INIT];
        datagram.extend_from_slice(&buf[..len]);
        Ok(Self {
            state: Some(state),
            datagram,
        })
    }

    /// Returns the session id and keys if `datagram` answers this attempt.
    pub fn finish(&mut self, datagram: &[u8]) -> Result<(u32, StatelessTransportState)> {
        ensure!(datagram.first() == Some(&RESP), "not a handshake reply");
        let mut buf = [0u8; 256];
        // A failed read leaves the state untouched, so stray packets are harmless.
        let state = self
            .state
            .as_mut()
            .ok_or_else(|| anyhow!("handshake already used"))?;
        let len = state.read_message(&datagram[1..], &mut buf)?;
        ensure!(len == 4, "bad handshake reply");
        let id = u32::from_be_bytes(buf[..4].try_into()?);
        let state = self.state.take().expect("borrowed above");
        Ok((id, state.into_stateless_transport_mode()?))
    }
}

/// Server side: a verified handshake request waiting for an answer.
pub struct Responder {
    state: HandshakeState,
    pub timestamp: u64,
}

impl Responder {
    pub fn read(key: &Key, datagram: &[u8]) -> Result<Self> {
        if datagram.first() != Some(&INIT) || datagram.len() > 256 {
            bail!("not a handshake request");
        }
        let mut state = Builder::new(PARAMS.parse()?)
            .psk(0, key)?
            .build_responder()?;
        let mut buf = [0u8; 256];
        let len = state.read_message(&datagram[1..], &mut buf)?;
        ensure!(len == 8, "bad handshake request");
        let timestamp = u64::from_be_bytes(buf[..8].try_into()?);
        Ok(Self { state, timestamp })
    }

    pub fn reply(mut self, session_id: u32) -> Result<(Vec<u8>, StatelessTransportState)> {
        let mut buf = [0u8; 256];
        let len = self
            .state
            .write_message(&session_id.to_be_bytes(), &mut buf)?;
        let mut datagram = vec![RESP];
        datagram.extend_from_slice(&buf[..len]);
        Ok((datagram, self.state.into_stateless_transport_mode()?))
    }
}

const WINDOW_WORDS: usize = 1024;
const WINDOW: u64 = (WINDOW_WORDS * 64) as u64;

/// Sliding window over packet counters. Wide because links differ a lot in delay.
pub struct ReplayWindow {
    highest: u64,
    bits: Vec<u64>,
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self {
            highest: 0,
            bits: vec![0; WINDOW_WORDS],
        }
    }
}

impl ReplayWindow {
    /// Records `counter`. Returns false if it was seen before or is too old.
    /// Call only after the packet has been authenticated. Counters start at 1.
    pub fn accept(&mut self, counter: u64) -> bool {
        if counter == 0 || counter.saturating_add(WINDOW) <= self.highest {
            return false;
        }
        if counter > self.highest {
            let steps = (counter - self.highest).min(WINDOW);
            for i in 1..=steps {
                self.clear(self.highest + i);
            }
            self.highest = counter;
        }
        let (word, mask) = Self::slot(counter);
        if self.bits[word] & mask != 0 {
            return false;
        }
        self.bits[word] |= mask;
        true
    }

    fn slot(counter: u64) -> (usize, u64) {
        let bit = counter % WINDOW;
        ((bit / 64) as usize, 1 << (bit % 64))
    }

    fn clear(&mut self, counter: u64) {
        let (word, mask) = Self::slot(counter);
        self.bits[word] &= !mask;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_agrees_and_wrong_key_fails() {
        let key = parse_key(&new_key().unwrap()).unwrap();
        let mut client = Initiator::new(&key, 7).unwrap();
        assert!(Responder::read(&[9u8; 32], &client.datagram).is_err());
        let server = Responder::read(&key, &client.datagram).unwrap();
        assert_eq!(server.timestamp, 7);
        let (reply, server_keys) = server.reply(42).unwrap();
        assert!(client.finish(&[RESP, 1, 2, 3]).is_err());
        let (id, client_keys) = client.finish(&reply).unwrap();
        assert_eq!(id, 42);

        let mut sealed = [0u8; 64];
        let mut open = [0u8; 64];
        let n = client_keys.write_message(5, b"hello", &mut sealed).unwrap();
        let m = server_keys
            .read_message(5, &sealed[..n], &mut open)
            .unwrap();
        assert_eq!(&open[..m], b"hello");
    }

    #[test]
    fn replay_window() {
        let mut w = ReplayWindow::default();
        assert!(w.accept(1));
        assert!(!w.accept(1));
        assert!(w.accept(5));
        assert!(w.accept(3));
        assert!(!w.accept(3));
        assert!(w.accept(WINDOW * 3));
        assert!(!w.accept(5), "too old");
        assert!(w.accept(WINDOW * 3 - 1));
        assert!(!w.accept(0));
    }
}
