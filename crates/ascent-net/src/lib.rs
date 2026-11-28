//! Ascent netplay protocol (no_std + alloc). See docs/MULTIPLAYER.md.
//!
//! Every packet is one UDP datagram, little-endian, under [`MAX_PACKET`] bytes:
//! ```text
//! u16 magic, u8 kind, u16 seq, u16 ack, u32 ack_bits
//! u8 state_len, state bytes          (unreliable: the newest one wins)
//! u8 n_events, n x (u16 id, u8 len, bytes)   (reliable, delivered in id order)
//! ```
//! `ack` is the newest sequence number received from the peer and bit i of `ack_bits`
//! says whether `ack - 1 - i` arrived too, so every packet acknowledges the last 33.
//! Reliable events ride along in every packet until a packet carrying them is
//! acknowledged; the receiver delivers each exactly once, in order.
//!
//! [`Link`] is one peer's view of a connection. The platform sends what `build` returns
//! and hands every datagram from the peer to `receive`; the clock is milliseconds from
//! any start. [`session`] is the `/nettest` driver built on it; [`netplay`] is a game's
//! side of a match through its Ascent Proxy; [`proxyctl`] is how the game drives that
//! proxy (list, host, join).

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod netplay;
pub mod proxyctl;
pub mod session;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

pub const MAGIC: u16 = 0xA5CE;
/// Stays below any LAN's MTU, so the IP layer never fragments a packet.
pub const MAX_PACKET: usize = 512;
pub const HEADER: usize = 2 + 1 + 2 + 2 + 4;
/// The game's port (docs/MULTIPLAYER.md).
pub const PORT: u16 = 31595;

/// Packet kinds.
pub mod kind {
    /// "I'm here" (state slot: the sender's name). Sent until the peer answers.
    pub const HELLO: u8 = 1;
    /// State and events.
    pub const DATA: u8 = 2;
    /// Leaving.
    pub const BYE: u8 = 3;
    /// Game traffic uses the kinds below this one; the proxy's own start here
    /// (docs/MULTIPLAYER.md). The proxy forwards everything below it verbatim.
    pub const PROXY_FIRST: u8 = 0x40;
    /// To the proxy (broadcast or its address): "who serves this LAN?"
    pub const DISCOVER: u8 = 0x40;
    /// From the proxy: status, our player slot, player count, session name
    /// ([`crate::netplay::ProxyHere`]).
    pub const PROXY_HERE: u8 = 0x41;
    /// The game's control of the proxy ([`crate::proxyctl`]).
    pub const LIST_REQ: u8 = 0x42;
    pub const LIST_REPLY: u8 = 0x43;
    pub const HOST_REQ: u8 = 0x44;
    pub const JOIN_REQ: u8 = 0x45;
    pub const CANCEL: u8 = 0x46;
    pub const CTL_RESULT: u8 = 0x47;
    pub const CONSOLE_SAY: u8 = 0x48;
    pub const CHAT_ECHO: u8 = 0x49;
    /// Game -> proxy: `u8 to_slot` (0xFF: every peer), then one game datagram
    /// ([`crate::netplay::game_to`]). Not framed in the state slot: the datagram may be
    /// a whole 512-byte packet.
    pub const GAME_TO: u8 = 0x4A;
    /// Proxy -> game: `u8 from_slot, u8 epoch`, then one game datagram
    /// ([`crate::netplay::game_from`]). A new epoch for a slot is a new pilot in it.
    pub const GAME_FROM: u8 = 0x4B;
    /// Proxy -> game: the peers whose path is up, as (slot, epoch)
    /// ([`crate::proxyctl::Ctl::Roster`]).
    pub const ROSTER: u8 = 0x4C;
    /// Slot meaning "every peer" in `GAME_TO`.
    pub const ALL_SLOTS: u8 = 0xFF;
}

/// Whether sequence number `a` is newer than `b`, across the 16-bit wrap.
pub fn newer(a: u16, b: u16) -> bool {
    (a.wrapping_sub(b) as i16) > 0
}

const RING: usize = 64;

#[derive(Clone, Default)]
struct Sent {
    seq: u16,
    time: u32,
    events: Vec<u16>,
    used: bool,
    acked: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub sent: u32,
    pub received: u32,
    /// Our packets the peer confirmed.
    pub acked: u32,
    /// Our packets that fell out of the ack window unconfirmed.
    pub lost: u32,
    pub duplicates: u32,
    /// Arrived after a newer packet.
    pub late: u32,
    pub rtt_last: u32,
    pub rtt_min: u32,
    pub rtt_max: u32,
    pub rtt_sum: u64,
    pub rtt_n: u32,
    pub events_queued: u32,
    pub events_delivered: u32,
    /// Event copies sent beyond the first (each resend).
    pub event_resends: u32,
    pub bad_packets: u32,
}

impl Stats {
    pub fn rtt_avg(&self) -> u32 {
        if self.rtt_n == 0 {
            0
        } else {
            (self.rtt_sum / u64::from(self.rtt_n)) as u32
        }
    }
}

