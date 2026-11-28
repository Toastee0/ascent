//! The proxy in the Windows system tray: plain Win32 (windows-sys), no GUI crate.
//!
//! The network loop runs on its own thread ([`ProxyHandle`]); this thread owns the tray
//! icon, its menu and the console window, and only reads the shared status and log.
//! - Tooltip: "Ascent Proxy - " + the busiest seat's state.
//! - Right click: the game port on every LAN address, the lobby, the state, one line per
//!   seat, the firewall rule, then "Show console" and "Exit".
//! - Double click / "Show console": the log, and a line to type chat into (Enter sends
//!   it to the game as CONSOLE_SAY).
//! - Exit (or WM_CLOSE to the hidden window): the proxy says its goodbyes and stops.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, GetStockObject, DEFAULT_GUI_FONT};
use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_RETURN};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::firewall;
use crate::proxy::{ProxyHandle, Status};

/// What the tray shows besides the live status.
pub struct Info {
    /// Every `ip:port` a LAN game can send to.
    pub listen: Vec<String>,
    pub hub: String,
    pub lan_port: u16,
    /// Ask about a missing firewall rule at start (the menu item asks either way).
    pub ask_firewall: bool,
}

struct Ctx {
    info: Info,
    proxy: Mutex<Option<ProxyHandle>>,
    /// The firewall rule is there (or being asked for).
    fw_ok: AtomicBool,
    fw_busy: AtomicBool,
}

static CTX: OnceLock<Ctx> = OnceLock::new();
static TRAY: AtomicIsize = AtomicIsize::new(0);
static CONSOLE: AtomicIsize = AtomicIsize::new(0);
static LOG_EDIT: AtomicIsize = AtomicIsize::new(0);
static INPUT: AtomicIsize = AtomicIsize::new(0);
static SHOWN: AtomicU64 = AtomicU64::new(u64::MAX);
static TASKBAR_CREATED: AtomicIsize = AtomicIsize::new(0);

const WM_TRAY: u32 = WM_APP + 1;
/// Closes an open tray menu (for scripted tests).
const WM_END_MENU: u32 = WM_APP + 2;
/// Opens the tray menu as a right click would (for scripted tests and screenshots).
const WM_OPEN_MENU: u32 = WM_APP + 3;
// Edit control messages (Win32_UI_Controls has more than we need).
const EM_SETSEL: u32 = 0x00B1;
const EM_SCROLLCARET: u32 = 0x00B7;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const COLOR_WINDOW: u32 = 5;
const ID_EXIT: usize = 1;
const ID_CONSOLE: usize = 2;
const ID_FIREWALL: usize = 3;
const TIMER: usize = 1;
pub const TRAY_CLASS: &str = "AscentProxyTray";
pub const CONSOLE_CLASS: &str = "AscentProxyConsole";

const ICON: &[u8] = include_bytes!("../assets/ascent-proxy.ico");

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn hwnd(a: &AtomicIsize) -> HWND {
    a.load(Ordering::Relaxed) as HWND
}

fn ctx() -> &'static Ctx {
    CTX.get().expect("tray context")
}

fn status() -> Status {
    ctx().proxy.lock().unwrap().as_ref().map(|p| p.status()).unwrap_or_default()
}

fn log_line(s: std::fmt::Arguments) {
    if let Some(p) = ctx().proxy.lock().unwrap().as_ref() {
        p.log.say(s);
    }
}

/// Run from a terminal with arguments, a release build (no console of its own) prints
/// to that terminal. Leaves redirected output alone.
pub fn attach_console() {
    unsafe {
        let err = GetStdHandle(STD_ERROR_HANDLE);
        if !err.is_null() && err != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
        let h = CreateFileW(w("CONOUT$").as_ptr(), 0x4000_0000 | 0x8000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            SetStdHandle(STD_OUTPUT_HANDLE, h);
            SetStdHandle(STD_ERROR_HANDLE, h);
        }
    }
}

pub fn error_box(msg: &str) {
    unsafe {
        MessageBoxW(std::ptr::null_mut(), w(msg).as_ptr(), w("Ascent Proxy").as_ptr(), MB_OK | MB_ICONERROR);
    }
}

