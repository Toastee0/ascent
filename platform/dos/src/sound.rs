//! The DOS game's audio, with the Win95 build's `Audio` API (`platform/win95/src/audio.rs`)
//! so the game loop's event -> sound code is the same: `play_event`, the looping sources,
//! `set_listener` + `update` every frame, `music(level)` / `music_song(id)`.
//!
//! - **Sound effects**: `ascent_audio::AudioCore` mixes 16-bit stereo at 22050 Hz (or
//!   11025, `/RATE:11025`) inside the Sound Blaster interrupt (`sb.rs`), one 46 ms block
//!   per interrupt.
//! - **NV1 audio** (`nvaudio.rs`): on an NV1 run without a Sound Blaster the same mixer
//!   fills a two-slot ring in the card's VRAM, polled (`nv_poll`) from `update` and from
//!   the renderer's face loop: no interrupt, slots of 93 ms.
//! - **Music**: the song clock advances by each mixed block's length in the same
//!   interrupt, and the due MIDI messages go to the OPL FM driver (`opl.rs`, Descent's
//!   banks from the HOG) or to an MPU-401 (`mpu.rs`). Without a Sound Blaster interrupt
//!   (no digital card), `update` advances it from the frame clock instead (coarser).
//! - The game's calls run with interrupts off (`with`), for the few microseconds a voice
//!   change takes, so the interrupt never sees the mixer half-changed.
//!
//! Sample data: the PIG's sound bytes only (1.26 MB of the 4.9 MB file, one read), borrowed
//! by the bank for the whole run; the HAM's `Sounds[]` table maps Descent's sound numbers.

use crate::cfg::{Config, DosMusic, DosSound};
use crate::dosfile::{self, HogDir};
use crate::opl::{self, Bank, Opl};
use crate::{mpu::Mpu, sb, ticks};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use ascent_audio::{AudioCore, Listener, SongId, SongList, SoundBank, SoundEvent, Voice};
use core::ptr::{addr_of_mut, null_mut};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicOut {
    Auto,
    Opl,
    Mpu(Option<u16>),
    None,
}

#[derive(Clone, Copy, Debug)]
pub struct AudioConfig {
    pub rate: u32,
    pub sfx: bool,
    pub music: MusicOut,
    pub center_pan: Option<bool>,
    pub drop_pan: bool,
}

impl AudioConfig {
    /// ASCENT.CFG (`rate`, `dos_sound`, `dos_music`), then the command line: `/RATE:N`,
    /// `/NOSOUND`, `/NOMUSIC`, `/MIDI:OPL`, `/MIDI:MPU[:330]`, `/CENTREPAN`, `/SONGPAN`, `/NOPAN`.
    pub fn new(c: &Config, cmdline: &str) -> AudioConfig {
        let mut a = AudioConfig {
            rate: if c.rate >= 22050 { 22050 } else { 11025 },
            sfx: c.dos_sound != DosSound::None,
            music: match c.dos_music {
                DosMusic::Auto => MusicOut::Auto,
                DosMusic::Opl => MusicOut::Opl,
                DosMusic::Mpu => MusicOut::Mpu(None),
                DosMusic::None => MusicOut::None,
            },
            center_pan: None,
            drop_pan: false,
        };
        for t in cmdline.split_whitespace() {
            let t = t.to_ascii_uppercase();
            if let Some(r) = t.strip_prefix("/RATE:") {
                if let Ok(r) = r.parse::<u32>() {
                    a.rate = if r >= 22050 { 22050 } else { 11025 };
                }
            } else if t == "/NOSOUND" {
                a.sfx = false;
            } else if t == "/NOMUSIC" {
                a.music = MusicOut::None;
            } else if t == "/MIDI:OPL" || t == "/MIDI:FM" {
                a.music = MusicOut::Opl;
            } else if let Some(p) = t.strip_prefix("/MIDI:MPU") {
                a.music = MusicOut::Mpu(p.strip_prefix(':').and_then(|p| u16::from_str_radix(p, 16).ok()));
            } else if t == "/CENTREPAN" || t == "/CENTERPAN" {
                a.center_pan = Some(true);
            } else if t == "/SONGPAN" {
                a.center_pan = Some(false);
            } else if t == "/SWAPLR" {
                unsafe { sb::SWAP_LR = true };
            } else if t == "/NOPAN" {
                a.drop_pan = true;
            }
        }
        a
    }
}

enum Synth {
    None,
    Opl(Opl),
    Mpu(Mpu),
}

