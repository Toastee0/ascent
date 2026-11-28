//! IPv4 over the packet driver: the DOS build's UDP, in the shape of the Win95 build's
//! `net::Udp` (open on a port, `send_to`, `recv_any`, `set_broadcast`), so the shared
//! netplay code (`ascent-netgame`) runs on it unchanged.
//!
//! The stack is smoltcp (0BSD, no_std), built with only what the game needs: Ethernet II,
//! ARP (its neighbour cache), IPv4 without fragmentation (our datagrams are under 1 KB),
//! ICMP echo replies (so `ping` reaches the machine for debugging), UDP with checksums,
//! and the DHCP client. No TCP, no IPv6, no DNS: the game only ever talks to its proxy
//! or the other game on the LAN. The device under it is `pktdrv::PktDrv`.
//!
//! Address: `/IP:A.B.C.D [/MASK:255.255.255.0] [/GW:A.B.C.D]` on the command line, else
//! ASCENT.CFG's `dos_ip=`, `dos_mask=`, `dos_gw=`, else DHCP (discover, offer, request,
//! ack) for up to 10 s (`/DHCPSECS:N`) at the first use, then "no address" in the log.
//! A DHCP address is kept for the run (leases are hours or days; it is not renewed).
//!
//! One stack per run, brought up the first time multiplayer needs it and released at
//! exit (the packet driver's handles: `pktdrv`); `Udp` values are sockets on it.

use crate::pktdrv::PktDrv;
use crate::ticks;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address, Ipv4Cidr};

pub use crate::pktdrv::ip_text;

fn v4(a: [u8; 4]) -> Ipv4Address {
    Ipv4Address::new(a[0], a[1], a[2], a[3])
}

/// The address settings: the command line over ASCENT.CFG.
#[derive(Clone, Copy, Default, Debug)]
pub struct IpOpts {
    pub ip: Option<[u8; 4]>,
    pub mask: Option<[u8; 4]>,
    pub gw: Option<[u8; 4]>,
    pub dhcp_secs: u32,
}

impl IpOpts {
    /// `/IP:` `/MASK:` `/GW:` `/DHCPSECS:` only.
    pub fn from_cmdline() -> IpOpts {
        let mut o = IpOpts { dhcp_secs: 10, ..Default::default() };
        for t in crate::dos::cmdline().split_whitespace() {
            let p = crate::pktdrv::parse_ip;
            if let Some(v) = t.strip_prefix("/IP:") {
                o.ip = p(v);
            } else if let Some(v) = t.strip_prefix("/MASK:") {
                o.mask = p(v);
            } else if let Some(v) = t.strip_prefix("/GW:") {
                o.gw = p(v);
            } else if let Some(v) = t.strip_prefix("/DHCPSECS:") {
                o.dhcp_secs = v.parse().unwrap_or(10).clamp(1, 120);
            }
        }
        o
    }

    /// The command line, then ASCENT.CFG's `dos_ip=`, `dos_mask=`, `dos_gw=` for what it
    /// doesn't say.
    pub fn load(cfg: &crate::cfg::Config) -> IpOpts {
        let mut o = IpOpts::from_cmdline();
        let p = |s: &Option<String>| s.as_deref().and_then(crate::pktdrv::parse_ip);
        if o.ip.is_none() {
            o.ip = p(&cfg.dos_ip);
            o.mask = o.mask.or(p(&cfg.dos_mask));
            o.gw = o.gw.or(p(&cfg.dos_gw));
        }
        o
    }
}

// ------------------------------------------------------------------ the device

struct Dev<'a> {
    drv: &'a mut PktDrv,
    rx: &'a mut [u8],
    tx: &'a mut [u8],
}

struct Rx<'a>(&'a [u8]);
struct Tx<'a> {
    drv: &'a mut PktDrv,
    buf: &'a mut [u8],
}

impl RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let len = len.min(self.buf.len());
        let r = f(&mut self.buf[..len]);
        self.drv.send(&self.buf[..len]);
        r
    }
}

impl Device for Dev<'_> {
    type RxToken<'b>
        = Rx<'b>
    where
        Self: 'b;
    type TxToken<'b>
        = Tx<'b>
    where
        Self: 'b;

    fn receive(&mut self, _t: Instant) -> Option<(Rx<'_>, Tx<'_>)> {
        let n = self.drv.recv(self.rx)?;
        Some((Rx(&self.rx[..n]), Tx { drv: self.drv, buf: self.tx }))
    }

    fn transmit(&mut self, _t: Instant) -> Option<Tx<'_>> {
        Some(Tx { drv: self.drv, buf: self.tx })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c.max_burst_size = Some(1);
        c
    }
}

// ------------------------------------------------------------------ the stack

