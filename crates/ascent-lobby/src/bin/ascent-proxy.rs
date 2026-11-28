//! The Ascent Proxy (docs/MULTIPLAYER.md). One per site, next to the classic machines.
//!
//! ```text
//! ascent-proxy                                     (configless: the games drive it)
//! ascent-proxy [--hub ascent.toastee.ca:33742] --host "name" [--password taco]
//!              [--level 1] [--mode anarchy] [--slots 2]
//! ascent-proxy [--hub ...] --list
//! ascent-proxy [--hub ...] --join <game id> [--password taco] [--name carc]
//! ascent-proxy --peer IP:PORT [--host "name"]      (no hub: straight at another proxy)
//!   common: [--relay] [--lan-port 31595] [--wan-port 31596] [--punch-secs 3] [--quiet]
//!           [--log FILE] [--console] [--tray] [--no-firewall-prompt]
//! ascent-proxy --firewall-check | --firewall-allow | --firewall-add | --firewall-remove [--lan-port N]
//! ```
//! On Windows, started without arguments (or with `--tray`) it lives in the system tray;
//! with a role, `--console`, or on Linux it is a console program that also reads chat
//! lines from stdin.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::net::SocketAddr;
use std::time::Duration;

use ascent_lobby::proxy::{self, Config, Proxy, Role};
use ascent_lobby::{mode, HUB_PORT, WAN_PORT};

const USAGE: &str = "\
ascent-proxy                       configless: the games list, host and join through it
ascent-proxy [--hub HOST:PORT] --host NAME [--password P] [--level N] [--mode anarchy] [--slots 2]
ascent-proxy [--hub HOST:PORT] --list
ascent-proxy [--hub HOST:PORT] --join GAME_ID [--password P] [--name PLAYER]
ascent-proxy --peer IP:PORT [--host NAME]
  common: [--relay] [--lan-port 31595] [--wan-port 31596] [--punch-secs 3] [--quiet]
          [--log FILE] [--console] [--tray] [--no-firewall-prompt]
ascent-proxy --firewall-check | --firewall-allow | --firewall-add | --firewall-remove [--lan-port 31595]
  --hub defaults to ascent.toastee.ca:33742";

