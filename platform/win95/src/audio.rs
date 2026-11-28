//! Win95 audio backend: sound effects through DirectSound (fallback waveOut), music as
//! MIDI through winmm, both serviced by one high-priority audio thread.
//!
//! - **Sound effects**: `ascent_audio::AudioCore` mixes 16-bit stereo (22050 Hz, or
//!   11025 with `/rate:11025`) straight into a looping DirectSound secondary buffer
//!   (dsound.dll from DirectX 3+, loaded with LoadLibrary, cooperative level PRIORITY,
//!   primary buffer set to the mix format, GLOBALFOCUS). The thread keeps the write
//!   position `lead` bytes ahead of the play cursor (100 ms, or more if an emulated
//!   DirectSound driver's write cursor runs further ahead). Without DirectSound (or with
//!   `/wave`) it streams 4 waveOut buffers instead. Only one of the two APIs is ever
//!   open (the NV1's audio driver disables concurrent waveOut + DirectSound).
//! - **Music**: `midiOutOpen(MIDI_MAPPER)`; every pass of the thread advances the song
//!   clock by the QueryPerformanceCounter delta and sends the due short messages.
//! - The thread wakes every ~5 ms (`timeBeginPeriod(1)` + `Sleep`). The game thread
//!   calls into the same state under a CRITICAL_SECTION (held only for the mix of one
//!   slice, typically < 1 ms).
//!
//! `/audiotest` exercises all of it and writes RESULT.TXT (see `run_test`).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, Ordering};

use ascent_audio::{AudioCore, Listener, SongId, SongList, SoundBank, SoundEvent, Voice};
use ascent_formats::hog::Hog;

use crate::win32::*;

// ------------------------------------------------------------------ winmm / kernel32 bindings

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WAVEFORMATEX {
    pub wFormatTag: u16,
    pub nChannels: u16,
    pub nSamplesPerSec: u32,
    pub nAvgBytesPerSec: u32,
    pub nBlockAlign: u16,
    pub wBitsPerSample: u16,
    pub cbSize: u16,
}

#[repr(C)]
pub struct WAVEHDR {
    pub lpData: *mut u8,
    pub dwBufferLength: u32,
    pub dwBytesRecorded: u32,
    pub dwUser: usize,
    pub dwFlags: u32,
    pub dwLoops: u32,
    pub lpNext: *mut WAVEHDR,
    pub reserved: usize,
}

const WHDR_DONE: u32 = 1;
const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
const MIDI_MAPPER: u32 = 0xFFFF_FFFF;
const THREAD_PRIORITY_HIGHEST: i32 = 2;

#[link(name = "winmm", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn waveOutGetNumDevs() -> u32;
    fn waveOutGetDevCapsA(id: usize, caps: *mut u8, size: u32) -> u32;
    fn waveOutOpen(h: *mut HANDLE, id: u32, fmt: *const WAVEFORMATEX, cb: usize, inst: usize, flags: u32) -> u32;
    fn waveOutPrepareHeader(h: HANDLE, hdr: *mut WAVEHDR, size: u32) -> u32;
    fn waveOutUnprepareHeader(h: HANDLE, hdr: *mut WAVEHDR, size: u32) -> u32;
    fn waveOutWrite(h: HANDLE, hdr: *mut WAVEHDR, size: u32) -> u32;
    fn waveOutReset(h: HANDLE) -> u32;
    fn waveOutClose(h: HANDLE) -> u32;
    fn midiOutGetNumDevs() -> u32;
    fn midiOutGetDevCapsA(id: usize, caps: *mut u8, size: u32) -> u32;
    fn midiOutOpen(h: *mut HANDLE, id: u32, cb: usize, inst: usize, flags: u32) -> u32;
    fn midiOutShortMsg(h: HANDLE, msg: u32) -> u32;
    fn midiOutReset(h: HANDLE) -> u32;
    fn midiOutClose(h: HANDLE) -> u32;
    fn timeBeginPeriod(ms: u32) -> u32;
    fn timeEndPeriod(ms: u32) -> u32;
}

#[link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn InitializeCriticalSection(cs: *mut c_void);
    fn EnterCriticalSection(cs: *mut c_void);
    fn LeaveCriticalSection(cs: *mut c_void);
    fn DeleteCriticalSection(cs: *mut c_void);
    fn SetThreadPriority(h: HANDLE, prio: i32) -> BOOL;
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
}

// ------------------------------------------------------------------ DirectSound (DX3/DX5 vtables)

const DSSCL_PRIORITY: u32 = 2;
const DSBCAPS_PRIMARYBUFFER: u32 = 0x1;
const DSBCAPS_STICKYFOCUS: u32 = 0x4000;
const DSBCAPS_GLOBALFOCUS: u32 = 0x8000;
const DSBCAPS_GETCURRENTPOSITION2: u32 = 0x1_0000;
const DSBPLAY_LOOPING: u32 = 1;
const DSERR_BUFFERLOST: i32 = 0x8878_0096u32 as i32;
const DSCAPS_EMULDRIVER: u32 = 0x20;

#[repr(C)]
struct DSBUFFERDESC {
    dwSize: u32,
    dwFlags: u32,
    dwBufferBytes: u32,
    dwReserved: u32,
    lpwfxFormat: *const WAVEFORMATEX,
}

/// Fetches COM method `slot` of `obj`'s vtable as function type `F`.
unsafe fn vfn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
    let vt = *(obj as *const *const usize);
    core::mem::transmute_copy::<usize, F>(&*vt.add(slot))
}

type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        vfn::<FnRelease>(obj, 2)(obj);
    }
}

// IDirectSound
unsafe fn ds_create_buffer(ds: *mut c_void, desc: &DSBUFFERDESC, out: &mut *mut c_void) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, *const DSBUFFERDESC, *mut *mut c_void, *mut c_void) -> i32>(ds, 3)(
        ds, desc, out, null_mut(),
    )
}
unsafe fn ds_get_caps(ds: *mut c_void, caps: &mut [u32; 24]) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, *mut u32) -> i32>(ds, 4)(ds, caps.as_mut_ptr())
}
unsafe fn ds_set_coop(ds: *mut c_void, hwnd: HWND, level: u32) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, HWND, u32) -> i32>(ds, 6)(ds, hwnd, level)
}
// IDirectSoundBuffer
unsafe fn dsb_position(b: *mut c_void, play: &mut u32, write: &mut u32) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32>(b, 4)(b, play, write)
}
unsafe fn dsb_status(b: *mut c_void, st: &mut u32) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, *mut u32) -> i32>(b, 9)(b, st)
}
#[allow(clippy::too_many_arguments)]
unsafe fn dsb_lock(b: *mut c_void, off: u32, n: u32, p1: &mut *mut c_void, n1: &mut u32, p2: &mut *mut c_void, n2: &mut u32) -> i32 {
    vfn::<
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void, *mut u32, *mut *mut c_void, *mut u32, u32) -> i32,
    >(b, 11)(b, off, n, p1, n1, p2, n2, 0)
}
unsafe fn dsb_play(b: *mut c_void, flags: u32) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, u32, u32, u32) -> i32>(b, 12)(b, 0, 0, flags)
}
unsafe fn dsb_set_format(b: *mut c_void, f: &WAVEFORMATEX) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, *const WAVEFORMATEX) -> i32>(b, 14)(b, f)
}
unsafe fn dsb_stop(b: *mut c_void) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void) -> i32>(b, 18)(b)
}
unsafe fn dsb_unlock(b: *mut c_void, p1: *mut c_void, n1: u32, p2: *mut c_void, n2: u32) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut c_void, u32) -> i32>(b, 19)(b, p1, n1, p2, n2)
}
unsafe fn dsb_restore(b: *mut c_void) -> i32 {
    vfn::<unsafe extern "system" fn(*mut c_void) -> i32>(b, 20)(b)
}

type FnDirectSoundCreate = unsafe extern "system" fn(*const c_void, *mut *mut c_void, *mut c_void) -> i32;
type FnDsEnumCallback = unsafe extern "system" fn(*const [u8; 16], *const u8, *const u8, *mut c_void) -> i32;
type FnDirectSoundEnumerate = unsafe extern "system" fn(FnDsEnumCallback, *mut c_void) -> i32;

/// One DirectSound device: its GUID (`None` = the primary device, i.e. Windows'
/// preferred one) and description.
pub type DsDevice = (Option<[u8; 16]>, String);

unsafe extern "system" fn ds_enum_cb(guid: *const [u8; 16], desc: *const u8, _module: *const u8, ctx: *mut c_void) -> i32 {
    let list = &mut *(ctx as *mut Vec<DsDevice>);
    let mut n = 0;
    while !desc.is_null() && *desc.add(n) != 0 && n < 128 {
        n += 1;
    }
    let name = if desc.is_null() { String::new() } else { String::from_utf8_lossy(core::slice::from_raw_parts(desc, n)).into_owned() };
    list.push(((!guid.is_null()).then(|| *guid), name));
    1
}

// ------------------------------------------------------------------ helpers

