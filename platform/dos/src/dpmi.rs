//! DPMI (INT 31h) services used by the spike.

use crate::dos::{int31, Regs};

#[derive(Debug)]
pub struct DpmiError(pub u16);

fn call(r: &mut Regs) -> Result<(), DpmiError> {
    int31(r);
    if r.carry() {
        Err(DpmiError(r.eax as u16))
    } else {
        Ok(())
    }
}

pub struct Version {
    pub major: u8,
    pub minor: u8,
    pub flags: u16,
    pub cpu: u8,
    pub pic_master: u8,
    pub pic_slave: u8,
}

/// AX=0400h Get DPMI version.
pub fn version() -> Version {
    let mut r = Regs { eax: 0x0400, ..Default::default() };
    int31(&mut r);
    Version {
        major: (r.eax >> 8) as u8,
        minor: r.eax as u8,
        flags: r.ebx as u16,
        cpu: r.ecx as u8,
        pic_master: (r.edx >> 8) as u8,
        pic_slave: r.edx as u8,
    }
}

/// AX=0500h: largest available free block in bytes.
pub fn largest_free_block() -> Result<u32, DpmiError> {
    let mut info = [0u32; 12];
    let mut r = Regs { eax: 0x0500, edi: info.as_mut_ptr() as u32, ..Default::default() };
    call(&mut r)?;
    Ok(info[0])
}

pub struct MemBlock {
    pub linear: u32,
    pub handle: u32,
    pub size: u32,
}

/// AX=0501h Allocate memory block. In a zero-based flat model the returned
/// linear address is directly usable as a pointer.
pub fn alloc(size: u32) -> Result<MemBlock, DpmiError> {
    let mut r = Regs {
        eax: 0x0501,
        ebx: size >> 16,
        ecx: size & 0xFFFF,
        ..Default::default()
    };
    call(&mut r)?;
    Ok(MemBlock {
        linear: ((r.ebx & 0xFFFF) << 16) | (r.ecx & 0xFFFF),
        handle: ((r.esi & 0xFFFF) << 16) | (r.edi & 0xFFFF),
        size,
    })
}

/// AX=0800h Physical address mapping. Returns the linear address.
/// Per the DPMI 0.9 spec this is only for addresses >= 1MB; DOS/32A returns
/// error 8021h below 1MB (the first MB is already identity-mapped).
pub fn map_physical(phys: u32, size: u32) -> Result<u32, DpmiError> {
    let mut r = Regs {
        eax: 0x0800,
        ebx: phys >> 16,
        ecx: phys & 0xFFFF,
        esi: size >> 16,
        edi: size & 0xFFFF,
        ..Default::default()
    };
    call(&mut r)?;
    Ok(((r.ebx & 0xFFFF) << 16) | (r.ecx & 0xFFFF))
}

/// AX=0801h Free physical address mapping (DPMI 1.0; many 0.9 hosts lack it).
pub fn unmap_physical(linear: u32) -> Result<(), DpmiError> {
    let mut r = Regs {
        eax: 0x0801,
        ebx: linear >> 16,
        ecx: linear & 0xFFFF,
        ..Default::default()
    };
    call(&mut r)
}

/// AX=0006h Get segment base address of a selector (linear).
pub fn selector_base(sel: u16) -> Result<u32, DpmiError> {
    let mut r = Regs { eax: 0x0006, ebx: sel as u32, ..Default::default() };
    call(&mut r)?;
    Ok(((r.ecx & 0xFFFF) << 16) | (r.edx & 0xFFFF))
}

/// AX=0600h Lock linear region (needed for IRQ handlers under VM hosts).
pub fn lock_linear(addr: u32, size: u32) -> Result<(), DpmiError> {
    let mut r = Regs {
        eax: 0x0600,
        ebx: addr >> 16,
        ecx: addr & 0xFFFF,
        esi: size >> 16,
        edi: size & 0xFFFF,
        ..Default::default()
    };
    call(&mut r)
}

/// AX=0204h Get protected-mode interrupt vector -> (selector, offset).
pub fn get_pm_vector(int: u8) -> (u16, u32) {
    let mut r = Regs { eax: 0x0204, ebx: int as u32, ..Default::default() };
    int31(&mut r);
    (r.ecx as u16, r.edx)
}

/// AX=0205h Set protected-mode interrupt vector.
pub fn set_pm_vector(int: u8, sel: u16, off: u32) -> Result<(), DpmiError> {
    let mut r = Regs { eax: 0x0205, ebx: int as u32, ecx: sel as u32, edx: off, ..Default::default() };
    call(&mut r)
}

/// DPMI real-mode call structure (AX=0300h..0302h).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct RealModeRegs {
    pub edi: u32,
    pub esi: u32,
    pub ebp: u32,
    pub reserved: u32,
    pub ebx: u32,
    pub edx: u32,
    pub ecx: u32,
    pub eax: u32,
    pub flags: u16,
    pub es: u16,
    pub ds: u16,
    pub fs: u16,
    pub gs: u16,
    pub ip: u16,
    pub cs: u16,
    pub sp: u16,
    pub ss: u16,
}

/// AX=0300h Simulate real-mode interrupt (SS:SP=0 -> host supplies a stack).
/// Requires ES = our flat data selector (set up in `_start`).
pub fn real_mode_int(int: u8, rm: &mut RealModeRegs) -> Result<(), DpmiError> {
    let mut r = Regs {
        eax: 0x0300,
        ebx: int as u32,
        ecx: 0,
        edi: rm as *mut RealModeRegs as u32,
        ..Default::default()
    };
    call(&mut r)
}
