//! Ascent multiplayer on the modern side (docs/MULTIPLAYER.md, "Proxy <-> lobby").
//!
//! - [`Msg`]: the proxy<->lobby and proxy<->proxy control messages, encode/decode.
//! - [`hub`]: the lobby ("the hub", ascent.toastee.ca UDP 33742).
//! - [`proxy`]: the Ascent Proxy, one per site, between the game's LAN and the internet.
//! - [`firewall`]: its Windows Firewall rule for the LAN game port.
//!
//! Every control message is one UDP datagram, little-endian:
//! ```text
//! u16 magic (0xA5CF), u8 version (2), u8 type, fields
//! ```
//! Version 2 (N players): PEER names both slots and the game's size, one PEER per pair of
//! members, and LEAVE frees a slot. Version 1 peers are not understood (and don't
//! understand us): hub and proxies are updated together.
//! Strings are `u8 len` + UTF-8; endpoints are IPv4 `4 bytes + u16 port`. The game's own
//! packets (magic 0xA5CE, `ascent_net`) travel between proxies unwrapped, so the two
//! magics tell control from game traffic on the proxy's internet socket.

pub mod firewall;
pub mod hub;
pub mod proxy;
#[cfg(windows)]
pub mod tray;

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

pub const MAGIC: u16 = 0xA5CF;
pub const VERSION: u8 = 2;
pub const HEADER: usize = 4;
/// The lobby's port (UDP) on the hub's host.
pub const HUB_PORT: u16 = 33742;
pub const DEFAULT_HUB: &str = "ascent.toastee.ca:33742";
/// The proxy's default internet-side port (the one to forward on a strict NAT).
pub const WAN_PORT: u16 = 31596;
/// Longest game or player name kept, in bytes (the game's PROXY_HERE allows 32).
pub const NAME_MAX: usize = 32;
pub const PASSWORD_MAX: usize = 64;
/// Games per LIST_REPLY datagram: 10 x 42 bytes stays far below 512.
pub const LIST_PAGE: usize = 10;

/// Game modes (the Descent 1 set).
pub mod mode {
    pub const ANARCHY: u8 = 0;
    pub const TEAM_ANARCHY: u8 = 1;
    pub const ROBO_ANARCHY: u8 = 2;
    pub const COOPERATIVE: u8 = 3;

    pub fn name(m: u8) -> &'static str {
        match m {
            ANARCHY => "anarchy",
            TEAM_ANARCHY => "team-anarchy",
            ROBO_ANARCHY => "robo-anarchy",
            COOPERATIVE => "cooperative",
            _ => "?",
        }
    }

    pub fn parse(s: &str) -> Option<u8> {
        (0..4).find(|&m| name(m).eq_ignore_ascii_case(s) || s == m.to_string())
    }
}

/// Why the lobby turned a JOIN down.
pub mod deny {
    pub const NO_SUCH_GAME: u8 = 1;
    pub const BAD_PASSWORD: u8 = 2;
    pub const FULL: u8 = 3;
    /// Too many wrong passwords from this address lately.
    pub const RATE_LIMITED: u8 = 4;
    /// The host proxy said no.
    pub const REFUSED: u8 = 5;

    pub fn name(r: u8) -> &'static str {
        match r {
            NO_SUCH_GAME => "no such game",
            BAD_PASSWORD => "wrong password",
            FULL => "game is full",
            RATE_LIMITED => "too many wrong passwords, wait a minute",
            REFUSED => "the host refused",
            _ => "denied",
        }
    }
}

/// The lobby password rule: plain text, surrounding spaces ignored, case-insensitive.
/// Empty means no password.
pub fn normalize_password(p: &str) -> String {
    p.trim().to_lowercase()
}

