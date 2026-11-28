//! The NV1's own audio engine (PAUDIO, function 1 of the chip), driven bare-metal as
//! NVIDIA's DOS RM.EXE drives it: no FIFO objects, no RAMHT; one voice instance written
//! into RAMIN, linked from `ROOT_OUTPUT`, playing S16 PCM straight out of VRAM through
//! the board's codec. Everything here is from `docs/nv1/audio-engine.md` (the DOS
//! resource manager and RM.EXE disassembled, the Win95 driver traced); nothing in it has
//! run on silicon before Carc's card, and the emulator has no PAUDIO at all.
//!
//! Two uses: `/NV1BEEP`, the first-contact test (a tone alternating between two slots,
//! every register logged), and `Engine`, the game's output: the software mixer fills a
//! two-slot ring in VRAM through PDFB whenever `poll` finds a slot played out.

use crate::nv1::{self, Nv1};
use crate::ticks;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PMC_INTR_0: u32 = 0x00_0100;
const PMC_INTR_EN_0: u32 = 0x00_0140;
const PMC_ENABLE: u32 = 0x00_0200;
const GREEN_0: u32 = 0x30_00C0;
const INTR_0: u32 = 0x30_0100;
const INTR_1: u32 = 0x30_0104;
const INTR_EN_0: u32 = 0x30_0140;
const INTR_EN_1: u32 = 0x30_0144;
const BLOCK_NEW: u32 = 0x30_0200;
const BLOCK_ENGINE: u32 = 0x30_0204;
const BLOCK_PUMP: u32 = 0x30_0208;
const NEAR_MARK: u32 = 0x30_0400;
const SAMPLE_COUNT: u32 = 0x30_0410;
const CODEC_INDEX: u32 = 0x30_0500;
const CODEC_DATA: u32 = 0x30_0510;
const CODEC_STATUS: u32 = 0x30_0520;
const CACHE_OUTPUT: u32 = 0x30_0620;
const ROOT_INPUT: u32 = 0x30_0800;
const ROOT_OUTPUT: u32 = 0x30_0804;
const ROOT_NOTE: u32 = 0x30_0808;
const USAGE: u32 = 0x30_080C;
const TERMINATION: u32 = 0x30_0980;
const CONTEXT: u32 = 0x30_0A08;
const PDMA_AU_INTR_0: u32 = 0x10_0108;
const PDMA_AU_INTR_EN_0: u32 = 0x10_0148;
const PDMA_AU_CHANNEL: u32 = 0x10_0610;
const PRAMIN: u32 = 0x70_0000;
const DAC_INDEX: u32 = 0x60_9010;
const DAC_INDEX_HI: u32 = 0x60_9014;
const DAC_DATA: u32 = 0x60_9018;

/// The voice instance: RAMIN unit 0x300 (byte 0x3000), the first free unit after the
/// RM's fixed structures with PRAM_CONFIG 0, clear of our RAMHT (the first 4 KB).
const UNIT: u32 = 0x300;
const INST: u32 = PRAMIN + UNIT * 16;
/// The sample ring in VRAM: the top 16 KB of the gap between the two 640x480x16 frame
/// buffers (0..0x96000 and 0x100000..0x196000); the cockpit art's off-screen copy takes
/// the rows below it (`nvrender::GAP_ROW_END`). Test 31's 0xA0000 worked on the card.
pub const RING_VRAM: u32 = 0x0F_C000;

/// Command-line knobs for the open questions (`docs/nv1/audio-engine.md` section 10):
/// `/AUBLOCK:hex` (BLOCK_NEW/ENGINE/PUMP; NVRM 0x107F for a 22050 Hz engine on a 44.1 kHz
/// codec, RM.EXE 0x7F), `/AUCODEC:hex` (codec register 8: 0x5B = 44.1 kHz stereo 16-bit
/// as NVRM, 0x57 = 22.05 kHz as RM.EXE), `/AUNOVRAM` (clear the control word's bit 31,
/// the VRAM-direct bit transferred from the note instance), `/AUPLL:0|1` (force the
/// RAMDAC's codec-clock PLL set instead of the probe's).
#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub block: u32,
    pub codec_rate: u8,
    pub vram_bit: bool,
    pub pll: Option<u32>,
}