impl Synth {
    fn short(&mut self, m: u32) {
        match self {
            Synth::Opl(o) => o.short(m),
            Synth::Mpu(p) => p.short(m),
            Synth::None => {}
        }
    }
}

struct Inner {
    core: AudioCore<'static>,
    synth: Synth,
    /// The NV1's audio engine when it is the output, with the slot's scratch buffers.
    nv: Option<crate::nvaudio::Engine>,
    nv_pcm: Vec<i16>,
    nv_packed: Vec<u32>,
    nv_fills: u32,
    nv_fill_us: u64,
    /// Microseconds of sound per interrupt block.
    block_us: u64,
    midi_sent: u64,
    /// Frame-clock music (no Sound Blaster interrupt): the last `update` time.
    last_us: u64,
}

static mut INNER: *mut Inner = null_mut();

/// Runs `f` on the audio state with interrupts off.
fn with<R>(f: impl FnOnce(&mut Inner) -> R) -> Option<R> {
    let flags: u32;
    unsafe { core::arch::asm!("pushfd", "pop {0}", "cli", out(reg) flags) };
    let p = unsafe { *addr_of_mut!(INNER) };
    let r = if p.is_null() { None } else { Some(f(unsafe { &mut *p })) };
    if flags & 0x200 != 0 {
        unsafe { core::arch::asm!("sti") };
    }
    r
}

/// The Sound Blaster interrupt's fill: mix, then the music up to the end of this block.
fn isr_fill(out: &mut [i16]) {
    // SAFETY: called from the interrupt, which the game's `with` calls exclude.
    let p = unsafe { *addr_of_mut!(INNER) };
    if p.is_null() {
        out.fill(0);
        return;
    }
    let i = unsafe { &mut *p };
    i.core.mix(out);
    let (synth, sent) = (&mut i.synth, &mut i.midi_sent);
    i.core.music_poll(i.block_us, |m| {
        synth.short(m);
        *sent += 1;
    });
}

/// Mixes one slot's worth into `i.nv_pcm`, packs it and writes it into slot `n`.
fn nv_fill(i: &mut Inner, n: usize) {
    let t0 = ticks::rdtsc();
    let frames = i.nv.as_ref().map_or(0, |e| e.slot_frames as usize);
    i.nv_pcm.resize(frames * 2, 0);
    i.nv_packed.resize(frames, 0);
    i.core.mix(&mut i.nv_pcm);
    let (synth, sent) = (&mut i.synth, &mut i.midi_sent);
    i.core.music_poll(i.block_us, |m| {
        synth.short(m);
        *sent += 1;
    });
    for (k, d) in i.nv_packed.iter_mut().enumerate() {
        *d = (i.nv_pcm[2 * k + 1] as u16 as u32) << 16 | i.nv_pcm[2 * k] as u16 as u32;
    }
    if let Some(e) = i.nv.as_mut() {
        e.write_slot(n as u32, &i.nv_packed);
        e.rearm(n);
    }
    i.nv_fills += 1;
    i.nv_fill_us += ticks::tsc_us(ticks::rdtsc().wrapping_sub(t0));
}

/// The NV1 ring: refills the slots the engine has played out. Called from `update` and
/// from the renderer between faces (a frame can be 200 ms on a P166, a slot is 93).
pub fn nv_poll() {
    with(|i| {
        let Some(e) = i.nv.as_mut() else { return };
        let done = e.poll();
        for n in 0..2 {
            if done[n] {
                nv_fill(i, n);
            }
        }
    });
}

/// The panic path: card stopped, synth silenced.
pub fn emergency_restore() {
    sb::stop();
    let p = unsafe { core::ptr::replace(addr_of_mut!(INNER), null_mut()) };
    if !p.is_null() {
        if let Some(e) = unsafe { (*p).nv.as_mut() } {
            e.stop();
        }
        match unsafe { &mut (*p).synth } {
            Synth::Opl(o) => o.close(),
            Synth::Mpu(m) => m.close(),
            Synth::None => {}
        }
    }
}

