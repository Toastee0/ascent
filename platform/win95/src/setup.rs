//! `ASCENT95 /setup`: the hardware setup window, like Descent's SETUP program. A plain
//! Win95 window of standard controls (no resource compiler: CreateWindowEx for each
//! STATIC, COMBOBOX and BUTTON, in DEFAULT_GUI_FONT, i.e. 8-pt MS Sans Serif on Win95):
//! display device (the Direct3D devices DirectDraw actually enumerates, the NV1 HAL
//! marked), resolution (DirectDraw's 16-bit modes), sound effects (DirectSound devices,
//! waveOut, none), music (MIDI mapper, each MIDI out device, none), sample rate, and the
//! cockpit / briefing / joystick / invert-pitch options. "Test sound" plays a Descent sound
//! (and a few seconds of music) through the chosen devices; "Save" writes ASCENT.CFG,
//! "Save and play" writes it and starts the game.
//!
//! Enumeration creates DirectDraw and Direct3D without a cooperative level or mode
//! switch, then releases them before the window opens.
//!
//! Automation (for the emulator): `/auto:save`, `/auto:play` or `/auto:cancel` presses
//! "Test sound" after 2 s (not with `/notest`), opens the display list after 5 s with
//! `/drop` (for a screenshot) and presses the button after `/secs:N` s (default 20), logging to
//! RESULT.TXT. `/auto:play` then runs `/play` with the same command line (so `/secs:N`
//! makes that an automated run too).

use crate::audio::{Audio, AudioConfig};
use crate::config::{self, Config, Display, Music, Sound};
use crate::dx::*;
use crate::gfx_d3d::*;
use crate::win32::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "user32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn SendMessageA(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
    fn GetMessageA(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> BOOL;
    fn IsDialogMessageA(hwnd: HWND, msg: *mut MSG) -> BOOL;
    fn SetTimer(hwnd: HWND, id: usize, ms: u32, func: *const c_void) -> usize;
    fn KillTimer(hwnd: HWND, id: usize) -> BOOL;
}

#[link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    fn Module32First(snap: HANDLE, me: *mut MODULEENTRY32) -> BOOL;
    fn Module32Next(snap: HANDLE, me: *mut MODULEENTRY32) -> BOOL;
    fn Process32First(snap: HANDLE, pe: *mut PROCESSENTRY32) -> BOOL;
    fn Process32Next(snap: HANDLE, pe: *mut PROCESSENTRY32) -> BOOL;
}

#[repr(C)]
struct PROCESSENTRY32 {
    size: u32,
    usage: u32,
    process_id: u32,
    default_heap_id: usize,
    module_id: u32,
    threads: u32,
    parent_id: u32,
    pri_class_base: i32,
    flags: u32,
    exe: [u8; 260],
}
const _: () = assert!(core::mem::size_of::<PROCESSENTRY32>() == 296);
const TH32CS_SNAPPROCESS: u32 = 2;

#[repr(C)]
struct MODULEENTRY32 {
    size: u32,
    module_id: u32,
    process_id: u32,
    glbl_usage: u32,
    proc_usage: u32,
    base: *mut u8,
    base_size: u32,
    module: HMODULE,
    name: [u8; 256],
    path: [u8; 260],
}
const _: () = assert!(core::mem::size_of::<MODULEENTRY32>() == 548);
const TH32CS_SNAPMODULE: u32 = 8;

#[link(name = "gdi32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn GetStockObject(index: i32) -> HGDIOBJ;
}

const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_EX_DLGMODALFRAME: u32 = 0x1;
const CBS_DROPDOWNLIST: u32 = 3;
const BS_DEFPUSHBUTTON: u32 = 1;
const BS_AUTOCHECKBOX: u32 = 3;
const BS_GROUPBOX: u32 = 7;
const SS_LEFT: u32 = 0;
const WM_SETFONT: u32 = 0x0030;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CBN_SELCHANGE: u32 = 1;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const DEFAULT_GUI_FONT: i32 = 17;
const COLOR_BTNFACE: usize = 15;