fn qpc() -> i64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    c
}

fn qpf() -> i64 {
    let mut f = 0i64;
    unsafe { QueryPerformanceFrequency(&mut f) };
    f.max(1)
}

fn wave_format(rate: u32) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: 1,
        nChannels: 2,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

fn cname(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// The DirectSound devices in `DirectSoundEnumerateA` order (what `/snd:N` counts; the
/// primary device has no GUID). Empty without DSOUND.DLL.
pub fn ds_devices() -> Vec<DsDevice> {
    let mut list: Vec<DsDevice> = Vec::new();
    unsafe {
        let lib = LoadLibraryA(b"DSOUND.DLL\0".as_ptr());
        if lib.is_null() {
            return list;
        }
        let pe = GetProcAddress(lib, b"DirectSoundEnumerateA\0".as_ptr());
        if !pe.is_null() {
            let enumerate: FnDirectSoundEnumerate = core::mem::transmute(pe);
            enumerate(ds_enum_cb, &mut list as *mut Vec<DsDevice> as *mut c_void);
        }
    }
    list
}

/// Names of the wave-out and MIDI-out devices (for the log).
pub fn devices() -> (Vec<String>, Vec<String>) {
    let mut wave = Vec::new();
    let mut midi = Vec::new();
    unsafe {
        for i in 0..waveOutGetNumDevs() {
            let mut caps = [0u8; 52];
            if waveOutGetDevCapsA(i as usize, caps.as_mut_ptr(), caps.len() as u32) == 0 {
                wave.push(cname(&caps[8..40]));
            }
        }
        for i in 0..midiOutGetNumDevs() {
            let mut caps = [0u8; 52];
            if midiOutGetDevCapsA(i as usize, caps.as_mut_ptr(), caps.len() as u32) == 0 {
                let tech = u16::from_le_bytes([caps[40], caps[41]]);
                let kind = match tech {
                    1 => "port",
                    2 => "synth",
                    3 => "square",
                    4 => "FM",
                    5 => "mapper",
                    6 => "wavetable",
                    7 => "sw synth",
                    _ => "?",
                };
                midi.push(alloc::format!("{} ({kind})", cname(&caps[8..40])));
            }
        }
    }
    (wave, midi)
}

/// `wTechnology` of every MIDI-out device (1 port, 4 FM, 5 mapper, 6 wavetable, ...).
fn midi_techs() -> Vec<u16> {
    let mut v = Vec::new();
    unsafe {
        for i in 0..midiOutGetNumDevs() {
            let mut caps = [0u8; 52];
            if midiOutGetDevCapsA(i as usize, caps.as_mut_ptr(), caps.len() as u32) == 0 {
                v.push(u16::from_le_bytes([caps[40], caps[41]]));
            }
        }
    }
    v
}

// ------------------------------------------------------------------ outputs

struct DsOut {
    ds: *mut c_void,
    primary: *mut c_void,
    buf: *mut c_void,
    size: u32,
    wpos: u32,
    lead_min: u32,
    started: bool,
    emulated: bool,
    last_play: u32,
    polls: u32,
}

struct WaveOut {
    h: HANDLE,
    hdrs: Vec<WAVEHDR>,
    data: Vec<Vec<i16>>,
    next: usize,
}

enum Output {
    None,
    DSound(DsOut),
    Wave(WaveOut),
}

impl Output {
    fn name(&self) -> &'static str {
        match self {
            Output::None => "none",
            Output::DSound(d) if d.emulated => "DirectSound (emulated driver)",
            Output::DSound(_) => "DirectSound",
            Output::Wave(_) => "waveOut",
        }
    }
}

/// Counters for the log and the self-test.
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioStats {
    pub rate: u32,
    /// Output frames handed to the device.
    pub frames_written: u64,
    /// Frames the device has played (DirectSound play-cursor progress / done waveOut buffers).
    pub frames_played: u64,
    pub fills: u32,
    pub underruns: u32,
    pub lost: u32,
    /// QPC ticks spent in the mixer, and the worst single fill.
    pub mix_ticks: i64,
    pub mix_max_ticks: i64,
    pub mix_max_frames: u32,
    pub qpf: i64,
    pub midi_sent: u64,
    pub midi_errors: u32,
    /// Audio-thread service passes (one per ~5 ms wake-up). Not song loops.
    pub service_passes: u32,
    /// Completed loops of the current song (filled in by `stats()`).
    pub music_loops: u32,
    /// Service pass at which the sound data was fully paged in (0 = still warming).
    pub warm_passes: u32,
    /// Service pass at which the last shareware sound was decoded (0 = none pending at start).
    pub decode_passes: u32,
    /// Sounds decoded on demand by the game thread before the audio thread got to them.
    pub decoded_on_demand: u32,
    warm_sum: u32,
    pub lead_bytes: u32,
    pub buffer_bytes: u32,
    pub last_play: u32,
    pub last_write: u32,
    pub voices_avg_x100: u32,
    /// Largest play-cursor advance seen between two polls (bytes).
    pub max_play_step: u32,
}

struct Inner {
    core: AudioCore<'static>,
    out: Output,
    midi: HANDLE,
    hog: Hog<'static>,
    songs: SongList,
    stats: AudioStats,
    last_qpc: i64,
    music_on: bool,
    /// The song playing (while `music_on`).
    song: Option<SongId>,
    /// Page warm-up of the (memory-mapped) sound data: next (sound, byte offset); None when done.
    warm: Option<(usize, usize)>,
}

struct Shared {
    cs: UnsafeCell<[u32; 8]>,
    inner: UnsafeCell<Inner>,
    quit: AtomicBool,
}

unsafe impl Sync for Shared {}

impl Shared {
    fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        unsafe {
            EnterCriticalSection(self.cs.get() as *mut c_void);
            let r = f(&mut *self.inner.get());
            LeaveCriticalSection(self.cs.get() as *mut c_void);
            r
        }
    }
}

/// Which backend to try and at what rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioConfig {
    /// 22050 (default) or 11025.
    pub rate: u32,
    /// Try DirectSound first (else waveOut only).
    pub dsound: bool,
    /// Open the MIDI mapper for music.
    pub music: bool,
    /// `/snd:N`: DirectSound device N of the logged list (default: Windows' preferred
    /// device; machines may have several cards, e.g. an SB16, an Aureal Vortex and the
    /// NV1's own audio function).
    pub ds_device: Option<u32>,
    /// `/midi:N`: MIDI out device N (default: the MIDI mapper, Windows' choice).
    pub midi_device: Option<u32>,
    /// Sound effects at all (`sound=none` in ASCENT.CFG, `/nosound`).
    pub sfx: bool,
    /// `/songpan` false / `/centrepan` true: force the music pan decision instead of
    /// guessing from the MIDI device's technology.
    pub center_pan: Option<bool>,
    /// `/nopan`: send the songs' pan controllers to no device at all.
    pub drop_pan: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig { rate: 22050, dsound: true, music: true, ds_device: None, midi_device: None, sfx: true, center_pan: None, drop_pan: false }
    }
}

impl AudioConfig {
    /// Reads `/rate:11025`, `/wave` (no DirectSound) and `/nomusic` from a command line.
    pub fn from_cmdline(cmdline: &[u8]) -> Self {
        let mut c = AudioConfig::default();
        c.apply_cmdline(cmdline);
        c
    }

    /// The command-line options on top of these settings (ASCENT.CFG's): `/rate:N`,
    /// `/wave`, `/nomusic`, `/nosound`, `/snd:N` (DirectSound again), `/midi:N`.
    pub fn apply_cmdline(&mut self, cmdline: &[u8]) {
        let c = self;
        for t in cmdline.split(|&b| b == b' ' || b == b'\t') {
            let t = t.strip_prefix(b"/").or_else(|| t.strip_prefix(b"-")).unwrap_or(&[]);
            let lower: Vec<u8> = t.iter().map(|b| b.to_ascii_lowercase()).collect();
            if let Some(r) = lower.strip_prefix(b"rate:") {
                if let Some(r) = core::str::from_utf8(r).ok().and_then(|s| s.parse::<u32>().ok()) {
                    if r == 11025 || r == 22050 || r == 44100 {
                        c.rate = r;
                    }
                }
            } else if lower == b"wave" {
                c.dsound = false;
            } else if lower == b"nomusic" {
                c.music = false;
            } else if lower == b"nosound" {
                c.sfx = false;
            } else if let Some(n) = lower.strip_prefix(b"snd:") {
                c.ds_device = core::str::from_utf8(n).ok().and_then(|s| s.parse().ok());
                c.dsound = true;
                c.sfx = true;
            } else if let Some(n) = lower.strip_prefix(b"midi:") {
                c.midi_device = core::str::from_utf8(n).ok().and_then(|s| s.parse().ok());
                c.music = true;
            } else if lower == b"centrepan" || lower == b"centerpan" {
                c.center_pan = Some(true);
            } else if lower == b"songpan" {
                c.center_pan = Some(false);
            } else if lower == b"nopan" {
                c.drop_pan = true;
            }
        }
    }
}

