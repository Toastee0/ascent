//! A game's side of a match through its Ascent Proxy (docs/MULTIPLAYER.md).
//!
//! The game talks only to the proxy on its own LAN, on [`PORT`](crate::PORT). It finds it
//! with a [`DISCOVER`](kind::DISCOVER) packet (broadcast, or sent to a known address) and
//! the proxy answers [`PROXY_HERE`](kind::PROXY_HERE) with the session's status, this
//! machine's player slot and the session name. Once the status is
//! [`status::CONNECTED`], everything else the game sends (kinds below
//! [`PROXY_FIRST`](kind::PROXY_FIRST)) goes to the proxy, which forwards it verbatim to the
//! other game: [`Netplay`] runs one [`Link`] end to end with that game.
//!
//! On the link: a `DATA` packet at 20 Hz carries the newest encoded ship state in the
//! unreliable slot; reliable events start with a channel byte, [`chan::GAME`] for the
//! engine's encoded events and [`chan::CONTROL`] for our own (the pilot's name, sent
//! once at the start, so either side learns the other's whichever packets get lost).
//! `BYE` says the game is leaving.
//!
//! Like [`Link`], no socket and no clock: the platform sends what [`Netplay::tick`]
//! returns, hands every datagram from the proxy to [`Netplay::on_packet`] (after
//! [`proxy_kind`] says it is game traffic) and writes out [`Netplay::take_log`].

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::{kind, Link, HEADER, MAGIC};

/// The proxy's session status ([`ProxyHere::status`]).
pub mod status {
    pub const NO_SESSION: u8 = 0;
    /// Hosting, or joined, and waiting for another player.
    pub const WAITING: u8 = 1;
    pub const CONNECTED: u8 = 2;
}

/// The first byte of every reliable event.
pub mod chan {
    /// Ours: [`CTL_NAME`] + the pilot's name (UTF-8).
    pub const CONTROL: u8 = 0;
    /// The engine's encoded event.
    pub const GAME: u8 = 1;
    pub const CTL_NAME: u8 = 1;
}

/// The state rate: one packet every 50 ms.
pub const SEND_MS: u32 = 50;
/// A reliable event queued this long after the last packet goes out at once rather than
/// waiting for the next 50 ms slot (shots should not wait).
pub const EVENT_EARLY_MS: u32 = 15;
/// Nothing from the other game for this long: it is gone.
pub const PEER_TIMEOUT_MS: u32 = 10_000;
/// How often the link's numbers go to the log.
pub const REPORT_MS: u32 = 5_000;

/// A packet of the proxy's own (kinds from 0x40): header with zero seq/ack, `payload` in
/// the state slot, no events.
fn proxy_packet(k: u8, payload: &[u8]) -> Vec<u8> {
    let payload = &payload[..payload.len().min(255)];
    let mut p = Vec::with_capacity(HEADER + 2 + payload.len());
    p.extend_from_slice(&MAGIC.to_le_bytes());
    p.push(k);
    p.extend_from_slice(&[0; 8]);
    p.push(payload.len() as u8);
    p.extend_from_slice(payload);
    p.push(0);
    p
}

/// "Who serves this LAN?", to 255.255.255.255:31595 or the proxy's address.
pub fn discover_packet() -> Vec<u8> {
    proxy_packet(kind::DISCOVER, &[])
}

/// `DISCOVER` payload flags (an optional `u8`; an empty payload is 0).
pub mod discover {
    /// This game speaks `GAME_TO` / `GAME_FROM` (N players): the proxy wraps what it
    /// passes to the game in `GAME_FROM` and sends it `ROSTER`. Without it the proxy
    /// passes game datagrams verbatim (the two-player games of before).
    pub const SLOTTED: u8 = 1;
}

/// `DISCOVER` with flags ([`discover`]).
pub fn discover_packet_flags(flags: u8) -> Vec<u8> {
    if flags == 0 {
        discover_packet()
    } else {
        proxy_packet(kind::DISCOVER, &[flags])
    }
}

/// The flags of a `DISCOVER` (0 for an empty payload or anything else).
pub fn discover_flags(p: &[u8]) -> u8 {
    if proxy_kind(p) != Some(kind::DISCOVER) {
        return 0;
    }
    match p.get(HEADER) {
        Some(&n) if n >= 1 => p.get(HEADER + 1).copied().unwrap_or(0),
        _ => 0,
    }
}

