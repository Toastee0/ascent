//! The Ascent lobby (docs/MULTIPLAYER.md, "Proxy <-> lobby").
//!
//! ```text
//! ascent-hub [--bind 0.0.0.0:33742] [--quiet]
//! ```
//! Runs until killed. Logs games opening, joins and expiries to stderr.

use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.iter().any(|x| x == "--help" || x == "-h") {
        eprintln!("ascent-hub [--bind 0.0.0.0:{}] [--quiet]", ascent_lobby::HUB_PORT);
        return;
    }
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let bind = opt("--bind").unwrap_or_else(|| format!("0.0.0.0:{}", ascent_lobby::HUB_PORT));
    let mut hub = match ascent_lobby::hub::Hub::bind(bind.as_str()) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("ascent-hub: can't bind {bind}: {e}");
            std::process::exit(1);
        }
    };
    hub.log = !a.iter().any(|x| x == "--quiet");
    eprintln!("ascent-hub: listening on {}", hub.local_addr());
    hub.run(&AtomicBool::new(false));
}
