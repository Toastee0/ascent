//! Minimal DOS / DPMI interface for a 32-bit flat-model DOS/32A client.
//!
//! Under DOS/32A (and DOS/4GW-compatible extenders) CS/DS/SS are flat
//! (base 0, limit 4GB), so a Rust pointer *is* a linear address. INT 21h
//! file/console calls are extended to accept 32-bit DS:EDX buffers anywhere
//! in memory (the extender copies through its low-memory transfer buffer).

use core::fmt;

/// Register block used by the `ascent_int*` assembly thunks below.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Regs {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esi: u32,
    pub edi: u32,
    /// EFLAGS after the interrupt (output only).
    pub eflags: u32,
}

impl Regs {
    pub fn carry(&self) -> bool {
        self.eflags & 1 != 0
    }
}

// Thunks: load all GPRs (except ESP/EBP) from *regs, execute INT nn, store
// them back plus EFLAGS. Written in global_asm so we do not fight inline-asm
// reserved registers (EBX/ESI on i386). cdecl: arg at [esp+4].
macro_rules! int_thunk {
    ($name:literal, $num:literal) => {
        core::arch::global_asm!(
            concat!(".section .text.", $name, ",\"ax\",@progbits"),
            concat!(".globl ", $name),
            concat!($name, ":"),
            "    push ebp",
            "    push ebx",
            "    push esi",
            "    push edi",
            "    mov ebp, [esp + 20]",
            "    mov eax, [ebp + 0]",
            "    mov ebx, [ebp + 4]",
            "    mov ecx, [ebp + 8]",
            "    mov edx, [ebp + 12]",
            "    mov esi, [ebp + 16]",
            "    mov edi, [ebp + 20]",
            "    push ebp",
            concat!("    int ", $num),
            "    pushfd",
            "    push eax",
            "    mov eax, [esp + 8]",
            "    mov [eax + 4], ebx",
            "    mov [eax + 8], ecx",
            "    mov [eax + 12], edx",
            "    mov [eax + 16], esi",
            "    mov [eax + 20], edi",
            "    pop dword ptr [eax + 0]",
            "    pop dword ptr [eax + 24]",
            "    add esp, 4",
            "    pop edi",
            "    pop esi",
            "    pop ebx",
            "    pop ebp",
            "    ret",
        );
    };
}

int_thunk!("ascent_int10", "0x10");
int_thunk!("ascent_int16", "0x16");
int_thunk!("ascent_int21", "0x21");
int_thunk!("ascent_int31", "0x31");

extern "C" {
    fn ascent_int10(regs: *mut Regs);
    fn ascent_int16(regs: *mut Regs);
    fn ascent_int21(regs: *mut Regs);
    fn ascent_int31(regs: *mut Regs);
}

/// Video BIOS; register-only calls (no pointers), which DOS/32A reflects to real mode.
pub fn int10(r: &mut Regs) {
    unsafe { ascent_int10(r) }
}

/// Keyboard BIOS (AH=00h read, AH=01h check), reflected to real mode like INT 10h.
pub fn int16(r: &mut Regs) {
    unsafe { ascent_int16(r) }
}

/// The DOS command tail (PSP:80h), upper-cased, into `buf`; returns its length. No
/// allocation, so it works before the heap exists.
pub fn cmdline_into(buf: &mut [u8; 127]) -> usize {
    let sel = unsafe { ASCENT_PSP_SEL };
    let byte = |off: u32| -> u8 {
        let v: u8;
        unsafe {
            core::arch::asm!(
                "push es", "mov es, {s:x}", "mov {v}, byte ptr es:[{o}]", "pop es",
                s = in(reg) sel as u32, o = in(reg) off, v = out(reg_byte) v,
            );
        }
        v
    };
    let len = byte(0x80).min(127) as u32;
    for i in 0..len {
        buf[i as usize] = byte(0x81 + i).to_ascii_uppercase();
    }
    len as usize
}

