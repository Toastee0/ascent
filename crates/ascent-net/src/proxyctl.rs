//! The game's control of its Ascent Proxy (docs/MULTIPLAYER.md, "Game <-> proxy control").
//!
//! The proxy is configless: it knows the lobby and waits on the LAN, and the game does
//! the choosing through these messages. Every one is an ascent-net packet with zero
//! seq/ack/ack_bits, its payload in the state slot and no events, like `PROXY_HERE`
//! ([`crate::netplay::ProxyHere`]); kinds 0x40-0x4C:
//!
//! | kind | message | way | payload |
//! |---|---|---|---|
//! | 0x40 | DISCOVER | game -> proxy | empty, or u8 flags (1: speaks GAME_TO/GAME_FROM); also the game's keepalive, every 500 ms in the menus |
//! | 0x41 | PROXY_HERE | proxy -> game | u8 [`status`], u8 slot, u8 players, session name |
//! | 0x42 | LIST_REQ | game -> proxy | empty; resent every 1 s until a LIST_REPLY |
//! | 0x43 | LIST_REPLY | proxy -> game | u8 hub_ok, u8 count, count x (u32 id, u8 players, u8 slots, u8 mode, i8 level, u8 locked, u8 len, name) |
//! | 0x44 | HOST_REQ | game -> proxy | u8 slots, u8 mode, i8 level, u8 len, name, u8 len, password (empty = open) |
//! | 0x45 | JOIN_REQ | game -> proxy | u32 game id, u8 len, pilot name, u8 len, password |
//! | 0x46 | CANCEL | game -> proxy | empty: back to idle |
//! | 0x47 | CTL_RESULT | proxy -> game | u8 [`result`] code, u32 game id, u8 len, message |
//! | 0x48 | CONSOLE_SAY | proxy -> game | u8 len, text (<= 120 bytes): say it in chat as our pilot |
//! | 0x49 | CHAT_ECHO | game -> proxy | u8 len, sender name, u8 len, text: every chat line the game shows |
//! | 0x4A | GAME_TO | game -> proxy | not framed: u8 to_slot (0xFF every peer), then a game datagram ([`crate::netplay::game_to`]) |
//! | 0x4B | GAME_FROM | proxy -> game | not framed: u8 from_slot, u8 epoch, then a game datagram ([`crate::netplay::game_from`]) |
//! | 0x4C | ROSTER | proxy -> game | u8 n, n x (u8 slot, u8 epoch): the peers whose path is up |
//!
//! CONSOLE_SAY is what the player typed into the proxy's console; the proxy repeats it
//! every 300 ms (at most 3 times) until a CHAT_ECHO with the same text comes back.
//!
//! Strings are UTF-8 (read leniently: bad bytes become U+FFFD). The state slot holds at
//! most 255 bytes, so a LIST_REPLY carries as many games as fit (about 7 with 24-byte
//! names, more with short ones). Payload bytes past the last field are ignored.

use alloc::string::String;
use alloc::vec::Vec;

use crate::netplay::{discover_packet, proxy_kind, ProxyHere};
use crate::{kind, HEADER, MAGIC};

/// [`ProxyHere::status`] values.
pub mod status {
    pub const IDLE: u8 = 0;
    /// Listed on the hub, waiting for a joiner.
    pub const HOSTING: u8 = 1;
    /// Game traffic flows; the slot is valid.
    pub const CONNECTED: u8 = 2;
    /// Waiting for the host to accept, or for the punch.
    pub const JOINING: u8 = 3;
    /// Idle, and the hub hasn't answered for 5 s.
    pub const HUB_UNREACHABLE: u8 = 4;
}

/// [`CtlResult::code`] values.
pub mod result {
    /// Hosting (the id is the new game's), or the join was accepted and the proxies punch.
    pub const OK: u8 = 0;
    pub const WRONG_PASSWORD: u8 = 1;
    pub const GONE_OR_FULL: u8 = 2;
    pub const HUB_UNREACHABLE: u8 = 3;
    pub const RATE_LIMITED: u8 = 4;
    /// Another game machine is using this proxy.
    pub const BUSY: u8 = 5;
}