// Control IDs. IDOK / IDCANCEL are what IsDialogMessage sends for Enter / Esc.
const ID_PLAY: usize = 1;
const ID_CANCEL: usize = 2;
const ID_SAVE: usize = 10;
const ID_TEST: usize = 11;
const ID_DISPLAY: usize = 20;
const ID_RES: usize = 21;
const ID_SOUND: usize = 22;
const ID_MUSIC: usize = 23;
const ID_RATE: usize = 24;
const ID_COCKPIT: usize = 30;
const ID_BRIEF: usize = 31;
const ID_JOY: usize = 32;
const ID_INVERT: usize = 33;
const ID_MOUSE: usize = 34;
const ID_STATUS: usize = 40;

const TIMER_AUTO_TEST: usize = 1;
const TIMER_AUTO_END: usize = 2;
const TIMER_MUSIC_OFF: usize = 3;
const TIMER_AUTO_DROP: usize = 4;
const CB_SHOWDROPDOWN: u32 = 0x014F;

/// What the player chose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Cancel,
    Save,
    Play,
}

/// A Direct3D device as listed: (GUID, D3D name, combo text).
struct DisplayItem {
    guid: [u8; 16],
    name: String,
    label: String,
}

struct State {
    hwnd: HWND,
    status: HWND,
    combos: [HWND; 5], // display, resolution, sound, music, rate
    checks: [HWND; 5], // cockpit, briefings, joystick, invert pitch, mouse
    displays: Vec<DisplayItem>,
    modes: Vec<(u32, u32)>,
    sounds: Vec<Sound>,
    musics: Vec<Music>,
    rates: Vec<u32>,
    /// The loaded (or default) config: keeps `bits` and anything the window doesn't show.
    base: Config,
    outcome: Outcome,
    audio: Option<(Audio, AudioConfig)>,
    data: Option<(&'static [u8], &'static [u8])>,
    auto: Option<Outcome>,
}

static mut STATE: Option<State> = None;

#[allow(static_mut_refs)]
fn state() -> &'static mut State {
    unsafe { STATE.as_mut().expect("setup state") }
}

fn z(s: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend(s.bytes().filter(|&b| b != 0));
    v.push(0);
    v
}

// ------------------------------------------------------------------ enumeration

unsafe extern "system" fn mode_cb(sd: *mut DDSURFACEDESC, ctx: *mut c_void) -> HRESULT {
    let v = &mut *(ctx as *mut Vec<(u32, u32)>);
    if !sd.is_null() {
        let s = &*sd;
        if s.pf.bit_count == 16 && (320..=1600).contains(&s.width) && !v.contains(&(s.width, s.height)) {
            v.push((s.width, s.height));
        }
    }
    DDENUMRET_OK
}

fn cut(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

/// The modules loaded in process `pid` (0 = this one), by Toolhelp32 (which Win95 has).
fn loaded_modules(pid: u32) -> Vec<String> {
    let mut v = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return v;
        }
        let mut me: MODULEENTRY32 = core::mem::zeroed();
        me.size = core::mem::size_of::<MODULEENTRY32>() as u32;
        let mut ok = Module32First(snap, &mut me);
        while ok != 0 {
            v.push(cut(&me.name));
            ok = Module32Next(snap, &mut me);
        }
        CloseHandle(snap);
    }
    v
}

