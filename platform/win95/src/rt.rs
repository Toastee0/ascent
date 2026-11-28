//! Tiny runtime replacing the C runtime: entry point, x87 setup, global
//! allocator over the Win32 process heap, panic handler, `_fltused`, and a
//! log that ends up in RESULT.TXT.

use crate::win32::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::fmt::Write;

// ------------------------------------------------------------------ entry

/// PE entry point (`/ENTRY:ascent_start`). Windows calls it with no arguments
/// on the main thread's stack; there is no CRT, so we set up the FPU ourselves
/// and finish with ExitProcess.
#[no_mangle]
pub extern "C" fn ascent_start() -> ! {
    unsafe {
        // x87 control word 0x027F: all exceptions masked, round to nearest,
        // 53-bit precision so f64 arithmetic rounds like IEEE double. The
        // Win95 initial state is not guaranteed to match what the MS CRT
        // (_fpreset) would have set, so do it explicitly.
        let cw: u16 = 0x027F;
        core::arch::asm!("fninit", "fldcw word ptr [{0}]", in(reg) &cw);
    }
    let code = crate::ascent_main();
    unsafe { ExitProcess(code) }
}

// Stack probe. For 32-bit Windows, LLVM (MinGW triple) calls `_alloca` for any
// frame larger than 4 KB, with EAX = bytes; it must touch every page from the
// old ESP downwards and return with ESP lowered by EAX. Windows 95 grows a
// thread stack through a single guard page, so skipping a page faults: this
// probe is required, not an optimisation. Same algorithm as libgcc's
// ___chkstk (cygwin.S) / MSVC's _chkstk. (x86 C symbols get a leading '_'.)
core::arch::global_asm!(
    ".globl __alloca",
    "__alloca:",
    "    push ecx",
    "    lea ecx, [esp + 8]",       // ESP of the caller before the call
    "    cmp eax, 0x1000",
    "    jb 3f",
    "2:  sub ecx, 0x1000",
    "    or dword ptr [ecx], 0",    // touch the page
    "    sub eax, 0x1000",
    "    cmp eax, 0x1000",
    "    ja 2b",
    "3:  sub ecx, eax",
    "    or dword ptr [ecx], 0",
    "    mov eax, esp",
    "    mov esp, ecx",             // new stack pointer
    "    mov ecx, dword ptr [eax]",     // restore ECX
    "    mov eax, dword ptr [eax + 4]", // return address
    "    push eax",
    "    ret",
);

// ------------------------------------------------------------------ heap

/// Global allocator over `HeapAlloc(GetProcessHeap())`.
///
/// The Win32 heap guarantees 8-byte alignment. Larger alignments are served by
/// over-allocating and storing the original pointer just below the returned
/// block. The Win95 heap is slow with many small blocks, so the game should
/// allocate big arenas and sub-allocate (see README).
pub struct Win32Heap;

const HEAP_ALIGN: usize = 8;

unsafe impl GlobalAlloc for Win32Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= HEAP_ALIGN {
            return HeapAlloc(GetProcessHeap(), 0, layout.size()) as *mut u8;
        }
        let total = layout.size() + layout.align() + core::mem::size_of::<usize>();
        let raw = HeapAlloc(GetProcessHeap(), 0, total) as *mut u8;
        if raw.is_null() {
            return raw;
        }
        let start = raw as usize + core::mem::size_of::<usize>();
        let aligned = (start + layout.align() - 1) & !(layout.align() - 1);
        *((aligned - core::mem::size_of::<usize>()) as *mut *mut u8) = raw;
        aligned as *mut u8
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let raw = if layout.align() <= HEAP_ALIGN {
            ptr
        } else {
            *((ptr as usize - core::mem::size_of::<usize>()) as *mut *mut u8)
        };
        HeapFree(GetProcessHeap(), 0, raw as *mut c_void);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.align() <= HEAP_ALIGN {
            return HeapReAlloc(GetProcessHeap(), 0, ptr as *mut c_void, new_size) as *mut u8;
        }
        let new_layout = Layout::from_size_align_unchecked(new_size, layout.align());
        let new = self.alloc(new_layout);
        if !new.is_null() {
            core::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
            self.dealloc(ptr, layout);
        }
        new
    }
}

#[global_allocator]
static HEAP: Win32Heap = Win32Heap;

