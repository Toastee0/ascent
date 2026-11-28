//! Hub, proxies and fake games, all on 127.0.0.1: discovery, the join, verbatim
//! forwarding both ways (direct, relayed and local), `ascent_net` Links end to end, and
//! the configless proxy driven purely by the games' control messages (proxyctl).

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use ascent_lobby::game;
use ascent_lobby::hub::{Hub, HubHandle};
use ascent_lobby::proxy::{self, Config, Path, Proxy, ProxyHandle, Role, MAX_SEATS};
use ascent_lobby::{deny, Msg};
use ascent_net::proxyctl::{result, status, Ctl, CtlResult, HostReq, JoinReq};
use ascent_net::netplay::{discover, discover_packet_flags, game_to, parse_game_from};
use ascent_net::{kind, Link};

const LOCAL: &str = "127.0.0.1:0";

fn hub() -> HubHandle {
    Hub::bind(LOCAL).unwrap().spawn()
}

fn proxy(hub: &HubHandle, role: Role, tweak: impl FnOnce(&mut Config)) -> ProxyHandle {
    proxy_to(&hub.addr.to_string(), role, tweak)
}

fn proxy_to(hub: &str, role: Role, tweak: impl FnOnce(&mut Config)) -> ProxyHandle {
    let mut c = Config::new(role);
    c.hub = hub.into();
    c.log = std::env::var("LOBBY_LOG").is_ok();
    c.lan_bind = LOCAL.parse().unwrap();
    c.wan_bind = LOCAL.parse().unwrap();
    c.punch_timeout = Duration::from_millis(600);
    tweak(&mut c);
    Proxy::new(c).unwrap().spawn()
}

