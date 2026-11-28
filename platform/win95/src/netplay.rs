//! A network game (up to 8 players) through the Ascent Proxy on this LAN
//! (docs/MULTIPLAYER.md). The match itself is shared with the DOS build
//! (`crates/ascent-netgame`): [`Seat`], the socket to the proxy for the whole multiplayer
//! session, and [`NetGame`], one `Netplay` link per other pilot into the engine, chat and
//! the HUD's kill list. This file is what Win95 gives it: the Winsock socket
//! (`net::Udp`, Winsock 1.1 loaded at run time: a machine without TCP/IP gets a message
//! and no game), the clock and RESULT.TXT. The Multiplayer menu is `lobby.rs`.

use crate::net::Udp;
use crate::win32::*;
use alloc::boxed::Box;
use alloc::string::String;
pub use ascent_netgame::game::{NetGame, SOUND_HUD_MESSAGE};
pub use ascent_netgame::ip;
pub use ascent_netgame::seat::Seat;
use ascent_netgame::Socket;
use ascent_net::PORT;

pub fn ms() -> u32 {
    unsafe { GetTickCount() }
}

fn flush() {
    crate::rt::flush_log();
}

/// The shared code's clock and log: GetTickCount and RESULT.TXT. Before any `Seat`.
pub fn install_host() {
    ascent_netgame::set_host(ascent_netgame::Host { ms, log: crate::rt::log_str, flush });
}

/// The shared `Seat`'s socket: Winsock UDP on `port` (0: any free one), broadcast on.
pub fn open_udp(port: u16) -> Result<(Box<dyn Socket>, bool), String> {
    let udp = Udp::open(port, [255, 255, 255, 255], PORT)?;
    let broadcast = udp.set_broadcast();
    Ok((Box::new(udp), broadcast))
}

/// This machine's network name (GetComputerNameA, looked up at run time so the program
/// imports nothing new), or "pilot".
pub fn computer_name() -> String {
    unsafe {
        let k = GetModuleHandleA(b"KERNEL32.DLL\0".as_ptr());
        let f = if k.is_null() { core::ptr::null_mut() } else { GetProcAddress(k, b"GetComputerNameA\0".as_ptr()) };
        if !f.is_null() {
            let f: unsafe extern "system" fn(*mut u8, *mut u32) -> i32 = core::mem::transmute(f);
            let mut buf = [0u8; 32];
            let mut n = buf.len() as u32;
            if f(buf.as_mut_ptr(), &mut n) != 0 && n > 0 {
                return String::from_utf8_lossy(&buf[..(n as usize).min(buf.len())]).into_owned();
            }
        }
    }
    String::from("pilot")
}
