//! `ASCENT95.EXE /play [level]`: the game. Fullscreen Direct3D like `/fly` (same
//! backend, texture pool, colour-key handling and overlay text), driven by
//! `ascent_engine::Game`: Descent's flight model, collision, doors, triggers and
//! pickups, with a simple text HUD until track C's cockpit lands.
//!
//! Controls (as /fly): W/S thrust, A/D slide, arrows pitch/turn, Q/E bank, keypad -/+
//! slide up/down, Shift double thrust; Descent's weapon keys: Ctrl fire primary, Space
//! fire secondary, F flare, B bomb, 1-5 primary / 6-0 secondary weapon (track D);
//! F12 screenshot, PgUp/PgDn level, Esc quit. Every one of those is rebindable in
//! ASCENT.CFG (`key_<action>=`, see `config::Action`). The mouse steers (pitch and turn,
//! `mouse_sensitivity`) and its buttons fire; `/nomouse` or `mouse=0` turns it off. A
//! joystick works too.
//!
//! Options: `N` / `/level:N`, `/data:PATH`, `/dev:..`, `/res:WxH`, `/bpp:32`, `/texcap:N`
//! (as /fly), the audio options `/nomusic`, `/wave` (no DirectSound), `/rate:11025`,
//! `/centrepan` / `/songpan` / `/nopan` (music pan: forced centre, as written, or not sent),
//! (`AudioConfig::from_cmdline`), and the automated test `/secs:N`: an autopilot flies
//! the start route into the level's first door (it opens on contact), through it and on
//! to the nearest robot, which it shoots (track D's combat route), taking
//! PLAYSTART/PLAYDOOR/PLAYTHRU/LASER/EXPLODE/ROBOT/PLAYEND.BMP; RESULT.TXT gets the outcome,
//! shots / hits / kills, the frame-time histogram, the simulation cost per frame and
//! the audio statistics.
//! `/wake:N` keeps the N robots nearest the player aware of him once the combat route
//! starts (AI cost under load; RESULT.TXT reports the simulation cost while 10 or more
//! robots are awake). `/nowiggle` turns off the idle bob. `/debug` adds the FPS / simulation / HUD timing
//! line and the old text status lines to the HUD messages. `/cockpit` starts in cockpit
//! mode (F3 toggles cockpit / full-screen HUD, as Descent). The frame counter sits in the
//! top-right corner (`/nofps` hides it), and `/record:PORT[,MB]` streams every frame and the
//! sound to a receiver for a video of the real machine (`record.rs`, `tools/record/`).
//! `/cam:SEG,X,Y,Z,RX,RY,RZ,UX,UY,UZ,FX,FY,FZ` draws the first level from that fixed camera
//! (the host viewer's `--cam`), `/clip:merged|exact|nearonly` picks the portal walk.
//! `/z` adds a Direct3D Z buffer where the device has one (not the NV1; off by default).
//!
//! HUD: `ascent_render::hud` (track C) draws Descent's gauges in software into the
//! locked back buffer after the 3D pass (registered data; the shareware set has no
//! gauge tables and keeps the text HUD). In cockpit mode the 3D view is rendered into
//! the top 2/3 of the screen like Descent, the backend clears only those rows
//! (`clear_rows`), and `HudRenderer` keeps the cockpit below them per flip buffer: each
//! buffer gets the full cockpit once, then only the window frame, the changed gauges and
//! the text are drawn (invalidated on mode toggle, lost surfaces and level changes).
//! That is the software and fallback path: with a hardware Direct3D device the HUD, the
//! frame counter and the screen flash are textured quads in the 3D pass instead
//! (`hudtiles.rs`), so a frame never locks the back buffer (the lock waits for the card
//! to finish the scene). `/hudlock` forces the locked path for comparison; the NV1
//! keeps it unless `/hudtiles` (see there why); `/shotflash` puts a red flash on the
//! automated screenshots (to compare the two).
//!
//! Sound: `crate::audio::Audio` (track B) is created once the window exists; the level's
//! song starts on level load, `Event::Sound`s from the engine (door clips, powerup
//! pickups, wall bonks, hostages) become positional voices, and the listener follows
//! the camera every frame.

use crate::audio::Audio;
use crate::config::{Action, Controls};
use crate::dx::*;
use crate::exe_dir;
use crate::fly::{self, Data, DrawStats, LevelState, TexCache, TextBuf};
use crate::hudtiles::{self, HudTiles};
use crate::gfx_d3d::*;
use crate::screens;
use crate::win32::*;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ascent_audio::{Listener, SoundEvent, DEFAULT_MAX_DISTANCE};
use ascent_engine::api::{keys, loop_key, Event};
use ascent_engine::game::{Game, LevelData};
use ascent_engine::mathx::atan2;
use ascent_engine::nav::{route, Pilot};
use ascent_engine::object::ObjId;
use ascent_formats::gamedata::obj_type;
use ascent_engine::tables::GameTables;
use ascent_engine::walls::door_state;
use ascent_engine::{Cheat, Input};
use ascent_formats::gamedata::{wall_type, GameData};
use ascent_formats::ham::Ham;
use ascent_formats::level::Level;
use ascent_render::hud::{CockpitMode, Fb16, HudAssets, HudError, HudRenderer, HudText, HudView, PixelFormat, KEY_BLUE, KEY_GOLD, KEY_RED};
use ascent_render::math::vec3;
use ascent_render::{RenderList, Renderer, Scene, TexKey, Viewport};
use core::fmt::Write;
use core::ptr::{null, null_mut};

/// When `/record` starts taking frames (`Opts::recstart`).
#[derive(Clone, Copy, PartialEq)]
enum RecStart {
    Now,
    At(f32),
    Exit,
}

struct Opts {
    level: usize,
    secs: Option<u32>,
    force: Option<DevKind>,
    res: Option<(u32, u32)>,
    bpps: Vec<u32>,
    texcap: usize,
    data: Option<Vec<u8>>,
    wiggle: bool,
    debug: bool,
    cockpit: bool,
    /// `/wake:N`: once hunting, keep the N robots nearest the player awake (AI stress).
    wake: usize,
    /// `/boom:N`: destroy the reactor N seconds in (the countdown and level end).
    boom: Option<f32>,
    /// `/brief` / `/nobrief`: show the briefing before each level (default: on, except
    /// in automated `/secs` runs).
    brief: Option<bool>,
    /// `/bands:K`: the renderer's depth-band ratio (`Renderer::depth_bands`; 0 = off).
    bands: Option<f32>,
    /// `/soft` / `/nosoft`: our own software renderer (ascent-render::soft) instead of
    /// Direct3D. Default: on when there is no 3D hardware and no `/dev:` was asked for.
    soft: Option<bool>,
    /// `/blit`: software frames go to the screen by a DirectDraw BltFast from system
    /// memory (the 2D blitter) instead of CPU stores into the locked back buffer.
    blit: bool,
    /// `/tick:30` or `/tick:60`: simulation ticks per second. Default: 30 with the
    /// software renderer (a P166's frame rate; Descent simulated once per frame), else 60.
    tick_hz: Option<u32>,
    /// A level was asked for on the command line (`/play 3`): straight into it.
    level_given: bool,
    /// `/diff:N`: difficulty 1 (Trainee) .. 5 (Insane), as Descent numbers them.
    difficulty: Option<u8>,
    /// `/menu` / `/nomenu`: the main menu before the game. Default: on unless a level
    /// was given or the run is automated.
    menu: Option<bool>,
    /// `/screens`: in an automated run, show the score, game-over and menu screens too
    /// (one frame each, saved as BMPs) instead of the quick HUD summary.
    screens: bool,
    /// `/nomouse`: leave the mouse alone (ASCENT.CFG `mouse=0` does the same).
    nomouse: bool,
    /// `/primary`: only the primary display's DirectDraw (skip 3D add-in cards).
    primary_only: bool,
    /// `/exit:N`: N seconds in, the autopilot flies to the exit and out (all keys given).
    exit_at: Option<f32>,
    /// The frame counter in the top-right corner: on by default, `/nofps` hides it.
    fps: bool,
    /// `/record:PORT[,MB]`: stream every frame and the sound to a receiver (`record.rs`).
    record: Option<(u16, u32)>,
    /// `/recstart:SECS` or `/recstart:exit`: when the recording starts (default: at once).
    /// The ring holds about 30 s at 320x240 on a machine whose network cannot keep up.
    recstart: RecStart,
    /// `/soft16`: the software renderer keeps a 16-bit screen (default: 8-bit, like
    /// Descent, with the view copied to the screen as is).
    soft16: bool,
    /// `/hudlock`: draw the HUD and the flash into the locked back buffer even on 3D
    /// hardware (the old path, to compare with `hudtiles.rs`).
    hudlock: bool,
    /// `/hudtiles`: the textured HUD on the NV1 too (where the locked path is the default).
    hudtiles: bool,
    /// `/shotflash`: a red screen flash on each automated screenshot's frame.
    shotflash: bool,
    /// `/cam:SEG,X,Y,Z,RX,RY,RZ,UX,UY,UZ,FX,FY,FZ` (as /fly, the `--cam` of the host
    /// viewer's sweeps): the view is drawn from this fixed camera in the first level
    /// loaded, whatever the ship does (renderer cost in one spot of a level).
    cam: Option<(usize, [f32; 12])>,
    /// `/clip:merged|exact|nearonly`: the renderer's portal walk (`ClipMode`; default merged).
    clip: Option<ascent_render::ClipMode>,
    /// `/z`: a Direct3D Z buffer on a device that has one (never the NV1). Off by default:
    /// the faces come in painter's order already.
    z: bool,
}

fn parse_opts(cmdline: &[u8]) -> Opts {
    let mut o = Opts { level: 1, secs: None, force: None, res: None, bpps: vec![16, 32], texcap: 256, data: None, wiggle: true, debug: false, cockpit: false, wake: 0, boom: None, brief: None, bands: None, soft: None, blit: false, tick_hz: None, level_given: false, difficulty: None, menu: None, screens: false, soft16: false, nomouse: false, primary_only: false, exit_at: None, fps: true, record: None, recstart: RecStart::Now, hudlock: false, hudtiles: false, shotflash: false, cam: None, clip: None, z: false };
    let s = core::str::from_utf8(fly::args_of(cmdline)).unwrap_or("");
    for t in s.split([' ', '\t']).filter(|t| !t.is_empty()) {
        let t = t.to_ascii_lowercase();
        let bare = !(t.starts_with('/') || t.starts_with('-'));
        let t = t.trim_start_matches(['/', '-']);
        if bare {
            if let Ok(n) = t.parse::<usize>() {
                o.level = n.max(1);
                o.level_given = true;
            }
        } else if let Some(n) = t.strip_prefix("level:") {
            o.level = n.parse::<usize>().unwrap_or(1).max(1);
            o.level_given = true;
        } else if let Some(n) = t.strip_prefix("diff:") {
            o.difficulty = n.parse::<u8>().ok().filter(|d| (1..=5).contains(d)).map(|d| d - 1);
        } else if t == "menu" {
            o.menu = Some(true);
        } else if t == "nomenu" {
            o.menu = Some(false);
        } else if t == "screens" {
            o.screens = true;
        } else if t == "primary" {
            o.primary_only = true;
        } else if let Some(n) = t.strip_prefix("secs:") {
            o.secs = Some(n.parse::<u32>().unwrap_or(45).clamp(1, 3600));
        } else if let Some(n) = t.strip_prefix("texcap:") {
            o.texcap = n.parse::<usize>().unwrap_or(256).clamp(1, 4096);
        } else if let Some(d) = t.strip_prefix("dev:") {
            o.force = match d {
                "hal" => Some(DevKind::Hal),
                "rgb" => Some(DevKind::Rgb),
                "mmx" => Some(DevKind::Mmx),
                _ => None,
            };
        } else if let Some(r) = t.strip_prefix("res:") {
            let mut it = r.split('x');
            if let (Some(Ok(w)), Some(Ok(h))) = (it.next().map(|x| x.parse::<u32>()), it.next().map(|x| x.parse::<u32>())) {
                o.res = Some((w, h));
            }
        } else if t == "bpp:32" {
            o.bpps = vec![32];
        } else if t == "nowiggle" {
            o.wiggle = false;
        } else if t == "debug" {
            o.debug = true;
        } else if t == "cockpit" {
            o.cockpit = true;
        } else if t == "hudlock" {
            o.hudlock = true;
        } else if t == "hudtiles" {
            o.hudtiles = true;
        } else if t == "shotflash" {
            o.shotflash = true;
        } else if t == "brief" {
            o.brief = Some(true);
        } else if t == "nobrief" {
            o.brief = Some(false);
        } else if let Some(k) = t.strip_prefix("boom:") {
            o.boom = k.parse().ok();
        } else if let Some(k) = t.strip_prefix("softprof:") {
            // SAFETY: set once before rendering starts (single-threaded renderer).
            unsafe { ascent_render::soft::PROFILE_MODE = k.parse().unwrap_or(0) };
        } else if let Some(k) = t.strip_prefix("softasm:") {
            // `/softasm:0`: the Rust run loop instead of the assembly one (x86).
            // SAFETY: as above.
            unsafe { ascent_render::soft::ASM_RUNS = k != "0" };
        } else if let Some(k) = t.strip_prefix("subdiv:") {
            // `/subdiv:PX`: cut wall triangles until the texture drifts at most PX
            // pixels (the NV1 has no perspective correction); 0 = off.
            // SAFETY: as above.
            unsafe { fly::SUBDIV_PX = k.parse::<f32>().unwrap_or(8.0).max(0.0) };
        } else if let Some(k) = t.strip_prefix("bands:") {
            o.bands = k.parse::<f32>().ok();
        } else if t == "soft" {
            o.soft = Some(true);
        } else if t == "nosoft" {
            o.soft = Some(false);
        } else if t == "blit" {
            o.blit = true;
        } else if t == "soft16" {
            o.soft16 = true;
        } else if t == "nomouse" {
            o.nomouse = true;
        } else if let Some(n) = t.strip_prefix("exit:") {
            o.exit_at = n.parse::<f32>().ok();
        } else if t == "fps" {
            o.fps = true;
        } else if t == "nofps" {
            o.fps = false;
        } else if let Some(n) = t.strip_prefix("record:") {
            // `/record:PORT[,MB]`: stream the frames and the sound to the receiver that
            // connects to PORT, through a ring of MB megabytes (default 32).
            let mut it = n.split(',');
            let port = it.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(7301);
            let mb = it.next().and_then(|m| m.parse::<u32>().ok()).unwrap_or(32);
            o.record = Some((port, mb));
        } else if let Some(n) = t.strip_prefix("recstart:") {
            o.recstart = if n == "exit" { RecStart::Exit } else { n.parse::<f32>().map_or(RecStart::Now, RecStart::At) };
        } else if let Some(n) = t.strip_prefix("tick:") {
            o.tick_hz = n.parse::<u32>().ok();
        } else if let Some(n) = t.strip_prefix("wake:") {
            o.wake = n.parse::<usize>().unwrap_or(10).min(64);
        } else if t == "z" {
            o.z = true;
        } else if let Some(c) = t.strip_prefix("clip:") {
            o.clip = match c {
                "exact" => Some(ascent_render::ClipMode::Exact),
                "merged" => Some(ascent_render::ClipMode::Merged),
                "nearonly" => Some(ascent_render::ClipMode::NearOnly),
                _ => None,
            };
        } else if let Some(c) = t.strip_prefix("cam:") {
            let mut it = c.split(',');
            let seg = it.next().and_then(|x| x.trim().parse::<usize>().ok());
            let v: Vec<f32> = it.filter_map(|x| x.trim().parse::<f32>().ok()).collect();
            if let (Some(seg), Ok(a)) = (seg, <[f32; 12]>::try_from(v.as_slice())) {
                o.cam = Some((seg, a));
            }
        } else if let Some(p) = t.strip_prefix("data:") {
            let mut v = p.as_bytes().to_vec();
            if !v.ends_with(b"\\") && !v.ends_with(b"/") {
                v.push(b'\\');
            }
            o.data = Some(v);
        }
    }
    o
}

