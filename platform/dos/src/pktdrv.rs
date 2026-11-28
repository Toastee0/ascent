//! A PC/TCP packet driver client (FTP Software's Packet Driver Specification 1.09):
//! the DOS build's network card. Every card of the time has one (Crynwr's NE2000.COM,
//! 3C509.COM, the maker's own, or DIS_PKT over an NDIS driver); it is loaded before the
//! game and answers on a software interrupt between 60h and 80h, with "PKT DRVR" three
//! bytes into its handler.
//!
//! - `driver_info` (AH=1): version, class (1 = Ethernet II), type, number, name.
//! - `access_type` (AH=2) for IPv4 (0800h) and ARP (0806h): one handle each, both with
//!   the same receiver.
//! - `get_address` (AH=6): the card's MAC. `send_pkt` (AH=4): one frame from DOS memory.
//! - `release_type` (AH=3) for both handles on every way out: `Drop`, and the exit hook
//!   in `dos::exit` (the panic handler ends there too), as `kbd.rs` restores its vector.
//!   A handle left behind would have the driver call a receiver in freed memory on the
//!   next frame.
//!
//! **The receiver is real-mode code in DOS memory**, not a DPMI real-mode callback: the
//! driver calls it from inside the card's interrupt, in real mode, twice per frame
//! (AX=0: "here is a frame of CX bytes, where do I put it?", answered with ES:DI or 0:0
//! to drop it; AX=1: "it is in the buffer at DS:SI now"). A 0303h callback would switch
//! to protected mode and back twice per frame inside the IRQ, with the PM side's code and
//! data locked and the extender's callback reentrancy to trust; the 119-byte stub below
//! does both calls in real mode with no mode switch, nothing to lock, and works the same
//! under any DPMI host. It hands out the slots of a ring in the same DOS block (16 slots
//! of 2 KB; a frame that finds no free slot is dropped and counted), and the game copies
//! the filled ones out each frame (`recv`). Only a flag word per slot is shared, written
//! by one side at a time: 0 free (game), 1 given (stub, first call), 2 filled (stub,
//! second call).
//!
//! The DOS block (DPMI 0100h, 34 KB below 1 MB, where linear = physical in DOS/32A's
//! flat model):
//!
//! ```text
//! 0000  the receiver stub (real-mode code)
//! 0100  u16 head (next slot the stub gives), u32 dropped, u32 received, u32 too big
//! 0180  scratch: the access_type type bytes, get_address's MAC, driver_info's name
//! 0200  the frame being sent (1536 bytes)
//! 0800  16 slots of 2048 bytes: u16 state, u16 length, 12 spare, then the frame
//! ```
//!
//! `/PKTTEST [/PKTINT:0x60] [/IP:A.B.C.D]` logs the driver, the MAC, sends an ARP
//! request for the gateway (10.0.2.2 by default, SLiRP's) and counts what arrives for 5 s.

use crate::dos::{self, Regs};
use crate::dpmi::{self, RealModeRegs};
use alloc::format;
use alloc::string::String;
use core::ptr::{read_volatile, write_volatile};

/// The software interrupts a packet driver may sit on.
pub const INT_FIRST: u8 = 0x60;
pub const INT_LAST: u8 = 0x80;

const OFF_DROPS: u32 = 0x104;
const OFF_COUNT: u32 = 0x108;
const OFF_BIG: u32 = 0x10C;
const OFF_SCRATCH: u32 = 0x180;
const OFF_TX: u32 = 0x200;
const TX_MAX: usize = 1536;
const OFF_SLOTS: u32 = 0x800;
const SLOT_SIZE: u32 = 0x800;
const SLOT_DATA: u32 = 16;
const SLOTS: u32 = 16;
/// The frames the stub takes (an Ethernet frame is at most 1514 bytes without the CRC).
const FRAME_MAX: usize = 1536;
const BLOCK: u32 = OFF_SLOTS + SLOTS * SLOT_SIZE;

pub const ETH_IPV4: u16 = 0x0800;
pub const ETH_ARP: u16 = 0x0806;

