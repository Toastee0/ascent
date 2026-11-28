//! NV1 bare-metal checks (programming-model §G): find the card on PCI, map BAR0, read the boot
//! registers. With `/NV1DRAW` it also brings PFIFO/PGRAPH up the way NVIDIA's DOS resource manager
//! does and draws a solid rectangle and textured quads through channel 0, then switches the
//! display to the NV framebuffer. `/NV1FLY` (`fly.rs`) reuses the same bring-up, mode set,
//! context-switch and trap service, drain and restore through the `pub(crate)` items here.
//!
//! Read-only by default. The draw path writes RAMHT, PFIFO, PGRAPH, PFB and PRM registers; it never
//! touches the PAUTH password registers (§F).

use crate::{dpmi, pci};
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

const PMC_BOOT_0: u32 = 0x000000;
const PMC_INTR_0: u32 = 0x000100;
const PMC_ENABLE: u32 = 0x000200;
pub(crate) const PFIFO_INTR_0: u32 = 0x002100;
/// The runout buffer's pointers (RAMRO): equal = empty, the pusher's free count comes back.
const PFIFO_RUNOUT_PUT: u32 = 0x00002410;
const PFIFO_RUNOUT_GET: u32 = 0x00002420;
const PFIFO_CONFIG_0: u32 = 0x002200;
const PFIFO_CACHES: u32 = 0x002500;
const PFIFO_CACHE1_PUSH0: u32 = 0x003200;
const PFIFO_CACHE1_PUSH1: u32 = 0x003210;
pub(crate) const PFIFO_CACHE1_PUT: u32 = 0x003230;
const PFIFO_CACHE1_PULL0: u32 = 0x003240;
pub(crate) const PFIFO_CACHE1_GET: u32 = 0x003270;
const PFIFO_CACHE1_PULL1: u32 = 0x003250;
/// Per subchannel: the object the puller bound there (instance 15:0, device 22:16).
const PFIFO_CACHE1_CTX: u32 = 0x003280;
/// Queued commands: METHOD(i) = subchannel 15:13 | method 12:2, DATA(i) its value.
const PFIFO_CACHE1_METHOD: u32 = 0x003300;
/// PULL0 bit 4: the RAMHT lookup for the object being bound failed (the puller stops).
const PULL0_HASH_FAILED: u32 = 1 << 4;
const PGRAPH_DEBUG_0: u32 = 0x400080;
const PGRAPH_DEBUG_1: u32 = 0x400084;
const PGRAPH_DEBUG_2: u32 = 0x400088;
pub(crate) const PGRAPH_INTR_0: u32 = 0x400100;
pub(crate) const PGRAPH_INTR_1: u32 = 0x400104;
const PGRAPH_INTR_EN_0: u32 = 0x400140;
const PGRAPH_INTR_EN_1: u32 = 0x400144;
pub(crate) const PGRAPH_CTX_SWITCH: u32 = 0x400180;
pub(crate) const PGRAPH_CTX_CONTROL: u32 = 0x400190;
pub(crate) const PGRAPH_MISC: u32 = 0x4006A4;
pub(crate) const PGRAPH_TRAPPED_ADDR: u32 = 0x4006A8;
pub(crate) const PGRAPH_TRAPPED_DATA: u32 = 0x4006AC;
pub(crate) const PGRAPH_STATUS: u32 = 0x4006B0;
const PGRAPH_ABS_UCLIP_XMIN: u32 = 0x400460;
const PGRAPH_ABS_UCLIP_XMAX: u32 = 0x400464;
const PGRAPH_ABS_UCLIP_YMIN: u32 = 0x400468;
const PGRAPH_ABS_UCLIP_YMAX: u32 = 0x40046C;
const PGRAPH_ROP3: u32 = 0x400624;
const PGRAPH_PLANE_MASK: u32 = 0x400628;
const PGRAPH_BETA: u32 = 0x400630;
const PGRAPH_CANVAS_MISC: u32 = 0x400634;
const PGRAPH_CANVAS_MIN: u32 = 0x400688;
pub(crate) const PGRAPH_CANVAS_MAX: u32 = 0x40068C;
const PGRAPH_CLIP0_MIN: u32 = 0x400690;
const PGRAPH_CLIP0_MAX: u32 = 0x400694;
const PGRAPH_CLIP_MISC: u32 = 0x4006A0;
const PGRAPH_PATTERN_0: u32 = 0x400610;
const PGRAPH_PATTERN_1: u32 = 0x400614;
const PGRAPH_PATTERN_SHAPE: u32 = 0x400618;
const PGRAPH_MONO_COLOR0: u32 = 0x40061C;
const PGRAPH_MONO_COLOR1: u32 = 0x400620;
const PGRAPH_CHROMA: u32 = 0x40062C;
const PGRAPH_SOURCE_COLOR: u32 = 0x400654;
const PGRAPH_XY_LOGIC_MISC1: u32 = 0x400644;
const PGRAPH_DMA: u32 = 0x400680;
const PGRAPH_NOTIFY: u32 = 0x400684;
/// MISC as NVRM leaves it after a patch load (DOSDEMO trace): write-enables for fields
/// 2:0 with FIFO (bit 0), DMA (bit 4) and FLOWTHRU (bit 8) all on. initGr_'s 0x07000100
/// clears DMA; native tests 03-10 only ever turned FIFO back on, so the real chip ran
/// every method and wrote no pixel (the emulator ignores the DMA bit).
const MISC_RUN: u32 = 0x0700_0111;
/// PGRAPH_INTR_0 bit 4: a method came from a channel other than CTX_SWITCH's.
const PGRAPH_INTR_CONTEXT_SWITCH: u32 = 1 << 4;
/// PGRAPH_INTR_0 bit 8: vertical blank; it just ticks, nothing waits on it.
pub(crate) const PGRAPH_INTR_VBLANK: u32 = 1 << 8;
/// CTX_CONTROL (nv1_ref.h): DEVICE enabled (bit 28), CHID valid (bit 16), SWITCHING
/// idle (bit 24 clear). initGr_'s 0x10000000 leaves CHID invalid, so the first method
/// raises a context switch for the RM to finish.
const CTX_CONTROL_RUN: u32 = 0x1001_0000;
const PFB_BOOT_0: u32 = 0x600000;
const PRAM_CONFIG_0: u32 = 0x602200;
const PAUTH_DEBUG_0: u32 = 0x605080;
const PEXTDEV_BOOT_0: u32 = 0x608000;
pub(crate) const PRAMHT: u32 = 0x640000;
pub(crate) const USER: u32 = 0x800000;
pub(crate) const PDFB: u32 = 0x1000000;