impl Opts {
    pub fn from_cmdline() -> Opts {
        let mut o = Opts { block: 0x107F, codec_rate: 0x5B, vram_bit: true, pll: None };
        for t in crate::dos::cmdline().split_whitespace() {
            let t = t.to_ascii_uppercase();
            if let Some(v) = t.strip_prefix("/AUBLOCK:") {
                if let Ok(v) = u32::from_str_radix(v, 16) {
                    o.block = v;
                }
            } else if let Some(v) = t.strip_prefix("/AUCODEC:") {
                if let Ok(v) = u8::from_str_radix(v, 16) {
                    o.codec_rate = v;
                }
            } else if t == "/AUNOVRAM" {
                o.vram_bit = false;
            } else if let Some(v) = t.strip_prefix("/AUPLL:") {
                o.pll = v.parse().ok();
            }
        }
        o
    }
}

/// One `AUDIO_FROM_MEMORY` voice playing a two-slot ring from VRAM.
pub struct Engine {
    nv: Nv1,
    pub opts: Opts,
    /// Bytes per frame (2 mono, 4 stereo) as a shift.
    shift: u32,
    pub stereo: bool,
    /// Frames per slot.
    pub slot_frames: u32,
    /// Our copies of the control word (dw7) and the acknowledge word (dw3).
    ctl: u32,
    ack: u32,
    pub running: bool,
    pub codec_type: u32,
    pub completions: [u32; 2],
    pub log: Vec<String>,
}

fn ms(n: u64) {
    ticks::delay_us(n * 1000);
}

impl Engine {
    /// Brings the engine and the codec up (sections 3.1-3.3 of the doc), no voice yet.
    /// `stereo`: the ring's frame format. Logs to `self.log` (the caller prints: the
    /// game's audio report, or the test's console).
    pub fn open(base: u32, opts: Opts, stereo: bool) -> Engine {
        let nv = Nv1::new(base);
        let mut e = Engine { nv, opts, shift: if stereo { 2 } else { 1 }, stereo, slot_frames: 0, ctl: 0, ack: 0, running: false, codec_type: 0, completions: [0; 2], log: Vec::new() };
        e.bring_up();
        e
    }

    fn rd(&self, a: u32) -> u32 {
        self.nv.rd(a)
    }

    fn wr(&self, a: u32, v: u32) {
        self.nv.wr(a, v)
    }

    /// Waits for the codec's INIT bit (index register bit 7) to clear; microseconds spent.
    fn codec_ready(&self) -> u64 {
        let t0 = ticks::now_us();
        while self.rd(CODEC_INDEX) & 0x80 != 0 && ticks::now_us().wrapping_sub(t0) < 200_000 {
            core::hint::spin_loop();
        }
        ticks::now_us().wrapping_sub(t0)
    }

    /// Indexed codec write, the RM's way: wait for INIT, index, 1 ms, data, 1 ms.
    fn codec_wr(&self, idx: u8, v: u8) {
        self.codec_ready();
        self.wr(CODEC_INDEX, u32::from(idx));
        ms(1);
        self.wr(CODEC_DATA, u32::from(v));
        ms(1);
    }

    fn codec_rd(&self, idx: u8) -> u8 {
        self.codec_ready();
        self.wr(CODEC_INDEX, u32::from(idx));
        ms(1);
        (self.rd(CODEC_DATA) & 0xFF) as u8
    }

    fn dac_wr(&self, idx: u32, v: u32) {
        self.wr(DAC_INDEX, idx);
        self.wr(DAC_INDEX_HI, 0);
        self.wr(DAC_DATA, v);
        ms(1);
    }

