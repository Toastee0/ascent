//! UDP over Winsock 1.1 (WSOCK32.DLL, loaded at run time so the game imports no
//! networking), and `ASCENT95 /nettest /peer:A.B.C.D [/port:31595] [/bind:31595]
//! [/secs:30] [/name:laptop]`: the `ascent_net::session` test against another machine
//! (the PC side is `cargo run -p ascent-net --example netpeer`). Writes NETTEST.TXT.
//! The game's own netplay (`/play /net`) is `netplay.rs`, on the same socket.

use crate::win32::*;
use alloc::string::String;
use alloc::vec::Vec;

type Sock = usize;
const INVALID_SOCKET: Sock = !0;
const AF_INET: i32 = 2;
const SOCK_DGRAM: i32 = 2;
/// `_IOW('f', 126, u_long)`: non-blocking on/off.
const FIONBIO: i32 = 0x8004_667Eu32 as i32;
/// Winsock 1.1's `SOL_SOCKET` and `SO_BROADCAST`.
const SOL_SOCKET: i32 = 0xFFFF;
const SO_BROADCAST: i32 = 0x0020;

#[repr(C)]
#[derive(Clone, Copy)]
struct SockAddrIn {
    family: u16,
    port_be: u16,
    addr: [u8; 4],
    zero: [u8; 8],
}

impl SockAddrIn {
    fn new(addr: [u8; 4], port: u16) -> SockAddrIn {
        SockAddrIn { family: AF_INET as u16, port_be: port.to_be(), addr, zero: [0; 8] }
    }
}

#[derive(Clone, Copy)]
struct Ws {
    startup: unsafe extern "system" fn(u16, *mut u8) -> i32,
    socket: unsafe extern "system" fn(i32, i32, i32) -> Sock,
    bind: unsafe extern "system" fn(Sock, *const SockAddrIn, i32) -> i32,
    sendto: unsafe extern "system" fn(Sock, *const u8, i32, i32, *const SockAddrIn, i32) -> i32,
    recvfrom: unsafe extern "system" fn(Sock, *mut u8, i32, i32, *mut SockAddrIn, *mut i32) -> i32,
    ioctl: unsafe extern "system" fn(Sock, i32, *mut u32) -> i32,
    setsockopt: unsafe extern "system" fn(Sock, i32, i32, *const u8, i32) -> i32,
    close: unsafe extern "system" fn(Sock) -> i32,
    last_error: unsafe extern "system" fn() -> i32,
}

unsafe fn load() -> Option<Ws> {
    let lib = LoadLibraryA(b"WSOCK32.DLL\0".as_ptr());
    if lib.is_null() {
        return None;
    }
    let f = |n: &[u8]| {
        let p = GetProcAddress(lib, n.as_ptr());
        (!p.is_null()).then_some(p)
    };
    Some(Ws {
        startup: core::mem::transmute(f(b"WSAStartup\0")?),
        socket: core::mem::transmute(f(b"socket\0")?),
        bind: core::mem::transmute(f(b"bind\0")?),
        sendto: core::mem::transmute(f(b"sendto\0")?),
        recvfrom: core::mem::transmute(f(b"recvfrom\0")?),
        ioctl: core::mem::transmute(f(b"ioctlsocket\0")?),
        setsockopt: core::mem::transmute(f(b"setsockopt\0")?),
        close: core::mem::transmute(f(b"closesocket\0")?),
        last_error: core::mem::transmute(f(b"WSAGetLastError\0")?),
    })
}

/// A non-blocking UDP socket bound to a local port (0: any free one), talking to one
/// peer (the proxy code sends to any address with `send_to`).
pub struct Udp {
    ws: Ws,
    s: Sock,
    peer: SockAddrIn,
}

impl Udp {
    pub fn open(bind_port: u16, peer: [u8; 4], peer_port: u16) -> Result<Udp, String> {
        unsafe {
            let ws = load().ok_or_else(|| String::from("WSOCK32.DLL (TCP/IP networking) is not installed"))?;
            let mut wsa = [0u8; 400];
            if (ws.startup)(0x0101, wsa.as_mut_ptr()) != 0 {
                return Err(String::from("WSAStartup(1.1) failed"));
            }
            let s = (ws.socket)(AF_INET, SOCK_DGRAM, 0);
            if s == INVALID_SOCKET {
                return Err(alloc::format!("socket() failed, error {}", (ws.last_error)()));
            }
            let local = SockAddrIn::new([0; 4], bind_port);
            if (ws.bind)(s, &local, 16) != 0 {
                let e = (ws.last_error)();
                (ws.close)(s);
                return Err(alloc::format!("bind to port {bind_port} failed, error {e}"));
            }
            let mut on = 1u32;
            (ws.ioctl)(s, FIONBIO, &mut on);
            Ok(Udp { ws, s, peer: SockAddrIn::new(peer, peer_port) })
        }
    }

    pub fn send(&self, p: &[u8]) {
        unsafe { (self.ws.sendto)(self.s, p.as_ptr(), p.len() as i32, 0, &self.peer, 16) };
    }