/// The interface on the packet driver, its sockets and its address.
pub struct Stack {
    drv: PktDrv,
    iface: Interface,
    sockets: SocketSet<'static>,
    rx: Box<[u8]>,
    tx: Box<[u8]>,
    pub addr: [u8; 4],
    pub prefix: u8,
    pub gw: Option<[u8; 4]>,
    /// How the address came: "static", "ASCENT.CFG", "DHCP from A.B.C.D".
    pub how: String,
    ports: Vec<u16>,
    next_port: u16,
    /// Heap the stack took when it came up.
    pub heap_bytes: usize,
}

fn now() -> Instant {
    Instant::from_micros(ticks::now_us() as i64)
}

impl Stack {
    fn poll(&mut self) {
        let mut dev = Dev { drv: &mut self.drv, rx: &mut self.rx, tx: &mut self.tx };
        self.iface.poll(now(), &mut dev, &mut self.sockets);
    }

    /// The subnet's broadcast address (DISCOVER goes there and to 255.255.255.255).
    pub fn subnet_broadcast(&self) -> Option<[u8; 4]> {
        Ipv4Cidr::new(v4(self.addr), self.prefix).broadcast().map(|b| b.octets())
    }

    /// The packet driver's counts for the log.
    pub fn driver_line(&self) -> String {
        let (got, drops, big) = self.drv.counts();
        format!("packet driver: {} frames in ({} dropped, ring full; {} too big), {} out ({} refused)", got, drops, big, self.drv.sent, self.drv.send_errors)
    }

    fn set_addr(&mut self, addr: [u8; 4], prefix: u8, gw: Option<[u8; 4]>) {
        self.iface.update_ip_addrs(|a| {
            a.clear();
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(v4(addr)), prefix));
        });
        self.iface.routes_mut().remove_default_ipv4_route();
        if let Some(g) = gw {
            let _ = self.iface.routes_mut().add_default_ipv4_route(v4(g));
        }
        self.addr = addr;
        self.prefix = prefix;
        self.gw = gw;
    }

    /// DHCP until an address comes or `secs` pass.
    fn dhcp(&mut self, secs: u32) -> bool {
        let h = self.sockets.add(dhcpv4::Socket::new());
        let t0 = ticks::now_us();
        let mut got = false;
        println!("  net: DHCP: asking for an address (up to {} s)...", secs);
        while ticks::now_us() - t0 < u64::from(secs) * 1_000_000 {
            self.poll();
            let ev = self.sockets.get_mut::<dhcpv4::Socket>(h).poll();
            if let Some(dhcpv4::Event::Configured(c)) = ev {
                let addr = c.address.address().octets();
                let prefix = c.address.prefix_len();
                let gw = c.router.map(|r| r.octets());
                let server = c.server.address.octets();
                let dns: Vec<String> = c.dns_servers.iter().map(|d| ip_text(d.octets())).collect();
                self.set_addr(addr, prefix, gw);
                self.how = format!("DHCP from {}", ip_text(server));
                println!("  net: DHCP: {}/{} gateway {} (DNS {}, unused) from {} in {} ms", ip_text(addr), prefix, gw.map_or(String::from("none"), ip_text), if dns.is_empty() { String::from("none") } else { dns.join(" ") }, ip_text(server), (ticks::now_us() - t0) / 1000);
                got = true;
                break;
            }
            ticks::delay_us(2000);
        }
        self.sockets.remove(h);
        got
    }

    fn up(o: &IpOpts) -> Result<Stack, String> {
        let free0 = crate::heap_free();
        let mut drv = PktDrv::open(crate::pktdrv::int_option())?;
        println!("  net: packet driver at INT {:#04x}: \"{}\" (class {} type {} version {}), MAC {}", drv.vec, drv.info.name, drv.info.class, drv.info.typ, drv.info.version, crate::pktdrv::mac_text(&drv.mac));
        let mut rx: Box<[u8]> = vec![0u8; 1600].into_boxed_slice();
        let mut tx: Box<[u8]> = vec![0u8; 1600].into_boxed_slice();
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(drv.mac)));
        cfg.random_seed = ticks::rdtsc() ^ u64::from(u32::from_le_bytes([drv.mac[2], drv.mac[3], drv.mac[4], drv.mac[5]]));
        let iface = {
            let mut dev = Dev { drv: &mut drv, rx: &mut rx, tx: &mut tx };
            Interface::new(cfg, &mut dev, now())
        };
        let mut s = Stack { drv, iface, sockets: SocketSet::new(Vec::new()), rx, tx, addr: [0; 4], prefix: 0, gw: None, how: String::new(), ports: Vec::new(), next_port: 49152, heap_bytes: 0 };
        match o.ip {
            Some(ip) => {
                let mask = o.mask.unwrap_or([255, 255, 255, 0]);
                let prefix = u32::from_be_bytes(mask).leading_ones() as u8;
                s.set_addr(ip, prefix, o.gw);
                s.how = String::from("set by hand");
            }
            None => {
                if !s.dhcp(o.dhcp_secs) {
                    return Err(format!("no address: no DHCP answer in {} s (set one with /IP:A.B.C.D /MASK:M /GW:G, or dos_ip= in ASCENT.CFG)", o.dhcp_secs));
                }
            }
        }
        s.heap_bytes = free0.saturating_sub(crate::heap_free());
        println!("  net: {}/{} ({}), gateway {}, broadcast {}; stack {} KB of heap, ring {} KB of DOS memory", ip_text(s.addr), s.prefix, s.how, s.gw.map_or(String::from("none"), ip_text), s.subnet_broadcast().map_or(String::from("-"), ip_text), s.heap_bytes / 1024, PktDrv::dos_bytes() / 1024);
        Ok(s)
    }
}