/// The processes that have the NV1's DirectDraw/Direct3D HAL (the Diamond 2.30 driver's
/// NVDD32.DLL) loaded. Win95's DirectDraw loads a display driver's 32-bit HAL into DDHELP.EXE,
/// not into the application, so every process is looked at.
pub(crate) fn nv1_hal_hosts() -> Vec<String> {
    let mut hosts = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return hosts;
        }
        let mut pe: PROCESSENTRY32 = core::mem::zeroed();
        pe.size = core::mem::size_of::<PROCESSENTRY32>() as u32;
        let mut ok = Process32First(snap, &mut pe);
        while ok != 0 {
            if loaded_modules(pe.process_id).iter().any(|m| m.eq_ignore_ascii_case("NVDD32.DLL")) {
                let exe = cut(&pe.exe);
                hosts.push(String::from(exe.rsplit(['\\', '/']).next().unwrap_or(&exe)));
            }
            ok = Process32Next(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    hosts
}

/// The Direct3D devices (Ramp and devices that can't render 16/32 bpp left out) and the
/// 16-bit display modes, without touching the display mode.
fn enumerate_display(notes: &mut Vec<String>) -> (Vec<DeviceInfo>, Vec<(u32, u32)>, bool) {
    let mut devs = Vec::new();
    let mut modes = Vec::new();
    let Some(ddraw) = load_ddraw() else {
        notes.push(String::from("DirectX is not installed: install DirectX 5."));
        return (devs, modes, false);
    };
    let Some(create) = ddraw.create else { return (devs, modes, false) };
    let mut dd1: *mut IUnknown = null_mut();
    let mut dd: *mut IDirectDraw2 = null_mut();
    let mut d3d: *mut IDirect3D2 = null_mut();
    let mut nv1 = false;
    unsafe {
        if chk("DirectDrawCreate(NULL)", create(null_mut(), &mut dd1, null_mut())) && chk("QueryInterface(IDirectDraw2)", query_interface(dd1, &IID_IDirectDraw2, &mut dd)) {
            let hr = com!(dd, EnumDisplayModes(0, null_mut(), &mut modes as *mut _ as *mut c_void, mode_cb));
            chk("EnumDisplayModes", hr);
            if chk("QueryInterface(IDirect3D2) [needs DirectX 5+]", query_interface(dd1, &IID_IDirect3D2, &mut d3d)) {
                devs = enum_devices_d3d2(d3d);
                let hosts = nv1_hal_hosts();
                log!("  NV1 HAL (NVDD32.DLL) loaded in: {}", if hosts.is_empty() { String::from("no process") } else { hosts.join(", ") });
                nv1 = !hosts.is_empty();
            } else {
                notes.push(String::from("Direct3D (DirectX 5) is not available."));
            }
        } else {
            notes.push(String::from("DirectDraw could not start."));
        }
        release(&mut d3d);
        release(&mut dd);
        release(&mut dd1);
    }
    for d in &devs {
        log!("  Direct3D device {} \"{}\" ({}) {} hardware={} 16/32 bpp={}", d.kind.name(), d.name, d.desc, d.guid, d.is_hardware(),
            d.caps().device_render_bit_depth & (DDBD_16 | DDBD_32) != 0);
    }
    devs.retain(|d| d.kind != DevKind::Ramp && d.caps().device_render_bit_depth & (DDBD_16 | DDBD_32) != 0);
    modes.sort_by_key(|m| (m.0, m.1));
    log!("  16-bit display modes: {:?}", modes);
    (devs, modes, nv1)
}

fn display_label(d: &DeviceInfo, nv1: bool) -> String {
    match d.kind {
        DevKind::Hal if nv1 || d.mentions_nv() => alloc::format!("{}: NVIDIA NV1 hardware  [NV1]", d.name),
        DevKind::Hal => alloc::format!("{} (hardware)", d.name),
        _ => alloc::format!("{} (software)", d.name),
    }
}

// ------------------------------------------------------------------ window

unsafe fn control(parent: HWND, font: HGDIOBJ, class: &[u8], text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize) -> HWND {
    let t = z(text);
    let hwnd = CreateWindowExA(0, class.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, x, y, w, h, parent, id as HMENU, GetModuleHandleA(null()), null_mut());
    SendMessageA(hwnd, WM_SETFONT, font as WPARAM, 0);
    hwnd
}

unsafe fn combo_fill(c: HWND, items: &[String], sel: usize) {
    for it in items {
        let t = z(it);
        SendMessageA(c, CB_ADDSTRING, 0, t.as_ptr() as LPARAM);
    }
    SendMessageA(c, CB_SETCURSEL, sel, 0);
}

fn combo_sel(c: HWND) -> usize {
    let r = unsafe { SendMessageA(c, CB_GETCURSEL, 0, 0) };
    if r < 0 { 0 } else { r as usize }
}

fn checked(c: HWND) -> bool {
    unsafe { SendMessageA(c, BM_GETCHECK, 0, 0) == 1 }
}

fn set_status(text: &str) {
    let t = z(text);
    unsafe { SetWindowTextA(state().status, t.as_ptr()) };
}

/// The window's choices as a config (keeping what it doesn't show from the loaded one).
fn current_config() -> Config {
    let s = state();
    let mut c = s.base.clone();
    let d = combo_sel(s.combos[0]);
    c.display = match d.checked_sub(1).and_then(|i| s.displays.get(i)) {
        Some(it) => Display::Device { guid: it.guid, name: it.name.clone() },
        None => Display::Auto,
    };
    if let Some(&(w, h)) = s.modes.get(combo_sel(s.combos[1])) {
        c.width = w;
        c.height = h;
    }
    c.sound = s.sounds.get(combo_sel(s.combos[2])).cloned().unwrap_or(Sound::Default);
    c.music = s.musics.get(combo_sel(s.combos[3])).cloned().unwrap_or(Music::Mapper);
    c.rate = s.rates.get(combo_sel(s.combos[4])).copied().unwrap_or(22050);
    c.cockpit = checked(s.checks[0]);
    c.briefings = checked(s.checks[1]);
    c.joystick = checked(s.checks[2]);
    c.invert_pitch = checked(s.checks[3]);
    c.controls.mouse = checked(s.checks[4]);
    c
}

fn stop_test_audio() {
    if let Some((a, _)) = state().audio.take() {
        a.shutdown();
    }
}

/// "Test sound": opens the chosen devices (reusing them while the choice is unchanged),
/// plays a Descent sound and five seconds of the briefing music.
fn test_sound() {
    let c = current_config();
    if c.sound == Sound::None && c.music == Music::None {
        set_status("Sound effects and music are both off.");
        log!("Test sound: everything off");
        return;
    }
    let s = state();
    if s.data.is_none() {
        let dir = crate::fly::find_data_dir(&crate::exe_dir());
        let mapped = dir.and_then(|d| crate::audio::map_file(&crate::path_in(&d, "DESCENT.HOG")).ok().zip(crate::audio::map_file(&crate::path_in(&d, "DESCENT.PIG")).ok()));
        if mapped.is_none() {
            set_status("Test sound needs DESCENT.HOG and DESCENT.PIG next to ASCENT95.EXE.");
            log!("Test sound: no game data");
            return;
        }
        s.data = mapped;
    }
    let (hog, pig) = s.data.unwrap();
    let ac = config::audio_config(&c, b"");
    if s.audio.as_ref().map_or(true, |(_, prev)| *prev != ac) {
        stop_test_audio();
        set_status("Opening the sound devices...");
        match Audio::new(s.hwnd, hog, pig, ac) {
            Ok(a) => {
                log!("Test sound: {:?}", ac);
                for l in &a.report {
                    log!("  audio: {}", l);
                }
                s.audio = Some((a, ac));
            }
            Err(e) => {
                log!("Test sound: {}", e);
                set_status(&alloc::format!("Sound failed: {}", e));
                return;
            }
        }
    }
    let Some((a, _)) = s.audio.as_ref() else { return };
    let sfx = a.find("explode1").or_else(|| a.find("laser01"));
    if let Some(i) = sfx.filter(|_| c.sound != Sound::None) {
        a.play_index(i, 1.0, 0.5, false);
    }
    let music = c.music != Music::None && a.music_song(ascent_audio::SongId::Briefing);
    unsafe { SetTimer(s.hwnd, TIMER_MUSIC_OFF, 5000, null()) };
    let sound = if c.sound == Sound::None { String::from("no sound effects") } else { alloc::format!("sound: {}", a.backend) };
    let text = alloc::format!("Playing: {}; music {}.", sound, if music { "playing" } else if c.music == Music::None { "off" } else { "not available" });
    log!("Test sound: sound {:?} played, {}", sfx, text);
    set_status(&text);
    crate::rt::flush_log();
}

fn finish(outcome: Outcome) {
    let s = state();
    if outcome != Outcome::Cancel {
        let c = current_config();
        let ok = config::save(&c);
        log!("Setup: {:?}: ASCENT.CFG {}: {}", outcome, if ok { "written" } else { "write FAILED" }, c.summary());
        if !ok {
            set_status("Could not write ASCENT.CFG (read-only folder?).");
            if s.auto.is_none() {
                return;
            }
        }
    } else {
        log!("Setup: cancelled, ASCENT.CFG not written");
    }
    s.outcome = outcome;
    unsafe { DestroyWindow(s.hwnd) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    #[allow(static_mut_refs)]
    if STATE.is_none() {
        // Still building the controls.
        return DefWindowProcA(hwnd, msg, w, l);
    }
    match msg {
        WM_COMMAND => {
            let id = w & 0xFFFF;
            let code = (w >> 16) as u32 & 0xFFFF;
            match id {
                ID_PLAY => finish(Outcome::Play),
                ID_SAVE => finish(Outcome::Save),
                ID_CANCEL => finish(Outcome::Cancel),
                ID_TEST => test_sound(),
                ID_SOUND | ID_MUSIC | ID_RATE if code == CBN_SELCHANGE => {
                    stop_test_audio();
                    set_status("");
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            KillTimer(hwnd, w);
            match w {
                TIMER_AUTO_TEST => test_sound(),
                TIMER_AUTO_END => {
                    let o = state().auto.unwrap_or(Outcome::Cancel);
                    log!("Setup automation: pressing {:?}", o);
                    finish(o);
                }
                TIMER_AUTO_DROP => {
                    SendMessageA(state().combos[0], CB_SHOWDROPDOWN, 1, 0);
                }
                TIMER_MUSIC_OFF => {
                    if let Some((a, _)) = state().audio.as_ref() {
                        a.stop_music();
                    }
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            finish(Outcome::Cancel);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcA(hwnd, msg, w, l),
    }
}

// ------------------------------------------------------------------ run

/// `/auto:...` (what to press), `/secs:N` (when), `/notest` (no "Test sound" first),
/// `/drop` (open the display list, for a screenshot).
fn auto_option(cmdline: &[u8]) -> (Option<Outcome>, u32, bool, bool) {
    let s = core::str::from_utf8(crate::fly::args_of(cmdline)).unwrap_or("");
    let (mut auto, mut secs, mut test, mut drop) = (None, 20, true, false);
    for t in s.split([' ', '\t']).map(|t| t.trim_start_matches(['/', '-']).to_ascii_lowercase()) {
        match t.as_str() {
            "auto:save" => auto = Some(Outcome::Save),
            "auto:play" => auto = Some(Outcome::Play),
            "auto:cancel" => auto = Some(Outcome::Cancel),
            "notest" => test = false,
            "drop" => drop = true,
            _ => {
                if let Some(n) = t.strip_prefix("secs:") {
                    secs = n.parse::<u32>().unwrap_or(20).clamp(3, 600);
                }
            }
        }
    }
    (auto, secs, test, drop)
}

/// Shows the setup window; returns what the player pressed (ASCENT.CFG is written for
/// Save and Save-and-play).
pub fn run(cmdline: &[u8]) -> Outcome {
    let (auto, secs, auto_test, auto_drop) = auto_option(cmdline);
    if auto.is_some() {
        unsafe { crate::rt::TEST_MODE = true };
        // Generous: an `/auto:play` run goes on into the game, which has its own watchdog.
        let wd = crate::rt::start_watchdog(secs * 2 + 300);
        log!("Setup automation {:?} after {} s; watchdog: {}", auto, secs, if wd { "started" } else { "FAILED" });
    }
    log!("Ascent95 /setup {}", env!("CARGO_PKG_VERSION"));
    let v = unsafe { GetVersion() };
    log!("GetVersion={:#010x}: Windows {}.{} build {}", v, v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0x7FFF);
    let (base, lines) = config::load();
    for l in &lines {
        log!("{}", l);
    }
    crate::rt::flush_log();

    // ---- what this machine has
    let mut notes: Vec<String> = Vec::new();
    let (devs, mut modes, nv1) = enumerate_display(&mut notes);
    let ds = crate::audio::ds_devices();
    for (i, (g, n)) in ds.iter().enumerate() {
        log!("  DirectSound device {}: {} {}", i, n, g.map_or(String::from("(primary)"), |g| config::guid_text(&g)));
    }
    let (_, midi) = crate::audio::devices();
    for (i, m) in midi.iter().enumerate() {
        log!("  MIDI out {}: {}", i, m);
    }
    crate::rt::flush_log();

    // ---- combo contents and the current choices
    let displays: Vec<DisplayItem> = devs.iter().map(|d| DisplayItem { guid: config::guid_bytes(&d.guid), name: d.name.clone(), label: display_label(d, nv1) }).collect();
    let mut display_labels = alloc::vec![String::from("Automatic (best available)")];
    display_labels.extend(displays.iter().map(|d| d.label.clone()));
    let dlist: Vec<([u8; 16], &str)> = displays.iter().map(|d| (d.guid, d.name.as_str())).collect();
    let (dsel, dnote) = base.find_display(&dlist);
    notes.extend(dnote);
    let dsel = dsel.map_or(0, |i| i + 1);

    if modes.is_empty() {
        modes = alloc::vec![(320, 200), (320, 240), (640, 400), (640, 480)];
    }
    if !modes.contains(&(base.width, base.height)) {
        modes.push((base.width, base.height));
    }
    let res_labels: Vec<String> = modes.iter().map(|&(w, h)| alloc::format!("{} x {}{}", w, h, if (w, h) == (640, 480) { "  (recommended)" } else { "" })).collect();
    let rsel = modes.iter().position(|&m| m == (base.width, base.height)).unwrap_or(0);

    let mut sounds = alloc::vec![Sound::Default];
    let mut sound_labels = alloc::vec![String::from("Windows default sound device")];
    for (g, n) in &ds {
        if let Some(g) = g {
            sounds.push(Sound::DirectSound { guid: *g, name: n.clone() });
            sound_labels.push(alloc::format!("{} (DirectSound)", n));
        }
    }
    sounds.push(Sound::WaveOut);
    sound_labels.push(String::from("Windows wave out (no DirectSound)"));
    sounds.push(Sound::None);
    sound_labels.push(String::from("No sound effects"));
    let dsl: Vec<(Option<[u8; 16]>, &str)> = ds.iter().map(|d| (d.0, d.1.as_str())).collect();
    let (sc, snote) = base.find_sound(&dsl);
    notes.extend(snote);
    let ssel = match sc {
        config::SoundChoice::Default => 0,
        config::SoundChoice::DirectSound(i) => sounds.iter().position(|s| matches!(s, Sound::DirectSound { guid, .. } if Some(*guid) == ds[i].0)).unwrap_or(0),
        config::SoundChoice::WaveOut => sounds.len() - 2,
        config::SoundChoice::None => sounds.len() - 1,
    };

    let mut musics = alloc::vec![Music::Mapper];
    let mut music_labels = alloc::vec![String::from("MIDI mapper (Windows default)")];
    for (i, m) in midi.iter().enumerate() {
        musics.push(Music::Device { index: i as u32, name: m.clone() });
        music_labels.push(m.clone());
    }
    musics.push(Music::None);
    music_labels.push(String::from("No music"));
    let ml: Vec<&str> = midi.iter().map(|s| s.as_str()).collect();
    let (mc, mnote) = base.find_music(&ml);
    notes.extend(mnote);
    let msel = match mc {
        config::MusicChoice::Mapper => 0,
        config::MusicChoice::Device(i) => i as usize + 1,
        config::MusicChoice::None => musics.len() - 1,
    };

    let mut rates = alloc::vec![22050u32, 11025];
    if !rates.contains(&base.rate) {
        rates.push(base.rate);
    }
    let rate_labels: Vec<String> = rates.iter().map(|&r| alloc::format!("{} Hz{}", r, match r { 22050 => " (better)", 11025 => " (faster)", _ => "" })).collect();
    let tsel = rates.iter().position(|&r| r == base.rate).unwrap_or(0);

    for n in &notes {
        log!("Setup: {}", n);
    }
    let found = devs.iter().find(|d| d.kind == DevKind::Hal).map(|d| display_label(d, nv1));
    let status = match (notes.first(), found) {
        (Some(n), _) => n.clone(),
        (None, Some(h)) => alloc::format!("Found {}.", h.replace("  [NV1]", "")),
        (None, None) => String::from("No 3D hardware found: Ascent will draw in software."),
    };

    // ---- the window
    let hinst = unsafe { GetModuleHandleA(null()) };
    let class = b"Ascent95Setup\0";
    let wc = WNDCLASSA {
        style: 0,
        lpfnWndProc: wndproc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: unsafe { LoadCursorA(null_mut(), IDC_ARROW as *const u8) },
        hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let (cw, ch) = (400, 394);
    let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
    let hwnd = unsafe {
        RegisterClassA(&wc);
        AdjustWindowRect(&mut rc, style, 0);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let (sx, sy) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        CreateWindowExA(WS_EX_DLGMODALFRAME, class.as_ptr(), b"Ascent Setup\0".as_ptr(), style, ((sx - w) / 2).max(0), ((sy - h) / 2).max(0), w, h, null_mut(), null_mut(), hinst, null_mut())
    };
    if hwnd.is_null() {
        log!("Setup: CreateWindowExA failed ({})", unsafe { GetLastError() });
        crate::rt::flush_log();
        return Outcome::Cancel;
    }
    let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
    let (st, cb, bt) = (b"STATIC\0".as_slice(), b"COMBOBOX\0".as_slice(), b"BUTTON\0".as_slice());
    let combo_style = CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP | WS_GROUP;
    let check_style = BS_AUTOCHECKBOX | WS_TABSTOP | WS_GROUP;
    let (combos, checks, status_hwnd) = unsafe {
        control(hwnd, font, st, "Choose the hardware Ascent uses. Your choices are saved in ASCENT.CFG next to ASCENT95.EXE; run SETUP.BAT to change them.", SS_LEFT, 12, 8, 376, 28, 0);
        // Graphics
        control(hwnd, font, bt, "Graphics", BS_GROUPBOX, 8, 40, 384, 82, 0);
        control(hwnd, font, st, "Display device:", SS_LEFT, 20, 64, 96, 16, 0);
        let c0 = control(hwnd, font, cb, "", combo_style, 120, 60, 260, 160, ID_DISPLAY);
        control(hwnd, font, st, "Resolution:", SS_LEFT, 20, 94, 96, 16, 0);
        let c1 = control(hwnd, font, cb, "", combo_style, 120, 90, 160, 200, ID_RES);
        // Sound
        control(hwnd, font, bt, "Sound", BS_GROUPBOX, 8, 128, 384, 112, 0);
        control(hwnd, font, st, "Sound effects:", SS_LEFT, 20, 152, 96, 16, 0);
        let c2 = control(hwnd, font, cb, "", combo_style, 120, 148, 260, 160, ID_SOUND);
        control(hwnd, font, st, "Music:", SS_LEFT, 20, 182, 96, 16, 0);
        let c3 = control(hwnd, font, cb, "", combo_style, 120, 178, 260, 160, ID_MUSIC);
        control(hwnd, font, st, "Sample rate:", SS_LEFT, 20, 212, 96, 16, 0);
        let c4 = control(hwnd, font, cb, "", combo_style, 120, 208, 160, 120, ID_RATE);
        control(hwnd, font, bt, "&Test sound", WS_TABSTOP | WS_GROUP, 292, 207, 88, 23, ID_TEST);
        // Options
        control(hwnd, font, bt, "Options", BS_GROUPBOX, 8, 246, 384, 88, 0);
        let k0 = control(hwnd, font, bt, "Start in &cockpit view", check_style, 20, 264, 176, 18, ID_COCKPIT);
        let k1 = control(hwnd, font, bt, "Show &briefings", check_style, 208, 264, 176, 18, ID_BRIEF);
        let k2 = control(hwnd, font, bt, "Use &joystick", check_style, 20, 286, 176, 18, ID_JOY);
        let k3 = control(hwnd, font, bt, "&Invert pitch", check_style, 208, 286, 176, 18, ID_INVERT);
        let k4 = control(hwnd, font, bt, "Use &mouse (keys: ASCENT.CFG)", check_style, 20, 308, 200, 18, ID_MOUSE);
        let status = control(hwnd, font, st, &status, SS_LEFT, 12, 340, 376, 16, ID_STATUS);
        // Buttons
        control(hwnd, font, bt, "Save and &play", BS_DEFPUSHBUTTON | WS_TABSTOP | WS_GROUP, 114, 362, 88, 23, ID_PLAY);
        control(hwnd, font, bt, "&Save", WS_TABSTOP | WS_GROUP, 208, 362, 88, 23, ID_SAVE);
        control(hwnd, font, bt, "Cancel", WS_TABSTOP | WS_GROUP, 302, 362, 88, 23, ID_CANCEL);
        combo_fill(c0, &display_labels, dsel);
        combo_fill(c1, &res_labels, rsel);
        combo_fill(c2, &sound_labels, ssel);
        combo_fill(c3, &music_labels, msel);
        combo_fill(c4, &rate_labels, tsel);
        for (k, on) in [(k0, base.cockpit), (k1, base.briefings), (k2, base.joystick), (k3, base.invert_pitch), (k4, base.controls.mouse)] {
            SendMessageA(k, BM_SETCHECK, usize::from(on), 0);
        }
        ([c0, c1, c2, c3, c4], [k0, k1, k2, k3, k4], status)
    };
    unsafe {
        STATE = Some(State {
            hwnd,
            status: status_hwnd,
            combos,
            checks,
            displays,
            modes,
            sounds,
            musics,
            rates,
            base,
            outcome: Outcome::Cancel,
            audio: None,
            data: None,
            auto,
        });
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);
        SetFocus(combos[0]);
        if auto.is_some() {
            if auto_test {
                SetTimer(hwnd, TIMER_AUTO_TEST, 2000, null());
            }
            if auto_drop {
                SetTimer(hwnd, TIMER_AUTO_DROP, 5000, null());
            }
            SetTimer(hwnd, TIMER_AUTO_END, secs * 1000, null());
        }
    }
    log!("Setup window open: {} display choices, {} resolutions, {} sound choices, {} music choices", display_labels.len(), res_labels.len(), sound_labels.len(), music_labels.len());
    crate::rt::flush_log();

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    loop {
        let r = unsafe { GetMessageA(&mut msg, null_mut(), 0, 0) };
        if r == 0 || r == -1 {
            break;
        }
        unsafe {
            if IsDialogMessageA(hwnd, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
    }
    stop_test_audio();
    #[allow(static_mut_refs)]
    let outcome = unsafe { STATE.take().map_or(Outcome::Cancel, |s| s.outcome) };
    if outcome != Outcome::Play {
        crate::rt::WATCHDOG_DONE.store(true, core::sync::atomic::Ordering::Release);
    }
    crate::rt::flush_log();
    outcome
}