// The receiver, 16-bit real-mode code copied to offset 0 of the DOS block (so CS:0 is
// its start; the offsets below are the block layout's). Kept in .rodata: the P5 audit
// disassembles only the 32-bit .text.
core::arch::global_asm!(
    ".section .rodata.pktstub,\"a\",@progbits",
    ".globl ascent_pkt_stub",
    "ascent_pkt_stub:",
    ".code16",
    "    or ax, ax",
    "    jnz 3f",
    // First call: CX = the frame's length; answer ES:DI = where to put it, or 0:0.
    "    cmp cx, 1536",
    "    ja 4f",
    "    push bx",
    "    push si",
    "    mov bx, word ptr cs:[0x100]",
    "    mov si, bx",
    "    shl si, 11",
    "    add si, 0x800",
    "    cmp word ptr cs:[si], 0",
    "    jne 1f",
    "    mov word ptr cs:[si], 1",
    "    mov word ptr cs:[si + 2], cx",
    "    inc bx",
    "    and bx, 15",
    "    mov word ptr cs:[0x100], bx",
    "    mov di, si",
    "    add di, 16",
    "    push cs",
    "    pop es",
    "    pop si",
    "    pop bx",
    "    .byte 0xcb", // retf (LLVM encodes `retf` as the 32-bit 66 CB here)
    "1:  pop si",
    "    pop bx",
    "    add word ptr cs:[0x104], 1",
    "    adc word ptr cs:[0x106], 0",
    "    jmp 5f",
    "4:  add word ptr cs:[0x10C], 1",
    "    adc word ptr cs:[0x10E], 0",
    "5:  xor di, di",
    "    mov es, di",
    "    .byte 0xcb", // retf (LLVM encodes `retf` as the 32-bit 66 CB here)
    // Second call: the frame is in DS:SI, the buffer we gave (slot + 16).
    "3:  push si",
    "    sub si, 16",
    "    mov word ptr cs:[si], 2",
    "    add word ptr cs:[0x108], 1",
    "    adc word ptr cs:[0x10A], 0",
    "    pop si",
    "    .byte 0xcb", // retf (LLVM encodes `retf` as the 32-bit 66 CB here)
    ".code32",
    ".globl ascent_pkt_stub_end",
    "ascent_pkt_stub_end:",
    ".text",
);

extern "C" {
    static ascent_pkt_stub: u8;
    static ascent_pkt_stub_end: u8;
}

/// What `driver_info` says.
#[derive(Clone, Debug)]
pub struct Info {
    pub version: u16,
    pub class: u8,
    pub typ: u16,
    pub number: u8,
    pub functionality: u8,
    pub name: String,
}

/// The driver in use, for the exit hook: (vector, handles, DOS block selector).
static mut ACTIVE: (u8, [u16; 2], u16) = (0, [0; 2], 0);

/// An open packet driver: its vector, our two handles and the DOS block.
pub struct PktDrv {
    pub vec: u8,
    pub info: Info,
    pub mac: [u8; 6],
    handles: [u16; 2],
    seg: u16,
    sel: u16,
    /// Linear address of the DOS block.
    lin: u32,
    /// The next slot to read.
    tail: u32,
    pub sent: u32,
    pub send_errors: u32,
    pub taken: u32,
}

fn err_name(code: u8) -> &'static str {
    match code {
        1 => "BAD_HANDLE",
        2 => "NO_CLASS",
        3 => "NO_TYPE",
        4 => "NO_NUMBER",
        5 => "BAD_TYPE",
        6 => "NO_MULTICAST",
        7 => "CANT_TERMINATE",
        8 => "BAD_MODE",
        9 => "NO_SPACE",
        10 => "TYPE_INUSE",
        11 => "BAD_COMMAND",
        12 => "CANT_SEND",
        13 => "CANT_SET",
        14 => "BAD_ADDRESS",
        15 => "CANT_RESET",
        _ => "error",
    }
}

/// The real-mode far pointer at interrupt vector `v` (the IVT at linear 0).
fn ivt(v: u8) -> (u16, u16) {
    let p = u32::from(v) * 4;
    let off = unsafe { read_volatile(p as *const u16) };
    let seg = unsafe { read_volatile((p + 2) as *const u16) };
    (seg, off)
}

/// Whether a packet driver answers on `v` ("PKT DRVR" at its handler + 3).
pub fn is_driver(v: u8) -> bool {
    let (seg, off) = ivt(v);
    if seg == 0 && off == 0 {
        return false;
    }
    let at = (u32::from(seg) << 4) + u32::from(off) + 3;
    let sig = b"PKT DRVR";
    (0..8).all(|i| unsafe { read_volatile((at + i) as *const u8) } == sig[i as usize])
}

/// The first vector from 60h to 80h with a packet driver.
pub fn find() -> Option<u8> {
    (INT_FIRST..=INT_LAST).find(|&v| is_driver(v))
}

