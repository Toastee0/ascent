//! Ascent Win95 toolchain spike: a no_std + alloc Rust Win32 GUI program for
//! Windows 95 OSR2 on a Pentium (P5, x87, no CMOV/MMX/SSE).
//!
//! Proves: window + message loop, an animated 320x240 8-bit DIB blitted with
//! SetDIBitsToDevice and StretchDIBits, heap through Vec, CreateFileA/ReadFile,
//! QueryPerformanceCounter frame timing, x87 math, LoadLibraryA("NVAPI.DLL"),
//! and a shared no_std crate (ascent-formats). With `/test` it runs a fixed
//! number of frames, writes RESULT.TXT next to the EXE and exits.

#![no_std]
#![no_main]

extern crate alloc;

#[macro_use]
mod rt;
mod win32;
#[macro_use]
mod dx;
mod audio;
mod config;
mod d3dprobe;
mod endlevel;
mod fly;
mod hudtiles;
mod play;
mod screens;
mod scores;
mod gfx_d3d;
mod setup;
mod agent;
mod net;
mod netplay;
mod lobby;
mod automap;
mod record;

use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use win32::*;

const W: usize = 320;
const H: usize = 240;
const TEST_FRAMES: u32 = 90;
const TEXT_H: i32 = 112;

static mut QUIT: bool = false;
static mut MODE_STRETCH: bool = true;

// ------------------------------------------------------------------ files

