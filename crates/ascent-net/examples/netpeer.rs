//! The `/nettest` session on a modern PC (std UDP): the other end of a test against
//! `ASCENT95 /nettest` on a LAN machine, or against another netpeer.
//!
//! ```text
//! cargo run -p ascent-net --example netpeer -- --peer 192.168.1.203 [--port 31595]
//!     [--bind 31595] [--secs 0] [--name phobos] [--log NETTEST-phobos.txt]
//! ```
//! `--secs 0` (default) runs until the peer says BYE. Talk first: a stateful firewall on
//! this PC lets the peer's replies in once we have sent to it. `--peer any` waits for the
//! first packet and talks to whoever sent it (a machine behind a NAT, such as an 86Box VM
//! on SLiRP, whose packets arrive from a port nobody knows in advance).

use std::io::Write;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

use ascent_net::session::Session;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let peer = opt("--peer").expect("--peer ADDRESS");
    let port: u16 = opt("--port").map_or(ascent_net::PORT, |p| p.parse().expect("port"));
    let bind: u16 = opt("--bind").map_or(port, |p| p.parse().expect("bind port"));
    let secs: u32 = opt("--secs").map_or(0, |s| s.parse().expect("secs"));
    let name = opt("--name").unwrap_or_else(|| "phobos".into());
    let log_path = opt("--log").unwrap_or_else(|| "NETTEST-phobos.txt".into());

    let sock = UdpSocket::bind(("0.0.0.0", bind)).expect("bind");
    let learn = peer == "any";
    if !learn {
        sock.connect((peer.as_str(), port)).expect("peer address");
    }
    let mut to: Option<std::net::SocketAddr> = None;
    sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let mut log = std::fs::File::create(&log_path).expect("log file");
    let t0 = Instant::now();
    let now = || t0.elapsed().as_millis() as u32;
    let mut s = Session::new(&name, secs, now());
    let mut emit = |lines: Vec<String>| {
        for l in lines {
            println!("{l}");
            writeln!(log, "{l}").ok();
        }
    };
    emit(vec![format!("peer {peer}:{port}")]);
    let mut buf = [0u8; 2048];
    while !s.finished() {
        for p in s.tick(now()) {
            // A peer that isn't up yet answers with ICMP "port unreachable"; ignore it.
            let _ = match (learn, to) {
                (false, _) => sock.send(&p),
                (true, Some(a)) => sock.send_to(&p, a),
                (true, None) => Ok(0),
            };
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if learn && to.is_none() {
                    emit(vec![format!("peer is {from}")]);
                    to = Some(from);
                }
                if !learn || to == Some(from) {
                    s.on_packet(now(), &buf[..n]);
                }
            }
            Err(_) => {}
        }
        emit(s.take_log());
    }
    let (pass, lines) = s.summary(now());
    emit(lines);
    std::process::exit(if pass { 0 } else { 1 });
}
