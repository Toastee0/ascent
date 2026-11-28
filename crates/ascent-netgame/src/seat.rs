//! This machine's place at the Ascent Proxy: one UDP socket for the whole multiplayer
//! session (the proxy tells its LAN machines apart by their source address and port).
//! `DISCOVER` every 500 ms in the menus (the keepalive), by broadcast and to the saved or
//! typed address, until a `PROXY_HERE` comes back; from then on only to that proxy. The
//! control messages (`ascent_net::proxyctl`) go the same way. `/direct:` has no proxy:
//! the other game itself, pinged instead of DISCOVERed, its game traffic taken verbatim.

use crate::{flush, ip, ms, Socket};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use ascent_net::netplay::{discover, discover_packet_flags, parse_game_from, proxy_kind, ProxyHere};
use ascent_net::proxyctl::{status, Ctl, CtlResult, ListedGame};
use ascent_net::{kind, PORT};

/// How often to ask the proxy in the menus (the keepalive).
pub const ASK_MS: u32 = 500;
/// A repeated `CONSOLE_SAY` within this long is the proxy resending, not a new line.
const SAY_REPEAT_MS: u32 = 2000;

/// Opens the platform's socket on a port (0: any free one): the socket, and whether
/// broadcast sends are allowed. An error starting with "bind" means the port is taken.
pub type Opener<'a> = &'a dyn Fn(u16) -> Result<(Box<dyn Socket>, bool), String>;

/// The socket, the proxy once found, and the newest of everything it said.
pub struct Seat {
    udp: Box<dyn Socket>,
    /// The proxy that answered.
    pub at: Option<([u8; 4], u16)>,
    /// `/direct:`: no proxy at all, the other game itself at this address (`at` is it
    /// from the start, pinged instead of DISCOVERed, its game traffic taken verbatim).
    pub direct: Option<([u8; 4], u16)>,
    /// Where to look besides the broadcast (the saved and the typed address).
    pub tries: Vec<([u8; 4], u16)>,
    /// `DISCOVER` by broadcast too (not when `/proxy:` names the proxy).
    pub broadcast: bool,
    /// Extra broadcast addresses besides 255.255.255.255 (the subnet's, on DOS).
    pub broadcast_to: Vec<[u8; 4]>,
    last_ask: Option<u32>,
    /// The newest `PROXY_HERE`, and when the proxy last answered at all.
    pub here: Option<ProxyHere>,
    pub heard: Option<u32>,
    /// The newest `LIST_REPLY` (`hub_ok`, games) and how many have come.
    pub list: Option<(bool, Vec<ListedGame>)>,
    pub lists: u32,
    /// The newest `CTL_RESULT` not yet taken.
    pub result: Option<CtlResult>,
    /// `CONSOLE_SAY` lines not yet said.
    pub says: Vec<String>,
    /// The newest `ROSTER` not yet taken (the pilots whose path is up: slot, epoch), and
    /// how many have come.
    pub roster: Option<Vec<(u8, u8)>>,
    pub rosters: u32,
    roster_last: Vec<(u8, u8)>,
    last_say: Option<(String, u32)>,
    buf: Vec<u8>,
    t0: u32,
}

impl Seat {
    /// Opens the socket: port 31595, or any free one if something on this PC already has
    /// it (a proxy, the test peer, another game). `bind` forces a port.
    pub fn open(open: Opener, bind: Option<u16>) -> Result<Seat, String> {
        let (udp, broadcast) = match open(bind.unwrap_or(PORT)) {
            Ok(u) => u,
            Err(e) if bind.is_none() && e.starts_with("bind") => {
                log!("Net: {e}; using any free port");
                open(0)?
            }
            Err(e) => return Err(e),
        };
        if !broadcast {
            log!("Net: broadcast refused: the proxy is only looked for at the saved or typed address");
        }
        Ok(Seat { udp, at: None, direct: None, tries: Vec::new(), broadcast, broadcast_to: Vec::new(), last_ask: None, here: None, heard: None, list: None, lists: 0, result: None, says: Vec::new(), roster: None, rosters: 0, roster_last: Vec::new(), last_say: None, buf: alloc::vec![0u8; 2048], t0: ms() })
    }

