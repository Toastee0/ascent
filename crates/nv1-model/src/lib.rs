//! `nv1-model`: an emulation core for the nVidia NV1 (SGS-Thomson STG-2000, Diamond Edge 3D).
//!
//! The core models the chip's BAR0 (32 MB) as seen by software: the master control and timer,
//! PFIFO with its per-channel USER space and RAMHT object lookup, PGRAPH with the solid
//! rectangle, image-from-CPU and the four texture-mapped quad classes, PFB display registers and
//! the linear framebuffer window. VGA, the RAMDAC, the EEPROM and the ROM are left to the host
//! (the 86Box shim already has those).
//!
//! VRAM belongs to the host and is passed into each access, so the same buffer can back the
//! host's VGA core. Everything is deterministic: time only moves when the host says so.
//!
//! Spec: `docs/nv1/programming-model.md`. Choices the spec doesn't settle are marked
//! `UNVERIFIED:` in the code and listed in `docs/nv1/emulator-notes.md`.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod color;
pub mod fifo;
pub mod pgraph;
pub mod raster;
pub mod regs;
pub mod texmap;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use fifo::{ramht_depth, ramht_hash, Entry, Pfifo};
use pgraph::{Pgraph, Trap, DIRECT_SLOT};
use raster::{Clip, Dirty, Surface, Target};
use regs::*;

/// Target buffer from the context. NVRM's grValidateRender_ adds `((buf-1)*5 & 0xF) << 9` to
/// the format bits (`fmt << 9`), so bits 12:9 = fmt + 5 * buffer (0-based).
fn color_buffer(ctx: u32) -> u32 {
    (((ctx >> 9) & 0xF) / 5).min(1)
}

/// Board configuration.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Installed VRAM in bytes (1, 2 or 4 MB).
    pub vram_size: u32,
    /// Value read from PMC_BOOT_0.
    pub boot0: u32,
    /// 64-bit chip token read from PAUTH_CHIP_TOKEN_0/1.
    pub chip_token: u64,
}

/// PMC_BOOT_0 for the target board: manufacturer SGS (1), architecture NV1 (1),
/// implementation NV1D32 (2, DRAM board), revision B02 (2).
// UNVERIFIED: manufacturer/implementation bytes for a Diamond Edge 3D 2000. The DOS RM only
// requires architecture == 1 and revision in 1..=3 (NVRM.LIB initMc_ +0x2EE..0x317).
pub const BOOT0_STG2000_REV_B: u32 = 0x0101_0202;

impl Default for Config {
    fn default() -> Self {
        Config { vram_size: 2 << 20, boot0: BOOT0_STG2000_REV_B, chip_token: 0 }
    }
}

/// Host system memory, for PDMA (DMA context objects). The 86Box shim implements this with
/// bus-master DMA; tests use a plain buffer.
pub trait SysMem {
    fn read(&mut self, addr: u32, buf: &mut [u8]);
    fn write(&mut self, addr: u32, buf: &[u8]);
}

/// Per-slot state of the memory image classes (0x13 from memory, 0x14 to memory).
#[derive(Clone, Copy, Default)]
struct MemImage {
    point: u32,
    size: u32,
    pitch: i32,
}

/// Counters for logging and tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub user_writes: u64,
    pub methods: u64,
    pub binds: u64,
    pub cache_errors: u64,
    pub pgraph_traps: u64,
    pub runouts: u64,
    pub password_writes: u64,
    pub cache0_methods: u64,
    pub dma_bytes: u64,
    pub dma_faults: u64,
    pub context_switches: u64,
}

pub struct Nv1 {
    pub cfg: Config,
    pmc_intr_en: u32,
    pmc_enable: u32,
    pmc_soft_intr: bool,
    pub pfifo: Pfifo,
    pub pgraph: Pgraph,
    ptimer_ns: u64,
    ptimer_intr: u32,
    ptimer_intr_en: u32,
    ptimer_alarm: u32,
    pfb_boot0: u32,
    pfb_config0: u32,
    pram_config: u32,
    /// Instance memory (RAMHT, RAMFC, RAMRO, object instances) behind the PRAMIN window.
    // Carc's NV1 (native16, 2026-11-03): RAMIN IS in VRAM, a 2 MB clear through PDFB wiped
    // RAMHT. The model still keeps it separate, so it never sees that (open: where exactly).
    ramin: Vec<u8>,
    /// Latched if software ever writes an authentication password (programming-model §F).
    pub pauth_breach: bool,
    /// Plain storage for registers without behaviour.
    other: BTreeMap<u32, u32>,
    dirty: Dirty,
    pub stats: Stats,
    sysmem: Option<Box<dyn SysMem>>,
    /// Puller waiting for the RM to service a PGRAPH channel switch.
    pgraph_wait_ctxsw: bool,
    /// PGRAPH trapped a method (INTR_1 bit 0) and waits for the RM's ack, as Carc's NV1 did
    /// on the QTM's SetColorFormat (native14): the puller stops until INTR_1 bit 0 is cleared.
    pgraph_wait_trap: bool,
    mem_image: [MemImage; 9],
}