/// The icon at the size closest to `px` (at least it, if there is one).
fn load_icon(px: i32) -> HICON {
    let d = ICON;
    let n = u16::from_le_bytes([d[4], d[5]]) as usize;
    let entry = |i: usize| {
        let e = &d[6 + 16 * i..6 + 16 * (i + 1)];
        let size = if e[0] == 0 { 256 } else { i32::from(e[0]) };
        let len = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        (size, off, len)
    };
    let best = (0..n).map(entry).min_by_key(|&(s, _, _)| if s >= px { s - px } else { 1000 + px - s }).unwrap();
    unsafe { CreateIconFromResourceEx(d[best.1..].as_ptr(), best.2 as u32, 1, 0x0003_0000, px, px, 0) }
}

fn tip_text() -> String {
    format!("Ascent Proxy - {}", status().summary())
}

fn notify(msg: u32, with_icon: bool) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd(&TRAY);
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_TIP | if with_icon { NIF_ICON } else { 0 };
        nid.uCallbackMessage = WM_TRAY;
        if with_icon {
            nid.hIcon = load_icon(GetSystemMetrics(SM_CXSMICON));
        }
        for (d, s) in nid.szTip.iter_mut().zip(tip_text().encode_utf16().take(127)) {
            *d = s;
        }
        Shell_NotifyIconW(msg, &nid);
    }
}

fn seat_line(s: &crate::proxy::SeatStatus) -> String {
    let who = s.client.map_or("(waiting for a game)".to_string(), |c| c.ip().to_string());
    let mut l = format!("Seat {}: {who} - {}", s.index, s.state_name());
    if let Some(id) = s.game_id {
        l += &format!(", game {id}");
    }
    if !s.name.is_empty() {
        l += &format!(" \"{}\"", s.name);
    }
    match s.path {
        crate::proxy::Path::Direct(_) => l += " (direct)",
        crate::proxy::Path::Relay => l += " (relayed)",
        crate::proxy::Path::Local(j) => l += &format!(" (local, seat {j})"),
        crate::proxy::Path::None => {}
    }
    l
}

/// The info lines shared by the menu and the console.
fn info_lines() -> Vec<String> {
    let c = ctx();
    let st = status();
    let mut v: Vec<String> = c.info.listen.iter().map(|a| format!("Game port: {a}")).collect();
    if v.is_empty() {
        v.push(format!("Game port: UDP {}", c.info.lan_port));
    }
    v.push(match st.hub {
        Some(a) => format!("Lobby: {} ({a})", c.info.hub),
        None => format!("Lobby: {} (not found yet)", c.info.hub),
    });
    v.push(format!("State: {}", st.summary()));
    v.extend(st.seats.iter().map(seat_line));
    v
}

fn firewall_label() -> (String, bool) {
    let c = ctx();
    if c.fw_busy.load(Ordering::Relaxed) {
        ("Firewall: asking Windows...".into(), false)
    } else if c.fw_ok.load(Ordering::Relaxed) {
        (format!("Firewall: LAN port {} allowed", c.info.lan_port), false)
    } else {
        ("Firewall: LAN port blocked - click to allow".into(), true)
    }
}

/// Asks UAC for the firewall rule on a thread of its own (the tray stays responsive).
fn allow_firewall(ask_first: bool) {
    let c = ctx();
    if c.fw_busy.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let c = ctx();
        let port = c.info.lan_port;
        let go = !ask_first || unsafe {
            let text = format!(
                "Windows Firewall is blocking game machines on your LAN from reaching the Ascent Proxy (UDP {port}).\n\n\
                 Allow it? Windows will ask for permission once, to add one rule: \"{}\", UDP {port} in, \
                 this program only, from your local subnet only (private and domain networks).",
                firewall::RULE
            );
            MessageBoxW(std::ptr::null_mut(), w(&text).as_ptr(), w("Ascent Proxy").as_ptr(), MB_OKCANCEL | MB_ICONINFORMATION | MB_SETFOREGROUND) == IDOK
        };
        if go {
            let r = firewall::elevate(&format!("--firewall-add --lan-port {port}"));
            let ok = firewall::check(port);
            c.fw_ok.store(ok, Ordering::Relaxed);
            match r {
                Ok(_) if ok => log_line(format_args!("firewall: rule \"{}\" added for UDP {port}", firewall::RULE)),
                Ok(_) => log_line(format_args!("firewall: adding the rule failed (see ascent-proxy-firewall.log next to the exe)")),
                Err(e) => log_line(format_args!("firewall: not allowed ({e}); LAN games may not reach this proxy")),
            }
        } else {
            log_line(format_args!("firewall: left as it is; LAN games may not reach this proxy"));
        }
        c.fw_busy.store(false, Ordering::Relaxed);
    });
}

