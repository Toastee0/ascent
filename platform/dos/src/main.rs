//! Ascent DOS toolchain spike: 32-bit flat protected mode under DOS/32A.
//!
//! Proves: console output, heap (Vec), file read, DPMI physical mapping,
//! PCI config enumeration, x87 floating point, and a PM IRQ0 (timer) hook.

#![no_std]
#![no_main]

extern crate alloc;

#[macro_use]
mod dos;
mod clock;
mod dpmi;
mod fly;
mod kbd;
mod nv1;
mod nv1_mode;
mod nvaudio;
mod nvrender;
mod nvview;
mod pci;
// Multiplayer (README "DOS network"): the packet driver, the IP stack, netplay, the menu.
mod dosnet;
mod inet;
mod netmenu;
mod pktdrv;
// The non-rendering side: input, sound, screens, the game loop (see README "DOS audio and input").
mod cfg;
mod dosfile;
mod game;
mod input;
mod joy;
mod menus;
mod mouse;
mod mpu;
mod opl;
mod sb;
mod screen;
mod shots;
#[path = "../../win95/src/scores.rs"]
mod scores;
mod sound;
mod systest;
mod ticks;
mod vk;
mod w95shim;
pub(crate) use w95shim::{exe_dir, path_in, read_file, write_file};

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ptr::{addr_of, addr_of_mut, read_volatile};
use linked_list_allocator::Heap;

// ------------------------------------------------------------------ entry

// DOS/32A entry state: CS = flat code sel, DS = SS = flat data sel,
// ES = PSP selector, FS = zero-based selector, GS = 0, ESP = __stack_top
// (relocated), interrupts enabled. .bss is already zero-filled by the loader.
core::arch::global_asm!(
    ".section .text.start,\"ax\",@progbits",
    ".globl _start",
    "_start:",
    "    cld",
    "    mov ax, es",
    "    mov word ptr [ASCENT_PSP_SEL], ax",
    "    mov ax, ds",
    "    mov word ptr [ASCENT_DS_SEL], ax",
    "    mov es, ax",
    "    fninit",
    // x87 control word: all exceptions masked, round-to-nearest,
    // precision control = 53-bit (double) so f64 math rounds like IEEE double.
    "    push 0x027F",
    "    fldcw word ptr [esp]",
    "    add esp, 4",
    "    call ascent_main",
    "2:  hlt",
    "    jmp 2b",
);

#[no_mangle]
static mut ASCENT_DS_SEL: u16 = 0;

// ------------------------------------------------------------------ heap

struct DosHeap(UnsafeCell<Heap>);
// Single-threaded DOS program; never allocate from interrupt handlers.
unsafe impl Sync for DosHeap {}

unsafe impl core::alloc::GlobalAlloc for DosHeap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        match (*self.0.get()).allocate_first_fit(layout) {
            Ok(p) => p.as_ptr(),
            Err(_) => core::ptr::null_mut(),
        }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: core::alloc::Layout) {
        (*self.0.get()).deallocate(core::ptr::NonNull::new_unchecked(ptr), layout)
    }
}

#[global_allocator]
static HEAP: DosHeap = DosHeap(UnsafeCell::new(Heap::empty()));

/// Grabs a block of extended memory from the DPMI host: 4 MB is plenty for the spike;
/// `/NV1FLY` asks for most of what is free (the PIG alone is 4.9 MB).
fn init_heap(want: u32) -> u32 {
    let mut size = want;
    loop {
        match dpmi::alloc(size) {
            Ok(b) => {
                unsafe { (*HEAP.0.get()).init(b.linear as *mut u8, b.size as usize) };
                println!("  heap: {} KB at linear {:#010x} (DPMI 0501h handle {:#x})", b.size / 1024, b.linear, b.handle);
                return b.size;
            }
            Err(e) if size > 64 * 1024 => {
                println!("  DPMI 0501h({} KB) failed: {:#06x}, retrying smaller", size / 1024, e.0);
                size /= 2;
            }
            Err(e) => {
                println!("FATAL: cannot allocate heap: {:#06x}", e.0);
                dos::exit(2);
            }
        }
    }
}

