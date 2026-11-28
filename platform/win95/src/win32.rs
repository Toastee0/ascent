//! Minimal Win32 FFI for Windows 95 OSR2.
//!
//! Every function here is an ANSI ("A") or charset-neutral API that ships in the
//! Windows 95 retail/OSR2 DLLs. Imports use `raw-dylib`, so rustc writes the
//! import libraries itself: no Visual Studio, no Windows SDK, no dlltool.
//! `import_name_type = "undecorated"` is required on x86: system DLLs export
//! `CreateFileA`, not `_CreateFileA@28`.
//!
//! Adding a function? Also check it against `win95-exports.txt` (the build fails
//! otherwise) and against the Win95 notes in README.md.

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms, dead_code)]

use core::ffi::c_void;

pub type BOOL = i32;
pub type HANDLE = *mut c_void;
pub type HWND = *mut c_void;
pub type HDC = *mut c_void;
pub type HINSTANCE = *mut c_void;
pub type HMODULE = *mut c_void;
pub type HICON = *mut c_void;
pub type HCURSOR = *mut c_void;
pub type HBRUSH = *mut c_void;
pub type HMENU = *mut c_void;
pub type HGDIOBJ = *mut c_void;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type WNDPROC = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_SHARE_READ: u32 = 1;
pub const CREATE_ALWAYS: u32 = 2;
pub const OPEN_EXISTING: u32 = 3;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

pub const CS_HREDRAW: u32 = 2;
pub const CS_VREDRAW: u32 = 1;
pub const CS_OWNDC: u32 = 0x20;
pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_EX_TOPMOST: u32 = 0x8;
pub const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
pub const SW_SHOW: i32 = 5;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_ACTIVATEAPP: u32 = 0x001C;
pub const WM_SETCURSOR: u32 = 0x0020;
pub const VK_ESCAPE: usize = 0x1B;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const PAGE_READONLY: u32 = 0x02;
pub const FILE_MAP_READ: u32 = 0x04;
pub const PM_REMOVE: u32 = 1;
pub const IDC_ARROW: usize = 32512;
pub const COLOR_WINDOW: usize = 5;
pub const MB_OK: u32 = 0;
pub const MB_ICONERROR: u32 = 0x10;
pub const BI_RGB: u32 = 0;
pub const DIB_RGB_COLORS: u32 = 0;
pub const SRCCOPY: u32 = 0x00CC_0020;
pub const TRANSPARENT: i32 = 1;
pub const OPAQUE: i32 = 2;