/// Reads a whole file (`path` NUL-terminated) with CreateFileA/ReadFile.
pub fn read_file(path: &[u8]) -> Result<Vec<u8>, u32> {
    unsafe {
        let h = CreateFileA(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, null_mut(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }
        let size = GetFileSize(h, null_mut());
        let mut buf = vec![0u8; size as usize];
        let mut got = 0u32;
        let ok = ReadFile(h, buf.as_mut_ptr() as *mut c_void, size, &mut got, null_mut());
        let err = GetLastError();
        CloseHandle(h);
        if ok == 0 {
            return Err(err);
        }
        buf.truncate(got as usize);
        Ok(buf)
    }
}

/// Creates/overwrites a file (`path` NUL-terminated).
pub fn write_file(path: &[u8], data: &[u8]) -> bool {
    unsafe {
        let h = CreateFileA(path.as_ptr(), GENERIC_WRITE, 0, null_mut(), CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut n = 0u32;
        let ok = WriteFile(h, data.as_ptr() as *const c_void, data.len() as u32, &mut n, null_mut());
        CloseHandle(h);
        ok != 0 && n as usize == data.len()
    }
}

/// Directory of the EXE, with trailing backslash (no NUL).
pub fn exe_dir() -> Vec<u8> {
    let mut buf = [0u8; 260];
    let n = unsafe { GetModuleFileNameA(null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let s = &buf[..n.min(buf.len())];
    match s.iter().rposition(|&c| c == b'\\' || c == b'/') {
        Some(i) => s[..=i].to_vec(),
        None => Vec::new(),
    }
}

pub fn path_in(dir: &[u8], name: &str) -> Vec<u8> {
    let mut p = dir.to_vec();
    p.extend_from_slice(name.as_bytes());
    p.push(0);
    p
}

fn cstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

fn command_line() -> Vec<u8> {
    unsafe {
        let p = GetCommandLineA();
        let mut v = Vec::new();
        let mut i = 0;
        while !p.is_null() && *p.add(i) != 0 {
            v.push(*p.add(i));
            i += 1;
        }
        v
    }
}

fn has_test_flag(cmdline: &[u8]) -> bool {
    has_flag(cmdline, b"test")
}

/// True if a `/name` token is present, alone or as `/name:...`.
fn has_flag_prefix(cmdline: &[u8], name: &[u8]) -> bool {
    fly::args_of(cmdline).split(|&c| c == b' ' || c == b'\t').any(|t| {
        t.len() > name.len() && (t[0] == b'/' || t[0] == b'-') && t[1..=name.len()].eq_ignore_ascii_case(name) && (t.len() == name.len() + 1 || t[name.len() + 1] == b':')
    })
}

/// True if a `/name` or `-name` token (case-insensitive) follows argv[0].
fn has_flag(cmdline: &[u8], name: &[u8]) -> bool {
    // Skip argv[0] (possibly quoted), then look for a /test or -test token.
    let mut rest = cmdline;
    if rest.first() == Some(&b'"') {
        rest = &rest[1..];
        rest = match rest.iter().position(|&c| c == b'"') {
            Some(i) => &rest[i + 1..],
            None => &[],
        };
    } else {
        rest = match rest.iter().position(|&c| c == b' ' || c == b'\t') {
            Some(i) => &rest[i..],
            None => &[],
        };
    }
    rest.split(|&c| c == b' ' || c == b'\t')
        .any(|t| t.len() == name.len() + 1 && (t[0] == b'/' || t[0] == b'-') && t[1..].eq_ignore_ascii_case(name))
}

// ------------------------------------------------------------------ x87

/// FSQRT directly (core has no f64::sqrt without std/libm).
fn x87_sqrt(x: f64) -> f64 {
    let mut v = x;
    unsafe { core::arch::asm!("fld qword ptr [{p}]", "fsqrt", "fstp qword ptr [{p}]", p = in(reg) &mut v as *mut f64) };
    v
}

/// FSIN (387+; argument must be |x| < 2^63).
fn x87_sin(x: f64) -> f64 {
    let mut v = x;
    unsafe { core::arch::asm!("fld qword ptr [{p}]", "fsin", "fstp qword ptr [{p}]", p = in(reg) &mut v as *mut f64) };
    v
}

fn fpu_cw() -> u16 {
    let mut cw = 0u16;
    unsafe { core::arch::asm!("fnstcw word ptr [{}]", in(reg) &mut cw as *mut u16) };
    cw
}

#[inline(never)]
fn compute_pi(terms: u32) -> f64 {
    let (mut pi, mut sign, mut n) = (3.0f64, 1.0f64, 2.0f64);
    for _ in 0..terms {
        pi += sign * 4.0 / (n * (n + 1.0) * (n + 2.0));
        sign = -sign;
        n += 2.0;
    }
    pi
}

fn fabs(x: f64) -> f64 {
    if x < 0.0 { -x } else { x }
}

// ------------------------------------------------------------------ timing

fn qpc() -> i64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    c
}

// ------------------------------------------------------------------ window

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN if w == VK_ESCAPE => {
            DestroyWindow(hwnd);
            0
        }
        WM_KEYDOWN if w == 0x20 => {
            MODE_STRETCH = !MODE_STRETCH;
            0
        }
        WM_PAINT => {
            // We redraw every frame from the main loop; just validate.
            let mut ps: PAINTSTRUCT = core::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DESTROY => {
            QUIT = true;
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcA(hwnd, msg, w, l),
    }
}

/// Builds a synthetic Descent `.256` palette file (256 RGB6 + 34 fade tables)
/// and parses it with the shared `ascent-formats` crate.
fn make_palette() -> Result<ascent_formats::palette::Palette, ascent_formats::Error> {
    let mut data: Vec<u8> = Vec::with_capacity(768 + 34 * 256);
    for i in 0..256 {
        let a = i as f64 * (core::f64::consts::PI * 2.0 / 256.0);
        let c = |ph: f64| ((x87_sin(a + ph) * 0.5 + 0.5) * 63.0 + 0.5) as u8;
        data.extend_from_slice(&[c(0.0), c(2.094), c(4.189)]);
    }
    for lvl in 0..ascent_formats::palette::FADE_LEVELS {
        data.extend((0..256).map(|i| ((i * lvl) / 33) as u8));
    }
    ascent_formats::palette::Palette::parse(&data)
}

pub fn ascent_main() -> u32 {
    let cmdline = command_line();
    if has_flag(&cmdline, b"cga") {
        unsafe { gfx_d3d::CGA = true };
    }
    if has_flag(&cmdline, b"miditest") {
        unsafe { rt::TEST_MODE = true };
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return audio::run_miditest(&cmdline);
    }
    if has_flag(&cmdline, b"audiotest") {
        unsafe { rt::TEST_MODE = true };
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return audio::run_test(&cmdline);
    }
    if has_flag(&cmdline, b"d3dprobe") {
        unsafe { rt::TEST_MODE = true };
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return d3dprobe::run(&cmdline);
    }
    if has_flag(&cmdline, b"rastertest") {
        unsafe { rt::TEST_MODE = true };
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return play::raster_test(&cmdline);
    }
    if has_flag_prefix(&cmdline, b"nettest") {
        // Netplay protocol test against another machine (net.rs); logs to NETTEST.TXT.
        rt::set_log_path(path_in(&exe_dir(), "NETTEST.TXT"));
        return net::run_nettest(&cmdline);
    }
    if has_flag_prefix(&cmdline, b"agent") {
        // Remote agent for a LAN test machine (see agent.rs); logs to AGENT.TXT.
        rt::set_log_path(path_in(&exe_dir(), "AGENT.TXT"));
        return agent::run(&cmdline);
    }
    if has_flag(&cmdline, b"setup") {
        // The hardware setup window (SETUP.BAT); "Save and play" goes on into the game.
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return match setup::run(&cmdline) {
            setup::Outcome::Play => play::run(&cmdline),
            _ => 0,
        };
    }
    if has_flag(&cmdline, b"play") {
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return play::run(&cmdline);
    }
    let no_args = fly::args_of(&cmdline).iter().all(|&c| c == b' ' || c == b'\t');
    if no_args && fly::find_data_dir(&exe_dir()).is_some() {
        // Double-clicking ASCENT95.EXE in a Descent folder starts the game; the first time
        // (no ASCENT.CFG yet) the setup window comes first, like Descent's installer
        // running SETUP.
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        if !config::exists() && setup::run(&cmdline) != setup::Outcome::Play {
            return 0;
        }
        return play::run(&cmdline);
    }
    if has_flag(&cmdline, b"fly") {
        rt::set_log_path(path_in(&exe_dir(), "RESULT.TXT"));
        return fly::run(&cmdline);
    }
    let test = has_test_flag(&cmdline);
    if !test && !has_flag(&cmdline, b"spike") {
        let dir = exe_dir();
        let msg = alloc::format!(
            "Ascent95 {}: Descent 1 for Windows 95 + Direct3D (DirectX 5).

{}

Modes:
  ASCENT95  -  play (the first time, the setup window comes first)
  ASCENT95 /setup  -  choose the display, sound and music devices and options (ASCENT.CFG)
  ASCENT95 /play [level]  -  play from a level (no level: the main menu first)
  ASCENT95 /play /diff:N  -  difficulty 1 (Trainee) .. 5 (Insane); /menu, /nomenu
  ASCENT95 /play /nomouse  -  keyboard and joystick only (keys and mouse: ASCENT.CFG)
  ASCENT95 /play /primary  -  primary display only (skip a 3D add-in card such as a Voodoo)
  ASCENT95 /play /net [/proxy:IP] [/name:X]  -  the Multiplayer menu's Games screen (Ascent Proxy on this network)
  ASCENT95 /play /net /secs:N /mphost:NAME[,PW] or /mpjoin:ID[,PW]  -  a scripted network game (a test)
  ASCENT95 /play /exit:N  -  N seconds in, the autopilot flies out through the exit (a test)
  ASCENT95 /fly [level]  -  fly through a Descent level
  ASCENT95 /d3dprobe  -  Direct3D capability probe (writes RESULT.TXT + D3DSHOT.BMP)
  ASCENT95 /rastertest [level]  -  software rasterizer check and timing (RESULT.TXT + RASTER.BMP)
  ASCENT95 /audiotest [/rate:11025] [/wave]  -  sound effects + music test (writes RESULT.TXT)
  ASCENT95 /miditest  -  plays each instrument Descent's music uses, by name (RESULT.TXT)
  ASCENT95 /test  -  toolchain self-test
  ASCENT95 /spike  -  the old GDI plasma spike\0",
            env!("CARGO_PKG_VERSION"),
            if fly::find_data_dir(&dir).is_some() {
                alloc::string::String::from("Unknown option.")
            } else {
                alloc::format!("DESCENT.HOG and DESCENT.PIG were not found next to the program ({}).
Copy ASCENT95.EXE into your Descent folder (registered or shareware Descent 1) and run it from there.",
                    core::str::from_utf8(&dir).unwrap_or("?"))
            });
        unsafe { MessageBoxA(null_mut(), msg.as_ptr(), b"Ascent95\0".as_ptr(), MB_OK | 0x40) };
        return 0;
    }
    unsafe { rt::TEST_MODE = test };
    let dir = exe_dir();
    rt::set_log_path(path_in(&dir, "RESULT.TXT"));

    log!("Ascent95 Win32 spike {} (Rust no_std, i586-ascent-win95){}", env!("CARGO_PKG_VERSION"), if test { " /test" } else { "" });
    let mut pass: Vec<(&str, bool)> = Vec::new();

    // [3] heap ---------------------------------------------------------------
    let mut squares: Vec<u32> = Vec::new();
    for i in 0..10_000u32 {
        squares.push(i * i);
    }
    let sum: u64 = squares.iter().map(|&x| x as u64).sum();
    let big: Vec<u8> = vec![0xA5; 1024 * 1024];
    let big_ok = big.iter().all(|&b| b == 0xA5);
    #[repr(align(64))]
    struct A64([u8; 64]);
    let aligned: Vec<A64> = (0..10).map(|i| A64([i; 64])).collect();
    let align_ok = aligned.as_ptr() as usize % 64 == 0 && aligned[9].0[63] == 9;
    let ok = squares.len() == 10_000 && sum == 333_283_335_000 && big_ok && align_ok;
    log!("[3] heap Vec: len={} sum={} 1MB ok={} @{:#010x} align64 ok={}: {}", squares.len(), sum, big_ok, big.as_ptr() as usize, align_ok, ok_str(ok));
    pass.push(("heap", ok));
    drop(big);

    // [4] file read ------------------------------------------------------------
    let ok = match read_file(&path_in(&dir, "TEST.TXT")) {
        Ok(data) => {
            let cksum = data.iter().fold(0u32, |a, &b| a.rotate_left(5) ^ b as u32);
            let first = core::str::from_utf8(&data).unwrap_or("").lines().next().unwrap_or("");
            log!("[4] file read: TEST.TXT {} bytes cksum {:#010x} first line \"{}\": OK", data.len(), cksum, first);
            !data.is_empty()
        }
        Err(e) => {
            log!("[4] file read: TEST.TXT failed, GetLastError={}: FAIL", e);
            false
        }
    };
    pass.push(("file", ok));

    // [6] x87 --------------------------------------------------------------------
    let s2 = x87_sqrt(core::hint::black_box(2.0));
    let pi = compute_pi(core::hint::black_box(1000));
    let s30 = x87_sin(core::hint::black_box(core::f64::consts::PI / 6.0));
    let cw = fpu_cw();
    let ok = fabs(s2 - 1.414_213_562_373_095) < 1e-12 && fabs(pi - core::f64::consts::PI) < 1e-9 && fabs(s30 - 0.5) < 1e-12;
    log!("[6] x87: sqrt(2)={:.15} pi~{:.12} sin(pi/6)={:.12} CW={:#06x}: {}", s2, pi, s30, cw, ok_str(ok));
    pass.push(("x87", ok));

    // [9] shared crate -------------------------------------------------------------
    let pal = make_palette();
    let ok = pal.is_ok();
    log!("[9] ascent-formats Palette::parse (path dependency): {}", ok_str(ok));
    pass.push(("ascent-formats", ok));
    let pal = match pal {
        Ok(p) => p,
        Err(e) => panic!("palette: {}", e),
    };

    // [7] NVAPI.DLL ---------------------------------------------------------------
    unsafe {
        let h = LoadLibraryA(b"NVAPI.DLL\0".as_ptr());
        if h.is_null() {
            log!("[7] LoadLibraryA(\"NVAPI.DLL\"): not loaded (GetLastError={}): OK (tried)", GetLastError());
        } else {
            let mut path = [0u8; 260];
            let n = GetModuleFileNameA(h, path.as_mut_ptr(), path.len() as u32) as usize;
            log!("[7] LoadLibraryA(\"NVAPI.DLL\"): loaded at {:#010x} from {}", h as usize,
                core::str::from_utf8(&path[..n.min(260)]).unwrap_or("?"));
            // NV1-era exports (reference/vogons/x631/NV/nvapi.dll, a flat thunk to
            // 16-bit NVSYS.DLL) first; nvapi_QueryInterface is the modern
            // NVIDIA driver's only export (what a current Windows box finds).
            for name in ["NvOpen", "NvClose", "NvGetHardwarePointers", "NvConfigVersion", "NvDeviceBaseGet", "nvapi_QueryInterface"] {
                let p = GetProcAddress(h, cstr(name).as_ptr());
                log!("      GetProcAddress({}) = {:#010x}", name, p as usize);
            }
            FreeLibrary(h);
        }
    }
    pass.push(("nvapi-try", true));

    // [5] timer ----------------------------------------------------------------
    let mut freq = 0i64;
    let have_qpc = unsafe { QueryPerformanceFrequency(&mut freq) } != 0 && freq > 0;
    log!("    QueryPerformanceFrequency: {} Hz (available={})", freq, have_qpc);

    // [1] window -----------------------------------------------------------------
    let hinst = unsafe { GetModuleHandleA(null()) };
    let class = b"Ascent95Wnd\0";
    let wc = WNDCLASSA {
        style: CS_HREDRAW | CS_VREDRAW | CS_OWNDC,
        lpfnWndProc: wndproc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: unsafe { LoadCursorA(null_mut(), IDC_ARROW as *const u8) },
        hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    let atom = unsafe { RegisterClassA(&wc) };
    let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
    let mut rc = RECT { left: 0, top: 0, right: (W * 2) as i32, bottom: (H * 2) as i32 + TEXT_H };
    unsafe { AdjustWindowRect(&mut rc, style, 0) };
    let hwnd = unsafe {
        CreateWindowExA(0, class.as_ptr(), b"Ascent95 spike\0".as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT,
            rc.right - rc.left, rc.bottom - rc.top, null_mut(), null_mut(), hinst, null_mut())
    };
    let ok = atom != 0 && !hwnd.is_null();
    log!("[1] RegisterClassA atom={:#06x} CreateWindowExA hwnd={:#010x}: {}", atom, hwnd as usize, ok_str(ok));
    pass.push(("window", ok));
    if hwnd.is_null() {
        return finish(&pass);
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
    }

    // DIB: 320x240, 8 bpp, bottom-up (positive height: works on every Win95 GDI)
    let mut bmi: alloc::boxed::Box<BITMAPINFO256> = alloc::boxed::Box::new(BITMAPINFO256 {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W as i32,
            biHeight: H as i32,
            biPlanes: 1,
            biBitCount: 8,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 256,
            biClrImportant: 0,
        },
        bmiColors: [[0; 4]; 256],
    });
    for i in 0..256 {
        let [r, g, b] = pal.rgb8(i as u8);
        bmi.bmiColors[i] = [b, g, r, 0];
    }
    let mut pixels: Vec<u8> = vec![0; W * H];
    // Sine table computed once with x87 FSIN.
    let sint: Vec<u8> = (0..256).map(|i| ((x87_sin(i as f64 * core::f64::consts::PI / 128.0) + 1.0) * 63.5) as u8).collect();

    // [2] + [5] frame loop -------------------------------------------------------
    let hdc = unsafe { GetDC(hwnd) };
    let t0 = qpc();
    let tick0 = unsafe { GetTickCount() };
    let mut frame: u32 = 0;
    let (mut blits_ok, mut blits_bad) = (0u32, 0u32);
    let (mut used_set, mut used_stretch) = (false, false);
    let mut last_title = t0;
    let mut frames_since = 0u32;
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let mut min_ft = f64::MAX;
    let mut max_ft = 0.0f64;
    let mut prev = t0;
    loop {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    QUIT = true;
                }
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            if QUIT {
                break;
            }
        }
        // Animated plasma; float per frame, integer per pixel (P166-friendly).
        let t = frame as f64 * 0.05;
        let ox = ((x87_sin(t) * 60.0) as i32) as usize;
        let oy = ((x87_sin(t * 0.7 + 1.0) * 60.0) as i32) as usize;
        for y in 0..H {
            let row = &mut pixels[(H - 1 - y) * W..(H - y) * W]; // bottom-up DIB
            let sy = sint[(y * 2 + oy + frame as usize) & 255] as usize;
            for (x, p) in row.iter_mut().enumerate() {
                let v = sint[(x + ox) & 255] as usize + sy + sint[((x + y) / 2 + frame as usize * 3) & 255] as usize;
                *p = v as u8;
            }
        }
        // Test mode exercises both blit paths; interactively Space toggles.
        let stretch = if test { frame >= TEST_FRAMES / 2 } else { unsafe { MODE_STRETCH } };
        let lines = unsafe {
            if stretch {
                used_stretch = true;
                StretchDIBits(hdc, 0, 0, (W * 2) as i32, (H * 2) as i32, 0, 0, W as i32, H as i32,
                    pixels.as_ptr() as *const c_void, &*bmi as *const BITMAPINFO256 as *const c_void, DIB_RGB_COLORS, SRCCOPY)
            } else {
                used_set = true;
                SetDIBitsToDevice(hdc, (W / 2) as i32, (H / 2) as i32, W as u32, H as u32, 0, 0, 0, H as u32,
                    pixels.as_ptr() as *const c_void, &*bmi as *const BITMAPINFO256 as *const c_void, DIB_RGB_COLORS)
            }
        };
        if lines == H as i32 { blits_ok += 1 } else { blits_bad += 1 }
        frame += 1;
        frames_since += 1;

        let now = qpc();
        if have_qpc {
            let ft = (now - prev) as f64 * 1000.0 / freq as f64;
            if frame > 1 {
                if ft < min_ft { min_ft = ft }
                if ft > max_ft { max_ft = ft }
            }
        }
        prev = now;
        if have_qpc && now - last_title >= freq {
            let fps = frames_since as f64 * freq as f64 / (now - last_title) as f64;
            let mut s = alloc::string::String::new();
            let _ = core::fmt::Write::write_fmt(&mut s, format_args!("Ascent95 spike - {:.1} fps ({}) - Space: blit mode, Esc: quit\0",
                fps, if stretch { "StretchDIBits 2x" } else { "SetDIBitsToDevice 1x" }));
            unsafe { SetWindowTextA(hwnd, s.as_ptr()) };
            last_title = now;
            frames_since = 0;
        }
        if frame == 1 || frame % 30 == 0 {
            draw_log(hdc);
        }
        if test && frame >= TEST_FRAMES {
            unsafe { DestroyWindow(hwnd) };
        }
    }
    let t1 = qpc();
    let tick1 = unsafe { GetTickCount() };

    let ok = blits_bad == 0 && blits_ok == frame && frame > 0 && (!test || (used_set && used_stretch));
    log!("[2] DIB 320x240x8 blits: {} ok, {} failed (SetDIBitsToDevice used={}, StretchDIBits used={}): {}",
        blits_ok, blits_bad, used_set, used_stretch, ok_str(ok));
    pass.push(("dib-blit", ok));

    let secs = if have_qpc { (t1 - t0) as f64 / freq as f64 } else { 0.0 };
    let tick_secs = tick1.wrapping_sub(tick0) as f64 / 1000.0;
    let ok = have_qpc && secs > 0.0 && fabs(secs - tick_secs) < 0.1 + secs * 0.05;
    log!("[5] timing: {} frames in {:.3} s (QPC) vs {:.3} s (GetTickCount): {:.1} fps, frame {:.2}..{:.2} ms: {}",
        frame, secs, tick_secs, if secs > 0.0 { frame as f64 / secs } else { 0.0 }, min_ft, max_ft, ok_str(ok));
    pass.push(("timing", ok));

    finish(&pass)
}

fn draw_log(hdc: HDC) {
    unsafe {
        SetBkMode(hdc, OPAQUE);
        SetBkColor(hdc, 0x00FF_FFFF);
        SetTextColor(hdc, 0);
        let mut y = (H * 2) as i32 + 2;
        for line in rt::log_text().lines().rev().take(7).collect::<Vec<_>>().into_iter().rev() {
            let mut l = alloc::string::String::from(line);
            while l.len() < 110 {
                l.push(' ');
            }
            TextOutA(hdc, 2, y, l.as_ptr(), l.len() as i32);
            y += 15;
        }
    }
}

fn ok_str(b: bool) -> &'static str {
    if b { "OK" } else { "FAIL" }
}

pub fn finish(pass: &[(&str, bool)]) -> u32 {
    let n = pass.iter().filter(|p| p.1).count();
    let failed: Vec<&str> = pass.iter().filter(|p| !p.1).map(|p| p.0).collect();
    log!("RESULT: {}/{} checks passed{}{}", n, pass.len(), if failed.is_empty() { "" } else { "; failed: " }, failed.join(","));
    let wrote = rt::flush_log();
    if !wrote {
        unsafe { OutputDebugStringA(b"Ascent95: could not write RESULT.TXT\0".as_ptr()) };
    }
    if n == pass.len() { 0 } else { 1 }
}