/// One open game as LIST shows it. No addresses: those go out only in PEER, after a
/// join is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameInfo {
    pub id: u32,
    pub players: u8,
    pub slots: u8,
    pub mode: u8,
    /// Level number; negative for secret levels.
    pub level: i8,
    pub locked: bool,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Proxy -> hub: games from `offset` on.
    List { offset: u16 },
    /// Hub -> proxy: `total` games exist; these start at `offset`.
    ListReply { total: u16, offset: u16, games: Vec<GameInfo> },
    /// Proxy -> hub: open (or refresh: it doubles as the heartbeat) the game this source
    /// hosts. `lan` is the proxy's own address on its LAN, for peers behind the same NAT.
    Host { name: String, level: i8, mode: u8, slots: u8, password: String, lan: SocketAddrV4 },
    Hosted { game_id: u32 },
    /// Proxy -> hub, resent every second until PEER or JOIN_DENIED.
    Join { game_id: u32, password: String, player: String, lan: SocketAddrV4 },
    JoinDenied { game_id: u32, reason: u8 },
    /// Hub -> host proxy: someone with the right password wants in.
    Ask { game_id: u32, token: u32, player: String },
    /// Host proxy -> hub.
    Accept { game_id: u32, token: u32, accept: bool },
    /// Hub -> both proxies of a pair of members once a join is accepted (the new member
    /// and each one already in the game): `slot` is the receiver's own player slot,
    /// `peer_slot` the other member's, `slots` the game's size; the other side's address
    /// as the hub sees it (`public`) and as it sees itself (`lan`); punch both. `token`
    /// names this pair in PUNCH and RELAY (one token per pair).
    Peer { game_id: u32, token: u32, slot: u8, peer_slot: u8, slots: u8, name: String, public: SocketAddrV4, lan: SocketAddrV4 },
    /// Joiner -> hub while in a session: keeps its slot and the NAT mapping alive.
    /// `token` is the one the join was asked with (its pair with the host).
    Keepalive { token: u32 },
    /// Proxy -> hub -> other proxy: one game datagram (empty = keepalive) when the two
    /// can't reach each other directly.
    Relay { token: u32, data: Vec<u8> },
    /// Proxy -> proxy, straight at the peer: opens the NATs. `ack` answers a punch.
    Punch { token: u32, ack: bool },
    /// Proxy -> hub: this source leaves game `game_id`. A member's slot is free again; the
    /// host's game is closed (off the list; the members already in it play on).
    Leave { game_id: u32 },
}

mod ty {
    pub const LIST: u8 = 1;
    pub const LIST_REPLY: u8 = 2;
    pub const HOST: u8 = 3;
    pub const HOSTED: u8 = 4;
    pub const JOIN: u8 = 5;
    pub const JOIN_DENIED: u8 = 6;
    pub const ASK: u8 = 7;
    pub const ACCEPT: u8 = 8;
    pub const PEER: u8 = 9;
    pub const KEEPALIVE: u8 = 10;
    pub const RELAY: u8 = 11;
    pub const PUNCH: u8 = 12;
    pub const LEAVE: u8 = 13;
}