/// The game's audio: create once with the game window and the HOG/PIG bytes.
pub struct Audio {
    shared: &'static Shared,
    thread: HANDLE,
    pub backend: &'static str,
    /// Lines describing what was opened (for RESULT.TXT).
    pub report: Vec<String>,
}

impl Audio {
    /// Opens DirectSound (or waveOut) and MIDI and starts the audio thread. Never fails
    /// for lack of a sound device: the game then runs silent (`backend == "none"`).
    /// Errors only for unreadable game data.
    pub fn new(hwnd: HWND, hog: &'static [u8], pig: &'static [u8], cfg: AudioConfig) -> Result<Audio, String> {
        let mut report = Vec::new();
        // Init profile: QPC checkpoints (the Win95 P166 took ~1.9 s here once).
        let f = qpf();
        let mut t = qpc();
        let mut laps: Vec<(&str, f64)> = Vec::new();
        let mut lap = |label: &'static str, laps: &mut Vec<(&'static str, f64)>| {
            let now = qpc();
            laps.push((label, (now - t) as f64 * 1000.0 / f as f64));
            t = now;
        };
        let hog = Hog::parse(hog).map_err(|e| alloc::format!("HOG: {e}"))?;
        lap("hog", &mut laps);
        let bank: &'static SoundBank<'static> = Box::leak(Box::new(ascent_audio::load_bank(pig, &hog)?));
        lap("bank", &mut laps);
        let bytes = bank.bytes();
        let mapped = (0..ascent_audio::bank::MAX_SOUNDS).filter(|&n| bank.by_number(n).is_some()).count();
        report.push(alloc::format!("sound bank: {} PIG sounds, {} Descent sound numbers mapped", bank.len(), mapped));
        let songs = SongList::from_hog(&hog);
        lap("songs", &mut laps);
        let mut core = AudioCore::new(bank, cfg.rate);
        let mut stats = AudioStats { rate: cfg.rate, qpf: qpf(), ..Default::default() };

        // Every card Windows knows, for the log: a machine can have several.
        let (waves, midis) = devices();
        for (i, w) in waves.iter().enumerate() {
            report.push(alloc::format!("wave out {i}: {w}"));
        }
        for (i, m) in midis.iter().enumerate() {
            report.push(alloc::format!("MIDI out {i}: {m}{}", if cfg.midi_device == Some(i as u32) { "  <- /midi" } else { "" }));
        }
        let mut out = Output::None;
        if !cfg.sfx {
            report.push(String::from("sound effects off (ASCENT.CFG sound=none or /nosound)"));
        } else if cfg.dsound {
            match open_dsound(hwnd, cfg.rate, cfg.ds_device, &mut report) {
                Some(d) => out = Output::DSound(d),
                None => report.push(String::from("DirectSound unavailable: falling back to waveOut")),
            }
        }
        lap("dsound-open", &mut laps);
        if matches!(out, Output::None) && cfg.sfx {
            if let Some(w) = open_waveout(cfg.rate, &mut report) {
                out = Output::Wave(w);
            }
            lap("waveout-open", &mut laps);
        }
        if let Output::DSound(d) = &mut out {
            stats.buffer_bytes = d.size;
            // Prime the buffer before Play.
            ds_fill(d, &mut core, &mut stats);
            unsafe { dsb_play(d.buf, DSBPLAY_LOOPING) };
            d.started = true;
        }
        if let Output::Wave(w) = &mut out {
            stats.buffer_bytes = (w.data[0].len() * 2 * w.data.len()) as u32;
            wave_fill(w, &mut core, &mut stats);
        }
        lap("prime+play", &mut laps);

        let mut midi: HANDLE = null_mut();
        if cfg.music {
            let (id, what) = match cfg.midi_device {
                Some(n) => (n, alloc::format!("device {n}")),
                None => (MIDI_MAPPER, String::from("MIDI_MAPPER")),
            };
            let r = unsafe { midiOutOpen(&mut midi, id, 0, 0, 0) };
            if r != 0 {
                report.push(alloc::format!("midiOutOpen({what}) failed: MMRESULT {r}"));
                midi = null_mut();
            } else {
                report.push(alloc::format!("midiOutOpen({what}): OK"));
                // FM synths get centred music (AudioCore::center_pan): an OPL plays a voice
                // left, right or both, and some drivers turn a song's pan into "right only"
                // (Carc's AWE64 with test 15, then an early SB16's OPL3 with test 17, whose
                // driver may well call itself a plain synth, 2 or 3, not FM, 4). So: centre
                // for anything that isn't known to be a wavetable (6), a software synth (7)
                // or a bare port (1). Through the mapper the target isn't known; if nothing
                // better than a synth is present, it is one of them. `/centrepan` and
                // `/songpan` override the guess.
                let techs = midi_techs();
                let synth = |t: u16| matches!(t, 2 | 3 | 4);
                let guess = match cfg.midi_device {
                    Some(n) => techs.get(n as usize).is_some_and(|&t| synth(t)),
                    None => techs.iter().any(|&t| synth(t)) && !techs.iter().any(|&t| t == 6 || t == 7),
                };
                let fm = cfg.center_pan.unwrap_or(guess);
                core.center_pan = fm;
                core.drop_pan = cfg.drop_pan;
                report.push(alloc::format!(
                    "music pan: {} (MIDI devices' technology {:?}; 1 port, 2/3 synth, 4 FM, 5 mapper, 6 wavetable, 7 software; /centrepan or /songpan to force)",
                    if cfg.drop_pan { "not sent at all (/nopan)" } else if fm { "centred" } else { "as the songs set it" },
                    techs
                ));
            }
        }
        lap("midi-open", &mut laps);
        let backend = out.name();
        report.push(alloc::format!("sound output: {backend}, {} Hz 16-bit stereo, {} voices", cfg.rate, ascent_audio::MAX_VOICES));