/// Longest game name in a LIST_REPLY, in bytes.
pub const LIST_NAME_MAX: usize = 24;
/// Longest CONSOLE_SAY text, in bytes.
pub const SAY_MAX: usize = 120;
/// The state slot's limit, and so every control payload's.
pub const PAYLOAD_MAX: usize = 255;

/// One open game in a LIST_REPLY.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedGame {
    pub id: u32,
    pub players: u8,
    pub slots: u8,
    /// 0 anarchy (the hub's mode numbers).
    pub mode: u8,
    /// Negative for secret levels.
    pub level: i8,
    pub locked: bool,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostReq {
    pub slots: u8,
    pub mode: u8,
    pub level: i8,
    pub name: String,
    /// Empty = open.
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinReq {
    pub game_id: u32,
    pub pilot: String,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtlResult {
    /// [`result`]
    pub code: u8,
    pub game_id: u32,
    /// Short human text for the menu.
    pub msg: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ctl {
    Discover,
    ProxyHere(ProxyHere),
    ListReq,
    ListReply { hub_ok: bool, games: Vec<ListedGame> },
    HostReq(HostReq),
    JoinReq(JoinReq),
    Cancel,
    Result(CtlResult),
    /// Proxy -> game: send this as our pilot's chat line, and show it.
    ConsoleSay(String),
    /// Game -> proxy: a chat line the game showed.
    ChatEcho { from: String, text: String },
    /// Proxy -> game (a slotted game only): the peers reachable now, (slot, epoch).
    Roster(Vec<(u8, u8)>),
}

/// Cuts `s` to at most `max` bytes on a character boundary.
pub fn clip(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

fn put_str(b: &mut Vec<u8>, s: &str, max: usize) {
    let s = clip(s, max);
    b.push(s.len() as u8);
    b.extend_from_slice(s.as_bytes());
}

fn packet(k: u8, payload: &[u8]) -> Vec<u8> {
    let payload = &payload[..payload.len().min(PAYLOAD_MAX)];
    let mut p = Vec::with_capacity(HEADER + 2 + payload.len());
    p.extend_from_slice(&MAGIC.to_le_bytes());
    p.push(k);
    p.extend_from_slice(&[0; 8]);
    p.push(payload.len() as u8);
    p.extend_from_slice(payload);
    p.push(0);
    p
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn str(&mut self) -> Option<String> {
        let n = usize::from(self.u8()?);
        Some(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
}

impl Ctl {
    /// The datagram.
    pub fn packet(&self) -> Vec<u8> {
        let mut b = Vec::new();
        let k = match self {
            Ctl::Discover => return discover_packet(),
            Ctl::ProxyHere(h) => return h.packet(),
            Ctl::ListReq => kind::LIST_REQ,
            Ctl::ListReply { hub_ok, games } => {
                b.extend_from_slice(&[u8::from(*hub_ok), 0]);
                let mut n = 0u8;
                for g in games {
                    let name = clip(&g.name, LIST_NAME_MAX);
                    if b.len() + 10 + name.len() > PAYLOAD_MAX || n == 255 {
                        break;
                    }
                    b.extend_from_slice(&g.id.to_le_bytes());
                    b.extend_from_slice(&[g.players, g.slots, g.mode, g.level as u8, u8::from(g.locked)]);
                    put_str(&mut b, name, LIST_NAME_MAX);
                    n += 1;
                }
                b[1] = n;
                kind::LIST_REPLY
            }
            Ctl::HostReq(h) => {
                b.extend_from_slice(&[h.slots, h.mode, h.level as u8]);
                put_str(&mut b, &h.name, 32);
                put_str(&mut b, &h.password, 64);
                kind::HOST_REQ
            }
            Ctl::JoinReq(j) => {
                b.extend_from_slice(&j.game_id.to_le_bytes());
                put_str(&mut b, &j.pilot, 32);
                put_str(&mut b, &j.password, 64);
                kind::JOIN_REQ
            }
            Ctl::Cancel => kind::CANCEL,
            Ctl::Result(r) => {
                b.push(r.code);
                b.extend_from_slice(&r.game_id.to_le_bytes());
                put_str(&mut b, &r.msg, PAYLOAD_MAX - 6);
                kind::CTL_RESULT
            }
            Ctl::ConsoleSay(t) => {
                put_str(&mut b, t, SAY_MAX);
                kind::CONSOLE_SAY
            }
            Ctl::ChatEcho { from, text } => {
                put_str(&mut b, from, 32);
                put_str(&mut b, text, PAYLOAD_MAX - 34);
                kind::CHAT_ECHO
            }
            Ctl::Roster(r) => {
                let r = &r[..r.len().min(126)];
                b.push(r.len() as u8);
                for &(slot, epoch) in r {
                    b.extend_from_slice(&[slot, epoch]);
                }
                kind::ROSTER
            }
        };
        packet(k, &b)
    }

    /// Reads any control message (kinds 0x40-0x49, 0x4C); `None` for game traffic,
    /// `GAME_TO` / `GAME_FROM` (see [`crate::netplay`]), other kinds
    /// and anything malformed. Never panics.
    pub fn parse(p: &[u8]) -> Option<Ctl> {
        let k = proxy_kind(p)?;
        if k == kind::PROXY_HERE {
            return ProxyHere::parse(p).map(Ctl::ProxyHere);
        }
        // The state slot; a missing events byte is tolerated.
        let n = usize::from(*p.get(HEADER)?);
        let mut r = R(p.get(HEADER + 1..HEADER + 1 + n)?);
        Some(match k {
            kind::DISCOVER => Ctl::Discover,
            kind::LIST_REQ => Ctl::ListReq,
            kind::CANCEL => Ctl::Cancel,
            kind::LIST_REPLY => {
                let hub_ok = r.u8()? != 0;
                let count = r.u8()?;
                let mut games = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    games.push(ListedGame {
                        id: r.u32()?,
                        players: r.u8()?,
                        slots: r.u8()?,
                        mode: r.u8()?,
                        level: r.u8()? as i8,
                        locked: r.u8()? != 0,
                        name: r.str()?,
                    });
                }
                Ctl::ListReply { hub_ok, games }
            }
            kind::HOST_REQ => Ctl::HostReq(HostReq {
                slots: r.u8()?,
                mode: r.u8()?,
                level: r.u8()? as i8,
                name: r.str()?,
                password: r.str()?,
            }),
            kind::JOIN_REQ => Ctl::JoinReq(JoinReq { game_id: r.u32()?, pilot: r.str()?, password: r.str()? }),
            kind::CTL_RESULT => Ctl::Result(CtlResult { code: r.u8()?, game_id: r.u32()?, msg: r.str()? }),
            kind::CONSOLE_SAY => Ctl::ConsoleSay(r.str()?),
            kind::CHAT_ECHO => Ctl::ChatEcho { from: r.str()?, text: r.str()? },
            kind::ROSTER => {
                let n = r.u8()?;
                let mut v = Vec::with_capacity(usize::from(n));
                for _ in 0..n {
                    v.push((r.u8()?, r.u8()?));
                }
                Ctl::Roster(v)
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn game(id: u32, name: &str) -> ListedGame {
        ListedGame { id, players: 1, slots: 2, mode: 0, level: -3, locked: id % 2 == 1, name: name.into() }
    }

    fn all() -> Vec<Ctl> {
        vec![
            Ctl::Discover,
            Ctl::ProxyHere(ProxyHere { status: status::HUB_UNREACHABLE, slot: 255, players: 0, session: String::new() }),
            Ctl::ListReq,
            Ctl::ListReply { hub_ok: false, games: vec![] },
            Ctl::ListReply { hub_ok: true, games: vec![game(1, "Carc's NV1"), game(0xDEADBEEF, "Ünïcode ☺")] },
            Ctl::HostReq(HostReq { slots: 2, mode: 0, level: 1, name: "toastee".into(), password: "Taco".into() }),
            Ctl::HostReq(HostReq { slots: 8, mode: 3, level: -1, name: String::new(), password: String::new() }),
            Ctl::JoinReq(JoinReq { game_id: 42, pilot: "carc".into(), password: " taco ".into() }),
            Ctl::Cancel,
            Ctl::Result(CtlResult { code: result::WRONG_PASSWORD, game_id: 42, msg: "wrong password".into() }),
            Ctl::Result(CtlResult { code: result::OK, game_id: 7, msg: String::new() }),
            Ctl::ConsoleSay("gg, one more?".into()),
            Ctl::ChatEcho { from: "carc".into(), text: "sure".into() },
            Ctl::ChatEcho { from: String::new(), text: String::new() },
            Ctl::Roster(vec![]),
            Ctl::Roster(vec![(0, 1), (2, 255), (7, 0)]),
        ]
    }

    #[test]
    fn every_message_round_trips() {
        for m in all() {
            let p = m.packet();
            assert!(p.len() <= crate::MAX_PACKET);
            assert_eq!(Ctl::parse(&p).as_ref(), Some(&m), "{m:?}");
            // Readable with a plain Link too: the payload is the state slot.
            let r = crate::Link::new().receive(0, &p).expect("a valid ascent-net packet");
            assert!(r.events.is_empty());
        }
    }

    #[test]
    fn truncated_payloads_are_rejected() {
        for m in all() {
            let p = m.packet();
            let n = usize::from(p[HEADER]);
            if matches!(m, Ctl::Discover | Ctl::ListReq | Ctl::Cancel | Ctl::ProxyHere(_)) {
                continue;
            }
            for cut in 0..n {
                let mut q = p[..HEADER].to_vec();
                q.push(cut as u8);
                q.extend_from_slice(&p[HEADER + 1..HEADER + 1 + cut]);
                q.push(0);
                assert_eq!(Ctl::parse(&q), None, "{m:?} cut to {cut}");
            }
        }
    }

    #[test]
    fn list_reply_fits_the_state_slot() {
        let games: Vec<_> = (0..40).map(|i| game(i, &"x".repeat(60))).collect();
        let p = Ctl::ListReply { hub_ok: true, games }.packet();
        assert!(p.len() <= HEADER + 2 + PAYLOAD_MAX);
        match Ctl::parse(&p) {
            Some(Ctl::ListReply { hub_ok: true, games }) => {
                assert_eq!(games.len(), 7);
                assert!(games.iter().all(|g| g.name.len() == LIST_NAME_MAX));
            }
            other => panic!("{other:?}"),
        }
        let short: Vec<_> = (0..40).map(|i| game(i, "ab")).collect();
        match Ctl::parse(&Ctl::ListReply { hub_ok: true, games: short }.packet()) {
            Some(Ctl::ListReply { games, .. }) => assert_eq!(games.len(), 21),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn console_say_is_clipped() {
        match Ctl::parse(&Ctl::ConsoleSay("y".repeat(300)).packet()) {
            Some(Ctl::ConsoleSay(t)) => assert_eq!(t.len(), SAY_MAX),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn names_clip_on_char_boundaries() {
        let g = game(1, &"é".repeat(20));
        match Ctl::parse(&Ctl::ListReply { hub_ok: true, games: vec![g] }.packet()) {
            Some(Ctl::ListReply { games, .. }) => assert_eq!(games[0].name, "é".repeat(12)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn game_traffic_is_not_control() {
        let p = crate::Link::new().build(0, kind::DATA, b"ship");
        assert_eq!(Ctl::parse(&p), None);
        assert_eq!(Ctl::parse(b"nope"), None);
        assert_eq!(Ctl::parse(&[]), None);
    }

    /// Random bytes, and valid packets with random corruption, never panic.
    #[test]
    fn garbage_never_panics() {
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as u32
        };
        let valid: Vec<Vec<u8>> = all().iter().map(Ctl::packet).collect();
        for i in 0..200_000 {
            let mut p = if i % 2 == 0 {
                let n = (next() % 300) as usize;
                let mut p: Vec<u8> = (0..n).map(|_| next() as u8).collect();
                if p.len() >= 3 && i % 4 == 0 {
                    p[0] = 0xCE;
                    p[1] = 0xA5;
                    p[2] = 0x40 + (next() % 13) as u8;
                }
                p
            } else {
                valid[(next() as usize) % valid.len()].clone()
            };
            if !p.is_empty() {
                for _ in 0..1 + next() % 3 {
                    let at = (next() as usize) % p.len();
                    p[at] = next() as u8;
                }
                p.truncate((next() as usize) % (p.len() + 1));
            }
            let _ = Ctl::parse(&p);
        }
    }
}