// Objects: handle -> PGRAPH device (0x40 + hardware class).
const H_RECT: u32 = 0x4153_0001;
const H_QTM: u32 = 0x4153_0002;
const H_BTM: u32 = 0x4153_0003;
const DEV_RECT: u32 = 0x4C;
const DEV_BTM: u32 = 0x4D;
pub(crate) const DEV_QTM: u32 = 0x4E;
/// PFB_START: the byte offset scan-out starts at (0 or 0x100000 for the two buffers).
pub(crate) const PFB_START: u32 = 0x600400;
/// PTIMER free-running nanosecond counter, low and high words (0x101400/4).
pub(crate) const PTIMER_TIME_0: u32 = 0x101400;
pub(crate) const PTIMER_TIME_1: u32 = 0x101404;

/// RAMHT context word for a renderer drawn straight to the ITV (PATCH_ID | PATCH_CONFIG 0x17):
/// `device << 16 | 0x8017`, plus `5 << 9` for the second colour buffer (grValidateRender_
/// adds `((buf-1)*5 & 0xF) << 9`, emulator-notes W1) and bit 13 for an alpha texel format.
pub(crate) fn ctx_plain(dev: u32, buffer: u32, alpha: bool) -> u32 {
    dev << 16 | 0x8000 | 0x17 | (if buffer != 0 { 5 << 9 } else { 0 }) | (if alpha { 1 << 13 } else { 0 })
}

pub(crate) struct Nv1 {
    pub(crate) base: u32,
    /// The FIFO stopped taking methods: every later write is skipped (one report, not
    /// thousands; Carc's real NV1 stuck at the bilinear quad's texels, run from a DOS box).
    pub(crate) stuck: core::cell::Cell<bool>,
    /// Context switches acknowledged in `m` (the RM's job; see there).
    pub(crate) ctxsw: core::cell::Cell<u32>,
    /// Software-method and other PGRAPH traps acknowledged in `service`.
    pub(crate) traps: core::cell::Cell<u32>,
    /// The objects `write_ramht` last wrote (handle, context): what a failed lookup's
    /// retry writes again (native16 rewrote the draw test's objects instead).
    pub(crate) objects: core::cell::RefCell<Vec<(u32, u32)>>,
    /// Lines of the NV display mode set by `enter_mode` (400 or 480).
    pub(crate) lines: core::cell::Cell<u32>,
    /// Free-count accounting (`fifo_stats`).
    pub(crate) fifo: core::cell::Cell<FifoStats>,
    /// `stream` in full bursts: wait for all 124 bytes, write 31 dwords, one re-read each.
    pub(crate) burst: core::cell::Cell<bool>,
}

/// What the free-count flow control cost: reads of `free`, waits that found the FIFO
/// full (and their spins and microseconds), traps serviced while waiting.
#[derive(Clone, Copy, Default)]
pub(crate) struct FifoStats {
    pub free_reads: u32,
    pub waits: u32,
    pub spins: u32,
    pub wait_us: u64,
    pub serviced: u32,
}

impl FifoStats {
    pub(crate) fn minus(&self, o: &FifoStats) -> FifoStats {
        FifoStats { free_reads: self.free_reads - o.free_reads, waits: self.waits - o.waits, spins: self.spins - o.spins, wait_us: self.wait_us - o.wait_us, serviced: self.serviced - o.serviced }
    }
    pub(crate) fn plus(&self, o: &FifoStats) -> FifoStats {
        FifoStats { free_reads: self.free_reads + o.free_reads, waits: self.waits + o.waits, spins: self.spins + o.spins, wait_us: self.wait_us + o.wait_us, serviced: self.serviced + o.serviced }
    }
}

impl Nv1 {
    pub(crate) fn new(base: u32) -> Self {
        Nv1 { base, stuck: core::cell::Cell::new(false), ctxsw: core::cell::Cell::new(0), traps: core::cell::Cell::new(0), lines: core::cell::Cell::new(0), objects: core::cell::RefCell::new(Vec::new()), fifo: core::cell::Cell::new(FifoStats::default()), burst: core::cell::Cell::new(false) }
    }
    pub(crate) fn rd(&self, off: u32) -> u32 {
        unsafe { read_volatile((self.base + off) as *const u32) }
    }
    pub(crate) fn wr(&self, off: u32, v: u32) {
        unsafe { write_volatile((self.base + off) as *mut u32, v) }
    }
    /// Refills the free-byte budget of subchannel `sub` (NVLIB's FREE_COUNT: re-read
    /// `free & 0x7F` only when the cached budget runs out), servicing whatever PGRAPH
    /// raises meanwhile. False once the FIFO is stuck (reported once, drawing stops).
    pub(crate) fn wait_free(&self, free: &mut u32, sub: u32, mthd: u32) -> bool {
        self.wait_free_for(free, sub, mthd, 4)
    }

    /// `wait_free` for at least `want` bytes (<= 124, NVTR's guaranteed FIFO size). A read
    /// that finds too little starts a timed spin wait: the clock is read only then, so
    /// an unstalled stream costs one register read per refill and no clock.
    pub(crate) fn wait_free_for(&self, free: &mut u32, sub: u32, mthd: u32, want: u32) -> bool {
        let ctl = USER + sub * 0x2000;
        let mut st = self.fifo.get();
        let mut spins = 0u32;
        let mut t0 = 0u64;
        let mut waited = false;
        while *free < want {
            *free = self.rd(ctl + 0x10) & 0x7F;
            st.free_reads += 1;
            if *free >= want {
                break;
            }
            if !waited {
                waited = true;
                st.waits += 1;
                t0 = crate::clock::now_us(self);
            }
            spins += 1;
            st.spins += 1;
            if self.service(sub, mthd) {
                st.serviced += 1;
                spins = 0;
                continue;
            }
            if spins > 1_000_000 {
                self.fifo.set(st);
                self.stuck.set(true);
                println!("    FIFO stuck (free=0) at sub {} method {:#x}: PFIFO_INTR_0={:#x} PGRAPH_INTR_0={:#x} PGRAPH_INTR_1={:#x} GET={:#x} PUT={:#x}; drawing stopped",
                    sub, mthd, self.rd(PFIFO_INTR_0), self.rd(PGRAPH_INTR_0), self.rd(PGRAPH_INTR_1), self.rd(PFIFO_CACHE1_GET), self.rd(PFIFO_CACHE1_PUT));
                println!("    PGRAPH: STATUS={:#x} MISC={:#x} CTX_SWITCH={:#x} CTX_CONTROL={:#x} TRAPPED_ADDR={:#x} DATA={:#x}; PFIFO PULL0={:#x}",
                    self.rd(PGRAPH_STATUS), self.rd(PGRAPH_MISC), self.rd(PGRAPH_CTX_SWITCH), self.rd(PGRAPH_CTX_CONTROL),
                    self.rd(PGRAPH_TRAPPED_ADDR), self.rd(PGRAPH_TRAPPED_DATA), self.rd(PFIFO_CACHE1_PULL0));
                self.queue_report();
                return false;
            }
        }
        if waited {
            st.wait_us += crate::clock::now_us(self).wrapping_sub(t0);
        }
        self.fifo.set(st);
        true
    }