        let shared: &'static Shared = Box::leak(Box::new(Shared {
            cs: UnsafeCell::new([0; 8]),
            inner: UnsafeCell::new(Inner { core, out, midi, hog, songs, stats, last_qpc: qpc(), music_on: false, song: None, warm: Some((0, 0)) }),
            quit: AtomicBool::new(false),
        }));
        unsafe { InitializeCriticalSection(shared.cs.get() as *mut c_void) };
        let mut id = 0u32;
        let thread =
            unsafe { CreateThread(null_mut(), 0x10000, audio_thread, shared as *const Shared as *mut c_void, 0, &mut id) };
        if thread.is_null() {
            report.push(String::from("CreateThread failed: audio is serviced from update() only"));
        } else {
            unsafe { SetThreadPriority(thread, THREAD_PRIORITY_HIGHEST) };
        }
        lap("thread", &mut laps);
        let total: f64 = laps.iter().map(|l| l.1).sum();
        let mut line = alloc::format!("init {:.0} ms:", total);
        for (l, ms) in &laps {
            line.push_str(&alloc::format!(" {l} {ms:.0}"));
        }
        line.push_str(&alloc::format!("; {} KB of sound data paged in by the audio thread, {} sounds decoded there", bytes / 1024, bank.pending()));
        report.push(line);
        Ok(Audio { shared, thread, backend, report })
    }

    /// Plays a sound event (Descent sound number, optional 3D position).
    pub fn play_event(&self, ev: &SoundEvent) -> Voice {
        self.shared.with(|i| {
            let pending = i.core.bank().pending();
            let v = i.core.play_event(ev);
            if i.core.bank().pending() < pending {
                i.stats.decoded_on_demand += 1;
            }
            v
        })
    }

    /// Plays PIG sound `index` at a fixed volume/pan.
    pub fn play_index(&self, index: usize, vol: f32, pan: f32, looped: bool) -> Voice {
        self.shared.with(|i| i.core.play_index(index, vol, pan, looped))
    }

    /// PIG sound index by name.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.shared.with(|i| i.core.bank().find(name))
    }

    pub fn stop(&self, v: Voice) {
        self.shared.with(|i| i.core.stop(v))
    }

    pub fn set_voice_pos(&self, v: Voice, pos: [f32; 3]) {
        self.shared.with(|i| i.core.set_voice_pos(v, pos))
    }

    /// Registers or moves looping source `key` (a wall hum, the boss's roar); it plays
    /// while the listener is in range. False if the table is full or the sound is missing.
    pub fn loop_start(&self, key: u32, ev: &SoundEvent) -> bool {
        self.shared.with(|i| i.core.loop_start(key, ev))
    }

    pub fn loop_stop(&self, key: u32) {
        self.shared.with(|i| i.core.loop_stop(key))
    }

    /// Drops every looping source (leaving a level).
    pub fn loops_stop_all(&self) {
        self.shared.with(|i| i.core.loops_stop_all())
    }

    /// Looping sources registered, how many are audible (have a voice) now, and how many
    /// times one came into range since the start.
    pub fn loops_active(&self) -> (usize, usize, u32) {
        self.shared.with(|i| i.core.loops_active())
    }

    pub fn set_listener(&self, l: Listener) {
        self.shared.with(|i| i.core.set_listener(l))
    }

    /// Starts level `level`'s song (1-based; negative = secret level).
    pub fn music(&self, level: i32) -> bool {
        self.music_song(SongId::Level(level))
    }

    /// Starts a song (title, briefing, ...). False if it is missing or MIDI is closed.
    pub fn music_song(&self, id: SongId) -> bool {
        // Parse outside the lock: a 15000-event song takes tens of ms on a P166, and the
        // mixer must not starve meanwhile.
        let data = self.shared.with(|i| if i.midi.is_null() { None } else { i.songs.file(id).and_then(|f| i.hog.get(f)) });
        let Some(song) = data.and_then(|d| ascent_audio::hmp::Hmp::parse(d).and_then(|h| h.song()).ok()) else {
            return false;
        };
        self.shared.with(|i| {
            let midi = i.midi;
            let sent = &mut i.stats.midi_sent;
            i.core.music_stop(|m| {
                unsafe { midiOutShortMsg(midi, m) };
                *sent += 1;
            });
            i.core.music_start(song);
            i.music_on = true;
            i.song = Some(id);
            true
        })
    }

    /// What is playing, for logs: (music on, song id).
    pub fn music_state(&self) -> (bool, Option<SongId>) {
        self.shared.with(|i| (i.music_on, i.song))
    }

    /// `music_song` unless that song is already playing: Descent starts the title song
    /// once (inferno.c) and the main menu keeps it going across Options and High Scores.
    pub fn music_song_keep(&self, id: SongId) -> bool {
        self.shared.with(|i| i.music_on && i.song == Some(id)) || self.music_song(id)
    }

    pub fn stop_music(&self) {
        self.shared.with(|i| {
            let midi = i.midi;
            if !midi.is_null() {
                i.core.music_stop(|m| unsafe {
                    midiOutShortMsg(midi, m);
                });
            }
            i.music_on = false;
            i.song = None;
        })
    }

    /// Music volume 0..=127.
    #[allow(dead_code)] // game API (Track A)
    pub fn set_music_volume(&self, vol: u8) {
        self.shared.with(|i| {
            let midi = i.midi;
            i.core.set_music_volume(vol, |m| {
                if !midi.is_null() {
                    unsafe { midiOutShortMsg(midi, m) };
                }
            })
        })
    }

    /// Sound-effect volume 0..=1 (default 0.5).
    #[allow(dead_code)] // game API (Track A)
    pub fn set_sfx_volume(&self, vol: f32) {
        self.shared.with(|i| i.core.mixer.set_master(vol))
    }

    /// Once per game frame: re-places 3D voices for the current listener. (If the audio
    /// thread could not start, this also feeds the device.)
    pub fn update(&self) {
        let threaded = !self.thread.is_null();
        self.shared.with(|i| {
            i.core.update();
            if !threaded {
                service(i);
            }
        })
    }

    pub fn stats(&self) -> AudioStats {
        self.shared.with(|i| {
            let mut s = i.stats;
            s.music_loops = i.core.music_position().1;
            let m = &i.core.mixer;
            s.voices_avg_x100 = if m.frames > 0 { (m.voice_frames * 100 / m.frames) as u32 } else { 0 };
            s
        })
    }

    /// Song position (us) and completed loops.
    pub fn music_position(&self) -> (u64, u32) {
        self.shared.with(|i| i.core.music_position())
    }

    pub fn mixer_counters(&self) -> (u32, u32, u32, usize) {
        self.shared.with(|i| (i.core.mixer.started, i.core.mixer.stolen, i.core.mixer.dropped, i.core.mixer.active()))
    }

    /// Stops the thread and closes the devices.
    pub fn shutdown(self) {
        self.shared.quit.store(true, Ordering::Release);
        if !self.thread.is_null() {
            unsafe {
                WaitForSingleObject(self.thread, 2000);
                CloseHandle(self.thread);
            }
        }
        self.shared.with(|i| unsafe {
            if !i.midi.is_null() {
                let midi = i.midi;
                i.core.music_stop(|m| {
                    midiOutShortMsg(midi, m);
                });
                midiOutReset(midi);
                midiOutClose(midi);
                i.midi = null_mut();
            }
            match core::mem::replace(&mut i.out, Output::None) {
                Output::DSound(d) => {
                    dsb_stop(d.buf);
                    release(d.buf);
                    release(d.primary);
                    release(d.ds);
                }
                Output::Wave(mut w) => {
                    waveOutReset(w.h);
                    for h in w.hdrs.iter_mut() {
                        waveOutUnprepareHeader(w.h, h, core::mem::size_of::<WAVEHDR>() as u32);
                    }
                    waveOutClose(w.h);
                }
                Output::None => {}
            }
        });
        unsafe { DeleteCriticalSection(self.shared.cs.get() as *mut c_void) };
    }
}

fn open_dsound(hwnd: HWND, rate: u32, device: Option<u32>, report: &mut Vec<String>) -> Option<DsOut> {
    // Each step is timed: on the Win95 P166 this whole function is ~400 ms.
    let f = qpf();
    let mut t = qpc();
    let mut ms = move || {
        let now = qpc();
        let d = (now - t) as f64 * 1000.0 / f as f64;
        t = now;
        d
    };
    unsafe {
        let lib = LoadLibraryA(b"DSOUND.DLL\0".as_ptr());
        if lib.is_null() {
            report.push(alloc::format!("LoadLibrary(DSOUND.DLL) failed: error {}", GetLastError()));
            return None;
        }
        let p = GetProcAddress(lib, b"DirectSoundCreate\0".as_ptr());
        if p.is_null() {
            report.push(String::from("DSOUND.DLL has no DirectSoundCreate"));
            return None;
        }
        let create: FnDirectSoundCreate = core::mem::transmute(p);
        // The DirectSound devices, for the log and for /snd:N.
        let mut list: Vec<DsDevice> = Vec::new();
        let pe = GetProcAddress(lib, b"DirectSoundEnumerateA\0".as_ptr());
        if !pe.is_null() {
            let enumerate: FnDirectSoundEnumerate = core::mem::transmute(pe);
            enumerate(ds_enum_cb, &mut list as *mut Vec<DsDevice> as *mut c_void);
        }
        for (i, (g, name)) in list.iter().enumerate() {
            let mark = if device == Some(i as u32) { "  <- /snd" } else if device.is_none() && g.is_none() { "  <- default" } else { "" };
            report.push(alloc::format!("DirectSound device {i}: {name}{mark}"));
        }
        let guid = match device {
            Some(n) => match list.get(n as usize) {
                Some((g, _)) => *g,
                None => {
                    report.push(alloc::format!("/snd:{n}: no such device, using the default"));
                    None
                }
            },
            None => None,
        };
        let mut ds: *mut c_void = null_mut();
        let t_load = ms();
        let hr = create(guid.as_ref().map_or(null(), |g| g as *const [u8; 16] as *const c_void), &mut ds, null_mut());
        let t_create = ms();
        if hr < 0 || ds.is_null() {
            report.push(alloc::format!("DirectSoundCreate failed: {:#010x}", hr as u32));
            return None;
        }
        let mut caps = [0u32; 24];
        caps[0] = 96;
        let emulated = ds_get_caps(ds, &mut caps) >= 0 && caps[1] & DSCAPS_EMULDRIVER != 0;
        report.push(alloc::format!("DirectSoundCreate: OK ({t_load:.0} ms load + {t_create:.0} ms create), caps flags {:#06x}{}", caps[1], if emulated { " (EMULDRIVER: no DirectSound driver, waveOut underneath)" } else { "" }));
        let _ = ms();
        let hr = ds_set_coop(ds, hwnd, DSSCL_PRIORITY);
        let t_coop = ms();
        if hr < 0 {
            report.push(alloc::format!("SetCooperativeLevel(PRIORITY) failed: {:#010x}", hr as u32));
            release(ds);
            return None;
        }
        // Primary buffer in the mix format, so DirectSound does not resample.
        let fmt = wave_format(rate);
        let mut primary: *mut c_void = null_mut();
        let pd = DSBUFFERDESC { dwSize: 20, dwFlags: DSBCAPS_PRIMARYBUFFER, dwBufferBytes: 0, dwReserved: 0, lpwfxFormat: null() };
        if ds_create_buffer(ds, &pd, &mut primary) >= 0 {
            let hr = dsb_set_format(primary, &fmt);
            report.push(alloc::format!("SetCooperativeLevel(PRIORITY) {t_coop:.0} ms; primary buffer SetFormat({} Hz, 16-bit, stereo): {} ({:.0} ms)", rate, if hr >= 0 { String::from("OK") } else { alloc::format!("{:#010x}", hr as u32) }, ms()));
        } else {
            primary = null_mut();
        }
        // ~0.75 s ring; the fill logic keeps only ~100 ms (or the emulation's write lead) queued.
        let size = (rate * 4 * 3 / 4) & !4095;
        let mut buf: *mut c_void = null_mut();
        let mut flags = DSBCAPS_GETCURRENTPOSITION2 | DSBCAPS_GLOBALFOCUS;
        let mut d = DSBUFFERDESC { dwSize: 20, dwFlags: flags, dwBufferBytes: size, dwReserved: 0, lpwfxFormat: &fmt };
        let mut hr = ds_create_buffer(ds, &d, &mut buf);
        if hr < 0 {
            // DirectX 2/3 runtimes may reject the later flags.
            flags = DSBCAPS_STICKYFOCUS;
            d.dwFlags = flags;
            hr = ds_create_buffer(ds, &d, &mut buf);
        }
        if hr < 0 || buf.is_null() {
            report.push(alloc::format!("CreateSoundBuffer({} bytes) failed: {:#010x}", size, hr as u32));
            release(primary);
            release(ds);
            return None;
        }
        report.push(alloc::format!("secondary buffer: {} bytes ({} ms), flags {:#07x}, created in {:.0} ms", size, size * 1000 / (rate * 4), flags, ms()));
        Some(DsOut { ds, primary, buf, size, wpos: 0, lead_min: (rate / 10) * 4, started: false, emulated, last_play: 0, polls: 0 })
    }
}