    /// Sends to any address (255.255.255.255 needs `set_broadcast`).
    pub fn send_to(&self, addr: [u8; 4], port: u16, p: &[u8]) {
        let to = SockAddrIn::new(addr, port);
        unsafe { (self.ws.sendto)(self.s, p.as_ptr(), p.len() as i32, 0, &to, 16) };
    }

    /// Allows sending to the broadcast address (`SO_BROADCAST`).
    pub fn set_broadcast(&self) -> bool {
        let on = 1u32;
        unsafe { (self.ws.setsockopt)(self.s, SOL_SOCKET, SO_BROADCAST, &on as *const u32 as *const u8, 4) == 0 }
    }

    /// The next datagram from anyone, with its sender's address and port.
    pub fn recv_any(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
        let mut from = SockAddrIn::new([0; 4], 0);
        let mut len = 16i32;
        // As `recv`: WSAEWOULDBLOCK, or an ICMP error for an earlier send, ends the poll.
        let n = unsafe { (self.ws.recvfrom)(self.s, buf.as_mut_ptr(), buf.len() as i32, 0, &mut from, &mut len) };
        (n >= 0).then(|| (n as usize, from.addr, u16::from_be(from.port_be)))
    }

    /// The next datagram from the peer, if one is waiting (others are dropped).
    pub fn recv(&self, buf: &mut [u8]) -> Option<usize> {
        loop {
            let mut from = SockAddrIn::new([0; 4], 0);
            let mut len = 16i32;
            let n = unsafe { (self.ws.recvfrom)(self.s, buf.as_mut_ptr(), buf.len() as i32, 0, &mut from, &mut len) };
            if n < 0 {
                // WSAEWOULDBLOCK: nothing waiting. Anything else (e.g. WSAECONNRESET from an
                // ICMP "port unreachable" while the peer isn't up yet) is skipped too.
                return None;
            }
            if from.addr == self.peer.addr {
                return Some(n as usize);
            }
        }
    }
}

impl ascent_netgame::Socket for Udp {
    fn send_to(&self, addr: [u8; 4], port: u16, p: &[u8]) {
        Udp::send_to(self, addr, port, p)
    }

    fn recv_any(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
        Udp::recv_any(self, buf)
    }
}

impl Drop for Udp {
    fn drop(&mut self) {
        unsafe { (self.ws.close)(self.s) };
    }
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let p: Vec<u8> = s.split('.').filter_map(|x| x.parse().ok()).collect();
    (p.len() == 4 && s.split('.').count() == 4).then(|| [p[0], p[1], p[2], p[3]])
}

pub fn run_nettest(cmdline: &[u8]) -> u32 {
    let s = core::str::from_utf8(crate::fly::args_of(cmdline)).unwrap_or("");
    let (mut peer, mut port, mut bind, mut secs, mut name) = (None, ascent_net::PORT, None, 30u32, String::from("win9x"));
    for t in s.split([' ', '\t']).filter(|t| !t.is_empty()) {
        let t = t.trim_start_matches(['/', '-']);
        let low = t.to_ascii_lowercase();
        if let Some(v) = low.strip_prefix("peer:") {
            peer = parse_ip(v);
        } else if let Some(v) = low.strip_prefix("port:") {
            port = v.parse().unwrap_or(port);
        } else if let Some(v) = low.strip_prefix("bind:") {
            bind = v.parse().ok();
        } else if let Some(v) = low.strip_prefix("secs:") {
            secs = v.parse().unwrap_or(secs);
        } else if low.starts_with("name:") {
            name = String::from(&t[5..]);
        }
    }
    let Some(peer) = peer else {
        log!("nettest: needs /peer:A.B.C.D");
        crate::rt::flush_log();
        return 2;
    };
    let udp = match Udp::open(bind.unwrap_or(port), peer, port) {
        Ok(u) => u,
        Err(e) => {
            log!("nettest: {e}");
            crate::rt::flush_log();
            return 2;
        }
    };
    log!("peer {}.{}.{}.{}:{}", peer[0], peer[1], peer[2], peer[3], port);
    let mut session = ascent_net::session::Session::new(&name, secs, unsafe { GetTickCount() });
    let mut buf = [0u8; 2048];
    let mut last_flush = unsafe { GetTickCount() };
    while !session.finished() {
        let now = unsafe { GetTickCount() };
        for p in session.tick(now) {
            udp.send(&p);
        }
        while let Some(n) = udp.recv(&mut buf) {
            session.on_packet(unsafe { GetTickCount() }, &buf[..n]);
        }
        for l in session.take_log() {
            crate::rt::log_str(&l);
        }
        // Rewrite NETTEST.TXT every few seconds, so a hung or killed run still leaves it.
        if now.wrapping_sub(last_flush) >= 3000 {
            last_flush = now;
            crate::rt::flush_log();
        }
        unsafe { Sleep(5) };
    }
    let (pass, lines) = session.summary(unsafe { GetTickCount() });
    for l in lines {
        crate::rt::log_str(&l);
    }
    crate::rt::flush_log();
    if pass {
        0
    } else {
        1
    }
}
