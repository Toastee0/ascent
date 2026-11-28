//! An analog joystick on the game port (0x201), read as Descent's `joystick.c` did: start
//! the four one-shots with a write, then time how long each axis bit stays high, with
//! interrupts off. The time comes from the 8254's channel-0 count (1.19 MHz, counting
//! down by 2 per clock in mode 3), so a reading is 0..~1.5 ms; an axis whose bit is still
//! high after `TIMEOUT` clocks is absent.
//!
//! Calibration as Descent's (`joy_set_cen`, `joy_set_ul`, `joy_set_lr`: centre, then
//! upper left, then lower right; the Options menu's "Calibrate joystick" walks through
//! the three), kept in ASCENT.CFG as `dos_joystick_cal=cx,cy,left,top,right,bottom`
//! (raw 8254 clocks). Without one, the centre is the first reading and the range grows
//! as the stick is moved. Axes map to -1..1 with the Win95 build's 25 % dead zone;
//! buttons are bits 4..7 of the port, low when pressed (A1, A2, B1, B2).

use crate::dos;
use crate::ticks;

/// One-shot timeout in 8254 clocks (about 3.4 ms; a 100 k stick at the far end is ~1.2 ms).
const TIMEOUT: u32 = 4000;
const DEAD: f32 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cal {
    pub cx: u32,
    pub cy: u32,
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl Cal {
    pub fn parse(s: &str) -> Option<Cal> {
        let v: alloc::vec::Vec<u32> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        let c = Cal { cx: *v.first()?, cy: *v.get(1)?, left: *v.get(2)?, top: *v.get(3)?, right: *v.get(4)?, bottom: *v.get(5)? };
        (v.len() == 6 && c.left < c.cx && c.cx < c.right && c.top < c.cy && c.cy < c.bottom).then_some(c)
    }

    pub fn text(&self) -> alloc::string::String {
        alloc::format!("{},{},{},{},{},{}", self.cx, self.cy, self.left, self.top, self.right, self.bottom)
    }

    /// A raw axis value against (min, centre, max) -> -1..1 with the dead zone.
    fn axis(raw: u32, min: u32, cen: u32, max: u32) -> f32 {
        let f = if raw >= cen {
            (raw - cen) as f32 / (max.saturating_sub(cen)).max(1) as f32
        } else {
            -((cen - raw) as f32 / (cen.saturating_sub(min)).max(1) as f32)
        };
        let f = f.clamp(-1.0, 1.0);
        if f > DEAD {
            (f - DEAD) / (1.0 - DEAD)
        } else if f < -DEAD {
            (f + DEAD) / (1.0 - DEAD)
        } else {
            0.0
        }
    }
}

/// What a read gives the game (the Win95 build's `JoyState`).
#[derive(Clone, Copy, Debug, Default)]
pub struct JoyState {
    pub x: f32,
    pub y: f32,
    /// Bit n = button n down.
    pub buttons: u32,
}

/// Raw one-shot times of the four axes (8254 clocks; `None` = no axis) and the buttons.
#[derive(Clone, Copy, Debug, Default)]
pub struct Raw {
    pub axes: [Option<u32>; 4],
    pub buttons: u32,
}

/// One timed read of the port, interrupts off for at most `TIMEOUT` clocks.
pub fn read_raw() -> Raw {
    let mut axes = [None; 4];
    let flags: u32;
    unsafe {
        core::arch::asm!("pushfd", "pop {0}", "cli", out(reg) flags);
        let buttons = !u32::from(dos::inb(0x201)) >> 4 & 0xF;
        dos::outb(0x201, 0xFF);
        let t0 = ticks::pit_count();
        let mut pending = 0xFu8;
        loop {
            let v = dos::inb(0x201);
            let e = u32::from(t0.wrapping_sub(ticks::pit_count())) / 2;
            for (i, a) in axes.iter_mut().enumerate() {
                if pending & (1 << i) != 0 && v & (1 << i) == 0 {
                    *a = Some(e);
                    pending &= !(1 << i);
                }
            }
            if pending == 0 || e > TIMEOUT {
                break;
            }
        }
        if flags & 0x200 != 0 {
            core::arch::asm!("sti");
        }
        Raw { axes, buttons }
    }
}

pub struct Joy {
    pub cal: Cal,
    /// True when `cal` came from ASCENT.CFG (or the calibration screen); false while the
    /// range is still being learnt from movement.
    pub calibrated: bool,
    pub reads: u32,
}

impl Joy {
    /// Looks for X and Y of stick A: `None` when neither one-shot comes back (nothing
    /// plugged in, or no game port: then the port reads 0xFF and nothing ever clears).
    pub fn open(saved: Option<Cal>) -> Option<Joy> {
        let r = read_raw();
        let (Some(x), Some(y)) = (r.axes[0], r.axes[1]) else {
            println!("  joystick: none on the game port (axes {:?})", r.axes);
            return None;
        };
        let (cal, calibrated) = match saved {
            Some(c) => (c, true),
            None => (Cal { cx: x, cy: y, left: x / 5, top: y / 5, right: x * 9 / 5 + 1, bottom: y * 9 / 5 + 1 }, false),
        };
        println!("  joystick: stick A at x={} y={} clocks, buttons {:#x}; {}", x, y, r.buttons,
            if calibrated { alloc::format!("calibration {} from ASCENT.CFG", cal.text()) } else { String::from("not calibrated (range learnt as it moves; Options > Calibrate joystick)") });
        Some(Joy { cal, calibrated, reads: 0 })
    }

    pub fn read(&mut self) -> Option<JoyState> {
        let r = read_raw();
        self.reads += 1;
        let (Some(x), Some(y)) = (r.axes[0], r.axes[1]) else { return None };
        if !self.calibrated {
            let c = &mut self.cal;
            c.left = c.left.min(x);
            c.right = c.right.max(x);
            c.top = c.top.min(y);
            c.bottom = c.bottom.max(y);
        }
        let c = self.cal;
        Some(JoyState { x: Cal::axis(x, c.left, c.cx, c.right), y: Cal::axis(y, c.top, c.cy, c.bottom), buttons: r.buttons })
    }
}

use alloc::string::String;

/// The pure maths, for the self-test: a calibrated stick at its centre, its ends and
/// inside the dead zone.
pub fn self_test() -> bool {
    let c = Cal { cx: 500, cy: 400, left: 100, top: 80, right: 900, bottom: 760 };
    let ok = |v: f32, want: f32| (v - want).abs() < 1e-3;
    ok(Cal::axis(500, c.left, c.cx, c.right), 0.0)
        && ok(Cal::axis(900, c.left, c.cx, c.right), 1.0)
        && ok(Cal::axis(100, c.left, c.cx, c.right), -1.0)
        && ok(Cal::axis(560, c.left, c.cx, c.right), 0.0)
        && ok(Cal::axis(700, c.left, c.cx, c.right), (0.5 - DEAD) / (1.0 - DEAD))
        && Cal::parse(&c.text()) == Some(c)
        && Cal::parse("1,2,3").is_none()
}