impl Nv1 {
    pub fn new(cfg: Config) -> Nv1 {
        let mut n = Nv1 { ramin: vec![0; 0x100000], ..Nv1::new_raw(cfg) };
        n.reset();
        n
    }

    /// Power-on state.
    pub fn reset(&mut self) {
        let cfg = self.cfg;
        let ramin = core::mem::take(&mut self.ramin);
        let sysmem = self.sysmem.take();
        *self = Nv1 { ramin, sysmem, ..Nv1::new_raw(cfg) };
        self.ramin.iter_mut().for_each(|b| *b = 0);
        // RAM_AMOUNT for the installed size, DAC width 64 bit.
        let amount = match cfg.vram_size {
            s if s <= 1 << 20 => 0,
            s if s <= 2 << 20 => 1,
            _ => 2,
        };
        self.pfb_boot0 = amount | (2 << 8);
        // Board straps: SGS vendor, DRAM, adapter 1, PCI. This is the value NVRM copies from
        // VBIOS byte 0xDF into PEXTDEV_BOOT_0 (initMc_ +0xE5) for the Edge 3D 2000 VBIOS.
        // UNVERIFIED: power-on value of the strap register on a real board.
        self.other.insert(PEXTDEV_BOOT_0, 7);
    }

    fn new_raw(cfg: Config) -> Nv1 {
        Nv1 {
            cfg,
            pmc_intr_en: 0,
            pmc_enable: 0,
            pmc_soft_intr: false,
            pfifo: Pfifo::new(),
            pgraph: Pgraph::new(),
            ptimer_ns: 0,
            ptimer_intr: 0,
            ptimer_intr_en: 0,
            ptimer_alarm: 0,
            pfb_boot0: 0,
            pfb_config0: 0,
            pram_config: 0,
            ramin: Vec::new(),
            pauth_breach: false,
            other: BTreeMap::new(),
            dirty: Dirty::default(),
            stats: Stats::default(),
            sysmem: None,
            pgraph_wait_ctxsw: false,
            pgraph_wait_trap: false,
            mem_image: [MemImage::default(); 9],
        }
    }

    // ------------------------------------------------------------------------------------------
    // Host interface
    // ------------------------------------------------------------------------------------------

    /// 32-bit read at a BAR0 offset.
    pub fn read32(&mut self, addr: u32, vram: &mut [u8]) -> u32 {
        let addr = addr & (BAR0_SIZE - 1);
        if addr >= PDFB {
            let Some(off) = self.pdfb_offset(addr, vram.len()) else { return 0 };
            let off = off & !3;
            return u32::from_le_bytes([vram[off], vram[off + 1], vram[off + 2], vram[off + 3]]);
        }
        let addr = addr & !3;
        match addr {
            PMC_BOOT_0 => self.cfg.boot0,
            PMC_INTR_0 => self.pmc_intr(),
            PMC_INTR_EN_0 => self.pmc_intr_en,
            PMC_INTR_READ_0 => self.irq_asserted() as u32,
            PMC_ENABLE => self.pmc_enable,
            PFIFO..=0x003FFF => match self.pfifo.read(addr) {
                Some(v) => v,
                None => self.other(addr),
            },
            PTIMER_INTR_0 => self.ptimer_intr,
            PTIMER_INTR_EN_0 => self.ptimer_intr_en,
            PTIMER_TIME_0 => (self.ptimer_ns as u32) & !0x1F,
            PTIMER_TIME_1 => ((self.ptimer_ns >> 32) as u32) & 0x1FFF_FFFF,
            PTIMER_ALARM_0 => self.ptimer_alarm,
            PGRAPH..=0x400FFF => self.pgraph.read(addr),
            PFB_BOOT_0 => self.pfb_boot0,
            PFB_CONFIG_0 => self.pfb_config0,
            PRAM_CONFIG_0 => self.pram_config,
            PAUTH_DEBUG_0 => self.pauth_breach as u32,
            PAUTH_CHIP_TOKEN_0 => self.cfg.chip_token as u32,
            PAUTH_CHIP_TOKEN_1 => (self.cfg.chip_token >> 32) as u32,
            PRAMHT..=0x64FFFF | PRAMRO..=0x657FFF | PRAMIN..=0x7FFFFF => {
                let off = self.ramin_offset(addr);
                u32::from_le_bytes(self.ramin[off..off + 4].try_into().unwrap())
            }
            USER..=0xFFFFFF => self.user_read(addr),
            _ => self.other(addr),
        }
    }