struct StackCell(core::cell::UnsafeCell<Option<Result<Stack, String>>>);
// Single-threaded; never touched from an interrupt handler.
unsafe impl Sync for StackCell {}
static STACK: StackCell = StackCell(core::cell::UnsafeCell::new(None));

fn slot() -> &'static mut Option<Result<Stack, String>> {
    unsafe { &mut *STACK.0.get() }
}

/// The stack, brought up on first use with `o` (later calls get the same one, or the
/// same error: a missing driver or DHCP isn't tried again in one run).
pub fn stack(o: &IpOpts) -> Result<&'static mut Stack, String> {
    let s = slot();
    if s.is_none() {
        *s = Some(Stack::up(o));
    }
    match s.as_mut() {
        Some(Ok(st)) => Ok(st),
        Some(Err(e)) => Err(e.clone()),
        None => Err(String::from("no stack")),
    }
}

/// The stack if it is up.
pub fn current() -> Option<&'static mut Stack> {
    match slot().as_mut() {
        Some(Ok(s)) => Some(s),
        _ => None,
    }
}

/// At exit: the packet driver's handles back (also done by `pktdrv`'s exit hook).
pub fn shutdown() {
    if let Some(Ok(mut s)) = slot().take() {
        println!("  net: {}", s.driver_line());
        s.drv.close();
    }
}

// ------------------------------------------------------------------ UDP

/// A UDP socket on the stack, bound to a port: Win95's `net::Udp` in shape.
pub struct Udp {
    h: SocketHandle,
    pub port: u16,
}

impl Udp {
    /// A socket on `port` (0: any free one from 49152) on the stack (brought up with `o`
    /// if it isn't yet). Err "bind ..." when the port is taken.
    pub fn open(o: &IpOpts, port: u16) -> Result<Udp, String> {
        let st = stack(o)?;
        let port = if port == 0 {
            while st.ports.contains(&st.next_port) {
                st.next_port = st.next_port.wrapping_add(1).max(49152);
            }
            st.next_port
        } else {
            port
        };
        if st.ports.contains(&port) {
            return Err(format!("bind to port {port} failed: in use"));
        }
        let rx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 24], vec![0u8; 24 * 576]);
        let tx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0u8; 16 * 576]);
        let mut sock = udp::Socket::new(rx, tx);
        sock.bind(port).map_err(|e| format!("bind to port {port} failed: {e:?}"))?;
        let h = st.sockets.add(sock);
        st.ports.push(port);
        Ok(Udp { h, port })
    }

    pub fn send_to(&self, addr: [u8; 4], port: u16, p: &[u8]) {
        let Some(st) = current() else { return };
        let ep = IpEndpoint::new(IpAddress::Ipv4(v4(addr)), port);
        if !st.sockets.get_mut::<udp::Socket>(self.h).can_send() {
            st.poll();
        }
        let _ = st.sockets.get_mut::<udp::Socket>(self.h).send_slice(p, ep);
        st.poll();
    }

    pub fn recv_any(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
        let st = current()?;
        if !st.sockets.get_mut::<udp::Socket>(self.h).can_recv() {
            st.poll();
        }
        let (n, meta) = st.sockets.get_mut::<udp::Socket>(self.h).recv_slice(buf).ok()?;
        #[allow(unreachable_patterns)]
        let a = match meta.endpoint.addr {
            IpAddress::Ipv4(a) => a.octets(),
            _ => return None,
        };
        Some((n, a, meta.endpoint.port))
    }
}

impl Drop for Udp {
    fn drop(&mut self) {
        if let Some(st) = current() {
            st.sockets.remove(self.h);
            st.ports.retain(|&p| p != self.port);
        }
    }
}