    pub(crate) fn fifo_stats(&self) -> FifoStats {
        self.fifo.get()
    }
    /// Channel 0 method write, with free-count flow control (budget kept in `free`).
    pub(crate) fn m(&self, free: &mut u32, sub: u32, mthd: u32, v: u32) {
        if self.stuck.get() {
            return;
        }
        self.service(sub, mthd);
        if !self.wait_free(free, sub, mthd) {
            return;
        }
        *free -= 4;
        self.wr(USER + sub * 0x2000 + mthd, v);
    }
    /// Texel stream: every dword to `Color[0]` (0x400) of `sub`, as NVLIB does, as many
    /// per free-count refill as the budget allows. Traps are looked at only when the
    /// budget runs out (a stalled puller fills the FIFO within a few dwords anyway).
    pub(crate) fn stream(&self, free: &mut u32, sub: u32, data: &[u32]) {
        if self.stuck.get() {
            return;
        }
        let port = (self.base + USER + sub * 0x2000 + 0x400) as *mut u32;
        let want = if self.burst.get() { 124 } else { 4 };
        let mut i = 0;
        while i < data.len() {
            if !self.wait_free_for(free, sub, 0x400, want.min((data.len() - i) as u32 * 4)) {
                return;
            }
            let n = ((*free / 4) as usize).min(data.len() - i);
            for &d in &data[i..i + n] {
                unsafe { write_volatile(port, d) };
            }
            i += n;
            *free -= n as u32 * 4;
        }
    }
    /// A CONTEXT_SWITCH from PGRAPH, handled as NVRM's grService_ would: PGRAPH raises it
    /// whenever the puller binds an object it has no state for, has already loaded the
    /// object into CTX_SWITCH/MISC, and waits with SWITCHING busy and the FIFO port off
    /// (native test 05: CTX_CONTROL 0x11010000, MISC 0xf00c000). grLoadPatch_ then reloads
    /// that object's patch state; tests 06-09 acked without it, ran every method, and drew
    /// nothing. True if there was one.
    pub(crate) fn service(&self, sub: u32, mthd: u32) -> bool {
        let intr = self.rd(PGRAPH_INTR_0);
        if intr & PGRAPH_INTR_CONTEXT_SWITCH != 0 {
            let ctx = self.rd(PGRAPH_CTX_SWITCH);
            let class = (self.rd(PGRAPH_MISC) >> 12) & 0x1F;
            let (addr, data) = (self.rd(PGRAPH_TRAPPED_ADDR), self.rd(PGRAPH_TRAPPED_DATA));
            self.load_patch();
            self.wr(PGRAPH_CTX_CONTROL, CTX_CONTROL_RUN);
            self.wr(PGRAPH_INTR_0, PGRAPH_INTR_CONTEXT_SWITCH);
            self.wr(PGRAPH_MISC, MISC_RUN);
            let n = self.ctxsw.get() + 1;
            self.ctxsw.set(n);
            if n <= 6 {
                println!(">> chip: \"new object, load its context\" (switch #{}, class {:#x}, CTX_SWITCH {:#x}, trapped {:#x}/{:#x}, at sub {} method {:#x}): patch state reloaded, go", n, class, ctx, addr, data, sub, mthd);
            }
            return true;
        }
        // Anything else PGRAPH raises, bar vblank, stops it until the RM has looked:
        // INTR_0 bit 0 says "see INTR_1", where bit 0 is a software method (one the chip
        // leaves to NVRM's classSoftwareMethod_) and bit 4 bad data. Carc's NV1, native14:
        // the QTM's SetColorFormat (0x300) trapped that way, PGRAPH waited for an ack that
        // never came, and the FIFO filled at the next method. NVRM's mthdSetColorFormat_
        // keeps the format in the object's context bits 12:9; ours say index 0 (R5G5B5)
        // already, so the handling is the ack. The port may be off meanwhile, as after a
        // switch, so MISC goes back to its running value too.
        let intr1 = self.rd(PGRAPH_INTR_1);
        if intr & !PGRAPH_INTR_VBLANK == 0 && intr1 == 0 {
            return false;
        }
        let (addr, data, misc) = (self.rd(PGRAPH_TRAPPED_ADDR), self.rd(PGRAPH_TRAPPED_DATA), self.rd(PGRAPH_MISC));
        let n = self.traps.get() + 1;
        self.traps.set(n);
        if n <= 8 {
            let what = match (intr1 & 1 != 0, addr & 0x1FFC) {
                (true, 0x300) => "SetColorFormat is RM software; the context already says R5G5B5: acked",
                (true, _) => "software method: acked, not done",
                _ => "acked",
            };
            println!(">> chip: \"not mine\" (trap #{}: INTR_0 {:#x} INTR_1 {:#x} MISC {:#x}, TRAPPED_ADDR {:#x} = method {:#x} data {:#x}, while sending sub {} method {:#x}): {}",
                n, intr, intr1, misc, addr, addr & 0x1FFC, data, sub, mthd, what);
        }
        self.wr(PGRAPH_INTR_1, intr1);
        self.wr(PGRAPH_INTR_0, intr & !PGRAPH_INTR_VBLANK);
        self.wr(PGRAPH_MISC, MISC_RUN);
        true
    }

    /// grLoadPatch_'s direct PGRAPH writes (bring-up step 5): FIFO port off, wait idle,
    /// flow-through on, write, port back on. Returns the idle-wait spins.
    pub(crate) fn load_patch(&self) -> u32 {
        self.wr(PGRAPH_MISC, 0x0100_0000);
        let mut spins = 0u32;
        while self.rd(PGRAPH_STATUS) != 0 && spins < 1_000_000 {
            spins += 1;
        }
        self.wr(PGRAPH_MISC, 0x0400_0100);
        let full = 480 << 16 | 640;
        for (r, v) in [
            (PGRAPH_ROP3, 0xCC),              // SRCCOPY
            (PGRAPH_PLANE_MASK, 0x7FFF_FFFF), // every plane (B 9:0, G 19:10, R 29:20, alpha 30)
            (PGRAPH_BETA, 0x7F80_0000),       // 1.0 (fraction 30:23)
            (PGRAPH_CHROMA, 0),               // no colour key
            (PGRAPH_PATTERN_0, 0xFFFF_FFFF),  // solid pattern
            (PGRAPH_PATTERN_1, 0xFFFF_FFFF),
            (PGRAPH_PATTERN_SHAPE, 0),
            (PGRAPH_MONO_COLOR0, 0x7FFF_FFFF),
            (PGRAPH_MONO_COLOR1, 0x7FFF_FFFF),
            (PGRAPH_SOURCE_COLOR, 0),
            (PGRAPH_CANVAS_MISC, 0x0011_0001), // 16 bpp, as grAddPatch_
            (PGRAPH_CANVAS_MIN, 0),
            // NVRM: the whole coordinate space; `/CANVAS`: the screen (nvrender::canvas_clip)
            (PGRAPH_CANVAS_MAX, if crate::nvrender::canvas_clip() { full } else { 0x1FFF_1FFF }),
            (PGRAPH_XY_LOGIC_MISC1, 0),
            (PGRAPH_CLIP0_MIN, 0),
            (PGRAPH_CLIP0_MAX, full),
            (PGRAPH_CLIP_MISC, 0), // no clip regions, render inside
            (PGRAPH_ABS_UCLIP_XMIN, 0),
            (PGRAPH_ABS_UCLIP_XMAX, 640),
            (PGRAPH_ABS_UCLIP_YMIN, 0),
            (PGRAPH_ABS_UCLIP_YMAX, 480),
        ] {
            self.wr(r, v);
        }
        self.wr(PGRAPH_MISC, MISC_RUN);
        spins
    }

