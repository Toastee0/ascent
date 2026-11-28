//! Descent's music on an OPL3 (or OPL2) FM chip: the MIDI stream of an HMP song turned
//! into FM voices with the instrument banks Descent shipped for HMI's FM driver.
//!
//! **Banks.** `descent.sng` names a melodic and a drum bank per song (`melodic.bnk`,
//! `drum.bnk`, `hammelo.bnk`, `intmelo.bnk`, `rickmelo.bnk` and their drum twins). Each is
//! an AdLib BNK file: "ADLIB-" header, 128 names (`am000.in`.., `Kick.ins`..) whose index
//! field is the data record, and 128 records of 30 bytes: percussive flag, voice number,
//! two 13-byte operators (KSL, MULT, FB, AR, SL, EG, DR, RR, TL, AM, VIB, KSR, CON:
//! modulator then carrier) and the two wave selects. HMI's driver (binary only, not in
//! the Descent source: `digi_load_fm_banks` just hands both files to `sosMIDISetInsData`)
//! takes melodic program `p` from record `p` and drum note `n` (MIDI channel 10) from drum
//! record `n`; every record of these banks has index = position, so that is unambiguous.
//! The drum records are plain two-operator melodic voices (percussive flag 0), played at
//! the note's own pitch. That last part is our reading, not HMI's documented behaviour.
//!
//! **Voices.** 18 two-operator voices on an OPL3 (both register banks, 4-op off), 9 on an
//! OPL2. A note takes a free voice, else the one released longest ago, else the oldest.
//! Channel state: program, volume (CC 7) x expression (CC 11), pan (CC 10: left, right or
//! both on an OPL3), pitch bend (+-2 semitones in 1/32 steps). Level: the carrier's TL
//! plus 20 log10 attenuation for velocity and channel volume (0.75 dB steps), the
//! modulator too for additive voices.
//!
//! Everything after `open` is integer-only and allocation-free: it runs in the sound
//! interrupt (the music clock advances with each mixed block).

use crate::dos::{inb, outb};

#[derive(Clone, Copy, Default)]
pub struct Instrument {
    /// 20h, 40h (KSL only; TL below), 60h, 80h, E0h for (modulator, carrier).
    r20: [u8; 2],
    ksl: [u8; 2],
    tl: [u8; 2],
    r60: [u8; 2],
    r80: [u8; 2],
    re0: [u8; 2],
    /// C0h: feedback << 1 | connection (1 = additive).
    c0: u8,
}

impl Instrument {
    fn from_record(r: &[u8]) -> Instrument {
        let op = |o: &[u8]| {
            let (ksl, mult, _fb, ar, sl, eg, dr, rr, tl, am, vib, ksr) = (o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7], o[8], o[9], o[10], o[11]);
            ((am & 1) << 7 | (vib & 1) << 6 | (eg & 1) << 5 | (ksr & 1) << 4 | (mult & 15), (ksl & 3) << 6, tl & 63, (ar & 15) << 4 | (dr & 15), (sl & 15) << 4 | (rr & 15))
        };
        let m = op(&r[2..15]);
        let c = op(&r[15..28]);
        Instrument {
            r20: [m.0, c.0],
            ksl: [m.1, c.1],
            tl: [m.2, c.2],
            r60: [m.3, c.3],
            r80: [m.4, c.4],
            re0: [r[28] & 3, r[29] & 3],
            c0: (r[4] & 7) << 1 | (r[14] & 1),
        }
    }
}

pub struct Bank {
    pub ins: [Instrument; 128],
}

impl Bank {
    /// An AdLib BNK file -> 128 instruments by record number.
    pub fn parse(d: &[u8]) -> Option<Bank> {
        if d.len() < 28 || &d[2..8] != b"ADLIB-" {
            return None;
        }
        let n = usize::from(u16::from_le_bytes([d[10], d[11]]));
        let data = u32::from_le_bytes([d[16], d[17], d[18], d[19]]) as usize;
        let mut ins = [Instrument::default(); 128];
        for (i, slot) in ins.iter_mut().enumerate().take(n.min(128)) {
            let r = d.get(data + 30 * i..data + 30 * i + 30)?;
            *slot = Instrument::from_record(r);
        }
        Some(Bank { ins })
    }
}