/// `/PKTINT:0x60` (hex with or without 0x, or decimal 96..128).
pub fn int_option() -> Option<u8> {
    for t in dos::cmdline().split_whitespace() {
        if let Some(v) = t.strip_prefix("/PKTINT:") {
            let v = v.trim_start_matches("0X");
            let n = u8::from_str_radix(v.trim_end_matches('H'), 16).ok().filter(|n| (INT_FIRST..=INT_LAST).contains(n));
            return n;
        }
    }
    None
}

/// DPMI 0100h: `paras` paragraphs of DOS memory -> (segment, selector).
fn dos_alloc(paras: u16) -> Result<(u16, u16), u16> {
    let mut r = Regs { eax: 0x0100, ebx: u32::from(paras), ..Default::default() };
    dos::int31(&mut r);
    if r.carry() { Err(r.eax as u16) } else { Ok((r.eax as u16, r.edx as u16)) }
}

fn dos_free(sel: u16) {
    let mut r = Regs { eax: 0x0101, edx: u32::from(sel), ..Default::default() };
    dos::int31(&mut r);
}

/// Calls the driver on `vec` with these real-mode registers; Err(DH) when it sets carry.
fn call(vec: u8, rm: &mut RealModeRegs) -> Result<(), u8> {
    rm.flags = 0;
    rm.ss = 0;
    rm.sp = 0;
    if dpmi::real_mode_int(vec, rm).is_err() {
        return Err(0xFF);
    }
    let flags = rm.flags;
    if flags & 1 != 0 {
        let edx = rm.edx;
        Err((edx >> 8) as u8)
    } else {
        Ok(())
    }
}

fn release(vec: u8, handle: u16) -> Result<(), u8> {
    let mut rm = RealModeRegs { eax: 0x0300, ebx: u32::from(handle), ..Default::default() };
    call(vec, &mut rm)
}

/// The exit hook (`dos::exit`, the panic path too): the handles back to the driver, the
/// DOS block freed. A no-op when nothing is open.
pub fn emergency_release() {
    let (vec, handles, sel) = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(ACTIVE), (0, [0; 2], 0)) };
    if vec == 0 {
        return;
    }
    for h in handles {
        if h != 0 {
            let _ = release(vec, h);
        }
    }
    if sel != 0 {
        dos_free(sel);
    }
}

impl PktDrv {
    /// Finds the driver (on `vec`, or the first from 60h to 80h), asks for IPv4 and ARP
    /// frames and the MAC. Says what it found or why not.
    pub fn open(vec: Option<u8>) -> Result<PktDrv, String> {
        let vec = match vec {
            Some(v) if is_driver(v) => v,
            Some(v) => return Err(format!("no packet driver at INT {:#04x}", v)),
            None => find().ok_or_else(|| String::from("no packet driver loaded (INT 60h-80h); load the card's packet driver first, e.g. NE2000 0x60 10 0x300"))?,
        };
        // driver_info
        let mut rm = RealModeRegs { eax: 0x01FF, ebx: 0, ..Default::default() };
        call(vec, &mut rm).map_err(|e| format!("driver_info failed ({})", err_name(e)))?;
        let (eax, ebx, ecx, edx, esi, ds) = (rm.eax, rm.ebx, rm.ecx, rm.edx, rm.esi, rm.ds);
        let name_at = (u32::from(ds) << 4) + (esi & 0xFFFF);
        let mut name = String::new();
        for i in 0..32 {
            let c = unsafe { read_volatile((name_at + i) as *const u8) };
            if c == 0 {
                break;
            }
            name.push(if c.is_ascii_graphic() || c == b' ' { c as char } else { '?' });
        }
        let info = Info { version: ebx as u16, class: (ecx >> 8) as u8, typ: edx as u16, number: ecx as u8, functionality: eax as u8, name };
        if info.class != 1 {
            return Err(format!("packet driver \"{}\" is class {}, not Ethernet II (1)", info.name, info.class));
        }
        // The DOS block, the stub in it.
        let paras = (BLOCK / 16) as u16;
        let (seg, sel) = dos_alloc(paras).map_err(|e| format!("no {} KB of DOS memory for the receive ring (DPMI 0100h error {:#06x})", BLOCK / 1024, e))?;
        let lin = u32::from(seg) << 4;
        unsafe {
            core::ptr::write_bytes(lin as *mut u8, 0, BLOCK as usize);
            let s = core::ptr::addr_of!(ascent_pkt_stub);
            let n = core::ptr::addr_of!(ascent_pkt_stub_end) as usize - s as usize;
            core::ptr::copy_nonoverlapping(s, lin as *mut u8, n.min(0x100));
        }
        let mut d = PktDrv { vec, info, mac: [0; 6], handles: [0; 2], seg, sel, lin, tail: 0, sent: 0, send_errors: 0, taken: 0 };
        unsafe { ACTIVE = (vec, [0; 2], sel) };
        for (i, ty) in [ETH_IPV4, ETH_ARP].into_iter().enumerate() {
            unsafe { write_volatile((lin + OFF_SCRATCH) as *mut [u8; 2], ty.to_be_bytes()) };
            let mut rm = RealModeRegs {
                eax: 0x0200 | u32::from(d.info.class),
                ebx: 0xFFFF,
                edx: u32::from(d.info.number),
                ecx: 2,
                esi: OFF_SCRATCH,
                ds: seg,
                edi: 0,
                es: seg,
                ..Default::default()
            };
            match call(vec, &mut rm) {
                Ok(()) => {
                    d.handles[i] = rm.eax as u16;
                    unsafe { ACTIVE.1[i] = d.handles[i] };
                }
                Err(e) => return Err(format!("access_type {:04x}h refused ({})", ty, err_name(e))),
            }
        }
        // get_address
        let mut rm = RealModeRegs { eax: 0x0600, ebx: u32::from(d.handles[0]), ecx: 6, edi: OFF_SCRATCH + 16, es: seg, ..Default::default() };
        call(vec, &mut rm).map_err(|e| format!("get_address failed ({})", err_name(e)))?;
        for i in 0..6 {
            d.mac[i] = unsafe { read_volatile((lin + OFF_SCRATCH + 16 + i as u32) as *const u8) };
        }
        Ok(d)
    }