    /// The four ABS_UCLIP registers as the chip reads them back: x min, x max, y min, y max.
    pub(crate) fn uclip_regs(&self) -> [u32; 4] {
        [self.rd(PGRAPH_ABS_UCLIP_XMIN), self.rd(PGRAPH_ABS_UCLIP_XMAX), self.rd(PGRAPH_ABS_UCLIP_YMIN), self.rd(PGRAPH_ABS_UCLIP_YMAX)]
    }

    /// The user clip rectangle (ABS_UCLIP, exclusive max): objects whose context carries
    /// CTX_USER_CLIP (bit 7, as the D3D HAL's keyed and lit textures do, W17) draw only
    /// inside it; the cockpit's window. Written like grLoadPatch_'s state: FIFO port off,
    /// PGRAPH idle, flow-through, the registers, port on. Call with the FIFO drained.
    pub(crate) fn set_uclip(&self, x0: u32, y0: u32, x1: u32, y1: u32) {
        self.wr(PGRAPH_MISC, 0x0100_0000);
        let mut spins = 0u32;
        while self.rd(PGRAPH_STATUS) != 0 && spins < 1_000_000 {
            spins += 1;
        }
        self.wr(PGRAPH_MISC, 0x0400_0100);
        self.wr(PGRAPH_ABS_UCLIP_XMIN, x0);
        self.wr(PGRAPH_ABS_UCLIP_XMAX, x1);
        self.wr(PGRAPH_ABS_UCLIP_YMIN, y0);
        self.wr(PGRAPH_ABS_UCLIP_YMAX, y1);
        self.wr(PGRAPH_MISC, MISC_RUN);
    }

    /// What the puller is looking at: PULL0/PULL1, the objects bound per subchannel, and
    /// the queued command at GET (the one it stopped on). Carc's native12 stopped with
    /// PULL0 = 0x10: access off, RAMHT lookup failed.
    pub(crate) fn queue_report(&self) {
        let pull0 = self.rd(PFIFO_CACHE1_PULL0);
        let get = self.rd(PFIFO_CACHE1_GET);
        let i = (get >> 2) & 31;
        let m = self.rd(PFIFO_CACHE1_METHOD + i * 8);
        let d = self.rd(PFIFO_CACHE1_METHOD + i * 8 + 4);
        println!("    puller: PULL0={:#x} ({}{}) PULL1={:#x}; command at GET {:#x}: sub {} method {:#x} data {:#x}",
            pull0, if pull0 & 1 != 0 { "on" } else { "OFF" }, if pull0 & PULL0_HASH_FAILED != 0 { ", RAMHT lookup FAILED" } else { "" },
            self.rd(PFIFO_CACHE1_PULL1), get, (m >> 13) & 7, m & 0x1FFC, d);
        print!("    bound per subchannel:");
        for sub in 0..4 {
            print!(" {}={:#x}", sub, self.rd(PFIFO_CACHE1_CTX + sub * 16));
        }
        println!();
    }

    /// Waits up to about half a second for the puller to take everything queued, then
    /// reports. A failed RAMHT lookup is retried once: the entries are written again and
    /// the puller switched back on. True if the queue drained.
    pub(crate) fn drain(&self, what: &str) -> bool {
        if self.stuck.get() {
            return false;
        }
        let ticks = || unsafe { read_volatile(0x46C as *const u32) };
        let start = ticks();
        let mut retried = false;
        let mut spins = 0u32;
        loop {
            spins += 1;
            let (get, put) = (self.rd(PFIFO_CACHE1_GET), self.rd(PFIFO_CACHE1_PUT));
            if get == put {
                println!("    {}: queue drained (GET=PUT={:#x}, PULL0={:#x})", what, get, self.rd(PFIFO_CACHE1_PULL0));
                return true;
            }
            self.service(0, 0);
            let pull0 = self.rd(PFIFO_CACHE1_PULL0);
            if pull0 & PULL0_HASH_FAILED != 0 && !retried {
                println!("    {}: puller stopped on a failed RAMHT lookup", what);
                self.queue_report();
                let objects = self.objects.borrow().clone();
                println!("    RAMHT now: {}", ramht_dump(self, &objects));
                write_ramht(self, &objects);
                self.wr(PFIFO_CACHE1_PULL0, 1);
                retried = true;
                println!("    rewrote RAMHT and switched the puller back on: PULL0={:#x}", self.rd(PFIFO_CACHE1_PULL0));
                continue;
            }
            if ticks().wrapping_sub(start) > 9 || spins > 20_000_000 {
                println!("    {}: queue did NOT drain (GET={:#x} PUT={:#x})", what, get, put);
                self.queue_report();
                return false;
            }
        }
    }

    fn px(&self, x: u32, y: u32) -> u16 {
        let a = PDFB + (y * 640 + x) * 2;
        (self.rd(a & !3) >> ((a & 2) * 8)) as u16
    }

