//! The mouse through the DOS mouse driver (INT 33h: MOUSE.COM, CTMOUSE, the Logitech
//! driver), called in real mode through DPMI 0300h. Descent read it the same way
//! (`mouse_get_delta`: function 0Bh, the motion counters in mickeys since the last read),
//! so the counts per frame feed the engine with the Win95 build's mapping
//! (`input::player_input`: 35 counts a 1/30 s frame turn at full rate, 25 pitch, at
//! sensitivity 8).

use crate::dpmi::{self, RealModeRegs};

pub struct Mouse {
    /// Buttons the driver reports (2 or 3).
    #[allow(dead_code)]
    pub buttons_present: u16,
    /// Mickeys moved since the previous `poll` (right / down positive).
    pub dx: i32,
    pub dy: i32,
    /// Bit 0 left, 1 right, 2 middle.
    pub buttons: u16,
    last_us: u64,
    pub polls: u32,
}

fn int33(ax: u16) -> RealModeRegs {
    let mut r = RealModeRegs { eax: u32::from(ax), ..Default::default() };
    let _ = dpmi::real_mode_int(0x33, &mut r);
    r
}

impl Mouse {
    /// Function 0 (reset and status): `None` without a driver. A null INT 33h vector
    /// (no driver ever loaded) would crash the real-mode call, so it is checked first.
    pub fn open() -> Option<Mouse> {
        let vec = unsafe { core::ptr::read_volatile((0x33 * 4) as *const u32) };
        if vec == 0 {
            println!("  mouse: INT 33h vector is null: no mouse driver");
            return None;
        }
        // The vector may point at an IRET (DOS 6's default for unused vectors).
        let seg = vec >> 16;
        let off = vec & 0xFFFF;
        let first = unsafe { core::ptr::read_volatile(((seg << 4) + off) as *const u8) };
        if first == 0xCF {
            println!("  mouse: INT 33h points at an IRET: no mouse driver");
            return None;
        }
        let r = int33(0x0000);
        if r.eax & 0xFFFF != 0xFFFF {
            println!("  mouse: INT 33h function 0 says no mouse (AX={:#06x})", r.eax & 0xFFFF);
            return None;
        }
        let n = (r.ebx & 0xFFFF) as u16;
        let _ = int33(0x000B); // clear the motion counters
        println!("  mouse: driver present, {} buttons", if n == 0xFFFF { 2 } else { n });
        Some(Mouse { buttons_present: if n == 0xFFFF { 2 } else { n }, dx: 0, dy: 0, buttons: 0, last_us: crate::ticks::now_us(), polls: 0 })
    }

    /// Throws away whatever the mouse did since the last poll: called when the game comes
    /// back from a menu, the automap or a level load, so that movement made while they
    /// were up does not jerk the ship. (Descent's `game_flush_inputs`.)
    pub fn flush(&mut self) {
        let _ = int33(0x000B);
        self.dx = 0;
        self.dy = 0;
        self.last_us = crate::ticks::now_us();
    }

    /// Reads the motion counters (function 0Bh) and the buttons (function 03h).
    ///
    /// The Win95 build drops the movement of any frame that comes more than 1/4 s after
    /// the previous one, as its sign that a menu was up. On the real NV1 a frame takes
    /// 200-300 ms, so that rule threw away every slow frame's mouse input: Carc's "it
    /// stops accepting mouse inputs periodically" (test 22). Menus flush explicitly now;
    /// the time rule stays only as a 2 s backstop for stalls nothing flushes after.
    pub fn poll(&mut self) {
        let m = int33(0x000B);
        let b = int33(0x0003);
        let now = crate::ticks::now_us();
        let stale = now.wrapping_sub(self.last_us) > 2_000_000;
        self.last_us = now;
        let (dx, dy) = ((m.ecx & 0xFFFF) as u16 as i16 as i32, (m.edx & 0xFFFF) as u16 as i16 as i32);
        self.dx = if stale { 0 } else { dx };
        self.dy = if stale { 0 } else { dy };
        self.buttons = (b.ebx & 0xFFFF) as u16;
        self.polls += 1;
    }

    /// Button `n` (0 left, 1 right, 2 middle) is down (as of the last poll).
    pub fn button(&self, n: usize) -> bool {
        self.buttons & (1 << n.min(2)) != 0
    }
}
