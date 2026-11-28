//! A fake N-player game for the LAN smoke test (`smoke.ps1 -Four`): it talks to its
//! Ascent Proxy exactly as ASCENT95 does in a network game, without the engine.
//!
//! ```text
//! cargo run -p ascent-lobby --example mpgame -- --proxy 127.0.0.1:31595 [--bind 0]
//!     (--host NAME [--slots 4] | --join NAME) [--password P] [--name X]
//!     [--secs 10] [--expect 3]
//! ```
//! It DISCOVERs (saying it speaks GAME_TO / GAME_FROM), hosts or joins (by game name,
//! from the proxy's LIST_REPLY), and once connected keeps one `Netplay` link per other
//! slot: a link starts when the proxy's ROSTER names that slot (afresh on a new epoch) or
//! its first GAME_FROM arrives. Each link sends a 52-byte "state" at 20 Hz and one
//! reliable event a second, in GAME_TO. After `--secs` of play it says BYE to everyone,
//! prints a line per slot and `mpgame: PASS` when `--expect` other pilots were heard,
//! each with states and every event in order; else `mpgame: FAIL` and exit code 1.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use ascent_net::netplay::{discover, discover_packet_flags, game_to, parse_game_from, status, Netplay};
use ascent_net::proxyctl::{result, Ctl, HostReq, JoinReq};

struct Peer {
    np: Netplay,
    epoch: u8,
    /// Events sent to it so far (each link counts from 1).
    sent: u32,
    states: u32,
    /// Event payloads received: each is (sender slot, counter).
    events: Vec<u32>,
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let num = |k: &str, d: u64| opt(k).map_or(d, |v| v.parse().expect("a number"));
    let proxy: SocketAddr = opt("--proxy").unwrap_or_else(|| format!("127.0.0.1:{}", ascent_net::PORT)).parse().expect("--proxy IP:PORT");
    let password = opt("--password").unwrap_or_default();
    let name = opt("--name").unwrap_or_else(|| "mpgame".into());
    let (secs, expect) = (num("--secs", 10), num("--expect", 1) as usize);
    let sock = UdpSocket::bind(("0.0.0.0", num("--bind", 0) as u16)).expect("bind");
    sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let t0 = Instant::now();
    let ms = || t0.elapsed().as_millis() as u32;
    let say = |s: String| println!("[{:6.2}] {name}: {s}", t0.elapsed().as_secs_f32());

    // The menus: DISCOVER every 500 ms, the request every 1 s until connected.
    let req = |list: &[ascent_net::proxyctl::ListedGame]| -> Option<Ctl> {
        if let Some(h) = opt("--host") {
            return Some(Ctl::HostReq(HostReq { slots: num("--slots", 4) as u8, mode: 0, level: 1, name: h, password: password.clone() }));
        }
        let want = opt("--join").expect("--host NAME or --join NAME");
        list.iter().find(|g| g.name.eq_ignore_ascii_case(&want)).map(|g| Ctl::JoinReq(JoinReq { game_id: g.id, pilot: name.clone(), password: password.clone() }))
    };
    let mut buf = [0u8; 2048];
    let mut list = Vec::new();
    let mut last = None::<Instant>;
    let mut slot = None;
    let mut roster: Option<Vec<(u8, u8)>> = None;
    let end_menus = Instant::now() + Duration::from_secs(30);
    while slot.is_none() {
        if Instant::now() > end_menus {
            say("FAIL: never connected".into());
            println!("mpgame: FAIL");
            std::process::exit(1);
        }
        if last.map_or(true, |l| l.elapsed() >= Duration::from_millis(500)) {
            last = Some(Instant::now());
            let _ = sock.send_to(&discover_packet_flags(discover::SLOTTED), proxy);
            match req(&list) {
                Some(r) => {
                    let _ = sock.send_to(&r.packet(), proxy);
                }
                None => {
                    let _ = sock.send_to(&Ctl::ListReq.packet(), proxy);
                }
            }
        }
        while let Ok((n, _)) = sock.recv_from(&mut buf) {
            match Ctl::parse(&buf[..n]) {
                Some(Ctl::ListReply { games, .. }) => list = games,
                Some(Ctl::Result(r)) if r.code != result::OK => {
                    say(format!("FAIL: the proxy said no ({}: {})", r.code, r.msg));
                    println!("mpgame: FAIL");
                    std::process::exit(1);
                }
                Some(Ctl::ProxyHere(h)) if h.status == status::CONNECTED => {
                    say(format!("connected: slot {} in \"{}\", {} players", h.slot, h.session, h.players));
                    slot = Some(h.slot);
                }
                Some(Ctl::Roster(r)) => roster = Some(r),
                _ => {}
            }
        }
    }
    let me = slot.unwrap();

