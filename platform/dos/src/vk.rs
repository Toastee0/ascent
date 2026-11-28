//! Windows virtual-key codes on the DOS keyboard: ASCENT.CFG names keys as the Win95 build
//! does (`W`, `NUM8`, `CTRL`, ...), stored as VK codes, and the screens and bindings ask
//! "is VK x down?". Here each VK maps to the set-1 scan code(s) `kbd.rs`'s IRQ1 handler
//! records; an E0-prefixed key (the grey arrows, Insert..PageDown, grey / and Enter) is
//! `0x80 | code`, so UP and NUM8 are two keys, as on Windows. Ctrl and Alt mean either
//! side.

use crate::kbd::Keyboard;
use alloc::format;
use alloc::string::String;

pub const VK_BACK: u8 = 0x08;
pub const VK_TAB: u8 = 0x09;
pub const VK_RETURN: u8 = 0x0D;
pub const VK_SHIFT: u8 = 0x10;
pub const VK_CONTROL: u8 = 0x11;
pub const VK_MENU: u8 = 0x12;
pub const VK_CAPITAL: u8 = 0x14;
pub const VK_ESCAPE: u8 = 0x1B;
pub const VK_SPACE: u8 = 0x20;
pub const VK_PRIOR: u8 = 0x21;
pub const VK_NEXT: u8 = 0x22;
pub const VK_END: u8 = 0x23;
pub const VK_HOME: u8 = 0x24;
pub const VK_LEFT: u8 = 0x25;
pub const VK_UP: u8 = 0x26;
pub const VK_RIGHT: u8 = 0x27;
pub const VK_DOWN: u8 = 0x28;
pub const VK_INSERT: u8 = 0x2D;
pub const VK_DELETE: u8 = 0x2E;
pub const VK_NUMPAD0: u8 = 0x60;
pub const VK_NUMPAD1: u8 = 0x61;
pub const VK_NUMPAD2: u8 = 0x62;
pub const VK_NUMPAD3: u8 = 0x63;
pub const VK_NUMPAD4: u8 = 0x64;
pub const VK_NUMPAD6: u8 = 0x66;
pub const VK_NUMPAD7: u8 = 0x67;
pub const VK_NUMPAD8: u8 = 0x68;
pub const VK_NUMPAD9: u8 = 0x69;
pub const VK_MULTIPLY: u8 = 0x6A;
pub const VK_ADD: u8 = 0x6B;
pub const VK_SUBTRACT: u8 = 0x6D;
pub const VK_DECIMAL: u8 = 0x6E;
pub const VK_DIVIDE: u8 = 0x6F;
pub const VK_F1: u8 = 0x70;

/// ASCENT.CFG key names, as the Win95 build's `KEY_NAMES`.
const KEY_NAMES: &[(&str, u8)] = &[
    ("BACKSPACE", VK_BACK),
    ("TAB", VK_TAB),
    ("ENTER", VK_RETURN),
    ("SHIFT", VK_SHIFT),
    ("CTRL", VK_CONTROL),
    ("ALT", VK_MENU),
    ("CAPSLOCK", VK_CAPITAL),
    ("SPACE", VK_SPACE),
    ("PGUP", VK_PRIOR),
    ("PGDN", VK_NEXT),
    ("END", VK_END),
    ("HOME", VK_HOME),
    ("LEFT", VK_LEFT),
    ("UP", VK_UP),
    ("RIGHT", VK_RIGHT),
    ("DOWN", VK_DOWN),
    ("INS", VK_INSERT),
    ("DEL", VK_DELETE),
    ("NUM0", VK_NUMPAD0),
    ("NUM1", VK_NUMPAD1),
    ("NUM2", VK_NUMPAD2),
    ("NUM3", VK_NUMPAD3),
    ("NUM4", VK_NUMPAD4),
    ("NUM5", 0x65),
    ("NUM6", VK_NUMPAD6),
    ("NUM7", VK_NUMPAD7),
    ("NUM8", VK_NUMPAD8),
    ("NUM9", VK_NUMPAD9),
    ("NUM*", VK_MULTIPLY),
    ("NUM+", VK_ADD),
    ("NUM-", VK_SUBTRACT),
    ("NUM.", VK_DECIMAL),
    ("NUM/", VK_DIVIDE),
    (";", 0xBA),
    ("=", 0xBB),
    (",", 0xBC),
    ("-", 0xBD),
    (".", 0xBE),
    ("/", 0xBF),
    ("`", 0xC0),
    ("[", 0xDB),
    ("\\", 0xDC),
    ("]", 0xDD),
    ("'", 0xDE),
];

pub fn key_name(vk: u8) -> Option<String> {
    match vk {
        0 => None,
        b'0'..=b'9' | b'A'..=b'Z' => Some(String::from(vk as char)),
        0x70..=0x7B => Some(format!("F{}", vk - 0x70 + 1)),
        _ => KEY_NAMES.iter().find(|(_, k)| *k == vk).map(|(n, _)| String::from(*n)),
    }
}