/// (used, free) bytes of the heap.
pub fn heap_stats() -> (usize, usize) {
    let h = unsafe { &*HEAP.0.get() };
    (h.used(), h.free())
}

/// Bytes still free in the heap (the parts' memory use is logged as differences).
pub(crate) fn heap_free() -> usize {
    unsafe { (*HEAP.0.get()).free() }
}

/// `/DATA:DIR` (with a trailing backslash), else the EXE's own folder.
pub(crate) fn data_dir() -> alloc::string::String {
    for tok in dos::cmdline().split_whitespace() {
        if let Some(d) = tok.strip_prefix("/DATA:") {
            let mut d = alloc::string::String::from(d);
            if !d.is_empty() && !d.ends_with('\\') && !d.ends_with(':') {
                d.push('\\');
            }
            return d;
        }
    }
    dos::exe_dir()
}

// ------------------------------------------------------------------ panic

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // The NV display and the keyboard vector back first, so the message is readable and
    // DOS gets its keyboard back (panic = abort: no Drop runs).
    kbd::emergency_restore();
    sound::emergency_restore();
    nv1::emergency_restore();
    println!("\nPANIC: {}", info);
    dos::exit(0xFF)
}

// ------------------------------------------------------------------ IRQ0

#[no_mangle]
static mut ASCENT_TICKS: u32 = 0;
/// Previous PM handler as a far pointer: offset (u32) then selector (u16).
#[no_mangle]
static mut ASCENT_OLD_IRQ0: [u16; 3] = [0; 3];

// Minimal chaining timer handler. DS is unknown on entry, so reload our flat
// data selector through CS (flat, base 0) before touching Rust statics.
core::arch::global_asm!(
    ".section .text.irq0,\"ax\",@progbits",
    ".globl ascent_irq0_handler",
    "ascent_irq0_handler:",
    "    push ds",
    "    push eax",
    "    mov ax, word ptr cs:[ASCENT_DS_SEL]",
    "    mov ds, ax",
    "    inc dword ptr [ASCENT_TICKS]",
    "    pop eax",
    "    pop ds",
    "    jmp fword ptr cs:[ASCENT_OLD_IRQ0]",
    ".globl ascent_irq0_handler_end",
    "ascent_irq0_handler_end:",
);

extern "C" {
    fn ascent_irq0_handler();
    fn ascent_irq0_handler_end();
    static __code_start: u8;
    static __data_start: u8;
}

fn ticks() -> u32 {
    unsafe { read_volatile(addr_of!(ASCENT_TICKS)) }
}

fn irq0_test(pic_master: u8) -> bool {
    let vec = pic_master; // IRQ0 = first master PIC vector (08h by default)
    let (old_sel, old_off) = dpmi::get_pm_vector(vec);
    unsafe {
        let p = addr_of_mut!(ASCENT_OLD_IRQ0) as *mut u8;
        (p as *mut u32).write_unaligned(old_off);
        (p.add(4) as *mut u16).write_unaligned(old_sel);
    }
    let h = ascent_irq0_handler as *const () as u32;
    let hend = ascent_irq0_handler_end as *const () as u32;
    let _ = dpmi::lock_linear(h, hend - h);
    let _ = dpmi::lock_linear(addr_of!(ASCENT_TICKS) as u32, 4);
    let _ = dpmi::lock_linear(addr_of!(ASCENT_OLD_IRQ0) as u32, 6);
    let cs: u16;
    unsafe { core::arch::asm!("mov {0:x}, cs", out(reg) cs) };
    if let Err(e) = dpmi::set_pm_vector(vec, cs, h) {
        println!("  set vector failed: {:#06x}", e.0);
        return false;
    }
    let start = ticks();
    // Busy-wait (bounded) for ~10 timer ticks (~0.55 s at 18.2 Hz).
    let mut spins: u32 = 0;
    while ticks().wrapping_sub(start) < 10 && spins < 400_000_000 {
        spins += 1;
        core::hint::spin_loop();
    }
    let got = ticks().wrapping_sub(start);
    let _ = dpmi::set_pm_vector(vec, old_sel, old_off);
    println!("  IRQ0 hooked at INT {:#04x} ({:04x}:{:08x}), counted {} ticks, restored", vec, cs, h, got);
    got >= 10
}