fn host_role(password: &str) -> Role {
    Role::Host { name: "toastee".into(), level: 1, mode: ascent_lobby::mode::ANARCHY, slots: 2, password: password.into() }
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A classic machine: one socket, talking only to its proxy.
struct Game {
    sock: UdpSocket,
    proxy: SocketAddr,
}

impl Game {
    fn new(proxy: &ProxyHandle) -> Game {
        let sock = UdpSocket::bind(LOCAL).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        Game { sock, proxy: proxy.lan }
    }

    fn send(&self, p: &[u8]) {
        self.sock.send_to(p, self.proxy).unwrap();
    }

    fn recv(&self) -> Option<Vec<u8>> {
        let mut b = [0u8; 2048];
        self.sock.recv_from(&mut b).ok().map(|(n, _)| b[..n].to_vec())
    }

    /// DISCOVER (an ordinary ascent-net packet of kind 0x40) and the PROXY_HERE answer.
    fn discover(&self) -> (u8, u8, u8, String) {
        for _ in 0..20 {
            self.send(&Link::new().build(0, game::DISCOVER, b""));
            while let Some(p) = self.recv() {
                if let Some(r) = game::parse_proxy_here(&p) {
                    return r;
                }
            }
        }
        panic!("no PROXY_HERE");
    }

    fn addr(&self) -> SocketAddr {
        self.sock.local_addr().unwrap()
    }

    /// Sends `c` every 300 ms (as the game retries) until a reply `pick` takes.
    fn ask<T>(&self, c: &Ctl, mut pick: impl FnMut(Ctl) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            self.send(&c.packet());
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(300) {
                if let Some(r) = self.recv().and_then(|p| Ctl::parse(&p)).and_then(&mut pick) {
                    return r;
                }
            }
        }
        panic!("no answer to {c:?}");
    }

    fn result(&self, c: &Ctl) -> CtlResult {
        self.ask(c, |r| match r {
            Ctl::Result(r) => Some(r),
            _ => None,
        })
    }

    fn list(&self) -> (bool, Vec<ascent_net::proxyctl::ListedGame>) {
        self.ask(&Ctl::ListReq, |r| match r {
            Ctl::ListReply { hub_ok, games } => Some((hub_ok, games)),
            _ => None,
        })
    }

    /// DISCOVERs (the menus' keepalive) until the status is `want`.
    fn wait_status(&self, want: u8) -> (u8, u8, u8, String) {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let h = self.discover();
            if h.0 == want {
                return h;
            }
            assert!(Instant::now() < end, "status {} never became {want}", h.0);
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn host(&self, name: &str, password: &str) -> CtlResult {
        self.result(&Ctl::HostReq(HostReq { slots: 2, mode: 0, level: 1, name: name.into(), password: password.into() }))
    }

    fn join(&self, id: u32, password: &str) -> CtlResult {
        self.result(&Ctl::JoinReq(JoinReq { game_id: id, pilot: "pilot".into(), password: password.into() }))
    }
}

fn idle(hub: &HubHandle) -> ProxyHandle {
    proxy(hub, Role::Idle, |_| {})
}

/// Every datagram arrives byte for byte, both ways (resending covers the start-up race
/// where the far game hasn't announced itself to its proxy yet).
fn assert_verbatim(a: &Game, b: &Game) {
    for (from, to, tag) in [(a, b, 0xA0u8), (b, a, 0xB0)] {
        for i in 0..5u8 {
            // Header with the game's magic, then bytes the proxy must not interpret.
            let mut p = vec![0xCE, 0xA5, kind::DATA, i, tag, 0xFF, 0x00, 0x40, 0x41];
            p.extend((0..=255u8).cycle().skip(usize::from(i)).take(100 + usize::from(i) * 50));
            let mut got = None;
            for _ in 0..30 {
                from.send(&p);
                if let Some(r) = to.recv() {
                    got = Some(r);
                    break;
                }
            }
            assert_eq!(got.as_deref(), Some(&p[..]), "datagram {i} (tag {tag:#x}) changed or lost");
            while to.recv().is_some() {}
        }
    }
}

/// Two Links talking end to end through both proxies: states and reliable events pass.
fn assert_links(a: &Game, b: &Game) {
    let (mut la, mut lb) = (Link::new(), Link::new());
    let (mut got_a, mut got_b) = (Vec::new(), Vec::new());
    for e in 0..10u8 {
        la.queue(&[e]);
        lb.queue(&[100 + e]);
    }
    let t0 = Instant::now();
    while (got_a.len() < 10 || got_b.len() < 10) && t0.elapsed() < Duration::from_secs(10) {
        let now = t0.elapsed().as_millis() as u32;
        a.send(&la.build(now, kind::DATA, b"ship a"));
        b.send(&lb.build(now, kind::DATA, b"ship b"));
        for (g, l, got) in [(a, &mut la, &mut got_a), (b, &mut lb, &mut got_b)] {
            while let Some(p) = g.recv() {
                if let Some(r) = l.receive(now, &p) {
                    got.extend(r.events.into_iter().map(|e| e[0]));
                }
            }
        }
    }
    assert_eq!(got_b, (0..10).collect::<Vec<_>>());
    assert_eq!(got_a, (100..110).collect::<Vec<_>>());
}

#[test]
fn host_join_and_forward_direct() {
    let hub = hub();
    let host = proxy(&hub, host_role(" Taco "), |_| {});
    wait("the hub to list the game", || host.seat(0).game_id.is_some());
    let id = host.seat(0).game_id.unwrap();

    let a = Game::new(&host);
    assert_eq!(a.discover(), (status::HOSTING, 0, 1, "toastee".into()));

    // LIST shows the game, locked, with no addresses anywhere in the reply.
    let games = proxy::list(&hub.addr.to_string(), LOCAL.parse().unwrap(), Duration::from_secs(5)).unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!((games[0].id, games[0].players, games[0].locked, games[0].name.as_str()), (id, 1, true, "toastee"));

    // A wrong password ends the joiner.
    let bad = proxy(&hub, Role::Join { game_id: id, password: "burrito".into() }, |_| {});
    wait("the wrong password to be refused", || bad.status().failed.is_some());
    assert!(bad.status().failed.unwrap().contains("wrong password"));
    bad.stop();

    // Case and surrounding spaces don't matter.
    let join = proxy(&hub, Role::Join { game_id: id, password: "tACO".into() }, |_| {});
    let b = Game::new(&join);
    assert!([status::JOINING, status::CONNECTED].contains(&b.discover().0));
    wait("both proxies direct", || {
        matches!(host.seat(0).path, Path::Direct(_)) && matches!(join.seat(0).path, Path::Direct(_))
    });
    assert_eq!(a.discover(), (status::CONNECTED, 0, 2, "toastee".into()));
    assert_eq!(b.discover(), (status::CONNECTED, 1, 2, "toastee".into()));
    assert_eq!(proxy::list(&hub.addr.to_string(), LOCAL.parse().unwrap(), Duration::from_secs(5)).unwrap()[0].players, 2);

    assert_verbatim(&a, &b);
    assert_links(&a, &b);
    assert!(host.seat(0).to_peer > 0 && join.seat(0).to_game > 0);
}

#[test]
fn relay_fallback_when_punching_fails() {
    let hub = hub();
    let host = proxy(&hub, host_role(""), |_| {});
    wait("the game listed", || host.seat(0).game_id.is_some());
    let id = host.seat(0).game_id.unwrap();
    // The joiner sits behind a "NAT" that lets nothing direct through, either way.
    let join = proxy(&hub, Role::Join { game_id: id, password: String::new() }, |c| c.no_direct = true);
    let (a, b) = (Game::new(&host), Game::new(&join));
    a.discover();
    b.discover();
    wait("both relaying", || host.seat(0).path == Path::Relay && join.seat(0).path == Path::Relay);
    assert_eq!(b.discover(), (status::CONNECTED, 1, 2, "toastee".into()));
    assert_verbatim(&a, &b);
    assert_links(&a, &b);
}

#[test]
fn forced_relay_is_followed_by_the_other_side() {
    let hub = hub();
    let host = proxy(&hub, host_role(""), |c| c.punch_timeout = Duration::from_secs(60));
    wait("the game listed", || host.seat(0).game_id.is_some());
    let id = host.seat(0).game_id.unwrap();
    let join = proxy(&hub, Role::Join { game_id: id, password: String::new() }, |c| c.relay_only = true);
    let (a, b) = (Game::new(&host), Game::new(&join));
    a.discover();
    b.discover();
    wait("the joiner on the relay", || join.seat(0).path == Path::Relay);
    // The joiner's first relayed packet (keepalive or game) moves the host to the relay
    // long before its own 60 s punch timeout.
    wait("the host to follow onto the relay", || host.seat(0).path == Path::Relay);
    assert_verbatim(&a, &b);
}

#[test]
fn direct_peer_without_a_hub() {
    let free = || UdpSocket::bind(LOCAL).unwrap().local_addr().unwrap();
    let (wa, wb) = (free(), free());
    let mk = |me: SocketAddr, other: SocketAddr, host: bool| {
        let mut c = Config::new(Role::Peer { addr: other, host, name: "lan party".into() });
        c.lan_bind = LOCAL.parse().unwrap();
        c.wan_bind = me;
        Proxy::new(c).unwrap().spawn()
    };
    let (pa, pb) = (mk(wa, wb, true), mk(wb, wa, false));
    wait("punches answered", || matches!(pa.seat(0).path, Path::Direct(_)) && matches!(pb.seat(0).path, Path::Direct(_)));
    let (a, b) = (Game::new(&pa), Game::new(&pb));
    assert_eq!(a.discover(), (status::CONNECTED, 0, 2, "lan party".into()));
    assert_eq!(b.discover(), (status::CONNECTED, 1, 2, "lan party".into()));
    assert_verbatim(&a, &b);
}

#[test]
fn wrong_passwords_are_rate_limited_per_source() {
    let hub = hub();
    let host = proxy(&hub, host_role("taco"), |_| {});
    wait("the game listed", || host.seat(0).game_id.is_some());
    let id = host.seat(0).game_id.unwrap();
    let s = UdpSocket::bind(LOCAL).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let lan = "127.0.0.1:1".parse().unwrap();
    let try_join = |pw: &str| {
        s.send_to(&Msg::Join { game_id: id, password: pw.into(), player: "x".into(), lan }.encode(), hub.addr).unwrap();
        let mut b = [0u8; 600];
        let (n, _) = s.recv_from(&mut b).unwrap();
        Msg::decode(&b[..n]).unwrap()
    };
    for _ in 0..ascent_lobby::hub::MAX_FAILS {
        assert_eq!(try_join("nope"), Msg::JoinDenied { game_id: id, reason: deny::BAD_PASSWORD });
    }
    // Now even the right password is turned away from this address.
    assert_eq!(try_join("taco"), Msg::JoinDenied { game_id: id, reason: deny::RATE_LIMITED });
    assert_eq!(try_join("nope"), Msg::JoinDenied { game_id: id, reason: deny::RATE_LIMITED });
}

/// The configless proxy, driven only by control messages: list, host with a password,
/// idempotent repeats, a wrong then a right password, connected, game traffic verbatim,
/// CANCEL back to idle.
#[test]
fn configless_list_host_join_cancel() {
    let hub = hub();
    let (pa, pb) = (idle(&hub), idle(&hub));
    let (a, b) = (Game::new(&pa), Game::new(&pb));
    assert_eq!(a.discover(), (status::IDLE, 255, 0, String::new()));
    assert_eq!(a.list(), (true, vec![]));

    let r = a.host("toastee", " Taco ");
    assert_eq!((r.code, r.game_id > 0), (result::OK, true), "{r:?}");
    let id = r.game_id;
    assert_eq!(a.wait_status(status::HOSTING), (status::HOSTING, 0, 1, "toastee".into()));
    // The game resends until it sees the answer: the same game, the same answer.
    assert_eq!(a.host("toastee", " Taco ").game_id, id);

    let (ok, games) = b.list();
    assert!(ok);
    assert_eq!(games.len(), 1);
    assert_eq!((games[0].id, games[0].players, games[0].locked, games[0].name.as_str()), (id, 1, true, "toastee"));

    let r = b.join(id, "burrito");
    assert_eq!((r.code, r.game_id), (result::WRONG_PASSWORD, id), "{r:?}");
    // A repeat is answered from memory, not tried again (the hub counts wrong passwords).
    assert_eq!(b.join(id, "burrito").code, result::WRONG_PASSWORD);
    assert_eq!(b.discover().0, status::IDLE);
    assert_eq!(b.join(id, "tACO").code, result::OK);
    assert_eq!(b.wait_status(status::CONNECTED), (status::CONNECTED, 1, 2, "toastee".into()));
    assert_eq!(a.wait_status(status::CONNECTED), (status::CONNECTED, 0, 2, "toastee".into()));
    assert!(matches!(pa.seat(0).path, Path::Direct(_)));
    // A repeated JOIN_REQ for the game it's in gets the same answer.
    assert_eq!(b.join(id, "tACO").code, result::OK);

    assert_verbatim(&a, &b);
    assert_links(&a, &b);

    // CANCEL: idle at once, answered with PROXY_HERE.
    let h = a.ask(&Ctl::Cancel, |r| match r {
        Ctl::ProxyHere(h) => Some(h),
        _ => None,
    });
    assert_eq!(h.status, status::IDLE);
    assert_eq!(a.discover().0, status::IDLE);
    pa.stop();
    pb.stop();
}

/// Eight game machines get seats; a ninth is told the proxy is busy.
#[test]
fn ninth_machine_is_busy() {
    let hub = hub();
    let p = idle(&hub);
    let games: Vec<Game> = (0..MAX_SEATS).map(|_| Game::new(&p)).collect();
    for g in &games {
        assert_eq!(g.discover().0, status::IDLE);
    }
    wait("every seat taken", || p.status().seats.len() == MAX_SEATS);
    let extra = Game::new(&p);
    let r = extra.result(&Ctl::Discover);
    assert_eq!(r.code, result::BUSY);
    assert_eq!(extra.result(&Ctl::ListReq).code, result::BUSY);
    p.stop();
}

/// No hub: the idle status turns to "hub unreachable", LIST answers "no hub", HOST fails.
#[test]
fn hub_unreachable() {
    // Something on the port that never answers.
    let silent = UdpSocket::bind(LOCAL).unwrap();
    let p = proxy_to(&silent.local_addr().unwrap().to_string(), Role::Idle, |_| {});
    let g = Game::new(&p);
    assert_eq!(g.discover().0, status::IDLE);
    let t = Instant::now();
    assert_eq!(g.list(), (false, vec![]));
    assert!(t.elapsed() >= Duration::from_millis(1500), "LIST_REPLY came too soon: {:?}", t.elapsed());
    g.wait_status(status::HUB_UNREACHABLE);
    let r = g.host("lonely", "");
    assert_eq!(r.code, result::HUB_UNREACHABLE, "{r:?}");
    assert_eq!(g.discover().0, status::HUB_UNREACHABLE);
    p.stop();
}

/// Two machines behind one proxy, each in its own game with a remote player.
#[test]
fn two_seats_in_two_sessions() {
    let hub = hub();
    let (p, r1, r2) = (idle(&hub), idle(&hub), idle(&hub));
    let (a, b) = (Game::new(&p), Game::new(&p));
    let (c, d) = (Game::new(&r1), Game::new(&r2));
    let ida = a.host("a's game", "").game_id;
    let idd = d.host("d's game", "pw").game_id;
    assert_ne!(ida, idd);
    assert_eq!(c.join(ida, "").code, result::OK);
    assert_eq!(b.join(idd, "PW").code, result::OK);
    for g in [&a, &b, &c, &d] {
        g.wait_status(status::CONNECTED);
    }
    let (sa, sb) = (p.seat_of(a.addr()).unwrap(), p.seat_of(b.addr()).unwrap());
    assert_ne!(sa.index, sb.index);
    assert_ne!(sa.wan, sb.wan, "each seat has its own internet socket");
    assert_eq!((sa.slot, sb.slot, sa.game_id, sb.game_id), (0, 1, Some(ida), Some(idd)));
    assert_verbatim(&a, &c);
    assert_verbatim(&d, &b);
    // Nothing crossed between the sessions.
    for g in [&a, &b, &c, &d] {
        while let Some(p) = g.recv() {
            assert!(Ctl::parse(&p).is_some(), "stray game datagram");
        }
    }
    assert_links(&b, &d);
}

/// Host and joiner behind the same proxy: their traffic goes LAN to LAN.
#[test]
fn same_proxy_same_game_routes_locally() {
    let hub = hub();
    let p = idle(&hub);
    let (a, b) = (Game::new(&p), Game::new(&p));
    let id = a.host("lan party", "").game_id;
    assert_eq!(b.join(id, "").code, result::OK);
    a.wait_status(status::CONNECTED);
    assert_eq!(b.wait_status(status::CONNECTED), (status::CONNECTED, 1, 2, "lan party".into()));
    let (sa, sb) = (p.seat_of(a.addr()).unwrap(), p.seat_of(b.addr()).unwrap());
    assert_eq!((sa.path, sb.path), (Path::Local(sb.index), Path::Local(sa.index)));
    assert_verbatim(&a, &b);
    assert_links(&a, &b);
    // One side leaves: the other seat's session ends too.
    a.ask(&Ctl::Cancel, |r| matches!(r, Ctl::ProxyHere(_)).then_some(()));
    b.wait_status(status::IDLE);
}

/// A line typed at the proxy's console reaches the game as CONSOLE_SAY until echoed.
#[test]
fn console_say_until_echoed() {
    let hub = hub();
    let p = idle(&hub);
    let g = Game::new(&p);
    g.discover();
    p.commands.send(proxy::Command::Say("gg".into())).unwrap();
    let mut got = 0;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        if let Some(Ctl::ConsoleSay(t)) = g.recv().and_then(|p| Ctl::parse(&p)) {
            assert_eq!(t, "gg");
            got += 1;
        }
    }
    assert_eq!(got, 3, "three tries without an echo");
    p.commands.send(proxy::Command::Say("again".into())).unwrap();
    let t = g.ask(&Ctl::Discover, |r| match r {
        Ctl::ConsoleSay(t) => Some(t),
        _ => None,
    });
    assert_eq!(t, "again");
    g.send(&Ctl::ChatEcho { from: "pilot".into(), text: "again".into() }.packet());
    let end = Instant::now() + Duration::from_millis(900);
    while Instant::now() < end {
        assert!(!matches!(g.recv().and_then(|p| Ctl::parse(&p)), Some(Ctl::ConsoleSay(_))), "resent after the echo");
    }
    assert!(p.log.recent(50).iter().any(|l| l.contains("chat <pilot> again")));
}