/// The PIG's sound headers and sample bytes -> the bank (leaked: it lives for the run).
pub fn load_bank(pig_path: &str) -> Result<(&'static SoundBank<'static>, usize), String> {
    let head4 = dosfile::read_range(pig_path, 0, 4).map_err(|e| format!("{}: DOS error {}", pig_path, e))?;
    let start = u32::from_le_bytes([head4[0], head4[1], head4[2], head4[3]]);
    if !(8..16 * 1024 * 1024).contains(&start) {
        return Err(format!("{}: the shareware PIG (no HAM) is not supported by the DOS build", pig_path));
    }
    let counts = dosfile::read_range(pig_path, start, 8).map_err(|e| format!("{}: DOS error {}", pig_path, e))?;
    let nb = u32::from_le_bytes([counts[0], counts[1], counts[2], counts[3]]);
    let ns = u32::from_le_bytes([counts[4], counts[5], counts[6], counts[7]]);
    let head_len = start + 8 + nb * 17 + ns * 20;
    let head = dosfile::read_range(pig_path, 0, head_len).map_err(|e| format!("{}: DOS error {}", pig_path, e))?;
    // Sound headers (20 bytes: name[8], length, data length, offset from the data start).
    let le = |o: usize| u32::from_le_bytes([head[o], head[o + 1], head[o + 2], head[o + 3]]);
    let hdr0 = (start + 8 + nb * 17) as usize;
    let sounds: Vec<(String, u32, u32)> = (0..ns as usize)
        .map(|i| {
            let o = hdr0 + 20 * i;
            let n = head[o..o + 8].iter().position(|&b| b == 0).unwrap_or(8);
            (String::from_utf8_lossy(&head[o..o + n]).into_owned(), le(o + 16), le(o + 12))
        })
        .collect();
    let data_start = head_len;
    let (lo, hi) = sounds.iter().fold((u32::MAX, 0u32), |(lo, hi), s| (lo.min(s.1), hi.max(s.1 + s.2)));
    if lo >= hi {
        return Err(String::from("PIG: no sounds"));
    }
    let region: &'static [u8] = Box::leak(dosfile::read_range(pig_path, data_start + lo, hi - lo).map_err(|e| format!("{}: sounds: DOS error {}", pig_path, e))?.into_boxed_slice());
    let list: Vec<(&str, &'static [u8])> = sounds.iter().map(|(n, off, len)| (n.as_str(), &region[(off - lo) as usize..(off - lo + len) as usize])).collect();
    let mut bank = SoundBank::from_samples(&list);
    let (table, _) = ascent_formats::ham::sound_tables(&head[4..start as usize]).map_err(|e| format!("HAM: {e}"))?;
    bank.set_sound_table(table);
    Ok((Box::leak(Box::new(bank)), region.len()))
}

/// `descent.sng` lines: (song file, melodic bank, drum bank).
fn sng_lines(text: &[u8]) -> Vec<(String, String, String)> {
    let t = String::from_utf8_lossy(text);
    t.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let f = it.next()?;
            Some((String::from(f), String::from(it.next().unwrap_or("melodic.bnk")), String::from(it.next().unwrap_or("drum.bnk"))))
        })
        .collect()
}

pub struct Audio {
    hog: HogDir,
    songs: SongList,
    banks: Vec<(String, String, String)>,
    pub backend: String,
    pub music_dev: String,
    /// Lines for the log.
    pub report: Vec<String>,
    pub rate: u32,
    sb: Option<sb::Info>,
    /// The NV1's audio engine is the output (`attach_nv1`).
    nv: bool,
    sfx: bool,
    music_on: bool,
    song: Option<SongId>,
    /// Heap the audio took (sample data, mixer, synth).
    pub bytes: usize,
}

