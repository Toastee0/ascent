//! Keyboard for the flight loop: a protected-mode IRQ1 handler through DPMI (DOS/32A),
//! or BIOS INT 16h polling as the fallback (`/KBBIOS`).
//!
//! The handler is as small as it gets: read port 60h, record make/break in a 128-entry
//! table, EOI the master PIC, `iretd`. It does not chain to the BIOS handler (the BIOS
//! buffer would fill and beep, and our keys are not for DOS), so the vector must be put
//! back on every exit, the panic path included (`emergency_restore`). The spike's IRQ0
//! self-test froze a real MS-DOS 7 machine, so this hook is only installed by `/NV1FLY`,
//! only after the chip is up, and its code and data are locked with DPMI 0600h.
//!
//! Set-1 scan codes in a 256-entry table: an E0-prefixed key (the grey arrows, Insert..
//! PageDown, right Ctrl/Alt, grey / and Enter) lands at `0x80 | code`, its numpad or
//! left-hand twin at `code`, so a binding on NUM8 does not fire with the grey up arrow
//! (Carc flies with the mouse and slides on the numpad; test 24).

use crate::{dos, dpmi};
use core::ptr::{addr_of, addr_of_mut, read_volatile};

/// Key state by scan code, E0-prefixed keys at `0x80 | code`: 1 = down.
#[no_mangle]
static mut ASCENT_KEYS: [u8; 256] = [0; 256];
/// 0x80 after an E0 prefix byte, until the key byte that follows it.
#[no_mangle]
static mut ASCENT_KB_E0: u8 = 0;
/// A press latched until the game takes it (`Keyboard::hit`): a tap shorter than a
/// frame (200-300 ms on the real NV1) is not lost between two polls of `ASCENT_KEYS`.
#[no_mangle]
static mut ASCENT_KEYS_HIT: [u8; 256] = [0; 256];
/// IRQ1 count, for the log.
#[no_mangle]
static mut ASCENT_KB_IRQS: u32 = 0;
/// (vector, selector, offset) of the handler we replaced; vector 0 = not hooked.
static mut OLD_IRQ1: (u8, u16, u32) = (0, 0, 0);

core::arch::global_asm!(
    ".section .text.irq1,\"ax\",@progbits",
    ".globl ascent_irq1_handler",
    "ascent_irq1_handler:",
    "    push eax",
    "    push ebx",
    "    push ds",
    "    mov ax, word ptr cs:[ASCENT_DS_SEL]",
    "    mov ds, ax",
    "    in al, 0x60",
    "    inc dword ptr [ASCENT_KB_IRQS]",
    "    cmp al, 0xE0",
    "    je 3f",
    "    cmp al, 0xE1",
    "    je 2f",
    "    movzx ebx, al",
    "    and ebx, 0x7F",
    "    or bl, byte ptr [ASCENT_KB_E0]",
    "    mov byte ptr [ASCENT_KB_E0], 0",
    "    shr al, 7",
    "    xor al, 1",
    "    mov byte ptr [ASCENT_KEYS + ebx], al",
    "    or byte ptr [ASCENT_KEYS_HIT + ebx], al",
    "    jmp 2f",
    "3:  mov byte ptr [ASCENT_KB_E0], 0x80",
    "2:  mov al, 0x20",
    "    out 0x20, al",
    "    pop ds",
    "    pop ebx",
    "    pop eax",
    "    iretd",
    ".globl ascent_irq1_handler_end",
    "ascent_irq1_handler_end:",
);

extern "C" {
    fn ascent_irq1_handler();
    fn ascent_irq1_handler_end();
}

/// Scan codes (set 1) used by the flight bindings.
pub mod key {
    pub const ESC: u8 = 0x01;
    pub const Q: u8 = 0x10;
    pub const E: u8 = 0x12;
    pub const A: u8 = 0x1E;
    pub const Z: u8 = 0x2C;
    pub const LSHIFT: u8 = 0x2A;
    pub const RSHIFT: u8 = 0x36;
    pub const UP: u8 = 0x48;
    pub const DOWN: u8 = 0x50;
    pub const LEFT: u8 = 0x4B;
    pub const RIGHT: u8 = 0x4D;
    pub const KP1: u8 = 0x4F;
    pub const KP3: u8 = 0x51;
    pub const KP7: u8 = 0x47;
    pub const KP9: u8 = 0x49;
    pub const KP_MINUS: u8 = 0x4A;
    pub const KP_PLUS: u8 = 0x4E;
}

pub enum Mode {
    /// PM IRQ1 handler installed.
    Irq,
    /// INT 16h polling: a key counts as held for a while after each press report.
    Bios,
}

pub struct Keyboard {
    pub mode: Mode,
    /// BIOS mode: the time (microseconds, caller's clock) each key stays "down" until
    /// (E0 keys at `0x80 | code`, as the IRQ table).
    held_until: [u64; 256],
    hit_bios: [bool; 256],
}

/// How long a BIOS-reported key press counts as held (typematic repeats refresh it).
const BIOS_HOLD_US: u64 = 300_000;