/// Descent's briefing before a level: the story (level 0) and then level 1 at the start of
/// a new game, each level's own screen after that. Enter or Space finishes typing the page
/// or turns it; Esc skips the rest. Drawn in software into the locked back buffer (16 bpp,
/// or 8 bpp in each screen's own palette). Automated runs (`/secs` with `/brief`) save BRIEF1.BMP and BRIEF2.BMP and go on.
#[allow(clippy::too_many_arguments)]
fn briefing(be: &mut D3dBackend, data: &Data, levels: &[i8], fmt: PixelFormat, audio: Option<&Audio>, automated: bool, dir: &[u8], freq: i64) {
    briefing_text(be, data, levels, "briefing.txb", ascent_audio::SongId::Briefing, fmt, audio, automated, dir, freq);
}

/// The ending (`ENDING_SHAREWARE` / `ENDING_REGISTERED` screens from `ending.txb` or
/// `endreg.txb`), with the end-game song. Automated runs save END1.BMP.
fn ending_screens(be: &mut D3dBackend, data: &Data, fmt: PixelFormat, audio: Option<&Audio>, automated: bool, dir: &[u8], freq: i64) {
    use ascent_formats::txb;
    let (level, text) = if data.hog.get("endreg.txb").is_some() { (txb::ENDING_REGISTERED, "endreg.txb") } else { (txb::ENDING_SHAREWARE, "ending.txb") };
    briefing_text(be, data, &[level], text, ascent_audio::SongId::EndGame, fmt, audio, automated, dir, freq);
}

#[allow(clippy::too_many_arguments)]
fn briefing_text(be: &mut D3dBackend, data: &Data, levels: &[i8], txb_name: &str, song: ascent_audio::SongId, fmt: PixelFormat, audio: Option<&Audio>, automated: bool, dir: &[u8], freq: i64) {
    use ascent_formats::{bbm, fnt::Font, pcx, txb};
    use ascent_render::briefing::Briefing;
    if be.bpp != 16 && be.bpp != 8 {
        return;
    }
    let fmt = if be.bpp == 8 { PixelFormat::INDEXED8 } else { fmt };
    let shareware = data.hog.get("endreg.txb").is_none();
    let table = if shareware { txb::SHAREWARE_SCREENS } else { txb::REGISTERED_SCREENS };
    let (Some(text), Some(font)) = (data.hog.get(txb_name), data.hog.get("font3-1.fnt").and_then(|f| Font::parse(f).ok())) else {
        log!("  briefing: no {} or font3-1.fnt", txb_name);
        return;
    };
    let shot_prefix = if txb_name == "briefing.txb" { "BRIEF" } else { "END" };
    let text = txb::decode_string(text);
    let (w, h) = (be.width as usize, be.height as usize);
    let mut b = Briefing::new(table, levels, &text, &font, w, h, fmt);
    if b.pages.is_empty() {
        return;
    }
    log!("  briefing: levels {:?}, {} pages", levels, b.pages.len());
    if let Some(a) = audio {
        a.music_song(song);
    }
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let t0 = fly::qpc();
    let mut last = t0;
    let mut acc_us = 0i64;
    // The key that started the game may still be down: wait for a release first.
    let mut held = true;
    let mut picture = String::new();
    let mut shots = 0u32;
    while !b.is_done() {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            if fly::QUIT {
                // Esc (the window sets QUIT): skip the briefing, not the game.
                fly::QUIT = false;
                break;
            }
            if !fly::ACTIVE {
                Sleep(50);
                last = fly::qpc();
                continue;
            }
        }
        let now = fly::qpc();
        acc_us += (now - last) * 1_000_000 / freq;
        last = now;
        b.update((acc_us / 1000) as u32);
        acc_us %= 1000;
        let down = fly::key(0x0D) || fly::key(0x20);
        if down && !held {
            b.press();
        }
        held = down;
        if automated {
            b.press(); // type the page out at once
        }
        if b.is_done() {
            break;
        }
        if let Some(name) = b.backdrop_name() {
            if !b.has_backdrop() {
                match data.hog.get(name).map(pcx::parse) {
                    Some(Ok(img)) => {
                        b.set_backdrop(name, &img, fmt);
                        if be.bpp == 8 {
                            be.set_screen_palette(b.palette());
                        }
                    }
                    _ => log!("  briefing: {} missing", name),
                }
            }
        }
        if let Some(p) = b.current().and_then(|p| p.picture.as_ref()).filter(|p| **p != picture).cloned() {
            if let Some(Ok(img)) = data.hog.get(&alloc::format!("{p}.bbm")).map(bbm::parse) {
                b.set_picture(&p, &img, fmt);
            }
            picture = p;
        }
        if be.begin_frame() {
            be.end_scene();
            if let Some((p, pitch, bpp)) = be.lock_back() {
                if bpp == 16 || bpp == 8 {
                    let mut fb = unsafe { Fb16::from_raw(p, w, h, pitch, fmt) };
                    b.draw(&mut fb, ((now - t0) * 1000 / freq) as u32);
                }
                be.unlock_back(p);
            }
            if automated && shots < 2 {
                shots += 1;
                fly::save_shot(be, dir, &alloc::format!("{}{}.BMP", shot_prefix, shots));
            }
            be.present();
        } else {
            unsafe { Sleep(20) };
        }
        if automated {
            b.press(); // next page
            if shots >= 2 {
                b.skip();
            }
        }
    }
    // Space also fires missiles: let go of the page-turning key before the level starts.
    let until = fly::qpc() + freq;
    while (fly::key(0x0D) || fly::key(0x20)) && fly::qpc() < until {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            Sleep(10);
        }
    }
}

/// The HAM tables of the registered data (`None` for the shareware set, which has none).
fn load_ham(data: &Data) -> Result<Option<Ham>, String> {
    if data.shareware {
        return Ok(None);
    }
    Ham::parse(&data.pig_bytes[data.pig.ham_range.clone()]).map(Some).map_err(|e| alloc::format!("HAM: {}", e))
}

/// The simulation tables for the loaded data set.
fn game_tables(data: &Data, ham: Option<&Ham>) -> Result<GameTables, String> {
    match ham {
        Some(ham) => Ok(GameTables::registered(&data.pig_bytes[data.pig.ham_range.clone()], ham, &data.pig, &data.models, &data.obj_tables)),
        None => {
            let bin = data.hog.get("bitmaps.bin").ok_or_else(|| String::from("bitmaps.bin missing"))?;
            Ok(GameTables::shareware_with_hog(bin, &data.hog, &data.pig, &data.models, &data.obj_tables))
        }
    }
}

/// Maps the engine's HUD state onto track C's view: plain `Copy` data, no allocation.
/// `debug`: the text status lines, shown as HUD messages under `/debug`.
fn hud_view(g: &Game, mode: CockpitMode, time_ms: u32, debug: Option<(&TextBuf, &TextBuf)>) -> HudView {
    let h = g.hud();
    let k = |from: u8, to: u8| if h.keys & from != 0 { to } else { 0 };
    let owned = h.primaries_owned & (1 << h.primary) != 0;
    let mut v = HudView {
        mode,
        shields: h.shields,
        energy: h.energy,
        score: h.score,
        lives: h.lives.clamp(0, 255) as u8,
        keys: k(keys::BLUE, KEY_BLUE) | k(keys::GOLD, KEY_GOLD) | k(keys::RED, KEY_RED),
        primary: h.primary,
        laser_level: h.laser_level,
        quad_lasers: h.quad_lasers,
        // Descent shows f2i(VULCAN_AMMO_SCALE * rounds) (0xcc163: the 784-round maximum reads 10000).
        vulcan_ammo: ((h.vulcan_ammo.clamp(0, 5000) as u32 * 0xcc163) >> 16).min(65535) as u16,
        secondary: h.secondary,
        secondary_ammo: h.secondary_ammo,
        primary_ready: owned && if h.primary == 1 { h.vulcan_ammo > 0 } else { h.energy > 0 },
        secondary_ready: h.secondary_ammo.get(usize::from(h.secondary)).is_some_and(|&n| n > 0),
        missile_gun: h.missile_gun,
        cloaked: h.cloaked,
        invulnerable: h.invulnerable,
        time_ms,
        hide_reticle: h.dead,
        homing_lock: h.homing_lock,
        countdown: (h.countdown >= 0).then(|| h.countdown.min(32767) as i16),
        ..Default::default()
    };
    v.messages[0] = HudText::new(h.message.as_str());
    if let Some((l1, l2)) = debug {
        v.messages[1] = HudText::new(core::str::from_utf8(l1.bytes()).unwrap_or(""));
        v.messages[2] = HudText::new(core::str::from_utf8(l2.bytes()).unwrap_or(""));
    }
    v
}

/// The song number for level `index` of `data.levels` (`SongId::Level`: 1.. for
/// `levelNN`, negative for the secret `levelSN`).
/// Secret levels and the normal levels whose secret exits lead to them (Descent's
/// `Secret_level_table` for the built-in mission): secret level k is reached from
/// level `SECRET_FROM[k]`, and its exit goes on to the level after that one.
const SECRET_FROM: [usize; 3] = [10, 21, 24];

/// How many of `data.levels` are normal levels (they sort first; secret ones follow).
fn normal_levels(data: &Data) -> usize {
    data.levels.iter().filter(|n| fly::level_sort_key(n).0 == 0).count()
}

/// The level index after `cur` ends, taking its `secret` exit or not. `None`: that was
/// the last level, the game is won.
fn next_level(data: &Data, cur: usize, secret: bool) -> Option<usize> {
    let n = normal_levels(data);
    let nsecret = data.levels.len() - n;
    if cur >= n {
        // Leaving secret level k: on to the level after the one that led here.
        let from = SECRET_FROM.get(cur - n).copied()?;
        return (from < n).then_some(from);
    }
    if secret {
        if let Some(k) = SECRET_FROM.iter().position(|&f| f == cur + 1).filter(|&k| k < nsecret) {
            return Some(n + k);
        }
    }
    (cur + 1 < n).then_some(cur + 1)
}

/// "Level 3" or "Secret Level 1", as the score box titles it.
fn level_title(data: &Data, index: usize) -> String {
    let n = normal_levels(data);
    if index >= n { alloc::format!("Secret Level {}", index - n + 1) } else { alloc::format!("Level {}", index + 1) }
}

fn song_level(data: &Data, index: usize) -> i32 {
    let name = data.levels[index].to_ascii_lowercase();
    let num = |s: &str| s.split('.').next().unwrap_or("").parse::<i32>().ok();
    if let Some(n) = name.strip_prefix("levels").and_then(num) {
        -n
    } else {
        name.strip_prefix("level").and_then(num).unwrap_or(index as i32 + 1)
    }
}

fn new_game(data: &Data, tables: &GameTables, index: usize) -> Result<Game, String> {
    let name = &data.levels[index];
    let bytes = data.hog.get(name).ok_or_else(|| alloc::format!("{} not in HOG", name))?;
    let level = Level::parse(bytes).map_err(|e| alloc::format!("{}: {}", name, e))?;
    let gd = GameData::parse(bytes, level.gamedata_range.clone()).map_err(|e| alloc::format!("{}: game data: {}", name, e))?;
    let mut g = Game::new(tables, &LevelData { level: &level, game: &gd });
    g.prof.clock = Some(tsc);
    Ok(g)
}

/// `ASCENT95 /rastertest [level] [/res:WxH] [/data:DIR]`: the software rasterizer on
/// the level's start view, the Rust run loop against the assembly one (`soft::ASM_RUNS`),
/// each timed over 20 frames and compared pixel by pixel. No DirectDraw: RESULT.TXT gets
/// the numbers, RASTER.BMP the assembly path's frame, RASTER0.BMP the Rust path's.
pub fn raster_test(cmdline: &[u8]) -> u32 {
    let opts = parse_opts(cmdline);
    let dir = exe_dir();
    log!("Ascent95 /rastertest {} (software rasterizer: Rust run loop against the assembly one)", env!("CARGO_PKG_VERSION"));
    let mut pass: Vec<(&str, bool)> = Vec::new();
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let freq = freq.max(1);
    let qpc = fly::qpc;
    let data_dir = opts.data.clone().or_else(|| fly::find_data_dir(&dir)).unwrap_or_else(|| dir.clone());
    let data = match fly::load_data(&data_dir) {
        Ok(d) => d,
        Err(e) => {
            log!("Game data: {}", e);
            pass.push(("data", false));
            return fly::finish(&pass);
        }
    };
    let mut l = match fly::load_level(data, opts.level - 1) {
        Ok(l) => l,
        Err(e) => {
            log!("Level {} failed to load: {}", opts.level, e);
            pass.push(("level", false));
            return fly::finish(&pass);
        }
    };
    let (w, h) = opts.res.unwrap_or((320, 240));
    let vp = Viewport::descent(w, h);
    let mut renderer = Renderer::new();
    let mut list = RenderList::default();
    renderer.render_scene(&l.mine, &l.start, &vp, l.start_seg, |k| l.see_through(k), Some(Scene { objects: &l.objects, models: &data.models }), &mut list);
    let soft_tex: Vec<Option<usize>> = list.faces.iter().map(|f| f.tex).collect::<Vec<_>>().into_iter().map(|k| l.resolve(data, k).filter(|&j| l.tex8[j].is_some())).collect();
    let fade: Vec<u8> = data.pal.fade.iter().flatten().copied().collect();
    let grey = data.pal.closest_15bpp((16 << 10) | (16 << 5) | 16);
    log!("Level {} ({}): {} faces in the start view at {}x{}", opts.level, l.name, list.faces.len(), w, h);
    let n = (w * h) as usize;
    let mut bufs = [vec![0u8; n], vec![0u8; n]];
    const REPS: u32 = 20;
    let mut st = ascent_render::soft::Stats::default();
    for (k, asm) in [false, true].into_iter().enumerate() {
        // SAFETY: single-threaded; set before each batch of frames.
        unsafe { ascent_render::soft::ASM_RUNS = asm };
        let t0 = qpc();
        for _ in 0..REPS {
            let mut target = ascent_render::soft::Target { px: &mut bufs[k], width: w as usize, height: h as usize, stride: w as usize, rows: None };
            st = ascent_render::soft::draw_list(&list, &fade, &mut target, |i| match soft_tex[i].and_then(|j| l.tex8[j].as_ref()) {
                Some(t) => ascent_render::soft::FaceTex { texels: Some(&t.pixels), see_through: t.transparent, flat: 0 },
                None => ascent_render::soft::FaceTex { texels: None, see_through: false, flat: grey },
            });
        }
        let us = (qpc() - t0) as f32 * 1_000_000.0 / freq as f32 / REPS as f32;
        log!("  {} run loop: {} faces, {} pixels, {} spans ({} affine): {:.0} us/frame over {} frames",
            if asm { "assembly" } else { "Rust" }, st.faces, st.pixels, st.spans, st.affine_spans, us, REPS);
    }
    unsafe { ascent_render::soft::ASM_RUNS = true };
    let diff = bufs[0].iter().zip(&bufs[1]).filter(|(a, b)| a != b).count();
    log!("  differing pixels: {} of {} ({:.3}%)", diff, n, diff as f32 * 100.0 / n as f32);
    pass.push(("render", st.pixels > 0));
    // Rounding differences between the two paths move a texel edge by a pixel here and
    // there; anything beyond one pixel in a thousand is a bug.
    pass.push(("asm matches", diff * 1000 <= n));
    for (k, name) in [(0usize, "RASTER0.BMP"), (1, "RASTER.BMP")] {
        let mut rgb = Vec::with_capacity(n * 3);
        for &i in &bufs[k] {
            rgb.extend_from_slice(&data.pal.rgb8(i));
        }
        let ok = crate::d3dprobe::write_bmp(&crate::path_in(&dir, name), w, h, &rgb);
        log!("{} {}x{}: {}", name, w, h, if ok { "written" } else { "FAILED" });
    }
    fly::finish(&pass)
}