fn open_waveout(rate: u32, report: &mut Vec<String>) -> Option<WaveOut> {
    let fmt = wave_format(rate);
    let mut h: HANDLE = null_mut();
    let r = unsafe { waveOutOpen(&mut h, WAVE_MAPPER, &fmt, 0, 0, 0) };
    if r != 0 {
        report.push(alloc::format!("waveOutOpen({} Hz 16-bit stereo) failed: MMRESULT {r}", rate));
        return None;
    }
    // 4 buffers of ~46 ms.
    let frames = (rate as usize * 1024 / 22050).max(512);
    let data: Vec<Vec<i16>> = (0..4).map(|_| vec![0i16; frames * 2]).collect();
    let mut w = WaveOut { h, hdrs: Vec::with_capacity(4), data, next: 0 };
    for i in 0..4 {
        w.hdrs.push(WAVEHDR {
            lpData: w.data[i].as_mut_ptr() as *mut u8,
            dwBufferLength: (frames * 4) as u32,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: null_mut(),
            reserved: 0,
        });
    }
    for hdr in w.hdrs.iter_mut() {
        unsafe { waveOutPrepareHeader(h, hdr, core::mem::size_of::<WAVEHDR>() as u32) };
        hdr.dwFlags |= WHDR_DONE; // "free" so the first fill submits it
    }
    report.push(alloc::format!("waveOutOpen: OK, 4 x {} frames ({} ms each)", frames, frames * 1000 / rate as usize));
    Some(w)
}

fn timed_mix(core: &mut AudioCore<'static>, stats: &mut AudioStats, out: &mut [i16]) {
    let t0 = qpc();
    core.mix(out);
    let dt = qpc() - t0;
    if crate::record::active() {
        crate::record::audio(stats.rate, out);
    }
    stats.mix_ticks += dt;
    if dt > stats.mix_max_ticks {
        stats.mix_max_ticks = dt;
        stats.mix_max_frames = (out.len() / 2) as u32;
    }
    stats.frames_written += (out.len() / 2) as u64;
}

fn ds_fill(d: &mut DsOut, core: &mut AudioCore<'static>, stats: &mut AudioStats) {
    unsafe {
        let mut st = 0u32;
        if dsb_status(d.buf, &mut st) >= 0 && st & 2 != 0 {
            stats.lost += 1;
            if dsb_restore(d.buf) < 0 {
                return;
            }
            if d.started {
                dsb_play(d.buf, DSBPLAY_LOOPING);
            }
        }
        let (mut play, mut write) = (0u32, 0u32);
        if dsb_position(d.buf, &mut play, &mut write) < 0 {
            return;
        }
        let size = d.size;
        if d.started {
            // The first poll after Play only sets the reference (the cursor's position
            // before Play is not meaningful on every driver).
            if d.polls > 0 {
                let step = (play + size - d.last_play) % size;
                stats.max_play_step = stats.max_play_step.max(step);
                stats.frames_played += u64::from(step / 4);
            }
            d.polls += 1;
        } else {
            d.wpos = write;
        }
        d.last_play = play;
        stats.last_play = play;
        stats.last_write = write;
        let ahead_write = (write + size - play) % size; // the driver's own lead
        let lead = d.lead_min.max(ahead_write + (stats.rate / 25) * 4).min(size - 4096);
        stats.lead_bytes = lead;
        let queued = (d.wpos + size - play) % size;
        if d.started && queued < ahead_write {
            // We fell behind the write cursor: skip ahead (an audible gap).
            stats.underruns += 1;
            d.wpos = write;
        }
        let queued = (d.wpos + size - play) % size;
        if queued >= lead {
            return;
        }
        let n = (lead - queued) & !3;
        if n < (stats.rate / 50) * 4 {
            return; // < 20 ms: wait for a bigger slice (fewer Lock/Unlock round trips)
        }
        let (mut p1, mut n1, mut p2, mut n2) = (null_mut(), 0u32, null_mut(), 0u32);
        let mut hr = dsb_lock(d.buf, d.wpos, n, &mut p1, &mut n1, &mut p2, &mut n2);
        if hr == DSERR_BUFFERLOST {
            stats.lost += 1;
            dsb_restore(d.buf);
            hr = dsb_lock(d.buf, d.wpos, n, &mut p1, &mut n1, &mut p2, &mut n2);
        }
        if hr < 0 {
            return;
        }
        if !p1.is_null() && n1 > 0 {
            timed_mix(core, stats, core::slice::from_raw_parts_mut(p1 as *mut i16, n1 as usize / 2));
        }
        if !p2.is_null() && n2 > 0 {
            timed_mix(core, stats, core::slice::from_raw_parts_mut(p2 as *mut i16, n2 as usize / 2));
        }
        dsb_unlock(d.buf, p1, n1, p2, n2);
        d.wpos = (d.wpos + n1 + n2) % size;
        stats.fills += 1;
    }
}

fn wave_fill(w: &mut WaveOut, core: &mut AudioCore<'static>, stats: &mut AudioStats) {
    let mut free = 0;
    for _ in 0..w.hdrs.len() {
        let i = w.next;
        if w.hdrs[i].dwFlags & WHDR_DONE == 0 {
            break;
        }
        free += 1;
        if w.hdrs[i].dwUser != 0 {
            stats.frames_played += (w.data[i].len() / 2) as u64;
        }
        timed_mix(core, stats, &mut w.data[i]);
        let h = &mut w.hdrs[i];
        h.dwFlags &= !WHDR_DONE;
        h.dwUser = 1;
        unsafe { waveOutWrite(w.h, h, core::mem::size_of::<WAVEHDR>() as u32) };
        stats.fills += 1;
        w.next = (w.next + 1) % w.hdrs.len();
    }
    if free == w.hdrs.len() && stats.fills > w.hdrs.len() as u32 {
        stats.underruns += 1; // every buffer had drained
    }
}

/// One pass of the audio thread: feed the device, advance the music.
fn service(i: &mut Inner) {
    let now = qpc();
    let dt = now - i.last_qpc;
    i.last_qpc = now;
    match &mut i.out {
        Output::DSound(d) => ds_fill(d, &mut i.core, &mut i.stats),
        Output::Wave(w) => wave_fill(w, &mut i.core, &mut i.stats),
        Output::None => {}
    }
    if i.music_on && !i.midi.is_null() {
        let us = (dt as u64).saturating_mul(1_000_000) / i.stats.qpf as u64;
        let midi = i.midi;
        let (mut sent, mut errs) = (0u64, 0u32);
        i.core.music_poll(us, |m| {
            if unsafe { midiOutShortMsg(midi, m) } != 0 {
                errs += 1;
            }
            sent += 1;
        });
        i.stats.midi_sent += sent;
        i.stats.midi_errors += errs;
    }
    i.stats.service_passes += 1;
    // Shareware ADPCM: decode ~16 KB (about 8 ms on a P166) per pass until done.
    let bank = i.core.bank();
    if bank.pending() > 0 && bank.decode_some(16 * 1024) {
        i.stats.decode_passes = i.stats.service_passes;
    }
    warm_pages(i);
}

/// Registered sounds are borrowed from the memory-mapped PIG, so the first play of a
/// sound would otherwise page it in from disk inside the mixer. Touch the data a slice
/// per pass (64 KB, well under a millisecond once resident) so the whole bank is in
/// memory within a few hundred ms of start-up while the game keeps loading. Shareware
/// sounds are decoded into the heap at load and are already resident.
fn warm_pages(i: &mut Inner) {
    let Some((mut k, mut off)) = i.warm else { return };
    let bank = i.core.bank();
    let mut budget = 64 * 1024usize;
    let mut sum = 0u32;
    while budget > 0 && k < bank.len() {
        if !bank.is_borrowed(k) {
            k += 1;
            off = 0;
            continue;
        }
        let s = bank.samples(k);
        if off >= s.len() {
            k += 1;
            off = 0;
            continue;
        }
        let end = (off + budget).min(s.len());
        for b in s[off..end].iter().step_by(4096) {
            sum = sum.wrapping_add(u32::from(unsafe { core::ptr::read_volatile(b) }));
        }
        budget -= end - off;
        off = end;
    }
    i.stats.warm_sum = i.stats.warm_sum.wrapping_add(sum);
    i.warm = if k < bank.len() { Some((k, off)) } else { None };
    if i.warm.is_none() && i.stats.warm_passes == 0 {
        i.stats.warm_passes = i.stats.service_passes;
    }
}

