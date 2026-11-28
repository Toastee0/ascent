//! `ASCENT95 /agent /token:SECRET [/port:7300] [/allow:192.168.1.9]`: a small remote
//! agent for a real test machine on the LAN, so the development PC can copy builds over,
//! start them and fetch their results without carrying a USB key.
//!
//! It listens on one TCP port and serves one connection at a time, only from the allowed
//! address and only after the client sends the token. Winsock (WSOCK32.DLL) is loaded at run
//! time, so the game itself never imports networking. A small window shows that the agent is
//! running; closing it stops the agent. Every command is logged to AGENT.TXT.
//!
//! Protocol (text lines ending in `\n`; replies start with `OK` or `ERR`):
//!
//! | request | reply |
//! |---|---|
//! | `TOKEN <secret>` | `OK ascent-agent <version>` (anything else first closes the connection) |
//! | `PUT <len> <path>` + `len` bytes | `OK` |
//! | `GET <path>` | `OK <len>` + `len` bytes |
//! | `LS <dir>` | `OK <len>` + text: one `D\|F <size> <name>` line per entry |
//! | `DEL <path>`, `MKDIR <path>`, `RMDIR <path>` | `OK` |
//! | `CD <dir>` | `OK` (working directory for `RUN`) |
//! | `RUN <wait_ms> <command line>` | `OK pid <pid> exit <code>` or `OK pid <pid> running` |
//! | `WAIT <pid> <ms>` | `OK exit <code>` or `OK running` |
//! | `KILL <pid>` | `OK` (only processes this agent started) |
//! | `QUIT` | closes the connection; `EXIT` stops the agent |

use crate::win32::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn CreateProcessA(app: *const u8, cmd: *mut u8, pa: *mut c_void, ta: *mut c_void, inherit: BOOL, flags: u32, env: *mut c_void, cwd: *const u8, si: *mut STARTUPINFOA, pi: *mut PROCESS_INFORMATION) -> BOOL;
    fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> BOOL;
    fn TerminateProcess(h: HANDLE, code: u32) -> BOOL;
    fn FindFirstFileA(pattern: *const u8, fd: *mut WIN32_FIND_DATAA) -> HANDLE;
    fn FindNextFileA(h: HANDLE, fd: *mut WIN32_FIND_DATAA) -> BOOL;
    fn FindClose(h: HANDLE) -> BOOL;
    fn DeleteFileA(path: *const u8) -> BOOL;
    fn CreateDirectoryA(path: *const u8, sa: *mut c_void) -> BOOL;
    fn RemoveDirectoryA(path: *const u8) -> BOOL;
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
}

const WS_CHILD: u32 = 0x4000_0000;

#[link(name = "user32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn GetMessageA(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> BOOL;
    fn PostMessageA(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> BOOL;
}

const WM_CLOSE: u32 = 0x0010;
/// The agent window, so the network thread can close it on EXIT.
static mut WINDOW: HWND = core::ptr::null_mut();

#[repr(C)]
struct STARTUPINFOA {
    cb: u32,
    reserved: *mut u8,
    desktop: *mut u8,
    title: *mut u8,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    xchars: u32,
    ychars: u32,
    fill: u32,
    flags: u32,
    show: u16,
    reserved2: u16,
    reserved3: *mut u8,
    stdin: HANDLE,
    stdout: HANDLE,
    stderr: HANDLE,
}
const _: () = assert!(core::mem::size_of::<STARTUPINFOA>() == 68);

#[repr(C)]
struct PROCESS_INFORMATION {
    process: HANDLE,
    thread: HANDLE,
    pid: u32,
    tid: u32,
}

#[repr(C)]
struct WIN32_FIND_DATAA {
    attrs: u32,
    times: [u32; 6],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [u8; 260],
    alt: [u8; 14],
}
const _: () = assert!(core::mem::size_of::<WIN32_FIND_DATAA>() == 320);

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const STILL_ACTIVE: u32 = 259;