    /// 32-bit write at a BAR0 offset.
    pub fn write32(&mut self, addr: u32, val: u32, vram: &mut [u8]) {
        let addr = addr & (BAR0_SIZE - 1);
        if addr >= PDFB {
            let Some(off) = self.pdfb_offset(addr, vram.len()) else { return };
            let off = off & !3;
            vram[off..off + 4].copy_from_slice(&val.to_le_bytes());
            self.dirty.add(off as u32, 4);
            return;
        }
        let addr = addr & !3;
        match addr {
            PMC_BOOT_0 => {}
            PMC_INTR_0 => self.pmc_soft_intr = val & PMC_INTR_SOFTWARE != 0,
            PMC_INTR_EN_0 => self.pmc_intr_en = val & 0x3333,
            PMC_ENABLE => self.pmc_enable = val,
            PFIFO..=0x003FFF => {
                if !self.pfifo.write(addr, val) {
                    self.other.insert(addr, val);
                }
                // Software may have serviced an error or re-enabled pulling.
                self.run_cache0(vram);
                self.run_puller(vram);
            }
            PTIMER_INTR_0 => self.ptimer_intr &= !val,
            PTIMER_INTR_EN_0 => self.ptimer_intr_en = val,
            PTIMER_TIME_0 => self.ptimer_ns = (self.ptimer_ns & !0xFFFF_FFFF) | (val & !0x1F) as u64,
            PTIMER_TIME_1 => self.ptimer_ns = (self.ptimer_ns & 0xFFFF_FFFF) | ((val & 0x1FFF_FFFF) as u64) << 32,
            PTIMER_ALARM_0 => self.ptimer_alarm = val,
            PGRAPH..=0x400FFF => {
                self.pgraph.write(addr, val);
                // The RM acks a context switch by clearing INTR_0 bit 4; the puller resumes.
                if self.pgraph_wait_ctxsw && self.pgraph.reg(PGRAPH_INTR_0) & PGRAPH_INTR_CONTEXT_SWITCH == 0 {
                    self.pgraph_wait_ctxsw = false;
                    self.run_puller(vram);
                }
                // Likewise a software-method trap: acked by clearing INTR_1 bit 0.
                if self.pgraph_wait_trap && self.pgraph.reg(PGRAPH_INTR_1) & 1 == 0 {
                    self.pgraph_wait_trap = false;
                    self.run_puller(vram);
                }
            }
            PGRAPH_METHOD_WINDOWS..=PGRAPH_METHOD_WINDOWS_END => {
                // UNVERIFIED: whether host writes to the method windows execute (§H.2 #7).
                // The model executes them on a private object slot using the window's class.
                let device = (addr >> 16) as u8;
                let ctx = (self.pgraph.reg(PGRAPH_CTX_SWITCH) & !(0x7F << 16)) | (device as u32) << 16;
                self.exec_method(DIRECT_SLOT, device & 0x1F, ctx, addr & 0x1FFC, val, vram);
            }
            PFB_BOOT_0 => self.pfb_boot0 = val,
            PFB_CONFIG_0 => self.pfb_config0 = val & !1,
            PRAM_CONFIG_0 => self.pram_config = val & 3,
            PAUTH..=0x605FFF if addr >= PAUTH_PASSWD_0 => {
                // Never acted upon; the model only records that it happened.
                self.pauth_breach = true;
                self.stats.password_writes += 1;
            }
            PRAMPW..=0x607FFF => {
                self.pauth_breach = true;
                self.stats.password_writes += 1;
            }
            PRAMHT..=0x64FFFF | PRAMRO..=0x657FFF | PRAMIN..=0x7FFFFF => {
                let off = self.ramin_offset(addr);
                self.ramin[off..off + 4].copy_from_slice(&val.to_le_bytes());
            }
            USER..=0xFFFFFF => self.user_write(addr, val, vram),
            _ => {
                self.other.insert(addr, val);
            }
        }
    }

    /// Whether the PCI INTA line is asserted (PMC_INTR_EN_0 INTA field: 1 = hardware, 2 = software).
    pub fn irq_asserted(&self) -> bool {
        match self.pmc_intr_en & 3 {
            1 => self.pmc_intr() & !PMC_INTR_SOFTWARE != 0,
            2 => self.pmc_soft_intr,
            _ => false,
        }
    }

    /// Attach host system memory for DMA. Kept across `reset`.
    pub fn set_sysmem(&mut self, m: Box<dyn SysMem>) {
        self.sysmem = Some(m);
    }

    /// Vertical blank started (called by the host's display timing).
    pub fn vblank_start(&mut self) {
        self.pfb_config0 |= 1;
        self.pgraph.raise(PGRAPH_INTR_VBLANK, 0);
    }

    pub fn vblank_end(&mut self) {
        self.pfb_config0 &= !1;
    }

    /// Advance PTIMER by `ns` nanoseconds of emulated time.
    pub fn advance_ns(&mut self, ns: u64) {
        let before = self.ptimer_ns as u32;
        self.ptimer_ns = self.ptimer_ns.wrapping_add(ns);
        let after = self.ptimer_ns as u32;
        // Alarm fires when the low 32 bits pass ALARM_0.
        let a = self.ptimer_alarm;
        let passed = if after >= before { before < a && a <= after } else { before < a || a <= after };
        if passed || ns >= 1 << 32 {
            self.ptimer_intr |= 1;
        }
    }

    /// VRAM byte range written since the last call.
    pub fn take_dirty(&mut self) -> Option<(u32, u32)> {
        self.dirty.take()
    }