    fn bring_up(&mut self) {
        let o = self.opts;
        self.wr(PMC_ENABLE, self.rd(PMC_ENABLE) | 1);
        // Nothing here is interrupt-driven, and no handler is hooked on the card's PCI
        // line: the chip must never assert it. Test 31 on Carc's card beeped and then hung
        // about where the first slot completed: NOTIFY with the summary enable as the
        // BIOS (or a previous program) left it is the prime suspect. Logged as found.
        let (pmc_en, pmc_intr) = (self.rd(PMC_INTR_EN_0), self.rd(PMC_INTR_0));
        self.wr(PMC_INTR_EN_0, 0);
        self.wr(INTR_EN_0, 0);
        self.wr(INTR_EN_1, 0);
        // SAFETY: reading the PICs' mask registers has no side effect.
        let pic = unsafe { (crate::dos::inb(0x21), crate::dos::inb(0xA1)) };
        self.log.push(format!("nv1 audio: PMC_ENABLE {:#010x}; as found: PMC_INTR_EN_0 {:#x} (now 0) PMC_INTR_0 {:#x} PIC masks {:#04x}/{:#04x}; GREEN_0 {:#x} INTR_0 {:#x} INTR_1 {:#x} INTR_EN {:#x}/{:#x} ROOT in/out/note {:#x}/{:#x}/{:#x} BLOCK {:#x}",
            self.rd(PMC_ENABLE), pmc_en, pmc_intr, pic.0, pic.1, self.rd(GREEN_0), self.rd(INTR_0), self.rd(INTR_1), self.rd(INTR_EN_0), self.rd(INTR_EN_1), self.rd(ROOT_INPUT), self.rd(ROOT_OUTPUT), self.rd(ROOT_NOTE), self.rd(BLOCK_NEW)));
        // 3.3: the codec-type probe, with the codec clock alone on. The index register of
        // a 32-register codec (CS4231 class) holds five bits; such a codec answers 0x1F in
        // register 0x16 if it is the "type 1" part, which wants another PLL set.
        self.wr(GREEN_0, 1);
        ms(2);
        let mode = self.codec_rd(0x0C);
        self.codec_wr(0x0C, mode | 0x40);
        self.codec_ready();
        self.wr(CODEC_INDEX, 0x1A);
        ms(1);
        let idx = self.rd(CODEC_INDEX) & 0xFF;
        let (five_bits, r16) = (idx & 0x10 != 0, if idx & 0x10 != 0 { self.codec_rd(0x16) } else { 0 });
        let probed = u32::from(five_bits && r16 == 0x1F);
        self.codec_wr(0x0C, mode & !0x40);
        self.codec_type = o.pll.unwrap_or(probed);
        self.log.push(format!("nv1 audio: codec probe: mode reg {:#04x}, index reg after 0x1A = {:#04x} ({}), reg 0x16 = {:#04x}: type {}{}",
            mode, idx, if five_bits { "5-bit index: 32 registers" } else { "4-bit index: 16 registers" }, r16, probed, if o.pll.is_some() { format!(" (forced to {})", self.codec_type) } else { String::new() }));
        // The codec's master clock: the RAMDAC's second PLL. Type 0 is what the traced
        // mode set already wrote; type 1 differs in the first two registers.
        let pll: [u32; 4] = if self.codec_type == 1 { [0x08, 0x41, 0x01, 0x04] } else { [0x0A, 0x38, 0x01, 0x04] };
        for (i, &v) in pll.iter().enumerate() {
            self.dac_wr(0x14 + i as u32, v);
        }
        // 3.1: the engine state as stateAu_ loads it.
        self.wr(TERMINATION, 0);
        self.wr(BLOCK_NEW, o.block);
        self.wr(BLOCK_ENGINE, o.block);
        self.wr(BLOCK_PUMP, o.block);
        self.wr(NEAR_MARK, 0x20);
        self.wr(ROOT_INPUT, 0);
        self.wr(ROOT_OUTPUT, 0);
        self.wr(ROOT_NOTE, 0);
        self.wr(PDMA_AU_CHANNEL, 1);
        self.wr(PDMA_AU_INTR_0, 0xFFFF_FFFF);
        self.wr(PDMA_AU_INTR_EN_0, 0);
        self.wr(INTR_0, 0xFFFF_FFFF);
        self.wr(INTR_1, 0xFFFF_FFFF);
        // The RM enables NOTIFY (EN_0 = 1) and NEAR/TOO_BUSY (EN_1 = 0x1100) for its ISR;
        // we read INTR_0/1 directly and keep every enable at 0.
        self.wr(INTR_EN_0, 0);
        self.wr(INTR_EN_1, 0);
        self.log.push(format!("nv1 audio: engine state loaded: BLOCK {:#x}, NEAR_MARK {:#x}; INTR_0 {:#x} INTR_1 {:#x} after the ack, enables {:#x}/{:#x}, PMC_INTR_EN_0 {:#x}",
            self.rd(BLOCK_NEW), self.rd(NEAR_MARK), self.rd(INTR_0), self.rd(INTR_1), self.rd(INTR_EN_0), self.rd(INTR_EN_1), self.rd(PMC_INTR_EN_0)));
        // 3.2: the codec as stateCodec_ loads it: everything muted, the clock and format,
        // PIO playback, autocalibration, then the DAC unmuted.
        self.wr(GREEN_0, 0);
        ms(2);
        self.wr(GREEN_0, 0x111);
        ms(2);
        let w0 = self.codec_ready();
        for (i, v) in [(6u8, 0x80u8), (7, 0x80), (2, 0x80), (3, 0x80), (4, 0x80), (5, 0x80), (0x0D, 0)] {
            self.codec_wr(i, v);
        }
        self.codec_wr(0x48, o.codec_rate);
        self.codec_wr(0x49, 0xCB);
        let t0 = ticks::now_us();
        let mut aci = self.codec_rd(0x0B);
        while aci & 0x20 != 0 && ticks::now_us().wrapping_sub(t0) < 500_000 {
            ms(1);
            aci = (self.rd(CODEC_DATA) & 0xFF) as u8;
        }
        let wa = ticks::now_us().wrapping_sub(t0);
        self.codec_wr(6, 0);
        self.codec_wr(7, 0);
        self.codec_ready();
        self.wr(CODEC_INDEX, 0x0C);
        ms(1);
        self.log.push(format!("nv1 audio: codec loaded: reg 8 = {:#04x} reg 9 = {:#04x}; INIT clear after {} us, autocalibration {} after {} us (reg 0xB {:#04x}); index reg {:#04x} status {:#04x}; GREEN_0 {:#x}",
            self.codec_rd(0x08), self.codec_rd(0x09), w0, if aci & 0x20 != 0 { "STILL BUSY" } else { "done" }, wa, aci, self.rd(CODEC_INDEX) & 0xFF, self.rd(CODEC_STATUS) & 0xFF, self.rd(GREEN_0)));
        self.codec_ready();
        self.wr(CODEC_INDEX, 0x0C);
    }

