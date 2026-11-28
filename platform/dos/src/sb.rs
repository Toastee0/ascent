//! Sound Blaster digital output: SB16 (DSP 4.xx, 16-bit stereo), SB Pro (DSP 3.xx, 8-bit
//! stereo through high-speed mode) and SB 2.0 (DSP 2.xx, 8-bit mono), found through the
//! `BLASTER` variable (`A220 I5 D1 H5 P330 T6`).
//!
//! One auto-init DMA transfer loops over a buffer of two halves in conventional memory
//! (DPMI 0100h, placed so it crosses no 64 KB / 128 KB DMA page). The DSP interrupts at
//! the end of each half; the handler mixes the next block of the game's sound into the
//! half that just finished, so the card plays one half while the other is written. That is
//! Descent's arrangement (HMI SOS mixed in the interrupt too): the mix runs at the card's
//! pace whatever the frame rate, and a slow frame on the P166 never starves the sound.
//!
//! The interrupt path (`ascent_snd_irq` below, then `irq_body`):
//! - switches to its own 16 KB stack in our data object (the host may enter it on a stack
//!   whose base is not zero, and Rust code takes addresses of locals);
//! - saves the x87 state with FNSAVE and loads our control word (DOS/32A does not save the
//!   FPU for us; the mixer is integer-only, the save is a safety net);
//! - never allocates and never re-enables interrupts; the game's own calls into the mixer
//!   run with interrupts off (`crate::sound::with_core`), so the two never overlap;
//! - acknowledges the DSP (2xEh for 8-bit, 2xFh for 16-bit) and sends the EOI(s).
//!
//! Everything is put back by `stop` and by `emergency_restore` (the panic path): DSP reset,
//! DMA channel masked, PIC mask bit and vector restored.

use crate::dos::{self, inb, outb, Regs};
use crate::dpmi;
use core::ptr::{addr_of, addr_of_mut};

/// Frames per half buffer at 22050 Hz (46 ms; one to two halves of latency).
const HALF_22K: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// DSP 4.xx: 16-bit signed stereo.
    Sb16,
    /// DSP 3.xx: 8-bit unsigned stereo (high-speed auto-init).
    SbPro,
    /// DSP 2.xx: 8-bit unsigned mono.
    Sb2,
}

#[derive(Clone, Copy, Debug)]
pub struct Blaster {
    pub base: u16,
    pub irq: u8,
    pub dma8: u8,
    pub dma16: Option<u8>,
    pub mpu: Option<u16>,
    pub kind_hint: u8,
}

/// The value of an environment variable, from the PSP's environment block.
pub fn env_var(name: &str) -> Option<alloc::string::String> {
    let sel = unsafe { dos::ASCENT_PSP_SEL };
    let env_seg: u16;
    unsafe {
        core::arch::asm!("push es", "mov es, {s:x}", "mov {v:x}, word ptr es:[0x2C]", "pop es", s = in(reg) sel as u32, v = out(reg) env_seg);
    }
    if env_seg == 0 {
        return None;
    }
    let base = dpmi::selector_base(env_seg).unwrap_or((env_seg as u32) << 4);
    let rd = |o: u32| unsafe { core::ptr::read_volatile((base + o) as *const u8) };
    let mut o = 0u32;
    while o < 32 * 1024 && rd(o) != 0 {
        let mut s = alloc::string::String::new();
        while rd(o) != 0 && s.len() < 256 {
            s.push(rd(o) as char);
            o += 1;
        }
        o += 1;
        if let Some((k, v)) = s.split_once('=') {
            if k.eq_ignore_ascii_case(name) {
                return Some(alloc::string::String::from(v));
            }
        }
    }
    None
}

impl Blaster {
    pub fn from_env() -> Option<Blaster> {
        Self::parse(&env_var("BLASTER")?)
    }