/// `GAME_TO`: game datagram `p` for the peer in slot `to` ([`kind::ALL_SLOTS`]: every
/// peer). Layout: `u16 magic, u8 0x4A, u8 to_slot`, then `p` whole.
pub fn game_to(to: u8, p: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + p.len());
    v.extend_from_slice(&MAGIC.to_le_bytes());
    v.push(kind::GAME_TO);
    v.push(to);
    v.extend_from_slice(p);
    v
}

/// Reads a `GAME_TO`: (to_slot, the game datagram). The datagram must be game traffic
/// (our magic, a kind below 0x40).
pub fn parse_game_to(p: &[u8]) -> Option<(u8, &[u8])> {
    if p.len() < 4 || u16::from_le_bytes([p[0], p[1]]) != MAGIC || p[2] != kind::GAME_TO {
        return None;
    }
    let d = &p[4..];
    is_game_datagram(d).then_some((p[3], d))
}

/// `GAME_FROM`: game datagram `p` from the peer in slot `from`, whose pilot is `epoch`
/// (a new epoch for a slot: a new pilot took it, start a fresh link). Layout:
/// `u16 magic, u8 0x4B, u8 from_slot, u8 epoch`, then `p` whole.
pub fn game_from(from: u8, epoch: u8, p: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + p.len());
    v.extend_from_slice(&MAGIC.to_le_bytes());
    v.push(kind::GAME_FROM);
    v.push(from);
    v.push(epoch);
    v.extend_from_slice(p);
    v
}

/// Reads a `GAME_FROM`: (from_slot, epoch, the game datagram).
pub fn parse_game_from(p: &[u8]) -> Option<(u8, u8, &[u8])> {
    if p.len() < 5 || u16::from_le_bytes([p[0], p[1]]) != MAGIC || p[2] != kind::GAME_FROM {
        return None;
    }
    let d = &p[5..];
    is_game_datagram(d).then_some((p[3], p[4], d))
}

/// Game traffic: our magic and a kind below [`kind::PROXY_FIRST`].
pub fn is_game_datagram(p: &[u8]) -> bool {
    p.len() >= 3 && u16::from_le_bytes([p[0], p[1]]) == MAGIC && p[2] < kind::PROXY_FIRST
}

/// The packet kind, if `p` is one of ours.
pub fn proxy_kind(p: &[u8]) -> Option<u8> {
    (p.len() >= HEADER && u16::from_le_bytes([p[0], p[1]]) == MAGIC).then(|| p[2])
}

/// The proxy's answer to [`discover_packet`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyHere {
    /// [`status`]
    pub status: u8,
    /// This machine's player: 0 the host, 1.. the joiners in the order the lobby took
    /// them, 255 not known yet.
    pub slot: u8,
    pub players: u8,
    pub session: String,
}

impl ProxyHere {
    pub fn packet(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(3 + self.session.len());
        b.extend_from_slice(&[self.status, self.slot, self.players]);
        b.extend_from_slice(self.session.as_bytes());
        proxy_packet(kind::PROXY_HERE, &b)
    }

    /// Reads a `PROXY_HERE`. The payload is normally the state slot (`u8 len`, bytes,
    /// `u8 0` events); bytes straight after the header are accepted too.
    pub fn parse(p: &[u8]) -> Option<ProxyHere> {
        if proxy_kind(p)? != kind::PROXY_HERE {
            return None;
        }
        let rest = &p[HEADER..];
        let framed = rest.first().map(|&n| usize::from(n)).filter(|&n| rest.len() == n + 2 || rest.len() == n + 1);
        let b = match framed {
            Some(n) if n >= 3 => &rest[1..1 + n],
            _ => rest,
        };
        if b.len() < 3 {
            return None;
        }
        Some(ProxyHere { status: b[0], slot: b[1], players: b[2], session: String::from_utf8_lossy(&b[3..]).into_owned() })
    }
}

/// What one packet from the other game brought.
#[derive(Debug, Default)]
pub struct Incoming {
    /// Its newest ship state (older ones are dropped).
    pub state: Option<Vec<u8>>,
    /// Its engine events, in order, channel byte removed.
    pub events: Vec<Vec<u8>>,
}