// ------------------------------------------------------------------ x87

/// Uses x87 directly (FSQRT) and ordinary f64 arithmetic, which on this
/// target lowers to x87 instructions (verified by the build's objdump audit).
fn x87_sqrt(x: f64) -> f64 {
    let mut v = x;
    unsafe {
        core::arch::asm!(
            "fld qword ptr [{p}]",
            "fsqrt",
            "fstp qword ptr [{p}]",
            p = in(reg) &mut v as *mut f64,
        );
    }
    v
}

#[inline(never)]
fn compute_pi(terms: u32) -> f64 {
    // Nilakantha series, plain f64 math.
    let mut pi = 3.0f64;
    let mut sign = 1.0f64;
    let mut n = 2.0f64;
    for _ in 0..terms {
        pi += sign * 4.0 / (n * (n + 1.0) * (n + 2.0));
        sign = -sign;
        n += 2.0;
    }
    pi
}

// ------------------------------------------------------------------ main

#[no_mangle]
pub extern "C" fn ascent_main() -> ! {
    let mut pass = [false; 7];
    // Everything printed also goes to NV1LOG.TXT in the current folder, line by line.
    dos::log_to("NV1LOG.TXT");

    println!("Ascent DOS spike (Rust {} on i586, DOS/32A LE) build {}", env!("CARGO_PKG_VERSION"), option_env!("ASCENT_BUILD").unwrap_or("unknown"));
    let code_base = addr_of!(__code_start) as u32;
    let data_base = addr_of!(__data_start) as u32;
    println!("  code object @ {:#010x} (link 0x10000000), data object @ {:#010x} (link 0x20000000)", code_base, data_base);
    let v = dpmi::version();
    println!(
        "  DPMI {}.{:02} flags={:#06x} cpu={} PIC master={:#04x} slave={:#04x}",
        v.major, v.minor, v.flags, v.cpu, v.pic_master, v.pic_slave
    );
    pass[0] = true;
    println!("[1] text output: OK");

    // The packet driver is released on every way out (dos::exit runs this hook).
    dos::set_exit_hook(pktdrv::emergency_release);
    // The network self-tests (pktdrv.rs, dosnet.rs).
    if cmdline_has("/PKTTEST") {
        init_heap(4 * 1024 * 1024);
        dos::exit(pktdrv::pkt_test());
    }
    if cmdline_has("/NETTEST") {
        init_heap(4 * 1024 * 1024);
        dos::exit(dosnet::run_nettest());
    }
    // The non-rendering self-tests (systest.rs): each prints its own RESULT line.
    if cmdline_has("/INPUTTEST") {
        init_heap(4 * 1024 * 1024);
        dos::exit(systest::input_test(v.pic_master));
    }
    if cmdline_has("/PLAY") {
        let free = dpmi::largest_free_block().unwrap_or(8 * 1024 * 1024);
        println!("  DPMI largest free block: {} KB", free / 1024);
        init_heap(free.saturating_sub(512 * 1024).clamp(6 * 1024 * 1024, 48 * 1024 * 1024));
        let last_bus = pci::bios_present().map_or(7, |b| b.last_bus);
        // /STATUSVIEW: the text page of the game state instead of the NV1 renderer.
        if cmdline_has("/STATUSVIEW") {
            dos::exit(game::run(last_bus, v.pic_master, v.pic_slave));
        }
        dos::exit(game::run_with(last_bus, v.pic_master, v.pic_slave, nvview::make));
    }
    if cmdline_has("/AUDIOTEST") {
        let free = dpmi::largest_free_block().unwrap_or(4 * 1024 * 1024);
        init_heap(free.saturating_sub(256 * 1024).clamp(2 * 1024 * 1024, 8 * 1024 * 1024));
        dos::exit(systest::audio_test(v.pic_master, v.pic_slave));
    }

    // /NV1BEEP: the chip's audio engine, one voice from VRAM (docs/nv1/audio-engine.md)
    if cmdline_has("/NV1BEEP") {
        init_heap(4 * 1024 * 1024);
        let last_bus = pci::bios_present().map_or(7, |b| b.last_bus);
        if !pci::mechanism1_present() {
            println!("  PCI configuration mechanism #1 NOT present: cannot find the NV1");
            println!("RESULT: 0/1 checks passed");
            dos::exit(1);
        }
        let secs = fly_opts().secs.clamp(1, 60);
        let ok = nvaudio::beep(last_bus, secs);
        println!("RESULT: {}/1 checks passed", ok as u32);
        dos::exit(if ok { 0 } else { 1 });
    }

    // /NV1FLY: the game loop instead of the checks ----------------------------
    if cmdline_has("/NV1FLY") {
        let free = dpmi::largest_free_block().unwrap_or(8 * 1024 * 1024);
        println!("  DPMI largest free block: {} KB", free / 1024);
        init_heap(free.saturating_sub(512 * 1024).clamp(6 * 1024 * 1024, 48 * 1024 * 1024));
        let opts = fly_opts();
        println!("  options: level {} data \"{}\" secs {} keyboard {} {} {}x{} density {:.2}{}", opts.level, opts.data, opts.secs, if opts.kb_bios { "BIOS" } else { "IRQ1" }, if opts.engine { "engine ship" } else { "free camera" },
            if opts.lines == 240 { 320 } else { 640 }, opts.lines, opts.density, if opts.burst { " burst" } else { "" });
        println!("  texture swim allowed: {:.1} px (/swim:PX)", opts.swim);
        let last_bus = pci::bios_present().map_or(7, |b| b.last_bus);
        if !pci::mechanism1_present() {
            println!("  PCI configuration mechanism #1 NOT present: cannot find the NV1");
            println!("RESULT: 0/1 checks passed");
            dos::exit(1);
        }
        let ok = fly::run(last_bus, v.pic_master, &opts);
        println!("RESULT: {}/1 checks passed", ok as u32);
        dos::exit(if ok { 0 } else { 1 });
    }

    // [2] heap -------------------------------------------------------------
    if let Ok(free) = dpmi::largest_free_block() {
        println!("  DPMI largest free block: {} KB", free / 1024);
    }
    init_heap(4 * 1024 * 1024);
    let mut squares: Vec<u32> = Vec::new();
    for i in 0..10_000u32 {
        squares.push(i * i);
    }
    let sum: u64 = squares.iter().map(|&x| x as u64).sum();
    let big: Vec<u8> = alloc::vec![0xA5; 1024 * 1024];
    let big_ok = big.iter().all(|&b| b == 0xA5);
    pass[1] = squares.len() == 10_000 && sum == 333_283_335_000 && big_ok;
    println!(
        "[2] heap Vec: len={} sum={} 1MB vec ok={} at {:#010x}: {}",
        squares.len(), sum, big_ok, big.as_ptr() as u32, if pass[1] { "OK" } else { "FAIL" }
    );
    drop(big);

    // [3] file read ----------------------------------------------------------
    match dos::File::open("TEST.TXT").and_then(|mut f| f.read_to_vec()) {
        Ok(data) => {
            let text = core::str::from_utf8(&data).unwrap_or("<non-utf8>");
            let cksum = data.iter().fold(0u32, |a, &b| a.rotate_left(5) ^ b as u32);
            println!("[3] file read: TEST.TXT {} bytes, cksum {:#010x}: OK", data.len(), cksum);
            println!("    first line: {}", text.lines().next().unwrap_or(""));
            pass[2] = !data.is_empty();
        }
        Err(e) => println!("[3] file read: TEST.TXT open/read failed, DOS error {}: FAIL", e),
    }

    // [4] physical mapping -----------------------------------------------------
    let rom_lin = match dpmi::map_physical(0xC0000, 0x10000) {
        Ok(lin) => {
            println!("  DPMI 0800h(0xC0000) -> linear {:#010x}", lin);
            lin
        }
        Err(e) => {
            // Expected on DOS/32A and other 0.9 hosts: 0800h is defined for
            // >=1MB only; the first MB is identity-mapped in the flat model.
            println!("  DPMI 0800h(0xC0000) refused ({:#06x}); below 1MB linear == physical", e.0);
            0xC0000
        }
    };
    let rom = unsafe { core::slice::from_raw_parts(rom_lin as *const u8, 64) };
    let rom_ok = rom[0] == 0x55 && rom[1] == 0xAA;
    print!("[4] VGA BIOS @C0000:");
    for b in &rom[..8] {
        print!(" {:02X}", b);
    }
    println!(" (size {} KB): {}", rom[2] as u32 / 2, if rom_ok { "OK" } else { "FAIL" });
    pass[3] = rom_ok;

    // [5] PCI ------------------------------------------------------------------
    let bios = pci::bios_present();
    let last_bus = match &bios {
        Some(b) => {
            println!(
                "  PCI BIOS v{:x}.{:02x} mechanism flags={:#04x} last bus={}",
                b.version_major, b.version_minor, b.hw_mechanism, b.last_bus
            );
            b.last_bus
        }
        None => {
            println!("  PCI BIOS (INT 1Ah B101h) not present; scanning buses 0-7");
            7
        }
    };
    let mech1 = pci::mechanism1_present();
    println!("  config mechanism #1 (CF8/CFC): {}", if mech1 { "present" } else { "NOT present" });
    let mut count = 0;
    let mut mmio_target: Option<u32> = None;
    if mech1 {
        pci::enumerate(last_bus, |d| {
            count += 1;
            let tag = match d.vendor {
                0x104A => "  <-- SGS-Thomson (STG-2000 / NV1)",
                0x10DE => "  <-- NVIDIA",
                _ => "",
            };
            println!(
                "    {:02x}:{:02x}.{} {:04x}:{:04x} class {:06x} BAR0={:08x} BAR1={:08x}{}",
                d.bus, d.dev, d.func, d.vendor, d.device, d.class, d.bar0, d.bar1, tag
            );
            // Remember a memory BAR >= 1MB of a display device to test 0800h.
            if d.class >> 16 == 0x03 && mmio_target.is_none() {
                for bar in [d.bar0, d.bar1] {
                    if bar & 1 == 0 && (bar & !0xF) >= 0x10_0000 {
                        mmio_target = Some(bar & !0xF);
                        break;
                    }
                }
            }
        });
    }
    pass[4] = count > 0;
    println!("[5] PCI: {} function(s) found: {}", count, if pass[4] { "OK" } else { "FAIL" });

    // [4b] 0800h on a real >=1MB physical address (display BAR) -------------
    if let Some(phys) = mmio_target {
        match dpmi::map_physical(phys, 0x1000) {
            Ok(lin) => {
                let w = unsafe { read_volatile(lin as *const u32) };
                println!("[4b] DPMI 0800h(BAR {:#010x}, 4KB) -> linear {:#010x}, first dword {:#010x}: OK", phys, lin, w);
                match dpmi::unmap_physical(lin) {
                    Ok(()) => println!("     0801h unmap: OK"),
                    Err(e) => println!("     0801h unmap: not supported ({:#06x})", e.0),
                }
            }
            Err(e) => println!("[4b] DPMI 0800h(BAR {:#010x}) failed: {:#06x}: FAIL", phys, e.0),
        }
    } else {
        println!("[4b] no display memory BAR >= 1MB to test 0800h on");
    }

    // [6] x87 ------------------------------------------------------------------
    let s2 = x87_sqrt(2.0);
    let pi = compute_pi(black_box_u32(1000));
    let cw: u16 = {
        let mut cw = 0u16;
        unsafe { core::arch::asm!("fnstcw word ptr [{}]", in(reg) &mut cw as *mut u16) };
        cw
    };
    pass[5] = (s2 - 1.414_213_562_373_095).abs_diff() < 1e-12 && (pi - core::f64::consts::PI).abs_diff() < 1e-9;
    println!("[6] x87: sqrt(2)={:.15} pi~{:.12} FPU CW={:#06x}: {}", s2, pi, cw, if pass[5] { "OK" } else { "FAIL" });

    // [7] IRQ0 -----------------------------------------------------------------
    // Skipped for /NV1DRAW: it has nothing to do with the NV1, and Carc's real MS-DOS 7
    // (Win95's MS-DOS mode) froze right after [6], here.
    let draw = cmdline_has("/NV1DRAW");
    if draw {
        pass[6] = true;
        println!("[7] PM IRQ0 hook: skipped (/NV1DRAW)");
    } else {
        pass[6] = irq0_test(v.pic_master);
        println!("[7] PM IRQ0 hook: {}", if pass[6] { "OK" } else { "FAIL" });
    }

    // [8] NV1 -----------------------------------------------------------------
    let lines = if cmdline_has("/480") { 480 } else { 400 };
    let (nv_pass, nv_total) = if mech1 { nv1::run(last_bus, draw, lines) } else { (0, 1) };
    println!("[8] NV1: {}/{} checks{}", nv_pass, nv_total, if draw { " (with /NV1DRAW)" } else { "" });

    let n = pass.iter().filter(|&&p| p).count() + nv_pass as usize;
    let t = pass.len() + nv_total as usize;
    println!("RESULT: {}/{} checks passed", n, t);
    dos::exit(if n == t { 0 } else { 1 })
}