impl Keyboard {
    /// Hooks IRQ1 (vector `pic_master + 1`), or sets up BIOS polling when `bios` is set
    /// or the hook fails. Says which in the log.
    pub fn open(pic_master: u8, bios: bool) -> Keyboard {
        let mut mode = Mode::Bios;
        if !bios {
            let vec = pic_master.wrapping_add(1);
            let (old_sel, old_off) = dpmi::get_pm_vector(vec);
            let h = ascent_irq1_handler as *const () as u32;
            let hend = ascent_irq1_handler_end as *const () as u32;
            let locks = [
                dpmi::lock_linear(h, hend - h),
                dpmi::lock_linear(addr_of!(ASCENT_KEYS) as u32, 256),
                dpmi::lock_linear(addr_of!(ASCENT_KB_IRQS) as u32, 4),
                dpmi::lock_linear(addr_of!(ASCENT_KB_E0) as u32, 1),
                dpmi::lock_linear(addr_of!(ASCENT_KEYS_HIT) as u32, 256),
            ];
            let cs: u16;
            unsafe { core::arch::asm!("mov {0:x}, cs", out(reg) cs) };
            match dpmi::set_pm_vector(vec, cs, h) {
                Ok(()) => {
                    unsafe { core::ptr::write(addr_of_mut!(OLD_IRQ1), (vec, old_sel, old_off)) };
                    println!("  keyboard: PM IRQ1 handler at INT {:#04x} ({:04x}:{:08x}), was {:04x}:{:08x}; locks {}", vec, cs, h, old_sel, old_off,
                        if locks.iter().all(|l| l.is_ok()) { "ok" } else { "refused (fine without paging)" });
                    mode = Mode::Irq;
                }
                Err(e) => println!("  keyboard: set vector {:#04x} failed ({:#06x}); falling back to BIOS INT 16h polling", vec, e.0),
            }
        }
        if matches!(mode, Mode::Bios) {
            println!("  keyboard: BIOS INT 16h polling (a key counts as held {} ms after each report; typematic keeps it down)", BIOS_HOLD_US / 1000);
        }
        Keyboard { mode, held_until: [0; 256], hit_bios: [false; 256] }
    }

    /// BIOS mode: drains the BIOS buffer (the enhanced functions 11h/10h, which tell a
    /// grey key from its numpad twin: AL = E0, or AH = E0 for grey Enter and /), marking
    /// keys held until `now_us + hold`.
    pub fn poll(&mut self, now_us: u64) {
        if !matches!(self.mode, Mode::Bios) {
            return;
        }
        for _ in 0..16 {
            let mut r = dos::Regs { eax: 0x1100, ..Default::default() };
            dos::int16(&mut r);
            if r.eflags & 0x40 != 0 {
                break; // ZF: no key waiting
            }
            let mut r = dos::Regs { eax: 0x1000, ..Default::default() };
            dos::int16(&mut r);
            let (ah, al) = (((r.eax >> 8) & 0xFF) as u8, (r.eax & 0xFF) as u8);
            let scan = match (ah, al) {
                (0xE0, 0x0D) => 0x80 | 0x1C,
                (0xE0, 0x2F) => 0x80 | 0x35,
                (0xE0, _) => continue,
                (_, 0xE0) => 0x80 | (ah & 0x7F),
                _ => ah & 0x7F,
            };
            self.held_until[usize::from(scan)] = now_us + BIOS_HOLD_US;
            self.hit_bios[usize::from(scan)] = true;
        }
    }

    /// Was `code` pressed since the last call for it? (A latch set by the IRQ handler on
    /// every make, cleared here.) For keys acted on once per press: F3, Tab, F11, F12.
    pub fn hit(&mut self, code: u8) -> bool {
        match self.mode {
            Mode::Irq => unsafe {
                let p = addr_of_mut!(ASCENT_KEYS_HIT[usize::from(code)]);
                let v = read_volatile(p);
                if v != 0 {
                    core::ptr::write_volatile(p, 0);
                }
                v != 0
            },
            Mode::Bios => core::mem::replace(&mut self.hit_bios[usize::from(code)], false),
        }
    }

    pub fn down(&self, code: u8, now_us: u64) -> bool {
        match self.mode {
            Mode::Irq => unsafe { read_volatile(addr_of!(ASCENT_KEYS[usize::from(code)])) != 0 },
            Mode::Bios => self.held_until[usize::from(code)] > now_us,
        }
    }

    pub fn irqs(&self) -> u32 {
        unsafe { read_volatile(addr_of!(ASCENT_KB_IRQS)) }
    }

    /// Puts the previous IRQ1 handler back (a no-op in BIOS mode or when done already).
    pub fn close(&mut self) {
        emergency_restore();
        self.mode = Mode::Bios;
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.close();
    }
}

/// Restores the IRQ1 vector if we hooked it: the panic handler calls this.
pub fn emergency_restore() {
    let (vec, sel, off) = unsafe { core::ptr::replace(addr_of_mut!(OLD_IRQ1), (0, 0, 0)) };
    if vec != 0 {
        let _ = dpmi::set_pm_vector(vec, sel, off);
    }
}