unsafe fn show_menu(h: HWND) {
    let m = CreatePopupMenu();
    for l in info_lines() {
        AppendMenuW(m, MF_STRING | MF_GRAYED, 0, w(&l).as_ptr());
    }
    let (fw, enabled) = firewall_label();
    AppendMenuW(m, MF_STRING | if enabled { 0 } else { MF_GRAYED }, ID_FIREWALL, w(&fw).as_ptr());
    AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(m, MF_STRING, ID_CONSOLE, w("Show console").as_ptr());
    AppendMenuW(m, MF_STRING, ID_EXIT, w("Exit").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(h);
    let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, h, std::ptr::null()) as usize;
    PostMessageW(h, WM_NULL, 0, 0);
    DestroyMenu(m);
    match id {
        ID_EXIT => exit(h),
        ID_CONSOLE => show_console(),
        ID_FIREWALL => allow_firewall(false),
        _ => {}
    }
}

unsafe fn exit(h: HWND) {
    // The goodbyes (BYE to peers, idle to our games) happen as the proxy stops.
    if let Some(p) = ctx().proxy.lock().unwrap().take() {
        p.stop();
    }
    notify(NIM_DELETE, false);
    let c = hwnd(&CONSOLE);
    if !c.is_null() {
        DestroyWindow(c);
    }
    DestroyWindow(h);
    PostQuitMessage(0);
}

unsafe extern "system" fn tray_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let tc = TASKBAR_CREATED.load(Ordering::Relaxed) as u32;
    match msg {
        WM_TRAY => match (lp & 0xFFFF) as u32 {
            WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(h),
            WM_LBUTTONDBLCLK => show_console(),
            _ => {}
        },
        WM_OPEN_MENU => show_menu(h),
        WM_END_MENU => {
            EndMenu();
        }
        WM_TIMER => {
            notify(NIM_MODIFY, false);
            refresh_console(false);
            // The proxy gave up on its own (it shouldn't, configless): leave too.
            if ctx().proxy.lock().unwrap().as_ref().is_some_and(|p| p.is_finished()) {
                exit(h);
            }
        }
        WM_CLOSE => {
            EndMenu();
            exit(h);
        }
        _ if msg == tc && tc != 0 => notify(NIM_ADD, true),
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

fn console_text() -> String {
    let mut v = info_lines();
    v.push(String::new());
    v.push("Type a line below and press Enter to say it in the game's chat.".into());
    v.push("-".repeat(60));
    if let Some(p) = ctx().proxy.lock().unwrap().as_ref() {
        v.extend(p.log.recent(300));
    }
    v.join("\r\n")
}

unsafe fn refresh_console(force: bool) {
    let c = hwnd(&CONSOLE);
    if c.is_null() || IsWindowVisible(c) == 0 {
        return;
    }
    // Redraw when the log or the status moved (a cheap fingerprint of both).
    let total = ctx().proxy.lock().unwrap().as_ref().map_or(0, |p| p.log.total());
    let st = status();
    let mut f = total.wrapping_mul(31).wrapping_add(st.seats.len() as u64);
    for s in &st.seats {
        f = f.wrapping_mul(131).wrapping_add(u64::from(s.status) + 7 * s.index as u64);
    }
    if !force && SHOWN.swap(f, Ordering::Relaxed) == f {
        return;
    }
    SHOWN.store(f, Ordering::Relaxed);
    let e = hwnd(&LOG_EDIT);
    SetWindowTextW(e, w(&console_text()).as_ptr());
    let n = GetWindowTextLengthW(e) as usize;
    SendMessageW(e, EM_SETSEL, n, n as isize);
    SendMessageW(e, EM_SCROLLCARET, 0, 0);
}

unsafe fn show_console() {
    let c = hwnd(&CONSOLE);
    if c.is_null() {
        return;
    }
    ShowWindow(c, SW_SHOWNORMAL);
    SetForegroundWindow(c);
    SetFocus(hwnd(&INPUT));
    refresh_console(true);
}

unsafe fn layout(h: HWND) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(h, &mut r);
    let (cw, ch) = (r.right - r.left, r.bottom - r.top);
    let input_h = 24;
    MoveWindow(hwnd(&LOG_EDIT), 0, 0, cw, (ch - input_h - 4).max(0), 1);
    MoveWindow(hwnd(&INPUT), 0, ch - input_h, cw, input_h, 1);
}