    /// The scan-out configuration from PFB, for the host's display. Returns
    /// (start byte, pitch bytes, width, height, bpp).
    pub fn display(&self) -> Surface {
        let mut s = self.surface(0);
        let vdisp = self.other(PFB_VER_DISP_WIDTH) & 0x7FF;
        if vdisp != 0 {
            // PFB_CONFIG_0 bit 20 (SCANLINE_DUPLICATE): each framebuffer line is scanned
            // out twice. The Windows driver's 320x240x16 mode (traced 2026-11-07) sets it
            // with VER_DISP_WIDTH = 480, horizontal 12/20/64/320, its own DAC pixel clock
            // and two DAC mode registers. The host sees the framebuffer's lines once: a
            // 320x240 picture, not a 320x480 one.
            s.height = if self.pfb_config0 & 1 << 20 != 0 { vdisp / 2 } else { vdisp };
        }
        // The pitch class (PFB_CONFIG_0 bits 6:4) is only the line stride: NVRM emulates the
        // 720x400 VGA text screen with pitch class 1024 and HOR_DISP_WIDTH = 0x2D0.
        // UNVERIFIED: HOR_DISP_WIDTH counts pixels, VER_DISP_WIDTH lines.
        let hdisp = self.other(PFB_HOR_DISP_WIDTH) & 0x7FF;
        if hdisp != 0 && hdisp <= s.width {
            s.width = hdisp;
        }
        s.base = self.other(PFB_START);
        s
    }

    pub fn pfb_reg(&self, addr: u32) -> u32 {
        match addr {
            PFB_CONFIG_0 => self.pfb_config0,
            PFB_BOOT_0 => self.pfb_boot0,
            _ => self.other(addr),
        }
    }

    // ------------------------------------------------------------------------------------------
    // Internals
    // ------------------------------------------------------------------------------------------

    fn other(&self, addr: u32) -> u32 {
        *self.other.get(&addr).unwrap_or(&0)
    }

    fn pmc_intr(&self) -> u32 {
        let mut v = 0;
        if self.pfifo.pending() {
            v |= UNIT_PFIFO;
        }
        if self.pgraph.pending() {
            v |= UNIT_PGRAPH;
        }
        if self.pgraph.vblank_pending() {
            v |= UNIT_PFB;
        }
        if self.ptimer_intr & self.ptimer_intr_en != 0 {
            v |= UNIT_PTIMER;
        }
        if self.pmc_soft_intr {
            v |= PMC_INTR_SOFTWARE;
        }
        v
    }

    /// PDFB offset -> VRAM byte offset, or `None` for a bank that isn't fitted.
    ///
    /// When PFB_BOOT_0 claims more memory than is fitted, accesses to the missing banks are lost.
    /// Both memory probes then find the right size: the VBIOS writes the same value to PDFB+0/4/8
    /// with RAM_AMOUNT = 4 MB and checks whether +8 kept it; NVRM.LIB initMc_ +0x132..0x1F4 writes
    /// 0x11/0x22/0x44 to +0/+4/+8 and reads back which survived.
    // UNVERIFIED: the real bank interleave and what a missing bank reads as (0 here). Modelled:
    // 2 MB fitted -> offsets with address bit 3 set are missing; 1 MB fitted -> bits 2 or 3.
    fn pdfb_offset(&self, addr: u32, len: usize) -> Option<usize> {
        let off = addr & 0xFF_FFFF;
        let configured: u32 = 1 << (20 + (self.pfb_boot0 & 3).min(2));
        let fitted = len as u32;
        if configured > fitted {
            let missing = if fitted <= 1 << 20 { 0xC } else { 0x8 };
            if off & missing != 0 {
                return None;
            }
        }
        Some((off as usize) & (len - 1))
    }

    /// RAMHT/RAMRO/PRAMIN window -> RAMIN offset. RAMHT sits at RAMIN 0, then 4 KB of RAMFC,
    /// then RAMRO (same size as RAMHT).
    // UNVERIFIED: the order of the fixed structures inside RAMIN. Sizes follow PRAM_CONFIG
    // (12/20/36/68 KB = RAMHT 2^n KB + RAMFC 4 KB + RAMRO 2^n KB).
    fn ramin_offset(&self, addr: u32) -> usize {
        let ramht_size = 0x800 * ramht_depth(self.pram_config);
        let off = match addr {
            PRAMHT..=0x647FFF => addr - PRAMHT,
            0x648000..=0x64FFFF => ramht_size + (addr - PRAMFC),
            PRAMRO..=0x657FFF => ramht_size + 0x1000 + (addr - PRAMRO),
            _ => addr - PRAMIN,
        };
        (off as usize) & (self.ramin.len() - 4)
    }

    fn ramin32(&self, off: u32) -> u32 {
        let o = (off as usize) & (self.ramin.len() - 4);
        u32::from_le_bytes(self.ramin[o..o + 4].try_into().unwrap())
    }

