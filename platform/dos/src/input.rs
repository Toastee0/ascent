//! The player's controls each frame: ASCENT.CFG's key bindings on the IRQ1 keyboard, the
//! INT 33h mouse and the game-port joystick, mapped onto the engine's `Input` exactly as
//! the Win95 build's `play::player_input` does (same axes, same mouse divisors, same
//! joystick buttons: 0 fire primary, 1 secondary, 2 fast, 3/6 bank left, 4/7 bank right).

use crate::cfg::{Action, Controls};
use crate::joy::Joy;
use crate::kbd::Keyboard;
use crate::mouse::Mouse;
use crate::vk;
use ascent_engine::Input;
use ascent_render::math::vec3;

pub struct Devices {
    pub kb: Keyboard,
    pub mouse: Option<Mouse>,
    pub joy: Option<Joy>,
}

impl Devices {
    /// Polls what needs polling (BIOS keyboard mode, the mouse counters). Once a frame.
    pub fn poll(&mut self) {
        self.kb.poll(crate::ticks::now_us());
        if let Some(m) = self.mouse.as_mut() {
            m.poll();
        }
    }

    /// Back in the game after a menu, the automap or a level load: the mouse movement
    /// made meanwhile is dropped, so the next frame starts from rest.
    pub fn flush(&mut self) {
        if let Some(m) = self.mouse.as_mut() {
            m.flush();
        }
    }

    pub fn vk(&self, k: u8) -> bool {
        vk::down(&self.kb, k)
    }

    /// Pressed since the last call, or held: for keys acted on once per press.
    pub fn hit(&mut self, k: u8) -> bool {
        vk::hit(&mut self.kb, k)
    }
}

/// `play::player_input` of the Win95 build, on DOS devices. `dt` in seconds.
pub fn player_input(d: &mut Devices, c: &Controls, invert_pitch: bool, dt: f32) -> Input {
    let js = d.joy.as_mut().and_then(|j| j.read()).unwrap_or_default();
    let mouse = d.mouse.as_ref().filter(|_| c.mouse);
    let down = |a: Action| -> bool {
        let m = mouse.is_some_and(|m| c.mouse_buttons.iter().enumerate().any(|(i, b)| *b == Some(a) && m.button(i)));
        m || c.keys_of(a).iter().any(|&k| k != 0 && vk::down(&d.kb, k))
    };
    let b = |n: u32| js.buttons & (1 << n) != 0;
    let axis = |pos: Action, neg: Action| (down(pos) as i32 - down(neg) as i32) as f32;
    let fast = if down(Action::Fast) || b(2) { 2.0 } else { 1.0 };
    let mut pitch = axis(Action::PitchDown, Action::PitchUp) + js.y;
    let mut yaw = axis(Action::TurnRight, Action::TurnLeft) + js.x;
    if let Some(m) = mouse {
        let k = f32::from(c.mouse_sensitivity) / 8.0 / 30.0;
        let per_s = 1.0 / dt.max(1.0 / 200.0);
        yaw += m.dx as f32 * per_s * k / 35.0;
        pitch += m.dy as f32 * per_s * k / 25.0;
    }
    if invert_pitch {
        pitch = -pitch;
    }
    let bank = axis(Action::BankRight, Action::BankLeft) + ((b(4) || b(7)) as i32 - (b(3) || b(6)) as i32) as f32;
    let fwd = axis(Action::Forward, Action::Reverse);
    let side = axis(Action::SlideRight, Action::SlideLeft);
    let up = axis(Action::SlideUp, Action::SlideDown);
    let mut select = 0u8;
    for n in 1..=9u8 {
        if vk::down(&d.kb, b'0' + n) {
            select = n;
        }
    }
    if vk::down(&d.kb, b'0') {
        select = 10;
    }
    Input {
        thrust: vec3(side * fast, up * fast, fwd * fast),
        rotate: vec3(pitch, yaw, bank),
        fire_primary: down(Action::FirePrimary) || b(0),
        fire_secondary: down(Action::FireSecondary) || b(1),
        flare: down(Action::Flare),
        bomb: down(Action::Bomb),
        select,
    }
}

/// Edge-detected typed keys (VK codes) for cheats and text boxes: the keys that went
/// down since the last call.
pub struct Typed {
    prev: [bool; 256],
}

impl Typed {
    pub fn new(d: &Devices) -> Typed {
        Typed { prev: core::array::from_fn(|k| k > 7 && vk::scan_codes(k as u8)[0] != 0 && d.vk(k as u8)) }
    }

    pub fn take(&mut self, d: &Devices, out: &mut alloc::vec::Vec<u8>) {
        for k in 8..=255usize {
            if vk::scan_codes(k as u8)[0] == 0 {
                continue;
            }
            let now = d.vk(k as u8);
            if now && !self.prev[k] {
                out.push(k as u8);
            }
            self.prev[k] = now;
        }
    }
}
