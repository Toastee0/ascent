//! Automated checks of the non-rendering side, each ending in a `RESULT: n/n` line for the
//! emulator loop (`emu/run-in-86box.ps1`), which can inject keys and mouse moves once the
//! program prints `ASCENT-INPUT-READY` on COM1 (`-Inputs`).
//!
//! `/INPUTTEST [/EXPECT:MOUSE]`: the clock against the BIOS tick, the TSC calibration,
//! ASCENT.CFG parsing (a Win95 file with rebound keys round-trips), the VK -> scan code
//! table, the joystick maths and detection, the mouse driver, then 8 s of live input
//! through `input::player_input` with a rebound forward key (`I`): the script presses I,
//! Ctrl, moves the mouse right and clicks the left button; each must show in the
//! engine's `Input`.

use crate::cfg::{self, Config};
use crate::input::{self, Devices};
use crate::kbd::Keyboard;
use crate::{dosfile, joy, mouse, ticks, vk};
use alloc::string::String;
use alloc::vec::Vec;

pub struct Checks {
    list: Vec<(String, bool)>,
}

impl Checks {
    pub fn new() -> Self {
        Checks { list: Vec::new() }
    }

    pub fn check(&mut self, what: &str, ok: bool, detail: &str) {
        println!("[{}] {}: {}{}{}", self.list.len() + 1, what, if ok { "OK" } else { "FAIL" }, if detail.is_empty() { "" } else { " - " }, detail);
        self.list.push((String::from(what), ok));
    }

    pub fn finish(&self) -> u8 {
        let n = self.list.iter().filter(|c| c.1).count();
        println!("RESULT: {}/{} checks passed", n, self.list.len());
        u8::from(n != self.list.len())
    }
}

pub fn input_test(pic_master: u8) -> u8 {
    let mut c = Checks::new();
    let expect_mouse = crate::cmdline_has("/EXPECT:MOUSE");

    // Clock: 8254 microseconds against BIOS ticks over ~0.55 s.
    let mhz = ticks::calibrate();
    let bt = || unsafe { core::ptr::read_volatile(0x46C as *const u32) };
    let b0 = bt();
    while bt() == b0 {}
    let (t0, b1) = (ticks::now_us(), bt());
    let mut prev = t0;
    let mut backwards = 0u32;
    let mut reads = 0u32;
    while bt().wrapping_sub(b1) < 10 {
        let t = ticks::now_us();
        if t < prev {
            if backwards < 4 {
                println!("  clock step back: {} -> {} ({} us)", prev, t, prev - t);
            }
            backwards += 1;
        }
        prev = t;
        reads += 1;
    }
    let us = ticks::now_us() - t0;
    let want = 10 * 54_925u64;
    let ok = backwards == 0 && us * 100 >= want * 97 && us * 100 <= want * 103;
    c.check("clock", ok, &alloc::format!("10 BIOS ticks = {} us on the 8254 (want {}), {} reads ({} ns each), {} backwards; TSC {} MHz", us, want, reads, us * 1000 / u64::from(reads.max(1)), backwards, mhz));

    let (ok, detail) = cfg::self_test();
    c.check("ASCENT.CFG parse (Win95 file, rebound keys, round trip)", ok, &detail);
    c.check("VK -> scan code table", vk::self_test(), "");
    c.check("joystick calibration maths", joy::self_test(), "");
    let (config, notes) = cfg::load();
    for n in &notes {
        println!("  {}", n);
    }

    let t = ticks::now_us();
    let joy = joy::Joy::open(config.joy_cal);
    let jt = ticks::now_us() - t;
    c.check("joystick detection", jt < 50_000, &alloc::format!("{} in {} us", if joy.is_some() { "stick found" } else { "no stick" }, jt));

    let mouse = mouse::Mouse::open();
    c.check("mouse driver (INT 33h)", mouse.is_some() || !expect_mouse, if mouse.is_some() { "present" } else { "absent" });

    // Live input with a rebound forward key.
    let (mut controls, _) = Config::parse("key_forward=I\r\n");
    controls.controls.mouse = true;
    let kb = Keyboard::open(pic_master, crate::cmdline_has("/KBBIOS"));
    let mut d = Devices { kb, mouse, joy };
    dosfile::com1("ASCENT-INPUT-READY");
    println!("  live input for 8 s: press I (forward), Ctrl (fire), move the mouse right, click left; Esc ends");
    let (mut fwd, mut fire_key, mut yaw, mut click, mut fwd_w) = (false, false, 0.0f32, false, false);
    let (mut mdx, mut mdy) = (0i32, 0i32);
    let start = ticks::now_us();
    let mut last = start;
    let mut frames = 0u32;
    loop {
        let now = ticks::now_us();
        if now - start > 8_000_000 || d.vk(vk::VK_ESCAPE) {
            break;
        }
        if now - last < 20_000 {
            continue;
        }
        let dt = (now - last) as f32 / 1e6;
        last = now;
        d.poll();
        frames += 1;
        let inp = input::player_input(&mut d, &controls.controls, false, dt);
        let ctrl = d.vk(vk::VK_CONTROL);
        let left = d.mouse.as_ref().is_some_and(|m| m.button(0));
        if let Some(m) = d.mouse.as_ref() {
            mdx += m.dx;
            mdy += m.dy;
        }
        if inp.thrust.z > 0.0 {
            fwd = true;
            fwd_w |= d.vk(b'W');
        }
        if ctrl && inp.fire_primary {
            fire_key = true;
        }
        if left && !ctrl && inp.fire_primary {
            click = true;
        }
        if inp.rotate.y > yaw {
            yaw = inp.rotate.y;
        }
    }
    let irqs = d.kb.irqs();
    d.kb.close();
    println!("  {} input frames, {} keyboard IRQs, mouse moved {},{} mickeys over {} polls", frames, irqs, mdx, mdy, d.mouse.as_ref().map_or(0, |m| m.polls));
    c.check("rebound key (key_forward=I) thrusts forward", fwd && !fwd_w, "");
    c.check("Ctrl fires the primary", fire_key, "");
    if d.mouse.is_some() || expect_mouse {
        c.check("mouse right turns right", yaw > 0.05 && mdx > 0, &alloc::format!("max yaw {:.2}", yaw));
        c.check("left button fires the primary", click, "");
    }
    c.finish()
}

