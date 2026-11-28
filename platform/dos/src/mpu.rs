//! General MIDI out through an MPU-401 in UART mode (the SB16's, an MPU on a wavetable
//! card or daughterboard, a Roland SCC-1): `dos_music=mpu` or `/MIDI:MPU[:port]`. The
//! song's messages go out as they are, as the Win95 build sends them to `midiOutShortMsg`.

use crate::dos::{inb, outb};

pub struct Mpu {
    pub port: u16,
    pub bytes: u32,
    pub timeouts: u32,
}

impl Mpu {
    /// Reset (FFh), then UART mode (3Fh), each acknowledged with FEh on the data port.
    /// `None` when nothing answers at `port`.
    pub fn open(port: u16) -> Option<Mpu> {
        let cmd = |v: u8| -> bool {
            for _ in 0..100_000 {
                if unsafe { inb(port + 1) } & 0x40 == 0 {
                    unsafe { outb(port + 1, v) };
                    return true;
                }
            }
            false
        };
        let ack = || -> bool {
            for _ in 0..100_000 {
                if unsafe { inb(port + 1) } & 0x80 == 0 && unsafe { inb(port) } == 0xFE {
                    return true;
                }
            }
            false
        };
        // A card already in UART mode does not ack the reset: reset twice.
        let first = cmd(0xFF) && ack();
        if !first && !(cmd(0xFF) && ack()) {
            return None;
        }
        if !cmd(0x3F) {
            return None;
        }
        let _ = ack(); // some clones don't ack 3Fh
        Some(Mpu { port, bytes: 0, timeouts: 0 })
    }

    fn put(&mut self, b: u8) {
        for _ in 0..20_000 {
            if unsafe { inb(self.port + 1) } & 0x40 == 0 {
                unsafe { outb(self.port, b) };
                self.bytes += 1;
                return;
            }
        }
        self.timeouts += 1;
    }

    /// One short message (status | data1 << 8 | data2 << 16), 2 or 3 bytes.
    pub fn short(&mut self, msg: u32) {
        let st = msg as u8;
        self.put(st);
        self.put((msg >> 8) as u8 & 127);
        if !matches!(st & 0xF0, 0xC0 | 0xD0) {
            self.put((msg >> 16) as u8 & 127);
        }
    }

    pub fn close(&mut self) {
        for ch in 0..16u32 {
            self.short(0xB0 | ch | 123 << 8);
        }
        for _ in 0..1000 {
            if unsafe { inb(self.port + 1) } & 0x40 == 0 {
                unsafe { outb(self.port + 1, 0xFF) };
                break;
            }
        }
    }
}