pub fn parse_key(s: &str) -> Option<u8> {
    let s = s.trim().to_ascii_uppercase();
    let b = s.as_bytes();
    match b {
        [c @ (b'0'..=b'9' | b'A'..=b'Z')] => Some(*c),
        [b'F', rest @ ..] if !rest.is_empty() && rest.iter().all(u8::is_ascii_digit) => {
            let n: u8 = s[1..].parse().ok()?;
            (1..=12).contains(&n).then(|| 0x70 + n - 1)
        }
        _ => KEY_NAMES.iter().find(|(n, _)| *n == s).map(|(_, k)| *k),
    }
}

/// Set-1 scan codes of the letters A..Z.
const LETTERS: [u8; 26] = [
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
];

/// The scan code(s) of virtual key `vk` (second 0 = none).
pub fn scan_codes(vk: u8) -> [u8; 2] {
    let one = |s: u8| [s, 0];
    match vk {
        b'A'..=b'Z' => one(LETTERS[usize::from(vk - b'A')]),
        b'1'..=b'9' => one(0x02 + vk - b'1'),
        b'0' => one(0x0B),
        0x70..=0x79 => one(0x3B + vk - 0x70),
        0x7A => one(0x57),
        0x7B => one(0x58),
        VK_BACK => one(0x0E),
        VK_TAB => one(0x0F),
        VK_RETURN => [0x1C, 0x9C],
        VK_SHIFT => [0x2A, 0x36],
        VK_CONTROL => [0x1D, 0x9D],
        VK_MENU => [0x38, 0xB8],
        VK_CAPITAL => one(0x3A),
        VK_ESCAPE => one(0x01),
        VK_SPACE => one(0x39),
        VK_PRIOR => one(0xC9),
        VK_NUMPAD9 => one(0x49),
        VK_NEXT => one(0xD1),
        VK_NUMPAD3 => one(0x51),
        VK_END => one(0xCF),
        VK_NUMPAD1 => one(0x4F),
        VK_HOME => one(0xC7),
        VK_NUMPAD7 => one(0x47),
        VK_LEFT => one(0xCB),
        VK_NUMPAD4 => one(0x4B),
        VK_UP => one(0xC8),
        VK_NUMPAD8 => one(0x48),
        VK_RIGHT => one(0xCD),
        VK_NUMPAD6 => one(0x4D),
        VK_DOWN => one(0xD0),
        VK_NUMPAD2 => one(0x50),
        VK_INSERT => one(0xD2),
        VK_NUMPAD0 => one(0x52),
        VK_DELETE => one(0xD3),
        VK_DECIMAL => one(0x53),
        0x65 => one(0x4C),
        VK_MULTIPLY => one(0x37),
        VK_ADD => one(0x4E),
        VK_SUBTRACT => one(0x4A),
        VK_DIVIDE => one(0xB5),
        0xBF => one(0x35),
        0xBA => one(0x27),
        0xBB => one(0x0D),
        0xBC => one(0x33),
        0xBD => one(0x0C),
        0xBE => one(0x34),
        0xC0 => one(0x29),
        0xDB => one(0x1A),
        0xDC => one(0x2B),
        0xDD => one(0x1B),
        0xDE => one(0x28),
        _ => [0, 0],
    }
}

/// Was virtual key `vk` pressed since the last call (or is it held now)? A press is
/// latched by the IRQ handler, so a tap shorter than a frame still counts once.
pub fn hit(kb: &mut Keyboard, vk: u8) -> bool {
    let mut any = false;
    for s in scan_codes(vk) {
        if s != 0 && kb.hit(s) {
            any = true;
        }
    }
    any || down(kb, vk)
}

/// Is virtual key `vk` held?
pub fn down(kb: &Keyboard, vk: u8) -> bool {
    let now = crate::ticks::now_us();
    scan_codes(vk).iter().any(|&s| s != 0 && kb.down(s, now))
}

/// Mapping sanity for the self-test: every named key has a scan code.
pub fn self_test() -> bool {
    let named = (1..=255u8).filter(|&k| key_name(k).is_some());
    named.clone().all(|k| scan_codes(k)[0] != 0) && named.count() >= 80 && parse_key("num8") == Some(VK_NUMPAD8) && key_name(VK_F1 + 11).as_deref() == Some("F12")
}

extern "C" {
    /// `kbd.rs`'s IRQ1 key table (`#[no_mangle]` there): 1 = down, by scan code.
    static ASCENT_KEYS: [u8; 256];
}

/// Is virtual key `vk` held, straight from the IRQ1 handler's table (the screens poll
/// this from inside their closures; it needs the IRQ1 hook, not `/KBBIOS`).
pub fn key(vk: u8) -> bool {
    scan_codes(vk).iter().any(|&s| s != 0 && unsafe { core::ptr::read_volatile(core::ptr::addr_of!(ASCENT_KEYS[usize::from(s)])) } != 0)
}