    fn inst_wr(&self, dw: u32, v: u32) {
        self.wr(INST + dw * 4, v);
    }

    pub fn inst_rd(&self, dw: u32) -> u32 {
        self.rd(INST + dw * 4)
    }

    /// Writes a signature at the instance and finds it through PDFB: RAMIN's place in
    /// VRAM (so the ring is known to be clear of it). None if not found.
    pub fn locate_ramin(&self) -> Option<u32> {
        const SIG: u32 = 0x4155_4449;
        self.inst_wr(0, SIG);
        self.inst_wr(1, !SIG);
        let hit = |off: u32| self.rd(nv1::PDFB + off) == SIG && self.rd(nv1::PDFB + off + 4) == !SIG;
        let mut found = (0..2048u32).map(|k| k * 4096).find(|&off| hit(off));
        if found.is_none() {
            found = (0..(2 * 1024 * 1024 / 16) as u32).map(|k| k * 16).find(|&off| hit(off));
        }
        self.inst_wr(0, 0);
        self.inst_wr(1, 0);
        found.map(|off| off.wrapping_sub(UNIT * 16))
    }

    /// The ring's slot `n` as a VRAM byte offset.
    pub fn slot_vram(&self, n: u32) -> u32 {
        RING_VRAM + n * (self.slot_frames << self.shift)
    }