/// `/AUDIOTEST [/RATE:11025] [/MIDI:MPU] [/DATA:DIR]`: the Sound Blaster and the music
/// device on a fixed schedule, for a recording of the emulator's output:
/// - t = 0..3 s: six of Descent's sounds by number (`play_event`), 0.5 s apart;
/// - 4..8 s: one looped sound, hard left for 0.5 s, swept to hard right over 3 s, then
///   hard right for 0.5 s;
/// - 9..24 s: the title song (`descent.hmp`) on the FM synth (or the MPU);
/// silence in between. Checks here: the bank, the card, the interrupt rate against the
/// clock, the mixer and the MIDI stream; the WAV itself is checked on the host
/// (`platform/dos/tools/wavcheck.py`).
pub fn audio_test(pic_master: u8, pic_slave: u8) -> u8 {
    let mut c = Checks::new();
    ticks::calibrate();
    let (config, notes) = cfg::load();
    for n in &notes {
        println!("  {}", n);
    }
    let data = crate::data_dir();
    let free0 = crate::heap_free();
    let a = crate::sound::open_logged(&data, &config, pic_master, pic_slave);
    let Some(mut a) = a else {
        c.check("audio opened (bank, card)", false, "see above");
        return c.finish();
    };
    c.check("sound bank and audio state", true, &alloc::format!("{} KB of heap ({} KB free before)", a.bytes / 1024, free0 / 1024));
    c.check("Sound Blaster running", a.has_digital(), &a.backend.clone());
    let want_music = !crate::cmdline_has("/NOMUSIC");
    let t0 = ticks::now_us();
    let at = |s: f32| t0 + (s * 1e6) as u64;
    let wait_until = |t: u64| {
        while ticks::now_us() < t {
            core::hint::spin_loop();
        }
    };
    let irq0 = a.irqs();
    // Six effects by Descent sound number: the first six mapped ones from 10 up.
    let mut played = Vec::new();
    for n in 10u16..250 {
        if played.len() >= 6 {
            break;
        }
        let v = a.play_event(&ascent_audio::SoundEvent::ui(n));
        if !v.is_none() {
            played.push(n);
            wait_until(at(played.len() as f32 * 0.5));
        }
    }
    println!("  effects played: sound numbers {:?}", played);
    wait_until(at(4.0));
    // Pan sweep: the longest sound, looped.
    let idx = a.longest_sound();
    let v = a.play_index(idx, 1.0, 0.0, true);
    let sweep0 = ticks::now_us();
    while ticks::now_us() < at(8.0) {
        let f = (((ticks::now_us() - sweep0) as f32 - 0.5e6) / 3e6).clamp(0.0, 1.0);
        a.set_voice(v, 1.0, f);
        a.update();
        ticks::delay_us(20_000);
    }
    a.stop(v);
    println!("  pan sweep: PIG sound {} looped, hard left 0.5 s, to hard right over 3 s, hard right 0.5 s", idx);
    wait_until(at(9.0));
    let m0 = a.midi_sent();
    let song = a.music_song(ascent_audio::SongId::Title);
    while ticks::now_us() < at(24.0) {
        a.update();
        ticks::delay_us(20_000);
    }
    let (pos, _) = a.music_position();
    a.stop_music();
    let midi = a.midi_sent() - m0;
    let elapsed = ticks::now_us() - t0;
    let irqs = a.irqs() - irq0;
    let frames = if a.rate == 22050 { 1024 } else { 512 };
    let want = elapsed * u64::from(a.rate) / 1_000_000 / frames;
    println!("  audio: {}", a.stats_line());
    if a.has_digital() {
        c.check("interrupt rate", irqs as u64 * 100 >= want * 95 && irqs as u64 * 100 <= want * 105, &alloc::format!("{} interrupts in {} ms, {} expected at {} Hz", irqs, elapsed / 1000, want, a.rate));
        c.check("effects played", played.len() == 6, "");
    }
    if want_music {
        c.check("music device", a.music_dev != "none", &a.music_dev.clone());
        c.check("title song played", song && midi > 200 && pos > 14_000_000, &alloc::format!("{} MIDI messages, song clock {} ms", midi, pos / 1000));
    }
    dosfile::com1("ASCENT-AUDIO-DONE");
    a.shutdown();
    c.finish()
}
