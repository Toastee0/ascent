//! C ABI for the NV1 emulation core. One opaque `Nv1Core` per emulated card; all calls happen on
//! the emulator's CPU thread. VRAM is owned by the host (86Box's `svga_t`) and passed per call.
//! The header is `include/nv1_core.h`.
//!
//! Every entry point catches panics, because unwinding into C is undefined behaviour. (The
//! workspace builds with `panic = "abort"`, so in practice a panic aborts the emulator.)

use nv1_model::{Config, Nv1, SysMem};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub struct Nv1Core {
    nv: Nv1,
}

fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

unsafe fn vram<'a>(p: *mut u8, len: u32) -> &'a mut [u8] {
    if p.is_null() || len == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(p, len as usize)
    }
}

/// Create a core. `boot0` = 0 selects the default PMC_BOOT_0 (STG-2000 rev B).
#[no_mangle]
pub extern "C" fn nv1_core_new(vram_size: u32, boot0: u32) -> *mut Nv1Core {
    guard(std::ptr::null_mut(), || {
        let mut cfg = Config { vram_size, ..Config::default() };
        if boot0 != 0 {
            cfg.boot0 = boot0;
        }
        Box::into_raw(Box::new(Nv1Core { nv: Nv1::new(cfg) }))
    })
}

/// # Safety
/// `c` must come from `nv1_core_new` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_free(c: *mut Nv1Core) {
    if !c.is_null() {
        drop(Box::from_raw(c));
    }
}

/// # Safety
/// `c` must be a live core.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_reset(c: *mut Nv1Core) {
    guard((), || (*c).nv.reset())
}

/// 32-bit read at a BAR0 offset. `vram` must be `vram_len` bytes (a power of two).
/// # Safety
/// `c` must be a live core, `vram` valid for `vram_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_read32(c: *mut Nv1Core, addr: u32, vram: *mut u8, vram_len: u32) -> u32 {
    let v = self::vram(vram, vram_len);
    guard(0, || (*c).nv.read32(addr, v))
}

/// # Safety
/// As for `nv1_core_read32`.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_write32(c: *mut Nv1Core, addr: u32, val: u32, vram: *mut u8, vram_len: u32) {
    let v = self::vram(vram, vram_len);
    guard((), || (*c).nv.write32(addr, val, v))
}

/// Host memory callbacks for PDMA: `read(ctx, phys, buf, len)` / `write(ctx, phys, buf, len)`.
pub type MemFn = unsafe extern "C" fn(ctx: *mut std::ffi::c_void, addr: u32, buf: *mut u8, len: u32);

struct CMem {
    ctx: *mut std::ffi::c_void,
    read: MemFn,
    write: MemFn,
}

impl SysMem for CMem {
    fn read(&mut self, addr: u32, buf: &mut [u8]) {
        unsafe { (self.read)(self.ctx, addr, buf.as_mut_ptr(), buf.len() as u32) }
    }
    fn write(&mut self, addr: u32, buf: &[u8]) {
        unsafe { (self.write)(self.ctx, addr, buf.as_ptr() as *mut u8, buf.len() as u32) }
    }
}

/// Attach host memory for DMA context objects.
/// # Safety
/// `c` must be a live core; the callbacks must stay valid for its lifetime.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_set_sysmem(c: *mut Nv1Core, ctx: *mut std::ffi::c_void, read: MemFn, write: MemFn) {
    guard((), || (*c).nv.set_sysmem(Box::new(CMem { ctx, read, write })))
}

/// Level of the PCI INTA line.
/// # Safety
/// `c` must be a live core.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_irq(c: *mut Nv1Core) -> i32 {
    guard(0, || (*c).nv.irq_asserted() as i32)
}

/// # Safety
/// `c` must be a live core.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_vblank(c: *mut Nv1Core, start: i32) {
    guard((), || if start != 0 { (*c).nv.vblank_start() } else { (*c).nv.vblank_end() })
}

/// # Safety
/// `c` must be a live core.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_advance_ns(c: *mut Nv1Core, ns: u64) {
    guard((), || (*c).nv.advance_ns(ns))
}

/// VRAM bytes [lo, hi) written by the core since the last call. Returns 0 if none.
/// # Safety
/// `c` must be a live core; `lo`/`hi` valid pointers.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_take_dirty(c: *mut Nv1Core, lo: *mut u32, hi: *mut u32) -> i32 {
    guard(0, || match (*c).nv.take_dirty() {
        Some((a, b)) => {
            *lo = a;
            *hi = b;
            1
        }
        None => 0,
    })
}

/// Native scan-out parameters: out[0..5] = start, pitch (bytes), width, height, bpp.
/// # Safety
/// `c` must be a live core, `out` valid for 5 u32s.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_display(c: *mut Nv1Core, out: *mut u32) {
    guard((), || {
        let s = (*c).nv.display();
        let o = std::slice::from_raw_parts_mut(out, 5);
        o.copy_from_slice(&[s.base, s.pitch, s.width, s.height, s.bpp]);
    })
}

/// Counters for the log: out[0..7] = user writes, methods, binds, cache errors, PGRAPH traps,
/// runouts, password writes.
/// # Safety
/// `c` must be a live core, `out` valid for 7 u64s.
#[no_mangle]
pub unsafe extern "C" fn nv1_core_stats(c: *mut Nv1Core, out: *mut u64) {
    guard((), || {
        let s = (*c).nv.stats;
        let o = std::slice::from_raw_parts_mut(out, 7);
        o.copy_from_slice(&[s.user_writes, s.methods, s.binds, s.cache_errors, s.pgraph_traps, s.runouts, s.password_writes]);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_abi_round_trip() {
        let mut vram = vec![0u8; 2 << 20];
        unsafe {
            let c = nv1_core_new(2 << 20, 0);
            let boot0 = nv1_core_read32(c, 0, vram.as_mut_ptr(), vram.len() as u32);
            assert_eq!((boot0 >> 16) & 0xFF, 1);
            nv1_core_write32(c, 0x100_0000, 0xDEAD_BEEF, vram.as_mut_ptr(), vram.len() as u32);
            assert_eq!(&vram[..4], &0xDEAD_BEEFu32.to_le_bytes());
            let (mut lo, mut hi) = (0, 0);
            assert_eq!(nv1_core_take_dirty(c, &mut lo, &mut hi), 1);
            assert_eq!((lo, hi), (0, 4));
            nv1_core_free(c);
        }
    }
}