unsafe extern "system" fn console_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => layout(h),
        WM_SETFOCUS => {
            SetFocus(hwnd(&INPUT));
        }
        WM_CLOSE => {
            ShowWindow(h, SW_HIDE);
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

/// Enter in the input line: the text goes to the game(s) as chat.
unsafe fn send_input() {
    let e = hwnd(&INPUT);
    let n = GetWindowTextLengthW(e);
    let mut buf = vec![0u16; n as usize + 1];
    GetWindowTextW(e, buf.as_mut_ptr(), n + 1);
    let text = String::from_utf16_lossy(&buf[..n as usize]).trim().to_string();
    SetWindowTextW(e, w("").as_ptr());
    if text.is_empty() {
        return;
    }
    if let Some(p) = ctx().proxy.lock().unwrap().as_ref() {
        p.log.say(format_args!("console: saying \"{text}\""));
        let _ = p.commands.send(crate::proxy::Command::Say(text));
    }
    refresh_console(true);
}

unsafe fn register(class: &str, proc_: WNDPROC, icon: bool) {
    let inst = GetModuleHandleW(std::ptr::null());
    let name = w(class);
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = proc_;
    wc.hInstance = inst;
    wc.lpszClassName = name.as_ptr();
    wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
    if icon {
        wc.hIcon = load_icon(32);
        wc.hbrBackground = (COLOR_WINDOW + 1) as usize as _;
    }
    RegisterClassW(&wc);
}

/// Runs the tray until Exit; `proxy` is the running proxy (it is stopped on the way out).
pub fn run(info: Info, proxy: ProxyHandle) {
    let (port, ask) = (info.lan_port, info.ask_firewall);
    let _ = CTX.set(Ctx { info, proxy: Mutex::new(Some(proxy)), fw_ok: AtomicBool::new(true), fw_busy: AtomicBool::new(false) });
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        register(TRAY_CLASS, Some(tray_proc), false);
        register(CONSOLE_CLASS, Some(console_proc), true);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w("TaskbarCreated").as_ptr()) as isize, Ordering::Relaxed);

        // A hidden top-level window (not message-only: the menu needs a foreground window).
        let t = CreateWindowExW(0, w(TRAY_CLASS).as_ptr(), w("Ascent Proxy").as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        TRAY.store(t as isize, Ordering::Relaxed);

        let c = CreateWindowExW(
            0,
            w(CONSOLE_CLASS).as_ptr(),
            w("Ascent Proxy console").as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            820,
            460,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        CONSOLE.store(c as isize, Ordering::Relaxed);
        let edit = w("EDIT");
        let log = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edit.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
            0,
            0,
            0,
            0,
            c,
            10 as _,
            inst,
            std::ptr::null(),
        );
        let input = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edit.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            0,
            0,
            0,
            0,
            c,
            11 as _,
            inst,
            std::ptr::null(),
        );
        LOG_EDIT.store(log as isize, Ordering::Relaxed);
        INPUT.store(input as isize, Ordering::Relaxed);
        let mono = CreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 49, w("Consolas").as_ptr());
        SendMessageW(log, WM_SETFONT, mono as usize, 1);
        SendMessageW(input, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 1);
        SendMessageW(log, EM_SETLIMITTEXT, 0, 0);
        SendMessageW(input, EM_SETLIMITTEXT, ascent_net::proxyctl::SAY_MAX, 0);
        layout(c);

        notify(NIM_ADD, true);
        SetTimer(t, TIMER, 500, None);

        // The firewall: is the LAN port open to this program? If not, explain and ask.
        let ok = firewall::check(port);
        ctx().fw_ok.store(ok, Ordering::Relaxed);
        if ok {
            log_line(format_args!("firewall: rule \"{}\" allows UDP {port}", firewall::RULE));
        } else if ask {
            log_line(format_args!("firewall: no rule for UDP {port}; asking"));
            allow_firewall(true);
        } else {
            log_line(format_args!("firewall: no rule for UDP {port} (the tray menu can add it)"));
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            if msg.hwnd == input && (msg.message == WM_KEYDOWN || msg.message == WM_CHAR) && (msg.wParam == VK_RETURN as usize || msg.wParam == 13) {
                if msg.message == WM_KEYDOWN {
                    send_input();
                }
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
