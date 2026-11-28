//! Software mixer: up to `MAX_VOICES` 8-bit unsigned mono 11025 Hz voices into
//! interleaved 16-bit stereo at the output rate (22050 Hz by default).
//!
//! Built for the P166: no float, no multiply and no allocation in the mix. Each voice
//! has a 256-entry (left, right) i16 lookup table for `(sample - 128) * gain * master`,
//! rebuilt only when its gain changes, so mixing one output frame of one voice is two
//! table loads and two adds (the Pentium's IMUL is 10 clocks and does not pair). At
//! 22050 Hz (an exact 2x of Descent's 11025 Hz) each source sample is looked up once and
//! written to two frames (zero-order hold, what an 11 kHz sound card does); other rates
//! use a generic 16.16 phase step. A voice's effective gain (`vol * pan * master`) is
//! capped at 1.0, i.e. full 16-bit scale for a full-scale sample; the sum saturates.
//! `master` defaults to 0.5 (Descent's `SOUND_MAX_VOLUME`).
//!
//! Voice stealing when all voices are busy: the quietest non-looping voice (ties: the
//! oldest) is replaced. Looping voices (ambient hums, the afterburner...) are never
//! stolen; if every voice loops, the new sound is dropped and `Voice::NONE` returned.

use alloc::vec;
use alloc::vec::Vec;

/// Simultaneous voices (Descent 1 rarely has more than a handful audible at once;
/// the cap also bounds the worst-case mix cost on the P166).
pub const MAX_VOICES: usize = 8;
/// Descent's sample rate.
pub const SOURCE_RATE: u32 = 11025;

/// Handle to a playing voice. Stale handles (voice finished or stolen) are ignored by
/// every method, so callers never need to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    slot: u8,
    gen: u32,
}

impl Voice {
    pub const NONE: Voice = Voice { slot: u8::MAX, gen: 0 };
    pub fn is_none(self) -> bool {
        self.slot == u8::MAX
    }
    /// Voice slot (0..MAX_VOICES), for per-voice side tables.
    pub fn slot(self) -> Option<usize> {
        (!self.is_none()).then_some(usize::from(self.slot))
    }
}

#[derive(Clone, Copy)]
struct Slot<'a> {
    samples: &'a [u8],
    pos: usize,
    frac: u32,
    gain_l: i32,
    gain_r: i32,
    looped: bool,
    playing: bool,
    gen: u32,
    started: u32,
}

const IDLE: Slot<'static> =
    Slot { samples: &[], pos: 0, frac: 0, gain_l: 0, gain_r: 0, looped: false, playing: false, gen: 0, started: 0 };

/// Descent's pan law (DXX `digi_audio` mixer): `pan` 0 = left, 0.5 = centre,
/// 1 = right; the near channel stays at full gain, the far one fades linearly.
/// Returns `(left, right)` gains in 0..=1.
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(0.0, 1.0);
    if p < 0.5 {
        (1.0, p * 2.0)
    } else {
        (2.0 - p * 2.0, 1.0)
    }
}

fn q8(x: f32) -> i32 {
    (x.clamp(0.0, 4.0) * 256.0 + 0.5) as i32
}

/// Frames mixed per inner pass (the accumulator size).
const CHUNK: usize = 1024;

/// Per-voice lookup: sample byte -> (left, right) contribution.
type Table = [[i16; 2]; 256];

pub struct Mixer<'a> {
    slots: [Slot<'a>; MAX_VOICES],
    tables: [Table; MAX_VOICES],
    /// Effective (left, right) gains each table was built for; `(-1, -1)` = stale.
    table_gain: [(i32, i32); MAX_VOICES],
    rate: u32,
    step: u32,
    master: i32,
    acc: Vec<i32>,
    seq: u32,
    /// Voices started, stolen, and dropped (all voices looping) since creation.
    pub started: u32,
    pub stolen: u32,
    pub dropped: u32,
    /// Output frames mixed since creation.
    pub frames: u64,
    /// Sum over mixed chunks of (active voices x frames): average voices = this / frames.
    pub voice_frames: u64,
}

