//! What a multiplayer text box takes, in Windows virtual-key codes (the DOS build's
//! `vk.rs` uses the same codes over its IRQ1 table), US layout.

use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Typing {
    /// An IPv4 address: digits (top row or keypad) and dots.
    Address,
    /// A game name or password: letters (lower case, Shift for capitals), digits, space
    /// and `-`.
    Words,
    /// A chat line: `Words` and punctuation.
    Chat,
}

impl Typing {
    /// The keys that type something (Backspace, 0x08, included).
    pub fn keys(self) -> Vec<u8> {
        let digits = (b'0'..=b'9').chain(0x60..=0x69);
        match self {
            Typing::Address => digits.chain([0xBE, 0x6E, 0x08]).collect(),
            Typing::Words => digits.chain(b'A'..=b'Z').chain([0x20, 0xBD, 0x6D, 0x08]).collect(),
            Typing::Chat => digits.chain(b'A'..=b'Z').chain([0x20, 0xBD, 0x6D, 0x08, 0xBE, 0x6E, 0xBC, 0xBA, 0xBF, 0xDE, 0xBB, 0x6A, 0x6B, 0x6F]).collect(),
        }
    }

    /// The character a virtual key types (`shift` held or not), US layout.
    pub fn char_of(vk: u8, shift: bool) -> char {
        const SHIFTED: &[u8; 10] = b")!@#$%^&*(";
        match vk {
            b'0'..=b'9' if shift => SHIFTED[usize::from(vk - b'0')] as char,
            0x60..=0x69 => (b'0' + vk - 0x60) as char,
            0xBE if shift => '>',
            0xBE | 0x6E => '.',
            0xBD if shift => '_',
            0xBD | 0x6D => '-',
            0xBC if shift => '<',
            0xBC => ',',
            0xBA if shift => ':',
            0xBA => ';',
            0xBF if shift => '?',
            0xBF => '/',
            0xDE if shift => '"',
            0xDE => '\'',
            0xBB if shift => '+',
            0xBB => '=',
            0x6A => '*',
            0x6B => '+',
            0x6F => '/',
            b'A'..=b'Z' if !shift => (vk + 32) as char,
            _ => vk as char,
        }
    }
}