/// 20 log10 attenuation in OPL steps (0.75 dB) for a MIDI value 0..127.
const ATT: [u8; 128] = [
    63, 56, 48, 43, 40, 37, 35, 34, 32, 31, 29, 28, 27, 26, 26, 25, 24, 23, 23, 22, 21, 21, 20, 20, 19, 19, 18, 18, 18, 17, 17, 16, 16, 16, 15, 15, 15, 14, 14, 14, 13, 13, 13, 13,
    12, 12, 12, 12, 11, 11, 11, 11, 10, 10, 10, 10, 9, 9, 9, 9, 9, 8, 8, 8, 8, 8, 8, 7, 7, 7, 7, 7, 7, 6, 6, 6, 6, 6, 6, 5, 5, 5, 5, 5, 5, 5, 5, 4, 4, 4, 4, 4, 4, 4, 3, 3, 3, 3,
    3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0,
];

/// Operator offsets of channels 0..8 (modulator; the carrier is +3).
const OP: [u8; 9] = [0, 1, 2, 8, 9, 10, 16, 17, 18];

#[derive(Clone, Copy, Default)]
struct Voice {
    ch: u8,
    note: u8,
    vel: u8,
    on: bool,
    used: bool,
    /// Instrument loaded: (drum?, number); 0xFFFF = none.
    ins: u16,
    stamp: u32,
}

#[derive(Clone, Copy)]
struct Chan {
    program: u8,
    volume: u8,
    expr: u8,
    pan: u8,
    /// -8192..8191.
    bend: i16,
}

const CHAN0: Chan = Chan { program: 0, volume: 100, expr: 127, pan: 64, bend: 0 };

pub struct Opl {
    pub base: u16,
    pub opl3: bool,
    voices: [Voice; 18],
    chans: [Chan; 16],
    melodic: Bank,
    drum: Bank,
    clock: u32,
    /// f-numbers for one octave in 1/32 semitones (block = octave - 1).
    fnum: [u16; 384],
    pub writes: u32,
    pub notes: u32,
    pub stolen: u32,
}

/// The AdLib detection: timer 1 started with all timers masked, its status flag checked.
/// `Some(true)` for an OPL3 (status bits 1-2 clear), `Some(false)` for an OPL2.
pub fn detect(base: u16) -> Option<bool> {
    let w = |r: u8, v: u8| unsafe {
        outb(base, r);
        for _ in 0..6 {
            inb(base);
        }
        outb(base + 1, v);
        for _ in 0..35 {
            inb(base);
        }
    };
    w(4, 0x60);
    w(4, 0x80);
    let s1 = unsafe { inb(base) };
    w(2, 0xFF);
    w(4, 0x21);
    crate::ticks::delay_us(100);
    let s2 = unsafe { inb(base) };
    w(4, 0x60);
    w(4, 0x80);
    (s1 & 0xE0 == 0 && s2 & 0xE0 == 0xC0).then_some(s2 & 0x06 == 0)
}

impl Opl {
    pub fn open(base: u16, opl3: bool, melodic: Bank, drum: Bank) -> Opl {
        let mut fnum = [0u16; 384];
        let mut f = 344.876_806_694_022_1f64;
        for x in fnum.iter_mut() {
            *x = (f + 0.5) as u16;
            f *= 1.001_806_700_903_653_8;
        }
        let mut o = Opl { base, opl3, voices: [Voice { ins: 0xFFFF, ..Default::default() }; 18], chans: [CHAN0; 16], melodic, drum, clock: 0, fnum, writes: 0, notes: 0, stolen: 0 };
        o.reset_chip();
        o
    }

    fn nvoices(&self) -> usize {
        if self.opl3 { 18 } else { 9 }
    }