pub struct Netplay {
    pub link: Link,
    name: String,
    pub peer_name: Option<String>,
    start: u32,
    last_send: Option<u32>,
    /// When the next state is due. Kept on a 50 ms grid rather than 50 ms after the
    /// last send, so a game ticking once a frame still averages 20 Hz (at 24 fps:
    /// every one or two frames, not every second frame).
    next_due: u32,
    last_heard: Option<u32>,
    last_report: u32,
    peer_bye: bool,
    lost_logged: bool,
    pub states_in: u32,
    pub events_in: u32,
    pub events_out: u32,
    /// Engine events waiting for an early send.
    urgent: bool,
    log: Vec<String>,
}

impl Netplay {
    pub fn new(name: &str, now: u32) -> Netplay {
        let mut n = Netplay {
            link: Link::new(),
            name: name.into(),
            peer_name: None,
            start: now,
            last_send: None,
            next_due: now,
            last_heard: None,
            last_report: now,
            peer_bye: false,
            lost_logged: false,
            states_in: 0,
            events_in: 0,
            events_out: 0,
            urgent: false,
            log: Vec::new(),
        };
        let mut e = alloc::vec![chan::CONTROL, chan::CTL_NAME];
        e.extend_from_slice(name.as_bytes());
        n.link.queue(&e);
        n
    }