impl Audio {
    /// Opens the Sound Blaster (BLASTER) and the music device. Never fails for want of
    /// hardware: the game runs silent then (`backend == "none"`). Errors only for
    /// unreadable data.
    pub fn new(hog_path: &str, pig_path: &str, cfg: AudioConfig, pic_master: u8, pic_slave: u8) -> Result<Audio, String> {
        let mut report = Vec::new();
        let t0 = ticks::now_us();
        let free0 = crate::heap_free();
        let hog = HogDir::open(hog_path)?;
        let (bank, sample_bytes) = load_bank(pig_path)?;
        let mapped = (0..ascent_audio::bank::MAX_SOUNDS).filter(|&n| bank.by_number(n).is_some()).count();
        report.push(format!("sound bank: {} PIG sounds ({} KB), {} Descent sound numbers mapped", bank.len(), sample_bytes / 1024, mapped));
        let sng = hog.get("descent.sng").unwrap_or_default();
        let songs = SongList::parse_sng(&sng);
        let banks = sng_lines(&sng);
        let mut core = AudioCore::new(bank, cfg.rate);

        // Music device.
        let blaster = sb::Blaster::from_env();
        let mut synth = Synth::None;
        let mut music_dev = String::from("none");
        let want_opl = matches!(cfg.music, MusicOut::Auto | MusicOut::Opl);
        if let MusicOut::Mpu(p) = cfg.music {
            let port = p.or(blaster.and_then(|b| b.mpu)).unwrap_or(0x330);
            match Mpu::open(port) {
                Some(m) => {
                    music_dev = format!("MPU-401 at {:#x} (UART mode)", port);
                    synth = Synth::Mpu(m);
                }
                None => report.push(format!("music: no MPU-401 answers at {:#x}", port)),
            }
        }
        if want_opl {
            match opl::detect(0x388) {
                Some(opl3) => {
                    let mel = hog.get("melodic.bnk").and_then(|d| Bank::parse(&d));
                    let drum = hog.get("drum.bnk").and_then(|d| Bank::parse(&d));
                    match (mel, drum) {
                        (Some(m), Some(d)) => {
                            synth = Synth::Opl(Opl::open(0x388, opl3, m, d));
                            music_dev = format!("{} FM at 388h, Descent's BNK banks", if opl3 { "OPL3 (18 voices)" } else { "OPL2 (9 voices)" });
                        }
                        _ => report.push(String::from("music: melodic.bnk / drum.bnk missing from the HOG")),
                    }
                }
                None => report.push(String::from("music: no OPL answers at 388h")),
            }
        }
        let fm = matches!(synth, Synth::Opl(_));
        core.center_pan = cfg.center_pan.unwrap_or(fm);
        core.drop_pan = cfg.drop_pan;
        report.push(format!("music: {}; pan {}", music_dev, if cfg.drop_pan { "not sent (/nopan)" } else if core.center_pan { "centred (FM; /songpan to keep the songs')" } else { "as the songs set it" }));

        let inner = Box::leak(Box::new(Inner { core, synth, nv: None, nv_pcm: Vec::new(), nv_packed: Vec::new(), nv_fills: 0, nv_fill_us: 0, block_us: 0, midi_sent: 0, last_us: ticks::now_us() }));
        unsafe { *addr_of_mut!(INNER) = inner };

        // Digital output.
        let mut backend = String::from("none");
        let mut info = None;
        if !cfg.sfx {
            report.push(String::from("sound effects off (dos_sound=none or /nosound)"));
        } else {
            match blaster {
                None => report.push(String::from("no BLASTER variable: no Sound Blaster (SET BLASTER=A220 I5 D1 H5 P330 T6)")),
                Some(b) => match sb::open(b, cfg.rate, isr_fill, pic_master, pic_slave) {
                    Ok(i) => {
                        backend = format!("{:?} (DSP {}.{:02}) at {:#x} IRQ {} DMA {}", i.kind, i.version.0, i.version.1, b.base, b.irq, i.dma);
                        with(|n| n.block_us = i.frames as u64 * 1_000_000 / u64::from(i.rate));
                        report.push(format!("sound output: {}, {} Hz, {} frames per interrupt ({} ms)", backend, i.rate, i.frames, i.frames as u32 * 1000 / i.rate));
                        info = Some(i);
                    }
                    Err(e) => report.push(format!("Sound Blaster at {:#x}: {}", b.base, e)),
                },
            }
        }
        let bytes = free0.saturating_sub(crate::heap_free());
        report.push(format!("audio ready in {} ms, {} KB of heap", (ticks::now_us() - t0) / 1000, bytes / 1024));
        Ok(Audio { hog, songs, banks, backend, music_dev, report, rate: cfg.rate, sb: info, nv: false, sfx: cfg.sfx, music_on: false, song: None, bytes })
    }

    pub fn has_digital(&self) -> bool {
        self.sb.is_some() || self.nv
    }