/// The DOS command tail, upper-cased, as a String (needs the heap).
pub fn cmdline() -> alloc::string::String {
    let mut buf = [0u8; 127];
    let n = cmdline_into(&mut buf);
    alloc::string::String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// The directory the running EXE was loaded from (with its trailing backslash), from the
/// program name DOS stores after the environment block (PSP:2Ch). Empty if unreadable.
pub fn exe_dir() -> alloc::string::String {
    let sel = unsafe { ASCENT_PSP_SEL };
    let env_seg: u16;
    unsafe {
        core::arch::asm!(
            "push es", "mov es, {s:x}", "mov {v:x}, word ptr es:[0x2C]", "pop es",
            s = in(reg) sel as u32, v = out(reg) env_seg,
        );
    }
    if env_seg == 0 {
        return alloc::string::String::new();
    }
    // DOS extenders put a selector for the environment block there (DOS/32A does, like
    // DOS/4GW); a plain DOS PSP holds the real-mode segment. Below 1 MB linear == physical.
    let base = crate::dpmi::selector_base(env_seg).unwrap_or((env_seg as u32) << 4);
    let rd = |o: u32| unsafe { core::ptr::read_volatile((base + o) as *const u8) };
    // NUL-terminated strings, ended by an empty one (a double NUL; a single NUL when the
    // environment is empty); then a word (the count, 1), then the program's full path.
    let mut o = 0u32;
    if rd(0) == 0 {
        o = 1;
    } else {
        loop {
            if o > 32 * 1024 {
                return alloc::string::String::new();
            }
            if rd(o) == 0 && rd(o + 1) == 0 {
                o += 2;
                break;
            }
            o += 1;
        }
    }
    o += 2; // the count word
    let mut path = alloc::string::String::new();
    while rd(o) != 0 && path.len() < 120 {
        path.push(rd(o) as char);
        o += 1;
    }
    match path.rfind('\\') {
        Some(i) => path[..=i].to_ascii_uppercase(),
        None => alloc::string::String::new(),
    }
}

#[inline(always)]
pub unsafe fn outb(port: u16, v: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags));
}

#[inline(always)]
pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    core::arch::asm!("in al, dx", in("dx") port, out("al") v, options(nomem, nostack, preserves_flags));
    v
}

pub fn int21(r: &mut Regs) {
    unsafe { ascent_int21(r) }
}

pub fn int31(r: &mut Regs) {
    unsafe { ascent_int31(r) }
}

/// Selector of the PSP, saved by `_start` (DOS/32A passes it in ES).
#[no_mangle]
pub static mut ASCENT_PSP_SEL: u16 = 0;

// ---------------------------------------------------------------- console

pub fn write_handle(handle: u16, bytes: &[u8]) -> Result<usize, u16> {
    let mut r = Regs {
        eax: 0x4000,
        ebx: handle as u32,
        ecx: bytes.len() as u32,
        edx: bytes.as_ptr() as u32,
        ..Default::default()
    };
    int21(&mut r);
    if r.carry() {
        Err(r.eax as u16)
    } else {
        Ok(r.eax as usize)
    }
}

/// The log file every console line is copied to (0 = none), see `log_to`.
static mut LOG_HANDLE: u16 = 0;

/// Copies all console output from now on into a new file `path` (created or truncated),
/// committed to disk after every line: the log survives a hang and a reset (Carc's
/// real NV1 runs end on the NV framebuffer, where the console can't be read). Best effort.
pub fn log_to(path: &str) {
    let mut buf = [0u8; 128];
    let p = path.as_bytes();
    if p.len() >= buf.len() {
        return;
    }
    buf[..p.len()].copy_from_slice(p);
    let mut r = Regs { eax: 0x3C00, ecx: 0, edx: buf.as_ptr() as u32, ..Default::default() };
    int21(&mut r);
    if !r.carry() {
        unsafe { LOG_HANDLE = r.eax as u16 };
    }
}

/// Console output on (see `screen`).
static mut SCREEN: bool = true;

/// Turns console output off and on; the log file keeps every line. While the NV1 shows its
/// own framebuffer, DOS's text output still lands in VGA memory at the start of VRAM, on top
/// of the picture: Carc's runs (VOD, 2026-11-01) showed it as cyan stripes.
pub fn screen(on: bool) {
    unsafe { SCREEN = on };
}

/// Both the console and the log file (if any).
fn out(bytes: &[u8]) {
    if unsafe { SCREEN } {
        let _ = write_handle(1, bytes);
    }
    let h = unsafe { LOG_HANDLE };
    if h != 0 {
        let _ = write_handle(h, bytes);
    }
}