/// Cuts `s` to at most `max` bytes on a character boundary.
pub fn clip(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn str(&mut self, s: &str, max: usize) -> &mut Self {
        let s = clip(s, max);
        self.u8(s.len() as u8);
        self.0.extend_from_slice(s.as_bytes());
        self
    }
    fn ep(&mut self, a: SocketAddrV4) -> &mut Self {
        self.0.extend_from_slice(&a.ip().octets());
        self.u16(a.port())
    }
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
    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn str(&mut self) -> Option<String> {
        let n = usize::from(self.u8()?);
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn ep(&mut self) -> Option<SocketAddrV4> {
        let b = self.take(4)?;
        let ip = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
        Some(SocketAddrV4::new(ip, self.u16()?))
    }
}

impl Msg {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::with_capacity(64));
        w.u16(MAGIC).u8(VERSION);
        match self {
            Msg::List { offset } => {
                w.u8(ty::LIST).u16(*offset);
            }
            Msg::ListReply { total, offset, games } => {
                w.u8(ty::LIST_REPLY).u16(*total).u16(*offset).u8(games.len() as u8);
                for g in games {
                    w.u32(g.id).u8(g.players).u8(g.slots).u8(g.mode).u8(g.level as u8).u8(g.locked as u8);
                    w.str(&g.name, NAME_MAX);
                }
            }
            Msg::Host { name, level, mode, slots, password, lan } => {
                w.u8(ty::HOST).str(name, NAME_MAX).u8(*level as u8).u8(*mode).u8(*slots);
                w.str(password, PASSWORD_MAX).ep(*lan);
            }
            Msg::Hosted { game_id } => {
                w.u8(ty::HOSTED).u32(*game_id);
            }
            Msg::Join { game_id, password, player, lan } => {
                w.u8(ty::JOIN).u32(*game_id).str(password, PASSWORD_MAX).str(player, NAME_MAX).ep(*lan);
            }
            Msg::JoinDenied { game_id, reason } => {
                w.u8(ty::JOIN_DENIED).u32(*game_id).u8(*reason);
            }
            Msg::Ask { game_id, token, player } => {
                w.u8(ty::ASK).u32(*game_id).u32(*token).str(player, NAME_MAX);
            }
            Msg::Accept { game_id, token, accept } => {
                w.u8(ty::ACCEPT).u32(*game_id).u32(*token).u8(*accept as u8);
            }
            Msg::Peer { game_id, token, slot, peer_slot, slots, name, public, lan } => {
                w.u8(ty::PEER).u32(*game_id).u32(*token).u8(*slot).u8(*peer_slot).u8(*slots).str(name, NAME_MAX).ep(*public).ep(*lan);
            }
            Msg::Keepalive { token } => {
                w.u8(ty::KEEPALIVE).u32(*token);
            }
            Msg::Relay { token, data } => {
                w.u8(ty::RELAY).u32(*token);
                w.0.extend_from_slice(data);
            }
            Msg::Punch { token, ack } => {
                w.u8(ty::PUNCH).u32(*token).u8(*ack as u8);
            }
            Msg::Leave { game_id } => {
                w.u8(ty::LEAVE).u32(*game_id);
            }
        }
        w.0
    }

    /// `None` for anything that isn't a well-formed message of this version.
    pub fn decode(p: &[u8]) -> Option<Msg> {
        let mut r = R(p);
        if r.u16()? != MAGIC || r.u8()? != VERSION {
            return None;
        }
        let m = match r.u8()? {
            ty::LIST => Msg::List { offset: r.u16()? },
            ty::LIST_REPLY => {
                let (total, offset, n) = (r.u16()?, r.u16()?, r.u8()?);
                let mut games = Vec::with_capacity(usize::from(n));
                for _ in 0..n {
                    games.push(GameInfo {
                        id: r.u32()?,
                        players: r.u8()?,
                        slots: r.u8()?,
                        mode: r.u8()?,
                        level: r.u8()? as i8,
                        locked: r.u8()? != 0,
                        name: r.str()?,
                    });
                }
                Msg::ListReply { total, offset, games }
            }
            ty::HOST => Msg::Host {
                name: r.str()?,
                level: r.u8()? as i8,
                mode: r.u8()?,
                slots: r.u8()?,
                password: r.str()?,
                lan: r.ep()?,
            },
            ty::HOSTED => Msg::Hosted { game_id: r.u32()? },
            ty::JOIN => Msg::Join { game_id: r.u32()?, password: r.str()?, player: r.str()?, lan: r.ep()? },
            ty::JOIN_DENIED => Msg::JoinDenied { game_id: r.u32()?, reason: r.u8()? },
            ty::ASK => Msg::Ask { game_id: r.u32()?, token: r.u32()?, player: r.str()? },
            ty::ACCEPT => Msg::Accept { game_id: r.u32()?, token: r.u32()?, accept: r.u8()? != 0 },
            ty::PEER => Msg::Peer {
                game_id: r.u32()?,
                token: r.u32()?,
                slot: r.u8()?,
                peer_slot: r.u8()?,
                slots: r.u8()?,
                name: r.str()?,
                public: r.ep()?,
                lan: r.ep()?,
            },
            ty::KEEPALIVE => Msg::Keepalive { token: r.u32()? },
            ty::RELAY => {
                let token = r.u32()?;
                Msg::Relay { token, data: r.0.to_vec() }
            }
            ty::PUNCH => Msg::Punch { token: r.u32()?, ack: r.u8()? != 0 },
            ty::LEAVE => Msg::Leave { game_id: r.u32()? },
            _ => return None,
        };
        // Relay takes the rest; everything else must end exactly.
        (r.0.is_empty() || matches!(m, Msg::Relay { .. })).then_some(m)
    }
}

