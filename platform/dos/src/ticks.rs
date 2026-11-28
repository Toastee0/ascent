//! Time for everything that is not the renderer: microseconds from the 8254 (the BIOS
//! tick count at 0040:006C plus the latched channel-0 count, as `fly.rs` reads it) and
//! the Pentium's time-stamp counter, calibrated against it, for the engine's per-tick
//! profile (`Game::prof.clock`) and the mixer's cost.
//!
//! The 8254 read is about 3 us (four port accesses); the TSC read is one instruction. The
//! 8254 runs at 1,193,182 Hz in mode 3 (each half period counted down by 2), so the
//! resolution is about 1.7 us and the clock never goes backwards inside a tick.

use crate::dos;
use core::sync::atomic::{AtomicU32, Ordering};

fn bios_ticks() -> u32 {
    unsafe { core::ptr::read_volatile(0x46C as *const u32) }
}

/// The last value `now_us` returned (read and written with interrupts off).
static mut LAST_US: u64 = 0;

/// Microseconds since midnight (the BIOS tick count's origin), from the 8254.
///
/// Read with interrupts off. The counter wraps a few microseconds before the IRQ0 handler
/// counts the tick, so a read in that window comes out one tick (54,925 us) early: the
/// emulator showed 3 such backward steps in 115,000 reads. A value more than half a tick
/// below the previous one is taken to be that and moved on by a tick. (The PIC's request
/// bit is no help: 86Box keeps it set for the whole first half period.)
pub fn now_us() -> u64 {
    let flags: u32;
    unsafe { core::arch::asm!("pushfd", "pop {0}", "cli", out(reg) flags) };
    let (t1, out, count) = unsafe {
        let t1 = bios_ticks();
        dos::outb(0x43, 0xC2); // read-back: latch status and count of counter 0
        let status = dos::inb(0x40);
        let lo = dos::inb(0x40);
        let hi = dos::inb(0x40);
        (t1, status & 0x80 != 0, u32::from(hi) << 8 | u32::from(lo))
    };
    // Mode 3: the count steps by 2, 65536 -> 0, in each half of the 65536-clock period;
    // OUT is high in the first half.
    let clocks = t1 as u64 * 65536 + if out { 0 } else { 32768 } + ((65536 - count as u64) / 2);
    let mut us = clocks * 1000 / 1193;
    unsafe {
        let last = LAST_US;
        if us < last && last - us > TICK_US / 2 && last - us < TICK_US * 3 / 2 {
            us = (clocks + 65536) * 1000 / 1193;
        }
        if us > LAST_US {
            LAST_US = us;
        }
        if flags & 0x200 != 0 {
            core::arch::asm!("sti");
        }
    }
    us
}

/// One BIOS tick in microseconds (65536 / 1.193182 MHz).
pub const TICK_US: u64 = 54_925;

/// The raw 8254 channel-0 count (latched), for short intervals such as the game port's
/// one-shots: it counts down by 2 per 1/1193182 s in mode 3.
pub fn pit_count() -> u16 {
    unsafe {
        dos::outb(0x43, 0x00); // counter latch, channel 0
        let lo = dos::inb(0x40);
        let hi = dos::inb(0x40);
        u16::from(hi) << 8 | u16::from(lo)
    }
}

#[inline(always)]
pub fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags)) };
    (hi as u64) << 32 | lo as u64
}

/// TSC ticks per microsecond (the CPU clock in MHz), measured by `calibrate`.
static TSC_MHZ: AtomicU32 = AtomicU32::new(0);

/// Times one BIOS tick (54.9 ms) on the TSC; returns the CPU clock in MHz (166 on a
/// P166). Called once at start-up.
pub fn calibrate() -> u32 {
    let t0 = bios_ticks();
    let mut spins = 0u32;
    while bios_ticks() == t0 && spins < 100_000_000 {
        spins += 1;
    }
    let (a, ta) = (rdtsc(), now_us());
    let t1 = bios_ticks();
    spins = 0;
    while bios_ticks() == t1 && spins < 100_000_000 {
        spins += 1;
    }
    let (b, tb) = (rdtsc(), now_us());
    let us = tb.saturating_sub(ta).max(1);
    let mhz = (b.wrapping_sub(a) / us).clamp(1, 10_000) as u32;
    TSC_MHZ.store(mhz, Ordering::Relaxed);
    mhz
}

pub fn mhz() -> u32 {
    TSC_MHZ.load(Ordering::Relaxed).max(1)
}

/// TSC cycles to microseconds.
pub fn tsc_us(cycles: u64) -> u64 {
    cycles / u64::from(mhz())
}

/// For `Game::prof.clock` (a plain `fn() -> u64`).
pub fn tsc() -> u64 {
    rdtsc()
}

/// Busy-waits `us` microseconds on the 8254.
pub fn delay_us(us: u64) {
    let t = now_us();
    while now_us().wrapping_sub(t) < us {
        core::hint::spin_loop();
    }
}
