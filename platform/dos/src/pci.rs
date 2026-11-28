//! PCI configuration space access.
//!
//! Primary path: configuration mechanism #1 (ports 0CF8h/0CFCh) - what every
//! Pentium-era PCI chipset (430FX/HX/VX/TX etc.) implements. The PCI BIOS
//! (INT 1Ah AX=B101h, via DPMI real-mode simulation) is queried for presence,
//! version, mechanism and last bus number.

use crate::dpmi::{self, RealModeRegs};

#[inline(always)]
pub unsafe fn outl(port: u16, v: u32) {
    core::arch::asm!("out dx, eax", in("dx") port, in("eax") v, options(nomem, nostack, preserves_flags));
}

#[inline(always)]
pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    core::arch::asm!("in eax, dx", in("dx") port, out("eax") v, options(nomem, nostack, preserves_flags));
    v
}

pub fn config_read32(bus: u8, dev: u8, func: u8, reg: u8) -> u32 {
    let addr = 0x8000_0000u32
        | (bus as u32) << 16
        | ((dev as u32) & 0x1F) << 11
        | ((func as u32) & 7) << 8
        | (reg as u32 & 0xFC);
    unsafe {
        outl(0xCF8, addr);
        let v = inl(0xCFC);
        outl(0xCF8, 0);
        v
    }
}

pub struct PciBios {
    pub hw_mechanism: u8,
    pub version_major: u8,
    pub version_minor: u8,
    pub last_bus: u8,
}

/// INT 1Ah AX=B101h PCI BIOS installation check (through DPMI 0300h).
pub fn bios_present() -> Option<PciBios> {
    let mut rm = RealModeRegs { eax: 0xB101, edi: 0, ..Default::default() };
    if dpmi::real_mode_int(0x1A, &mut rm).is_err() {
        return None;
    }
    let (eax, ebx, ecx, edx, flags) = (rm.eax, rm.ebx, rm.ecx, rm.edx, rm.flags);
    // EDX = "PCI " (20494350h), AH = 0, CF clear
    if edx != 0x2049_4350 || (eax >> 8) & 0xFF != 0 || flags & 1 != 0 {
        return None;
    }
    Some(PciBios {
        hw_mechanism: eax as u8,
        version_major: (ebx >> 8) as u8,
        version_minor: ebx as u8,
        last_bus: ecx as u8,
    })
}

/// Probe for config mechanism #1 the standard way (write 80000000h, read back).
pub fn mechanism1_present() -> bool {
    unsafe {
        let saved = inl(0xCF8);
        outl(0xCF8, 0x8000_0000);
        let v = inl(0xCF8);
        outl(0xCF8, saved);
        v == 0x8000_0000
    }
}

#[derive(Clone, Copy)]
pub struct Device {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor: u16,
    pub device: u16,
    pub class: u32, // class:subclass:progif (24 bits)
    pub bar0: u32,
    pub bar1: u32,
}

pub fn enumerate(last_bus: u8, mut f: impl FnMut(Device)) {
    for bus in 0..=last_bus {
        for dev in 0..32u8 {
            let id = config_read32(bus, dev, 0, 0);
            if id & 0xFFFF == 0xFFFF {
                continue;
            }
            let hdr = (config_read32(bus, dev, 0, 0x0C) >> 16) as u8;
            let nfunc = if hdr & 0x80 != 0 { 8 } else { 1 };
            for func in 0..nfunc {
                let id = config_read32(bus, dev, func, 0);
                if id & 0xFFFF == 0xFFFF {
                    continue;
                }
                let class = config_read32(bus, dev, func, 0x08) >> 8;
                f(Device {
                    bus,
                    dev,
                    func,
                    vendor: id as u16,
                    device: (id >> 16) as u16,
                    class,
                    bar0: config_read32(bus, dev, func, 0x10),
                    bar1: config_read32(bus, dev, func, 0x14),
                });
            }
        }
    }
}