// ------------------------------------------------------------------ log

static mut LOG: Option<String> = None;
/// Guards LOG: the watchdog thread may flush while the main thread logs.
static LOG_LOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn lock_log() {
    while LOG_LOCK.swap(true, core::sync::atomic::Ordering::Acquire) {
        unsafe { Sleep(1) };
    }
}
fn unlock_log() {
    LOG_LOCK.store(false, core::sync::atomic::Ordering::Release);
}
static mut LOG_PATH: Option<Vec<u8>> = None;
pub static mut TEST_MODE: bool = false;

#[allow(static_mut_refs)]
pub fn log_str(s: &str) {
    unsafe {
        lock_log();
        let l = LOG.get_or_insert_with(String::new);
        l.push_str(s);
        l.push_str("\r\n");
        unlock_log();
        let mut z: Vec<u8> = Vec::with_capacity(s.len() + 3);
        z.extend_from_slice(s.as_bytes());
        z.extend_from_slice(b"\r\n\0");
        OutputDebugStringA(z.as_ptr());
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        let mut s = alloc::string::String::new();
        let _ = core::fmt::Write::write_fmt(&mut s, format_args!($($arg)*));
        $crate::rt::log_str(&s);
    }};
}

/// Sets the RESULT.TXT path (NUL terminated) so the panic handler can flush too.
pub fn set_log_path(path: Vec<u8>) {
    unsafe { LOG_PATH = Some(path) };
}

/// Writes the whole log to RESULT.TXT (overwrites). Returns false on failure.
#[allow(static_mut_refs)]
pub fn flush_log() -> bool {
    unsafe {
        lock_log();
        let ok = match (LOG_PATH.as_ref(), LOG.as_ref()) {
            (Some(path), Some(text)) => crate::write_file(path, text.as_bytes()),
            _ => false,
        };
        unlock_log();
        ok
    }
}

/// The log so far (for showing on screen).
#[allow(static_mut_refs)]
pub fn log_text() -> &'static str {
    unsafe { LOG.as_deref().unwrap_or("") }
}

// ------------------------------------------------------------------ watchdog

/// Set by the program when it has finished cleanly, so the watchdog stands down.
pub static WATCHDOG_DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static mut WATCHDOG_MS: u32 = 30_000;

unsafe extern "system" fn watchdog_thread(_: *mut c_void) -> u32 {
    let ms = WATCHDOG_MS;
    let mut waited = 0;
    while waited < ms {
        Sleep(250);
        waited += 250;
        if WATCHDOG_DONE.load(core::sync::atomic::Ordering::Acquire) {
            return 0;
        }
    }
    // Hung (driver, D3D, message loop...). Write the log first: it's the only thing
    // that matters for a remote tester. Then exit; DirectDraw's process-detach
    // cleanup (DDHELP on Win95) restores the display mode of an exclusive-mode app.
    log_str("WATCHDOG: time limit reached, forcing exit (code 4). The run did not finish.");
    log_str("RESULT: FAIL (watchdog)");
    flush_log();
    ExitProcess(4)
}

/// Starts a thread that writes RESULT.TXT and exits the process after `secs`.
pub fn start_watchdog(secs: u32) -> bool {
    unsafe {
        WATCHDOG_MS = secs * 1000;
        let mut id = 0u32;
        let h = CreateThread(core::ptr::null_mut(), 0x10000, watchdog_thread, core::ptr::null_mut(), 0, &mut id);
        !h.is_null()
    }
}

/// Called by the panic handler before exiting (e.g. to restore the display mode).
pub static mut PANIC_CLEANUP: Option<fn()> = None;

// ------------------------------------------------------------------ panic

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut msg = String::new();
    let _ = write!(msg, "PANIC: {}", info);
    log_str(&msg);
    log_str("RESULT: FAIL (panic)");
    flush_log();
    unsafe {
        if let Some(f) = core::ptr::replace(&raw mut PANIC_CLEANUP, None) {
            f();
            flush_log();
        }
        if !TEST_MODE {
            msg.push('\0');
            MessageBoxA(core::ptr::null_mut(), msg.as_ptr(), b"Ascent95\0".as_ptr(), MB_OK | MB_ICONERROR);
        }
        ExitProcess(3)
    }
}