/// The Pentium's time-stamp counter: the engine's per-section tick profile clock.
fn tsc() -> u64 {
    unsafe { core::arch::x86::_rdtsc() }
}

/// See-through test for any key the game may draw (level keys, door frames).
fn see_through(l: &LevelState, k: TexKey) -> bool {
    l.see_through(k) || l.obj_tex.get(&k).and_then(|&j| l.tex8[j].as_ref()).is_some_and(|t| t.transparent)
}

/// The automated door test: route to the first keyless door and fly through it, then
/// the combat route (track D): on to the nearest robot, shoot it.
struct DoorTest {
    pilot: Pilot,
    wall: usize,
    beyond: usize,
    opened_at: Option<f32>,
    passed_at: Option<f32>,
    shot_door: bool,
    shot_thru: bool,
    /// Combat: the robot being hunted, when it was first seen / shot at, screenshots.
    target: Option<ObjId>,
    hunting: bool,
    seen_at: Option<f32>,
    shot_laser: bool,
    shot_explode: bool,
    /// ROBOT.BMP: the hunted robot in a non-rest joint pose (track D milestone 5).
    shot_robot: bool,
    shot_countdown: bool,
    kills: u32,
}

/// Robots the player could shoot: the nearest live one within `range` and in sight.
fn nearest_robot(g: &mut Game, range: f32) -> Option<(ObjId, f32)> {
    let p = *g.player_object();
    let mut best: Option<(ObjId, f32)> = None;
    let ids: Vec<ObjId> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT && o.flags & ascent_engine::object::object_flags::EXPLODING == 0 && !o.is_dead()).map(|(i, _)| i).collect();
    for id in ids {
        let Some(o) = g.objects.get(id).copied() else { continue };
        let d = (o.pos - p.pos).len();
        if d < range && best.map_or(true, |b| d < b.1) && g.visible(usize::from(p.segment), p.pos, o.pos) {
            best = Some((id, d));
        }
    }
    best
}

/// The robot is in front of the ship within 60 units, out of its rest state, with
/// joints turned (a pose worth a screenshot).
fn robot_posed_in_view(g: &Game, id: ObjId) -> bool {
    let p = g.player_object();
    let (Some(o), Some(st)) = (g.objects.get(id), g.robot_ai(id)) else { return false };
    let to = o.pos - p.pos;
    let d = to.len();
    let states = [ascent_engine::robots::ais::FIRE, ascent_engine::robots::ais::RECO, ascent_engine::robots::ais::FLIN];
    d < 60.0 && to.dot(p.orient.f) > 0.9 * d && states.contains(&st.current_state) && g.robot_pose(id).is_some_and(|a| a.iter().any(|a| *a != [0; 3]))
}

/// Autopilot aiming: brake, turn the nose onto the robot, fire when lined up.
fn aim_input(g: &Game, target: ObjId) -> Input {
    let p = g.player_object();
    let Some(t) = g.objects.get(target) else { return Input::default() };
    let to = t.pos - p.pos;
    let local = vec3(p.orient.r.dot(to), p.orient.u.dot(to), p.orient.f.dot(to));
    let yaw = atan2(local.x, local.z);
    let pitch = -atan2(local.y, local.z);
    let rv = p.phys.rotvel;
    let steer = |err: f32, rate: f32| (err * 3.0 - rate * 8.0).clamp(-1.0, 1.0);
    let v = p.phys.velocity;
    let brake = vec3(-p.orient.r.dot(v), -p.orient.u.dot(v), -p.orient.f.dot(v)) * 0.2;
    let aligned = to.normalized().dot(p.orient.f) > 0.995;
    Input {
        thrust: vec3(brake.x.clamp(-1.0, 1.0), brake.y.clamp(-1.0, 1.0), brake.z.clamp(-1.0, 1.0)),
        rotate: vec3(steer(pitch, rv.x * 2.0), steer(yaw, rv.y), 0.0),
        fire_primary: aligned,
        ..Default::default()
    }
}

/// `/exit`: the route from the player to the exit and on through its side, every door
/// treated as openable (the player gets the keys).
fn exit_route(g: &Game, data: &Data, index: usize) -> Option<Pilot> {
    let lv = data.hog.get(&data.levels[index]).and_then(|b| Level::parse(b).ok())?;
    let (es, side) = ascent_formats::endlevel::find_exit(&lv)?;
    let start = usize::from(g.player_object().segment);
    let path = route(g, start, keys::BLUE | keys::RED | keys::GOLD, |s, d| s == usize::from(es) && d == usize::from(side))?;
    let mut p = Pilot::along(g, &path, 40.0);
    p.throttle = 0.8;
    Some(p)
}

/// A route from the player to the segment of the nearest robot (any distance).
fn robot_route(g: &Game) -> Option<Pilot> {
    let start = usize::from(g.player_object().segment);
    let keys = g.player.keys;
    let path = route(g, start, keys, |s, _| g.objects_in_segment(s).iter().any(|&id| g.objects.get(id).is_some_and(|o| o.kind == obj_type::ROBOT)))?;
    let n = path.len();
    let mut pilot = Pilot::along(g, &path[..n.saturating_sub(1)], 0.0);
    pilot.points.push(g.mine.segs[usize::from(path[n - 1].0)].center);
    pilot.throttle = 0.6;
    Some(pilot)
}

fn door_test(g: &Game) -> Option<DoorTest> {
    let start = usize::from(g.player_object().segment);
    let path = route(g, start, 0, |s, d| {
        g.walls.wall_at(s, d).is_some_and(|w| {
            let w = &g.walls.walls[w];
            w.kind == wall_type::DOOR && w.keys == 0 && w.flags & ascent_engine::walls::wall_flags::DOOR_LOCKED == 0
        })
    })?;
    let &(s, d) = path.last()?;
    let wall = g.walls.wall_at(usize::from(s), usize::from(d))?;
    let beyond = usize::from(g.mine.segs[usize::from(s)].sides[usize::from(d)].child?);
    log!("  door test: door (wall {}) at segment {} side {}, {} sides from the start, leads to segment {}", wall, s, d, path.len(), beyond);
    Some(DoorTest { pilot: Pilot::along(g, &path, 15.0), wall, beyond, opened_at: None, passed_at: None, shot_door: false, shot_thru: false, target: None, hunting: false, seen_at: None, shot_laser: false, shot_explode: false, shot_robot: false, shot_countdown: false, kills: 0 })
}

/// The mouse follows the options menu: taken when `mouse=1`, let go when not.
fn sync_mouse(cfg: &crate::config::Config, opts: &Opts, automated: bool, mouse: &mut Option<fly::Mouse>) {
    let want = cfg.controls.mouse && !opts.nomouse && !automated;
    if want != mouse.is_some() {
        *mouse = want.then(fly::Mouse::new);
        log!("Mouse: {}", if want { "on" } else { "off" });
    }
}