/// An IPv4 view of a socket address (the protocol is IPv4 only, as the classic side is).
pub fn v4(a: SocketAddr) -> Option<SocketAddrV4> {
    match a {
        SocketAddr::V4(a) => Some(a),
        SocketAddr::V6(a) => a.ip().to_ipv4_mapped().map(|ip| SocketAddrV4::new(ip, a.port())),
    }
}

/// The game side (classic machine <-> proxy, `ascent_net` framing).
pub mod game {
    /// Game -> proxy, broadcast to 255.255.255.255:31595 or sent to a configured proxy.
    pub const DISCOVER: u8 = 0x40;
    /// Proxy -> game, answering DISCOVER.
    pub const PROXY_HERE: u8 = 0x41;

    pub mod status {
        pub const NO_SESSION: u8 = 0;
        pub const WAITING: u8 = 1;
        pub const CONNECTED: u8 = 2;
    }
    pub const SLOT_UNKNOWN: u8 = 255;

    /// Whether `p` carries the game's magic (0xA5CE) and so belongs to the game.
    pub fn is_game(p: &[u8]) -> bool {
        p.len() >= 3 && u16::from_le_bytes([p[0], p[1]]) == ascent_net::MAGIC
    }

    /// The PROXY_HERE datagram: an ascent-net packet (seq, ack and ack_bits all 0)
    /// whose state slot is the payload `status, slot, players, session name` and with no
    /// events. A game reads it with a throwaway `ascent_net::Link::receive`, whose
    /// `state` is that payload, or straight from the bytes at offset `HEADER + 1`.
    pub fn proxy_here(status: u8, slot: u8, players: u8, name: &str) -> Vec<u8> {
        let name = super::clip(name, super::NAME_MAX);
        let mut p = Vec::with_capacity(ascent_net::HEADER + 5 + name.len());
        p.extend_from_slice(&ascent_net::MAGIC.to_le_bytes());
        p.push(PROXY_HERE);
        p.extend_from_slice(&[0; 8]);
        p.push((3 + name.len()) as u8);
        p.extend_from_slice(&[status, slot, players]);
        p.extend_from_slice(name.as_bytes());
        p.push(0);
        p
    }