    /// Look a handle up in RAMHT for a channel. Returns the 24-bit context.
    fn ramht_lookup(&self, handle: u32, chid: u32) -> Option<u32> {
        let depth = ramht_depth(self.pram_config);
        let h = ramht_hash(handle, chid);
        for i in 0..depth {
            let slot = h * depth + i;
            let w0 = self.ramin32(slot * 8);
            let w1 = self.ramin32(slot * 8 + 4);
            if w0 == handle && (w1 >> 24) & 0x7F == chid && w1 != 0 {
                return Some(w1 & 0xFF_FFFF);
            }
        }
        None
    }

    fn user_read(&mut self, addr: u32) -> u32 {
        let off = addr & (USER_SUBCHANNEL_STRIDE - 1);
        let chid = (addr - USER) / USER_CHANNEL_STRIDE;
        match off {
            USER_FREE => {
                if chid == self.pfifo.push1 || self.pfifo.is_empty() {
                    self.pfifo.free_bytes()
                } else {
                    0
                }
            }
            // UNVERIFIED: reads of other USER offsets (NVTR: "read only free").
            _ => 0,
        }
    }

    fn user_write(&mut self, addr: u32, val: u32, vram: &mut [u8]) {
        let off = addr & (USER_SUBCHANNEL_STRIDE - 1);
        let sub = (addr >> 13) & 7;
        let chid = (addr - USER) / USER_CHANNEL_STRIDE;
        self.stats.user_writes += 1;
        match off {
            USER_FREE => return,
            USER_PASSWORD..=0x2F => {
                self.pauth_breach = true;
                self.stats.password_writes += 1;
                return;
            }
            // push/pop and the rest of the control block don't enter the FIFO.
            0x04..=0xFC => return,
            _ => {}
        }
        if self.pfifo.push0 & 1 == 0 {
            // Pusher disabled: the write would go to RUNOUT. The model drops it.
            self.runout();
            return;
        }
        if chid != self.pfifo.push1 {
            // UNVERIFIED: channel switching. The model switches CACHE1 to the writing channel
            // when the FIFO is empty, saving/restoring the subchannel contexts in RAMFC.
            if self.pfifo.is_empty() && self.pfifo.caches & 1 != 0 {
                self.switch_channel(chid);
            } else {
                self.runout();
                return;
            }
        }
        if !self.pfifo.enqueue(Entry { method: sub << 13 | off, data: val }) {
            self.runout();
            return;
        }
        self.run_puller(vram);
    }

    fn runout(&mut self) {
        self.stats.runouts += 1;
        self.pfifo.intr |= PFIFO_INTR_RUNOUT;
    }

    fn switch_channel(&mut self, chid: u32) {
        let ramht_size = 0x800 * ramht_depth(self.pram_config);
        let base = |c: u32| (ramht_size + c * 32) as usize;
        let old = base(self.pfifo.push1);
        for i in 0..8 {
            let o = old + i * 4;
            self.ramin[o..o + 4].copy_from_slice(&self.pfifo.ctx[i].to_le_bytes());
        }
        let new = base(chid);
        for i in 0..8 {
            let o = new + i * 4;
            self.pfifo.ctx[i] = u32::from_le_bytes(self.ramin[o..o + 4].try_into().unwrap());
        }
        self.pfifo.push1 = chid;
    }

    /// CACHE0: execute the injected method (if any) when its puller is enabled.
    // UNVERIFIED: CACHE0 executes on the subchannel slot named in its METHOD word, sharing that
    // slot's volatile object state with CACHE1.
    fn run_cache0(&mut self, vram: &mut [u8]) {
        if self.pfifo.c0_pull0 & 1 == 0 || self.pfifo.c0_put == self.pfifo.c0_get {
            return;
        }
        let e = self.pfifo.c0_entry;
        let ctx = self.pfifo.c0_ctx;
        let device = (ctx >> CTX_DEVICE_SHIFT) & CTX_DEVICE_MASK;
        if e.offset() != 0 && device != 0 {
            self.exec_method(e.subchannel(), (device & 0x1F) as u8, ctx, e.offset(), e.data, vram);
        }
        self.stats.cache0_methods += 1;
        self.pfifo.c0_get = self.pfifo.c0_put;
    }