pub struct Stdout;

impl fmt::Write for Stdout {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        // DOS stdout in text mode wants CRLF; translate bare LF.
        let b = s.as_bytes();
        let mut start = 0;
        for (i, &c) in b.iter().enumerate() {
            if c == b'\n' {
                out(&b[start..i]);
                out(b"\r\n");
                start = i + 1;
                let h = unsafe { LOG_HANDLE };
                if h != 0 {
                    // AH=68h commit: the line is on disk before the next register poke.
                    let mut r = Regs { eax: 0x6800, ebx: h as u32, ..Default::default() };
                    int21(&mut r);
                }
            }
        }
        out(&b[start..]);
        Ok(())
    }
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = write!($crate::dos::Stdout, $($arg)*);
    }};
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = writeln!($crate::dos::Stdout, $($arg)*);
    }};
}

/// Runs at `exit` before DOS gets control back (the packet driver's handles: a driver
/// left holding them would call a receiver in freed memory on the next frame).
static mut EXIT_HOOK: Option<fn()> = None;

pub fn set_exit_hook(f: fn()) {
    unsafe { EXIT_HOOK = Some(f) };
}

pub fn exit(code: u8) -> ! {
    if let Some(f) = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(EXIT_HOOK), None) } {
        f();
    }
    let mut r = Regs {
        eax: 0x4C00 | code as u32,
        ..Default::default()
    };
    int21(&mut r);
    loop {}
}

// ---------------------------------------------------------------- files

pub struct File {
    handle: u16,
}

impl File {
    /// Open read-only. `path` must not contain NUL; max 127 bytes.
    pub fn open(path: &str) -> Result<File, u16> {
        let mut buf = [0u8; 128];
        let p = path.as_bytes();
        if p.len() >= buf.len() {
            return Err(0xFFFF);
        }
        buf[..p.len()].copy_from_slice(p);
        let mut r = Regs {
            eax: 0x3D00, // open, read-only, compatibility mode
            edx: buf.as_ptr() as u32,
            ..Default::default()
        };
        int21(&mut r);
        if r.carry() {
            Err(r.eax as u16)
        } else {
            Ok(File { handle: r.eax as u16 })
        }
    }

    /// LSEEK (AH=42h). whence: 0=start, 1=current, 2=end.
    pub fn seek(&mut self, whence: u8, offset: i32) -> Result<u32, u16> {
        let off = offset as u32;
        let mut r = Regs {
            eax: 0x4200 | whence as u32,
            ebx: self.handle as u32,
            ecx: off >> 16,
            edx: off & 0xFFFF,
            ..Default::default()
        };
        int21(&mut r);
        if r.carry() {
            Err(r.eax as u16)
        } else {
            Ok(((r.edx & 0xFFFF) << 16) | (r.eax & 0xFFFF))
        }
    }

    pub fn size(&mut self) -> Result<u32, u16> {
        let cur = self.seek(1, 0)?;
        let end = self.seek(2, 0)?;
        self.seek(0, cur as i32)?;
        Ok(end)
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, u16> {
        let mut r = Regs {
            eax: 0x3F00,
            ebx: self.handle as u32,
            ecx: buf.len() as u32,
            edx: buf.as_mut_ptr() as u32,
            ..Default::default()
        };
        int21(&mut r);
        if r.carry() {
            Err(r.eax as u16)
        } else {
            Ok(r.eax as usize)
        }
    }

    pub fn read_to_vec(&mut self) -> Result<alloc::vec::Vec<u8>, u16> {
        let size = self.size()? as usize;
        let mut v = alloc::vec![0u8; size];
        let mut done = 0;
        while done < size {
            // DOS/32A splits large reads through its transfer buffer itself,
            // but keep chunks bounded anyway (64K-1 is the DOS limit).
            let chunk = core::cmp::min(size - done, 0xFFF0);
            let n = self.read(&mut v[done..done + chunk])?;
            if n == 0 {
                break;
            }
            done += n;
        }
        v.truncate(done);
        Ok(v)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let mut r = Regs {
            eax: 0x3E00,
            ebx: self.handle as u32,
            ..Default::default()
        };
        int21(&mut r);
    }
}
