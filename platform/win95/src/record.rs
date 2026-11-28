//! Frame and sound recorder for the test machines (`/record:PORT[,MB]`, `/fps` for the
//! counter): a video of the game running on the real thing, stitched afterwards by
//! `tools/record/rec2mp4.py`.
//!
//! Every frame shown (the back buffer as `unlock_back` releases it), every palette change
//! and every block the mixer produces go into one RAM ring - the test machines' disks are
//! slow - and a thread streams the ring over TCP to whoever connects (`tools/record/recsink.py`
//! on the agent's machine). Every record carries its time, so when the ring is full a frame
//! is dropped and counted and the video keeps its true pacing anyway. The frame is copied
//! out of video memory into a scratch buffer first (8-byte reads), then into the ring under
//! the lock the mixer shares, so the audio thread never waits for a video-memory read.
//!
//! Stream: the line `ASCREC1`, then records, all little-endian:
//! - `P` + 768 bytes: the 8-bit screen's palette (RGB, 8 bits per channel);
//! - `F` + t (u32, microseconds) + w (u16) + h (u16) + bpp (u8) + 3 pad + r, g, b masks
//!   (3 x u32, for 16-bit screens) + the pixels, `w * h * bpp / 8` bytes;
//! - `A` + t (u32 us) + rate (u32) + bytes (u32) + 16-bit stereo samples.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::win32::*;

#[link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    fn InitializeCriticalSection(cs: *mut c_void);
    fn EnterCriticalSection(cs: *mut c_void);
    fn LeaveCriticalSection(cs: *mut c_void);
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
    fn SetThreadPriority(h: HANDLE, prio: i32) -> BOOL;
}
const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

// Winsock 1.1 from WSOCK32.DLL, resolved at run time (as the agent does).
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
    send: unsafe extern "system" fn(Sock, *const u8, i32, i32) -> i32,
    close: unsafe extern "system" fn(Sock) -> i32,
    last_error: unsafe extern "system" fn() -> i32,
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
        send: core::mem::transmute(f(b"send\0")?),
        close: core::mem::transmute(f(b"closesocket\0")?),
        last_error: core::mem::transmute(f(b"WSAGetLastError\0")?),
    })
}

/// A byte ring: `head` and `tail` count bytes since the start (wrapping), the slot is
/// `pos & (cap - 1)`, so `cap` is a power of two. Producers push whole records under
/// `Recorder::cs`; the one consumer (the network thread) reads without it.
struct Ring {
    buf: *mut u8,
    cap: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    peak: AtomicUsize,
}

impl Ring {
    fn new(cap: usize) -> Self {
        let mut v = alloc::vec![0u8; cap];
        let buf = v.as_mut_ptr();
        core::mem::forget(v);
        Ring { buf, cap, head: AtomicUsize::new(0), tail: AtomicUsize::new(0), peak: AtomicUsize::new(0) }
    }
    /// Touches every page: a fresh ring is demand-zero pages and Windows 98 pages an idle
    /// one out to its slow disk within half a minute; faulting them back in while
    /// recording cost 6-8 ms a frame on the Compaq. Called right before recording starts.
    fn touch(&self) {
        for i in (0..self.cap).step_by(4096) {
            // SAFETY: inside the allocation; the producers are not running yet (not armed).
            unsafe {
                let p = self.buf.add(i);
                core::ptr::write_volatile(p, core::ptr::read_volatile(p));
            }
        }
    }
    fn used(&self) -> usize {
        self.head.load(Ordering::Acquire).wrapping_sub(self.tail.load(Ordering::Acquire))
    }
    /// Producer (under the lock): one record made of `parts`, or nothing if it does not fit.
    fn push(&self, parts: &[&[u8]]) -> bool {
        let n: usize = parts.iter().map(|p| p.len()).sum();
        let used = self.used();
        if self.cap - used < n {
            return false;
        }
        let mut pos = self.head.load(Ordering::Relaxed);
        for mut d in parts.iter().copied() {
            while !d.is_empty() {
                let i = pos & (self.cap - 1);
                let k = d.len().min(self.cap - i);
                // SAFETY: `i..i + k` is inside the ring and free (the consumer only reads
                // `tail..head`), and `d` is a live slice.
                unsafe { core::ptr::copy_nonoverlapping(d.as_ptr(), self.buf.add(i), k) };
                pos = pos.wrapping_add(k);
                d = &d[k..];
            }
        }
        self.head.store(pos, Ordering::Release);
        self.peak.fetch_max(used + n, Ordering::Relaxed);
        true
    }
    /// Consumer: the bytes readable without wrapping.
    fn readable(&self) -> &[u8] {
        let tail = self.tail.load(Ordering::Relaxed);
        let used = self.head.load(Ordering::Acquire).wrapping_sub(tail);
        let i = tail & (self.cap - 1);
        let n = used.min(self.cap - i);
        // SAFETY: `tail..tail + n` holds committed bytes no producer writes again until consumed.
        unsafe { core::slice::from_raw_parts(self.buf.add(i), n) }
    }
    fn consume(&self, n: usize) {
        self.tail.fetch_add(n, Ordering::Release);
    }
}