    /// Writes `data` (packed frames) into slot `n` through PDFB.
    pub fn write_slot(&self, n: u32, data: &[u32]) {
        let base = nv1::PDFB + self.slot_vram(n);
        for (i, &d) in data.iter().enumerate() {
            self.wr(base + i as u32 * 4, d);
        }
    }

    /// Starts the voice over the ring: `slot_frames` per slot, both slots armed, source
    /// rate `hz` on the 22050 Hz engine (section 4.2 of the doc for every dword).
    pub fn start(&mut self, slot_frames: u32, hz: u32) {
        self.slot_frames = slot_frames;
        let f0 = RING_VRAM >> self.shift;
        let f1 = f0 + slot_frames;
        let f2 = f1 + slot_frames;
        self.ctl = (if self.opts.vram_bit { 1 << 31 } else { 0 }) | (if self.stereo { 1 << 30 } else { 0 }) | 0x0F00_0000;
        self.ack = 0;
        let ratio = ((u64::from(hz) << 16) / 22050) as u32;
        let words = [0, 0, 0x1000_1000, self.ack, 0x1000_1000, ratio, 0x1000_1000, self.ctl, 0, 0, f0, f1, 0, f1, f2, 0];
        for (i, &w) in words.iter().enumerate() {
            self.inst_wr(i as u32, w);
        }
        let back: Vec<String> = (0..16).map(|i| format!("{:08x}", self.inst_rd(i))).collect();
        self.log.push(format!("nv1 audio: instance at unit {:#x}: {}", UNIT, back.join(" ")));
        self.wr(INTR_0, 0xFFFF_FFFF);
        self.wr(ROOT_OUTPUT, UNIT);
        self.running = true;
        self.completions = [0; 2];
    }

    /// The slots the engine has played out since the last call, acknowledged; the caller
    /// refills each one and calls `rearm`. Polled: no interrupt is hooked.
    pub fn poll(&mut self) -> [bool; 2] {
        if !self.running {
            return [false; 2];
        }
        let dw0 = self.inst_rd(0);
        let mut done = [false; 2];
        for n in 0..2 {
            let caught_up = (dw0 ^ self.ctl) & (1 << (24 + n)) == 0;
            let event = (dw0 ^ self.ack) & (0x11 << (20 + n)) != 0;
            if caught_up && event {
                done[n] = true;
                self.completions[n] += 1;
            }
        }
        if done[0] || done[1] {
            // Acknowledge every event bit the engine raised (bits 16-23 of dw0 into dw3).
            self.ack = (self.ack & 0xFFFF) | (dw0 & 0x00FF_0000);
            self.inst_wr(3, self.ack);
            self.wr(INTR_0, 1);
        }
        done
    }

    /// Hands slot `n` back to the engine after a refill.
    pub fn rearm(&mut self, n: usize) {
        self.ctl ^= 1 << (24 + n);
        self.inst_wr(7, self.ctl);
    }

    /// Unlinks the voice and waits for IDLE; mutes the DAC.
    pub fn stop(&mut self) -> String {
        self.running = false;
        self.wr(ROOT_OUTPUT, 0);
        self.wr(INTR_1, 0x10);
        let t0 = ticks::now_us();
        while self.rd(INTR_1) & 0x10 == 0 && ticks::now_us().wrapping_sub(t0) < 100_000 {
            core::hint::spin_loop();
        }
        let idle = self.rd(INTR_1) & 0x10 != 0;
        self.wr(INTR_1, 0xFFFF_FFFF);
        self.wr(INTR_0, 0xFFFF_FFFF);
        self.codec_wr(6, 0x80);
        self.codec_wr(7, 0x80);
        format!("nv1 audio: stopped: IDLE {} after {} us; completions {}/{}", if idle { "came" } else { "did not come" }, ticks::now_us().wrapping_sub(t0), self.completions[0], self.completions[1])
    }