    /// The NV1's audio engine as the output, when no Sound Blaster is driving the mixer
    /// and `/NONV1AUDIO` is not given: the chip at `base` is up with its mode set. Logs
    /// what the engine said (the codec probe, the instance) as `audio:` lines.
    pub fn attach_nv1(&mut self, base: u32) {
        if self.sb.is_some() || !self.sfx || crate::cmdline_has("/NONV1AUDIO") {
            return;
        }
        let opts = crate::nvaudio::Opts::from_cmdline();
        let mut e = crate::nvaudio::Engine::open(base, opts, true);
        let ramin = e.locate_ramin();
        let frames = 2048u32;
        let rate = self.rate;
        for l in e.take_log() {
            println!("  audio: {}", l);
        }
        println!("  audio: nv1: RAMIN {}; ring of 2 x {} frames ({} ms each) at VRAM {:#x}, stereo S16 at {} Hz, polled",
            match ramin { Some(o) => format!("at VRAM {:#x}", o), None => String::from("not located") }, frames, frames * 1000 / rate, crate::nvaudio::RING_VRAM, rate);
        with(|i| {
            i.block_us = u64::from(frames) * 1_000_000 / u64::from(rate);
            i.nv = Some(e);
            // Both slots filled (silence or whatever is playing) before the voice starts.
            if let Some(e) = i.nv.as_mut() {
                e.slot_frames = frames;
            }
            for n in 0..2 {
                nv_fill(i, n);
            }
            if let Some(e) = i.nv.as_mut() {
                e.start(frames, rate);
                for l in e.take_log() {
                    println!("  audio: {}", l);
                }
            }
        });
        self.nv = true;
        self.backend = String::from("NV1 audio engine (one voice from VRAM, polled)");
    }

    pub fn play_event(&self, ev: &SoundEvent) -> Voice {
        with(|i| i.core.play_event(ev)).unwrap_or(Voice::NONE)
    }

    pub fn play_index(&self, index: usize, vol: f32, pan: f32, looped: bool) -> Voice {
        with(|i| i.core.play_index(index, vol, pan, looped)).unwrap_or(Voice::NONE)
    }

    /// The PIG sound with the most samples (the audio test's pan sweep).
    pub fn longest_sound(&self) -> usize {
        with(|i| {
            let b = i.core.bank();
            (0..b.len()).max_by_key(|&k| b.samples(k).len()).unwrap_or(0)
        })
        .unwrap_or(0)
    }

    #[allow(dead_code)] // the Win95 build's API: for the game loop / Options
    pub fn find(&self, name: &str) -> Option<usize> {
        with(|i| i.core.bank().find(name)).flatten()
    }

    pub fn stop(&self, v: Voice) {
        with(|i| i.core.stop(v));
    }

    pub fn set_voice(&self, v: Voice, vol: f32, pan: f32) {
        with(|i| i.core.mixer.set(v, vol, pan));
    }

    pub fn loop_start(&self, key: u32, ev: &SoundEvent) -> bool {
        with(|i| i.core.loop_start(key, ev)).unwrap_or(false)
    }

    pub fn loop_stop(&self, key: u32) {
        with(|i| i.core.loop_stop(key));
    }

    pub fn loops_stop_all(&self) {
        with(|i| i.core.loops_stop_all());
    }

    #[allow(dead_code)] // the Win95 build's API: for the game loop / Options
    pub fn loops_active(&self) -> (usize, usize, u32) {
        with(|i| i.core.loops_active()).unwrap_or((0, 0, 0))
    }

    pub fn set_listener(&self, l: Listener) {
        with(|i| i.core.set_listener(l));
    }

    /// Once a frame: re-places the 3D voices; without a Sound Blaster interrupt, also
    /// advances the music by the frame's time.
    pub fn update(&self) {
        let isr = self.sb.is_some() || self.nv;
        nv_poll();
        with(|i| {
            i.core.update();
            if !isr {
                let now = ticks::now_us();
                let dt = now.saturating_sub(i.last_us).min(250_000);
                i.last_us = now;
                let (synth, sent) = (&mut i.synth, &mut i.midi_sent);
                i.core.music_poll(dt, |m| {
                    synth.short(m);
                    *sent += 1;
                });
            }
        });
    }

    pub fn music(&mut self, level: i32) -> bool {
        self.music_song(SongId::Level(level))
    }

    /// Starts a song: HMP parsed outside the interrupt lock (tens of ms on a P166), the
    /// song's own banks loaded for the FM driver (`descent.sng`), then swapped in.
    pub fn music_song(&mut self, id: SongId) -> bool {
        let has_synth = with(|i| !matches!(i.synth, Synth::None)).unwrap_or(false);
        if !has_synth {
            return false;
        }
        let Some(file) = self.songs.file(id).map(String::from) else { return false };
        let Some(song) = self.hog.get(&file).and_then(|d| ascent_audio::hmp::Hmp::parse(&d).and_then(|h| h.song()).ok()) else {
            return false;
        };
        let banks = self.banks.iter().find(|b| b.0.eq_ignore_ascii_case(&file)).map(|b| (b.1.clone(), b.2.clone()));
        let fm_banks = match banks {
            Some((m, d)) => self.hog.get(&m).and_then(|x| Bank::parse(&x)).zip(self.hog.get(&d).and_then(|x| Bank::parse(&x))),
            None => None,
        };
        with(|i| {
            let (synth, sent) = (&mut i.synth, &mut i.midi_sent);
            i.core.music_stop(|m| {
                synth.short(m);
                *sent += 1;
            });
            if let (Synth::Opl(o), Some((m, d))) = (&mut i.synth, fm_banks) {
                o.set_banks(m, d);
            }
            i.core.music_start(song);
            i.last_us = ticks::now_us();
        });
        self.music_on = true;
        self.song = Some(id);
        true
    }