    /// The next frame the driver handed over, copied into `buf`; its length.
    pub fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        let slot = self.lin + OFF_SLOTS + self.tail * SLOT_SIZE;
        if unsafe { read_volatile(slot as *const u16) } != 2 {
            return None;
        }
        let n = usize::from(unsafe { read_volatile((slot + 2) as *const u16) }).min(FRAME_MAX).min(buf.len());
        unsafe { core::ptr::copy_nonoverlapping((slot + SLOT_DATA) as *const u8, buf.as_mut_ptr(), n) };
        unsafe { write_volatile(slot as *mut u16, 0) };
        self.tail = (self.tail + 1) % SLOTS;
        self.taken += 1;
        Some(n)
    }

    /// Sends one frame (destination MAC first; padded to 60 bytes). False if the driver
    /// refused it.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > TX_MAX || frame.len() < 14 {
            self.send_errors += 1;
            return false;
        }
        let len = frame.len().max(60);
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), (self.lin + OFF_TX) as *mut u8, frame.len());
            core::ptr::write_bytes((self.lin + OFF_TX + frame.len() as u32) as *mut u8, 0, len - frame.len());
        }
        let mut rm = RealModeRegs { eax: 0x0400, ecx: len as u32, esi: OFF_TX, ds: self.seg, ..Default::default() };
        match call(self.vec, &mut rm) {
            Ok(()) => {
                self.sent += 1;
                true
            }
            Err(_) => {
                self.send_errors += 1;
                false
            }
        }
    }

    /// (frames received by the stub, dropped for want of a free slot, dropped as too big).
    pub fn counts(&self) -> (u32, u32, u32) {
        let r = |o: u32| unsafe { read_volatile((self.lin + o) as *const u32) };
        (r(OFF_COUNT), r(OFF_DROPS), r(OFF_BIG))
    }

    /// Conventional memory the ring takes.
    pub fn dos_bytes() -> u32 {
        BLOCK
    }

    /// The handles back, the DOS block freed.
    pub fn close(&mut self) {
        if self.sel != 0 {
            emergency_release();
            self.sel = 0;
        }
    }
}

impl Drop for PktDrv {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn ip_text(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

/// `A.B.C.D`.
pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let mut a = [0u8; 4];
    let mut parts = s.split('.');
    for x in a.iter_mut() {
        *x = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(a)
}

/// An Ethernet ARP request "who has `target`, tell `me`".
pub fn arp_request(mac: [u8; 6], me: [u8; 4], target: [u8; 4]) -> alloc::vec::Vec<u8> {
    let mut f = alloc::vec::Vec::with_capacity(42);
    f.extend_from_slice(&[0xFF; 6]);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&[0x08, 0x06, 0, 1, 0x08, 0x00, 6, 4, 0, 1]);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&me);
    f.extend_from_slice(&[0; 6]);
    f.extend_from_slice(&target);
    f
}