/// What one received packet brought.
#[derive(Debug, Default)]
pub struct Received {
    pub kind: u8,
    /// The state, only when this is the newest packet seen (older states are stale).
    pub state: Option<Vec<u8>>,
    /// Reliable events now deliverable, in order.
    pub events: Vec<Vec<u8>>,
}

pub struct Link {
    next_seq: u16,
    remote: Option<u16>,
    recv_bits: u32,
    sent: Vec<Sent>,
    /// Unacknowledged reliable events: (id, bytes, times sent).
    pending: VecDeque<(u16, Vec<u8>, u32)>,
    next_event: u16,
    want_event: u16,
    early: BTreeMap<u16, Vec<u8>>,
    pub stats: Stats,
}

impl Default for Link {
    fn default() -> Self {
        Self::new()
    }
}

impl Link {
    pub fn new() -> Link {
        Link {
            next_seq: 1,
            remote: None,
            recv_bits: 0,
            sent: alloc::vec![Sent::default(); RING],
            pending: VecDeque::new(),
            next_event: 0,
            want_event: 0,
            early: BTreeMap::new(),
            stats: Stats::default(),
        }
    }

    /// Whether anything has arrived from the peer yet.
    pub fn heard(&self) -> bool {
        self.remote.is_some()
    }

    /// Queues a reliable event (at most 255 bytes).
    pub fn queue(&mut self, event: &[u8]) {
        let id = self.next_event;
        self.next_event = self.next_event.wrapping_add(1);
        self.pending.push_back((id, event[..event.len().min(255)].to_vec(), 0));
        self.stats.events_queued += 1;
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// The next packet to send: `state` (at most 255 bytes) and as many pending events as
    /// fit, oldest first.
    pub fn build(&mut self, now: u32, kind: u8, state: &[u8]) -> Vec<u8> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let mut p = Vec::with_capacity(MAX_PACKET);
        p.extend_from_slice(&MAGIC.to_le_bytes());
        p.push(kind);
        p.extend_from_slice(&seq.to_le_bytes());
        p.extend_from_slice(&self.remote.unwrap_or(0).to_le_bytes());
        p.extend_from_slice(&self.recv_bits.to_le_bytes());
        let state = &state[..state.len().min(255)];
        p.push(state.len() as u8);
        p.extend_from_slice(state);
        let count_at = p.len();
        p.push(0);
        let mut carried = Vec::new();
        for (id, data, times) in self.pending.iter_mut() {
            if p.len() + 3 + data.len() > MAX_PACKET || carried.len() == 255 {
                break;
            }
            p.extend_from_slice(&id.to_le_bytes());
            p.push(data.len() as u8);
            p.extend_from_slice(data);
            carried.push(*id);
            if *times > 0 {
                self.stats.event_resends += 1;
            }
            *times += 1;
        }
        p[count_at] = carried.len() as u8;

        // The slot this packet takes: whatever was there before fell out of the window.
        let slot = &mut self.sent[usize::from(seq) % RING];
        if slot.used && !slot.acked {
            self.stats.lost += 1;
        }
        *slot = Sent { seq, time: now, events: carried, used: true, acked: false };
        self.stats.sent += 1;
        p
    }

    /// Takes in one datagram from the peer. `None` for anything that isn't a valid
    /// packet of ours.
    pub fn receive(&mut self, now: u32, p: &[u8]) -> Option<Received> {
        let r = self.parse(now, p);
        if r.is_none() {
            self.stats.bad_packets += 1;
        }
        r
    }

    fn parse(&mut self, now: u32, p: &[u8]) -> Option<Received> {
        if p.len() < HEADER + 2 || u16::from_le_bytes([p[0], p[1]]) != MAGIC {
            return None;
        }
        let kind = p[2];
        let seq = u16::from_le_bytes([p[3], p[4]]);
        let ack = u16::from_le_bytes([p[5], p[6]]);
        let bits = u32::from_le_bytes([p[7], p[8], p[9], p[10]]);
        let mut at = HEADER;
        let slen = usize::from(*p.get(at)?);
        at += 1;
        let state = p.get(at..at + slen)?;
        at += slen;
        let n = *p.get(at)?;
        at += 1;
        let mut events = Vec::new();
        for _ in 0..n {
            let id = u16::from_le_bytes([*p.get(at)?, *p.get(at + 1)?]);
            let len = usize::from(*p.get(at + 2)?);
            let data = p.get(at + 3..at + 3 + len)?;
            at += 3 + len;
            events.push((id, data));
        }

        self.stats.received += 1;
        let fresh = match self.remote {
            None => {
                self.remote = Some(seq);
                self.recv_bits = 0;
                true
            }
            Some(r) if newer(seq, r) => {
                let d = u32::from(seq.wrapping_sub(r));
                self.recv_bits = if d > 32 { 0 } else { ((u64::from(self.recv_bits) << d) as u32) | (1u32 << (d - 1)) };
                self.remote = Some(seq);
                true
            }
            Some(r) => {
                let d = u32::from(r.wrapping_sub(seq));
                if d == 0 || (d <= 32 && self.recv_bits & (1 << (d - 1)) != 0) {
                    self.stats.duplicates += 1;
                    return Some(Received { kind, state: None, events: Vec::new() });
                }
                if d <= 32 {
                    self.recv_bits |= 1 << (d - 1);
                }
                self.stats.late += 1;
                false
            }
        };

        // Our packets the peer confirms.
        self.ack_one(now, ack);
        for i in 0..32u16 {
            if bits & (1 << i) != 0 {
                self.ack_one(now, ack.wrapping_sub(i + 1));
            }
        }

        // Reliable events, in id order.
        for (id, data) in events {
            if newer(self.want_event, id) || self.early.contains_key(&id) {
                continue;
            }
            self.early.insert(id, data.to_vec());
        }
        let mut out = Vec::new();
        while let Some(d) = self.early.remove(&self.want_event) {
            out.push(d);
            self.want_event = self.want_event.wrapping_add(1);
        }
        self.stats.events_delivered += out.len() as u32;
        Some(Received { kind, state: fresh.then(|| state.to_vec()), events: out })
    }