    pub fn music_song_keep(&mut self, id: SongId) -> bool {
        (self.music_on && self.song == Some(id)) || self.music_song(id)
    }

    #[allow(dead_code)] // the Win95 build's API: for the game loop / Options
    pub fn music_state(&self) -> (bool, Option<SongId>) {
        (self.music_on, self.song)
    }

    pub fn stop_music(&mut self) {
        with(|i| {
            let s = &mut i.synth;
            i.core.music_stop(|m| s.short(m));
        });
        self.music_on = false;
        self.song = None;
    }

    #[allow(dead_code)] // the Win95 build's API: for the game loop / Options
    pub fn set_music_volume(&self, vol: u8) {
        with(|i| {
            let s = &mut i.synth;
            i.core.set_music_volume(vol, |m| s.short(m));
        });
    }

    #[allow(dead_code)] // the Win95 build's API: for the game loop / Options
    pub fn set_sfx_volume(&self, vol: f32) {
        with(|i| i.core.mixer.set_master(vol));
    }

    /// Song position (us) and completed loops.
    pub fn music_position(&self) -> (u64, u32) {
        with(|i| i.core.music_position()).unwrap_or((0, 0))
    }

    /// (interrupts, us in the handler on average, worst us, MIDI messages, synth writes,
    /// notes, mixer started/stolen/dropped/active, events without a sound).
    pub fn stats_line(&self) -> String {
        let (irqs, cyc, max) = sb::stats();
        let avg = if irqs > 0 { ticks::tsc_us(cyc / u64::from(irqs)) } else { 0 };
        let (midi, synth, mix) = with(|i| {
            let s = match &i.synth {
                Synth::Opl(o) => format!("OPL {} register writes, {} notes, {} voices stolen", o.writes, o.notes, o.stolen),
                Synth::Mpu(m) => format!("MPU {} bytes, {} timeouts", m.bytes, m.timeouts),
                Synth::None => String::from("no synth"),
            };
            let m = &i.core.mixer;
            (i.midi_sent, s, format!("mixer: {} started, {} stolen, {} dropped, {} playing, {} frames; {} events had no sound", m.started, m.stolen, m.dropped, m.active(), m.frames, i.core.missing))
        })
        .unwrap_or_default();
        let nv = with(|i| i.nv.as_ref().map(|e| format!("; NV1 ring: {} fills ({} us each), slots played out {}/{}", i.nv_fills, if i.nv_fills > 0 { i.nv_fill_us / u64::from(i.nv_fills) } else { 0 }, e.completions[0], e.completions[1]))).flatten().unwrap_or_default();
        format!("{} interrupts, {} us each on average ({} us worst); {} MIDI messages, {}; {}{}", irqs, avg, ticks::tsc_us(max), midi, synth, mix, nv)
    }

    pub fn irqs(&self) -> u32 {
        sb::stats().0
    }

    pub fn midi_sent(&self) -> u64 {
        with(|i| i.midi_sent).unwrap_or(0)
    }

    pub fn shutdown(self) {
        emergency_restore();
    }
}

/// Opens audio from ASCENT.CFG and the command line, logging what it found.
pub fn open_logged(data_dir: &str, c: &Config, pic_master: u8, pic_slave: u8) -> Option<Audio> {
    let ac = AudioConfig::new(c, &crate::dos::cmdline());
    match Audio::new(&format!("{}DESCENT.HOG", data_dir), &format!("{}DESCENT.PIG", data_dir), ac, pic_master, pic_slave) {
        Ok(a) => {
            for l in &a.report {
                println!("  audio: {}", l);
            }
            Some(a)
        }
        Err(e) => {
            println!("  audio: {} (playing silent)", e);
            None
        }
    }
}

