//! The lobby ("the hub"): lists open games, checks join passwords, gives each accepted
//! joiner the next free slot (the host is slot 0), introduces its proxy to every member
//! already in the game (one PEER each way per pair, one token per pair), and relays for
//! pairs that can't punch through. One blocking UDP socket, one thread; everything lives in memory and a
//! restart simply empties the list (hosts re-register on their next heartbeat).
//!
//! A host is known by its source address as the hub sees it: HOST from the same address
//! refreshes the same game, so the heartbeat is just HOST again.

use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::net::{IpAddr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{deny, normalize_password, v4, GameInfo, Msg, LIST_PAGE};

/// A game whose host sent nothing for this long is gone (it heartbeats every 5 s).
pub const HOST_EXPIRY: Duration = Duration::from_secs(20);
/// A member silent this long (no KEEPALIVE, no relayed traffic) loses its slot.
pub const SESSION_EXPIRY: Duration = Duration::from_secs(30);
/// A join the host hasn't accepted in this long is dropped.
pub const ASK_EXPIRY: Duration = Duration::from_secs(10);
/// Wrong passwords allowed per source IP per [`FAIL_WINDOW`].
pub const MAX_FAILS: usize = 5;
pub const FAIL_WINDOW: Duration = Duration::from_secs(60);
/// Bounds memory against a flood of HOSTs from many addresses.
pub const MAX_GAMES: usize = 256;

/// A pilot in a game besides the host (who is slot 0).
struct Member {
    slot: u8,
    addr: SocketAddrV4,
    lan: SocketAddrV4,
    player: String,
    /// The token the join was asked with; it names this member's pair with the host.
    token: u32,
    accepted: bool,
    created: Instant,
    heard: Instant,
}

struct Game {
    id: u32,
    host: SocketAddrV4,
    host_lan: SocketAddrV4,
    name: String,
    level: i8,
    mode: u8,
    slots: u8,
    /// Normalized; empty = open.
    password: String,
    heard: Instant,
    members: Vec<Member>,
    /// Tokens of the pairs of members (not the host's pairs): (lower slot, higher slot, token).
    pairs: Vec<(u8, u8, u32)>,
}

impl Game {
    fn info(&self) -> GameInfo {
        GameInfo {
            id: self.id,
            players: 1 + self.members.iter().filter(|m| m.accepted).count() as u8,
            slots: self.slots,
            mode: self.mode,
            level: self.level,
            locked: !self.password.is_empty(),
            name: self.name.clone(),
        }
    }

    fn member(&self, slot: u8) -> Option<&Member> {
        self.members.iter().find(|m| m.slot == slot)
    }

    /// Where slot `s` is: (public, LAN), for the host and accepted members.
    fn endpoint(&self, s: u8) -> Option<(SocketAddrV4, SocketAddrV4)> {
        if s == 0 {
            return Some((self.host, self.host_lan));
        }
        self.member(s).filter(|m| m.accepted).map(|m| (m.addr, m.lan))
    }

    /// The pilots in the game: the host's slot 0 and every accepted member's.
    fn in_game(&self) -> Vec<u8> {
        core::iter::once(0).chain(self.members.iter().filter(|m| m.accepted).map(|m| m.slot)).collect()
    }

    fn pair_token(&self, a: u8, b: u8) -> Option<u32> {
        let (lo, hi) = (a.min(b), a.max(b));
        if lo == 0 {
            return self.member(hi).map(|m| m.token);
        }
        self.pairs.iter().find(|p| (p.0, p.1) == (lo, hi)).map(|p| p.2)
    }

    /// The two ends of the pair named `token`.
    fn pair_of(&self, token: u32) -> Option<(u8, u8)> {
        if let Some(m) = self.members.iter().find(|m| m.token == token && m.accepted) {
            return Some((0, m.slot));
        }
        self.pairs.iter().find(|p| p.2 == token).map(|p| (p.0, p.1))
    }

    /// The lowest free slot, if the game isn't full.
    fn free_slot(&self) -> Option<u8> {
        (1..self.slots).find(|s| self.member(*s).is_none())
    }

    /// The slot of the member at `from` (0 for the host).
    fn slot_of(&self, from: SocketAddrV4) -> Option<u8> {
        if from == self.host {
            return Some(0);
        }
        self.members.iter().find(|m| m.addr == from).map(|m| m.slot)
    }

    fn drop_member(&mut self, slot: u8) {
        self.members.retain(|m| m.slot != slot);
        self.pairs.retain(|p| p.0 != slot && p.1 != slot);
    }
}

pub struct Hub {
    sock: UdpSocket,
    games: Vec<Game>,
    next_id: u32,
    fails: HashMap<IpAddr, VecDeque<Instant>>,
    seed: std::collections::hash_map::RandomState,
    counter: u64,
    pub log: bool,
}

impl Hub {
    pub fn bind(addr: impl std::net::ToSocketAddrs) -> io::Result<Hub> {
        let sock = UdpSocket::bind(addr)?;
        sock.set_read_timeout(Some(Duration::from_millis(250)))?;
        Ok(Hub {
            sock,
            games: Vec::new(),
            next_id: 1,
            fails: HashMap::new(),
            seed: Default::default(),
            counter: 0,
            log: true,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.sock.local_addr().expect("bound socket")
    }

    /// Runs until `stop` is set (checked every 250 ms).
    pub fn run(&mut self, stop: &AtomicBool) {
        let mut buf = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            match self.sock.recv_from(&mut buf) {
                Ok((n, from)) => {
                    if let (Some(m), Some(from)) = (Msg::decode(&buf[..n]), v4(from)) {
                        self.handle(Instant::now(), from, m);
                    }
                }
                // Timeouts, and on Windows the ICMP "port unreachable" of a proxy that left.
                Err(_) => {}
            }
            self.expire(Instant::now());
        }
    }

    /// Runs on its own thread; the handle stops it.
    pub fn spawn(mut self) -> HubHandle {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let addr = self.local_addr();
        let thread = std::thread::spawn(move || self.run(&s));
        HubHandle { addr, stop, thread: Some(thread) }
    }

    fn say(&self, s: std::fmt::Arguments) {
        if self.log {
            eprintln!("hub: {s}");
        }
    }

    fn send(&self, to: SocketAddrV4, m: &Msg) {
        let _ = self.sock.send_to(&m.encode(), to);
    }

    /// A session token nobody can guess from the outside (std has no RNG; RandomState is
    /// seeded from the OS).
    fn token(&mut self) -> u32 {
        self.counter += 1;
        let mut h = self.seed.build_hasher();
        h.write_u64(self.counter);
        (h.finish() as u32).max(1)
    }

    fn rate_limited(&mut self, now: Instant, ip: IpAddr) -> bool {
        let q = self.fails.entry(ip).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) > FAIL_WINDOW) {
            q.pop_front();
        }
        q.len() >= MAX_FAILS
    }

    /// PEER for the pair (`to`, `other`) to the side in slot `to`.
    fn send_peer(&self, g: &Game, to: u8, other: u8) {
        let (Some((to_addr, _)), Some((public, lan)), Some(token)) = (g.endpoint(to), g.endpoint(other), g.pair_token(to, other)) else { return };
        let m = Msg::Peer { game_id: g.id, token, slot: to, peer_slot: other, slots: g.slots, name: g.name.clone(), public, lan };
        self.send(to_addr, &m);
    }

    /// Every PEER that slot `s` is part of, to `s` only (with its heartbeat or keepalive:
    /// a lost PEER comes again within 5 s).
    fn send_peers_of(&self, g: &Game, s: u8) {
        for o in g.in_game() {
            if o != s {
                self.send_peer(g, s, o);
            }
        }
    }

    /// Slot `s` was just accepted: a token for its pair with every other member, and
    /// PEER to both sides of each pair (the host's pair uses the join's token).
    fn introduce(&mut self, i: usize, s: u8) {
        let others: Vec<u8> = self.games[i].in_game().into_iter().filter(|&o| o != s && o != 0).collect();
        for o in others {
            if self.games[i].pair_token(s, o).is_none() {
                let t = self.token();
                self.games[i].pairs.push((s.min(o), s.max(o), t));
            }
        }
        let g = &self.games[i];
        for o in g.in_game() {
            if o != s {
                self.send_peer(g, s, o);
                self.send_peer(g, o, s);
            }
        }
    }

    fn handle(&mut self, now: Instant, from: SocketAddrV4, m: Msg) {
        match m {
            Msg::List { offset } => {
                let mut all: Vec<GameInfo> = self.games.iter().map(Game::info).collect();
                all.sort_by_key(|g| g.id);
                let start = usize::from(offset).min(all.len());
                let games = all[start..].iter().take(LIST_PAGE).cloned().collect();
                self.send(from, &Msg::ListReply { total: all.len() as u16, offset, games });
            }
            Msg::Host { name, level, mode, slots, password, lan } => {
                let i = match self.games.iter().position(|g| g.host == from) {
                    Some(i) => i,
                    None => {
                        if self.games.len() >= MAX_GAMES {
                            return;
                        }
                        let id = self.next_id;
                        self.next_id = self.next_id.wrapping_add(1).max(1);
                        self.say(format_args!("game {id} \"{name}\" opened by {from}"));
                        self.games.push(Game {
                            id,
                            host: from,
                            host_lan: lan,
                            name: String::new(),
                            level,
                            mode,
                            slots,
                            password: String::new(),
                            heard: now,
                            members: Vec::new(),
                            pairs: Vec::new(),
                        });
                        self.games.len() - 1
                    }
                };
                let g = &mut self.games[i];
                g.name = name;
                g.host_lan = lan;
                (g.level, g.mode, g.slots) = (level, mode, slots.clamp(2, 8));
                g.password = normalize_password(&password);
                g.heard = now;
                let id = g.id;
                self.send(from, &Msg::Hosted { game_id: id });
                // A host that missed a PEER gets it again with every heartbeat.
                self.send_peers_of(&self.games[i], 0);
            }
            Msg::Join { game_id, password, player, lan } => {
                let deny = |hub: &Hub, reason| {
                    hub.say(format_args!("join {game_id} from {from}: {}", deny::name(reason)));
                    hub.send(from, &Msg::JoinDenied { game_id, reason });
                };
                if self.rate_limited(now, IpAddr::V4(*from.ip())) {
                    return deny(self, deny::RATE_LIMITED);
                }
                let Some(i) = self.games.iter().position(|g| g.id == game_id) else {
                    return deny(self, deny::NO_SUCH_GAME);
                };
                if self.games[i].host == from {
                    return deny(self, deny::REFUSED);
                }
                if let Some(m) = self.games[i].members.iter().find(|m| m.addr == from) {
                    // A retry: answer again with whatever stage we're at.
                    let (slot, token, player, accepted) = (m.slot, m.token, m.player.clone(), m.accepted);
                    let g = &self.games[i];
                    if accepted {
                        self.send_peers_of(g, slot);
                    } else {
                        self.send(g.host, &Msg::Ask { game_id, token, player });
                    }
                    return;
                }
                if normalize_password(&password) != self.games[i].password {
                    self.fails.entry(IpAddr::V4(*from.ip())).or_default().push_back(now);
                    return deny(self, deny::BAD_PASSWORD);
                }
                let Some(slot) = self.games[i].free_slot() else {
                    return deny(self, deny::FULL);
                };
                let token = self.token();
                let g = &mut self.games[i];
                g.members.push(Member { slot, addr: from, lan, player: player.clone(), token, accepted: false, created: now, heard: now });
                let host = g.host;
                self.say(format_args!("join {game_id} from {from} ({player}): slot {slot}, asking the host"));
                self.send(host, &Msg::Ask { game_id, token, player });
            }
            Msg::Accept { game_id, token, accept } => {
                let Some(i) = self.games.iter().position(|g| g.id == game_id && g.host == from) else { return };
                let g = &mut self.games[i];
                let Some(m) = g.members.iter_mut().find(|m| m.token == token) else { return };
                let slot = m.slot;
                if accept {
                    if !m.accepted {
                        m.accepted = true;
                        m.heard = now;
                        let joiner = m.addr;
                        let (n, slots) = (g.info().players, g.slots);
                        self.say(format_args!("game {game_id}: {joiner} is slot {slot}, introduced to the other {} ({n} of {slots} players)", n - 1));
                    }
                    self.introduce(i, slot);
                } else {
                    let joiner = m.addr;
                    g.drop_member(slot);
                    self.send(joiner, &Msg::JoinDenied { game_id, reason: deny::REFUSED });
                }
            }
            Msg::Keepalive { token } => {
                let Some(i) = self.games.iter().position(|g| g.members.iter().any(|m| m.token == token && m.addr == from)) else { return };
                let g = &mut self.games[i];
                let m = g.members.iter_mut().find(|m| m.token == token).unwrap();
                m.heard = now;
                let (slot, accepted) = (m.slot, m.accepted);
                if accepted {
                    self.send_peers_of(&self.games[i], slot);
                }
            }
            Msg::Relay { token, data } => {
                let Some(i) = self.games.iter().position(|g| g.pair_of(token).is_some()) else { return };
                let g = &mut self.games[i];
                let (a, b) = g.pair_of(token).unwrap();
                let Some(me) = g.slot_of(from).filter(|s| *s == a || *s == b) else { return };
                let other = if me == a { b } else { a };
                if me == 0 {
                    g.heard = now;
                } else if let Some(m) = g.members.iter_mut().find(|m| m.slot == me) {
                    m.heard = now;
                }
                if let Some((to, _)) = g.endpoint(other) {
                    self.send(to, &Msg::Relay { token, data });
                }
            }
            Msg::Leave { game_id } => {
                let Some(i) = self.games.iter().position(|g| g.id == game_id) else { return };
                let g = &mut self.games[i];
                match g.slot_of(from) {
                    Some(0) => {
                        let g = self.games.remove(i);
                        self.say(format_args!("game {game_id} \"{}\": the host left, closed", g.name));
                    }
                    Some(s) => {
                        g.drop_member(s);
                        let (n, slots) = (g.info().players, g.slots);
                        self.say(format_args!("game {game_id}: slot {s} ({from}) left, {n} of {slots} players"));
                    }
                    None => {}
                }
            }
            // Meant for proxies, not for us.
            Msg::ListReply { .. } | Msg::Hosted { .. } | Msg::JoinDenied { .. } | Msg::Ask { .. } | Msg::Peer { .. } | Msg::Punch { .. } => {}
        }
    }

    fn expire(&mut self, now: Instant) {
        let log = self.log;
        self.games.retain_mut(|g| {
            if now.duration_since(g.heard) > HOST_EXPIRY {
                if log {
                    eprintln!("hub: game {} \"{}\" expired", g.id, g.name);
                }
                return false;
            }
            let id = g.id;
            let gone: Vec<u8> = g
                .members
                .iter()
                .filter(|m| if m.accepted { now.duration_since(m.heard) > SESSION_EXPIRY } else { now.duration_since(m.created) > ASK_EXPIRY })
                .map(|m| m.slot)
                .collect();
            for s in gone {
                if log {
                    eprintln!("hub: game {id}: slot {s} gone quiet, free again");
                }
                g.drop_member(s);
            }
            true
        });
        self.fails.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) <= FAIL_WINDOW));
    }
}

pub struct HubHandle {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl HubHandle {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for HubHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