    /// A seat with no proxy: the other game is at `peer` (both machines need the port
    /// reachable from outside, 31595 forwarded to them). Status says connected once a
    /// packet from the peer has arrived; `slot` 0 on one side, 1 on the other.
    pub fn direct(open: Opener, bind: Option<u16>, peer: ([u8; 4], u16), slot: u8) -> Result<Seat, String> {
        let mut s = Seat::open(open, bind)?;
        s.at = Some(peer);
        s.direct = Some(peer);
        s.broadcast = false;
        s.here = Some(ProxyHere { status: if slot == 0 { status::HOSTING } else { status::JOINING }, slot, players: 1, session: String::from("direct") });
        log!("Net: direct game with {}:{} as slot {} (no proxy)", ip(peer.0), peer.1, slot);
        Ok(s)
    }

    fn secs(&self, now: u32) -> f32 {
        now.wrapping_sub(self.t0) as f32 / 1000.0
    }

    /// The proxy's status (`proxyctl::status`), once it has said.
    pub fn status(&self) -> Option<u8> {
        self.here.as_ref().map(|h| h.status)
    }

    /// Sends a control message to the proxy (nothing until one has answered).
    pub fn send(&self, c: &Ctl) {
        if let Some((a, p)) = self.at {
            self.udp.send_to(a, p, &c.packet());
        }
    }

    /// Sends a datagram to the proxy (or the direct peer) as it is.
    pub fn send_raw(&self, p: &[u8]) {
        if let Some((a, port)) = self.at {
            self.udp.send_to(a, port, p);
        }
    }

    /// `DISCOVER` when `every` ms have passed, then everything waiting: control messages
    /// update the seat, game traffic goes to `game` with the sender's (slot, epoch) from
    /// its `GAME_FROM` (`None`: verbatim, from a proxy of before or the direct peer).
    pub fn poll(&mut self, now: u32, every: u32, mut game: impl FnMut(Option<(u8, u8)>, &[u8])) {
        if let Some(peer) = self.direct {
            // Ping the other game every `every` ms (it tells them we are here and keeps
            // the NAT mapping open); its pings and game traffic are all we take.
            if self.last_ask.map_or(true, |l| now.wrapping_sub(l) >= every) {
                self.last_ask = Some(now);
                self.udp.send_to(peer.0, peer.1, &discover_packet_flags(discover::SLOTTED));
            }
            while let Some((n, from, port)) = self.udp.recv_any(&mut self.buf) {
                if (from, port) != peer {
                    continue;
                }
                if self.heard.is_none() {
                    log!("Net: [{:.1}s] direct peer {}:{} is there", self.secs(now), ip(from), port);
                    flush();
                    if let Some(h) = self.here.as_mut() {
                        h.status = status::CONNECTED;
                        h.players = 2;
                    }
                }
                self.heard = Some(now);
                let p = &self.buf[..n];
                if matches!(proxy_kind(p), Some(k) if k < kind::PROXY_FIRST) {
                    game(None, p);
                }
            }
            return;
        }
        if self.last_ask.map_or(true, |l| now.wrapping_sub(l) >= every) {
            self.last_ask = Some(now);
            // We speak GAME_TO / GAME_FROM (N players).
            let d = discover_packet_flags(discover::SLOTTED);
            match self.at {
                Some((a, p)) => self.udp.send_to(a, p, &d),
                None => {
                    if self.broadcast {
                        self.udp.send_to([255, 255, 255, 255], PORT, &d);
                        for &b in &self.broadcast_to {
                            self.udp.send_to(b, PORT, &d);
                        }
                    }
                    for &(a, p) in &self.tries {
                        self.udp.send_to(a, p, &d);
                    }
                }
            }
        }
        while let Some((n, from, port)) = self.udp.recv_any(&mut self.buf) {
            if self.at.is_some_and(|at| at != (from, port)) {
                continue;
            }
            let p = &self.buf[..n];
            match proxy_kind(p) {
                Some(kind::GAME_FROM) => {
                    if let (Some((s, e, d)), true) = (parse_game_from(p), self.at.is_some()) {
                        game(Some((s, e)), d);
                    }
                    continue;
                }
                Some(k) if k >= kind::PROXY_FIRST => {}
                Some(_) => {
                    if self.at.is_some() {
                        game(None, p);
                    }
                    continue;
                }
                None => continue,
            }
            let Some(c) = Ctl::parse(p) else { continue };
            if self.at.is_none() && matches!(c, Ctl::ProxyHere(_) | Ctl::Result(_)) {
                log!("Net: [{:.1}s] Ascent Proxy found at {}:{}", self.secs(now), ip(from), port);
                self.at = Some((from, port));
            }
            self.heard = Some(now);
            match c {
                Ctl::ProxyHere(h) => {
                    if self.here.as_ref().map(|o| (o.status, o.slot)) != Some((h.status, h.slot)) {
                        log!("Net: [{:.1}s] proxy status {} slot {} players {} \"{}\"", self.secs(now), h.status, h.slot, h.players, h.session);
                        flush();
                    }
                    self.here = Some(h);
                }
                Ctl::ListReply { hub_ok, games } => {
                    if self.list.as_ref().map(|l| (l.0, l.1.len())) != Some((hub_ok, games.len())) {
                        log!("Net: [{:.1}s] lobby: {} games{}", self.secs(now), games.len(), if hub_ok { "" } else { " (hub unreachable)" });
                    }
                    self.list = Some((hub_ok, games));
                    self.lists += 1;
                }
                Ctl::Result(r) => {
                    log!("Net: [{:.1}s] proxy result {} game {} \"{}\"", self.secs(now), r.code, r.game_id, r.msg);
                    flush();
                    self.result = Some(r);
                }
                Ctl::Roster(r) => {
                    if self.roster_last != r {
                        log!("Net: [{:.1}s] proxy: pilots up in slots {:?}", self.secs(now), r.iter().map(|e| e.0).collect::<Vec<_>>());
                        self.roster_last = r.clone();
                    }
                    self.roster = Some(r);
                    self.rosters += 1;
                }
                Ctl::ConsoleSay(t) => {
                    if self.last_say.as_ref().is_some_and(|(s, at)| *s == t && now.wrapping_sub(*at) < SAY_REPEAT_MS) {
                        continue;
                    }
                    self.last_say = Some((t.clone(), now));
                    self.says.push(t);
                }
                _ => {}
            }
        }
    }