    fn secs(&self, now: u32) -> f32 {
        now.wrapping_sub(self.start) as f32 / 1000.0
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Queues an engine event (at most 254 bytes), delivered reliably and in order.
    pub fn send_event(&mut self, ev: &[u8]) {
        let mut e = Vec::with_capacity(ev.len() + 1);
        e.push(chan::GAME);
        e.extend_from_slice(&ev[..ev.len().min(254)]);
        self.link.queue(&e);
        self.events_out += 1;
        self.urgent = true;
    }

    /// The packet to send now, if one is due: every [`SEND_MS`], or sooner for a new
    /// event. `state` is the encoded local ship (empty when there is none).
    pub fn tick(&mut self, now: u32, state: &[u8]) -> Option<Vec<u8>> {
        if now.wrapping_sub(self.last_report) >= REPORT_MS {
            self.last_report = now;
            self.report(now);
        }
        if let Some(h) = self.last_heard.filter(|_| !self.lost_logged && !self.peer_bye) {
            if now.wrapping_sub(h) >= PEER_TIMEOUT_MS {
                self.lost_logged = true;
                self.log.push(format!("{:6.1}s  nothing from {} for {} s: connection lost", self.secs(now), self.peer(), PEER_TIMEOUT_MS / 1000));
            }
        }
        let since = self.last_send.map_or(u32::MAX, |l| now.wrapping_sub(l));
        let late = now.wrapping_sub(self.next_due) as i32;
        if late >= 0 || (self.urgent && since >= EVENT_EARLY_MS) {
            if late >= 0 {
                // A whole slot behind (a long frame): start the grid again from now.
                self.next_due = if late as u32 >= SEND_MS { now.wrapping_add(SEND_MS) } else { self.next_due.wrapping_add(SEND_MS) };
            }
            self.last_send = Some(now);
            self.urgent = false;
            return Some(self.link.build(now, kind::DATA, state));
        }
        None
    }

    /// Leaving: send these (three `BYE`s; one of them will get through).
    pub fn bye(&mut self, now: u32) -> Vec<Vec<u8>> {
        self.log.push(format!("{:6.1}s  leaving (BYE)", self.secs(now)));
        (0..3).map(|_| self.link.build(now, kind::BYE, &[])).collect()
    }

    /// Takes in one datagram of game traffic from the proxy.
    pub fn on_packet(&mut self, now: u32, p: &[u8]) -> Option<Incoming> {
        let Some(r) = self.link.receive(now, p) else {
            self.log.push(format!("{:6.1}s  ignored a {}-byte datagram that isn't ours", self.secs(now), p.len()));
            return None;
        };
        if self.last_heard.is_none() {
            self.log.push(format!("{:6.1}s  first packet from the other game", self.secs(now)));
        }
        if self.lost_logged {
            self.lost_logged = false;
            self.log.push(format!("{:6.1}s  the other game is back", self.secs(now)));
        }
        self.last_heard = Some(now);
        if r.kind == kind::BYE && !self.peer_bye {
            self.peer_bye = true;
            self.log.push(format!("{:6.1}s  {} left (BYE)", self.secs(now), self.peer()));
        }
        let mut inc = Incoming::default();
        if r.kind == kind::DATA {
            inc.state = r.state.filter(|s| !s.is_empty());
            self.states_in += u32::from(inc.state.is_some());
        }
        for e in r.events {
            match e.split_first() {
                Some((&chan::GAME, ev)) => {
                    self.events_in += 1;
                    inc.events.push(ev.to_vec());
                }
                Some((&chan::CONTROL, [chan::CTL_NAME, name @ ..])) => {
                    let n = String::from_utf8_lossy(name).into_owned();
                    self.log.push(format!("{:6.1}s  the other pilot is {n}", self.secs(now)));
                    self.peer_name = Some(n);
                }
                _ => self.log.push(format!("{:6.1}s  unknown event ({} bytes)", self.secs(now), e.len())),
            }
        }
        Some(inc)
    }

    /// The other pilot's name, or a stand-in until it arrives.
    pub fn peer(&self) -> &str {
        self.peer_name.as_deref().unwrap_or("the other player")
    }

    pub fn heard(&self) -> bool {
        self.last_heard.is_some()
    }

    /// The other game said BYE.
    pub fn peer_left(&self) -> bool {
        self.peer_bye
    }

    /// Nothing from the other game for [`PEER_TIMEOUT_MS`].
    pub fn peer_lost(&self, now: u32) -> bool {
        self.last_heard.is_some_and(|h| now.wrapping_sub(h) >= PEER_TIMEOUT_MS)
    }

    fn report(&mut self, now: u32) {
        let line = self.stats_line();
        self.log.push(format!("{:6.1}s  {line}", self.secs(now)));
    }

    /// One line of link numbers: packets, loss, round trip, events.
    pub fn stats_line(&self) -> String {
        let s = self.link.stats;
        let loss = if s.sent > 0 { s.lost as f32 * 100.0 / s.sent as f32 } else { 0.0 };
        format!(
            "net: sent {} recv {} acked {} lost {} ({:.1}%) late {} dup {} bad {} | rtt {}/{}/{}/{} ms last/min/avg/max | states in {} | events out {} in {} pending {} resends {}",
            s.sent,
            s.received,
            s.acked,
            s.lost,
            loss,
            s.late,
            s.duplicates,
            s.bad_packets,
            s.rtt_last,
            s.rtt_min,
            s.rtt_avg(),
            s.rtt_max,
            self.states_in,
            self.events_out,
            self.events_in,
            self.link.pending(),
            s.event_resends,
        )
    }

    pub fn take_log(&mut self) -> Vec<String> {
        core::mem::take(&mut self.log)
    }

    /// The end-of-match lines.
    pub fn summary(&mut self, now: u32) -> Vec<String> {
        let mut l = self.take_log();
        let s = self.link.stats;
        l.push(format!("net summary: {:.1} s with {}{}", self.secs(now), self.peer(), if self.peer_bye { " (left first)" } else { "" }));
        l.push(format!("  {}", self.stats_line()));
        l.push(format!(
            "  round trip: min {} avg {} max {} ms over {} samples; packets lost {} of {} sent",
            s.rtt_min,
            s.rtt_avg(),
            s.rtt_max,
            s.rtt_n,
            s.lost,
            s.sent
        ));
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_here_round_trip_and_raw_payload() {
        let h = ProxyHere { status: status::CONNECTED, slot: 1, players: 2, session: "Toastee's game".into() };
        let p = h.packet();
        assert_eq!(proxy_kind(&p), Some(kind::PROXY_HERE));
        assert_eq!(ProxyHere::parse(&p), Some(h.clone()));
        // A proxy that puts the payload straight after the header.
        let mut raw = p[..HEADER].to_vec();
        raw.extend_from_slice(&[2, 1, 2]);
        raw.extend_from_slice(b"Toastee's game");
        assert_eq!(ProxyHere::parse(&raw), Some(h));
        assert_eq!(ProxyHere::parse(&discover_packet()), None);
        assert_eq!(proxy_kind(&discover_packet()), Some(kind::DISCOVER));
        assert_eq!(proxy_kind(b"nope"), None);
    }

    #[test]
    fn slot_headers_round_trip() {
        let d = Link::new().build(0, kind::DATA, b"ship");
        let p = game_to(3, &d);
        assert_eq!(proxy_kind(&p), Some(kind::GAME_TO));
        assert_eq!(parse_game_to(&p), Some((3, &d[..])));
        assert_eq!(parse_game_from(&p), None);
        let p = game_from(2, 7, &d);
        assert_eq!(parse_game_from(&p), Some((2, 7, &d[..])));
        assert_eq!(parse_game_to(&p), None);
        // Only game traffic inside, nothing truncated.
        assert_eq!(parse_game_to(&game_to(1, &discover_packet())), None);
        assert_eq!(parse_game_from(&game_from(1, 0, b"xx")), None);
        assert_eq!(parse_game_from(&p[..4]), None);
        // DISCOVER flags; the plain one reads as 0 and still parses as DISCOVER.
        assert_eq!(discover_flags(&discover_packet()), 0);
        let f = discover_packet_flags(discover::SLOTTED);
        assert_eq!(discover_flags(&f), discover::SLOTTED);
        assert_eq!(crate::proxyctl::Ctl::parse(&f), Some(crate::proxyctl::Ctl::Discover));
        assert_eq!(discover_flags(&d), 0);
    }

    /// A game that ticks every 42 ms (24 fps) still sends about 20 states a second.
    #[test]
    fn frame_paced_sender_averages_20_hz() {
        let mut a = Netplay::new("a", 0);
        let sent = (0..240).filter(|f| a.tick(f * 42, &[1]).is_some()).count();
        // 240 frames = 10.08 s.
        assert!((195..=203).contains(&sent), "{sent}");
    }

    /// Two games through a forwarding wire: names, states at 20 Hz, events in order, BYE.
    #[test]
    fn two_games_exchange_states_events_and_names() {
        let (mut a, mut b) = (Netplay::new("compaq", 0), Netplay::new("phobos", 0));
        let (mut got_a, mut got_b) = (Vec::new(), Vec::new());
        let mut states_b = 0;
        for t in 0..3000u32 {
            if t % 200 == 0 && t < 2000 {
                a.send_event(&[t as u8, 1]);
                b.send_event(&[t as u8, 2]);
            }
            if let Some(p) = a.tick(t, &t.to_le_bytes()) {
                // Every fifth packet a->b is lost.
                if a.link.stats.sent % 5 != 0 {
                    let i = b.on_packet(t + 3, &p).unwrap();
                    states_b += usize::from(i.state.is_some());
                    got_b.extend(i.events);
                }
            }
            if let Some(p) = b.tick(t, &[7; 48]) {
                got_a.extend(a.on_packet(t + 3, &p).unwrap().events);
            }
        }
        assert_eq!(a.peer(), "phobos");
        assert_eq!(b.peer(), "compaq");
        assert_eq!(got_b, (0..10).map(|k| alloc::vec![(k * 200) as u8, 1]).collect::<Vec<_>>());
        assert_eq!(got_a.len(), 10);
        assert!(states_b > 40, "{states_b}");
        assert_eq!(a.link.pending(), 0);
        assert!(a.link.stats.rtt_n > 10);
        for p in a.bye(3000) {
            b.on_packet(3001, &p);
        }
        assert!(b.peer_left());
        assert!(!b.peer_lost(3002));
        assert!(b.peer_lost(3001 + PEER_TIMEOUT_MS));
        let s = a.summary(3000);
        assert!(s.iter().any(|l| l.contains("rtt")), "{s:#?}");
    }

    #[test]
    fn events_go_out_early() {
        let mut a = Netplay::new("a", 0);
        assert!(a.tick(0, &[]).is_some());
        assert!(a.tick(10, &[]).is_none());
        a.send_event(b"fire");
        assert!(a.tick(14, &[]).is_none());
        assert!(a.tick(15, &[]).is_some());
        assert!(a.tick(40, &[]).is_none());
        assert!(a.tick(65, &[]).is_some());
    }
}