    /// PFIFO/PGRAPH as NVRM's stateFifo_/stateGr_/initGr_ leave them (§E.4, §E.5), channel
    /// 0 open, the patch state loaded (bring-up steps 3-5). Interrupts stay disabled:
    /// everything polls. Returns the idle-wait spins of the patch load.
    pub(crate) fn bring_up(&self) -> u32 {
        self.wr(PMC_ENABLE, 0xFFFF_FFFF);
        self.wr(PRAM_CONFIG_0, 0); // 12 KB RAMIN: RAMHT depth 2
        self.wr(PFIFO_CONFIG_0, 0);
        self.wr(PFIFO_CACHES, 0);
        self.wr(PFIFO_CACHE1_PUSH1, 0);
        self.wr(PFIFO_CACHE1_PUT, 0);
        self.wr(PFIFO_CACHE1_GET, 0);
        for i in 0..(4096 / 4) {
            self.wr(PRAMHT + i * 4, 0);
        }
        // A run of before may have left the FIFO ran out (native16 on Carc's NV1: RUNOUT
        // pending, puller off, and the next run read free = 0 with an empty cache): empty
        // the runout buffer and ack before the cache goes back on. The chip is not reset
        // between DOS runs.
        self.wr(PFIFO_RUNOUT_PUT, 0);
        self.wr(PFIFO_RUNOUT_GET, 0);
        self.wr(PFIFO_INTR_0, 0xFFFF_FFFF);
        self.wr(PFIFO_CACHE1_PUSH0, 1);
        self.wr(PFIFO_CACHE1_PULL0, 1);
        self.wr(PFIFO_CACHES, 1);
        self.wr(PFIFO_INTR_0, 0xFFFF_FFFF);
        // PGRAPH as NVRM's stateGr_/initGr_ leaves it (§E.5). Carc's real NV1 after the VGA
        // BIOS: no CTX_SWITCH for channel 0, so the first method raised CONTEXT_SWITCH
        // (PGRAPH_INTR_0 0x110) and the FIFO filled; the emulator's reset state hid it.
        self.wr(PGRAPH_DEBUG_0, 1);
        self.wr(PGRAPH_DEBUG_1, 1);
        self.wr(PGRAPH_MISC, 0x0700_0100);
        self.wr(PGRAPH_DEBUG_0, 0x1111_1110);
        self.wr(PGRAPH_DEBUG_1, 0x0111_0000);
        self.wr(PGRAPH_DEBUG_2, 0x1111_0110);
        self.wr(PGRAPH_DMA, 0);
        self.wr(PGRAPH_NOTIFY, 0);
        self.wr(PGRAPH_CTX_SWITCH, 0);
        self.wr(PGRAPH_CTX_CONTROL, CTX_CONTROL_RUN);
        self.wr(PGRAPH_INTR_EN_0, 0);
        self.wr(PGRAPH_INTR_EN_1, 0);
        // MISC bits 27:24 enable writing fields 3:0; field 0 is the FIFO port. initGr_'s
        // 0x07000100 turns the port OFF (grLoadPatch_ turns it back on with
        // `(old & 1) | 0x01000000`): native test 03/04 left it off and nothing was pulled.
        // The patch state grLoadPatch_ writes straight into PGRAPH (§E.5, bring-up step 5):
        // FIFO port off, wait idle, flow-through on, write, port back on. Native test 06: the
        // real chip ran every method (CACHE1 drained) and drew nothing; after the VGA BIOS
        // its canvas/clip/ROP state isn't usable, and the emulator model ignores the canvas.
        let spins = self.load_patch();
        self.wr(PGRAPH_INTR_0, 0xFFFF_FFFF);
        self.wr(PGRAPH_INTR_1, 0xFFFF_FFFF);
        spins
    }

    /// Switches the monitor to the NV framebuffer (`lines` = 400, the traced mode, or 480),
    /// saving every register touched so `leave_mode` (or the panic path) can put it back.
    /// Console output goes off meanwhile (it would land in VGA memory under the picture).
    pub(crate) fn enter_mode(&self, lines: u32) {
        let saved = save_mode(self);
        println!("  saved {} display registers to put back afterwards", saved.len());
        unsafe { core::ptr::write(core::ptr::addr_of_mut!(MODE_SAVED), Some((self.base, saved))) };
        self.lines.set(lines);
        crate::dos::screen(false);
        set_mode(self, lines);
    }

    /// Back to VGA text mode (see `restore_mode`). Safe to call twice.
    pub(crate) fn leave_mode(&self) {
        if let Some((_, saved)) = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(MODE_SAVED), None) } {
            restore_mode(self, &saved);
        }
        self.lines.set(0);
        crate::dos::screen(true);
    }

    /// Waits for the next vertical blank: PGRAPH_INTR_0 bit 8, acked by writing 0x100 (what
    /// NVRM's fbService_ does). Bounded by `max_spins` register reads. True if it came.
    pub(crate) fn wait_vblank(&self, max_spins: u32) -> bool {
        self.wr(PGRAPH_INTR_0, PGRAPH_INTR_VBLANK);
        for _ in 0..max_spins {
            if self.rd(PGRAPH_INTR_0) & PGRAPH_INTR_VBLANK != 0 {
                self.wr(PGRAPH_INTR_0, PGRAPH_INTR_VBLANK);
                return true;
            }
        }
        false
    }
}

/// The display registers `enter_mode` saved, for the panic path (`emergency_restore`).
static mut MODE_SAVED: Option<(u32, Vec<(u32, Option<u32>, u32)>)> = None;

/// Puts the display back if an NV mode is up: called by the panic handler before it prints,
/// so the message lands on a VGA text screen, not under the NV picture.
pub fn emergency_restore() {
    if let Some((base, saved)) = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(MODE_SAVED), None) } {
        let nv = Nv1::new(base);
        restore_mode(&nv, &saved);
        crate::dos::screen(true);
    }
}

/// Finds the NV function on PCI and maps BAR0: the identity checks of `run`, shared with
/// `/NV1FLY`. Returns the mapped chip and whether PFB_BOOT_0 reports 2 MB.
pub(crate) fn open(last_bus: u8, mut check: impl FnMut(bool, &str)) -> Option<(Nv1, bool)> {
    let mut vga = None;
    let mut nv = None;
    pci::enumerate(last_bus, |d| {
        if d.vendor == 0x104A || d.vendor == 0x10DE {
            match d.device {
                0x0008 => vga = Some(d),
                0x0009 => nv = Some(d),
                _ => {}
            }
        }
    });
    check(vga.is_some(), "PCI VGA function 104A/10DE:0008 present");
    let Some(d) = nv else {
        check(false, "PCI NV function 104A/10DE:0009 present");
        return None;
    };
    let cmd = pci::config_read32(d.bus, d.dev, d.func, 0x04);
    let rev = pci::config_read32(d.bus, d.dev, d.func, 0x08) & 0xFF;
    let irq = pci::config_read32(d.bus, d.dev, d.func, 0x3C);
    println!(
        "  {:02x}:{:02x}.{} {:04x}:{:04x} rev {:#04x} cmd {:#06x} BAR0 {:#010x} INT line {} pin {}",
        d.bus, d.dev, d.func, d.vendor, d.device, rev, cmd & 0xFFFF, d.bar0, irq & 0xFF, (irq >> 8) & 0xFF
    );
    let bar = d.bar0 & !0xF;
    check(bar != 0 && bar & 0x01FF_FFFF == 0, "BAR0 assigned, 32 MB aligned");
    if bar == 0 {
        return None;
    }
    let lin = match dpmi::map_physical(bar, 0x0200_0000) {
        Ok(l) => l,
        Err(e) => {
            check(false, "DPMI 0800h map of 32 MB BAR0");
            println!("    error {:#06x}", e.0);
            return None;
        }
    };
    let nv = Nv1::new(lin);
    let boot0 = nv.rd(PMC_BOOT_0);
    let pfb = nv.rd(PFB_BOOT_0);
    println!(
        "  PMC_BOOT_0={:#010x} (mfr {} arch {} impl {} rev {})  PFB_BOOT_0={:#010x}  PEXTDEV_BOOT_0={:#010x}",
        boot0,
        boot0 >> 24,
        (boot0 >> 16) & 0xFF,
        (boot0 >> 8) & 0xFF,
        boot0 & 0xFF,
        pfb,
        nv.rd(PEXTDEV_BOOT_0)
    );
    println!(
        "  PMC_ENABLE={:#010x} PMC_INTR_0={:#010x} PAUTH_DEBUG_0={:#010x} free(ch0,sub0)={}",
        nv.rd(PMC_ENABLE),
        nv.rd(PMC_INTR_0),
        nv.rd(PAUTH_DEBUG_0),
        nv.rd(USER + 0x10) & 0x7F
    );
    check((boot0 >> 16) & 0xFF == 1, "PMC_BOOT_0 architecture = NV1");
    check((1..=3).contains(&(boot0 & 0xFF)), "PMC_BOOT_0 revision B (1..3)");
    check(pfb & 3 == 1, "PFB_BOOT_0 RAM_AMOUNT = 2 MB");
    check(nv.rd(PAUTH_DEBUG_0) & 1 == 0, "PAUTH no breach latched");
    Some((nv, pfb & 3 == 1))
}