// Winsock 1.1, resolved from WSOCK32.DLL at run time.
type Sock = usize;
const INVALID_SOCKET: Sock = !0;
#[repr(C)]
struct SockAddrIn {
    family: u16,
    port_be: u16,
    addr: [u8; 4],
    zero: [u8; 8],
}
#[derive(Clone, Copy)]
struct Ws {
    startup: unsafe extern "system" fn(u16, *mut u8) -> i32,
    socket: unsafe extern "system" fn(i32, i32, i32) -> Sock,
    bind: unsafe extern "system" fn(Sock, *const SockAddrIn, i32) -> i32,
    listen: unsafe extern "system" fn(Sock, i32) -> i32,
    accept: unsafe extern "system" fn(Sock, *mut SockAddrIn, *mut i32) -> Sock,
    recv: unsafe extern "system" fn(Sock, *mut u8, i32, i32) -> i32,
    send: unsafe extern "system" fn(Sock, *const u8, i32, i32) -> i32,
    close: unsafe extern "system" fn(Sock) -> i32,
}

unsafe fn load_winsock() -> Option<Ws> {
    let lib = LoadLibraryA(b"WSOCK32.DLL\0".as_ptr());
    if lib.is_null() {
        return None;
    }
    let f = |n: &[u8]| {
        let p = GetProcAddress(lib, n.as_ptr());
        (!p.is_null()).then_some(p)
    };
    Some(Ws {
        startup: core::mem::transmute(f(b"WSAStartup\0")?),
        socket: core::mem::transmute(f(b"socket\0")?),
        bind: core::mem::transmute(f(b"bind\0")?),
        listen: core::mem::transmute(f(b"listen\0")?),
        accept: core::mem::transmute(f(b"accept\0")?),
        recv: core::mem::transmute(f(b"recv\0")?),
        send: core::mem::transmute(f(b"send\0")?),
        close: core::mem::transmute(f(b"closesocket\0")?),
    })
}

struct Agent {
    ws: Ws,
    token: String,
    port: u16,
    allow: [u8; 4],
    cwd: Vec<u8>,
    started: Vec<(u32, HANDLE)>,
}

static mut AGENT: Option<Agent> = None;
static mut STOP: bool = false;

/// Parses `/token:`, `/port:`, `/allow:` (case kept for the token).
fn options(cmdline: &[u8]) -> (Option<String>, u16, [u8; 4]) {
    let s = core::str::from_utf8(crate::fly::args_of(cmdline)).unwrap_or("");
    let (mut token, mut port, mut allow) = (None, 7300u16, [192, 168, 1, 9]);
    for t in s.split([' ', '\t']).filter(|t| !t.is_empty()) {
        let t = t.trim_start_matches(['/', '-']);
        let low = t.to_ascii_lowercase();
        if low.starts_with("token:") {
            token = Some(String::from(&t[6..]));
        } else if let Some(p) = low.strip_prefix("port:") {
            port = p.parse().unwrap_or(port);
        } else if let Some(a) = low.strip_prefix("allow:") {
            let parts: Vec<u8> = a.split('.').filter_map(|x| x.parse().ok()).collect();
            if parts.len() == 4 {
                allow = [parts[0], parts[1], parts[2], parts[3]];
            }
        }
    }
    (token, port, allow)
}

