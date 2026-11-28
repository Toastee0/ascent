//! The game's side of a network match (docs/MULTIPLAYER.md), shared by the Win95 build
//! (Winsock) and the DOS build (a packet driver and its own IP stack). no_std + alloc.
//!
//! - [`seat::Seat`]: one UDP socket for the whole multiplayer session at the Ascent
//!   Proxy (DISCOVER, the control messages, GAME_FROM), or `/direct:` to the other game.
//! - [`game::NetGame`]: the match, one `ascent_net::netplay::Netplay` link per other
//!   pilot into the engine (`ascent_engine::net`), chat and the HUD's kill list.
//! - [`lobby`]: the Multiplayer menu's logic without the drawing (command-line options,
//!   requests and their answers in plain words, the list rows) and the scripted steps of
//!   automated runs.
//!
//! The platform supplies three things: a [`Socket`] (send to an address, receive from
//! anyone), and through [`set_host`] the millisecond clock and the log (RESULT.TXT on
//! Win95, NV1LOG.TXT on DOS).

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::format;
use alloc::string::String;

/// `log!(...)`: a line to the platform's log (see [`set_host`]).
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        let mut s = alloc::string::String::new();
        let _ = core::fmt::Write::write_fmt(&mut s, format_args!($($arg)*));
        $crate::log_str(&s);
    }};
}

pub mod game;
pub mod lobby;
pub mod menu;
pub mod seat;
pub mod typing;

/// A non-blocking UDP socket bound to a local port. `recv_any` returns `None` when
/// nothing is waiting (or on a transient error, which ends the poll).
pub trait Socket {
    /// Sends one datagram to any address (255.255.255.255 too, when broadcast is on).
    fn send_to(&self, addr: [u8; 4], port: u16, p: &[u8]);
    /// The next datagram from anyone, with its sender's address and port.
    fn recv_any(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)>;
}

/// What the platform gives the shared code: its clock (milliseconds from any start,
/// wrapping) and its log.
#[derive(Clone, Copy)]
pub struct Host {
    pub ms: fn() -> u32,
    pub log: fn(&str),
    pub flush: fn(),
}

fn no_ms() -> u32 {
    0
}
fn no_log(_: &str) {}
fn no_flush() {}

struct HostCell(core::cell::UnsafeCell<Host>);
// Single-threaded on both platforms; set once at start.
unsafe impl Sync for HostCell {}
static HOST: HostCell = HostCell(core::cell::UnsafeCell::new(Host { ms: no_ms, log: no_log, flush: no_flush }));

/// Sets the clock and the log, once at start (before any `Seat`).
pub fn set_host(h: Host) {
    unsafe { *HOST.0.get() = h };
}

fn host() -> Host {
    unsafe { *HOST.0.get() }
}

/// The platform's clock in milliseconds.
pub fn ms() -> u32 {
    (host().ms)()
}

/// One line to the platform's log.
pub fn log_str(s: &str) {
    (host().log)(s)
}

/// The log onto disk now (a hung or killed run still leaves it).
pub fn flush() {
    (host().flush)()
}

/// `A.B.C.D`.
pub fn ip(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

/// `A.B.C.D` (each part 1-3 digits, 0-255).
pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut a = [0u8; 4];
    let mut parts = s.trim().split('.');
    for x in a.iter_mut() {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *x = p.parse().ok()?;
    }
    parts.next().is_none().then_some(a)
}

/// 10/8, 172.16/12, 192.168/16: an address on a private LAN.
pub fn is_private(a: [u8; 4]) -> bool {
    a[0] == 10 || (a[0] == 172 && (16..32).contains(&a[1])) || (a[0] == 192 && a[1] == 168)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4() {
        assert_eq!(parse_ipv4("192.168.1.20"), Some([192, 168, 1, 20]));
        assert_eq!(parse_ipv4(" 10.0.2.2 "), Some([10, 0, 2, 2]));
        assert_eq!(parse_ipv4("1.2.3"), None);
        assert_eq!(parse_ipv4("1.2.3.4.5"), None);
        assert_eq!(parse_ipv4("256.1.1.1"), None);
        assert_eq!(parse_ipv4("1..2.3"), None);
        assert!(is_private([192, 168, 1, 5]) && is_private([172, 20, 0, 1]) && !is_private([8, 8, 8, 8]));
    }
}