/// INT 2Fh AX=1600h: Windows' enhanced mode answers with its version. Drawing from a
/// DOS box fights Windows' own NV1 driver (Carc's first try scrambled the desktop).
pub(crate) fn inside_windows() -> bool {
    let win: u16;
    unsafe { core::arch::asm!("int 0x2f", inout("ax") 0x1600u16 => win) };
    !matches!(win & 0xFF, 0x00 | 0x80)
}

/// NVRM's 640x400x15 mode set, replayed (`nv1_mode`), with its grey-ramp palette load
/// (RAMDAC palette index 0, then R, G, B = i for i in 0..256) between the two halves.
/// `lines` = 480 swaps in the 640x480 vertical timing (`nv1_mode::for_lines`).
fn set_mode(nv: &Nv1, lines: u32) {
    // The STG1764's index auto-increments after each data access: the replay tracks it so
    // a mode can substitute single DAC registers (`nv1_mode::dac_for_lines`).
    let mut idx: u32 = 0;
    let mut first_dac = true;
    let mut replay = |list: &[(u32, u32)]| {
        for &e in list {
            let (a, mut v) = crate::nv1_mode::for_lines(e, lines);
            if a == 0x60_9010 {
                if first_dac {
                    first_dac = false;
                    for &(i, d) in crate::nv1_mode::dac_before_pll(lines) {
                        nv.wr(0x60_9010, i);
                        nv.wr(0x60_9014, 0);
                        nv.wr(0x60_9018, d);
                    }
                }
                idx = idx & 0xFF00 | v & 0xFF;
            } else if a == 0x60_9014 {
                idx = idx & 0xFF | (v & 0xFF) << 8;
            } else if a == 0x60_9018 {
                if let Some(d) = crate::nv1_mode::dac_for_lines(idx, lines) {
                    v = d;
                }
                idx = idx.wrapping_add(1);
            }
            nv.wr(a, v);
        }
    };
    replay(crate::nv1_mode::BEFORE_PALETTE);
    nv.wr(0x60_9000, 0);
    for i in 0..256u32 {
        for _ in 0..3 {
            nv.wr(0x60_9004, i);
        }
    }
    replay(crate::nv1_mode::AFTER_PALETTE);
}

/// Every register `set_mode` changes, with its value before: (BAR0 offset, RAMDAC index
/// for the STG1764's indexed data port, value). The DAC index auto-increments after each
/// data access, as the table relies on (291 data writes, 37 index loads).
fn save_mode(nv: &Nv1) -> Vec<(u32, Option<u32>, u32)> {
    let mut saved: Vec<(u32, Option<u32>, u32)> = Vec::new();
    // The DAC registers only the 320x240 mode writes (`nv1_mode::dac_before_pll`), first
    // so they go back first.
    for &(i, _) in crate::nv1_mode::dac_before_pll(240) {
        nv.wr(0x60_9010, i & 0xFF);
        nv.wr(0x60_9014, i >> 8);
        saved.push((0x60_9018, Some(i), nv.rd(0x60_9018)));
    }
    let mut idx = 0u32;
    for &(a, v) in crate::nv1_mode::BEFORE_PALETTE.iter().chain(crate::nv1_mode::AFTER_PALETTE) {
        let key = match a {
            0x60_9010 => { idx = idx & 0xFF00 | v & 0xFF; continue; }
            0x60_9014 => { idx = (v & 0xFF) << 8 | idx & 0xFF; continue; }
            0x60_9018 => { idx += 1; Some(idx - 1) }
            _ => None,
        };
        if saved.iter().any(|&(sa, sk, _)| sa == a && sk == key) {
            continue;
        }
        let old = match key {
            Some(i) => {
                nv.wr(0x60_9010, i & 0xFF);
                nv.wr(0x60_9014, i >> 8);
                nv.rd(0x60_9018)
            }
            None => nv.rd(a),
        };
        saved.push((a, key, old));
    }
    saved
}

/// Puts back what `save_mode` read, in the mode set's own order (so PRM, last there, hands
/// the display back to VGA last), then has the video BIOS set text mode 3: font, palette
/// and VGA registers, which our drawing over the start of VRAM wrecked. Without this the
/// screen stayed black or shredded until a reboot (Carc's native runs, VOD 2026-11-01).
fn restore_mode(nv: &Nv1, saved: &[(u32, Option<u32>, u32)]) {
    for &(a, key, v) in saved {
        if let Some(i) = key {
            nv.wr(0x60_9010, i & 0xFF);
            nv.wr(0x60_9014, i >> 8);
        }
        nv.wr(a, v);
    }
    let mut r = crate::dos::Regs { eax: 0x0003, ..Default::default() };
    crate::dos::int10(&mut r);
}

/// Waits about `secs` seconds on the BIOS tick count (0x46C, 18.2 Hz), bounded.
fn hold(secs: u32) {
    let ticks = || unsafe { read_volatile(0x46C as *const u32) };
    let start = ticks();
    let mut spins = 0u32;
    while ticks().wrapping_sub(start) < secs * 182 / 10 && spins < 2_000_000_000 {
        spins += 1;
    }
}