    /// Reads a PROXY_HERE back: (status, slot, players, name).
    pub fn parse_proxy_here(p: &[u8]) -> Option<(u8, u8, u8, String)> {
        let h = ascent_net::HEADER;
        if !is_game(p) || p[2] != PROXY_HERE || p.len() < h + 1 {
            return None;
        }
        let state = p.get(h + 1..h + 1 + usize::from(p[h]))?;
        if state.len() < 3 {
            return None;
        }
        let name = String::from_utf8_lossy(&state[3..]).into_owned();
        Some((state[0], state[1], state[2], name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(s: &str) -> SocketAddrV4 {
        s.parse().unwrap()
    }

    #[test]
    fn every_message_round_trips() {
        let g = |id, name: &str| GameInfo { id, players: 1, slots: 2, mode: mode::ANARCHY, level: -2, locked: id % 2 == 0, name: name.into() };
        let msgs = [
            Msg::List { offset: 7 },
            Msg::ListReply { total: 12, offset: 10, games: vec![g(1, "Carc's NV1"), g(2, "Ünïcode")] },
            Msg::ListReply { total: 0, offset: 0, games: vec![] },
            Msg::Host { name: "toastee".into(), level: 3, mode: mode::TEAM_ANARCHY, slots: 2, password: "Taco".into(), lan: ep("192.168.1.20:31596") },
            Msg::Hosted { game_id: 42 },
            Msg::Join { game_id: 42, password: "".into(), player: "carc".into(), lan: ep("10.0.0.5:31596") },
            Msg::JoinDenied { game_id: 42, reason: deny::BAD_PASSWORD },
            Msg::Ask { game_id: 42, token: 0xDEADBEEF, player: "carc".into() },
            Msg::Accept { game_id: 42, token: 0xDEADBEEF, accept: true },
            Msg::Peer { game_id: 42, token: 1, slot: 1, peer_slot: 0, slots: 4, name: "toastee".into(), public: ep("203.0.113.9:40000"), lan: ep("192.168.1.20:31596") },
            Msg::Leave { game_id: 42 },
            Msg::Keepalive { token: 9 },
            Msg::Relay { token: 9, data: vec![0xCE, 0xA5, 2, 1, 2, 3] },
            Msg::Relay { token: 9, data: vec![] },
            Msg::Punch { token: 9, ack: true },
        ];
        for m in msgs {
            let b = m.encode();
            assert!(b.len() <= ascent_net::MAX_PACKET + 8, "{m:?}");
            assert_eq!(Msg::decode(&b).as_ref(), Some(&m));
            // Every strict prefix is rejected, except where a shorter relay is still a relay.
            if !matches!(m, Msg::Relay { .. }) {
                for n in 0..b.len() {
                    assert_eq!(Msg::decode(&b[..n]), None, "{m:?} cut to {n}");
                }
                let mut long = b.clone();
                long.push(0);
                assert_eq!(Msg::decode(&long), None, "{m:?} with a trailing byte");
            }
        }
    }

    #[test]
    fn rejects_other_magic_and_version() {
        let mut b = Msg::Hosted { game_id: 1 }.encode();
        b[2] = VERSION + 1;
        assert_eq!(Msg::decode(&b), None);
        let p = ascent_net::Link::new().build(0, ascent_net::kind::DATA, b"x");
        assert_eq!(Msg::decode(&p), None);
        assert!(game::is_game(&p));
        assert!(!game::is_game(&Msg::Hosted { game_id: 1 }.encode()));
    }

    #[test]
    fn names_are_clipped_on_char_boundaries() {
        let long = "é".repeat(40);
        let m = Msg::Ask { game_id: 1, token: 2, player: long.clone() };
        match Msg::decode(&m.encode()) {
            Some(Msg::Ask { player, .. }) => {
                assert_eq!(player.len(), 32);
                assert!(long.starts_with(&player));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn full_page_fits_a_packet() {
        let games = (0..LIST_PAGE as u32).map(|id| GameInfo { id, players: 2, slots: 8, mode: 0, level: 1, locked: true, name: "x".repeat(40) }).collect();
        assert!(Msg::ListReply { total: 99, offset: 0, games }.encode().len() <= ascent_net::MAX_PACKET);
    }

    #[test]
    fn proxy_here_reads_back_both_ways() {
        let p = game::proxy_here(game::status::CONNECTED, 1, 2, "toastee's game");
        assert_eq!(game::parse_proxy_here(&p), Some((2, 1, 2, "toastee's game".into())));
        // A game can read it with a plain Link: the payload is the state slot.
        let r = ascent_net::Link::new().receive(0, &p).expect("valid ascent-net packet");
        assert_eq!(r.kind, game::PROXY_HERE);
        assert_eq!(r.state.as_deref(), Some(&b"\x02\x01\x02toastee's game"[..]));
    }

    #[test]
    fn passwords_trim_and_ignore_case() {
        assert_eq!(normalize_password("  Taco \n"), normalize_password("tACO"));
        assert_ne!(normalize_password("taco"), normalize_password("tacos"));
        assert_eq!(normalize_password("   "), "");
    }

    #[test]
    fn modes_parse() {
        assert_eq!(mode::parse("Anarchy"), Some(mode::ANARCHY));
        assert_eq!(mode::parse("robo-anarchy"), Some(mode::ROBO_ANARCHY));
        assert_eq!(mode::parse("3"), Some(mode::COOPERATIVE));
        assert_eq!(mode::parse("ctf"), None);
    }
}