    /// Leaving the multiplayer menus or a game: back to idle at the proxy.
    pub fn cancel(&self) {
        self.send(&Ctl::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::VecDeque;
    use alloc::rc::Rc;
    use core::cell::RefCell;

    type Wire = Rc<RefCell<VecDeque<(Vec<u8>, [u8; 4], u16)>>>;

    /// One end of an in-memory LAN: sends land in the other end's queue, from `me`.
    struct Mem {
        me: ([u8; 4], u16),
        to: Wire,
        from: Wire,
    }

    impl Socket for Mem {
        fn send_to(&self, _a: [u8; 4], _p: u16, p: &[u8]) {
            self.to.borrow_mut().push_back((p.to_vec(), self.me.0, self.me.1));
        }
        fn recv_any(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
            let (p, a, port) = self.from.borrow_mut().pop_front()?;
            buf[..p.len()].copy_from_slice(&p);
            Some((p.len(), a, port))
        }
    }

    #[test]
    fn direct_pair_connects() {
        let (ab, ba): (Wire, Wire) = (Rc::default(), Rc::default());
        let a_addr = ([192, 168, 1, 50], PORT);
        let b_addr = ([192, 168, 1, 20], PORT);
        let (a2, b2) = ((ab.clone(), ba.clone()), (ba.clone(), ab.clone()));
        let open_a = move |_: u16| -> Result<(Box<dyn Socket>, bool), String> { Ok((Box::new(Mem { me: a_addr, to: a2.0.clone(), from: a2.1.clone() }), true)) };
        let open_b = move |_: u16| -> Result<(Box<dyn Socket>, bool), String> { Ok((Box::new(Mem { me: b_addr, to: b2.0.clone(), from: b2.1.clone() }), true)) };
        let mut a = Seat::direct(&open_a, None, b_addr, 0).unwrap();
        let mut b = Seat::direct(&open_b, None, a_addr, 1).unwrap();
        assert_eq!(a.status(), Some(status::HOSTING));
        a.poll(0, ASK_MS, |_, _| {});
        b.poll(0, ASK_MS, |_, _| {});
        a.poll(10, ASK_MS, |_, _| {});
        assert_eq!(a.status(), Some(status::CONNECTED));
        assert_eq!(b.status(), Some(status::CONNECTED));
        // Game traffic passes verbatim; anything from another address is ignored.
        let mut got = Vec::new();
        a.send_raw(&ascent_net::Link::new().build(0, kind::DATA, b"hi"));
        ab.borrow_mut().push_back((ascent_net::Link::new().build(0, kind::DATA, b"x"), [10, 0, 0, 9], PORT));
        b.poll(20, ASK_MS, |from, p| got.push((from, p.len())));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, None);
    }
}