pub fn run(cmdline: &[u8]) -> u32 {
    let (token, port, allow) = options(cmdline);
    let Some(token) = token.filter(|t| t.len() >= 8) else {
        msg_box("ASCENT95 /agent needs /token:SECRET (8 characters or more).");
        return 1;
    };
    let Some(ws) = (unsafe { load_winsock() }) else {
        msg_box("ASCENT95 /agent: WSOCK32.DLL (TCP/IP networking) is not installed.");
        return 1;
    };
    log!("Ascent agent {} on port {}, allowing {}.{}.{}.{}", env!("CARGO_PKG_VERSION"), port, allow[0], allow[1], allow[2], allow[3]);
    unsafe {
        AGENT = Some(Agent { ws, token, port, allow, cwd: crate::exe_dir(), started: Vec::new() });
        let mut id = 0u32;
        let th = CreateThread(null_mut(), 0x10000, net_thread, null_mut(), 0, &mut id);
        if th.is_null() {
            msg_box("ASCENT95 /agent: could not start the network thread.");
            return 1;
        }
    }
    window(port, allow);
    unsafe { STOP = true };
    0
}

fn msg_box(text: &str) {
    let mut t = Vec::from(text.as_bytes());
    t.push(0);
    unsafe { MessageBoxA(null_mut(), t.as_ptr(), b"Ascent agent\0".as_ptr(), MB_ICONERROR) };
}

unsafe extern "system" fn agent_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcA(hwnd, msg, w, l)
}