    fn ack_one(&mut self, now: u32, seq: u16) {
        let slot = &mut self.sent[usize::from(seq) % RING];
        if !slot.used || slot.acked || slot.seq != seq {
            return;
        }
        slot.acked = true;
        self.stats.acked += 1;
        let rtt = now.wrapping_sub(slot.time);
        let s = &mut self.stats;
        s.rtt_last = rtt;
        s.rtt_min = if s.rtt_n == 0 { rtt } else { s.rtt_min.min(rtt) };
        s.rtt_max = s.rtt_max.max(rtt);
        s.rtt_sum += u64::from(rtt);
        s.rtt_n += 1;
        let done = core::mem::take(&mut slot.events);
        self.pending.retain(|(id, _, _)| !done.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny deterministic generator for the lossy channel.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
    }

    /// Two links over a channel that drops, delays and reorders packets: every event
    /// still arrives exactly once and in order, and acks give RTTs.
    #[test]
    fn lossy_channel_delivers_events_in_order() {
        let (mut a, mut b) = (Link::new(), Link::new());
        let mut rng = Rng(42);
        // (arrival time, to_b, bytes)
        let mut wire: Vec<(u32, bool, Vec<u8>)> = Vec::new();
        let mut got_a = Vec::new();
        let mut got_b = Vec::new();
        for t in 0..4000u32 {
            if t % 10 == 0 && t < 3000 {
                a.queue(&(t / 10).to_le_bytes());
                b.queue(&(t / 10 + 10_000).to_le_bytes());
            }
            if t % 5 == 0 {
                for (to_b, l) in [(true, &mut a), (false, &mut b)] {
                    let p = l.build(t, kind::DATA, &t.to_le_bytes());
                    if rng.next() % 100 >= 25 {
                        wire.push((t + 20 + rng.next() % 40, to_b, p));
                    }
                }
            }
            let (now, later): (Vec<_>, Vec<_>) = wire.drain(..).partition(|w| w.0 <= t);
            wire = later;
            for (_, to_b, p) in now {
                let (l, got) = if to_b { (&mut b, &mut got_b) } else { (&mut a, &mut got_a) };
                let r = l.receive(t, &p).expect("valid");
                got.extend(r.events.into_iter().map(|e| u32::from_le_bytes([e[0], e[1], e[2], e[3]])));
            }
        }
        assert_eq!(got_b, (0..300).collect::<Vec<_>>());
        assert_eq!(got_a, (10_000..10_300).collect::<Vec<_>>());
        assert_eq!(a.pending(), 0);
        assert!(a.stats.rtt_n > 100 && a.stats.rtt_min >= 40 && a.stats.rtt_max <= 140, "{:?}", a.stats);
        assert!(a.stats.event_resends > 0, "loss must cause resends");
    }

    #[test]
    fn rejects_garbage_and_duplicates() {
        let (mut a, mut b) = (Link::new(), Link::new());
        assert!(b.receive(0, b"hello").is_none());
        let p = a.build(0, kind::HELLO, b"phobos");
        let r = b.receive(1, &p).unwrap();
        assert_eq!((r.kind, r.state.as_deref()), (kind::HELLO, Some(&b"phobos"[..])));
        let r = b.receive(2, &p).unwrap();
        assert!(r.state.is_none());
        assert_eq!(b.stats.duplicates, 1);
        assert!(b.receive(3, &p[..p.len() - 1]).is_none());
    }

    #[test]
    fn sequence_wraps() {
        assert!(newer(1, 65535));
        assert!(!newer(65535, 1));
        let (mut a, mut b) = (Link::new(), Link::new());
        a.next_seq = 65530;
        for t in 0..20 {
            let p = a.build(t, kind::DATA, &[]);
            assert!(b.receive(t, &p).unwrap().state.is_some(), "packet {t} counted as stale");
        }
    }
}
