//! Microseconds for frame timing: the NV1's PTIMER (a free-running nanosecond counter)
//! when it runs, else the 8254: BIOS tick count (0x46C) plus the latched channel-0 count
//! and OUT state (mode 3 counts each half period twice). Never the bare 18.2 Hz tick.
//! Carc's NV1 (native17): PTIMER does not run without NVRM's init, the 8254 is used.

use crate::nv1::{self, Nv1};
use core::sync::atomic::{AtomicBool, Ordering};

/// PTIMER agreed with the 8254 at `open`; else every read is the 8254.
static PTIMER_OK: AtomicBool = AtomicBool::new(false);

pub fn ptimer_ns(nv: &Nv1) -> u64 {
    loop {
        let hi = nv.rd(nv1::PTIMER_TIME_1);
        let lo = nv.rd(nv1::PTIMER_TIME_0);
        if nv.rd(nv1::PTIMER_TIME_1) == hi {
            return (hi as u64) << 32 | lo as u64;
        }
    }
}

/// The 8254 through `ticks::now_us`: read with interrupts off and guarded against the
/// one-tick-early read in the window between the counter's wrap and IRQ0 (ticks.rs).
pub fn pit_us() -> u64 {
    crate::ticks::now_us()
}

/// Microseconds without touching the NV1: for timing CPU work (texture builds) where a
/// register read per call would be the wrong tool.
pub fn cheap_us() -> u64 {
    crate::ticks::now_us()
}

/// Decides which clock to use by timing one BIOS tick (55 ms) on both.
pub fn open(nv: &Nv1) {
    let ticks = || unsafe { core::ptr::read_volatile(0x46C as *const u32) };
    let t0 = ticks();
    let mut spins = 0u32;
    while ticks() == t0 && spins < 50_000_000 {
        spins += 1;
    }
    let (p0, q0) = (ptimer_ns(nv), pit_us());
    let t1 = ticks();
    spins = 0;
    while ticks() == t1 && spins < 50_000_000 {
        spins += 1;
    }
    let (p1, q1) = (ptimer_ns(nv), pit_us());
    let (dp, dq) = (p1.wrapping_sub(p0) / 1000, q1.wrapping_sub(q0));
    // One tick is 54,925 us; accept PTIMER if it agrees with the 8254 within 25%.
    let ok = dq > 0 && dp * 4 >= dq * 3 && dp * 3 <= dq * 4;
    println!("  clock: one BIOS tick = {} us on PTIMER, {} us on the 8254 -> {}", dp, dq, if ok { "PTIMER" } else { "8254 (PTIMER not running or off-rate)" });
    PTIMER_OK.store(ok, Ordering::Relaxed);
}

/// Microseconds, monotonic within a run. PTIMER: three register reads; 8254: four port
/// accesses (a few us on a real machine, so callers keep it out of tight loops).
pub fn now_us(nv: &Nv1) -> u64 {
    if PTIMER_OK.load(Ordering::Relaxed) {
        ptimer_ns(nv) / 1000
    } else {
        pit_us()
    }
}
