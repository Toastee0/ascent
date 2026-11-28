//! Drives a configless Ascent Proxy the way the game's menus do (`ascent_net::proxyctl`),
//! for the smoke test and for poking at a proxy by hand.
//!
//! ```text
//! cargo run -p ascent-lobby --example ctl -- [--proxy 127.0.0.1:31595] [--bind 0] CMD
//!   status                      DISCOVER, print PROXY_HERE
//!   list                        LIST_REQ, print the games
//!   host NAME [--password P] [--slots 2]   HOST_REQ until CTL_RESULT; prints the game id
//!   join ID [--password P] [--name X]   JOIN_REQ until CTL_RESULT, then waits for connected
//!   cancel                      CANCEL
//! ```
//! Exits non-zero when the proxy says no or doesn't answer. `--bind` picks the source
//! port: the proxy gives each source address its own seat, so a game that later sends
//! from the same port (netpeer `--bind`) plays in the seat this set up.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use ascent_lobby::proxy::state_name as state_name_or;
use ascent_net::proxyctl::{result, status, Ctl, HostReq, JoinReq};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let proxy: SocketAddr = opt("--proxy").unwrap_or_else(|| format!("127.0.0.1:{}", ascent_net::PORT)).parse().expect("--proxy IP:PORT");
    let bind: u16 = opt("--bind").map_or(0, |b| b.parse().expect("--bind port"));
    let password = opt("--password").unwrap_or_default();
    // The command and its argument: the first words that aren't options or their values.
    let mut words = Vec::new();
    let mut i = 0;
    while i < a.len() {
        if a[i].starts_with("--") {
            i += 2;
        } else {
            words.push(a[i].clone());
            i += 1;
        }
    }
    let sock = UdpSocket::bind(("0.0.0.0", bind)).expect("bind");
    sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();

    // Sends `c` every 500 ms (with a DISCOVER, the menus' keepalive) until `pick` takes a reply.
    let ask = |c: &Ctl, secs: u64, pick: &mut dyn FnMut(Ctl) -> Option<i32>| -> i32 {
        let end = Instant::now() + Duration::from_secs(secs);
        let mut last: Option<Instant> = None;
        let mut buf = [0u8; 2048];
        while Instant::now() < end {
            if last.map_or(true, |l| l.elapsed() >= Duration::from_millis(500)) {
                let _ = sock.send_to(&c.packet(), proxy);
                let _ = sock.send_to(&Ctl::Discover.packet(), proxy);
                last = Some(Instant::now());
            }
            if let Ok((n, _)) = sock.recv_from(&mut buf) {
                if let Some(r) = Ctl::parse(&buf[..n]).and_then(&mut *pick) {
                    return r;
                }
            }
        }
        eprintln!("ctl: no answer from {proxy}");
        1
    };
    let show_result = |r: &ascent_net::proxyctl::CtlResult| println!("result {} game {}: {}", r.code, r.game_id, r.msg);

    let code = match words.first().map(String::as_str) {
        Some("status") => ask(&Ctl::Discover, 5, &mut |r| match r {
            Ctl::ProxyHere(h) => {
                println!("status {} ({}) slot {} players {} session \"{}\"", h.status, state_name_or(h.status), h.slot, h.players, h.session);
                Some(0)
            }
            _ => None,
        }),
        Some("list") => ask(&Ctl::ListReq, 10, &mut |r| match r {
            Ctl::ListReply { hub_ok, games } => {
                if !hub_ok {
                    println!("the hub is unreachable");
                    return Some(1);
                }
                for g in &games {
                    println!("{:>6}  {:<24}  {}/{}  level {:>3}  {}", g.id, g.name, g.players, g.slots, g.level, if g.locked { "password" } else { "" });
                }
                if games.is_empty() {
                    println!("no open games");
                }
                Some(0)
            }
            _ => None,
        }),
        Some("host") => {
            let name = words.get(1).cloned().unwrap_or_else(|| "ctl".into());
            let slots = opt("--slots").map_or(2, |s| s.parse().expect("--slots N"));
            let req = Ctl::HostReq(HostReq { slots, mode: 0, level: 1, name, password });
            ask(&req, 10, &mut |r| match r {
                Ctl::Result(r) => {
                    show_result(&r);
                    Some(i32::from(r.code != result::OK))
                }
                _ => None,
            })
        }
        Some("join") => {
            let game_id = words.get(1).and_then(|w| w.parse().ok()).expect("join GAME_ID");
            let pilot = opt("--name").unwrap_or_else(|| "ctl".into());
            let req = Ctl::JoinReq(JoinReq { game_id, pilot, password });
            let c = ask(&req, 20, &mut |r| match r {
                Ctl::Result(r) => {
                    show_result(&r);
                    Some(i32::from(r.code != result::OK))
                }
                _ => None,
            });
            if c != 0 {
                c
            } else {
                ask(&Ctl::Discover, 15, &mut |r| match r {
                    Ctl::ProxyHere(h) if h.status == status::CONNECTED => {
                        println!("connected: slot {} in \"{}\"", h.slot, h.session);
                        Some(0)
                    }
                    _ => None,
                })
            }
        }
        Some("cancel") => ask(&Ctl::Cancel, 5, &mut |r| match r {
            Ctl::ProxyHere(h) => {
                println!("status {} ({})", h.status, state_name_or(h.status));
                Some(0)
            }
            _ => None,
        }),
        _ => {
            eprintln!("ctl [--proxy IP:PORT] [--bind N] status | list | host NAME [--password P] [--slots N] | join ID [--password P] [--name X] | cancel");
            2
        }
    };
    std::process::exit(code);
}