fn die(msg: &str) -> ! {
    eprintln!("ascent-proxy: {msg}\n{USAGE}");
    std::process::exit(2);
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    // A release build has no console of its own; run with arguments from a terminal, it
    // prints there. (Not the tray: a process attached to a terminal dies with it.)
    #[cfg(windows)]
    if !a.is_empty() && !a.iter().any(|x| x == "--tray") {
        ascent_lobby::tray::attach_console();
    }
    if a.iter().any(|x| x == "--help" || x == "-h") {
        eprintln!("{USAGE}");
        return;
    }
    let opt = |k: &str| a.iter().position(|x| x == k).map(|i| a.get(i + 1).cloned().unwrap_or_else(|| die(&format!("{k} needs a value"))));
    let flag = |k: &str| a.iter().any(|x| x == k);
    let num = |k: &str, d: u32| opt(k).map_or(d, |v| v.parse().unwrap_or_else(|_| die(&format!("{k}: not a number: {v}"))));

    let mut hub = opt("--hub").unwrap_or_else(|| ascent_lobby::DEFAULT_HUB.into());
    if !hub.contains(':') {
        hub = format!("{hub}:{HUB_PORT}");
    }
    let lan_port = num("--lan-port", u32::from(ascent_net::PORT)) as u16;
    let wan_port = num("--wan-port", u32::from(WAN_PORT)) as u16;
    let wan_bind = SocketAddr::from(([0, 0, 0, 0], wan_port));

    if ["--firewall-check", "--firewall-allow", "--firewall-add", "--firewall-remove"].iter().any(|f| flag(f)) {
        firewall(&a, lan_port);
        return;
    }

    if flag("--list") {
        match proxy::list(&hub, SocketAddr::from(([0, 0, 0, 0], 0)), Duration::from_secs(5)) {
            Ok(games) if games.is_empty() => println!("no open games on {hub}"),
            Ok(games) => {
                println!("{:>6}  {:<32}  {:>7}  {:<12}  {:>5}  pw", "id", "name", "players", "mode", "level");
                for g in games {
                    println!(
                        "{:>6}  {:<32}  {:>7}  {:<12}  {:>5}  {}",
                        g.id,
                        g.name,
                        format!("{}/{}", g.players, g.slots),
                        mode::name(g.mode),
                        g.level,
                        if g.locked { "yes" } else { "" }
                    );
                }
            }
            Err(e) => {
                eprintln!("ascent-proxy: {hub}: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let password = opt("--password").unwrap_or_default();
    let role = if let Some(peer) = opt("--peer") {
        let addr: SocketAddr = peer.parse().unwrap_or_else(|_| die(&format!("--peer wants IP:PORT, got {peer}")));
        let host = opt("--host");
        Role::Peer { addr, host: host.is_some(), name: host.unwrap_or_else(|| "direct".into()) }
    } else if let Some(name) = opt("--host") {
        let m = opt("--mode").map_or(mode::ANARCHY, |m| mode::parse(&m).unwrap_or_else(|| die(&format!("unknown mode {m}"))));
        let level = opt("--level").map_or(1, |v| v.parse::<i8>().unwrap_or_else(|_| die("--level: -3..=27")));
        Role::Host { name, level, mode: m, slots: num("--slots", 2).clamp(2, 8) as u8, password }
    } else if let Some(id) = opt("--join") {
        Role::Join { game_id: id.parse().unwrap_or_else(|_| die(&format!("--join wants a game id, got {id}"))), password }
    } else {
        Role::Idle
    };
    let configless = matches!(role, Role::Idle);
    // The tray: Windows, no role (or --tray), and not --console.
    let tray = cfg!(windows) && !flag("--console") && (flag("--tray") || a.is_empty());

    let mut cfg = Config::new(role);
    cfg.hub = hub.clone();
    cfg.lan_bind = SocketAddr::from(([0, 0, 0, 0], lan_port));
    cfg.wan_bind = wan_bind;
    cfg.relay_only = flag("--relay");
    cfg.punch_timeout = Duration::from_secs(u64::from(num("--punch-secs", 3)));
    cfg.player = opt("--name").unwrap_or_else(|| std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "player".into()));
    cfg.log = !flag("--quiet") && !tray;
    cfg.log_file = opt("--log").map(Into::into);

    let p = match Proxy::new(cfg) {
        Ok(p) => p,
        Err(e) => {
            let msg = format!("{e} (is another proxy already on UDP {lan_port}/{wan_port}?)");
            #[cfg(windows)]
            if tray {
                ascent_lobby::tray::error_box(&msg);
            }
            eprintln!("ascent-proxy: {msg}");
            std::process::exit(1);
        }
    };
    let ips = proxy::lan_ips();
    let listen: Vec<String> = ips.iter().map(|ip| format!("{ip}:{lan_port}")).collect();
    let line = format!(
        "Ascent Proxy: games on this LAN find it by broadcast, or type {} into the game (UDP {lan_port}); lobby {hub}",
        ips.first().map_or("this PC's address".to_string(), |ip| ip.to_string())
    );
    p.log().say(format_args!("{line}"));
    if !tray && flag("--quiet") {
        println!("{line}");
    }

    #[cfg(windows)]
    if tray {
        let h = p.spawn();
        ascent_lobby::tray::run(ascent_lobby::tray::Info { listen, hub, lan_port, ask_firewall: !flag("--no-firewall-prompt") }, h);
        return;
    }
    let _ = listen;

    let status = p.status();
    if configless {
        // Chat from the console: each line typed goes to the game(s).
        let cmd = p.commands();
        std::thread::spawn(move || {
            let mut line = String::new();
            while std::io::stdin().read_line(&mut line).is_ok_and(|n| n > 0) {
                let _ = cmd.send(proxy::Command::Say(line.trim().to_string()));
                line.clear();
            }
        });
    }
    let mut p = p;
    if let Err(e) = p.run() {
        eprintln!("ascent-proxy: {e}");
        std::process::exit(1);
    }
    let failed = status.lock().unwrap().failed.clone();
    if let Some(why) = failed {
        eprintln!("ascent-proxy: {why}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn firewall(a: &[String], port: u16) {
    use ascent_lobby::firewall as fw;
    let flag = |k: &str| a.iter().any(|x| x == k);
    if flag("--firewall-allow") {
        // What the tray's menu item does: check, and if missing ask UAC for --firewall-add.
        if fw::check(port) {
            println!("{} is already there for UDP {port}", fw::RULE);
            return;
        }
        let r = fw::elevate(&format!("--firewall-add --lan-port {port}"));
        let ok = fw::check(port);
        println!("elevated --firewall-add: {r:?}; rule now {}", if ok { "present" } else { "missing" });
        std::process::exit(if ok { 0 } else { 1 });
    }
    let r = if flag("--firewall-add") {
        fw::add(port)
    } else if flag("--firewall-remove") {
        fw::remove()
    } else {
        let ok = fw::check(port);
        println!("{} for UDP {port} and {}: {}", fw::RULE, fw::exe(), if ok { "present" } else { "missing" });
        std::process::exit(if ok { 0 } else { 1 });
    };
    // Elevated runs have no console of their own: the result goes to a log next to the exe.
    let line = match &r {
        Ok(s) => format!("{}: ok: {s}", a.join(" ")),
        Err(e) => format!("{}: failed: {e}", a.join(" ")),
    };
    println!("{line}");
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::write(exe.with_file_name("ascent-proxy-firewall.log"), format!("{line}\n"));
    }
    std::process::exit(if r.is_ok() { 0 } else { 1 });
}

#[cfg(not(windows))]
fn firewall(_: &[String], _: u16) {
    eprintln!("ascent-proxy: the firewall options are for Windows");
    std::process::exit(2);
}