    /// Drain CACHE1 into PGRAPH until it is empty, pulling is disabled, or an error stalls it.
    fn run_puller(&mut self, vram: &mut [u8]) {
        while self.pfifo.pull0 & 1 != 0 && !self.pfifo.stalled && !self.pgraph_wait_ctxsw && !self.pgraph_wait_trap {
            let Some(e) = self.pfifo.head() else { break };
            let sub = e.subchannel();
            let mthd = e.offset();
            let chid = self.pfifo.push1;
            if mthd == 0 {
                // Bind: look the handle up in RAMHT.
                match self.ramht_lookup(e.data, chid) {
                    Some(ctx) if (ctx >> CTX_DEVICE_SHIFT) & CTX_DEVICE_MASK != 0 => {
                        self.pfifo.ctx[sub] = ctx;
                        self.pfifo.pull1 = sub as u32 | 0x100;
                        self.pfifo.pull0 &= !0x110;
                        self.stats.binds += 1;
                    }
                    found => {
                        // Unknown handle (hash failed) or software object: the RM's job.
                        self.pfifo.pull0 = (self.pfifo.pull0 & 1) | if found.is_none() { 0x10 } else { 0x100 };
                        self.cache_error(sub);
                        break;
                    }
                }
                self.pfifo.advance_get();
                continue;
            }
            let ctx = self.pfifo.ctx[sub];
            let device = (ctx >> CTX_DEVICE_SHIFT) & CTX_DEVICE_MASK;
            if device == 0 {
                // Method for a software object.
                self.pfifo.pull0 = (self.pfifo.pull0 & 1) | 0x100;
                self.cache_error(sub);
                break;
            }
            self.pfifo.pull1 = sub as u32;
            // PGRAPH holds one channel's state. A method from another channel raises
            // CONTEXT_SWITCH and waits: NVRM's grService_ then runs grLoadChannelContext_ (save the
            // old channel's PGRAPH state, load the new one) and acks INTR_0 bit 4.
            let cur = (self.pgraph.reg(PGRAPH_CTX_SWITCH) >> 16) & 0x7F;
            // CTX_CONTROL bit 16 (CHID valid, nv1_ref.h) clear also asks for a switch: Carc's
            // real NV1 did on the first method after `CTX_CONTROL = 0x10000000` (native 02-04).
            if chid != cur || self.pgraph.reg(PGRAPH_CTX_CONTROL) & (1 << 16) == 0 {
                self.pgraph.set_reg(PGRAPH_CTX_SWITCH, chid << 16 | (ctx & 0xFFFF));
                let misc = self.pgraph.reg(PGRAPH_MISC) & !0x1F000;
                self.pgraph.set_reg(PGRAPH_MISC, misc | (device & 0x1F) << 12);
                self.pgraph.set_reg(PGRAPH_TRAPPED_ADDR, (device & 0x1F) << 16 | mthd);
                self.pgraph.set_reg(PGRAPH_TRAPPED_DATA, e.data);
                self.pgraph.raise(PGRAPH_INTR_CONTEXT_SWITCH, 0);
                self.pgraph_wait_ctxsw = true;
                self.stats.context_switches += 1;
                break;
            }
            self.exec_method(sub, (device & 0x1F) as u8, ctx, mthd, e.data, vram);
            self.pfifo.advance_get();
        }
    }

    /// Stall on the head entry. PULL1 bits 2:0 name the faulting subchannel: NVRM's
    /// fifoService_ installs the object's context into CACHE1_CTX(PULL1 & 7).
    fn cache_error(&mut self, sub: usize) {
        self.pfifo.pull1 = (self.pfifo.pull1 & !7) | sub as u32;
        self.stats.cache_errors += 1;
        self.pfifo.stalled = true;
        self.pfifo.intr |= PFIFO_INTR_CACHE_ERROR;
    }

    /// Translate a byte offset in the DMA object `inst` (PRAMIN, 16-byte units) to a physical
    /// address. Instance layout per NVRM.LIB dmaAllocInstance_: +0 = page offset | 0x10000,
    /// +4 = limit (page offset + length), +8.. = one PTE per 4 KB page, 0xFFFFFFFF-terminated.
    // UNVERIFIED: PTE = physical page address in bits 31:12 (low bits ignored).
    fn dma_xlate(&self, inst: u32, off: u32) -> Option<u32> {
        let base = inst * 16;
        let w0 = self.ramin32(base);
        let limit = self.ramin32(base + 4);
        let l = (w0 & 0xFFF).checked_add(off)?;
        if l >= limit {
            return None;
        }
        let pte = self.ramin32(base + 8 + 4 * (l >> 12));
        if pte == 0xFFFF_FFFF {
            return None;
        }
        Some((pte & !0xFFF) + (l & 0xFFF))
    }