pub fn mac_text(m: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// `/PKTTEST`: the driver, the MAC, an ARP request for the gateway, and the frames that
/// arrive in 5 s. Returns the exit code (0 = it works).
pub fn pkt_test() -> u8 {
    crate::ticks::calibrate();
    let mut checks = crate::systest::Checks::new();
    println!("Ascent DOS /PKTTEST: the packet driver");
    let mut d = match PktDrv::open(int_option()) {
        Ok(d) => d,
        Err(e) => {
            println!("  {}", e);
            checks.check("packet driver", false, &e);
            return checks.finish();
        }
    };
    let i = &d.info;
    println!("  packet driver at INT {:#04x}: \"{}\" version {}, class {} type {} number {} functionality {} ({})", d.vec, i.name, i.version, i.class, i.typ, i.number, i.functionality,
        match i.functionality { 1 => "basic", 2 => "basic+extended", 5 => "basic+high-performance", 6 => "all", _ => "?" });
    println!("  handles: IPv4 {:#06x}, ARP {:#06x}; MAC {}; receive ring {} KB of DOS memory at {:04x}:0000", d.handles[0], d.handles[1], mac_text(&d.mac), PktDrv::dos_bytes() / 1024, d.seg);
    checks.check("packet driver found, IPv4 and ARP handles", true, &format!("INT {:#04x} \"{}\"", d.vec, d.info.name));
    checks.check("MAC address", d.mac != [0; 6] && d.mac != [0xFF; 6], &mac_text(&d.mac));
    // An ARP request for the gateway: something to answer on a quiet network (SLiRP sends
    // nothing on its own).
    let opt = |k: &str| dos::cmdline().split_whitespace().find_map(|t| t.strip_prefix(k).and_then(parse_ip));
    let me = opt("/IP:").unwrap_or([10, 0, 2, 15]);
    let gw = opt("/GW:").unwrap_or([10, 0, 2, 2]);
    let arp = arp_request(d.mac, me, gw);
    let sent = d.send(&arp);
    println!("  ARP request who-has {} tell {}: {}", ip_text(gw), ip_text(me), if sent { "sent" } else { "send_pkt FAILED" });
    let t0 = crate::ticks::now_us();
    let mut buf = [0u8; 1600];
    let (mut n, mut ipv4, mut arps, mut bytes, mut gw_mac) = (0u32, 0u32, 0u32, 0u64, None);
    while crate::ticks::now_us() - t0 < 5_000_000 {
        while let Some(len) = d.recv(&mut buf) {
            n += 1;
            bytes += len as u64;
            let ty = u16::from_be_bytes([buf[12], buf[13]]);
            match ty {
                ETH_IPV4 => ipv4 += 1,
                ETH_ARP => {
                    arps += 1;
                    if len >= 42 && buf[20..22] == [0, 2] && buf[28..32] == gw {
                        let mut m = [0u8; 6];
                        m.copy_from_slice(&buf[22..28]);
                        if gw_mac.is_none() {
                            println!("  [{:.2}s] ARP reply: {} is at {}", (crate::ticks::now_us() - t0) as f32 / 1e6, ip_text(gw), mac_text(&m));
                        }
                        gw_mac = Some(m);
                    }
                }
                _ => {}
            }
            if n <= 8 {
                println!("  frame {}: {} bytes, type {:04x}h from {}", n, len, ty, mac_text(&[buf[6], buf[7], buf[8], buf[9], buf[10], buf[11]]));
            }
        }
    }
    let (count, drops, big) = d.counts();
    println!("  5 s: {} frames taken ({} IPv4, {} ARP, {} bytes); the stub counted {}, dropped {} (ring full) and {} (too big); sent {}, {} send errors", n, ipv4, arps, bytes, count, drops, big, d.sent, d.send_errors);
    checks.check("send_pkt", sent, "");
    checks.check("frames received", n > 0, &format!("{} frames", n));
    checks.check("ARP reply from the gateway", gw_mac.is_some(), &ip_text(gw));
    d.close();
    println!("  released the handles and the DOS block");
    checks.finish()
}
