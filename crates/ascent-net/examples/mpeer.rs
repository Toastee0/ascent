//! A stand-in for both the Ascent Proxy and the other player, for trying
//! `ASCENT95 /play /net /proxy:<this PC>` without a proxy or a second machine.
//!
//! ```text
//! cargo run -p ascent-net --example mpeer -- [--bind 31595] [--slot 0] [--wait 3]
//!     [--delay 2] [--fire 3] [--name mpeer] [--session "mpeer test"] [--secs 0]
//!     [--once] [--log MPEER.TXT] [--proxy IP:PORT]
//! ```
//! As the proxy it answers `DISCOVER` with `PROXY_HERE`: "waiting" for `--wait` seconds
//! after the game first asks, then "connected", the game being player `--slot` of 2.
//! As the other player it runs the game's `Netplay` link back to it:
//! - its ship replays the game's own ship `--delay` seconds late (always somewhere
//!   valid in the level: a wingman on your tail), at 20 Hz;
//! - it fires a laser along its heading every `--fire` seconds, says hello in chat, and
//!   when the game reports enough damage to it, dies (`Death`, `Score`) and respawns 3 s
//!   later at its start;
//! - it prints every event and state count from the game and the link's numbers.
//!
//! `--proxy IP:PORT`: only the other player, behind a real Ascent Proxy (as a game would
//! be): it asks that proxy every 500 ms until the status is connected and plays the slot
//! the proxy gives it, its packets going through the proxy.
//!
//! When the game says BYE it prints the summary and waits for the next game (`--once`:
//! exits). `--secs N` sends BYE itself after N seconds of play.

use std::collections::VecDeque;
use std::io::Write;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use ascent_engine::net::{NetEvent, ShipState, ship_flags};
use ascent_net::netplay::{discover_packet, proxy_kind, status, Netplay, ProxyHere};
use ascent_net::kind;

struct Game {
    addr: SocketAddr,
    first_ask: u32,
    np: Option<Netplay>,
    /// The game's states as they arrived: (our clock, state).
    trail: VecDeque<(u32, ShipState)>,
    states: u32,
    last_fire: u32,
    shot_id: u16,
    shields: f32,
    dead_since: Option<u32>,
    kills: i16,
    deaths: i16,
    connected_at: Option<u32>,
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let num = |k: &str, d: u32| opt(k).map_or(d, |v| v.parse().unwrap_or_else(|_| panic!("{k} wants a number")));
    let bind = num("--bind", u32::from(ascent_net::PORT)) as u16;
    let mut slot = num("--slot", 0).min(1) as u8;
    let mut peer_slot = 1 - slot;
    let proxy: Option<SocketAddr> = opt("--proxy").map(|p| p.parse().expect("--proxy IP:PORT"));
    let mut last_ask = 0u32;
    let wait_ms = num("--wait", 3) * 1000;
    let delay_ms = num("--delay", 2) * 1000;
    let fire_ms = num("--fire", 3) * 1000;
    let secs = num("--secs", 0);
    let once = a.iter().any(|x| x == "--once");
    let name = opt("--name").unwrap_or_else(|| "mpeer".into());
    let session = opt("--session").unwrap_or_else(|| "mpeer test".into());
    let log_path = opt("--log").unwrap_or_else(|| "MPEER.TXT".into());