    fn write(&mut self, bank: u8, reg: u8, v: u8) {
        let port = self.base + if bank != 0 { 2 } else { 0 };
        let (a, d) = if self.opl3 { (2, 2) } else { (6, 35) };
        unsafe {
            outb(port, reg);
            for _ in 0..a {
                inb(self.base);
            }
            outb(port + 1, v);
            for _ in 0..d {
                inb(self.base);
            }
        }
        self.writes += 1;
    }

    fn reset_chip(&mut self) {
        if self.opl3 {
            self.write(1, 0x05, 0x01); // OPL3 mode
            self.write(1, 0x04, 0x00); // no 4-op voices
        }
        self.write(0, 0x01, 0x20); // wave select enable
        self.write(0, 0x08, 0x00);
        self.write(0, 0xBD, 0x00); // melodic mode, no deep AM/VIB
        for v in 0..self.nvoices() {
            let (bank, c) = ((v / 9) as u8, (v % 9) as u8);
            self.write(bank, 0xB0 + c, 0);
            for k in 0..2 {
                self.write(bank, 0x40 + OP[usize::from(c)] + 3 * k, 0x3F);
            }
        }
        self.voices = [Voice { ins: 0xFFFF, ..Default::default() }; 18];
        self.chans = [CHAN0; 16];
    }

    /// New banks for the next song (called with interrupts off, between songs).
    pub fn set_banks(&mut self, melodic: Bank, drum: Bank) {
        self.melodic = melodic;
        self.drum = drum;
        self.all_off();
        for v in self.voices.iter_mut() {
            v.ins = 0xFFFF;
        }
    }

    fn all_off(&mut self) {
        for v in 0..self.nvoices() {
            let (bank, c) = ((v / 9) as u8, (v % 9) as u8);
            self.write(bank, 0xB0 + c, 0);
            self.voices[v].on = false;
            self.voices[v].used = false;
        }
    }

    fn instrument(&self, v: &Voice) -> Instrument {
        if v.ins & 0x100 != 0 { self.drum.ins[usize::from(v.ins as u8 & 127)] } else { self.melodic.ins[usize::from(v.ins as u8 & 127)] }
    }

    fn load(&mut self, vi: usize, ins_id: u16) {
        if self.voices[vi].ins == ins_id {
            return;
        }
        self.voices[vi].ins = ins_id;
        let ins = self.instrument(&self.voices[vi]);
        let (bank, c) = ((vi / 9) as u8, (vi % 9) as u8);
        let op = OP[usize::from(c)];
        for k in 0..2usize {
            let o = op + 3 * k as u8;
            self.write(bank, 0x20 + o, ins.r20[k]);
            self.write(bank, 0x60 + o, ins.r60[k]);
            self.write(bank, 0x80 + o, ins.r80[k]);
            self.write(bank, 0xE0 + o, ins.re0[k]);
        }
    }

    fn levels(&mut self, vi: usize) {
        let v = self.voices[vi];
        let ch = self.chans[usize::from(v.ch)];
        let ins = self.instrument(&v);
        let vol = (u32::from(ch.volume) * u32::from(ch.expr) / 127) as usize;
        let att = ATT[usize::from(v.vel & 127)] + ATT[vol.min(127)];
        let (bank, c) = ((vi / 9) as u8, (vi % 9) as u8);
        let op = OP[usize::from(c)];
        let car = (ins.tl[1] + att).min(63);
        self.write(bank, 0x43 + op, ins.ksl[1] | car);
        let m = if ins.c0 & 1 != 0 { (ins.tl[0] + att).min(63) } else { ins.tl[0] };
        self.write(bank, 0x40 + op, ins.ksl[0] | m);
        let pan = if !self.opl3 {
            0
        } else if ch.pan < 48 {
            0x10
        } else if ch.pan > 80 {
            0x20
        } else {
            0x30
        };
        self.write(bank, 0xC0 + c, ins.c0 | pan);
    }