struct Recorder {
    ring: Ring,
    cs: UnsafeCell<[u32; 8]>,
    scratch: UnsafeCell<Vec<u8>>,
    ws: Ws,
    port: u16,
    t0: i64,
    freq: i64,
    frames: AtomicU32,
    dropped: AtomicU32,
    audio_blocks: AtomicU32,
    audio_dropped: AtomicU32,
    copy_us: AtomicU32,
    copy_max_us: AtomicU32,
    /// Bytes streamed so far, in KB (fits 32 bits).
    sent_kb: AtomicU32,
    connected: AtomicBool,
    /// Taking records (`arm`): until then the listener is up and nothing is recorded.
    armed: AtomicBool,
    stop: AtomicBool,
    done: AtomicBool,
    listener: AtomicUsize,
    thread: UnsafeCell<HANDLE>,
    error: UnsafeCell<Option<String>>,
}

unsafe impl Sync for Recorder {}

static mut REC: Option<Recorder> = None;
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn rec() -> Option<&'static Recorder> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: set once by `start` before ACTIVE, never replaced while ACTIVE.
    unsafe { (*core::ptr::addr_of!(REC)).as_ref() }
}

fn lock(r: &Recorder) -> Guard<'_> {
    unsafe { EnterCriticalSection(r.cs.get() as *mut c_void) };
    Guard(r)
}
struct Guard<'a>(&'a Recorder);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        unsafe { LeaveCriticalSection(self.0.cs.get() as *mut c_void) };
    }
}

fn qpc() -> i64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    c
}

fn now_us(r: &Recorder) -> u32 {
    ((qpc() - r.t0) * 1_000_000 / r.freq.max(1)) as u32
}

/// Recording? (cheap: one atomic load).
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Starts recording: a `mb` MB ring (rounded up to a power of two) and a listener on
/// `port` for the one receiver. `freq`: the QueryPerformance frequency.
pub fn start(port: u16, mb: u32, freq: i64) -> Result<(), String> {
    if active() {
        return Ok(());
    }
    let Some(ws) = (unsafe { load_winsock() }) else {
        return Err(String::from("WSOCK32.DLL (TCP/IP networking) is not installed"));
    };
    let mut wsadata = [0u8; 512];
    if unsafe { (ws.startup)(0x0101, wsadata.as_mut_ptr()) } != 0 {
        return Err(String::from("WSAStartup failed"));
    }
    let cap = (mb.clamp(1, 512) as usize * 1024 * 1024).next_power_of_two();
    let r = Recorder {
        ring: Ring::new(cap),
        cs: UnsafeCell::new([0; 8]),
        scratch: UnsafeCell::new(Vec::new()),
        ws,
        port,
        t0: qpc(),
        freq,
        frames: AtomicU32::new(0),
        dropped: AtomicU32::new(0),
        audio_blocks: AtomicU32::new(0),
        audio_dropped: AtomicU32::new(0),
        copy_us: AtomicU32::new(0),
        copy_max_us: AtomicU32::new(0),
        sent_kb: AtomicU32::new(0),
        connected: AtomicBool::new(false),
        armed: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        done: AtomicBool::new(false),
        listener: AtomicUsize::new(INVALID_SOCKET),
        thread: UnsafeCell::new(null_mut()),
        error: UnsafeCell::new(None),
    };
    unsafe {
        REC = Some(r);
        let r = (*core::ptr::addr_of!(REC)).as_ref().unwrap();
        // Initialised in its final place: a CRITICAL_SECTION must not move afterwards.
        InitializeCriticalSection(r.cs.get() as *mut c_void);
        let mut id = 0u32;
        let th = CreateThread(null_mut(), 0x10000, net_thread, null_mut(), 0, &mut id);
        if th.is_null() {
            REC = None;
            return Err(String::from("could not start the recorder thread"));
        }
        // Below the game: on a machine whose network port costs CPU per byte (the
        // Compaq's: a third of a P166 for 0.6 MB/s) the stream must not slow the game
        // down. The ring buffers what the thread cannot send; it drains after the run.
        SetThreadPriority(th, THREAD_PRIORITY_BELOW_NORMAL);
        *r.thread.get() = th;
    }
    ACTIVE.store(true, Ordering::Release);
    Ok(())
}