    /// Copy between the framebuffer and the current DMA object (PGRAPH_DMA) for the memory
    /// image classes. Pixels move raw at the canvas depth.
    // UNVERIFIED: no format conversion (SetColorFormat for 0x13/0x14 is RM software state).
    fn mem_image(&mut self, slot: usize, class: u8, ctx: u32, mthd: u32, data: u32, vram: &mut [u8]) -> bool {
        let st = &mut self.mem_image[slot];
        match mthd {
            0x308 => st.point = data,
            0x30C => st.size = data,
            0x310 => st.pitch = data as i32,
            0x314 => {
                let st = *st;
                let inst = self.pgraph.reg(PGRAPH_DMA) & 0xFFFF;
                let buffer = color_buffer(ctx);
                let surf = self.surface(buffer);
                let bpp = (surf.bpp / 8) as usize;
                let (x0, y0) = raster::s16_pair(st.point);
                let (w, h) = raster::u16_pair(st.size);
                let mut row = alloc::vec![0u8; w as usize * bpp];
                for y in 0..h as i32 {
                    let fy = y0 + y;
                    let line_off = data as i64 + y as i64 * st.pitch as i64;
                    if class == CLASS_IMAGE_TO_MEM {
                        for x in 0..w as i32 {
                            let fx = x0 + x;
                            let o = surf.base as i64 + fy as i64 * surf.pitch as i64 + fx as i64 * bpp as i64;
                            for b in 0..bpp {
                                row[x as usize * bpp + b] = if fx >= 0 && fy >= 0 && (fx as u32) < surf.width && (fx as u32) < surf.pitch && o >= 0 {
                                    *vram.get(o as usize + b).unwrap_or(&0)
                                } else {
                                    0
                                };
                            }
                        }
                        if !self.dma_copy_out(inst, line_off, &row) {
                            break;
                        }
                    } else {
                        if !self.dma_copy_in(inst, line_off, &mut row) {
                            break;
                        }
                        for x in 0..w as i32 {
                            let fx = x0 + x;
                            if fx < 0 || fy < 0 || fx as u32 >= surf.width || fy as u32 >= surf.height {
                                continue;
                            }
                            let o = (surf.base + fy as u32 * surf.pitch + fx as u32 * bpp as u32) as usize;
                            if o + bpp <= vram.len() {
                                vram[o..o + bpp].copy_from_slice(&row[x as usize * bpp..x as usize * bpp + bpp]);
                                self.dirty.add(o as u32, bpp as u32);
                            }
                        }
                    }
                }
                self.pgraph.primitives += 1;
                self.pgraph.complete(slot, mthd, data);
            }
            // Patch/format/ctxdma methods are RM software (grService_ class 0x12-0x14 list).
            _ => return false,
        }
        true
    }

    fn dma_copy_out(&mut self, inst: u32, off: i64, bytes: &[u8]) -> bool {
        let mut start = 0;
        while start < bytes.len() {
            let o = off + start as i64;
            let n = (0x1000 - (o & 0xFFF) as usize).min(bytes.len() - start);
            let Some(phys) = (if o >= 0 { self.dma_xlate(inst, o as u32) } else { None }) else {
                self.stats.dma_faults += 1;
                return false;
            };
            if let Some(m) = self.sysmem.as_mut() {
                m.write(phys, &bytes[start..start + n]);
            }
            self.stats.dma_bytes += n as u64;
            start += n;
        }
        true
    }

    fn dma_copy_in(&mut self, inst: u32, off: i64, bytes: &mut [u8]) -> bool {
        let mut start = 0;
        while start < bytes.len() {
            let o = off + start as i64;
            let n = (0x1000 - (o & 0xFFF) as usize).min(bytes.len() - start);
            let Some(phys) = (if o >= 0 { self.dma_xlate(inst, o as u32) } else { None }) else {
                self.stats.dma_faults += 1;
                return false;
            };
            if let Some(m) = self.sysmem.as_mut() {
                m.read(phys, &mut bytes[start..start + n]);
            }
            self.stats.dma_bytes += n as u64;
            start += n;
        }
        true
    }