    fn freq(&mut self, vi: usize, key: bool) {
        let v = self.voices[vi];
        let bend = i32::from(self.chans[usize::from(v.ch)].bend) * 64 / 8192;
        let p = (i32::from(v.note) * 32 + bend).clamp(0, 127 * 32) as u32;
        let (oct, frac) = (p / 384, p % 384);
        let mut f = u32::from(self.fnum[frac as usize]);
        let mut block = oct as i32 - 1;
        if block < 0 {
            f >>= 1;
            block = 0;
        }
        while block > 7 {
            f = (f << 1).min(1023);
            block -= 1;
        }
        let (bank, c) = ((vi / 9) as u8, (vi % 9) as u8);
        self.write(bank, 0xA0 + c, f as u8);
        self.write(bank, 0xB0 + c, u8::from(key) << 5 | (block as u8) << 2 | (f >> 8) as u8 & 3);
    }

    fn note_on(&mut self, ch: u8, note: u8, vel: u8) {
        self.clock = self.clock.wrapping_add(1);
        let n = self.nvoices();
        // Free, else released longest ago, else the oldest sounding.
        let pick = (0..n).find(|&i| !self.voices[i].used)
            .or_else(|| (0..n).filter(|&i| !self.voices[i].on).min_by_key(|&i| self.voices[i].stamp))
            .unwrap_or_else(|| {
                self.stolen += 1;
                (0..n).min_by_key(|&i| self.voices[i].stamp).unwrap_or(0)
            });
        if self.voices[pick].on {
            self.freq(pick, false);
        }
        let ins = if ch == 9 { 0x100 | u16::from(note) } else { u16::from(self.chans[usize::from(ch)].program) };
        self.load(pick, ins);
        let v = &mut self.voices[pick];
        v.ch = ch;
        v.note = note;
        v.vel = vel;
        v.on = true;
        v.used = true;
        v.stamp = self.clock;
        self.levels(pick);
        self.freq(pick, true);
        self.notes += 1;
    }

    fn note_off(&mut self, ch: u8, note: u8) {
        self.clock = self.clock.wrapping_add(1);
        for i in 0..self.nvoices() {
            let v = self.voices[i];
            if v.on && v.ch == ch && v.note == note {
                self.voices[i].on = false;
                self.voices[i].stamp = self.clock;
                self.freq(i, false);
            }
        }
    }

    fn channel_off(&mut self, ch: u8) {
        for i in 0..self.nvoices() {
            if self.voices[i].on && self.voices[i].ch == ch {
                self.voices[i].on = false;
                self.freq(i, false);
            }
        }
    }

    /// One MIDI short message (status | data1 << 8 | data2 << 16).
    pub fn short(&mut self, msg: u32) {
        let st = msg as u8;
        let ch = st & 15;
        let (d1, d2) = ((msg >> 8) as u8 & 127, (msg >> 16) as u8 & 127);
        match st & 0xF0 {
            0x90 if d2 > 0 => self.note_on(ch, d1, d2),
            0x80 | 0x90 => self.note_off(ch, d1),
            0xC0 => self.chans[usize::from(ch)].program = d1,
            0xE0 => {
                self.chans[usize::from(ch)].bend = ((i32::from(d2) << 7 | i32::from(d1)) - 8192) as i16;
                for i in 0..self.nvoices() {
                    if self.voices[i].on && self.voices[i].ch == ch {
                        self.freq(i, true);
                    }
                }
            }
            0xB0 => {
                let c = &mut self.chans[usize::from(ch)];
                let relevel = match d1 {
                    7 => {
                        c.volume = d2;
                        true
                    }
                    11 => {
                        c.expr = d2;
                        true
                    }
                    10 => {
                        c.pan = d2;
                        true
                    }
                    121 => {
                        c.expr = 127;
                        c.bend = 0;
                        false
                    }
                    120 | 123 => {
                        self.channel_off(ch);
                        false
                    }
                    _ => false,
                };
                if relevel {
                    for i in 0..self.nvoices() {
                        if self.voices[i].on && self.voices[i].ch == ch {
                            self.levels(i);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn close(&mut self) {
        self.reset_chip();
        if self.opl3 {
            self.write(1, 0x05, 0x00);
        }
    }
}