// ---------------------------------------------------------------- N players

/// A game of the N-player kind: its DISCOVER says it speaks GAME_TO / GAME_FROM.
fn slotted(p: &ProxyHandle) -> Game {
    let g = Game::new(p);
    g.send(&discover_packet_flags(discover::SLOTTED));
    g
}

impl Game {
    fn host_n(&self, name: &str, slots: u8) -> CtlResult {
        self.result(&Ctl::HostReq(HostReq { slots, mode: 0, level: 1, name: name.into(), password: String::new() }))
    }

    /// DISCOVER (slotted) until the proxy says connected with `players` and the ROSTER
    /// lists the others: (our slot, the roster).
    fn wait_players(&self, players: u8) -> (u8, Vec<(u8, u8)>) {
        let end = Instant::now() + Duration::from_secs(15);
        let (mut here, mut roster) = (None, None);
        loop {
            self.send(&discover_packet_flags(discover::SLOTTED));
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(150) {
                match self.recv().and_then(|p| Ctl::parse(&p)) {
                    Some(Ctl::ProxyHere(h)) => here = Some(h),
                    Some(Ctl::Roster(r)) => roster = Some(r),
                    _ => {}
                }
            }
            if let (Some(h), Some(r)) = (&here, &roster) {
                if h.status == status::CONNECTED && h.players == players && r.len() + 1 == usize::from(players) {
                    return (h.slot, r.clone());
                }
            }
            assert!(Instant::now() < end, "never {players} players: {here:?} {roster:?}");
        }
    }
}