    /// The registers worth a line while playing.
    pub fn status(&self) -> String {
        format!("dw0 {:08x} dw1 {:08x} dw3 {:08x} dw7 {:08x} | INTR_0 {:#x} INTR_1 {:#x} PMC_INTR {:#x} SAMPLE_COUNT {:#x} USAGE {:#x} CONTEXT {:#x} CACHE_OUT {:08x}",
            self.inst_rd(0), self.inst_rd(1), self.inst_rd(3), self.inst_rd(7), self.rd(INTR_0), self.rd(INTR_1), self.rd(PMC_INTR_0), self.rd(SAMPLE_COUNT), self.rd(USAGE), self.rd(CONTEXT), self.rd(CACHE_OUTPUT))
    }

    pub fn take_log(&mut self) -> Vec<String> {
        core::mem::take(&mut self.log)
    }
}

/// `frames` of a sine at `hz` (22050 Hz, S16 mono), packed two per dword, by the
/// recurrence s[n+1] = 2 cos w s[n] - s[n-1] (no sin in this build; cos by series).
fn tone(hz: f32, frames: usize, amp: f32) -> Vec<u32> {
    let w = 2.0 * core::f32::consts::PI * hz / 22050.0;
    let w2 = w * w;
    let cosw = 1.0 - w2 / 2.0 + w2 * w2 / 24.0 - w2 * w2 * w2 / 720.0;
    let sinw = ascent_render::math::sqrt(1.0 - cosw * cosw);
    let (mut s0, mut s1) = (0.0f32, sinw);
    let k = 2.0 * cosw;
    let mut out = Vec::with_capacity(frames / 2);
    let mut pair = 0u32;
    for i in 0..frames {
        let v = (s0 * amp) as i32 as u32 & 0xFFFF;
        if i & 1 == 0 {
            pair = v;
        } else {
            out.push(v << 16 | pair);
        }
        let s2 = k * s1 - s0;
        s0 = s1;
        s1 = s2;
    }
    out
}