    // The match.
    let mut peers: Vec<Option<Peer>> = (0..8).map(|_| None).collect();
    let add = |peers: &mut Vec<Option<Peer>>, s: u8, e: u8, now: u32| {
        let i = usize::from(s);
        if s == me || i >= 8 || peers[i].as_ref().is_some_and(|p| p.epoch == e) {
            return;
        }
        println!("[{:6.2}] {name}: slot {s} is here (epoch {e})", now as f32 / 1000.0);
        peers[i] = Some(Peer { np: Netplay::new(&name, now), epoch: e, sent: 0, states: 0, events: Vec::new() });
    };
    let play_end = Instant::now() + Duration::from_secs(secs);
    let mut next_event = ms();
    let mut last_discover = Instant::now();
    while Instant::now() < play_end {
        let now = ms();
        if let Some(r) = roster.take() {
            for (s, e) in r {
                add(&mut peers, s, e, now);
            }
        }
        if last_discover.elapsed() >= Duration::from_secs(3) {
            last_discover = Instant::now();
            let _ = sock.send_to(&discover_packet_flags(discover::SLOTTED), proxy);
        }
        let event_due = now.wrapping_sub(next_event) as i32 >= 0;
        if event_due {
            next_event = next_event.wrapping_add(1000);
        }
        for (i, p) in peers.iter_mut().enumerate() {
            let Some(p) = p else { continue };
            if event_due {
                p.sent += 1;
                let mut e = vec![me];
                e.extend_from_slice(&p.sent.to_le_bytes());
                p.np.send_event(&e);
            }
            if let Some(pk) = p.np.tick(now, &[me; 52]) {
                let _ = sock.send_to(&game_to(i as u8, &pk), proxy);
            }
        }
        while let Ok((n, _)) = sock.recv_from(&mut buf) {
            let pk = &buf[..n];
            if let Some((s, e, d)) = parse_game_from(pk) {
                add(&mut peers, s, e, now);
                let Some(p) = peers.get_mut(usize::from(s)).and_then(Option::as_mut) else { continue };
                if let Some(inc) = p.np.on_packet(now, d) {
                    p.states += u32::from(inc.state.as_ref().is_some_and(|st| st.len() == 52 && st[0] == s));
                    for ev in inc.events {
                        if ev.len() == 5 && ev[0] == s {
                            p.events.push(u32::from_le_bytes([ev[1], ev[2], ev[3], ev[4]]));
                        }
                    }
                }
            } else if let Some(Ctl::Roster(r)) = Ctl::parse(pk) {
                roster = Some(r);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Leaving: BYE to every game, CANCEL to the proxy.
    let now = ms();
    for (i, p) in peers.iter_mut().enumerate() {
        if let Some(p) = p {
            for b in p.np.bye(now) {
                let _ = sock.send_to(&game_to(i as u8, &b), proxy);
            }
        }
    }
    let _ = sock.send_to(&Ctl::Cancel.packet(), proxy);
    let mut good = 0;
    for (i, p) in peers.iter().enumerate() {
        let Some(p) = p else { continue };
        // Every event in order from 1; the last second's may still be on its way.
        let in_order = p.events.iter().enumerate().all(|(k, &v)| v == k as u32 + 1);
        let ok = p.states > 20 && p.events.len() >= 2 && in_order;
        good += usize::from(ok);
        say(format!(
            "slot {i} \"{}\": {} states, events {:?}{}, {}",
            p.np.peer(),
            p.states,
            p.events,
            if in_order { "" } else { " OUT OF ORDER" },
            p.np.stats_line()
        ));
    }
    let pass = good >= expect;
    say(format!("we are slot {me}; {good} of {expect} expected pilots heard in full"));
    println!("mpgame: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}