    pub fn parse(s: &str) -> Option<Blaster> {
        let mut b = Blaster { base: 0, irq: 0, dma8: 0xFF, dma16: None, mpu: None, kind_hint: 0 };
        for t in s.split_ascii_whitespace() {
            let (c, v) = t.split_at(1);
            match c.to_ascii_uppercase().as_str() {
                "A" => b.base = u16::from_str_radix(v, 16).ok()?,
                "I" => b.irq = v.parse().ok()?,
                "D" => b.dma8 = v.parse().ok()?,
                "H" => b.dma16 = v.parse().ok(),
                "P" => b.mpu = u16::from_str_radix(v, 16).ok(),
                "T" => b.kind_hint = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        (b.base != 0 && b.irq != 0 && b.irq < 16 && b.dma8 < 4).then_some(b)
    }
}

// ------------------------------------------------------------------ DSP

fn dsp_write(base: u16, v: u8) -> bool {
    for _ in 0..100_000 {
        if unsafe { inb(base + 0xC) } & 0x80 == 0 {
            unsafe { outb(base + 0xC, v) };
            return true;
        }
    }
    false
}

fn dsp_read(base: u16) -> Option<u8> {
    for _ in 0..100_000 {
        if unsafe { inb(base + 0xE) } & 0x80 != 0 {
            return Some(unsafe { inb(base + 0xA) });
        }
    }
    None
}

/// DSP reset (1 to 2x6h, 3 us, 0), then 0AAh from the data port.
pub fn dsp_reset(base: u16) -> bool {
    unsafe {
        outb(base + 6, 1);
        crate::ticks::delay_us(10);
        outb(base + 6, 0);
    }
    for _ in 0..50 {
        if dsp_read(base) == Some(0xAA) {
            return true;
        }
    }
    false
}

/// DSP version (major, minor) by command E1h.
pub fn dsp_version(base: u16) -> Option<(u8, u8)> {
    if !dsp_write(base, 0xE1) {
        return None;
    }
    Some((dsp_read(base)?, dsp_read(base)?))
}

// ------------------------------------------------------------------ DMA (8237)

const DMA8_PAGE: [u16; 4] = [0x87, 0x83, 0x81, 0x82];
const DMA16_PAGE: [u16; 4] = [0x8F, 0x8B, 0x89, 0x8A];

/// Programs channel `ch` for auto-init single-cycle reads of `len` bytes at `phys`.
fn dma_start(ch: u8, phys: u32, len: u32, auto: bool) {
    let mode = if auto { 0x58 } else { 0x48 };
    unsafe {
        if ch < 4 {
            outb(0x0A, 0x04 | ch); // mask
            outb(0x0C, 0); // flip-flop
            outb(0x0B, mode | ch); // single (auto-init), read (memory -> card)
            let a = u16::from(ch) * 2;
            outb(a, phys as u8);
            outb(a, (phys >> 8) as u8);
            outb(DMA8_PAGE[usize::from(ch)], (phys >> 16) as u8);
            let n = len - 1;
            outb(a + 1, n as u8);
            outb(a + 1, (n >> 8) as u8);
            outb(0x0A, ch); // unmask
        } else {
            let c = ch - 4;
            outb(0xD4, 0x04 | c);
            outb(0xD8, 0);
            outb(0xD6, mode | c);
            let a = 0xC0 + u16::from(c) * 4;
            let w = phys >> 1;
            outb(a, w as u8);
            outb(a, (w >> 8) as u8);
            outb(DMA16_PAGE[usize::from(c)], ((phys >> 16) & 0xFE) as u8);
            let n = len / 2 - 1;
            outb(a + 2, n as u8);
            outb(a + 2, (n >> 8) as u8);
            outb(0xD4, c);
        }
    }
}

fn dma_mask(ch: u8) {
    unsafe {
        if ch < 4 {
            outb(0x0A, 0x04 | ch);
        } else {
            outb(0xD4, 0x04 | (ch - 4));
        }
    }
}

// ------------------------------------------------------------------ the interrupt

/// What the handler fills a half with: `out` is interleaved stereo i16, `frames` long.
pub type Fill = fn(out: &mut [i16]);

struct State {
    base: u16,
    irq: u8,
    dma: u8,
    kind: Kind,
    /// DMA buffer (linear = physical, below 1 MB) and its half size in bytes.
    buf: u32,
    half_bytes: u32,
    frames: usize,
    /// Which half the card plays next after this interrupt (the one to fill is the other).
    next_fill: u32,
    fill: Fill,
    /// Old vector, PIC mask bit state.
    vector: u8,
    old_sel: u16,
    old_off: u32,
    pic_was_masked: bool,
    dos_sel: u16,
}

static mut STATE: Option<State> = None;
/// (DSP base, IRQ) while the SB Pro's priming byte plays; its interrupt sets PRIME_DONE.
static mut PRIME: (u16, u8) = (0, 0);
static mut PRIME_DONE: bool = false;
/// `/SWAPLR`: SB Pro stereo with the channels the other way round (86Box's SB Pro always
/// starts a transfer on the right, so it needs this; a real one primed as Creative says
/// should not).
pub static mut SWAP_LR: bool = false;
/// Interrupts handled.
#[no_mangle]
static mut ASCENT_SND_IRQS: u32 = 0;
/// TSC cycles spent in the handler body, and the worst single one.
static mut BODY_CYCLES: u64 = 0;
static mut BODY_MAX: u64 = 0;
/// Mix scratch: interleaved stereo i16 for one half (frames <= HALF_22K * 2).
static mut MIX: [i16; HALF_22K * 4] = [0; HALF_22K * 4];

/// The handler's stack.
#[no_mangle]
static mut ASCENT_SND_STACK: [u8; 16384] = [0; 16384];

core::arch::global_asm!(
    ".section .text.sndirq,\"ax\",@progbits",
    ".globl ascent_snd_irq",
    "ascent_snd_irq:",
    "    push ds",
    "    push es",
    "    push fs",
    "    push gs",
    "    pushad",
    "    mov ax, word ptr cs:[ASCENT_DS_SEL]",
    "    mov ds, ax",
    "    mov es, ax",
    "    mov ebx, ss",
    "    mov ecx, esp",
    "    mov ss, ax",
    "    lea esp, [ASCENT_SND_STACK + 16384]",
    "    push ebx",
    "    push ecx",
    "    sub esp, 112",
    "    fnsave [esp]",
    "    push 0x027F",
    "    fldcw word ptr [esp]",
    "    add esp, 4",
    "    cld",
    "    call ascent_snd_irq_body",
    "    frstor [esp]",
    "    add esp, 112",
    "    pop ecx",
    "    pop ebx",
    "    mov ss, bx",
    "    mov esp, ecx",
    "    popad",
    "    pop gs",
    "    pop fs",
    "    pop es",
    "    pop ds",
    "    iretd",
    ".globl ascent_snd_irq_end",
    "ascent_snd_irq_end:",
);

extern "C" {
    fn ascent_snd_irq();
    fn ascent_snd_irq_end();
}

#[no_mangle]
extern "C" fn ascent_snd_irq_body() {
    let t0 = crate::ticks::rdtsc();
    // SAFETY: interrupts are off for the whole handler; the main program touches STATE
    // only with interrupts off too.
    unsafe {
        let Some(st) = (*addr_of_mut!(STATE)).as_mut() else {
            // Not running yet: the SB Pro's one-byte priming transfer (see `open`).
            let (base, irq) = *addr_of!(PRIME);
            if base != 0 {
                let _ = inb(base + 0xE);
                *addr_of_mut!(PRIME_DONE) = true;
                if irq >= 8 {
                    outb(0xA0, 0x20);
                }
            }
            outb(0x20, 0x20);
            return;
        };
        // Acknowledge the DSP.
        let _ = inb(st.base + if st.kind == Kind::Sb16 { 0xF } else { 0xE });
        fill_half(st, st.next_fill ^ 1);
        st.next_fill ^= 1;
        *addr_of_mut!(ASCENT_SND_IRQS) += 1;
        if st.irq >= 8 {
            outb(0xA0, 0x20);
        }
        outb(0x20, 0x20);
    }
    let dt = crate::ticks::rdtsc().wrapping_sub(t0);
    unsafe {
        *addr_of_mut!(BODY_CYCLES) += dt;
        if dt > *addr_of!(BODY_MAX) {
            *addr_of_mut!(BODY_MAX) = dt;
        }
    }
}

/// Mixes one half into the DMA buffer in the card's format.
unsafe fn fill_half(st: &mut State, half: u32) {
    let n = st.frames;
    let mix = core::slice::from_raw_parts_mut(addr_of_mut!(MIX) as *mut i16, n * 2);
    (st.fill)(mix);
    let dst = (st.buf + half * st.half_bytes) as *mut u8;
    match st.kind {
        Kind::Sb16 => core::ptr::copy_nonoverlapping(mix.as_ptr() as *const u8, dst, n * 4),
        Kind::SbPro => {
            let swap = *addr_of!(SWAP_LR) as usize;
            for (i, s) in mix.iter().enumerate() {
                *dst.add(i ^ swap) = ((*s as u16) >> 8) as u8 ^ 0x80;
            }
        }
        Kind::Sb2 => {
            for i in 0..n {
                let m = (i32::from(mix[2 * i]) + i32::from(mix[2 * i + 1])) >> 1;
                *dst.add(i) = ((m as u16) >> 8) as u8 ^ 0x80;
            }
        }
    }
}

// ------------------------------------------------------------------ open / close

pub struct Info {
    pub kind: Kind,
    pub version: (u8, u8),
    pub rate: u32,
    pub frames: usize,
    pub dma: u8,
}

/// AX=0100h: conventional memory, `paras` paragraphs -> (real-mode segment, selector).
fn dos_alloc(paras: u16) -> Option<(u16, u16)> {
    let mut r = Regs { eax: 0x0100, ebx: u32::from(paras), ..Default::default() };
    dos::int31(&mut r);
    (!r.carry()).then_some((r.eax as u16, r.edx as u16))
}

fn dos_free(sel: u16) {
    let mut r = Regs { eax: 0x0101, edx: u32::from(sel), ..Default::default() };
    dos::int31(&mut r);
}

/// Opens the card and starts the loop, calling `fill` from the interrupt for every half.
/// `rate` 11025 or 22050. `pic_master` / `pic_slave` from DPMI 0400h.
pub fn open(b: Blaster, rate: u32, fill: Fill, pic_master: u8, pic_slave: u8) -> Result<Info, alloc::string::String> {
    use alloc::format;
    if !dsp_reset(b.base) {
        return Err(format!("no DSP answers the reset at {:#x}", b.base));
    }
    let version = dsp_version(b.base).ok_or_else(|| format!("DSP at {:#x} gives no version", b.base))?;
    let kind = match version.0 {
        4.. => Kind::Sb16,
        3 => Kind::SbPro,
        2 => Kind::Sb2,
        _ => return Err(format!("DSP {}.{:02} (a Sound Blaster 1.x) has no auto-init DMA", version.0, version.1)),
    };
    let rate = if rate >= 22050 { 22050 } else { 11025 };
    let frames = if rate == 22050 { HALF_22K } else { HALF_22K / 2 };
    let (dma, bytes_per_frame) = match kind {
        Kind::Sb16 => (b.dma16.unwrap_or(b.dma8), if b.dma16.is_some() { 4 } else { 4 }),
        Kind::SbPro => (b.dma8, 2),
        Kind::Sb2 => (b.dma8, 1),
    };
    if kind == Kind::Sb16 && dma < 4 {
        return Err(String::from("SB16 without a 16-bit DMA channel (BLASTER H): not supported"));
    }
    let half_bytes = (frames * bytes_per_frame) as u32;
    let total = half_bytes * 2;
    // Twice the size, so an aligned window that crosses no DMA page fits.
    let paras = ((total * 2 + 15) / 16) as u16;
    let (seg, sel) = dos_alloc(paras).ok_or_else(|| format!("no {} bytes of conventional memory for the DMA buffer", total * 2))?;
    let lin = u32::from(seg) << 4;
    let page = if dma >= 4 { 0x2_0000 } else { 0x1_0000 };
    let buf = if lin / page == (lin + total - 1) / page { lin } else { (lin + total - 1) / page * page };
    unsafe { core::ptr::write_bytes(buf as *mut u8, if kind == Kind::Sb16 { 0 } else { 0x80 }, total as usize) };

    let vector = if b.irq < 8 { pic_master + b.irq } else { pic_slave + b.irq - 8 };
    let (old_sel, old_off) = dpmi::get_pm_vector(vector);
    let mask_port = if b.irq < 8 { 0x21 } else { 0xA1 };
    let bit = 1u8 << (b.irq & 7);
    let pic_was_masked = unsafe { inb(mask_port) } & bit != 0;
    let h = ascent_snd_irq as *const () as u32;
    let hend = ascent_snd_irq_end as *const () as u32;
    let _ = dpmi::lock_linear(h, hend - h);
    let _ = dpmi::lock_linear(addr_of!(ASCENT_SND_STACK) as u32, 16384);
    let cs: u16;
    unsafe { core::arch::asm!("mov {0:x}, cs", out(reg) cs) };
    if let Err(e) = dpmi::set_pm_vector(vector, cs, h) {
        unsafe { *addr_of_mut!(STATE) = None };
        dos_free(sel);
        return Err(format!("set vector {:#x}: {:#06x}", vector, e.0));
    }
    unsafe {
        outb(mask_port, inb(mask_port) & !bit);
        if b.irq >= 8 {
            outb(0x21, inb(0x21) & !0x04); // the cascade
        }
    }
    if kind == Kind::SbPro {
        // Creative's advice for SB Pro stereo: one silent byte by single-cycle DMA first,
        // so the DSP's left/right toggle starts on the left. (86Box swaps the channels
        // without it.)
        unsafe {
            *addr_of_mut!(PRIME) = (b.base, b.irq);
            *addr_of_mut!(PRIME_DONE) = false;
            *(buf as *mut u8) = 0x80;
            outb(b.base + 4, 0x0E);
            let v = inb(b.base + 5);
            outb(b.base + 4, 0x0E);
            outb(b.base + 5, v | 0x02);
        }
        dma_start(dma, buf, 1, false);
        let _ = dsp_write(b.base, 0xD1) && dsp_write(b.base, 0x40) && dsp_write(b.base, 0xA6) && dsp_write(b.base, 0x14) && dsp_write(b.base, 0) && dsp_write(b.base, 0);
        let t = crate::ticks::now_us();
        while !unsafe { core::ptr::read_volatile(addr_of!(PRIME_DONE)) } && crate::ticks::now_us() - t < 50_000 {}
        unsafe { *addr_of_mut!(PRIME) = (0, 0) };
        dma_mask(dma);
    }
    unsafe {
        *addr_of_mut!(STATE) = Some(State { base: b.base, irq: b.irq, dma, kind, buf, half_bytes, frames, next_fill: 0, fill, vector, old_sel, old_off, pic_was_masked, dos_sel: sel });
        // Both halves mixed before the card starts (the first interrupt fills half 0 again
        // after half 0 has played; next_fill is the half the card plays after it).
        let st = (*addr_of_mut!(STATE)).as_mut().unwrap_or_else(|| unreachable!());
        fill_half(st, 0);
        fill_half(st, 1);
        st.next_fill = 1;
    }
    dma_start(dma, buf, total, true);
    let ok = match kind {
        Kind::Sb16 => {
            let samples = (frames * 2 - 1) as u32; // per block, in 16-bit samples
            dsp_write(b.base, 0x41) && dsp_write(b.base, (rate >> 8) as u8) && dsp_write(b.base, rate as u8)
                && dsp_write(b.base, 0xB6) && dsp_write(b.base, 0x30) // 16-bit, auto-init, FIFO; stereo signed
                && dsp_write(b.base, samples as u8) && dsp_write(b.base, (samples >> 8) as u8)
        }
        Kind::SbPro => {
            // Stereo via the mixer (register 0Eh bit 1), the time constant for twice the
            // rate, high-speed auto-init (90h) with the block size from 48h.
            unsafe {
                outb(b.base + 4, 0x0E);
                let v = inb(b.base + 5);
                outb(b.base + 4, 0x0E);
                outb(b.base + 5, v | 0x02);
            }
            let tc = 256 - (1_000_000 + rate) / (2 * rate);
            let n = half_bytes - 1;
            dsp_write(b.base, 0xD1) && dsp_write(b.base, 0x40) && dsp_write(b.base, tc as u8)
                && dsp_write(b.base, 0x48) && dsp_write(b.base, n as u8) && dsp_write(b.base, (n >> 8) as u8) && dsp_write(b.base, 0x90)
        }
        Kind::Sb2 => {
            let tc = 256 - (1_000_000 + rate / 2) / rate;
            let n = half_bytes - 1;
            dsp_write(b.base, 0xD1) && dsp_write(b.base, 0x40) && dsp_write(b.base, tc as u8)
                && dsp_write(b.base, 0x48) && dsp_write(b.base, n as u8) && dsp_write(b.base, (n >> 8) as u8) && dsp_write(b.base, 0x1C)
        }
    };
    if !ok {
        stop();
        return Err(String::from("the DSP stopped taking commands while starting the transfer"));
    }
    Ok(Info { kind, version, rate, frames, dma })
}

use alloc::string::String;

/// Interrupts so far, cycles in the handler (total, worst one).
pub fn stats() -> (u32, u64, u64) {
    unsafe { (*addr_of!(ASCENT_SND_IRQS), *addr_of!(BODY_CYCLES), *addr_of!(BODY_MAX)) }
}

/// Stops the card and puts everything back. Safe to call twice.
pub fn stop() {
    let flags: u32;
    unsafe { core::arch::asm!("pushfd", "pop {0}", "cli", out(reg) flags) };
    let st = unsafe { (*addr_of_mut!(STATE)).take() };
    if let Some(st) = st {
        // Leave auto-init, stop, speaker off, reset.
        let _ = dsp_write(st.base, if st.kind == Kind::Sb16 { 0xD9 } else { 0xDA });
        let _ = dsp_write(st.base, if st.kind == Kind::Sb16 { 0xD5 } else { 0xD0 });
        let _ = dsp_write(st.base, 0xD3);
        dma_mask(st.dma);
        let _ = dsp_reset(st.base);
        if st.pic_was_masked {
            let (port, bit) = if st.irq < 8 { (0x21, 1u8 << st.irq) } else { (0xA1, 1u8 << (st.irq - 8)) };
            unsafe { outb(port, inb(port) | bit) };
        }
        let _ = dpmi::set_pm_vector(st.vector, st.old_sel, st.old_off);
        dos_free(st.dos_sel);
    }
    if flags & 0x200 != 0 {
        unsafe { core::arch::asm!("sti") };
    }
}