#[repr(C)]
pub struct WNDCLASSA {
    pub style: u32,
    pub lpfnWndProc: WNDPROC,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HINSTANCE,
    pub hIcon: HICON,
    pub hCursor: HCURSOR,
    pub hbrBackground: HBRUSH,
    pub lpszMenuName: *const u8,
    pub lpszClassName: *const u8,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt: POINT,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

/// BITMAPINFO with a full 256-entry colour table (RGBQUAD = [b, g, r, 0]).
#[repr(C)]
pub struct BITMAPINFO256 {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [[u8; 4]; 256],
}

/// `GlobalMemoryStatus` result (bytes; Win95 has no 64-bit variant).
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct MEMORYSTATUS {
    pub length: u32,
    pub memory_load: u32,
    pub total_phys: u32,
    pub avail_phys: u32,
    pub total_page_file: u32,
    pub avail_page_file: u32,
    pub total_virtual: u32,
    pub avail_virtual: u32,
}

/// Current system memory figures.
pub fn memory_status() -> MEMORYSTATUS {
    let mut m = MEMORYSTATUS { length: core::mem::size_of::<MEMORYSTATUS>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatus(&mut m) };
    m
}

#[link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    pub fn GetModuleHandleA(name: *const u8) -> HMODULE;
    pub fn GetModuleFileNameA(module: HMODULE, buf: *mut u8, size: u32) -> u32;
    pub fn GetCommandLineA() -> *const u8;
    pub fn ExitProcess(code: u32) -> !;
    pub fn GetLastError() -> u32;
    pub fn GetProcessHeap() -> HANDLE;
    pub fn HeapAlloc(heap: HANDLE, flags: u32, bytes: usize) -> *mut c_void;
    pub fn HeapReAlloc(heap: HANDLE, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void;
    pub fn HeapFree(heap: HANDLE, flags: u32, mem: *mut c_void) -> BOOL;
    pub fn CreateFileA(
        name: *const u8,
        access: u32,
        share: u32,
        sa: *mut c_void,
        disposition: u32,
        flags: u32,
        template: HANDLE,
    ) -> HANDLE;
    pub fn ReadFile(h: HANDLE, buf: *mut c_void, n: u32, read: *mut u32, ov: *mut c_void) -> BOOL;
    pub fn WriteFile(h: HANDLE, buf: *const c_void, n: u32, written: *mut u32, ov: *mut c_void) -> BOOL;
    pub fn GetFileSize(h: HANDLE, high: *mut u32) -> u32;
    pub fn CloseHandle(h: HANDLE) -> BOOL;
    pub fn QueryPerformanceCounter(count: *mut i64) -> BOOL;
    pub fn QueryPerformanceFrequency(freq: *mut i64) -> BOOL;
    pub fn GetTickCount() -> u32;
    pub fn GlobalMemoryStatus(status: *mut MEMORYSTATUS);
    pub fn Sleep(ms: u32);
    pub fn LoadLibraryA(name: *const u8) -> HMODULE;
    pub fn GetProcAddress(module: HMODULE, name: *const u8) -> *const c_void;
    pub fn FreeLibrary(module: HMODULE) -> BOOL;
    pub fn OutputDebugStringA(s: *const u8);
    pub fn GetVersion() -> u32;
    pub fn CreateFileMappingA(file: HANDLE, sa: *mut c_void, protect: u32, size_hi: u32, size_lo: u32, name: *const u8) -> HANDLE;
    pub fn MapViewOfFile(map: HANDLE, access: u32, off_hi: u32, off_lo: u32, bytes: usize) -> *mut c_void;
    pub fn CreateThread(
        sa: *mut c_void,
        stack: usize,
        start: unsafe extern "system" fn(*mut c_void) -> u32,
        param: *mut c_void,
        flags: u32,
        id: *mut u32,
    ) -> HANDLE;
}

#[link(name = "user32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    pub fn RegisterClassA(wc: *const WNDCLASSA) -> u16;
    pub fn CreateWindowExA(
        ex_style: u32,
        class: *const u8,
        title: *const u8,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: HMENU,
        inst: HINSTANCE,
        param: *mut c_void,
    ) -> HWND;
    pub fn DefWindowProcA(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn PeekMessageA(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> BOOL;
    pub fn TranslateMessage(msg: *const MSG) -> BOOL;
    pub fn DispatchMessageA(msg: *const MSG) -> LRESULT;
    pub fn PostQuitMessage(code: i32);
    pub fn DestroyWindow(hwnd: HWND) -> BOOL;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL;
    pub fn UpdateWindow(hwnd: HWND) -> BOOL;
    pub fn GetDC(hwnd: HWND) -> HDC;
    pub fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    pub fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    pub fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> BOOL;
    pub fn LoadCursorA(inst: HINSTANCE, name: *const u8) -> HCURSOR;
    pub fn AdjustWindowRect(rect: *mut RECT, style: u32, menu: BOOL) -> BOOL;
    pub fn MessageBoxA(hwnd: HWND, text: *const u8, caption: *const u8, kind: u32) -> i32;
    pub fn SetWindowTextA(hwnd: HWND, text: *const u8) -> BOOL;
    pub fn ShowCursor(show: BOOL) -> i32;
    pub fn SetCursor(cursor: HCURSOR) -> HCURSOR;
    pub fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    pub fn SetFocus(hwnd: HWND) -> HWND;
    pub fn GetAsyncKeyState(vk: i32) -> i16;
    pub fn GetCursorPos(pt: *mut POINT) -> BOOL;
    pub fn SetCursorPos(x: i32, y: i32) -> BOOL;
    pub fn GetSystemMetrics(index: i32) -> i32;
}

pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;

#[link(name = "gdi32", kind = "raw-dylib", import_name_type = "undecorated")]
extern "system" {
    pub fn StretchDIBits(
        hdc: HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
        bits: *const c_void,
        bmi: *const c_void,
        usage: u32,
        rop: u32,
    ) -> i32;
    pub fn SetDIBitsToDevice(
        hdc: HDC,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        sx: i32,
        sy: i32,
        start_scan: u32,
        lines: u32,
        bits: *const c_void,
        bmi: *const c_void,
        usage: u32,
    ) -> i32;
    pub fn TextOutA(hdc: HDC, x: i32, y: i32, s: *const u8, n: i32) -> BOOL;
    pub fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    pub fn SetTextColor(hdc: HDC, color: u32) -> u32;
    pub fn SetBkColor(hdc: HDC, color: u32) -> u32;
}