impl<'a> Mixer<'a> {
    /// A mixer producing `rate` Hz stereo (22050 or 11025 are the sensible choices).
    pub fn new(rate: u32) -> Self {
        let step = ((u64::from(SOURCE_RATE) << 16) / u64::from(rate.max(1))) as u32;
        Self {
            slots: [IDLE; MAX_VOICES],
            tables: [[[0; 2]; 256]; MAX_VOICES],
            table_gain: [(-1, -1); MAX_VOICES],
            rate,
            step,
            master: 128,
            acc: vec![0; 2 * CHUNK],
            seq: 0,
            started: 0,
            stolen: 0,
            dropped: 0,
            frames: 0,
            voice_frames: 0,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Overall gain (0..=1, default 0.5).
    pub fn set_master(&mut self, gain: f32) {
        self.master = q8(gain.min(1.0));
    }

    /// Starts `samples` at gain `vol` (0..=1; up to 4 is accepted) and `pan` (0 left,
    /// 0.5 centre, 1 right).
    pub fn play(&mut self, samples: &'a [u8], vol: f32, pan: f32, looped: bool) -> Voice {
        if samples.is_empty() {
            return Voice::NONE;
        }
        let i = match self.slots.iter().position(|s| !s.playing) {
            Some(i) => i,
            None => {
                // Quietest non-looping voice; the oldest among equals.
                let victim = self
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| !s.looped)
                    .min_by_key(|(_, s)| (s.gain_l.max(s.gain_r), s.started))
                    .map(|(i, _)| i);
                match victim {
                    Some(i) => {
                        self.stolen += 1;
                        i
                    }
                    None => {
                        self.dropped += 1;
                        return Voice::NONE;
                    }
                }
            }
        };
        self.seq = self.seq.wrapping_add(1);
        let gen = self.slots[i].gen.wrapping_add(1);
        let (l, r) = pan_gains(pan);
        self.slots[i] = Slot {
            samples,
            pos: 0,
            frac: 0,
            gain_l: q8(vol * l),
            gain_r: q8(vol * r),
            looped,
            playing: true,
            gen,
            started: self.seq,
        };
        self.started += 1;
        Voice { slot: i as u8, gen }
    }

    fn slot_mut(&mut self, v: Voice) -> Option<&mut Slot<'a>> {
        self.slots.get_mut(usize::from(v.slot)).filter(|s| s.playing && s.gen == v.gen)
    }

    /// Changes a playing voice's volume and pan. False for a stale handle.
    pub fn set(&mut self, v: Voice, vol: f32, pan: f32) -> bool {
        let (l, r) = pan_gains(pan);
        match self.slot_mut(v) {
            Some(s) => {
                s.gain_l = q8(vol * l);
                s.gain_r = q8(vol * r);
                true
            }
            None => false,
        }
    }

    pub fn stop(&mut self, v: Voice) {
        if let Some(s) = self.slot_mut(v) {
            s.playing = false;
        }
    }

    pub fn stop_all(&mut self) {
        for s in self.slots.iter_mut() {
            s.playing = false;
        }
    }

    pub fn is_playing(&self, v: Voice) -> bool {
        self.slots.get(usize::from(v.slot)).is_some_and(|s| s.playing && s.gen == v.gen)
    }

    pub fn active(&self) -> usize {
        self.slots.iter().filter(|s| s.playing).count()
    }

    /// Mixes into `out` (interleaved L/R, `out.len() / 2` frames), overwriting it.
    pub fn mix(&mut self, out: &mut [i16]) {
        for chunk in out.chunks_mut(2 * CHUNK) {
            self.mix_chunk(chunk);
        }
    }

    fn mix_chunk(&mut self, out: &mut [i16]) {
        let frames = out.len() / 2;
        let acc = &mut self.acc[..frames * 2];
        acc.fill(0);
        let step = self.step;
        let master = self.master;
        let mut voices = 0u64;
        for (k, s) in self.slots.iter_mut().enumerate() {
            if !s.playing {
                continue;
            }
            voices += 1;
            let gain = ((s.gain_l * master >> 8).min(256), (s.gain_r * master >> 8).min(256));
            let table = &mut self.tables[k];
            if self.table_gain[k] != gain {
                self.table_gain[k] = gain;
                for (v, e) in table.iter_mut().enumerate() {
                    let x = v as i32 - 128;
                    *e = [(x * gain.0) as i16, (x * gain.1) as i16];
                }
            }
            let done = if step == 0x8000 {
                mix_voice_2x(s, table, acc)
            } else {
                mix_voice(s, table, acc, step)
            };
            if done {
                s.playing = false;
            }
        }
        for (o, &a) in out.iter_mut().zip(acc.iter()) {
            *o = a.clamp(-32768, 32767) as i16;
        }
        if out.len() % 2 == 1 {
            out[out.len() - 1] = 0;
        }
        self.frames += frames as u64;
        self.voice_frames += voices * frames as u64;
    }
}