/// The player's controls this frame: the bound keys, the joystick and the mouse.
/// Mouse axes follow Descent's `read_flying_controls`: 35 counts a frame turn at the full
/// rate, 25 pitch (sensitivity 8), taken here per 1/30 s so the feel does not change
/// with the frame rate. Mouse forward is nose up unless `invert_pitch`, like the arrows.
fn player_input(joy: Option<&fly::Joy>, mouse: Option<&fly::Mouse>, c: &Controls, invert_pitch: bool, dt: f32) -> Input {
    let down = |a: Action| -> bool {
        let m = mouse.is_some() && c.mouse_buttons.iter().enumerate().any(|(i, b)| *b == Some(a) && fly::Mouse::button(i));
        m || c.keys_of(a).iter().any(|&k| k != 0 && fly::key(i32::from(k)))
    };
    let js = joy.and_then(fly::joy_read).unwrap_or_default();
    let b = |n: u32| js.buttons & (1 << n) != 0;
    let axis = |pos: Action, neg: Action| (down(pos) as i32 - down(neg) as i32) as f32;
    let fast = if down(Action::Fast) || b(2) { 2.0 } else { 1.0 };
    let mut pitch = axis(Action::PitchDown, Action::PitchUp) + js.y;
    let mut yaw = axis(Action::TurnRight, Action::TurnLeft) + js.x;
    if let Some(m) = mouse {
        // Counts per second over Descent's per-frame divisors at 30 frames a second.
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
    // Weapon keys 1-5 (primary) and 6-9, 0 (secondary): Descent's defaults.
    let mut select = 0u8;
    for n in 1..=9u8 {
        if fly::key(i32::from(b'0' + n)) {
            select = n;
        }
    }
    if fly::key(b'0' as i32) {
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

/// The text HUD: shields, energy, score, lives, keys, weapons, message.
fn hud_text(g: &Game, l1: &mut TextBuf, l2: &mut TextBuf, l3: &mut TextBuf) {
    let h = g.hud();
    l1.clear();
    l2.clear();
    l3.clear();
    let _ = write!(l1, "SHIELD {} ENERGY {} SCORE {} LIVES {}", h.shields, h.energy, h.score, h.lives);
    let k = |bit: u8, c: &'static str| if h.keys & bit != 0 { c } else { "-" };
    let _ = write!(
        l2,
        "KEYS {}{}{} LASER {}{} {} {}",
        k(keys::BLUE, "B"),
        k(keys::RED, "R"),
        k(keys::GOLD, "Y"),
        h.laser_level + 1,
        if h.quad_lasers { " QUAD" } else { "" },
        ascent_engine::api::SECONDARY_NAMES[usize::from(h.secondary)],
        h.secondary_ammo[usize::from(h.secondary)]
    );
    let _ = write!(l3, "{}", h.message.as_str());
}

pub fn run(cmdline: &[u8]) -> u32 {
    let mut opts = parse_opts(cmdline);
    let dir = exe_dir();
    let automated = opts.secs.is_some();
    unsafe { crate::rt::TEST_MODE = automated };
    log!("Ascent95 /play {} (the game: ascent-engine + Direct3D DX5)", env!("CARGO_PKG_VERSION"));
    // ASCENT.CFG (ASCENT95 /setup) sets the defaults; the command line overrides it.
    let mut cfg = crate::config::load_logged();
    // Without /res or an ASCENT.CFG the resolution is picked once the devices are known
    // (320x240 with no 3D hardware).
    let res_chosen = opts.res.is_some() || crate::config::exists();
    opts.res = opts.res.or(Some((cfg.width, cfg.height)));
    if cfg.bits == 32 {
        opts.bpps = vec![32];
    }
    opts.cockpit |= cfg.cockpit;
    if !cfg.briefings {
        opts.brief = opts.brief.or(Some(false));
    }
    log!("Options: level={} secs={:?} device={} res={:?} texcap={} wiggle={}", opts.level, opts.secs, opts.force.map_or("auto", |d| d.name()), opts.res, opts.texcap, opts.wiggle);
    if let Some(s) = opts.secs {
        let wd = crate::rt::start_watchdog(s + 90);
        log!("Watchdog thread ({} s): {}", s + 90, if wd { "started" } else { "FAILED to start" });
    }
    crate::rt::flush_log();
    let mut pass: Vec<(&str, bool)> = Vec::new();
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let freq = freq.max(1);
    let qpc = fly::qpc;
    let ms = |a: i64, b: i64| (b - a) as f32 * 1000.0 / freq as f32;

    // ---- game data
    let data_dir = opts.data.clone().or_else(|| fly::find_data_dir(&dir)).unwrap_or_else(|| dir.clone());
    log!("Game data folder: {}", core::str::from_utf8(&data_dir).unwrap_or("?"));
    let data = match fly::load_data(&data_dir) {
        Ok(d) => d,
        Err(e) => {
            log!("Game data: {}", e);
            pass.push(("data", false));
            crate::rt::flush_log();
            fly::fail_box(&alloc::format!("Ascent95 needs the Descent game data.\n\n{}\n\nCopy ASCENT95.EXE into your Descent folder and run it from there.", e));
            return fly::finish(&pass);
        }
    };
    let ham = match load_ham(data) {
        Ok(h) => h,
        Err(e) => {
            log!("Game tables: {}", e);
            pass.push(("data", false));
            return fly::finish(&pass);
        }
    };
    let tables = match game_tables(data, ham.as_ref()) {
        Ok(t) => t,
        Err(e) => {
            log!("Game tables: {}", e);
            pass.push(("data", false));
            return fly::finish(&pass);
        }
    };
    log!("  {} wall clips, ship mass {:.2} drag {:.3} thrust {:.2} rotthrust {:.3}, {} powerup types",
        tables.wall_anims.iter().flatten().count(), tables.ship.mass, tables.ship.drag, tables.ship.max_thrust, tables.ship.max_rotthrust, tables.powerups.len());
    pass.push(("data", true));

    // ---- DirectDraw / Direct3D (as /fly)
    let Some(ddraw) = load_ddraw() else {
        pass.push(("device+mode", false));
        fly::fail_box("DirectDraw (DDRAW.DLL) is not installed. Ascent95 needs DirectX 5 or later.");
        return fly::finish(&pass);
    };
    let Some((mut dd, mut d3d, dd_driver)) = (unsafe { open_directdraw(&ddraw, !opts.primary_only) }) else {
        pass.push(("device+mode", false));
        fly::fail_box("Direct3D (DirectX 5 or later) is not available.");
        return fly::finish(&pass);
    };
    let mut devs = unsafe { enum_devices_d3d2(d3d) };
    devs.retain(|d| d.kind != DevKind::Ramp);
    if opts.force.is_none() {
        opts.force = crate::config::display_kind(&cfg, &devs);
    }
    // No 3D hardware (software rasterizer only): a quarter of the pixels by default.
    if !res_chosen && !devs.iter().any(|d| d.kind == DevKind::Hal) {
        opts.res = Some((320, 240));
        log!("No Direct3D hardware: 320x240 by default (/res: or ASCENT95 /setup to change)");
    }
    let hinst = unsafe { GetModuleHandleA(null()) };
    let class = b"Ascent95Play\0";
    let wc = WNDCLASSA {
        style: 0,
        lpfnWndProc: fly::wndproc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    let hwnd = unsafe {
        RegisterClassA(&wc);
        CreateWindowExA(WS_EX_TOPMOST, class.as_ptr(), b"Ascent95\0".as_ptr(), WS_POPUP | WS_VISIBLE, 0, 0, 640, 480, null_mut(), null_mut(), hinst, null_mut())
    };
    if hwnd.is_null() {
        unsafe {
            release(&mut d3d);
            release(&mut dd);
        }
        pass.push(("device+mode", false));
        return fly::finish(&pass);
    }
    unsafe {
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        ShowCursor(0);
        fly::EMERGENCY_DD = dd;
        fly::EMERGENCY_HWND = hwnd;
        crate::rt::PANIC_CLEANUP = Some(fly::emergency_restore);
    }
    let mut modes = vec![(640, 480), (640, 400), (320, 240), (320, 200)];
    if let Some(r) = opts.res {
        modes.retain(|&m| m != r);
        modes.insert(0, r);
    }
    // No 3D hardware: Descent's own approach (an 8-bit span rasterizer) beats Direct3D's
    // software rasterizers by far on a Pentium.
    let soft = opts.soft.unwrap_or(opts.force.is_none() && !devs.iter().any(|d| d.kind == DevKind::Hal));
    let tick_hz = opts.tick_hz.unwrap_or(if soft { 30 } else { 60 });
    log!("Simulation: {} ticks per second", if tick_hz <= 30 { 30 } else { 60 });
    let bopts = Options { hwnd, modes, force: opts.force, want_z: opts.z, bilinear: false, bpps: opts.bpps.clone(), soft };
    let mut be = match D3dBackend::create(dd, d3d, &devs, &bopts) {
        Ok(b) => b,
        Err(e) => {
            log!("Backend init failed: {}", e);
            unsafe {
                fly::EMERGENCY_DD = null_mut();
                ShowCursor(1);
                DestroyWindow(hwnd);
            }
            pass.push(("device+mode", false));
            crate::rt::flush_log();
            fly::fail_box(&alloc::format!("Direct3D initialisation failed: {}. See RESULT.TXT.", e));
            return fly::finish(&pass);
        }
    };
    pass.push(("device+mode", true));
    // Transparency: as /fly (1-bit alpha when the device blends, else the colour key).
    // The software renderer handles holes itself and has no device to configure.
    let (mut use_alpha, mut use_key) = (false, false);
    if let Some(dev) = be.device.clone() {
    log!("Running on: {} \"{}\" at {}x{}x{} ({})", dev.kind.name(), dev.name, be.width, be.height, be.bpp, pf_string(&be.screen_pf));
    be.set_background(0.0, 0.0, 0.0);
    let caps = *dev.caps();
    let tri = caps.tri_caps;
    let fmt_alpha = be.tex_format.is_some_and(|f| f.pf.flags & DDPF_ALPHAPIXELS != 0 && f.pf.a_mask != 0);
    let can_key = tri.texture_caps & D3DPTEXTURECAPS_TRANSPARENCY != 0;
    use_alpha = fmt_alpha && tri.src_blend_caps & D3DPBLENDCAPS_SRCALPHA != 0 && tri.dest_blend_caps & D3DPBLENDCAPS_INVSRCALPHA != 0;
    use_key = !use_alpha && can_key;
    if use_alpha {
        chk("SetRenderState(SRCBLEND)", be.set_render_state(D3DRENDERSTATE_SRCBLEND, D3DBLEND_SRCALPHA));
        chk("SetRenderState(DESTBLEND)", be.set_render_state(D3DRENDERSTATE_DESTBLEND, D3DBLEND_INVSRCALPHA));
        if tri.texture_blend_caps & D3DPTBLENDCAPS_MODULATEALPHA != 0 {
            chk("SetRenderState(TEXTUREMAPBLEND)", be.set_render_state(D3DRENDERSTATE_TEXTUREMAPBLEND, D3DTBLEND_MODULATEALPHA));
        }
    } else if use_key {
        chk("SetRenderState(COLORKEYENABLE, 0)", be.set_render_state(D3DRENDERSTATE_COLORKEYENABLE, 0));
    }
    log!("  transparency: {}", if use_alpha { "1-bit alpha" } else if use_key { "colour key" } else { "none" });
    }
    TexCache::init_palette(&mut be, &data.pal);
    let mut cache = TexCache::new(&be, &data.pal, opts.texcap, use_key);
    let joy = if cfg.joystick { fly::joy_open() } else { log!("Joystick: off (ASCENT.CFG joystick=0)"); None };
    let mut mouse = if cfg.controls.mouse && !opts.nomouse && !automated {
        log!("Mouse: on (sensitivity {})", cfg.controls.mouse_sensitivity);
        Some(fly::Mouse::new())
    } else {
        log!("Mouse: off");
        None
    };

    // ---- HUD (track C): Descent's gauges, drawn in software into the locked back buffer.
    let hud_fmt = {
        let (r, g, b) = be.back_masks();
        PixelFormat::from_masks(r, g, b).unwrap_or(PixelFormat::RGB555)
    };
    // Software rendering plays in 8-bit colour, as Descent did: the view and the HUD are
    // palette indices and reach the screen by a plain copy (half the bytes of 16-bit, no
    // conversion). Briefings show each picture's own palette. No display mode changes
    // after this one: some old drivers hang switching modes back and forth.
    let mut soft8 = be.soft && !opts.blit && !opts.soft16;
    if soft8 {
        be.set_screen_palette(&core::array::from_fn(|i| data.pal.rgb8(i as u8)));
        soft8 = be.set_soft_depth(8);
        if !soft8 {
            log!("  software: no 8-bit screen; staying at 16 bits");
        }
    }
    let game_fmt = if soft8 { PixelFormat::INDEXED8 } else { hud_fmt };
    // Registered data: the HAM's gauge tables; shareware: the same from bitmaps.tbl.
    let hud_assets: Option<HudAssets> = if be.bpp == 16 || soft8 {
        let th = qpc();
        let (w, h) = (be.width as usize, be.height as usize);
        let built = match &ham {
            Some(ham) => HudAssets::load(&data.hog, &data.pig, ham, &data.pal, w, h, game_fmt),
            None => data
                .hog
                .get("bitmaps.bin")
                .ok_or(HudError::Missing("bitmaps.bin"))
                .and_then(|bin| HudAssets::load_shareware(&data.hog, &data.pig, bin, &data.pal, w, h, game_fmt)),
        };
        match built {
            Ok(a) => {
                log!("  HUD: assets for {}x{} {:?} built in {:.0} ms, cockpit {} opaque pixels", be.width, be.height, game_fmt, ms(th, qpc()), a.cockpit_pixels());
                Some(a)
            }
            Err(e) => {
                log!("  HUD: {} (text HUD instead)", e);
                None
            }
        }
    } else {
        log!("  HUD: {} bpp back buffer (text HUD)", be.bpp);
        None
    };
    // Cockpit mode: the 3D pass (clear + draw) stays within the top 2/3, so the rows below
    // keep the cockpit from frame to frame (one row of slack for the view's bottom edge).
    // Without our own clear (`clear_target` off) nothing guarantees that: redraw in full.
    let hud_keep: Option<usize> = hud_assets.as_ref().filter(|_| be.clear_target).map(|a| a.view_height(CockpitMode::Cockpit) + 1);
    // Per row of the cockpit view, the part seen through the window (software renderer).
    // The cockpit over the view rows (palette indices, 255 = window), for the software
    // renderer's masked copy.
    let cockpit_layer: Vec<u8> = hud_assets.as_ref().map(|a| a.cockpit_layer(a.view_height(CockpitMode::Cockpit))).unwrap_or_default();
    // ... and every visible run between the struts, for the rasterizer.
    let cockpit_runs: (Vec<u32>, Vec<(u16, u16)>) = if cockpit_layer.is_empty() { Default::default() } else { ascent_render::hud::transparent_runs(&cockpit_layer, be.width as usize) };
    if !cockpit_runs.1.is_empty() {
        let shown: usize = cockpit_runs.1.iter().map(|&(a, b)| usize::from(b.saturating_sub(a))).sum();
        log!("  cockpit window: {} of {} view pixels visible ({} runs)", shown, cockpit_layer.len(), cockpit_runs.1.len());
    }
    let mut hud = HudRenderer::new(2, hud_keep);
    // The software renderer writes only the cockpit window's pixels (masked copy).
    hud.view_masked = be.soft && !opts.blit;
    let mut hud_lost_seen = 0u32;
    let mut hud_mode = if opts.cockpit { CockpitMode::Cockpit } else { CockpitMode::FullScreen };
    let (mut hud_total_us, mut hud_max_us, mut hud_lock_us, mut hud_frames) = (0.0f32, 0.0f32, 0.0f32, 0u32);

    // ---- audio (track B): never fatal; without a sound card the game runs silent.
    let ta = qpc();
    let audio = match Audio::new(hwnd, data.hog_bytes, data.pig_bytes, crate::config::audio_config(&cfg, cmdline)) {
        Ok(a) => Some(a),
        Err(e) => {
            log!("Audio: {} (playing silent)", e);
            None
        }
    };
    // ---- recording (`/record`): from here on every frame and every mixed block go out.
    if let Some((port, mb)) = opts.record {
        match crate::record::start(port, mb, freq) {
            Ok(()) => {
                // Software frames are composed in system memory while recording: the
                // recorder reads them there instead of out of video memory.
                let shadow = !opts.blit && be.enable_shadow();
                log!("Recording: {} MB ring, streaming to the receiver on port {}{}; starts {}", mb, port, if shadow { "; frames composed in system memory" } else { "" },
                    match opts.recstart { RecStart::Now => String::from("now"), RecStart::At(s) => alloc::format!("at {:.0} s", s), RecStart::Exit => String::from("at the exit sequence") });
                if opts.recstart == RecStart::Now {
                    crate::record::arm((be.bpp == 8).then(|| be.screen_rgb()));
                }
            }
            Err(e) => log!("Recording: NOT started: {}", e),
        }
    }
    if let Some(a) = &audio {
        for line in &a.report {
            log!("  audio: {}", line);
        }
        log!("  audio: {} backend ready in {:.0} ms", a.backend, ms(ta, qpc()));
    }
    crate::rt::flush_log();

    // ---- loop state
    let vp_full = Viewport::descent(be.width, be.height);
    // Cockpit mode: the 3D view is the top 2/3 of the screen (Descent's cockpit window).
    let vp_cockpit = Viewport::descent(be.width, hud_assets.as_ref().map_or(be.height, |a| a.view_height(CockpitMode::Cockpit) as u32));
    let mut renderer = Renderer::new();
    if let Some(c) = opts.clip {
        renderer.clip = c;
    }
    // Descent's dynamic light (explosions, shots, flares, powerups, robots light the walls).
    let mut dyn_light = ascent_engine::lighting::DynamicLight::new();
    if let Some(k) = opts.bands {
        renderer.depth_bands = k;
    }
    log!("Depth bands: {}", if renderer.depth_bands > 1.0 { alloc::format!("ratio {} (max {} per face)", renderer.depth_bands, renderer.max_bands) } else { String::from("off") });
    let mut list = RenderList::default();
    // Software renderer state (used when be.soft): the 8-bit view, Descent's fade table
    // flattened, and palette index -> back buffer pixel.
    let mut soft_buf = vec![0u8; (be.width * be.height) as usize];
    let soft_fade: Vec<u8> = data.pal.fade.iter().flatten().copied().collect();
    let mut soft_lut: [u16; 256] = core::array::from_fn(|i| {
        let [r, g, b] = data.pal.rgb8(i as u8);
        pack(&be.screen_pf, r, g, b, 255) as u16
    });
    let mut flash_shown = [0i32; 3];
    let soft_grey = data.pal.closest_15bpp((16 << 10) | (16 << 5) | 16);
    let mut soft_tex: Vec<Option<usize>> = Vec::with_capacity(4096);
    let mut soft_row = vec![0u32; (be.width as usize).div_ceil(2) + 4];
    let (mut soft_us, mut soft_frames, mut soft_pixels) = (0.0f32, 0u32, 0u64);
    let (mut soft_spans, mut soft_affine) = (0u64, 0u64);
    // Frame profile: visibility pass (portals, clipping, models) and Flip.
    let (mut vis_us, mut flip_us, mut prof_frames) = (0.0f32, 0.0f32, 0u32);
    let (mut audio_us, mut tex_us, mut frame_us, mut lock_wait_us) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut copy_us, mut unlock_us) = (0.0f32, 0.0f32);
    let mut blit_us = 0.0f32;
    // BeginScene through EndScene: the device's own drawing time (and whatever the HAL
    // blocks on). With the slow-frame lines below, where a real NV1's frames go.
    let mut draw_us = 0.0f32;
    let mut slow_logged = 0i64;
    let mut slow_frames = 0u32;
    let mut face_tex: Vec<(Option<TexId>, bool)> = Vec::with_capacity(4096);
    let nlev = data.levels.len();
    let mut want_level = (opts.level - 1).min(nlev - 1);
    let mut lvl: Option<(LevelState, Game)> = None;
    // `/cam:`: the fixed view of the first level, once it is loaded.
    let mut fixed_cam: Option<(ascent_render::Camera, usize)> = None;
    let (mut walk_visits, mut walk_faces, mut walk_frames) = (0u64, 0u64, 0u32);
    // The screens around the levels: on unless automated (`/screens` turns them on
    // there too, one frame each); the main menu first unless a level was asked for.
    let screens_on = !automated || opts.screens;
    let mut in_menu = screens_on && opts.menu.unwrap_or(!opts.level_given && !automated);
    let mut difficulty = opts.difficulty.unwrap_or(1);
    let game_pal: [[u8; 3]; 256] = core::array::from_fn(|i| data.pal.rgb8(i as u8));
    if screens_on {
        let lines = hardware_lines(&be, &dd_driver, audio.as_ref());
        let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
        screens::hardware_info(&mut cx, &lines);
    }
    // Multiplayer (lobby.rs, netplay.rs): the main menu's Multiplayer item, or `/net` on
    // the command line, which goes straight to the Games screen (automated runs: the
    // scripted `/mphost:` / `/mpjoin:` steps). A network game goes into its level with no
    // briefing, and when it ends the Games screen comes back.
    let net_opts = crate::lobby::parse(cmdline);
    let net_wanted = net_opts.wanted;
    let mut net: Option<crate::netplay::NetGame> = None;
    // The Games screen is due: at the start with `/net`, and after each network game.
    let mut to_lobby: Option<Option<crate::netplay::Seat>> = None;
    let mut chat_keys: Vec<(u8, bool)> = Vec::with_capacity(16);
    if net_wanted {
        if automated {
            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
            net = crate::lobby::scripted(screens_on.then_some(&mut cx), &cfg, &net_opts, opts.secs.unwrap_or(60));
            pass.push(("net connect", net.is_some()));
            in_menu = false;
        } else {
            to_lobby = Some(None);
            in_menu = false;
        }
        unsafe { fly::QUIT = false };
    }
    // Set by the event handlers (which hold the game): leave the level for the menu.
    let mut to_menu = false;
    // Back from the Multiplayer menu: the main menu opens on that item.
    let mut main_sel_mp = false;
    let mut test: Option<DoorTest> = None;
    // The door and combat tests of levels already left behind: the final checks
    // read every level's, not just the one the run ended on.
    let mut done_tests: Vec<DoorTest> = Vec::new();
    let nt = unsafe { GetVersion() } & 0x8000_0000 == 0;
    let mut dstats = DrawStats { perface: nt, dump: false, faces: 0, tris: 0 };
    // NVIDIA's NV1 HAL, recognised as gfx_d3d does for its modes.
    let nv1 = be.device.as_ref().is_some_and(|d| d.is_hardware() && (d.mentions_nv() || !crate::setup::nv1_hal_hosts().is_empty()));
    // SAFETY: set once from the command line, before this; nothing draws yet.
    unsafe {
        if fly::SUBDIV_PX < 0.0 {
            // Automatic: only the NV1 HAL needs it (it maps textures without perspective).
            fly::SUBDIV_PX = if nv1 { 8.0 } else { 0.0 };
        }
    }
    log!("Wall subdivision: {}", match unsafe { fly::SUBDIV_PX } { px if px > 0.0 => alloc::format!("to {} px of texture drift", px), _ => "off".into() });
    let colour = |r: u8, g: u8, b: u8| {
        if be.bpp == 8 {
            // The nearest palette entry.
            let d = |i: usize| {
                let c = data.pal.rgb8(i as u8);
                (0..3).map(|k| (i32::from(c[k]) - i32::from([r, g, b][k])).pow(2)).sum::<i32>()
            };
            (0..256).min_by_key(|&i| d(i)).unwrap_or(0) as u32
        } else {
            pack(&be.screen_pf, r, g, b, 255)
        }
    };
    let (white, black, yellow) = (colour(255, 255, 255), colour(0, 0, 0), colour(255, 220, 64));
    let scale = (be.width / 320).max(1);
    // Hardware 3D: the HUD and the flash as textured quads (no back buffer lock). Not on
    // the NV1 unless asked (`/hudtiles`): its HAL draws a screen-aligned quad with the
    // texture warped (the HUD's text garbled, the flash's dither in moire rings, in the
    // emulator), and it gains nothing there: the HAL finishes drawing in DrawPrimitive,
    // so its back buffer Lock doesn't wait (30 us a frame).
    let hw3d = !be.soft && be.device.as_ref().is_some_and(|d| d.is_hardware()) && be.bpp == 16;
    let want_tiles = if nv1 { opts.hudtiles } else { !opts.hudlock };
    let mut hud_tiles = match hud_assets.as_ref().filter(|a| hw3d && want_tiles && !a.format.is_indexed()) {
        Some(a) => HudTiles::new(&be, a, use_alpha, use_key, &[white as u16, black as u16]),
        None => None,
    };
    log!("  HUD: {}", match &hud_tiles {
        Some(_) => alloc::format!("{}x{} tiles as {} textures over the 3D pass (no back buffer lock)", hudtiles::TILE, hudtiles::TILE, if use_alpha { "1-bit alpha" } else { "colour-keyed" }),
        None if hw3d && nv1 && !opts.hudtiles => String::from("drawn in the locked back buffer (NV1; /hudtiles for textures)"),
        None if opts.hudlock && hw3d => String::from("drawn in the locked back buffer (/hudlock)"),
        None => String::from("drawn in the locked back buffer"),
    });
    let (mut fps_text, mut l1, mut l2, mut l3) = (TextBuf::new(), TextBuf::new(), TextBuf::new(), TextBuf::new());
    let mut fps_only = String::new();
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let t0 = qpc();
    let tsc0 = tsc();
    let mut tick = t0;
    let mut play_t0 = t0;
    // When the first level started (`/secs` counts from here; `play_t0` restarts per level).
    let mut game_t0: Option<i64> = None;
    let mut frame: u32 = 1;
    let mut frames_total = 0u32;
    let (mut fps_frames, mut fps_t) = (0u32, t0);
    let mut mem_t = t0;
    let mut mem_first: Option<(u32, u32, u32, u32)> = None;
    let mut mem_last = (0u32, 0u32, 0u32, 0u32);
    const HIST_EDGES: [f32; 8] = [8.0, 12.0, 17.5, 25.0, 34.0, 50.0, 100.0, f32::MAX];
    let mut hist = [0u32; 8];
    let (mut sim_total_us, mut sim_max_us, mut sim_frames, mut sim_ticks0) = (0.0f32, 0.0f32, 0u32, 0u64);
    let (mut sim_awake_us, mut sim_awake_ticks) = (0.0f32, 0u64);
    let mut shots_ok = true;
    let mut shot_n = 0u32;
    let mut started = false;
    let mut ending = false;
    let mut level_end = false;
    // The level just ended: when, and the score lines shown until the next level loads.
    let mut level_end_at: Option<f32> = None;
    let mut level_end_text: [HudText; 3] = Default::default();
    let mut level_end_secret = false;
    // What this game adds up to for the high-score table.
    let mut stats = crate::scores::GameStats::default();
    let mut score_rows: Vec<String> = Vec::new();
    let mut mine_blew = false;
    let mut game_over = false;
    let mut ending_shown = false;
    let mut ev_buf: Vec<Event> = Vec::with_capacity(256);
    let mut tab_prev = fly::key(0x09);
    let mut exit_pilot: Option<Pilot> = None;
    let mut exit_asked = false;
    let mut map_shot = false;
    let mut briefed = false;
    let mut events_n = 0u32;
    let mut sounds_n = 0u32;
    // Typed cheats: this frame's key presses, and `farmerjoe` warping to the level
    // already up (it restarts).
    let mut typed: Vec<u8> = Vec::with_capacity(32);
    let mut warp_restart = false;

    loop {
        if let Some(seat) = to_lobby.take() {
            // The Games screen: a game (`Some`), or Back to the main menu.
            unsafe { fly::QUIT = false };
            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
            net = crate::lobby::run(&mut cx, &mut cfg, &net_opts, normal_levels(data), seat);
            sync_mouse(&cfg, &opts, automated, &mut mouse);
            match net.as_ref() {
                Some(n) => {
                    let lv = n.level.map_or(want_level, |l| if l > 0 { (l as usize - 1).min(normal_levels(data) - 1) } else { (normal_levels(data) + (-i32::from(l)) as usize - 1).min(nlev - 1) });
                    log!("Multiplayer: a network game on level {} as player {}", lv + 1, n.slot + 1);
                    in_menu = false;
                    lvl = None;
                    want_level = lv;
                    briefed = true;
                    game_t0 = None;
                    stats = crate::scores::GameStats::default();
                    hud.invalidate();
                    if let Some(a) = &audio {
                        a.stop_music();
                    }
                }
                None => in_menu = true,
            }
            tick = qpc();
            continue;
        }
        if net_wanted && automated && net.is_none() {
            // No network game (no proxy, refused, nobody came): nothing to play.
            break;
        }
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
        if unsafe { fly::QUIT } && net.as_mut().is_some_and(|n| n.cancel_typing()) {
            // Esc on the chat line drops the line, not the game.
            unsafe { fly::QUIT = false };
        }
        if unsafe { fly::QUIT } {
            if !screens_on || in_menu || lvl.is_none() || automated {
                break;
            }
            // Esc in the game: Descent's menu (resume, abort to the main menu, quit).
            unsafe { fly::QUIT = false };
            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
            match screens::pause_menu(&mut cx, &mut cfg) {
                screens::PauseChoice::Resume | screens::PauseChoice::Options => {}
                screens::PauseChoice::Abort => {
                    log!("  game aborted from the menu");
                    if let Some((_, g)) = lvl.as_ref() {
                        let mut st = stats.clone();
                        st.seconds += g.time;
                        screens::scores_maybe_add(&mut cx, &st, g.player.score, difficulty, true);
                    }
                    to_menu = true;
                }
                screens::PauseChoice::Quit => break,
            }
            sync_mouse(&cfg, &opts, automated, &mut mouse);
            hud.invalidate();
            tick = qpc();
        }
        if to_menu {
            to_menu = false;
            if let Some(n) = net.take() {
                // Leaving a network game: back to the Games screen, on the same socket.
                to_lobby = Some(Some(n.finish(lvl.as_ref().map(|(_, g)| g))));
                lvl = None;
                if let Some(a) = &audio {
                    a.stop_music();
                    a.loops_stop_all();
                }
                continue;
            }
            lvl = None;
            in_menu = true;
            if let Some(a) = &audio {
                a.stop_music();
                a.loops_stop_all();
            }
        }
        if in_menu {
            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
            let choice = screens::main_menu_at(&mut cx, difficulty, &mut cfg, if main_sel_mp { 1 } else { 0 });
            sync_mouse(&cfg, &opts, automated, &mut mouse);
            main_sel_mp = false;
            match choice {
                screens::MainChoice::Options | screens::MainChoice::Scores => {}
                screens::MainChoice::Multiplayer => {
                    log!("Main menu: multiplayer");
                    to_lobby = Some(None);
                    main_sel_mp = true;
                }
                screens::MainChoice::NewGame { difficulty: d } => {
                    difficulty = d;
                    log!("Main menu: new game, difficulty {} ({})", d + 1, ascent_render::screens::DIFFICULTY_NAMES[usize::from(d.min(4))]);
                    in_menu = false;
                    lvl = None;
                    want_level = if opts.level_given { (opts.level - 1).min(nlev - 1) } else { 0 };
                    briefed = false;
                    game_t0 = None;
                    stats = crate::scores::GameStats::default();
                    hud.invalidate();
                }
                screens::MainChoice::Quit => {
                    log!("Main menu: quit");
                    break;
                }
            }
            tick = qpc();
            continue;
        }
        if !unsafe { fly::ACTIVE } {
            unsafe { Sleep(50) };
            tick = qpc();
            continue;
        }
        let now = qpc();
        // This frame's share of each running total, for the slow-frame line.
        let snap = (sim_total_us, vis_us, tex_us, draw_us, hud_total_us, flip_us, cache.uploads, dstats.tris);
        let dt = ((now - tick) as f32 / freq as f32).min(0.1);
        let typed_since = tick;
        tick = now;
        if let RecStart::At(s) = opts.recstart {
            if !crate::record::armed() && crate::record::active() && (now - t0) as f32 / freq as f32 >= s {
                crate::record::arm((be.bpp == 8).then(|| be.screen_rgb()));
                log!("  [{:.1}s] recording started", (now - t0) as f32 / freq as f32);
            }
        }
        let step = unsafe {
            let s = fly::LEVEL_STEP;
            fly::LEVEL_STEP = 0;
            s
        };
        if step != 0 {
            want_level = (want_level as i32 + step).rem_euclid(nlev as i32) as usize;
        }
        if core::mem::take(&mut warp_restart) || lvl.as_ref().map_or(true, |l| l.0.index != want_level) {
            if opts.brief.unwrap_or(!automated) && net.is_none() {
                // A new game opens with the story (level 0) before level 1's own screen.
                let lv = want_level as i8 + 1;
                let levels: &[i8] = if !briefed && want_level == 0 { &[0, 1] } else { core::slice::from_ref(&lv) };
                briefing(&mut be, data, levels, hud_fmt, audio.as_ref(), automated, &dir, freq);
                briefed = true;
                if soft8 {
                    // The briefing showed its pictures' palettes: back to the game's.
                    be.set_screen_palette(&core::array::from_fn(|i| data.pal.rgb8(i as u8)));
                }
                hud.invalidate();
            }
            // What the player carries into the next level (Descent's init_player_stats_level).
            let prev = lvl.take().map(|(_, g)| g.player);
            let tl = qpc();
            let loaded = fly::load_level(data, want_level).and_then(|l| new_game(data, &tables, want_level).map(|g| (l, g)));
            match loaded {
                Ok((mut l, mut g)) => {
                    if let Some(p) = &prev {
                        g.carry_over(p);
                    }
                    g.difficulty = difficulty;
                    g.wiggle = opts.wiggle;
                    g.set_tick_hz(tick_hz);
                    // The table's levels column and ratios (Descent's `num_robots_total`).
                    let lnum = song_level(data, want_level) as i8;
                    if stats.starting_level == 0 {
                        stats.starting_level = lnum;
                    }
                    stats.ending_level = lnum;
                    stats.robots += g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).count() as u32;
                    stats.hostages += u32::from(g.hostages_level);
                    // Door frames: built now, so opening a door never builds textures mid-game.
                    let frames = g.wall_textures();
                    for &k in &frames {
                        let _ = l.resolve(data, k);
                    }
                    cache.reset();
                    for i in 0..l.keys.len() {
                        if cache.ensure(&mut be, &mut l, i, frame).is_none() && cache.full && cache.resident() >= cache.slots.len() {
                            break;
                        }
                    }
                    log!("  level {} ready in {:.0} ms: {} objects, {} walls, {} triggers, {} door frame textures; start segment {}",
                        want_level + 1, ms(tl, qpc()), g.objects.count(), g.walls.walls.len(), g.walls.triggers.len(), frames.len(), g.player_object().segment);
                    // A new level: its own door test.
                    done_tests.extend(test.take());
                    if automated && net.is_none() {
                        // (A network game has no door test: the start depends on the slot.)
                        test = door_test(&g);
                        if test.is_none() {
                            log!("  door test: no keyless door reachable from the start");
                        }
                    }
                    if let Some(a) = &audio {
                        let song = song_level(data, want_level);
                        log!("  music: level song {} {}", song, if a.music(song) { "started" } else { "not available" });
                        // The level's humming walls (`set_sound_sources`): looping at half
                        // volume from each side's centre; audible when the player is near.
                        a.loops_stop_all();
                        let mut started = 0;
                        for &(seg, side, snd) in &l.hums {
                            if snd < 0 {
                                continue;
                            }
                            let p = l.mine.side_center(usize::from(seg), usize::from(side));
                            let ev = SoundEvent { sound: snd as u16, pos: Some([p.x, p.y, p.z]), volume: 0.5, max_distance: DEFAULT_MAX_DISTANCE, looped: true };
                            started += usize::from(a.loop_start(loop_key::side(seg, side), &ev));
                        }
                        if !l.hums.is_empty() {
                            log!("  sound sources: {} of {} humming sides registered", started, l.hums.len());
                        }
                    }
                    if let Some(n) = net.as_mut() {
                        n.begin(&mut g);
                    }
                    if let Some((s, c)) = opts.cam.take() {
                        let cam = ascent_render::Camera {
                            pos: vec3(c[0], c[1], c[2]),
                            orient: ascent_render::Mat3 { r: vec3(c[3], c[4], c[5]), u: vec3(c[6], c[7], c[8]), f: vec3(c[9], c[10], c[11]) },
                        };
                        let seg = l.mine.find_segment(cam.pos, Some(s)).unwrap_or(s.min(l.mine.segs.len().saturating_sub(1)));
                        log!("  /cam: fixed view from segment {} at {:.1},{:.1},{:.1}", seg, cam.pos.x, cam.pos.y, cam.pos.z);
                        fixed_cam = Some((cam, seg));
                    } else if fixed_cam.is_some() {
                        fixed_cam = None; // a later level: the ship's view again
                    }
                    hud.invalidate();
                    lvl = Some((l, g));
                }
                Err(e) => {
                    log!("Level {} failed to load: {}", want_level + 1, e);
                    pass.push(("level", false));
                    break;
                }
            }
            crate::rt::flush_log();
            tick = qpc();
            play_t0 = tick;
            continue;
        }
        let Some((l, g)) = lvl.as_mut() else { break };
        // Typed cheats (game.c's key loop): the keys pressed since the last frame. The
        // keys still fly the ship; `farmerjoe` asks for a level and starts it.
        fly::take_typed(typed_since, &mut typed);
        if let Some(n) = net.as_mut() {
            // No cheats in a network game; the chat line takes the keys instead.
            typed.clear();
            fly::take_keys(&mut chat_keys);
            n.chat_keys(g, &chat_keys);
        }
        if typed.iter().fold(false, |w, &k| g.cheat_key(k) == Some(Cheat::Warp) || w) && screens_on {
            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
            if let Some(n) = screens::warp_prompt(&mut cx).and_then(|t| Game::warp_level(&t, normal_levels(data))) {
                log!("  farmerjoe: warp to level {}", n);
                warp_restart = n - 1 == want_level;
                want_level = n - 1;
            }
            hud.invalidate();
            tick = qpc();
        }
        let secs_in = (now - play_t0) as f32 / freq as f32;
        // The super boss's gate effect (effect clip 53) runs only while it gates.
        let b = g.boss();
        let hold = if b.id.is_some() && !b.dying && b.flag == 2 && !b.gate_effect { data.boss_gate_tex } else { None };
        fly::animate(l, (now - t0) as f64 / freq as f64, hold);
        if let Some(b) = opts.boom {
            if secs_in >= b && g.reactor.countdown.is_none() && !g.reactor.mine_blew {
                if let Some(id) = g.reactor.id {
                    g.damage_reactor(id, 1e6);
                    log!("  [{:.1}s] /boom: the reactor is destroyed ({:.0} s countdown)", secs_in, g.reactor.total);
                } else if let Some(id) = g.boss().id.filter(|_| !g.boss().dying) {
                    // A boss level: its death roll starts the countdown.
                    g.damage_robot(id, 1e6, None);
                    log!("  [{:.1}s] /boom: the boss is killed", secs_in);
                }
            }
        }
        if let Some(at) = opts.exit_at {
            // The exit door opens with the reactor's death (the reactor's trigger list),
            // so that goes first; the route is tried every frame until the door is open.
            if secs_in >= at && !level_end && exit_pilot.is_none() {
                if !exit_asked {
                    exit_asked = true;
                    g.player.keys = keys::BLUE | keys::RED | keys::GOLD;
                    if g.reactor.countdown.is_none() && !g.reactor.mine_blew {
                        if let Some(id) = g.reactor.id {
                            g.damage_reactor(id, 1e6);
                            log!("  [{:.1}s] /exit: the reactor is destroyed first ({:.0} s countdown)", secs_in, g.reactor.total);
                        } else if let Some(id) = g.boss().id.filter(|_| !g.boss().dying) {
                            g.damage_robot(id, 1e6, None);
                            log!("  [{:.1}s] /exit: the boss is killed first", secs_in);
                        }
                    }
                }
                exit_pilot = exit_route(g, data, want_level);
                if let Some(p) = &exit_pilot {
                    log!("  [{:.1}s] /exit: flying to the exit ({} points)", secs_in, p.points.len());
                }
            }
        }
        // Tab: the automap (the game pauses). Automated runs with /screens take one
        // AUTOMAP.BMP a few seconds in.
        let tab = fly::key(0x09);
        let map_now = if automated { opts.screens && !map_shot && secs_in >= 5.0 } else { tab && !tab_prev };
        tab_prev = tab;
        if map_now {
            map_shot = true;
            let title = alloc::format!("{}: {}", level_title(data, l.index), l.name);
            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
            crate::automap::show(&mut cx, g, &title, &mut || {
                if let Some(m) = mouse.as_mut() {
                    m.poll(freq);
                }
                player_input(joy.as_ref(), mouse.as_ref(), &cfg.controls, cfg.invert_pitch, dt)
            });
            hud.invalidate();
            tick = qpc();
        }
        let toggles = unsafe {
            let t = fly::HUD_TOGGLE;
            fly::HUD_TOGGLE = 0;
            t
        };
        if toggles % 2 == 1 && hud_assets.is_some() {
            hud_mode = match hud_mode {
                CockpitMode::FullScreen => CockpitMode::Cockpit,
                CockpitMode::Cockpit => CockpitMode::FullScreen,
            };
            hud.invalidate();
        }
        let cockpit_view = hud_mode == CockpitMode::Cockpit && hud_assets.is_some();
        let vp = if cockpit_view { &vp_cockpit } else { &vp_full };
        be.clear_rows = (cockpit_view && hud_keep.is_some()).then(|| vp_cockpit.height as u32);
        if let (Some(s), Some(g0)) = (opts.secs, game_t0) {
            if (now - g0) as f32 / freq as f32 >= s as f32 {
                unsafe { fly::SHOT_REQ = true };
                ending = true;
            }
        }

        // ---- simulate (timed: the P166 budget)
        if !automated || started {
            let input = if let Some(p) = exit_pilot.as_mut().filter(|_| !level_end) {
                p.input(g)
            } else { match test.as_mut() {
                Some(t) => {
                    // Through the door, then hunt: route to the nearest robot's segment,
                    // and once one is in sight within 90 units, stop and shoot it.
                    if t.passed_at.is_some() && !t.hunting && t.pilot.done() {
                        match robot_route(g) {
                            Some(p) => {
                                log!("  [{:.1}s] combat route: {} waypoints to the nearest robot", secs_in, p.points.len());
                                t.pilot = p;
                            }
                            None => log!("  [{:.1}s] combat route: no robot reachable", secs_in),
                        }
                        t.hunting = true;
                    }
                    if t.target.map_or(true, |id| g.objects.get(id).map_or(true, |o| o.flags & ascent_engine::object::object_flags::EXPLODING != 0)) {
                        t.target = None;
                        if t.hunting && g.ticks % (g.tick_hz() / 6) == 0 {
                            if let Some((id, d)) = nearest_robot(g, 90.0) {
                                t.target = Some(id);
                                if t.seen_at.is_none() {
                                    t.seen_at = Some(secs_in);
                                    log!("  [{:.1}s] robot {:?} (type {}) in sight at {:.1} units", secs_in, id, g.objects.get(id).map_or(0, |o| o.id), d);
                                }
                            }
                        }
                    }
                    if t.hunting && opts.wake > 0 && g.ticks % g.tick_hz() == 0 {
                        // AI stress: the robots nearest the player stay aware of him.
                        let p = g.player_object().pos;
                        let mut near: Vec<(f32, ObjId)> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(i, o)| ((o.pos - p).len(), i)).collect();
                        near.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(core::cmp::Ordering::Equal));
                        for &(_, id) in near.iter().take(opts.wake) {
                            g.wake_robot(id);
                        }
                    }
                    match t.target {
                        Some(id) => aim_input(g, id),
                        None => t.pilot.input(g),
                    }
                }
                None if automated => Input::default(),
                // Typing a chat line: the ship flies on as it was.
                None if net.as_ref().is_some_and(|n| n.typing.is_some()) => Input::default(),
                None => {
                    if let Some(m) = mouse.as_mut() {
                        m.poll(freq);
                    }
                    player_input(joy.as_ref(), mouse.as_ref(), &cfg.controls, cfg.invert_pitch, dt)
                }
            } };
            let ticks_before = g.ticks;
            let s0 = qpc();
            g.step(&input, dt);
            let us = (qpc() - s0) as f32 * 1_000_000.0 / freq as f32;
            if let Some(n) = net.as_mut() {
                // The other game's ship and events in, ours out (netplay.rs).
                n.pump(g);
                if n.take_beep() {
                    if let Some(a) = &audio {
                        a.play_event(&SoundEvent { sound: crate::netplay::SOUND_HUD_MESSAGE, pos: None, volume: 1.0, max_distance: DEFAULT_MAX_DISTANCE, looped: false });
                    }
                }
            }
            if g.ticks > ticks_before && g.robots.stats.awake >= 10 {
                sim_awake_us += us;
                sim_awake_ticks += g.ticks - ticks_before;
            }
            if g.ticks > ticks_before {
                sim_total_us += us;
                sim_frames += 1;
                sim_ticks0 += g.ticks - ticks_before;
                if us > sim_max_us {
                    sim_max_us = us;
                }
            }
            ev_buf.clear();
            ev_buf.extend(g.drain_events());
            for &e in &ev_buf {
                events_n += 1;
                match e {
                    Event::Sound { id, pos, volume } => {
                        if id >= 0 {
                            sounds_n += 1;
                            if let Some(a) = &audio {
                                a.play_event(&SoundEvent {
                                    sound: id as u16,
                                    pos: pos.map(|p| [p.x, p.y, p.z]),
                                    volume,
                                    max_distance: DEFAULT_MAX_DISTANCE,
                                    looped: false,
                                });
                            }
                        }
                    }
                    Event::Loop { key, id, pos, volume, max_distance } => {
                        if let (Some(a), true) = (&audio, id >= 0) {
                            a.loop_start(key, &SoundEvent { sound: id as u16, pos: Some([pos.x, pos.y, pos.z]), volume, max_distance, looped: true });
                        }
                    }
                    Event::LoopStop { key } => {
                        if let Some(a) = &audio {
                            a.loop_stop(key);
                        }
                    }
                    Event::Message(m) => log!("  [{:.1}s] HUD: {}", secs_in, m.as_str()),
                    Event::LevelEnd { secret, bonus } => {
                        // Finishing the last level: Descent's ship bonus, 10000 a life.
                        let last = next_level(data, want_level, secret).is_none();
                        let ship = if last && !g.player.dead { g.player.lives.max(0) * 10000 } else { 0 };
                        g.player.score += ship;
                        stats.seconds += g.time;
                        stats.hostages_rescued += u32::from(g.player.hostages_on_board);
                        let h = g.hud();
                        log!("  [{:.1}s] level end ({}): bonus shield {} energy {} hostage {} skill {} full rescue {} ship {}: {}; score {}",
                            secs_in, if secret { "secret exit" } else { "exit" }, bonus.shield, bonus.energy, bonus.hostage, bonus.skill, bonus.full_rescue, ship, bonus.total + ship, h.score);
                        level_end = true;
                        level_end_at = Some(secs_in);
                        level_end_secret = secret;
                        level_end_text = [
                            HudText::new(&alloc::format!("{} complete", level_title(data, want_level))),
                            HudText::new(&alloc::format!("Shield {}  Energy {}  Hostage {}  Skill {}", bonus.shield, bonus.energy, bonus.hostage + bonus.full_rescue, bonus.skill)),
                            HudText::new(&alloc::format!("Bonus {}  Score {}", bonus.total + ship, h.score)),
                        ];
                        score_rows = ascent_render::screens::ScoreLines::new(bonus.shield, bonus.energy, bonus.hostage, bonus.skill, bonus.full_rescue, ship, bonus.total + ship, h.score).rows;
                        // The exit sequence: down the tunnel and out onto the surface,
                        // unless this was the secret exit or the mine already blew.
                        if !secret && !mine_blew && !g.reactor.mine_blew && screens_on {
                            if opts.recstart == RecStart::Exit && crate::record::active() && !crate::record::armed() {
                                crate::record::arm((be.bpp == 8).then(|| be.screen_rgb()));
                                log!("  [{:.1}s] recording started (exit sequence)", (qpc() - t0) as f32 / freq as f32);
                            }
                            let mut ecx = crate::endlevel::Ctx { be: &mut be, data, audio: audio.as_ref(), cache: &mut cache, renderer: &mut renderer, list: &mut list, soft_buf: &mut soft_buf, soft_fade: &soft_fade, use_alpha, use_key, freq, automated, fps: opts.fps, dir: &dir, frame: &mut frame };
                            if crate::endlevel::run(&mut ecx, g, l, want_level) {
                                hud.invalidate();
                                tick = qpc();
                                level_end_at = Some((qpc() - play_t0) as f32 / freq as f32);
                            }
                            if opts.recstart == RecStart::Exit && crate::record::armed() {
                                crate::record::disarm();
                                log!("  [{:.1}s] recording stopped (exit sequence over)", (qpc() - t0) as f32 / freq as f32);
                            }
                        }
                    }
                    Event::MineBlewUp => {
                        log!("  [{:.1}s] the mine blew up: the player died in the blast", secs_in);
                        g.message(ascent_engine::text!("You died in the mine!"));
                        mine_blew = true;
                    }
                    Event::Death => log!("  [{:.1}s] player died", secs_in),
                    Event::DoorOpening { segment, side } => log!("  [{:.1}s] door opening at segment {} side {}", secs_in, segment, side),
                    Event::Pickup { id } => log!("  [{:.1}s] picked up powerup {}", secs_in, id),
                    Event::RobotHit { robot, damage } => log!("  [{:.1}s] hit robot type {} for {:.0}", secs_in, robot, damage),
                    Event::RobotKilled { robot, score } => {
                        log!("  [{:.1}s] killed robot type {} (+{})", secs_in, robot, score);
                        stats.kills += 1;
                        if let Some(t) = test.as_mut() {
                            t.kills += 1;
                        }
                    }
                    Event::Respawn { lives } => log!("  [{:.1}s] respawned, {} lives left", secs_in, lives),
                    Event::GameOver => {
                        log!("  [{:.1}s] game over", secs_in);
                        game_over = true;
                    }
                    Event::ReactorDestroyed => {
                        // The monitors switch to their after-the-blast clips.
                        let n = fly::switch_to_crit(l, data);
                        log!("  [{:.1}s] reactor destroyed; {} wall animations switched to their critical clips", secs_in, n);
                    }
                    _ => {}
                }
            }
            if game_over && screens_on && !ending {
                let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
                screens::game_over(&mut cx);
                let mut st = stats.clone();
                st.seconds += g.time;
                screens::scores_maybe_add(&mut cx, &st, g.player.score, difficulty, false);
                to_menu = true;
                if automated {
                    // Nothing to go back to in a test run: that is the end of it.
                    ending = true;
                }
            }
            game_over = false;
            if let Some(t0) = level_end_at {
                // The score box (or, in a quick automated run, the HUD lines for 5 s), then
                // the next level with its briefing, or the ending after the last one.
                let quick = !screens_on;
                if (!quick || secs_in > t0 + 5.0) && !ending {
                    level_end_at = None;
                    if !quick {
                        let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
                        let title = alloc::format!("{} Complete", level_title(data, want_level));
                        let sub = if mine_blew { String::from("You died in the mine") } else { alloc::format!("{} destroyed", l.name) };
                        screens::score_screen(&mut cx, &title, &sub, &score_rows);
                        hud.invalidate();
                    }
                    mine_blew = false;
                    match next_level(data, want_level, level_end_secret) {
                        Some(n) => want_level = n,
                        None if screens_on => {
                            log!("  the mission is complete: the ending");
                            ending_shown = true;
                            ending_screens(&mut be, data, game_fmt, audio.as_ref(), automated, &dir, freq);
                            if soft8 {
                                be.set_screen_palette(&game_pal);
                            }
                            let mut cx = screens::Ctx { be: &mut be, data, fmt: game_fmt, audio: audio.as_ref(), freq, automated, dir: &dir, game_pal: &game_pal };
                            screens::scores_maybe_add(&mut cx, &stats, g.player.score, difficulty, false);
                            to_menu = true;
                            if automated {
                                ending = true;
                            }
                        }
                        None => {
                            // A long automated run: round again from level 1.
                            want_level = 0;
                        }
                    }
                    tick = qpc();
                }
            }
            if let Some(t) = test.as_mut() {
                if t.opened_at.is_none() && g.walls.walls[t.wall].state != door_state::CLOSED {
                    t.opened_at = Some(secs_in);
                }
                if t.passed_at.is_none() && usize::from(g.player_object().segment) == t.beyond {
                    t.passed_at = Some(secs_in);
                    log!("  [{:.1}s] through the door (segment {})", secs_in, t.beyond);
                }
            }
        }

        // ---- screen flash (Descent's palette effects: red hits, pickup colours)
        if be.soft && g.palette_add != flash_shown {
            flash_shown = g.palette_add;
            let pal: [[u8; 3]; 256] = core::array::from_fn(|i| {
                let c = data.pal.rgb6[i];
                core::array::from_fn(|k| {
                    let v = (i32::from(c[k]) + flash_shown[k]).clamp(0, 63) as u8;
                    (v << 2) | (v >> 4)
                })
            });
            if be.bpp == 8 {
                be.set_screen_palette(&pal);
            } else {
                // 16-bit: the view's colours only (the HUD keeps its own).
                soft_lut = core::array::from_fn(|i| pack(&be.screen_pf, pal[i][0], pal[i][1], pal[i][2], 255) as u16);
            }
        }

        // ---- visibility + textures
        if be.textures_lost {
            cache.refill_all(&mut be, l);
            be.textures_lost = false;
            if let Some(t) = hud_tiles.as_mut() {
                t.invalidate();
            }
        }
        let (cam, seg) = fixed_cam.unwrap_or_else(|| g.camera());
        let ta = qpc();
        if let Some(a) = &audio {
            // The listener follows the camera; update() re-places every positional voice.
            a.set_listener(Listener { pos: [cam.pos.x, cam.pos.y, cam.pos.z], right: [cam.orient.r.x, cam.orient.r.y, cam.orient.r.z] });
            a.update();
        }
        audio_us += (qpc() - ta) as f32 * 1_000_000.0 / freq as f32;
        {
            let lr: &LevelState = l;
            let scene = Some(Scene { objects: g.objects(), models: &data.models });
            let tv = qpc();
            g.dynamic_light(renderer.visited(), &mut dyn_light);
            renderer.dynamic_light.clone_from(&dyn_light.light);
            renderer.render_dynamic(&g.mine, &cam, vp, seg, |k| see_through(lr, k), scene, Some(g.wall_view()), &mut list);
            vis_us += (qpc() - tv) as f32 * 1_000_000.0 / freq as f32;
            walk_visits += u64::from(list.stats.segment_visits);
            walk_faces += u64::from(list.stats.faces);
            walk_frames += 1;
        }
        // ---- the HUD's content (both paths); the tiled path composes and uploads it now,
        // before the level's textures take the video memory.
        if opts.debug || hud_assets.is_none() {
            hud_text(g, &mut l1, &mut l2, &mut l3);
            if let Some(n) = &net {
                let _ = write!(l2, "  {}", n.hud_line());
                if let Some(last) = n.hud_lines("").pop().filter(|l| l.as_str() != n.hud_line()) {
                    // The newest chat line (or the one being typed).
                    l3.clear();
                    let _ = write!(l3, "{}", last);
                }
            }
        }
        let hud_v = hud_assets.as_ref().map(|_| {
            let time_ms = ((now - t0) * 1000 / freq) as u32;
            let mut view = hud_view(g, hud_mode, time_ms, opts.debug.then_some((&l1, &l2)));
            if let Some(n) = &net {
                // The engine's message, the score line, the chat (netplay.rs).
                let lines = n.hud_lines(g.hud().message.as_str());
                view.messages = Default::default();
                for (m, l) in view.messages.iter_mut().zip(&lines) {
                    *m = HudText::new(l);
                }
            }
            if level_end_at.is_some() {
                view.messages = level_end_text;
            }
            view
        });
        let tiled = hud_tiles.as_ref().is_some_and(|t| !t.failed) && hud_v.is_some();
        if let (true, Some(tiles), Some(assets), Some(view)) = (tiled, hud_tiles.as_mut(), &hud_assets, &hud_v) {
            let th = qpc();
            let mut texts = [hudtiles::TextLine { x: 0, y: 0, text: &[] }, hudtiles::TextLine { x: 0, y: 0, text: &[] }];
            if opts.debug {
                // Mid-left: clear of the HUD text in both modes.
                texts[0] = hudtiles::TextLine { x: 4 * scale, y: be.height / 2 - 60 * scale, text: fps_text.bytes() };
            }
            if opts.fps && !fps_only.is_empty() {
                // Top-right corner, under the score line.
                texts[1] = hudtiles::TextLine { x: be.width.saturating_sub((fps_only.len() as u32 * 6 + 4) * scale), y: 14 * scale, text: fps_only.as_bytes() };
            }
            tiles.update(&mut be, assets, view, &texts, white, black, scale, &mut cache, l, frame);
            if tiles.failed {
                log!("  HUD tiles: out of video memory; the HUD goes back into the locked back buffer");
                hud.invalidate();
            }
            let hud_us = (qpc() - th) as f32 * 1_000_000.0 / freq as f32;
            hud_total_us += hud_us;
            hud_frames += 1;
            if hud_us > hud_max_us {
                hud_max_us = hud_us;
            }
        }
        let tiled = tiled && hud_tiles.as_ref().is_some_and(|t| !t.failed);
        let tt = qpc();
        face_tex.clear();
        soft_tex.clear();
        for face in list.faces.iter() {
            if be.soft {
                // The software renderer reads the level's 8-bit textures directly.
                soft_tex.push(l.resolve(data, face.tex).filter(|&j| l.tex8[j].is_some()));
                continue;
            }
            let (t, holes) = match l.resolve(data, face.tex) {
                Some(j) => (cache.ensure(&mut be, l, j, frame), l.tex8[j].as_ref().is_some_and(|t| t.transparent)),
                None => (None, false),
            };
            face_tex.push((t, holes && t.is_some()));
        }
        tex_us += (qpc() - tt) as f32 * 1_000_000.0 / freq as f32;

        // ---- draw
        let mut shot: Option<&str> = None;
        if automated && !started {
            shot = Some("PLAYSTART.BMP");
        } else if let Some(t) = test.as_mut() {
            if !t.shot_door && t.opened_at.is_some_and(|o| secs_in > o + 0.4) {
                t.shot_door = true;
                shot = Some("PLAYDOOR.BMP");
            } else if !t.shot_thru && t.passed_at.is_some_and(|p| secs_in > p + 0.3) {
                t.shot_thru = true;
                shot = Some("PLAYTHRU.BMP");
            } else if !t.shot_laser && t.target.is_some() && g.objects.iter().any(|(_, o)| o.kind == obj_type::WEAPON && (o.pos - g.player_object().pos).len() > 6.0) {
                // A laser bolt in flight towards the robot.
                t.shot_laser = true;
                shot = Some("LASER.BMP");
            } else if !t.shot_explode && t.kills > 0 && g.objects.iter().any(|(_, o)| o.kind == obj_type::FIREBALL && o.size > 4.0) {
                // The robot's death explosion.
                t.shot_explode = true;
                shot = Some("EXPLODE.BMP");
            } else if !t.shot_robot && t.target.is_some_and(|id| robot_posed_in_view(g, id)) {
                // The robot animating (fire / recoil / flinch pose), in front of the ship.
                t.shot_robot = true;
                if let Some((st, pose)) = t.target.and_then(|id| g.robot_ai(id).zip(g.robot_pose(id))) {
                    let moved = pose.iter().filter(|a| **a != [0; 3]).count();
                    log!("  [{:.1}s] robot pose: AI state {} (goal {}), {} joints off the model's angles", secs_in, st.current_state, st.goal_state, moved);
                }
                shot = Some("ROBOT.BMP");
            } else if !t.shot_countdown && (20..=29).contains(&g.hud().countdown) {
                t.shot_countdown = true;
                shot = Some("COUNTDOWN.BMP");
            }
        }
        if ending {
            shot = Some("PLAYEND.BMP");
        }
        let user_shot = unsafe { fly::SHOT_REQ } && !ending;
        if opts.shotflash && shot.is_some() {
            g.palette_add = [20, 0, 0];
        }
        if tiled {
            if let Some(tiles) = hud_tiles.as_mut() {
                tiles.update_flash(&mut be, g.palette_add, &mut cache, l, frame);
            }
        }
        if be.soft {
            // Software: rasterize into the 8-bit view buffer now, copy it into the back
            // buffer below (inside the HUD's lock).
            let ts = qpc();
            let (vw, vh) = (vp.width as usize, (vp.height as usize).min(be.height as usize));
            let tex8 = &l.tex8;
            // In the cockpit, only what shows through its window is drawn.
            let rows = (hud_mode == CockpitMode::Cockpit && !cockpit_runs.1.is_empty())
                .then_some(ascent_render::soft::RowRuns { start: &cockpit_runs.0, runs: &cockpit_runs.1 });
            let mut target = ascent_render::soft::Target { px: &mut soft_buf[..vw * vh], width: vw, height: vh, stride: vw, rows };
            let st = ascent_render::soft::draw_list(&list, &soft_fade, &mut target, |i| match soft_tex[i].and_then(|j| tex8[j].as_ref()) {
                Some(t) => ascent_render::soft::FaceTex { texels: Some(&t.pixels), see_through: t.transparent, flat: 0 },
                None => ascent_render::soft::FaceTex { texels: None, see_through: false, flat: soft_grey },
            });
            soft_us += (qpc() - ts) as f32 * 1_000_000.0 / freq as f32;
            soft_frames += 1;
            soft_pixels += u64::from(st.pixels);
            soft_spans += u64::from(st.spans);
            soft_affine += u64::from(st.affine_spans);
        }
        let td = qpc();
        if be.begin_frame() {
            if !be.soft {
                fly::draw_list(&mut be, &list, &face_tex, vp, use_alpha, use_key, &mut dstats);
            }
            if let Some(tiles) = hud_tiles.as_mut().filter(|_| tiled) {
                // The flash over the 3D view, then the HUD (the cockpit below the view
                // only while the flip buffers don't hold it yet).
                tiles.draw(&mut be, vp.height as u32, hud_keep.filter(|_| cockpit_view).map(|k| k as u32));
            }
            be.end_scene();
            draw_us += (qpc() - td) as f32 * 1_000_000.0 / freq as f32;
            // ---- HUD (timed: the P166 budget)
            if be.stats.surfaces_lost != hud_lost_seen {
                // Restored surfaces hold garbage: the cached cockpit must be redrawn.
                hud_lost_seen = be.stats.surfaces_lost;
                hud.invalidate();
                if let Some(t) = hud_tiles.as_mut() {
                    t.invalidate();
                }
            }
            if be.soft && opts.blit {
                // Through the 2D blitter: convert into a system-memory surface, BltFast it.
                let tb = qpc();
                if let Some((sp, spitch)) = be.soft_lock() {
                    let (vw, vh) = (vp.width as usize, (vp.height as usize).min(be.height as usize));
                    for y in 0..vh {
                        let dst = unsafe { core::slice::from_raw_parts_mut(sp.add(y * spitch) as *mut u32, vw / 2) };
                        for (o, pair) in dst.iter_mut().zip(soft_buf[y * vw..(y + 1) * vw].chunks_exact(2)) {
                            *o = u32::from(soft_lut[pair[0] as usize]) | u32::from(soft_lut[pair[1] as usize]) << 16;
                        }
                    }
                    be.soft_blit(sp, vh as u32);
                }
                blit_us += (qpc() - tb) as f32 * 1_000_000.0 / freq as f32;
            }
            if tiled && crate::record::active() {
                // Recording: the recorder takes the frame at the unlock.
                if let Some((p, _, _)) = be.lock_back() {
                    be.unlock_back(p);
                }
            }
            let t_lock = qpc();
            if let Some((p, pitch, bpp)) = if tiled { None } else { be.lock_back() } {
                let t_copy = qpc();
                lock_wait_us += (t_copy - t_lock) as f32 * 1_000_000.0 / freq as f32;
                if be.soft && !opts.blit && (bpp == 8 || bpp == 16) {
                    // The 8-bit view into the back buffer, 8 bytes per store: the P5 write
                    // buffer bursts 64-bit writes on the bus, 32-bit ones go out one
                    // transaction each. In the cockpit only the window's visible runs, so
                    // the cockpit frame stays in each buffer (`HudRenderer::view_masked`).
                    let (vw, vh) = (vp.width as usize, (vp.height as usize).min(be.height as usize));
                    let cockpit = hud_mode == CockpitMode::Cockpit && !cockpit_runs.1.is_empty();
                    let whole = [(0u16, vw as u16)];
                    for y in 0..vh {
                        let row = y * vw;
                        let runs: &[(u16, u16)] = match cockpit_runs.0.get(y..y + 2).filter(|_| cockpit) {
                            Some(r) => &cockpit_runs.1[r[0] as usize..r[1] as usize],
                            None if cockpit => &[],
                            None => &whole,
                        };
                        for &(a, b) in runs {
                            // Widened to 8-pixel boundaries for the 8-byte stores; the cockpit's
                            // own pixels in the widening go into the view first, so those stores
                            // write the frame back as it was.
                            let (a, b) = (usize::from(a), usize::from(b));
                            let (x0, x1) = (a & !7, ((b + 7) & !7).min(vw));
                            if cockpit {
                                for x in (x0..a).chain(b..x1) {
                                    let c = cockpit_layer[row + x];
                                    if c != 255 {
                                        soft_buf[row + x] = c;
                                    }
                                }
                            }
                            if bpp == 8 {
                                unsafe { fly::copy_qwords(p.add(y * pitch + x0), soft_buf.as_ptr().add(row + x0), (x1 - x0) / 8) };
                            } else {
                                for (o, pair) in soft_row.iter_mut().zip(soft_buf[row + x0..row + x1].chunks_exact(2)) {
                                    *o = u32::from(soft_lut[pair[0] as usize]) | u32::from(soft_lut[pair[1] as usize]) << 16;
                                }
                                unsafe { fly::copy_qwords(p.add(y * pitch + x0 * 2), soft_row.as_ptr() as *const u8, (x1 - x0) / 4) };
                            }
                        }
                    }
                }
                let t_hud = qpc();
                copy_us += (t_hud - t_copy) as f32 * 1_000_000.0 / freq as f32;
                if !be.soft {
                    // The screen flash (the software renderer puts it in its palette),
                    // under the HUD so the gauges stay readable.
                    let runs = (hud_mode == CockpitMode::Cockpit && !cockpit_runs.1.is_empty()).then_some((&cockpit_runs.0[..], &cockpit_runs.1[..]));
                    unsafe { fly::flash_mesh(p, pitch, bpp, be.width, vp.height as u32, &be.screen_pf, g.palette_add, runs) };
                }
                match (&hud_assets, &hud_v, bpp) {
                    (Some(assets), Some(view), 8 | 16) if (bpp == 8) == game_fmt.is_indexed() => {
                        let mut fb = unsafe { Fb16::from_raw(p, be.width as usize, be.height as usize, pitch, game_fmt) };
                        hud.draw(&mut fb, assets, view);
                    }
                    _ => unsafe {
                        let y = be.height - 30 * scale;
                        fly::draw_text(p, pitch, bpp, be.width, be.height, 4 * scale, y, scale, l1.bytes(), white, black);
                        fly::draw_text(p, pitch, bpp, be.width, be.height, 4 * scale, y + 10 * scale, scale, l2.bytes(), white, black);
                        fly::draw_text(p, pitch, bpp, be.width, be.height, 4 * scale, 14 * scale, scale, l3.bytes(), yellow, black);
                    },
                }
                let t_done = qpc();
                if opts.debug {
                    // Mid-left: clear of the HUD text in both modes.
                    unsafe { fly::draw_text(p, pitch, bpp, be.width, be.height, 4 * scale, be.height / 2 - 60 * scale, scale, fps_text.bytes(), white, black) };
                }
                if opts.fps && !fps_only.is_empty() {
                    // Top-right corner, under the score line.
                    let x = be.width.saturating_sub((fps_only.len() as u32 * 6 + 4) * scale);
                    unsafe { fly::draw_text(p, pitch, bpp, be.width, be.height, x, 14 * scale, scale, fps_only.as_bytes(), white, black) };
                }
                let t_unlock = qpc();
                be.unlock_back(p);
                unlock_us += (qpc() - t_unlock) as f32 * 1_000_000.0 / freq as f32;
                let hud_us = (t_done - t_hud) as f32 * 1_000_000.0 / freq as f32;
                hud_total_us += hud_us;
                hud_lock_us += (qpc() - t_lock) as f32 * 1_000_000.0 / freq as f32 - hud_us;
                hud_frames += 1;
                if hud_us > hud_max_us {
                    hud_max_us = hud_us;
                }
            }
            if user_shot {
                shot_n += 1;
                let name = alloc::format!("SHOT{:04}.BMP", shot_n);
                fly::save_shot(&mut be, &dir, &name);
                unsafe { fly::SHOT_REQ = false };
            }
            if let Some(name) = shot {
                shots_ok &= fly::save_shot(&mut be, &dir, name);
                let o = &cam.orient;
                log!("  CAM {} seg {} pos {:.4},{:.4},{:.4} r {:.5},{:.5},{:.5} u {:.5},{:.5},{:.5} f {:.5},{:.5},{:.5}",
                    name, seg, cam.pos.x, cam.pos.y, cam.pos.z, o.r.x, o.r.y, o.r.z, o.u.x, o.u.y, o.u.z, o.f.x, o.f.y, o.f.z);
                if !started {
                    started = true;
                    play_t0 = qpc();
                    tick = play_t0;
                    game_t0 = Some(play_t0);
                }
            }
            let tp = qpc();
            be.present();
            flip_us += (qpc() - tp) as f32 * 1_000_000.0 / freq as f32;
            prof_frames += 1;
        } else {
            unsafe { Sleep(20) };
            continue;
        }
        frame = frame.wrapping_add(1);
        frames_total += 1;
        let n2 = qpc();
        let ft = ms(now, n2);
        frame_us += ft * 1000.0;
        if frames_total > 2 {
            hist[HIST_EDGES.iter().position(|&e| ft < e).unwrap_or(7)] += 1;
            if ft >= 100.0 {
                slow_frames += 1;
                // At most one line a second: what the slow frame spent its time on.
                if n2 - slow_logged >= freq {
                    slow_logged = n2;
                    log!("  [{:.1}s] slow frame {:.0} ms: sim {:.0}, visibility {:.0}, textures {:.0} ({} uploads), draw {:.0} ({} triangles), HUD {:.0}, flip {:.0} (ms)",
                        (n2 - t0) as f32 / freq as f32, ft, (sim_total_us - snap.0) / 1000.0, (vis_us - snap.1) / 1000.0, (tex_us - snap.2) / 1000.0,
                        cache.uploads - snap.6, (draw_us - snap.3) / 1000.0, dstats.tris - snap.7, (hud_total_us - snap.4) / 1000.0, (flip_us - snap.5) / 1000.0);
                }
            }
        }
        fps_frames += 1;
        // Memory telemetry every 10 s: real NV1 drivers can leak where the emulator doesn't.
        if n2 - mem_t >= freq * 10 {
            mem_t = n2;
            let m = memory_status();
            let vid = be.texture_mem().map_or(0, |t| t.1);
            let s = ((n2 - t0) / freq) as u32;
            log!("  [{}s] mem: phys free {} KB, virtual free {} KB, page file free {} KB, texture memory free {} KB; {} uploads, {} frames",
                s, m.avail_phys / 1024, m.avail_virtual / 1024, m.avail_page_file / 1024, vid / 1024, cache.uploads, frames_total);
            if mem_first.is_none() {
                mem_first = Some((s, m.avail_phys, m.avail_virtual, vid));
            }
            mem_last = (s, m.avail_phys, m.avail_virtual, vid);
        }
        if n2 - fps_t >= freq / 2 {
            let fps = fps_frames as f32 * freq as f32 / (n2 - fps_t) as f32;
            fps_text.clear();
            let _ = write!(fps_text, "{:.1} FPS SIM {:.0} US HUD {:.0} US", fps, if sim_frames > 0 { sim_total_us / sim_frames as f32 } else { 0.0 },
                if hud_frames > 0 { hud_total_us / hud_frames as f32 } else { 0.0 });
            fps_only.clear();
            let _ = write!(fps_only, "{:.1} FPS", fps);
            fps_t = n2;
            fps_frames = 0;
        }
        if ending {
            break;
        }
    }

    if let Some(n) = net.take() {
        drop(n.finish(lvl.as_ref().map(|(_, g)| g)));
    }

    // ---- results
    if let Some((_, g)) = lvl.as_ref() {
        let mut s = String::new();
        g.describe(&mut s);
        log!("Final: {}; level time {:.1} s, {} ticks, {} events{}", s, g.time, g.ticks, events_n, if level_end { ", level ended" } else { "" });
        let h = g.hud();
        log!("HUD: shields {} energy {} score {} keys {:#x} hostages {}", h.shields, h.energy, h.score, h.keys, h.hostages_rescued);
        let w = g.weapons.stats;
        let robots = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).count();
        log!("Combat: {} shots, {} robot hits, {} wall hits, {} kills; {} robots left, {} objects", w.shots, w.robot_hits, w.wall_hits, w.kills, robots, g.objects.count());
        let r = g.robots.stats;
        log!("Robots: {} awake at most, {} at the end; {} robot shots fired, {} claw hits, {} paths; player shields at the end {:.1}{}", r.awake_max, r.awake, r.shots, r.claws, g.robots.paths.created, g.player.shields, if g.player.dead { " (dead)" } else { "" });
        // Cycles -> microseconds from the TSC against the QPC over the whole run.
        let mhz = (tsc().wrapping_sub(tsc0)) as f32 / (ms(t0, qpc()) * 1000.0).max(1.0);
        let per_tick = |k: usize| g.prof.acc[k] as f32 / mhz.max(1.0) / g.ticks.max(1) as f32;
        let mut line = String::new();
        for (k, name) in ascent_engine::game::prof::NAMES.iter().enumerate() {
            let _ = write!(line, "{}{} {:.0}", if k > 0 { ", " } else { "" }, name, per_tick(k));
        }
        log!("Tick profile (us per tick, TSC at {:.0} MHz): {}", mhz, line);
        log!("Sim with 10+ robots awake: {:.0} us per 1/{} s tick over {} ticks", if sim_awake_ticks > 0 { sim_awake_us / sim_awake_ticks as f32 } else { 0.0 }, if tick_hz <= 30 { 30 } else { 60 }, sim_awake_ticks);
    }
    let secs = ms(t0, qpc()) / 1000.0;
    log!("Played {} frames in {:.1} s{}{}", frames_total, secs, if unsafe { fly::QUIT } { " [Esc]" } else { "" }, if ending_shown { " [mission complete]" } else { "" });
    if let Some(summary) = crate::record::stop(180_000) {
        log!("Recording: {}", summary);
        pass.push(("recording", !summary.contains("TIMED OUT") && !summary.contains("no receiver")));
    }
    if let Some((s0, p0, v0, t0m)) = mem_first.filter(|f| mem_last.0 > f.0) {
        let mins = (mem_last.0 - s0) as f32 / 60.0;
        let per_min = |a: u32, b: u32| (b as f32 - a as f32) / 1024.0 / mins;
        log!("Memory drift over {:.1} min (KB per minute, negative = shrinking): phys {:+.0}, virtual {:+.0}, texture memory {:+.0}",
            mins, per_min(p0, mem_last.1), per_min(v0, mem_last.2), per_min(t0m, mem_last.3));
    }
    if walk_frames > 0 {
        log!("Portal walk ({:?}): {} segment visits/frame, {} faces/frame (over {} frames)",
            renderer.clip, walk_visits / u64::from(walk_frames), walk_faces / u64::from(walk_frames), walk_frames);
    }
    if prof_frames > 0 {
        log!("Frame profile: visibility {:.0} us/frame, draw {:.0} us/frame ({} triangles/frame), flip {:.0} us/frame, system-memory BltFast {:.0} us/frame (over {} frames; {} slow frames logged at most 1/s)",
            vis_us / prof_frames as f32, draw_us / prof_frames as f32, dstats.tris / u64::from(prof_frames), flip_us / prof_frames as f32, blit_us / prof_frames as f32, prof_frames, slow_frames);
        log!("Frame time: {:.0} us/frame average; audio update {:.0} us/frame, face textures {:.0} us/frame, back buffer Lock call {:.0} us/frame, view copy {:.0} us/frame, Unlock {:.0} us/frame",
            frame_us / frames_total.max(1) as f32, audio_us / prof_frames as f32, tex_us / prof_frames as f32, lock_wait_us / prof_frames as f32,
            copy_us / prof_frames as f32, unlock_us / prof_frames as f32);
    }
    if soft_frames > 0 {
        log!("Software renderer: {:.0} us/frame average to rasterize, {} pixels/frame, {} spans/frame ({} affine), over {} frames",
            soft_us / soft_frames as f32, soft_pixels / u64::from(soft_frames), soft_spans / u64::from(soft_frames), soft_affine / u64::from(soft_frames), soft_frames);
    }
    log!("Frame times (ms): <8:{} <12:{} <17.5:{} <25:{} <34:{} <50:{} <100:{} >=100:{}",
        hist[0], hist[1], hist[2], hist[3], hist[4], hist[5], hist[6], hist[7]);
    log!("Sim: {:.0} us/frame average ({:.0} us per 1/{} s tick), max {:.0} us, over {} frames / {} ticks",
        if sim_frames > 0 { sim_total_us / sim_frames as f32 } else { 0.0 },
        if sim_ticks0 > 0 { sim_total_us / sim_ticks0 as f32 } else { 0.0 }, if tick_hz <= 30 { 30 } else { 60 }, sim_max_us, sim_frames, sim_ticks0);
    if let Some(t) = hud_tiles.as_ref() {
        let us = |ticks: i64| ticks as f32 * 1_000_000.0 / freq as f32 / t.composes.max(1) as f32;
        log!("HUD tiles: {} composes ({:.0} us each to compose, {:.0} us to compare and upload, of which {:.0} us filling and loading textures), {} texture uploads, {} tile textures + flash ({} KB of video memory), {} tiles drawn in the last frame, {} level textures given up{}{}",
            t.composes, us(t.compose_ticks), us(t.upload_ticks), us(t.load_ticks), t.uploads, t.textures, t.vram_bytes() / 1024, t.drawn, t.released,
            if t.holes_below > 0 { alloc::format!(", {} transparent cockpit pixels below the view", t.holes_below) } else { String::new() },
            if t.failed { ", FAILED (back to the locked back buffer)" } else { "" });
    }
    log!("HUD: {:.0} us/frame average, max {:.0} us, over {} frames ({}; lock+unlock {:.0} us/frame; last frame {} pixels, {} gauges redrawn)",
        if hud_frames > 0 { hud_total_us / hud_frames as f32 } else { 0.0 }, hud_max_us, hud_frames,
        match (&hud_assets, hud_mode) {
            (None, _) => "text HUD",
            (Some(_), _) if hud_tiles.as_ref().is_some_and(|t| !t.failed) => if hud_mode == CockpitMode::FullScreen { "full-screen HUD, textured tiles" } else { "cockpit, textured tiles" },
            (Some(_), CockpitMode::FullScreen) => "full-screen HUD",
            (Some(_), CockpitMode::Cockpit) if hud_keep.is_some() => "cockpit, cached below the 3D view",
            (Some(_), CockpitMode::Cockpit) => "cockpit, full redraw",
        },
        if hud_frames > 0 { hud_lock_us / hud_frames as f32 } else { 0.0 }, hud.stats.pixels, hud.stats.items_redrawn);
    let st = be.stats;
    log!("Draw errors {}, flip errors {}, surfaces lost {}; textures: {} uploads, {} evictions", st.draw_errors, st.flip_errors, st.surfaces_lost, cache.uploads, cache.evictions);
    pass.push(("render", frames_total > 0 && st.draw_errors == 0 && st.flip_errors == 0));
    match &audio {
        Some(a) => {
            let s = a.stats();
            let (started, stolen, dropped, active) = a.mixer_counters();
            let loops = a.loops_active();
            let us = |ticks: i64| ticks as f32 * 1_000_000.0 / s.qpf.max(1) as f32;
            log!("Audio: {} at {} Hz: {} sound events, {} voices started ({} stolen, {} dropped, {} active at the end), average {}.{:02} voices; {} looping sources ({} audible) at the end, heard {} times",
                a.backend, s.rate, sounds_n, started, stolen, dropped, active, s.voices_avg_x100 / 100, s.voices_avg_x100 % 100, loops.0, loops.1, loops.2);
            log!("Audio: {} fills, {} underruns, {} lost, mix {:.0} us/fill average, {:.0} us max ({} frames); {} frames written, {} played; MIDI {} messages, {} errors, {} song loops, {} audio-thread passes",
                s.fills, s.underruns, s.lost, if s.fills > 0 { us(s.mix_ticks) / s.fills as f32 } else { 0.0 }, us(s.mix_max_ticks), s.mix_max_frames,
                s.frames_written, s.frames_played, s.midi_sent, s.midi_errors, s.music_loops, s.service_passes);
        }
        None => log!("Audio: none"),
    }
    if automated {
        pass.push(("screenshots", shots_ok && started));
        done_tests.extend(test.take());
        if !done_tests.is_empty() {
            for (i, t) in done_tests.iter().enumerate() {
                log!("Door test {}: opened at {:?} s, through at {:?} s", i + 1, t.opened_at, t.passed_at);
                log!("Combat test {}: robot seen at {:?} s, {} kills, laser shot {}, explosion shot {}, robot pose shot {}", i + 1, t.seen_at, t.kills, t.shot_laser, t.shot_explode, t.shot_robot);
            }
            // Across the levels played: a door opened and was flown through somewhere,
            // and a robot seen somewhere was shot and killed somewhere.
            pass.push(("door opens", done_tests.iter().any(|t| t.opened_at.is_some())));
            pass.push(("through the door", done_tests.iter().any(|t| t.passed_at.is_some())));
            if done_tests.iter().any(|t| t.seen_at.is_some()) {
                pass.push(("robot shot", done_tests.iter().any(|t| t.shot_laser)));
                pass.push(("robot killed", done_tests.iter().any(|t| t.kills > 0)));
            }
        }
    }
    log!("Shutdown:");
    if let Some(a) = audio {
        a.shutdown();
        log!("  audio: closed");
    }
    be.shutdown();
    unsafe {
        fly::EMERGENCY_DD = null_mut();
        crate::rt::PANIC_CLEANUP = None;
        ShowCursor(1);
        DestroyWindow(hwnd);
    }
    drop(be);
    fly::finish(&pass)
}