    fn exec_method(&mut self, slot: usize, class: u8, ctx: u32, mthd: u32, data: u32, vram: &mut [u8]) {
        self.stats.methods += 1;
        if (class == CLASS_IMAGE_FROM_MEM || class == CLASS_IMAGE_TO_MEM) && self.mem_image(slot, class, ctx, mthd, data, vram) {
            let misc = self.pgraph.reg(PGRAPH_MISC) & !0x1F000;
            self.pgraph.set_reg(PGRAPH_MISC, misc | ((class as u32) & 0x1F) << 12);
            return;
        }
        // PGRAPH's view of the current object, as NVRM's grService_ reads it: CTX_SWITCH holds
        // the channel in bits 22:16 and the object's context bits 15:0 (what grContextToObject_
        // matches), PGRAPH_MISC bits 16:12 the hardware class.
        // UNVERIFIED: CTX_SWITCH low half = RAMHT ctx bits 15:0.
        let chid = self.pfifo.push1;
        self.pgraph.set_reg(PGRAPH_CTX_SWITCH, chid << 16 | (ctx & 0xFFFF));
        let misc = self.pgraph.reg(PGRAPH_MISC) & !0x1F000;
        self.pgraph.set_reg(PGRAPH_MISC, misc | ((class as u32) & 0x1F) << 12);
        let buffer = color_buffer(ctx);
        let surf = self.surface(buffer);
        let mut clip = Clip { x0: 0, y0: 0, x1: surf.width as i32, y1: surf.height as i32 };
        // MISC bit 4 (DMA, nv1_ref.h) off: the method runs and no pixel reaches memory, as on
        // Carc's real NV1 (native 06-10: CACHE1 drained, VRAM untouched). NVRM leaves MISC at
        // 0x07000111 after a patch load.
        if self.pgraph.reg(PGRAPH_MISC) & 0x10 == 0 {
            clip = Clip { x0: 0, y0: 0, x1: 0, y1: 0 };
        }
        if ctx & CTX_USER_CLIP != 0 {
            let r = |a| self.pgraph.reg(a) as i32;
            clip = clip.intersect(Clip {
                x0: r(PGRAPH_ABS_UCLIP_XMIN),
                y0: r(PGRAPH_ABS_UCLIP_YMIN),
                x1: r(PGRAPH_ABS_UCLIP_XMAX),
                y1: r(PGRAPH_ABS_UCLIP_YMAX),
            });
        }
        self.pgraph.sync_format(slot, class, ctx);
        let mut tgt = Target { vram, surf, clip, dirty: &mut self.dirty };
        // UNVERIFIED: PMC_ENABLE does not gate anything. A software-method trap stops the puller
        // until the RM acks INTR_1 bit 0 (Carc's NV1, native14: the FIFO filled at the method
        // after the QTM's trapped 0x300, GET already past it); the data trap is still a guess.
        if let Err(t) = self.pgraph.method(slot, class, ctx, mthd, data, &mut tgt) {
            self.stats.pgraph_traps += 1;
            // grService_ masks TRAPPED_ADDR with 0x1FFF to get the method; bits 20:16 hold the
            // hardware class (Carc's NV1, native15: 0xc0304, 0xe0300, 0xd0300 for classes C/E/D).
            self.pgraph.set_reg(PGRAPH_TRAPPED_ADDR, u32::from(class & 0x1F) << 16 | mthd);
            self.pgraph.set_reg(PGRAPH_TRAPPED_DATA, data);
            match t {
                // INTR_0 bit 0 summarises INTR_1; INTR_1 bit 0 = method the hardware didn't do
                // (grService_ then calls classSoftwareMethod_ / notifyDefaultError_).
                Trap::Method => {
                    self.pgraph.raise(1, 1);
                    self.pgraph_wait_trap = true;
                }
                // UNVERIFIED: invalid data reported as INTR_0 bit 16, which grService_ turns into
                // an error notification (0x06010113) and an EXCEPTIONS reset.
                Trap::Data => self.pgraph.raise(PGRAPH_INTR_METHOD_COUNT, 0),
            }
        }
    }

    /// Render/scan-out surface from PFB_CONFIG_0 (pitch class and depth).
    // UNVERIFIED: buffer b > 0 (COLOR_BUFFER) is placed right after buffer 0, and the visible
    // height comes from PFB_VER_DISP_WIDTH (or fills VRAM when that is 0).
    fn surface(&self, buffer: u32) -> Surface {
        let width = match (self.pfb_config0 >> 4) & 7 {
            0 => 576,
            1 => 640,
            2 => 800,
            3 => 1024,
            4 => 1152,
            5 => 1280,
            _ => 1600,
        };
        let bpp = match (self.pfb_config0 >> 8) & 3 {
            0 | 1 => 8, // 4 bpp canvases are not modelled
            2 => 16,
            _ => 32,
        };
        let pitch = width * bpp / 8;
        // Rendering may reach all of VRAM: NVDISP keeps a glyph/bitmap cache below the visible
        // lines and blits from it.
        // UNVERIFIED: the canvas limit (PGRAPH CANVAS_MIN/MAX is ignored).
        let height = self.cfg.vram_size / pitch;
        // UNVERIFIED: the second buffer starts at half of VRAM. The 2.30 D3D HAL flips with
        // PFB_START = 0 / 0x100000 on the 2 MB board.
        let base = buffer.min(1) * (self.cfg.vram_size / 2);
        Surface { base, pitch, width, height, bpp }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_registers() {
        let mut vram = vec![0u8; 2 << 20];
        let mut n = Nv1::new(Config::default());
        let boot0 = n.read32(PMC_BOOT_0, &mut vram);
        assert_eq!((boot0 >> 16) & 0xFF, 1, "architecture NV1");
        assert!((1..=3).contains(&(boot0 & 0xFF)), "revision B");
        assert_eq!(n.read32(PFB_BOOT_0, &mut vram) & 3, 1, "2 MB");
    }

    #[test]
    fn memory_probe_finds_2mb() {
        // Replays NVRM.LIB initMc_'s probe.
        let mut vram = vec![0u8; 2 << 20];
        let mut n = Nv1::new(Config::default());
        n.write32(PFB_BOOT_0, 2, &mut vram);
        n.write32(PDFB + 8, 0x44, &mut vram);
        n.write32(PDFB + 4, 0x22, &mut vram);
        n.write32(PDFB, 0x11, &mut vram);
        let r = |n: &mut Nv1, v: &mut Vec<u8>, a| n.read32(PDFB + a, v) & 0xFF;
        assert_ne!(r(&mut n, &mut vram, 8), 0x44);
        // The VBIOS variant: same value everywhere, +8 must not keep it.
        n.write32(PDFB + 8, 0x4E56_3142, &mut vram);
        assert_ne!(n.read32(PDFB + 8, &mut vram), 0x4E56_3142);
        assert_eq!(r(&mut n, &mut vram, 4), 0x22);
        assert_eq!(r(&mut n, &mut vram, 0), 0x11);
    }
}