/// Wraps or ends a voice whose position ran off its samples. True if it ended.
#[inline(always)]
fn wrap(s: &Slot, pos: &mut usize) -> bool {
    if *pos >= s.samples.len() {
        if !s.looped {
            return true;
        }
        *pos -= s.samples.len();
    }
    false
}

/// Generic rate: one lookup per output frame. Returns true when a one-shot ends.
fn mix_voice(s: &mut Slot, table: &Table, acc: &mut [i32], step: u32) -> bool {
    let data = s.samples;
    let (mut pos, mut frac) = (s.pos, s.frac);
    let mut ended = false;
    for a in acc.chunks_exact_mut(2) {
        if wrap(s, &mut pos) {
            ended = true;
            break;
        }
        let e = table[usize::from(data[pos])];
        a[0] += i32::from(e[0]);
        a[1] += i32::from(e[1]);
        frac += step;
        pos += (frac >> 16) as usize;
        frac &= 0xFFFF;
    }
    if !ended && wrap(s, &mut pos) {
        ended = true;
    }
    s.pos = pos;
    s.frac = frac;
    ended
}

/// Output at exactly twice the source rate: one lookup per source sample, written to
/// two frames. `frac` is 0 or 0x8000 (second half of the current sample pending).
fn mix_voice_2x(s: &mut Slot, table: &Table, acc: &mut [i32]) -> bool {
    let data = s.samples;
    let mut pos = s.pos;
    let mut a = &mut acc[..];
    if s.frac != 0 && a.len() >= 2 {
        // Finish the sample whose first half ended the previous chunk.
        let e = table[usize::from(data[pos])];
        a[0] += i32::from(e[0]);
        a[1] += i32::from(e[1]);
        a = &mut a[2..];
        pos += 1;
        s.frac = 0;
    }
    while a.len() >= 4 {
        if wrap(s, &mut pos) {
            s.pos = pos;
            return true;
        }
        // Run to the end of the samples or of the buffer, whichever is first.
        let n = (data.len() - pos).min(a.len() / 4);
        let (head, rest) = a.split_at_mut(n * 4);
        for (f, &b) in head.chunks_exact_mut(4).zip(&data[pos..pos + n]) {
            let e = table[usize::from(b)];
            let (l, r) = (i32::from(e[0]), i32::from(e[1]));
            f[0] += l;
            f[1] += r;
            f[2] += l;
            f[3] += r;
        }
        pos += n;
        a = rest;
    }
    if a.len() >= 2 {
        // One frame left: first half of the next sample.
        if wrap(s, &mut pos) {
            s.pos = pos;
            return true;
        }
        let e = table[usize::from(data[pos])];
        a[0] += i32::from(e[0]);
        a[1] += i32::from(e[1]);
        s.frac = 0x8000;
    }
    let ended = s.frac == 0 && wrap(s, &mut pos);
    s.pos = pos;
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    static RAMP: [u8; 4] = [128, 192, 255, 0];
    static LOUD: [u8; 8] = [255; 8];

    #[test]
    fn duplicates_samples_at_22k_and_pans() {
        let mut m = Mixer::new(22050);
        m.set_master(1.0);
        m.play(&RAMP, 1.0, 0.0, false); // hard left
        let mut out = [1i16; 20];
        m.mix(&mut out);
        let left: Vec<i16> = out.iter().step_by(2).copied().collect();
        let right: Vec<i16> = out.iter().skip(1).step_by(2).copied().collect();
        // (v - 128) * 256, each sample twice, then silence after the end.
        assert_eq!(left, [0, 0, 16384, 16384, 32512, 32512, -32768, -32768, 0, 0]);
        assert_eq!(right, [0; 10]);
        assert_eq!(m.active(), 0);
    }

    #[test]
    fn native_rate_is_one_to_one() {
        let mut m = Mixer::new(11025);
        m.set_master(1.0);
        m.play(&RAMP, 0.5, 0.5, false); // centre: both channels at full pan gain
        let mut out = [0i16; 8];
        m.mix(&mut out);
        assert_eq!(out, [0, 0, 8192, 8192, 16256, 16256, -16384, -16384]);
    }

    #[test]
    fn loops_and_saturates() {
        let mut m = Mixer::new(11025);
        m.set_master(1.0);
        let v = m.play(&LOUD, 1.0, 0.5, true);
        m.play(&LOUD, 1.0, 0.5, true);
        let mut out = [0i16; 64];
        m.mix(&mut out);
        assert!(out.iter().all(|&s| s == 32767), "two full-scale voices clip");
        assert!(m.is_playing(v));
        m.stop(v);
        assert!(!m.is_playing(v));
        assert_eq!(m.active(), 1);
    }

    #[test]
    fn pan_law_matches_descent() {
        assert_eq!(pan_gains(0.5), (1.0, 1.0));
        assert_eq!(pan_gains(0.0), (1.0, 0.0));
        assert_eq!(pan_gains(1.0), (0.0, 1.0));
        assert_eq!(pan_gains(0.25), (1.0, 0.5));
    }

    #[test]
    fn steals_quietest_non_looping_voice() {
        let mut m = Mixer::new(22050);
        let looped = m.play(&LOUD, 0.1, 0.5, true);
        let mut voices = Vec::new();
        for i in 1..MAX_VOICES {
            voices.push(m.play(&LOUD, 0.2 + i as f32 * 0.01, 0.5, false));
        }
        assert_eq!(m.active(), MAX_VOICES);
        let quietest = voices[0];
        let new = m.play(&LOUD, 0.9, 0.5, false);
        assert!(!new.is_none());
        assert_eq!(m.stolen, 1);
        assert!(!m.is_playing(quietest), "quietest one-shot was stolen");
        assert!(m.is_playing(looped), "looping voice survives even though it is quieter");
        // A stale handle is ignored.
        assert!(!m.set(quietest, 1.0, 0.5));
    }

    #[test]
    fn drops_when_everything_loops() {
        let mut m = Mixer::new(22050);
        for _ in 0..MAX_VOICES {
            m.play(&LOUD, 1.0, 0.5, true);
        }
        assert!(m.play(&LOUD, 1.0, 0.5, false).is_none());
        assert_eq!(m.dropped, 1);
    }

    #[test]
    fn long_buffers_are_chunked_and_loop_wraps() {
        let data: Vec<u8> = (0..1500u32).map(|i| (i % 256) as u8).collect();
        let mut m = Mixer::new(11025);
        m.set_master(1.0);
        m.play(&data, 1.0, 0.5, true);
        let mut out = vec![0i16; 2 * 5000];
        m.mix(&mut out);
        for (i, f) in out.chunks(2).enumerate() {
            let want = ((i32::from(data[i % data.len()]) - 128) * 256).clamp(-32768, 32767) as i16;
            assert_eq!(f, [want, want], "frame {i}");
        }
    }

    #[test]
    fn double_rate_path_matches_reference_across_odd_buffers() {
        let data: Vec<u8> = (0..777u32).map(|i| (i * 37 % 251) as u8).collect();
        for looped in [true, false] {
            let mut m = Mixer::new(22050);
            m.set_master(1.0);
            m.play(&data, 1.0, 0.25, looped); // left full, right half
            let mut got = Vec::new();
            let sizes = [1usize, 3, 7, 1024, 1500, 2, 5, 333, 1];
            for n in sizes.iter().cycle().take(40) {
                let mut out = vec![0i16; 2 * n];
                m.mix(&mut out);
                got.extend_from_slice(&out);
            }
            for (i, f) in got.chunks(2).enumerate() {
                let src = i / 2;
                let want = if looped || src < data.len() {
                    let x = i32::from(data[src % data.len()]) - 128;
                    [(x * 256) as i16, (x * 128) as i16]
                } else {
                    [0, 0]
                };
                assert_eq!(f, want, "looped {looped} frame {i}");
            }
            assert_eq!(m.active(), usize::from(looped));
        }
    }

    #[test]
    fn gain_change_rebuilds_table() {
        let mut m = Mixer::new(22050);
        m.set_master(1.0);
        let v = m.play(&LOUD, 1.0, 0.5, true);
        let mut out = [0i16; 4];
        m.mix(&mut out);
        assert_eq!(out[0], 127 * 256);
        m.set(v, 0.5, 0.5);
        m.mix(&mut out);
        assert_eq!(out[0], 127 * 128);
        m.set_master(0.5);
        m.mix(&mut out);
        assert_eq!(out[0], 127 * 64);
    }
}