/// Starts taking records (time 0 of the recording), with the 8-bit screen's colours.
pub fn arm(pal: Option<&[[u8; 3]; 256]>) {
    let Some(r) = rec() else { return };
    if r.armed.load(Ordering::Acquire) || r.stop.load(Ordering::Relaxed) {
        return;
    }
    r.ring.touch();
    // SAFETY: `t0` is read by the producers only once `armed` is set (below, Release).
    unsafe { *(core::ptr::addr_of!(r.t0) as *mut i64) = qpc() };
    r.armed.store(true, Ordering::Release);
    if let Some(p) = pal {
        palette(p);
    }
}

/// Stops taking records (the stream goes on draining); `stop` ends it.
pub fn disarm() {
    if let Some(r) = rec() {
        r.armed.store(false, Ordering::Release);
    }
}

pub fn armed() -> bool {
    rec().is_some_and(|r| r.armed.load(Ordering::Relaxed))
}

/// The 8-bit screen's new colours.
pub fn palette(rgb: &[[u8; 3]; 256]) {
    let Some(r) = rec() else { return };
    if r.stop.load(Ordering::Relaxed) || !r.armed.load(Ordering::Acquire) {
        return;
    }
    let flat: &[u8] = unsafe { core::slice::from_raw_parts(rgb.as_ptr() as *const u8, 768) };
    let _g = lock(r);
    r.ring.push(&[b"P", flat]);
}

/// A frame as it leaves the CPU: the locked back buffer `p` (`pitch` bytes per row) of
/// `w` x `h` pixels at `bpp` bits, with the 16-bit channel masks.
pub fn frame(p: *const u8, pitch: usize, w: u32, h: u32, bpp: u32, masks: (u32, u32, u32)) {
    let Some(r) = rec() else { return };
    if r.stop.load(Ordering::Relaxed) || !r.armed.load(Ordering::Acquire) || (bpp != 8 && bpp != 16) {
        return;
    }
    let t = now_us(r);
    let ta = qpc();
    let row = (w as usize) * (bpp as usize / 8);
    let n = row * h as usize;
    // SAFETY: the video producer is the one thread that draws frames (the game loop).
    let scratch = unsafe { &mut *r.scratch.get() };
    if scratch.len() < n {
        scratch.resize(n, 0);
    }
    let q8 = row / 8;
    for y in 0..h as usize {
        unsafe {
            let src = p.add(y * pitch);
            let dst = scratch.as_mut_ptr().add(y * row);
            crate::fly::copy_qwords(dst, src, q8);
            for k in q8 * 8..row {
                *dst.add(k) = *src.add(k);
            }
        }
    }
    let mut hdr = [0u8; 25];
    hdr[0] = b'F';
    hdr[1..5].copy_from_slice(&t.to_le_bytes());
    hdr[5..7].copy_from_slice(&(w as u16).to_le_bytes());
    hdr[7..9].copy_from_slice(&(h as u16).to_le_bytes());
    hdr[9] = bpp as u8;
    hdr[13..17].copy_from_slice(&masks.0.to_le_bytes());
    hdr[17..21].copy_from_slice(&masks.1.to_le_bytes());
    hdr[21..25].copy_from_slice(&masks.2.to_le_bytes());
    let ok = {
        let _g = lock(r);
        r.ring.push(&[&hdr, &scratch[..n]])
    };
    if ok {
        r.frames.fetch_add(1, Ordering::Relaxed);
    } else {
        r.dropped.fetch_add(1, Ordering::Relaxed);
    }
    let us = ((qpc() - ta) * 1_000_000 / r.freq.max(1)) as u32;
    r.copy_us.fetch_add(us, Ordering::Relaxed);
    r.copy_max_us.fetch_max(us, Ordering::Relaxed);
}