unsafe extern "system" fn audio_thread(p: *mut c_void) -> u32 {
    let shared = &*(p as *const Shared);
    timeBeginPeriod(1);
    while !shared.quit.load(Ordering::Acquire) {
        shared.with(service);
        Sleep(5);
    }
    timeEndPeriod(1);
    0
}

// ------------------------------------------------------------------ /audiotest

pub(crate) fn map_file(path: &[u8]) -> Result<&'static [u8], u32> {
    unsafe {
        let h = CreateFileA(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, null_mut(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }
        let size = GetFileSize(h, null_mut()) as usize;
        let m = CreateFileMappingA(h, null_mut(), PAGE_READONLY, 0, 0, null());
        CloseHandle(h);
        if m.is_null() {
            return Err(GetLastError());
        }
        let p = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
        let e = GetLastError();
        CloseHandle(m);
        if p.is_null() {
            return Err(e);
        }
        Ok(core::slice::from_raw_parts(p as *const u8, size))
    }
}

unsafe extern "system" fn test_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcA(hwnd, msg, w, l)
}

fn pump() {
    unsafe {
        let mut msg: MSG = core::mem::zeroed();
        while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    }
}

/// Waits `ms` while pumping messages and calling `tick(elapsed_ms)` every ~20 ms.
fn wait(ms: u32, mut tick: impl FnMut(u32)) {
    let t0 = unsafe { GetTickCount() };
    loop {
        let el = unsafe { GetTickCount() }.wrapping_sub(t0);
        if el >= ms {
            break;
        }
        pump();
        tick(el);
        unsafe { Sleep(20) };
    }
}

fn sin_cos(a: f32) -> (f32, f32) {
    // Small-angle-free polynomial is overkill here: x87 FSIN/FCOS via f64 asm.
    let (mut s, mut c) = (a as f64, a as f64);
    unsafe {
        core::arch::asm!("fld qword ptr [{p}]", "fsin", "fstp qword ptr [{p}]", p = in(reg) &mut s as *mut f64);
        core::arch::asm!("fld qword ptr [{p}]", "fcos", "fstp qword ptr [{p}]", p = in(reg) &mut c as *mut f64);
    }
    (s as f32, c as f32)
}

fn us(ticks: i64, qpf: i64) -> f64 {
    ticks as f64 * 1_000_000.0 / qpf as f64
}

fn log_stats(a: &Audio, label: &str) {
    let s = a.stats();
    let (music_us, passes) = a.music_position();
    log!("  [{label}] written {} played {} frames, fills {}, underruns {}, lost {}, play/write {}/{} lead {} B (max step {}), midi {} sent ({} err), music {:.1} s (loops {}), mixer {:.0} us total",
        s.frames_written, s.frames_played, s.fills, s.underruns, s.lost, s.last_play, s.last_write, s.lead_bytes, s.max_play_step,
        s.midi_sent, s.midi_errors, music_us as f64 / 1e6, passes, us(s.mix_ticks, s.qpf));
}