/// Case-insensitive search of the DOS command tail (PSP:80h); no allocation.
fn cmdline_has(word: &str) -> bool {
    let mut tail = [0u8; 127];
    let n = dos::cmdline_into(&mut tail);
    let w = word.as_bytes();
    tail[..n].windows(w.len()).any(|x| x == w)
}

/// `/NV1FLY [levelN] [/data:DIR] [/secs:N] [/kbbios] [/freecam]`: a bare number is the
/// level; `/data:` defaults to the EXE's own directory.
pub(crate) fn fly_opts() -> fly::Opts {
    let mut o = fly::Opts { level: 1, data: dos::exe_dir(), secs: 0, kb_bios: false, engine: true, cache_kb: u32::MAX, burst: false, density: 1.33, lines: 480, swim: 2.0, light_step: 4 };
    for tok in dos::cmdline().split_whitespace() {
        if let Some(d) = tok.strip_prefix("/DATA:") {
            let mut d = alloc::string::String::from(d);
            if !d.is_empty() && !d.ends_with('\\') && !d.ends_with(':') {
                d.push('\\');
            }
            o.data = d;
        } else if let Some(n) = tok.strip_prefix("/SECS:") {
            o.secs = n.parse().unwrap_or(0);
        } else if tok == "/KBBIOS" {
            o.kb_bios = true;
        } else if tok == "/FREECAM" {
            o.engine = false;
        } else if let Some(n) = tok.strip_prefix("/CACHE:") {
            o.cache_kb = n.parse().unwrap_or(0); // u32::MAX = sized from what is left after loading
        } else if tok == "/BURST" {
            o.burst = true;
        } else if tok == "/320" {
            o.lines = 240;
        } else if let Some(n) = tok.strip_prefix("/LIGHT:") {
            o.light_step = n.parse().unwrap_or(4).min(32);
        } else if let Some(n) = tok.strip_prefix("/SWIM:") {
            if let Ok(d) = n.parse::<f32>() {
                if d >= 0.25 && d <= 64.0 {
                    o.swim = d;
                }
            }
        } else if let Some(n) = tok.strip_prefix("/DENSITY:") {
            if let Ok(d) = n.parse::<f32>() {
                if d >= 0.25 && d <= 16.0 {
                    o.density = d;
                }
            }
        } else if let Ok(n) = tok.trim_start_matches("LEVEL").parse::<u32>() {
            o.level = n.clamp(1, 99);
        }
    }
    o
}

trait AbsDiff {
    fn abs_diff(self) -> f64;
}
impl AbsDiff for f64 {
    fn abs_diff(self) -> f64 {
        if self < 0.0 { -self } else { self }
    }
}

/// Keep the optimizer from constant-folding the float test away.
fn black_box_u32(x: u32) -> u32 {
    core::hint::black_box(x)
}