/// A block the mixer just produced (16-bit interleaved stereo at `rate`).
pub fn audio(rate: u32, samples: &[i16]) {
    let Some(r) = rec() else { return };
    if r.stop.load(Ordering::Relaxed) || !r.armed.load(Ordering::Acquire) {
        return;
    }
    let t = now_us(r);
    let bytes: &[u8] = unsafe { core::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 2) };
    let mut hdr = [0u8; 13];
    hdr[0] = b'A';
    hdr[1..5].copy_from_slice(&t.to_le_bytes());
    hdr[5..9].copy_from_slice(&rate.to_le_bytes());
    hdr[9..13].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    let ok = {
        let _g = lock(r);
        r.ring.push(&[&hdr, bytes])
    };
    if ok {
        r.audio_blocks.fetch_add(1, Ordering::Relaxed);
    } else {
        r.audio_dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// Stops taking records, waits (up to `timeout_ms`) for the ring to drain to the receiver
/// and returns the summary for the log. `None` when nothing was recording.
pub fn stop(timeout_ms: u32) -> Option<String> {
    let r = rec()?;
    r.stop.store(true, Ordering::Release);
    let t0 = qpc();
    let mut waited_ms = 0u32;
    while !r.done.load(Ordering::Acquire) && waited_ms < timeout_ms {
        if !r.connected.load(Ordering::Relaxed) {
            // Nobody came: unblock `accept`.
            let ls = r.listener.swap(INVALID_SOCKET, Ordering::AcqRel);
            if ls != INVALID_SOCKET {
                unsafe { (r.ws.close)(ls) };
            }
        }
        unsafe { Sleep(50) };
        waited_ms += 50;
    }
    unsafe {
        let th = *r.thread.get();
        if !th.is_null() {
            WaitForSingleObject(th, 2000);
            CloseHandle(th);
        }
    }
    ACTIVE.store(false, Ordering::Release);
    let frames = r.frames.load(Ordering::Relaxed);
    let drain_s = (qpc() - t0) as f32 / r.freq.max(1) as f32;
    let mut s = String::new();
    let _ = core::fmt::Write::write_fmt(
        &mut s,
        format_args!(
            "{} frames ({} dropped), {} sound blocks ({} dropped); {} KB streamed{}, ring {} of {} KB at its fullest; frame copy {} us average, {} us max; drained in {:.1} s{}",
            frames,
            r.dropped.load(Ordering::Relaxed),
            r.audio_blocks.load(Ordering::Relaxed),
            r.audio_dropped.load(Ordering::Relaxed),
            r.sent_kb.load(Ordering::Relaxed),
            if r.connected.load(Ordering::Relaxed) { "" } else { " (no receiver connected)" },
            r.ring.peak.load(Ordering::Relaxed) / 1024,
            r.ring.cap / 1024,
            r.copy_us.load(Ordering::Relaxed) / frames.max(1),
            r.copy_max_us.load(Ordering::Relaxed),
            drain_s,
            match unsafe { &*r.error.get() } {
                Some(e) => alloc::format!("; {}", e),
                None if r.done.load(Ordering::Relaxed) => String::new(),
                None => String::from("; TIMED OUT with data left"),
            }
        ),
    );
    Some(s)
}

unsafe extern "system" fn net_thread(_: *mut c_void) -> u32 {
    let r = (*core::ptr::addr_of!(REC)).as_ref().unwrap();
    let ws = r.ws;
    let fail = |msg: String| {
        *r.error.get() = Some(msg);
        r.done.store(true, Ordering::Release);
        1
    };
    let ls = (ws.socket)(2, 1, 6); // AF_INET, SOCK_STREAM, IPPROTO_TCP
    let sa = SockAddrIn { family: 2, port_be: r.port.to_be(), addr: [0; 4], zero: [0; 8] };
    if ls == INVALID_SOCKET || (ws.bind)(ls, &sa, 16) != 0 || (ws.listen)(ls, 1) != 0 {
        return fail(alloc::format!("could not listen on port {} (Winsock error {})", r.port, (ws.last_error)()));
    }
    r.listener.store(ls, Ordering::Release);
    let mut peer = SockAddrIn { family: 0, port_be: 0, addr: [0; 4], zero: [0; 8] };
    let mut len = 16i32;
    let s = (ws.accept)(ls, &mut peer, &mut len);
    if s == INVALID_SOCKET {
        return fail(if r.stop.load(Ordering::Relaxed) { String::from("no receiver connected") } else { alloc::format!("accept failed (Winsock error {})", (ws.last_error)()) });
    }
    r.connected.store(true, Ordering::Release);
    let ls = r.listener.swap(INVALID_SOCKET, Ordering::AcqRel);
    if ls != INVALID_SOCKET {
        (ws.close)(ls);
    }
    let send_all = |mut d: &[u8]| -> bool {
        while !d.is_empty() {
            let n = (ws.send)(s, d.as_ptr(), d.len().min(16384) as i32, 0);
            if n <= 0 {
                return false;
            }
            d = &d[n as usize..];
        }
        true
    };
    if !send_all(b"ASCREC1\n") {
        (ws.close)(s);
        return fail(String::from("the receiver went away"));
    }
    let mut acc = 0usize;
    loop {
        let d = r.ring.readable();
        if d.is_empty() {
            if r.stop.load(Ordering::Acquire) && r.ring.used() == 0 {
                break;
            }
            Sleep(5);
            continue;
        }
        let n = d.len().min(65536);
        if !send_all(&d[..n]) {
            (ws.close)(s);
            return fail(alloc::format!("send failed (Winsock error {})", (ws.last_error)()));
        }
        r.ring.consume(n);
        acc += n;
        if acc >= 1024 {
            r.sent_kb.fetch_add((acc / 1024) as u32, Ordering::Relaxed);
            acc %= 1024;
        }
    }
    (ws.close)(s);
    r.done.store(true, Ordering::Release);
    0
}