/// `ASCENT95 /audiotest [/rate:11025] [/wave] [/nomusic]`: plays a few PIG sounds with
/// pan sweeps and a 3D fly-around, then 15 s of level 1's song; logs to RESULT.TXT.
pub fn run_test(cmdline: &[u8]) -> u32 {
    let cfg = AudioConfig::from_cmdline(cmdline);
    log!("Ascent95 /audiotest {} (DirectSound/waveOut + MIDI)", env!("CARGO_PKG_VERSION"));
    let v = unsafe { GetVersion() };
    log!("GetVersion={:#010x}: Windows {}.{} build {} ({})", v, v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0x7FFF,
        if v & 0x8000_0000 != 0 { "9x family" } else { "NT family" });
    log!("Options: rate={} dsound={} music={}", cfg.rate, cfg.dsound, cfg.music);
    let wd = crate::rt::start_watchdog(60);
    log!("Watchdog thread (60 s): {}", if wd { "started" } else { "FAILED to start" });
    crate::rt::flush_log();
    let mut pass: Vec<(&str, bool)> = Vec::new();

    let (wave, midi) = devices();
    log!("waveOut devices: {}: {:?}", wave.len(), wave);
    log!("midiOut devices: {}: {:?}", midi.len(), midi);

    let Some(dir) = crate::fly::find_data_dir(&crate::exe_dir()) else {
        log!("DESCENT.HOG/DESCENT.PIG not found next to the EXE: FAIL");
        pass.push(("data", false));
        crate::rt::WATCHDOG_DONE.store(true, Ordering::Release);
        return crate::finish(&pass);
    };
    let (hog, pig) = match (map_file(&crate::path_in(&dir, "DESCENT.HOG")), map_file(&crate::path_in(&dir, "DESCENT.PIG"))) {
        (Ok(h), Ok(p)) => (h, p),
        (h, p) => {
            log!("cannot map data: HOG {:?} PIG {:?}: FAIL", h.err(), p.err());
            pass.push(("data", false));
            crate::rt::WATCHDOG_DONE.store(true, Ordering::Release);
            return crate::finish(&pass);
        }
    };
    log!("DESCENT.HOG {} bytes, DESCENT.PIG {} bytes", hog.len(), pig.len());

    // A small window for DirectSound's cooperative level.
    let hwnd = unsafe {
        let hinst = GetModuleHandleA(null());
        let class = b"Ascent95Audio\0";
        let wc = WNDCLASSA {
            style: 0,
            lpfnWndProc: test_wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorA(null_mut(), IDC_ARROW as *const u8),
            hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassA(&wc);
        CreateWindowExA(0, class.as_ptr(), b"Ascent95 audio test\0".as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 320, 120, null_mut(), null_mut(), hinst, null_mut())
    };
    pump();

    let t_init = qpc();
    let audio = match Audio::new(hwnd, hog, pig, cfg) {
        Ok(a) => a,
        Err(e) => {
            log!("Audio::new: {e}: FAIL");
            pass.push(("init", false));
            crate::rt::WATCHDOG_DONE.store(true, Ordering::Release);
            return crate::finish(&pass);
        }
    };
    log!("Audio::new: {:.1} ms", us(qpc() - t_init, qpf()) / 1000.0);
    for l in &audio.report {
        log!("  {l}");
    }
    pass.push(("init", true));
    pass.push(("sound-device", audio.backend != "none"));
    crate::rt::flush_log();

    // The timer's own cost (Win95 reads the 8254 PIT for QPC), included in every mix timing.
    let tq = qpc();
    for _ in 0..100 {
        qpc();
    }
    let qpc_us = us(qpc() - tq, qpf()) / 101.0;
    log!("QueryPerformanceCounter: {} Hz, {:.1} us per call", qpf(), qpc_us);

    let t0 = qpc();
    // 1. One-shots: laser hard left, explosion hard right, then a centred one.
    let laser = audio.find("laser01").or_else(|| audio.find("laser03"));
    let boom = audio.find("explode1");
    log!("one-shots: laser {:?} left, explode1 {:?} right, sound #13 (Descent number) centre", laser, boom);
    if let Some(i) = laser {
        audio.play_index(i, 1.0, 0.0, false);
    }
    wait(700, |_| {});
    if let Some(i) = boom {
        audio.play_index(i, 1.0, 1.0, false);
    }
    wait(1200, |_| {});
    audio.play_event(&SoundEvent::ui(13));
    wait(600, |_| {});

    // 2. Pan sweep: a looping sound swept left -> right -> left over 3 s.
    let hum = audio.find("mtrl01").or_else(|| audio.find("explode1")).unwrap_or(0);
    let v = audio.play_index(hum, 0.8, 0.0, true);
    log!("pan sweep: PIG sound {} ({:?}) looping, 3 s", hum, v);
    wait(3000, |ms| {
        let p = ms as f32 / 1500.0;
        let pan = if p <= 1.0 { p } else { 2.0 - p };
        audio.shared.with(|i| i.core.mixer.set(v, 0.8, pan));
    });
    audio.stop(v);
    log_stats(&audio, "sweep");

    // 3. 3D: the same loop on a source circling the listener at 60 units; one turn in 3 s.
    audio.set_listener(Listener { pos: [0.0; 3], right: [1.0, 0.0, 0.0] });
    let v = audio.play_event(&SoundEvent { looped: true, volume: 0.9, ..SoundEvent::at(ascent_sound_or(&audio, hum), [0.0, 0.0, 60.0]) });
    log!("3D circle: voice {:?}", v);
    wait(3000, |ms| {
        let a = ms as f32 / 3000.0 * core::f32::consts::TAU;
        let (s, c) = sin_cos(a);
        audio.set_voice_pos(v, [60.0 * s, 0.0, 60.0 * c]);
        audio.update();
    });
    audio.stop(v);
    log_stats(&audio, "3D");
    // 3b. Worst case for the mixer: all MAX_VOICES voices looping for 2 s (and a 9th
    // sound, which must be dropped since looping voices are never stolen).
    let before = audio.stats();
    let n = audio.shared.with(|i| i.core.bank().len());
    let mut loops = Vec::new();
    for k in 0..ascent_audio::MAX_VOICES {
        loops.push(audio.play_index((k * 7) % n, 0.4, k as f32 / (ascent_audio::MAX_VOICES - 1) as f32, true));
    }
    let extra = audio.play_index(0, 1.0, 0.5, false);
    wait(2000, |_| {});
    for v in loops {
        audio.stop(v);
    }
    let after = audio.stats();
    let frames = (after.frames_written - before.frames_written).max(1) as f64;
    let fills = (after.fills - before.fills).max(1) as f64;
    let ms = us(after.mix_ticks - before.mix_ticks, after.qpf) / 1000.0;
    let secs = frames / after.rate as f64;
    log!("MIXER COST, {} voices: {:.2} ms CPU per second of {} Hz audio ({:.2}% CPU), {:.0} us per fill of {:.0} frames; 9th sound dropped: {}",
        ascent_audio::MAX_VOICES, ms / secs, after.rate, ms / secs / 10.0, us(after.mix_ticks - before.mix_ticks, after.qpf) / fills,
        frames / fills, extra.is_none());
    pass.push(("voice-cap", extra.is_none()));
    let (started, stolen, dropped, active) = audio.mixer_counters();
    log!("mixer: {} voices started, {} stolen, {} dropped, {} active", started, stolen, dropped, active);

    // 4. Music: level 1's song for 15 s.
    let music_ok = audio.music(1);
    let song = audio.shared.with(|i| i.songs.file(SongId::Level(1)).map(String::from));
    log!("music: level 1 song {:?}: {}", song, if music_ok { "playing" } else { "NOT started" });
    let mut next_log = 0;
    wait(15_000, |ms| {
        audio.update();
        if ms >= next_log {
            next_log += 5000;
            log_stats(&audio, "music");
            crate::rt::flush_log();
        }
    });
    audio.stop_music();
    let elapsed = us(qpc() - t0, qpf()) / 1e6;
    let s = audio.stats();
    log_stats(&audio, "end");
    audio.shutdown();
    unsafe { DestroyWindow(hwnd) };

    // ---- checks
    let played_s = s.frames_played as f64 / s.rate as f64;
    let ratio = played_s / elapsed;
    let flowing = audio_flowing(&s, elapsed);
    log!("device consumed {:.2} s of audio in {:.2} s wall ({:.1}%): {}", played_s, elapsed, ratio * 100.0, ok(flowing));
    pass.push(("audio-flowing", flowing));
    log!("audio thread: {} passes; sound data fully paged in by pass {} (~{} ms after start); shareware decode done by pass {} ({} decoded on demand)",
        s.service_passes, s.warm_passes, s.warm_passes * 5, s.decode_passes, s.decoded_on_demand);
    let few_underruns = s.underruns <= 3;
    log!("underruns: {}: {}", s.underruns, ok(few_underruns));
    pass.push(("underruns", few_underruns));
    let midi_ok = !cfg.music || (music_ok && s.midi_sent > 200 && s.midi_errors == 0);
    log!("music: {} MIDI messages, {} errors: {}", s.midi_sent, s.midi_errors, ok(midi_ok));
    pass.push(("music", midi_ok));

    // Mixer cost (the P166 budget question).
    let audio_s = s.frames_written as f64 / s.rate as f64;
    let mix_ms = us(s.mix_ticks, s.qpf) / 1000.0;
    let fills = s.fills.max(1) as f64;
    log!("MIXER COST: {:.1} ms CPU for {:.2} s of {} Hz stereo audio = {:.2} ms per second of audio ({:.2}% CPU); \
          avg {:.0} us per fill ({:.0} frames), worst {:.0} us ({} frames); avg {:.2} voices active",
        mix_ms, audio_s, s.rate, if audio_s > 0.0 { mix_ms / audio_s } else { 0.0 }, if audio_s > 0.0 { mix_ms / audio_s / 10.0 } else { 0.0 },
        us(s.mix_ticks, s.qpf) / fills, s.frames_written as f64 / fills, us(s.mix_max_ticks, s.qpf), s.mix_max_frames,
        s.voices_avg_x100 as f64 / 100.0);
    crate::rt::WATCHDOG_DONE.store(true, Ordering::Release);
    crate::finish(&pass)
}

/// The Descent sound number whose PIG sound is `index`, if any (so the 3D test goes
/// through `play_event`'s number lookup).
fn ascent_sound_or(a: &Audio, index: usize) -> u16 {
    a.shared.with(|i| {
        let b = i.core.bank();
        (0..ascent_audio::bank::MAX_SOUNDS).find(|&n| b.by_number(n) == Some(index)).unwrap_or(13) as u16
    })
}

fn audio_flowing(s: &AudioStats, elapsed: f64) -> bool {
    let played = s.frames_played as f64 / s.rate as f64;
    elapsed > 0.0 && played / elapsed > 0.85 && played / elapsed < 1.15
}

fn ok(b: bool) -> &'static str {
    if b { "OK" } else { "FAIL" }
}

// ------------------------------------------------------------------ /miditest

/// General MIDI program names (programs 1..=128).
const GM_NAMES: [&str; 128] = [
    "Acoustic Grand Piano", "Bright Acoustic Piano", "Electric Grand Piano", "Honky-tonk Piano", "Electric Piano 1", "Electric Piano 2", "Harpsichord", "Clavinet",
    "Celesta", "Glockenspiel", "Music Box", "Vibraphone", "Marimba", "Xylophone", "Tubular Bells", "Dulcimer",
    "Drawbar Organ", "Percussive Organ", "Rock Organ", "Church Organ", "Reed Organ", "Accordion", "Harmonica", "Tango Accordion",
    "Acoustic Guitar (nylon)", "Acoustic Guitar (steel)", "Electric Guitar (jazz)", "Electric Guitar (clean)", "Electric Guitar (muted)", "Overdriven Guitar", "Distortion Guitar", "Guitar Harmonics",
    "Acoustic Bass", "Electric Bass (finger)", "Electric Bass (pick)", "Fretless Bass", "Slap Bass 1", "Slap Bass 2", "Synth Bass 1", "Synth Bass 2",
    "Violin", "Viola", "Cello", "Contrabass", "Tremolo Strings", "Pizzicato Strings", "Orchestral Harp", "Timpani",
    "String Ensemble 1", "String Ensemble 2", "Synth Strings 1", "Synth Strings 2", "Choir Aahs", "Voice Oohs", "Synth Voice", "Orchestra Hit",
    "Trumpet", "Trombone", "Tuba", "Muted Trumpet", "French Horn", "Brass Section", "Synth Brass 1", "Synth Brass 2",
    "Soprano Sax", "Alto Sax", "Tenor Sax", "Baritone Sax", "Oboe", "English Horn", "Bassoon", "Clarinet",
    "Piccolo", "Flute", "Recorder", "Pan Flute", "Blown Bottle", "Shakuhachi", "Whistle", "Ocarina",
    "Lead 1 (square)", "Lead 2 (sawtooth)", "Lead 3 (calliope)", "Lead 4 (chiff)", "Lead 5 (charang)", "Lead 6 (voice)", "Lead 7 (fifths)", "Lead 8 (bass + lead)",
    "Pad 1 (new age)", "Pad 2 (warm)", "Pad 3 (polysynth)", "Pad 4 (choir)", "Pad 5 (bowed)", "Pad 6 (metallic)", "Pad 7 (halo)", "Pad 8 (sweep)",
    "FX 1 (rain)", "FX 2 (soundtrack)", "FX 3 (crystal)", "FX 4 (atmosphere)", "FX 5 (brightness)", "FX 6 (goblins)", "FX 7 (echoes)", "FX 8 (sci-fi)",
    "Sitar", "Banjo", "Shamisen", "Koto", "Kalimba", "Bagpipe", "Fiddle", "Shanai",
    "Tinkle Bell", "Agogo", "Steel Drums", "Woodblock", "Taiko Drum", "Melodic Tom", "Synth Drum", "Reverse Cymbal",
    "Guitar Fret Noise", "Breath Noise", "Seashore", "Bird Tweet", "Telephone Ring", "Helicopter", "Applause", "Gunshot",
];