/// The "agent running" window; returns when it is closed (or the agent gets EXIT).
fn window(port: u16, allow: [u8; 4]) {
    unsafe {
        let hinst = GetModuleHandleA(null());
        let class = b"AscentAgent\0";
        let wc = WNDCLASSA {
            style: 0,
            lpfnWndProc: agent_wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorA(null_mut(), IDC_ARROW as *const u8),
            hbrBackground: 16 as HBRUSH, // COLOR_BTNFACE + 1
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassA(&wc);
        let hwnd = CreateWindowExA(0, class.as_ptr(), b"Ascent agent\0".as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, 420, 110, null_mut(), null_mut(), hinst, null_mut());
        let text = alloc::format!("Listening on TCP port {} for {}.{}.{}.{}.\nClose this window to stop the agent.\0", port, allow[0], allow[1], allow[2], allow[3]);
        CreateWindowExA(0, b"STATIC\0".as_ptr(), text.as_ptr(), WS_CHILD | WS_VISIBLE, 12, 12, 390, 40, hwnd, null_mut(), hinst, null_mut());
        WINDOW = hwnd;
        let mut msg: MSG = core::mem::zeroed();
        while GetMessageA(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    }
}

unsafe extern "system" fn net_thread(_: *mut c_void) -> u32 {
    let a = (*core::ptr::addr_of_mut!(AGENT)).as_mut().unwrap();
    let mut wsadata = [0u8; 512];
    if (a.ws.startup)(0x0101, wsadata.as_mut_ptr()) != 0 {
        log!("WSAStartup failed");
        return 1;
    }
    let ls = (a.ws.socket)(2, 1, 6); // AF_INET, SOCK_STREAM, IPPROTO_TCP
    let sa = SockAddrIn { family: 2, port_be: a.port.to_be(), addr: [0; 4], zero: [0; 8] };
    if ls == INVALID_SOCKET || (a.ws.bind)(ls, &sa, 16) != 0 || (a.ws.listen)(ls, 1) != 0 {
        log!("could not listen on port {}", a.port);
        crate::rt::flush_log();
        msg_box("ASCENT95 /agent: could not listen on the port (already in use?).");
        STOP = true;
        PostMessageA(WINDOW, WM_CLOSE, 0, 0);
        return 1;
    }
    log!("listening");
    crate::rt::flush_log();
    while !STOP {
        let mut peer = SockAddrIn { family: 0, port_be: 0, addr: [0; 4], zero: [0; 8] };
        let mut len = 16i32;
        let s = (a.ws.accept)(ls, &mut peer, &mut len);
        if s == INVALID_SOCKET {
            Sleep(100);
            continue;
        }
        if peer.addr != a.allow {
            log!("refused {}.{}.{}.{}", peer.addr[0], peer.addr[1], peer.addr[2], peer.addr[3]);
            (a.ws.close)(s);
            continue;
        }
        log!("connection from {}.{}.{}.{}", peer.addr[0], peer.addr[1], peer.addr[2], peer.addr[3]);
        let mut c = Conn { ws: a.ws, s, buf: Vec::new() };
        let ok = c.line().map(|l| l.strip_prefix("TOKEN ").is_some_and(|t| t == a.token)).unwrap_or(false);
        if ok {
            c.reply(&alloc::format!("OK ascent-agent {}", env!("CARGO_PKG_VERSION")));
            serve(a, &mut c);
        } else {
            log!("bad token");
        }
        (a.ws.close)(s);
        crate::rt::flush_log();
    }
    0
}

struct Conn {
    ws: Ws,
    s: Sock,
    buf: Vec<u8>,
}

impl Conn {
    fn fill(&mut self) -> bool {
        let mut tmp = [0u8; 4096];
        let n = unsafe { (self.ws.recv)(self.s, tmp.as_mut_ptr(), tmp.len() as i32, 0) };
        if n <= 0 {
            return false;
        }
        self.buf.extend_from_slice(&tmp[..n as usize]);
        true
    }
    fn line(&mut self) -> Option<String> {
        loop {
            if let Some(i) = self.buf.iter().position(|&c| c == b'\n') {
                let l: Vec<u8> = self.buf.drain(..=i).collect();
                let l = String::from_utf8_lossy(&l[..i]).trim_end_matches('\r').into();
                return Some(l);
            }
            if self.buf.len() > 8192 || !self.fill() {
                return None;
            }
        }
    }
    fn bytes(&mut self, n: usize) -> Option<Vec<u8>> {
        while self.buf.len() < n {
            if !self.fill() {
                return None;
            }
        }
        Some(self.buf.drain(..n).collect())
    }
    fn send_all(&mut self, mut d: &[u8]) -> bool {
        while !d.is_empty() {
            let n = unsafe { (self.ws.send)(self.s, d.as_ptr(), d.len().min(16384) as i32, 0) };
            if n <= 0 {
                return false;
            }
            d = &d[n as usize..];
        }
        true
    }
    fn reply(&mut self, l: &str) -> bool {
        let mut v = Vec::from(l.as_bytes());
        v.push(b'\n');
        self.send_all(&v)
    }
    fn payload(&mut self, data: &[u8]) -> bool {
        self.reply(&alloc::format!("OK {}", data.len())) && self.send_all(data)
    }
}

fn cpath(p: &str) -> Vec<u8> {
    let mut v = Vec::from(p.as_bytes());
    v.push(0);
    v
}

fn serve(a: &mut Agent, c: &mut Conn) {
    while let Some(l) = c.line() {
        let (cmd, rest) = l.split_once(' ').unwrap_or((l.as_str(), ""));
        let cmd = cmd.to_ascii_uppercase();
        log!("> {} {}", cmd, if cmd == "PUT" { rest.split_once(' ').map_or(rest, |x| x.1) } else { rest });
        let ok = match cmd.as_str() {
            "PUT" => {
                let Some((n, path)) = rest.split_once(' ') else { c.reply("ERR usage: PUT <len> <path>"); continue };
                let Ok(n) = n.parse::<usize>() else { c.reply("ERR bad length"); continue };
                let Some(data) = c.bytes(n) else { return };
                if crate::write_file(&cpath(path), &data) { c.reply("OK") } else { c.reply(&alloc::format!("ERR write failed ({})", unsafe { GetLastError() })) }
            }
            "GET" => match crate::read_file(&cpath(rest)) {
                Ok(d) => c.payload(&d),
                Err(e) => c.reply(&alloc::format!("ERR read failed ({e})")),
            },
            "LS" => {
                let mut pat = String::from(rest.trim_end_matches('\\'));
                pat.push_str("\\*.*");
                let mut out = String::new();
                unsafe {
                    let mut fd: WIN32_FIND_DATAA = core::mem::zeroed();
                    let h = FindFirstFileA(cpath(&pat).as_ptr(), &mut fd);
                    if h != INVALID_HANDLE_VALUE {
                        loop {
                            let end = fd.name.iter().position(|&b| b == 0).unwrap_or(260);
                            let name = String::from_utf8_lossy(&fd.name[..end]);
                            let kind = if fd.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 { 'D' } else { 'F' };
                            out.push_str(&alloc::format!("{} {} {}\n", kind, fd.size_low, name));
                            if FindNextFileA(h, &mut fd) == 0 {
                                break;
                            }
                        }
                        FindClose(h);
                    }
                }
                c.payload(out.as_bytes())
            }
            "DEL" => simple(c, unsafe { DeleteFileA(cpath(rest).as_ptr()) }),
            "MKDIR" => simple(c, unsafe { CreateDirectoryA(cpath(rest).as_ptr(), null_mut()) }),
            "RMDIR" => simple(c, unsafe { RemoveDirectoryA(cpath(rest).as_ptr()) }),
            "CD" => {
                a.cwd = Vec::from(rest.as_bytes());
                c.reply("OK")
            }
            "RUN" => {
                let Some((ms, cmdl)) = rest.split_once(' ') else { c.reply("ERR usage: RUN <wait_ms> <command line>"); continue };
                let wait: u32 = ms.parse().unwrap_or(0);
                let mut cl = cpath(cmdl);
                let mut cwd = a.cwd.clone();
                cwd.push(0);
                unsafe {
                    let mut si: STARTUPINFOA = core::mem::zeroed();
                    si.cb = core::mem::size_of::<STARTUPINFOA>() as u32;
                    let mut pi: PROCESS_INFORMATION = core::mem::zeroed();
                    if CreateProcessA(null(), cl.as_mut_ptr(), null_mut(), null_mut(), 0, 0, null_mut(), cwd.as_ptr(), &mut si, &mut pi) == 0 {
                        c.reply(&alloc::format!("ERR CreateProcess failed ({})", GetLastError()))
                    } else {
                        CloseHandle(pi.thread);
                        a.started.push((pi.pid, pi.process));
                        let st = status(pi.process, wait);
                        c.reply(&alloc::format!("OK pid {} {}", pi.pid, st))
                    }
                }
            }
            "WAIT" => {
                let mut it = rest.split(' ');
                let pid: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                let ms: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                match a.started.iter().find(|p| p.0 == pid) {
                    Some(&(_, h)) => {
                        let st = status(h, ms);
                        c.reply(&alloc::format!("OK {st}"))
                    }
                    None => c.reply("ERR not a process this agent started"),
                }
            }
            "KILL" => {
                let pid: u32 = rest.trim().parse().unwrap_or(0);
                match a.started.iter().find(|p| p.0 == pid) {
                    Some(&(_, h)) => simple(c, unsafe { TerminateProcess(h, 1) }),
                    None => c.reply("ERR not a process this agent started"),
                }
            }
            "QUIT" => return,
            "EXIT" => {
                c.reply("OK");
                unsafe {
                    STOP = true;
                    PostMessageA(WINDOW, WM_CLOSE, 0, 0);
                }
                return;
            }
            _ => c.reply("ERR unknown command"),
        };
        if !ok {
            return;
        }
    }
}

fn simple(c: &mut Conn, r: BOOL) -> bool {
    if r != 0 { c.reply("OK") } else { c.reply(&alloc::format!("ERR failed ({})", unsafe { GetLastError() })) }
}

/// Waits up to `ms` for the process: "exit <code>" or "running".
fn status(h: HANDLE, ms: u32) -> String {
    unsafe {
        if ms > 0 {
            WaitForSingleObject(h, ms);
        }
        let mut code = 0u32;
        GetExitCodeProcess(h, &mut code);
        if code == STILL_ACTIVE { String::from("running") } else { alloc::format!("exit {code}") }
    }
}