/// The draw test's three objects: (handle, context word), plain path to the ITV.
const OBJECTS: &[(u32, u32)] = &[(H_RECT, DEV_RECT << 16 | 0x8017), (H_QTM, DEV_QTM << 16 | 0x8017), (H_BTM, DEV_BTM << 16 | 0x8017)];

/// Objects (handle, context) into RAMHT (channel 0), first free entry of each 2-entry bucket.
pub(crate) fn write_ramht(nv: &Nv1, objects: &[(u32, u32)]) {
    *nv.objects.borrow_mut() = objects.to_vec();
    for &(h, ctx) in objects {
        let b = PRAMHT + hash(h, 0) * 16;
        let a = if nv.rd(b) == h || nv.rd(b + 4) == 0 { b } else { b + 8 };
        nv.wr(a, h);
        nv.wr(a + 4, ctx);
    }
}

/// The objects' buckets as read back: handle/context pairs.
pub(crate) fn ramht_dump(nv: &Nv1, objects: &[(u32, u32)]) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for &(h, _) in objects {
        let b = PRAMHT + hash(h, 0) * 16;
        s += &alloc::format!("[{:#x}: {:#x}/{:#x} {:#x}/{:#x}] ", hash(h, 0), nv.rd(b), nv.rd(b + 4), nv.rd(b + 8), nv.rd(b + 12));
    }
    s
}

pub(crate) fn hash(handle: u32, chid: u32) -> u32 {
    ((handle ^ (handle >> 8) ^ (handle >> 16) ^ (handle >> 24)) & 0xFF) ^ (chid & 0x7F)
}

fn check(pass: &mut u32, total: &mut u32, ok: bool, what: &str) {
    *total += 1;
    if ok {
        *pass += 1;
    }
    println!("  [{}] {}", if ok { "ok" } else { "FAIL" }, what);
}