/// General MIDI percussion names (channel 10, notes 35..=81).
const GM_DRUMS: [&str; 47] = [
    "Acoustic Bass Drum", "Bass Drum 1", "Side Stick", "Acoustic Snare", "Hand Clap", "Electric Snare", "Low Floor Tom", "Closed Hi-Hat",
    "High Floor Tom", "Pedal Hi-Hat", "Low Tom", "Open Hi-Hat", "Low-Mid Tom", "Hi-Mid Tom", "Crash Cymbal 1", "High Tom",
    "Ride Cymbal 1", "Chinese Cymbal", "Ride Bell", "Tambourine", "Splash Cymbal", "Cowbell", "Crash Cymbal 2", "Vibraslap",
    "Ride Cymbal 2", "Hi Bongo", "Low Bongo", "Mute Hi Conga", "Open Hi Conga", "Low Conga", "High Timbale", "Low Timbale",
    "High Agogo", "Low Agogo", "Cabasa", "Maracas", "Short Whistle", "Long Whistle", "Short Guiro", "Long Guiro",
    "Claves", "Hi Wood Block", "Low Wood Block", "Mute Cuica", "Open Cuica", "Mute Triangle", "Open Triangle",
];

#[link(name = "gdi32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    #[allow(clippy::too_many_arguments)]
    fn CreateFontA(h: i32, w: i32, esc: i32, orient: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out_prec: u32, clip_prec: u32, quality: u32, pitch: u32, face: *const u8) -> *mut c_void;
    fn SelectObject(hdc: HDC, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> BOOL;
}

/// One sound the test plays: a melodic program (0-based) or a channel-10 drum note.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    Program(u8),
    Drum(u8),
}

/// `ASCENT95 /miditest`: plays, one at a time, every General MIDI instrument Descent's
/// songs use (the title song's first, then the rest, then every drum sound), with its
/// number and name full screen and its start time in RESULT.TXT, so a listener can say
/// which ones the synth leaves silent (Carc's NV1: the title song "plays half the
/// notes", the level songs are fine). Esc stops.
pub fn run_miditest(_cmdline: &[u8]) -> u32 {
    log!("Ascent95 /miditest {} (which General MIDI instruments the synth plays)", env!("CARGO_PKG_VERSION"));
    let mut pass: Vec<(&str, bool)> = Vec::new();
    let (_, midi) = devices();
    log!("midiOut devices: {}: {:?}", midi.len(), midi);
    let Some(dir) = crate::fly::find_data_dir(&crate::exe_dir()) else {
        log!("DESCENT.HOG not found: FAIL");
        pass.push(("data", false));
        return crate::finish(&pass);
    };
    let Some(hog) = map_file(&crate::path_in(&dir, "DESCENT.HOG")).ok().and_then(|d| Hog::parse(d).ok()) else {
        log!("cannot read DESCENT.HOG: FAIL");
        pass.push(("data", false));
        return crate::finish(&pass);
    };

    // What the songs use, in order of first use, the title song first.
    let songs = SongList::from_hog(&hog);
    let mut probes: Vec<(Probe, String)> = Vec::new();
    let mut drums: Vec<(u8, String)> = Vec::new();
    for name in songs.fixed.iter().chain(songs.levels.iter()) {
        let Some(song) = hog.get(name).and_then(|d| ascent_audio::hmp::Hmp::parse(d).and_then(|h| h.song()).ok()) else { continue };
        for e in &song.events {
            let (kind, ch) = (e.status & 0xF0, e.status & 15);
            let p = match (kind, ch) {
                (0xC0, c) if c != 9 => Probe::Program(e.data1 & 0x7F),
                (0x90, 9) if e.data2 > 0 => {
                    if !drums.iter().any(|d| d.0 == e.data1) {
                        drums.push((e.data1, name.clone()));
                    }
                    continue;
                }
                _ => continue,
            };
            match probes.iter_mut().find(|q| q.0 == p) {
                Some(q) if !q.1.contains(name.as_str()) => {
                    q.1.push_str(", ");
                    q.1.push_str(name);
                }
                Some(_) => {}
                None => probes.push((p, name.clone())),
            }
        }
    }
    drums.sort_by_key(|d| d.0);
    probes.extend(drums.into_iter().map(|(n, s)| (Probe::Drum(n), s)));
    log!("{} sounds to play ({} first)", probes.len(), songs.fixed.first().map_or("", |s| s.as_str()));
    crate::rt::start_watchdog(probes.len() as u32 * 3 + 30);

    let mut h: HANDLE = null_mut();
    let r = unsafe { midiOutOpen(&mut h, MIDI_MAPPER, 0, 0, 0) };
    log!("midiOutOpen(MIDI_MAPPER): {}", if r == 0 { String::from("OK") } else { alloc::format!("error {r}") });
    if r != 0 {
        pass.push(("midi-open", false));
        crate::rt::WATCHDOG_DONE.store(true, Ordering::Release);
        return crate::finish(&pass);
    }
    pass.push(("midi-open", true));
    crate::rt::flush_log();

    let (sw, sh) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    let hwnd = unsafe {
        let hinst = GetModuleHandleA(null());
        let class = b"Ascent95MidiTest\0";
        let wc = WNDCLASSA {
            style: 0,
            lpfnWndProc: test_wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorA(null_mut(), IDC_ARROW as *const u8),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassA(&wc);
        CreateWindowExA(0, class.as_ptr(), b"Ascent95 MIDI test\0".as_ptr(), WS_POPUP | WS_VISIBLE, 0, 0, sw, sh, null_mut(), null_mut(), hinst, null_mut())
    };
    pump();
    let big = unsafe { CreateFontA(sh / 9, 0, 0, 0, 700, 0, 0, 0, 0, 0, 0, 0, 0, b"Arial\0".as_ptr()) };
    let small = unsafe { CreateFontA(sh / 22, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, b"Arial\0".as_ptr()) };
    // Opaque black behind each line, padded so it covers the previous one.
    let show = |lines: &[(&str, bool)]| unsafe {
        let dc = GetDC(hwnd);
        SetBkColor(dc, 0);
        let mut y = sh / 8;
        for &(s, large) in lines {
            let old = SelectObject(dc, if large { big } else { small });
            SetTextColor(dc, if large { 0x00FF_FFFF } else { 0x0080_FF80 });
            let mut t = String::from(s);
            t.extend(core::iter::repeat(' ').take(80));
            TextOutA(dc, sw / 16, y, t.as_ptr(), t.len() as i32);
            SelectObject(dc, old);
            y += if large { sh / 7 } else { sh / 14 };
        }
        ReleaseDC(hwnd, dc);
    };
    let msg = |m: u32| unsafe { midiOutShortMsg(h, m) };
    let mut errors = 0u32;

    show(&[("MIDI test", true), ("Each of Descent's instruments plays in turn.", false), ("Say which numbers are SILENT. Esc stops.", false)]);
    wait(4000, |_| {});
    let t0 = qpc();
    let n = probes.len();
    let mut stopped = false;
    for (k, (p, used)) in probes.iter().enumerate() {
        if crate::fly::key(0x1B) {
            stopped = true;
            break;
        }
        let at = us(qpc() - t0, qpf()) / 1e6;
        let (title, ch, notes): (String, u32, [u8; 4]) = match *p {
            Probe::Program(pg) => (alloc::format!("{}/{}  GM {}: {}", k + 1, n, u32::from(pg) + 1, GM_NAMES[usize::from(pg)]), 0, [48, 55, 60, 64]),
            Probe::Drum(d) => {
                let name = d.checked_sub(35).and_then(|i| GM_DRUMS.get(usize::from(i))).copied().unwrap_or("(not a GM drum)");
                (alloc::format!("{}/{}  drum {}: {}", k + 1, n, d, name), 9, [d; 4])
            }
        };
        log!("  [{:6.1}s] {}  (used by {})", at, title, used);
        crate::rt::flush_log();
        show(&[(&title, true), (&alloc::format!("used by {}", used), false), ("", false)]);
        if let Probe::Program(pg) = *p {
            errors += (msg(0xC0 | ch | u32::from(pg) << 8) != 0) as u32;
        }
        // Four notes up (a melodic instrument) or four hits (a drum), then a held chord.
        for &note in &notes {
            errors += (msg(0x90 | ch | u32::from(note) << 8 | 110 << 16) != 0) as u32;
            wait(330, |_| {});
            if ch == 9 {
                errors += (msg(0x80 | ch | u32::from(note) << 8) != 0) as u32;
            }
        }
        wait(700, |_| {});
        for &note in &notes {
            errors += (msg(0x80 | ch | u32::from(note) << 8) != 0) as u32;
        }
        wait(500, |_| {});
    }
    unsafe {
        midiOutReset(h);
        midiOutClose(h);
        DeleteObject(big);
        DeleteObject(small);
        DestroyWindow(hwnd);
    }
    log!("{} of {} played{}; midiOutShortMsg errors: {}", if stopped { "stopped early:" } else { "all" }, n, if stopped { " (Esc)" } else { "" }, errors);
    pass.push(("midi-messages", errors == 0));
    crate::rt::WATCHDOG_DONE.store(true, Ordering::Release);
    crate::finish(&pass)
}