/// The startup hardware screen's lines (also logged).
fn hardware_lines(be: &D3dBackend, dd_driver: &str, audio: Option<&Audio>) -> Vec<String> {
    // Short lines: the box holds about 36 characters of the small font at 640 wide.
    let cut = |s: String| -> String { s.chars().take(36).collect() };
    let yn = |b: bool| if b { "yes" } else { "no" };
    let mut v = Vec::new();
    v.push(cut(alloc::format!("Display: {dd_driver}")));
    if be.soft {
        v.push(String::from("Renderer: Ascent software"));
    } else if let Some(d) = &be.device {
        v.push(cut(alloc::format!("3D: {} ({})", d.name, d.kind.name())));
        v.push(String::from(if d.is_hardware() { "3D hardware: yes" } else { "3D hardware: NO (software)" }));
        let t = &d.caps().tri_caps;
        v.push(alloc::format!("Bilinear {}  Alpha {}", yn(t.texture_filter_caps & 0x2 != 0), yn(t.src_blend_caps & D3DPBLENDCAPS_SRCALPHA != 0)));
    }
    v.push(alloc::format!("Mode: {}x{} {}-bit", be.width, be.height, be.bpp));
    match (be.video_mem(), be.texture_mem()) {
        (Some((t, f)), _) | (None, Some((t, f))) if t > 0 => v.push(alloc::format!("Video memory: {} KB ({} free)", t / 1024, f / 1024)),
        _ => v.push(String::from("Video memory: not reported")),
    }
    if let Some(f) = &be.tex_format {
        let (r, g, b, a) = (f.pf.r_mask.count_ones(), f.pf.g_mask.count_ones(), f.pf.b_mask.count_ones(), f.pf.a_mask.count_ones());
        v.push(if f.pal8() { String::from("Textures: 8-bit palette") } else { alloc::format!("Textures: {}{}{}{} ({}-bit)", r, g, b, if a > 0 { alloc::format!("{a}") } else { String::new() }, f.pf.bit_count) });
    }
    v.push(String::new());
    match audio {
        Some(a) => {
            v.push(cut(alloc::format!("Sound: {}", a.backend)));
            for l in &a.report {
                if let Some(rest) = l.strip_prefix("DirectSound device ") {
                    if l.contains("<-") {
                        let name = rest.split_once(": ").map_or(rest, |x| x.1);
                        v.push(cut(alloc::format!("  {}", name.split("  <-").next().unwrap_or(name))));
                    }
                } else if let Some(rest) = l.strip_prefix("midiOutOpen(") {
                    v.push(cut(alloc::format!("Music: {}", rest.split_once(')').map_or(rest, |x| x.0))));
                } else if let Some(rest) = l.strip_prefix("sound output: ") {
                    v.push(cut(String::from(rest.split(", ").nth(1).unwrap_or(rest))));
                }
            }
        }
        None => v.push(String::from("Sound: none")),
    }
    for l in &v {
        log!("Hardware: {}", l);
    }
    v
}