/// Returns (passed, total). `lines` = 400 (the traced mode) or 480 (`/480`).
pub fn run(last_bus: u8, draw: bool, lines: u32) -> (u32, u32) {
    let (mut pass, mut total) = (0u32, 0u32);
    println!();
    println!("=================================================================");
    println!("  ASCENT x NV1: talking to the chip itself, no driver in between");
    println!("=================================================================");
    let Some((nv, two_mb)) = open(last_bus, |ok, what| check(&mut pass, &mut total, ok, what)) else {
        return (pass, total);
    };
    if !draw {
        return (pass, total);
    }
    let boot0 = nv.rd(PMC_BOOT_0);
    println!(">> NV1 rev {} with {} MB found, copy protection (PAUTH) left alone. Taking over.", boot0 & 0xFF, if two_mb { 2 } else { 1 });
    let in_windows = inside_windows();
    check(&mut pass, &mut total, !in_windows, "not inside Windows (restart in MS-DOS mode to draw)");
    if in_windows {
        return (pass, total);
    }

    // ---- bring-up (§E.4, §E.5, §G) ----
    println!(">> waking the command FIFO (PFIFO) and the graphics engine (PGRAPH)");
    let (ctx0, misc0) = (nv.rd(PGRAPH_CTX_SWITCH), nv.rd(PGRAPH_MISC));
    println!(">> loading the drawing state exactly as NVIDIA's DOS driver does (traced): SRCCOPY, canvas, XY logic,");
    println!(">>   and MISC = FIFO + DMA + FLOWTHRU on (DMA was the bit we kept switching off)");
    let spins = nv.bring_up();
    println!("  MISC now {:#x} (want bits 0, 4, 8 set)", nv.rd(PGRAPH_MISC));
    println!("  PGRAPH patch state: STATUS waited {} spins; ROP3={:#x} BETA={:#x} CANVAS_MISC={:#x} CANVAS {:#x}..{:#x} CLIP_MISC={:#x}",
        spins, nv.rd(PGRAPH_ROP3), nv.rd(PGRAPH_BETA), nv.rd(PGRAPH_CANVAS_MISC), nv.rd(PGRAPH_CANVAS_MIN), nv.rd(PGRAPH_CANVAS_MAX), nv.rd(PGRAPH_CLIP_MISC));
    println!("  PGRAPH before init: CTX_SWITCH={:#x} MISC={:#x} INTR_0={:#x}; after: MISC={:#x}", ctx0, misc0, nv.rd(PGRAPH_INTR_0), nv.rd(PGRAPH_MISC));
    write_ramht(&nv, OBJECTS);
    let ramht_before = ramht_dump(&nv, OBJECTS);
    // The display, BEFORE drawing, as NVRM does: NVIDIA's own 640x400x15 mode set,
    // replayed from a trace (nv1_mode.rs): RAMDAC PLL and mode, the palette as a gamma
    // ramp (black without it in 15 bpp), PFB timings and pitch (0x1210: 640, 16 bpp,
    // second buffer), and PRM out of VGA emulation. Native tests 08-09 only flipped PRM,
    // so the monitor kept the VGA text screen. The canvas stays 640x480; 400 lines show
    // in the traced mode; `/480` uses the derived 640x480 timing (nv1_mode::for_lines).
    println!(">> setting the screen mode the way NVIDIA's DOS driver does (traced): RAMDAC clocks, palette, timings");
    println!(">>   640x{}, 15-bit colour - the monitor will switch for ~10 s, then text mode comes back{}", lines, if lines == 480 { " (480-line timing derived, not traced)" } else { "" });
    nv.enter_mode(lines);
    // Native12 on Carc's NV1: the puller stopped on a failed RAMHT lookup, and native12
    // was the first test to set the display mode (PFB memory configuration included)
    // after writing RAMHT. NVRM creates its objects after the mode set. Compare the
    // entries across the mode set, then write them again.
    let ramht_after = ramht_dump(&nv, OBJECTS);
    println!("  RAMHT before the mode set: {}", ramht_before);
    println!("  RAMHT after the mode set:  {}{}", ramht_after, if ramht_after == ramht_before { "(unchanged)" } else { "(CHANGED)" });
    write_ramht(&nv, OBJECTS);
    println!("  RAMHT rewritten:           {}", ramht_dump(&nv, OBJECTS));

    let mut free = 0u32;
    // Background and a solid rectangle.
    println!(">> sending: dark blue screen fill + red rectangle (RECT, class 0x0C)");
    nv.m(&mut free, 0, 0, H_RECT);
    nv.m(&mut free, 0, 0x300, 0); // X17R5G5B5
    nv.m(&mut free, 0, 0x304, 0x0008); // dark blue
    nv.m(&mut free, 0, 0x400, 0);
    nv.m(&mut free, 0, 0x404, 480 << 16 | 640);
    nv.m(&mut free, 0, 0x304, 0x7C00); // red
    nv.m(&mut free, 0, 0x400, 40 << 16 | 40);
    nv.m(&mut free, 0, 0x404, 100 << 16 | 200);
    nv.drain("rectangles");
    println!("    rect pixel now {:#06x} (want 0x7c00), background {:#06x} (want 0x0008)", nv.px(140, 90), nv.px(10, 10));

    // A quadratic textured quad: 4x4 checker, the nvdd32 way (SubdivideIn 0x88880022, 12.4 points).
    let p = |x: i32, y: i32| ((y * 16) as u32) << 16 | ((x * 16) as u32 & 0xFFFF);
    println!(">> sending: a curved quad, 4x4 checker (QTM: the NV1's quadratic texture mapper)");
    nv.m(&mut free, 1, 0, H_QTM);
    nv.m(&mut free, 1, 0x300, 0x0100_0000); // LE_X1R5G5B5_P2
    nv.m(&mut free, 1, 0x304, 0x8888_0022);
    // index = column*3 + row; a trapezoid with bowed sides.
    let pts = [(300, 60), (285, 200), (300, 340), (450, 90), (450, 200), (450, 310), (600, 120), (615, 200), (600, 280)];
    for (k, &(x, y)) in pts.iter().enumerate() {
        nv.m(&mut free, 1, 0x350 + 4 * k as u32, p(x, y));
    }
    let (white, green) = (0x7FFFu32, 0x03E0u32);
    for j in 0..4u32 {
        for i in (0..4u32).step_by(2) {
            let c = |i: u32| if (i + j) % 2 == 0 { white } else { green };
            nv.m(&mut free, 1, 0x400, c(i + 1) << 16 | c(i));
        }
    }
    nv.drain("curved quad");

    // A bilinear quad with a 16x16 gradient texture.
    println!(">> sending: a bilinear quad, 16x16 gradient (BTM)");
    nv.m(&mut free, 2, 0, H_BTM);
    nv.m(&mut free, 2, 0x300, 0x0100_0000);
    nv.m(&mut free, 2, 0x304, 0x8888_0044);
    for (k, &(x, y)) in [(60, 200), (40, 440), (260, 230), (250, 420)].iter().enumerate() {
        nv.m(&mut free, 2, 0x350 + 4 * k as u32, p(x, y));
    }
    for j in 0..16u32 {
        for i in (0..16u32).step_by(2) {
            let c = |i: u32| (i * 2) << 10 | (j * 2) << 5 | (31 - i * 2);
            nv.m(&mut free, 2, 0x400, c(i + 1) << 16 | c(i));
        }
    }
    nv.drain("bilinear quad");

    let intr = (nv.rd(PFIFO_INTR_0), nv.rd(PGRAPH_INTR_0), nv.rd(PGRAPH_INTR_1));
    println!("  after drawing: PFIFO_INTR_0={:#x} PGRAPH_INTR_0={:#x} PGRAPH_INTR_1={:#x} free={}", intr.0, intr.1, intr.2, nv.rd(USER + 0x10) & 0x7F);
    check(&mut pass, &mut total, intr.0 == 0, "no PFIFO CACHE_ERROR / RUNOUT");
    check(&mut pass, &mut total, nv.rd(PFIFO_CACHE1_GET) == nv.rd(PFIFO_CACHE1_PUT), "CACHE1 drained");
    // Native tests 06-07 on Carc's NV1: every method ran, but these read back wrong. Is
    // it the drawing or the readback (PDFB while the VGA side still owns the display)?
    // Log what was read, a CPU write/read through PDFB, the same after the display
    // switch, and where in the first 2 MB the drawn colours actually are.
    let probe = |when: &str| {
        let scratch = PDFB + 0x18_0000; // past the 640x480x16 canvas
        nv.wr(scratch, 0x1234_5678);
        let back = nv.rd(scratch);
        println!("  readback {}: rect {:#06x} bg {:#06x} qtm0 {:#06x} qtm1 {:#06x}; CPU write/read at PDFB+0x180000: {:#010x}",
            when, nv.px(140, 90), nv.px(10, 10), nv.px(305, 75), nv.px(410, 100), back);
    };
    println!(">> {} context switch(es) served; reading video memory back...", nv.ctxsw.get());
    probe("after drawing");
    let raw = [nv.px(140, 90), nv.px(10, 10), nv.px(305, 75), nv.px(410, 100)];
    // Carc's NV1 (native14) filled 0x7c00 as 0xfc00 and 0x0008 as 0x8008: the chip sets
    // bit 15, the X of X1R5G5B5 (the emulator leaves it 0). The colour is what counts.
    let pix = raw.map(|p| p & 0x7FFF);
    check(&mut pass, &mut total, pix[0] == 0x7C00, "PDFB: rectangle pixel is red");
    check(&mut pass, &mut total, pix[1] == 0x0008, "PDFB: background pixel is dark blue");
    check(&mut pass, &mut total, pix[2] == 0x7FFF, "PDFB: QTM texel (0,0) is white at CP0");
    check(&mut pass, &mut total, pix[3] == 0x03E0, "PDFB: QTM texel (1,0) is green");
    if raw != pix {
        println!("  (bit 15 set on what the chip wrote: rect {:#06x} bg {:#06x}; the X bit of X1R5G5B5, ignored)", raw[0], raw[1]);
    }

    // Where did the colours go? Pairs of red (rectangle) and dark blue (background).
    let (mut red, mut blue) = ((0u32, None::<u32>), (0u32, None::<u32>));
    for off in (0..0x20_0000u32).step_by(4) {
        match nv.rd(PDFB + off) & 0x7FFF_7FFF {
            0x7C00_7C00 => red = (red.0 + 1, red.1.or(Some(off))),
            0x0008_0008 => blue = (blue.0 + 1, blue.1.or(Some(off))),
            _ => {}
        }
    }
    println!("  scan of 2 MB: red pairs {} (first at {:?}), dark blue pairs {} (first at {:?}); expected red at {:#x}, blue from 0",
        red.0, red.1.map(|o| alloc::format!("{:#x}", o)), blue.0, blue.1.map(|o| alloc::format!("{:#x}", o)), (90 * 640 + 140) * 2);
    hold(10);
    nv.leave_mode();
    println!(">> back in text mode; the lines from the NV1 screen are in NV1LOG.TXT. In short:");
    println!("  pixels read: rect {:#06x} bg {:#06x} qtm0 {:#06x} qtm1 {:#06x}; red pairs {}, dark blue pairs {}",
        pix[0], pix[1], pix[2], pix[3], red.0, blue.0);
    println!();
    if pix == [0x7C00, 0x0008, 0x7FFF, 0x03E0] {
        println!("  *** PIXELS! The NV1 drew our rectangle and quads, natively. ***");
    } else if red.0 > 0 || blue.0 > 0 {
        println!("  ** The NV1 drew, but not where we expected (see the scan line). **");
    } else {
        println!("  -- The NV1 ran every command and wrote no pixel. Not yet. --");
    }
    println!();
    (pass, total)
}