/// `/NV1BEEP`: section 9 of the doc. Mode set first (the RAMDAC's PLL for the codec is
/// part of it; the screen goes black for the test), then 440 Hz in slot 0 and 880 Hz in
/// slot 1, alternating as the ring turns, for `secs` seconds. True if the engine walked
/// the instance (dw1 moved).
pub fn beep(last_bus: u8, secs: u32) -> bool {
    println!();
    println!("=================================================================");
    println!("  ASCENT x NV1: the chip's own audio engine, one voice from VRAM");
    println!("=================================================================");
    let mut fails = 0;
    let Some((nv, _)) = nv1::open(last_bus, |ok, what| {
        println!("  [{}] {}", if ok { "ok" } else { "FAIL" }, what);
        if !ok {
            fails += 1;
        }
    }) else {
        return false;
    };
    if fails > 0 {
        println!("  not an NV1 with 2 MB: not trying");
        return false;
    }
    if nv1::inside_windows() {
        println!("  inside Windows: restart in MS-DOS mode");
        return false;
    }
    let opts = Opts::from_cmdline();
    println!("  options: {:?} (/AUBLOCK:hex /AUCODEC:hex /AUNOVRAM /AUPLL:0|1)", opts);
    nv.wr(PMC_ENABLE, 0xFFFF_FFFF);
    println!(">> mode set (the codec's PLL is in it); the screen is black for the test; log continues in NV1LOG.TXT");
    nv.enter_mode(480);
    let mut e = Engine::open(nv.base, opts, false);
    for l in e.take_log() {
        println!("  {}", l);
    }
    match e.locate_ramin() {
        Some(off) => println!("  RAMIN found in VRAM at {:#x} (the ring at {:#x} is {})", off, RING_VRAM, if RING_VRAM + 0x10000 <= off || off + 0x10000 <= RING_VRAM { "clear of it" } else { "INSIDE IT" }),
        None => println!("  RAMIN not found in VRAM through PDFB (no 4 KB- or 16-byte-aligned hit)"),
    }
    const FRAMES: u32 = 2048;
    e.slot_frames = FRAMES;
    let (a, b) = (tone(440.0, FRAMES as usize, 12000.0), tone(880.0, FRAMES as usize, 12000.0));
    e.write_slot(0, &a);
    e.write_slot(1, &b);
    let sum = |n: u32| (0..FRAMES / 2).fold(0u32, |s, i| s.wrapping_add(nv.rd(nv1::PDFB + e.slot_vram(n) + i * 4)));
    let want = |v: &Vec<u32>| v.iter().fold(0u32, |s, &d| s.wrapping_add(d));
    println!("  ring: slot 0 at VRAM {:#x} (440 Hz, checksum {:#x} wanted {:#x}), slot 1 at {:#x} (880 Hz, {:#x} wanted {:#x}); {} frames a slot = {} ms",
        e.slot_vram(0), sum(0), want(&a), e.slot_vram(1), sum(1), want(&b), FRAMES, FRAMES * 1000 / 22050);
    e.start(FRAMES, 22050);
    for l in e.take_log() {
        println!("  {}", l);
    }
    println!("  ROOT_OUTPUT = {:#x}: reads back {:#x}", UNIT, nv.rd(ROOT_OUTPUT));
    let t0 = ticks::now_us();
    let (mut next_log, mut n) = (0u64, 0u32);
    let pos0 = e.inst_rd(1);
    let mut moved = false;
    let mut which = [0u32, 1]; // the tone in each slot
    while ticks::now_us().wrapping_sub(t0) < u64::from(secs) * 1_000_000 {
        let t = ticks::now_us().wrapping_sub(t0);
        if t >= next_log {
            // Every 10 ms for the first second, then every 250 ms.
            next_log = t + if t < 1_000_000 { 10_000 } else { 250_000 };
            n += 1;
            println!("  [{:>6} ms] {}", t / 1000, e.status());
        }
        if e.inst_rd(1) != pos0 {
            moved = true;
        }
        let done = e.poll();
        for s in 0..2 {
            if done[s] {
                // Swap the tone so the ear hears the ring turn.
                which[s] ^= 1;
                e.write_slot(s as u32, if which[s] == 0 { &a } else { &b });
                e.rearm(s);
                println!("  [{:>6} ms] slot {} played out ({} / {} so far), refilled with {} Hz", t / 1000, s, e.completions[0], e.completions[1], if which[s] == 0 { 440 } else { 880 });
            }
        }
    }
    let per_s = (e.completions[0] + e.completions[1]) as f32 / secs as f32;
    println!("  {} status lines; completions {} + {} in {} s = {:.1}/s (expected {:.1} at 22050 Hz; twice that = the engine runs at 44100: BLOCK pairing)",
        n, e.completions[0], e.completions[1], secs, per_s, 22050.0 / FRAMES as f32);
    println!("  {}", e.stop());
    println!("  position dw1 {}: {:#x} at start, {:#x} at the end", if moved { "MOVED" } else { "did not move" }, pos0, e.inst_rd(1));
    nv.leave_mode();
    if !moved {
        println!("  the engine did not walk the list: check GREEN_0 (0x111), ROOT_OUTPUT, PMC_ENABLE bit 0, unit vs byte offset");
    } else if e.completions[0] + e.completions[1] == 0 {
        println!("  the position moved but no slot completed: the arm bits (dw7 24/25) or the event bits (dw0 20-23)");
    } else {
        println!("  the ring turned: if it was silent, the codec (INIT/ACI, reg 6/7 = 0, reg 8/9, GREEN_0 bits 4/8, PLL type) or the VRAM-direct bit (/AUNOVRAM, then a DMA context)");
    }
    moved
}