    let sock = UdpSocket::bind(("0.0.0.0", bind)).expect("bind");
    sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let mut log = std::fs::File::create(&log_path).expect("log file");
    let t0 = Instant::now();
    let now = || t0.elapsed().as_millis() as u32;
    let mut emit = |l: String| {
        println!("{l}");
        writeln!(log, "{l}").ok();
    };
    emit(match proxy {
        Some(px) => format!("mpeer: player on UDP {bind}, behind the proxy at {px}"),
        None => format!(
            "mpeer: proxy + player {} on UDP {bind}; the game will be player {}; connects {} s after its first DISCOVER",
            peer_slot + 1,
            slot + 1,
            wait_ms / 1000
        ),
    });
    let mut game: Option<Game> = None;
    let mut buf = [0u8; 2048];
    let new_game = |addr, t| Game {
        addr,
        first_ask: t,
        np: None,
        trail: VecDeque::new(),
        states: 0,
        last_fire: t,
        shot_id: 0,
        shields: 100.0,
        dead_since: None,
        kills: 0,
        deaths: 0,
        connected_at: None,
    };
    loop {
        let t = now();
        if let Some(px) = proxy {
            // Behind a real proxy: ask it until it has connected us (and now and then after).
            let g = game.get_or_insert_with(|| new_game(px, t));
            let every = if g.np.is_some() { 3000 } else { 500 };
            if t.wrapping_sub(last_ask) >= every {
                last_ask = t;
                let _ = sock.send_to(&discover_packet(), px);
            }
        }
        // ---- in
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            let p = &buf[..n];
            match proxy_kind(p) {
                Some(kind::PROXY_HERE) if proxy == Some(from) => {
                    let Some(h) = ProxyHere::parse(p) else { continue };
                    let g = game.as_mut().unwrap();
                    if h.status == status::CONNECTED && g.np.is_none() && h.slot < 2 {
                        peer_slot = h.slot;
                        slot = 1 - h.slot;
                        emit(format!("{:7.1}s  proxy {from}: connected, session \"{}\", we are player {}", t as f32 / 1000.0, h.session, peer_slot + 1));
                        let mut np = Netplay::new(&name, t);
                        let mut e = Vec::new();
                        NetEvent::Chat { text: format!("hello from {name}") }.encode(&mut e);
                        np.send_event(&e);
                        g.np = Some(np);
                        g.connected_at = Some(t);
                    } else if g.np.is_none() && t.wrapping_sub(g.first_ask) % 5000 < 500 {
                        emit(format!("{:7.1}s  proxy {from}: status {} slot {} players {}", t as f32 / 1000.0, h.status, h.slot, h.players));
                    }
                }
                Some(kind::DISCOVER) if proxy.is_none() => {
                    if game.as_ref().map_or(true, |g| g.addr != from) {
                        emit(format!("{:7.1}s  DISCOVER from {from}", t as f32 / 1000.0));
                        game = Some(new_game(from, t));
                    }
                    let g = game.as_mut().unwrap();
                    let connected = t.wrapping_sub(g.first_ask) >= wait_ms;
                    let st = if connected { status::CONNECTED } else { status::WAITING };
                    let h = ProxyHere { status: st, slot, players: 2, session: session.clone() };
                    let _ = sock.send_to(&h.packet(), from);
                    if connected && g.np.is_none() {
                        emit(format!("{:7.1}s  connected: the game is player {}", t as f32 / 1000.0, slot + 1));
                        let mut np = Netplay::new(&name, t);
                        let mut e = Vec::new();
                        NetEvent::Chat { text: format!("hello from {name}") }.encode(&mut e);
                        np.send_event(&e);
                        g.np = Some(np);
                        g.connected_at = Some(t);
                    }
                }
                Some(k) if k < kind::PROXY_FIRST => {
                    let Some(g) = game.as_mut().filter(|g| g.addr == from) else { continue };
                    let Some(np) = g.np.as_mut() else {
                        emit(format!("{:7.1}s  game packet before \"connected\": dropped", t as f32 / 1000.0));
                        continue;
                    };
                    let Some(inc) = np.on_packet(t, p) else { continue };
                    if let Some(s) = inc.state.as_deref() {
                        match ShipState::decode(s) {
                            Some(s) => {
                                g.states += 1;
                                if g.states == 1 || g.states % 100 == 0 {
                                    emit(format!(
                                        "{:7.1}s  game state #{}: segment {} pos {:.1} {:.1} {:.1} shields {} flags {:#x}",
                                        t as f32 / 1000.0,
                                        g.states,
                                        s.segment,
                                        s.pos[0],
                                        s.pos[1],
                                        s.pos[2],
                                        s.shields,
                                        s.flags
                                    ));
                                }
                                g.trail.push_back((t, s));
                                while g.trail.len() > 400 {
                                    g.trail.pop_front();
                                }
                            }
                            None => emit(format!("{:7.1}s  a {}-byte state that doesn't decode", t as f32 / 1000.0, s.len())),
                        }
                    }
                    for e in inc.events {
                        let Some(ev) = NetEvent::decode(&e) else {
                            emit(format!("{:7.1}s  an event that doesn't decode: {:02x?}", t as f32 / 1000.0, e));
                            continue;
                        };
                        emit(format!("{:7.1}s  game event: {ev:?}", t as f32 / 1000.0));
                        if let NetEvent::Damage { target, from: shooter, amount, .. } = ev {
                            if target == peer_slot && g.dead_since.is_none() {
                                g.shields -= amount;
                                if g.shields <= 0.0 {
                                    g.dead_since = Some(t);
                                    g.deaths += 1;
                                    let mut out = Vec::new();
                                    NetEvent::Death { player: peer_slot, killer: shooter }.encode(&mut out);
                                    np.send_event(&out);
                                    out.clear();
                                    NetEvent::Score { player: peer_slot, kills: g.kills, deaths: g.deaths }.encode(&mut out);
                                    np.send_event(&out);
                                    emit(format!("{:7.1}s  killed by player {}; respawning in 3 s", t as f32 / 1000.0, shooter + 1));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // ---- out
        if let Some(g) = game.as_mut() {
            if let Some(np) = g.np.as_mut() {
                for l in np.take_log() {
                    emit(l);
                }
                if g.dead_since.is_some_and(|d| t.wrapping_sub(d) >= 3000) {
                    g.dead_since = None;
                    g.shields = 100.0;
                    let mut out = Vec::new();
                    NetEvent::Respawn { player: peer_slot, start: peer_slot }.encode(&mut out);
                    np.send_event(&out);
                    emit(format!("{:7.1}s  respawned", t as f32 / 1000.0));
                }
                // The wingman: the game's own state from `delay` ago.
                let ghost = g.trail.iter().rev().find(|(at, _)| t.wrapping_sub(*at) >= delay_ms).map(|(_, s)| *s);
                let mut state = Vec::new();
                if let Some(mut s) = ghost {
                    s.time_ms = t;
                    s.shields = g.shields.clamp(0.0, 255.0) as u8;
                    if g.dead_since.is_some() {
                        s.flags |= ship_flags::DEAD;
                    }
                    s.encode(&mut state);
                    if g.dead_since.is_none() && t.wrapping_sub(g.last_fire) >= fire_ms {
                        g.last_fire = t;
                        let mut out = Vec::new();
                        let f = s.orient[2];
                        let pos = [s.pos[0] + f[0] * 4.0, s.pos[1] + f[1] * 4.0, s.pos[2] + f[2] * 4.0];
                        NetEvent::Fire { weapon: 0, pos, dir: f, segment: s.segment, shot_id: g.shot_id }.encode(&mut out);
                        g.shot_id = g.shot_id.wrapping_add(1);
                        np.send_event(&out);
                    }
                }
                if let Some(p) = np.tick(t, &state) {
                    let _ = sock.send_to(&p, g.addr);
                }
                let over = secs > 0 && g.connected_at.is_some_and(|c| t.wrapping_sub(c) >= secs * 1000);
                if over || np.peer_left() || np.peer_lost(t) {
                    if over {
                        for p in np.bye(t) {
                            let _ = sock.send_to(&p, g.addr);
                        }
                    }
                    for l in np.summary(t) {
                        emit(l);
                    }
                    emit(format!("game states received {}; our kills {} deaths {}", g.states, g.kills, g.deaths));
                    game = None;
                    if once {
                        return;
                    }
                    emit(String::from("waiting for the next game"));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