/// Every slotted game sends a tagged datagram to every other slot; each arrives as
/// GAME_FROM with the sender's slot, byte for byte.
fn assert_routed(games: &[(&Game, u8)]) {
    for &(from, fs) in games {
        for &(to, ts) in games {
            if fs == ts {
                continue;
            }
            let mut d = vec![0xCE, 0xA5, kind::DATA, fs, ts, 0xFF, 0x00, 0x4B, 0x4A];
            d.extend((0..=255u8).cycle().skip(usize::from(fs) * 7 + usize::from(ts)).take(300));
            let mut got = None;
            for _ in 0..30 {
                from.send(&game_to(ts, &d));
                let t = Instant::now();
                while got.is_none() && t.elapsed() < Duration::from_millis(200) {
                    if let Some(p) = to.recv() {
                        if let Some((s, _, g)) = parse_game_from(&p) {
                            if g == &d[..] {
                                got = Some(s);
                            }
                        }
                    }
                }
                if got.is_some() {
                    break;
                }
            }
            assert_eq!(got, Some(fs), "slot {fs} -> slot {ts} lost or mislabelled");
            while to.recv().is_some() {}
        }
    }
}

/// A Link per pair, end to end through GAME_TO / GAME_FROM: every game gets every
/// other's ten events, in order.
fn assert_links_n(games: &[(&Game, u8)]) {
    use std::collections::HashMap;
    let mut links: HashMap<(u8, u8), Link> = HashMap::new();
    let mut got: HashMap<(u8, u8), Vec<u8>> = HashMap::new();
    for &(_, a) in games {
        for &(_, b) in games {
            if a != b {
                let mut l = Link::new();
                for e in 0..10u8 {
                    l.queue(&[a * 16 + e]);
                }
                links.insert((a, b), l);
            }
        }
    }
    let want = |a: u8| (0..10u8).map(|e| a * 16 + e).collect::<Vec<_>>();
    let done = |got: &HashMap<(u8, u8), Vec<u8>>| games.iter().all(|&(_, a)| games.iter().all(|&(_, b)| a == b || got.get(&(a, b)).is_some_and(|v| *v == want(b))));
    let t0 = Instant::now();
    while !done(&got) && t0.elapsed() < Duration::from_secs(15) {
        let now = t0.elapsed().as_millis() as u32;
        for &(g, a) in games {
            for &(_, b) in games {
                if a != b {
                    let p = links.get_mut(&(a, b)).unwrap().build(now, kind::DATA, b"ship");
                    g.send(&game_to(b, &p));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
        for &(g, a) in games {
            while let Some(p) = g.recv() {
                if let Some((from, _, d)) = parse_game_from(&p) {
                    if let Some(r) = links.get_mut(&(a, from)).and_then(|l| l.receive(now, d)) {
                        got.entry((a, from)).or_default().extend(r.events.into_iter().map(|e| e[0]));
                    }
                }
            }
        }
    }
    assert!(done(&got), "{got:?}");
}

type PeerMap = std::collections::HashMap<(u8, u8), (u32, std::net::SocketAddrV4)>;

/// The hub alone, with plain sockets as four proxies: slots 0-3 in join order, a PEER
/// each way for every pair with one token per pair, the listing's count, "full", a
/// relay between two members, a member leaving whose slot the next joiner gets, and the
/// host leaving closing the game.
#[test]
fn hub_four_members_slots_peers_and_reuse() {
    use std::collections::HashSet;
    use std::net::SocketAddrV4;
    let hub = hub();
    let mk = || {
        let s = UdpSocket::bind(LOCAL).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(30))).unwrap();
        s
    };
    let ep = |s: &UdpSocket| match s.local_addr().unwrap() {
        SocketAddr::V4(a) => a,
        _ => unreachable!(),
    };
    let tell = |s: &UdpSocket, m: Msg| {
        s.send_to(&m.encode(), hub.addr).unwrap();
    };
    let read = |s: &UdpSocket| -> Vec<Msg> {
        let mut v = Vec::new();
        let mut b = [0u8; 2048];
        while let Ok((n, _)) = s.recv_from(&mut b) {
            v.extend(Msg::decode(&b[..n]));
        }
        v
    };
    // (receiver's slot, other's slot) -> (token, other's public endpoint)
    let take = |slot: u8, msgs: Vec<Msg>, peers: &mut PeerMap| {
        for m in msgs {
            if let Msg::Peer { slot: s, peer_slot, slots, token, public, .. } = m {
                assert_eq!((s, slots), (slot, 4));
                peers.insert((s, peer_slot), (token, public));
            }
        }
    };
    let host = mk();
    tell(&host, Msg::Host { name: "four".into(), level: 1, mode: 0, slots: 4, password: String::new(), lan: ep(&host) });
    let id = (0..50)
        .find_map(|_| read(&host).into_iter().find_map(|m| if let Msg::Hosted { game_id } = m { Some(game_id) } else { None }))
        .expect("HOSTED");
    let listed = || {
        let games = proxy::list(&hub.addr.to_string(), LOCAL.parse().unwrap(), Duration::from_secs(5)).unwrap();
        games.first().map(|g| (g.players, g.slots))
    };
    // Each join: the host is asked, accepts, and the PEERs go round.
    let join = |j: &UdpSocket, others: &[(&UdpSocket, u8)], peers: &mut PeerMap| -> u8 {
        tell(j, Msg::Join { game_id: id, password: String::new(), player: "p".into(), lan: ep(j) });
        let token = (0..50)
            .find_map(|_| read(&host).into_iter().find_map(|m| if let Msg::Ask { token, .. } = m { Some(token) } else { None }))
            .expect("ASK");
        tell(&host, Msg::Accept { game_id: id, token, accept: true });
        std::thread::sleep(Duration::from_millis(150));
        let mine = read(j);
        let slot = mine.iter().find_map(|m| if let Msg::Peer { slot, .. } = m { Some(*slot) } else { None }).expect("PEER to the joiner");
        take(slot, mine, peers);
        for &(s, sl) in others {
            take(sl, read(s), peers);
        }
        slot
    };
    let mut peers = PeerMap::new();
    let (j1, j2, j3) = (mk(), mk(), mk());
    let s1 = join(&j1, &[(&host, 0)], &mut peers);
    let s2 = join(&j2, &[(&host, 0), (&j1, s1)], &mut peers);
    let s3 = join(&j3, &[(&host, 0), (&j1, s1), (&j2, s2)], &mut peers);
    assert_eq!((s1, s2, s3), (1, 2, 3), "slots in join order");
    let socks: [(&UdpSocket, u8); 4] = [(&host, 0), (&j1, 1), (&j2, 2), (&j3, 3)];
    let mut tokens = HashSet::new();
    for &(a, sa) in &socks {
        for &(b, sb) in &socks {
            if sa < sb {
                let (ta, pa): (u32, SocketAddrV4) = peers[&(sa, sb)];
                let (tb, pb) = peers[&(sb, sa)];
                assert_eq!(ta, tb, "one token for the pair {sa}-{sb}");
                assert_eq!((pa, pb), (ep(b), ep(a)), "endpoints for {sa}-{sb}");
                tokens.insert(ta);
            }
        }
    }
    assert_eq!(tokens.len(), 6, "a token per pair");
    assert_eq!(listed(), Some((4, 4)));
    // Full.
    let j4 = mk();
    tell(&j4, Msg::Join { game_id: id, password: String::new(), player: "late".into(), lan: ep(&j4) });
    let denied = (0..50).find_map(|_| read(&j4).into_iter().find_map(|m| if let Msg::JoinDenied { reason, .. } = m { Some(reason) } else { None }));
    assert_eq!(denied, Some(deny::FULL));
    // A relay between two members, by their pair's token.
    let t13 = peers[&(1, 3)].0;
    tell(&j1, Msg::Relay { token: t13, data: b"hello 3".to_vec() });
    let relayed = (0..50).find_map(|_| read(&j3).into_iter().find_map(|m| if let Msg::Relay { token, data } = m { Some((token, data)) } else { None }));
    assert_eq!(relayed, Some((t13, b"hello 3".to_vec())));
    // Slot 2 leaves; the next joiner gets slot 2, and everyone hears of it with new tokens.
    tell(&j2, Msg::Leave { game_id: id });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(listed(), Some((3, 4)));
    let old: Vec<u32> = [0u8, 1, 3].iter().map(|&s| peers[&(s, 2)].0).collect();
    let s4 = join(&j4, &[(&host, 0), (&j1, 1), (&j3, 3)], &mut peers);
    assert_eq!(s4, 2, "the freed slot is reused");
    for s in [0u8, 1, 3] {
        let (t, public) = peers[&(s, 2)];
        assert_eq!(public, ep(&j4), "slot {s} told where the new slot 2 is");
        assert!(!old.contains(&t), "a new token for {s}-2");
        assert_eq!(peers[&(2, s)].0, t);
    }
    assert_eq!(listed(), Some((4, 4)));
    // The host leaving closes the game.
    tell(&host, Msg::Leave { game_id: id });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(listed(), None);
}

/// Four players through two proxies: three machines behind one (the host and two
/// joiners, routed to each other on the LAN) and one behind the other (direct to all
/// three). Slots, PROXY_HERE players, ROSTER, every datagram routed by slot, a Link per
/// pair; then one leaves (its BYE ends its peers everywhere) and a newcomer takes its
/// slot with a new epoch.
#[test]
fn four_players_two_proxies_local_and_direct() {
    let hub = hub();
    let (p, r) = (idle(&hub), idle(&hub));
    let (a, b, c, d) = (slotted(&p), slotted(&p), slotted(&r), slotted(&p));
    let id = a.host_n("four", 4).game_id;
    for g in [&b, &c, &d] {
        assert_eq!(g.join(id, "").code, result::OK);
    }
    let all = [&a, &b, &c, &d];
    let slots: Vec<u8> = all.iter().map(|g| g.wait_players(4).0).collect();
    assert_eq!(slots[0], 0);
    let mut sorted = slots.clone();
    sorted.sort();
    assert_eq!(sorted, vec![0, 1, 2, 3]);
    for (g, &s) in all.iter().zip(&slots) {
        let (_, roster) = g.wait_players(4);
        assert_eq!(roster.iter().map(|e| e.0).collect::<Vec<_>>(), (0..4).filter(|&x| x != s).collect::<Vec<_>>());
    }
    // Paths: local among a, b, d (one proxy), direct to and from c.
    let (sa, sb, sd) = (p.seat_of(a.addr()).unwrap(), p.seat_of(b.addr()).unwrap(), p.seat_of(d.addr()).unwrap());
    let sc = r.seat_of(c.addr()).unwrap();
    let path_to = |st: &proxy::SeatStatus, slot: u8| st.peers.iter().find(|e| e.0 == slot).map(|e| e.1).unwrap();
    assert_eq!(path_to(&sa, slots[1]), Path::Local(sb.index));
    assert_eq!(path_to(&sa, slots[3]), Path::Local(sd.index));
    assert_eq!(path_to(&sb, slots[3]), Path::Local(sd.index));
    for st in [&sa, &sb, &sd] {
        assert!(matches!(path_to(st, slots[2]), Path::Direct(_)), "{st:?}");
    }
    assert!(sc.peers.iter().all(|e| matches!(e.1, Path::Direct(_))), "{sc:?}");
    assert_eq!((sc.peers.len(), sc.slots), (3, 4));
    let games: Vec<(&Game, u8)> = all.iter().copied().zip(slots.iter().copied()).collect();
    assert_routed(&games);
    assert_links_n(&games);

    // b leaves (CANCEL: the proxy says BYE for it): three players, everywhere.
    let gone = slots[1];
    let old_epochs: Vec<u8> = [&a, &c, &d].iter().map(|g| g.wait_players(4).1.iter().find(|e| e.0 == gone).unwrap().1).collect();
    b.ask(&Ctl::Cancel, |m| matches!(m, Ctl::ProxyHere(_)).then_some(()));
    for g in [&a, &c, &d] {
        let (_, roster) = g.wait_players(3);
        assert!(roster.iter().all(|e| e.0 != gone));
    }
    // A newcomer behind the far proxy takes the free slot; the others see a new epoch.
    let e = slotted(&r);
    assert_eq!(e.join(id, "").code, result::OK);
    let (se, _) = e.wait_players(4);
    assert_eq!(se, gone, "the freed slot is reused");
    for (g, old) in [&a, &c, &d].iter().zip(old_epochs) {
        let (_, roster) = g.wait_players(4);
        let now = roster.iter().find(|x| x.0 == gone).unwrap().1;
        assert_ne!(now, old, "a new pilot in slot {gone} gets a new epoch");
    }
    let games: Vec<(&Game, u8)> = vec![(&a, slots[0]), (&c, slots[2]), (&d, slots[3]), (&e, se)];
    assert_routed(&games);
}

/// Three players on three proxies, one of them behind a "NAT" that lets nothing direct
/// through: it relays to both others through the hub (a pair token each), while those
/// two talk directly.
#[test]
fn three_players_one_relayed() {
    let hub = hub();
    let (p1, p2) = (idle(&hub), idle(&hub));
    let p3 = proxy(&hub, Role::Idle, |c| c.no_direct = true);
    let (a, b, c) = (slotted(&p1), slotted(&p2), slotted(&p3));
    let id = a.host_n("three", 3).game_id;
    assert_eq!(b.join(id, "").code, result::OK);
    assert_eq!(c.join(id, "").code, result::OK);
    let slots: Vec<u8> = [&a, &b, &c].iter().map(|g| g.wait_players(3).0).collect();
    let sc = p3.seat_of(c.addr()).unwrap();
    assert!(sc.peers.iter().all(|e| e.1 == Path::Relay), "{sc:?}");
    let sa = p1.seat_of(a.addr()).unwrap();
    assert!(sa.peers.iter().any(|e| e.0 == slots[1] && matches!(e.1, Path::Direct(_))), "{sa:?}");
    assert!(sa.peers.iter().any(|e| e.0 == slots[2] && e.1 == Path::Relay), "{sa:?}");
    let games = vec![(&a, slots[0]), (&b, slots[1]), (&c, slots[2])];
    assert_routed(&games);
    assert_links_n(&games);
}
