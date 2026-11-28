//! The exit sequence on screen (Descent's `endlevel.c` + `terrain.c`): `run` plays it
//! from the moment the player flies through the exit trigger until the ship has left
//! the planet's surface behind, then returns to the game loop (which shows the score
//! box and loads the next level).
//!
//! The simulation is `ascent_engine::endlevel`; the outside view is
//! `ascent_render::terrain` (terrain, satellite, stars, exit model, ship), drawn with
//! the same face drawing as the game (software rasteriser or Direct3D). Inside the
//! tunnel it is the game's own portal renderer. Letterboxed from the look-back on, as
//! Descent's `CM_LETTERBOX` (140 of 200 lines).
//!
//! Its own frame loop, like `screens::modal`: pump messages, step, draw, present.
//! Esc skips the rest. Automated runs (`/secs`) play it in real time and save one
//! screenshot per stage (`EXIT1.BMP`.., a quarter second into each).

// `run` is called from `play::run` once the integration lands (see the module docs).

use crate::audio::Audio;
use crate::fly::{self, Data, DrawStats, LevelState, TexCache};
use crate::gfx_d3d::*;
use crate::win32::*;
use alloc::string::String;
use alloc::vec::Vec;
use ascent_audio::{Listener, SongId, SoundEvent, DEFAULT_MAX_DISTANCE};
use ascent_engine::api::Event;
use ascent_engine::endlevel::{EndStage, OutsideAssets};
use ascent_engine::game::Game;
use ascent_engine::lighting::DynamicLight;
use ascent_formats::level::Level;
use ascent_formats::{bbm, endlevel};
use ascent_render::model::Interpreter;
use ascent_render::terrain::{self, Terrain};
use ascent_render::{RenderList, Renderer, Scene, TexKey, Viewport};
use core::fmt::Write;
use core::ptr::null_mut;

/// `TexKey::external` numbers of the level's terrain and satellite bitmaps.
const TERRAIN_TEX: u16 = 0;
const SATELLITE_TEX: u16 = 1;
/// Descent's letterbox: 140 of 200 lines.
const LETTERBOX: (u32, u32) = (140, 200);

/// What the sequence needs from the game loop (`play::run`'s state).
pub(crate) struct Ctx<'a> {
    pub be: &'a mut D3dBackend,
    pub data: &'a Data,
    pub audio: Option<&'a Audio>,
    pub cache: &'a mut TexCache,
    pub renderer: &'a mut Renderer,
    pub list: &'a mut RenderList,
    /// Software renderer: the 8-bit frame (at least width x height) and Descent's fade
    /// table flattened (`play::run`'s `soft_buf`, `soft_fade`).
    pub soft_buf: &'a mut Vec<u8>,
    pub soft_fade: &'a [u8],
    /// Direct3D transparency mode (as `play::run`).
    pub use_alpha: bool,
    pub use_key: bool,
    pub freq: i64,
    pub automated: bool,
    /// `/fps`: the frame counter in the corner (software frames).
    pub fps: bool,
    /// Where screenshots go.
    pub dir: &'a [u8],
    /// The texture cache's frame counter (`play::run`'s `frame`).
    pub frame: &'a mut u32,
}

/// Puts a texture of our own into the level's texture table under `key`, so
/// `LevelState::resolve` and the texture cache find it like any other.
fn register(l: &mut LevelState, key: TexKey, t: ascent_render::texture::Texture8) {
    match l.obj_tex.get(&key) {
        Some(&j) => {
            l.tex8[j] = Some(t);
            l.slot_of[j] = fly::NONE;
        }
        None => {
            let j = l.tex8.len();
            l.tex8.push(Some(t));
            l.slot_of.push(fly::NONE);
            l.obj_tex.insert(key, j);
        }
    }
}

fn see_through(l: &LevelState, k: TexKey) -> bool {
    l.see_through(k) || l.obj_tex.get(&k).and_then(|&j| l.tex8[j].as_ref()).is_some_and(|t| t.transparent)
}

/// Plays the exit sequence of level `level_index` (`data.levels`) for the game `g`
/// whose player has just flown through the exit trigger. Returns `false` (nothing
/// shown) when Descent would skip it: no end-level data or exit side, or the way on is
/// not a tunnel to the exit. The caller then shows the score box as before.
pub(crate) fn run(cx: &mut Ctx, g: &mut Game, l: &mut LevelState, level_index: usize) -> bool {
    let data = cx.data;
    let Some(name) = data.levels.get(level_index) else { return false };
    let first = data.levels.iter().find(|n| n.to_ascii_lowercase().starts_with("level01.")).map_or("", |s| s.as_str());
    let Some(end) = endlevel::load(&data.hog, name, first) else {
        log!("  exit sequence: no end-level data for {}", name);
        return false;
    };
    let Some(exit) = data.hog.get(name).and_then(|b| Level::parse(b).ok()).and_then(|lv| endlevel::find_exit(&lv)) else {
        log!("  exit sequence: {} has no exit side", name);
        return false;
    };
    let Some(hm) = data.hog.get(&end.height_map).and_then(|d| bbm::parse(d).ok()) else {
        log!("  exit sequence: height map {} missing", end.height_map);
        return false;
    };
    let Some(ter) = Terrain::new(&hm.pixels, usize::from(hm.width), usize::from(hm.height)) else { return false };
    let Some(mut el) = g.start_endlevel(&end, exit) else {
        log!("  exit sequence: not from here (the way on is not the exit tunnel)");
        return false;
    };
    let t0 = fly::qpc();
    log!("  exit sequence: tunnel of {} segments to segment {} side {}; terrain {} {}x{}, satellite {} size {}",
        el.tunnel_length, el.exit_seg, el.exit_side, end.terrain_bitmap, ter.w, ter.h, end.satellite_bitmap, end.satellite_size);

    // Textures: the IFF bitmaps as external keys, then everything the sequence will draw
    // built now (models, explosion frames), so no texture is built mid-sequence.
    let iff = |n: &str| data.hog.get(n).and_then(|d| bbm::parse(d).ok().and_then(|img| terrain::iff_texture(&img, bbm::transparent_color(d), &data.pal)));
    let terrain_key = TexKey::external(TERRAIN_TEX);
    let sat_key = TexKey::external(SATELLITE_TEX);
    let has_sat = match iff(&end.satellite_bitmap) {
        Some(t) => {
            register(l, sat_key, t);
            true
        }
        None => false,
    };
    if let Some(t) = iff(&end.terrain_bitmap) {
        register(l, terrain_key, t);
    }
    let white = data.pal.closest_15bpp(0x7fff);
    let star_key = TexKey::flat(white);
    let _ = l.resolve(data, star_key);
    let objs = &g.tables.objects;
    for m in [objs.exit_model, objs.exit_destroyed_model, objs.player_model].into_iter().flatten() {
        if let Some(md) = data.models.models.get(usize::from(m)) {
            for &t in &md.textures {
                let _ = l.resolve(data, TexKey::bitmap(t));
            }
        }
    }
    for v in [ascent_engine::endlevel::VCLIP_BIG_PLAYER_EXPLOSION, ascent_engine::endlevel::VCLIP_SMALL_EXPLOSION] {
        if let Some(vc) = g.tables.vclips.get(v as usize) {
            for &f in &vc.frames {
                let _ = l.resolve(data, TexKey::bitmap(f));
            }
        }
    }
    log!("  exit sequence: textures ready in {:.0} ms", (fly::qpc() - t0) as f32 * 1000.0 / cx.freq as f32);
    if let Some(a) = cx.audio {
        // digi_play_midi_song stops the current song before it loads the next: the
        // shareware HOG has no endlevel.hmp, so its exit is silent, not the level song.
        let ok = a.music_song(SongId::EndLevel);
        if !ok {
            a.stop_music();
        }
        log!("  exit sequence: end-of-level song {}", if ok { "started" } else { "not in this data (music stopped, as Descent)" });
    }

    let (w, h) = (cx.be.width, cx.be.height);
    let full = Viewport::descent(w, h);
    let lb_h = h * LETTERBOX.0 / LETTERBOX.1;
    let stars = terrain::starfield(1);
    let assets = OutsideAssets { terrain: &ter, terrain_tex: terrain_key, satellite_tex: has_sat.then_some(sat_key), stars: &stars, star_tex: star_key, star_size: (w / 320).max(1) as f32 };
    let mut interp = Interpreter::new();
    let mut mine_list = RenderList::default();
    let mut dyn_light = DynamicLight::new();
    let mut face_tex: Vec<(Option<TexId>, bool)> = Vec::with_capacity(1024);
    let mut soft_tex: Vec<Option<usize>> = Vec::with_capacity(1024);
    let mut dstats = DrawStats { perface: false, dump: false, faces: 0, tris: 0 };
    // The game palette (no damage flash) and its 16-bit pixels.
    let game_pal: [[u8; 3]; 256] = core::array::from_fn(|i| data.pal.rgb8(i as u8));
    if cx.be.soft && cx.be.bpp == 8 {
        cx.be.set_screen_palette(&game_pal);
    }
    let lut: [u16; 256] = core::array::from_fn(|i| pack(&cx.be.screen_pf, game_pal[i][0], game_pal[i][1], game_pal[i][2], 255) as u16);
    let saved_rows = cx.be.clear_rows.take();
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let mut shot_done = [false; 7];
    // Letterboxed frames copy only the view rows into the back buffer once the black
    // bands are in both flip buffers (the first frames copy everything).
    let mut band_frames = 0u8;
    let mut shots = 0u32;
    let mut frames = 0u32;
    // Where the time goes (microseconds): sim + audio, scene build, textures, draw +
    // present; and frames / time per stage.
    let freq = cx.freq.max(1);
    let us = |a: i64, b: i64| (b - a) as f32 * 1_000_000.0 / freq as f32;
    let (mut us_sim, mut us_scene, mut us_tex, mut us_draw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut us_raster, mut us_copy, mut us_present, mut us_shot) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut px_total, mut spans_total, mut affine_total) = (0u64, 0u64, 0u64);
    let mut stage_frames = [0u32; 7];
    let mut stage_us = [0.0f32; 7];
    let mut tick = fly::qpc();
    let mut last = el.stage();
    // `/fps`: the counter, refreshed every half second.
    let (mut fps_t, mut fps_n, mut fps_text) = (tick, 0u32, String::new());
    let fps_white = if cx.be.bpp == 8 { cx.data.pal.closest_15bpp(0x7fff) as u32 } else { u32::from(lut[cx.data.pal.closest_15bpp(0x7fff) as usize]) };
    log!("  [0.00] exit sequence: {}", last.name());
    loop {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            if fly::QUIT {
                fly::QUIT = false;
                log!("  [{:.2}] exit sequence skipped (Esc)", el.time);
                break;
            }
            if !fly::ACTIVE {
                Sleep(50);
                tick = fly::qpc();
                continue;
            }
        }
        let now = fly::qpc();
        let dt = ((now - tick) as f32 / cx.freq as f32).min(0.1);
        tick = now;
        let stage = g.endlevel_tick(&mut el, dt);
        for e in g.drain_events() {
            if let (Event::Sound { id, pos, volume }, Some(a)) = (e, cx.audio) {
                if id >= 0 {
                    a.play_event(&SoundEvent { sound: id as u16, pos: pos.map(|p| [p.x, p.y, p.z]), volume, max_distance: DEFAULT_MAX_DISTANCE, looped: false });
                }
            }
        }
        if stage != last {
            log!("  [{:.2}] exit sequence: {}", el.time, stage.name());
            let po = g.player_object();
            log!("    player object: render {:?}, flags {:#x}, cloak {:.1}, ship model {:?}; music {:?}", po.render, po.flags, g.player.cloak, el.ship_model(),
                cx.audio.map(|a| a.music_state()));
            last = stage;
        }
        if stage == EndStage::Done {
            break;
        }
        let (cam, seg) = el.camera(&g.mine);
        if let Some(a) = cx.audio {
            a.set_listener(Listener { pos: [cam.pos.x, cam.pos.y, cam.pos.z], right: [cam.orient.r.x, cam.orient.r.y, cam.orient.r.z] });
            a.update();
        }

        // ---- the view
        let t_view = fly::qpc();
        us_sim += us(now, t_view);
        let letterbox = stage >= EndStage::Lookback;
        let vh = if letterbox { lb_h } else { h };
        let vp = Viewport { height: vh as f32, cy: vh as f32 * 0.5, ..full };
        let y0 = ((h - vh) / 2) as usize;
        if el.inside() {
            let scene = Some(Scene { objects: g.objects(), models: &data.models });
            let lr: &LevelState = l;
            g.dynamic_light(cx.renderer.visited(), &mut dyn_light);
            cx.renderer.dynamic_light.clone_from(&dyn_light.light);
            cx.renderer.render_dynamic(&g.mine, &cam, &vp, seg, |k| see_through(lr, k), scene, Some(g.wall_view()), cx.list);
        } else {
            let sc = el.outside_scene(g, &assets);
            let lights = if el.lights_out() { 0.0 } else { 1.0 };
            let lr: &LevelState = l;
            let renderer = &mut *cx.renderer;
            let exit_seg = el.exit_seg;
            let gr: &Game = g;
            renderer.dynamic_light.clear();
            terrain::render_outside(&sc, &data.models, &mut interp, &cam, &vp, cx.list, &mut |out: &mut RenderList| {
                let scene = Some(Scene { objects: gr.objects(), models: &data.models });
                renderer.render_dynamic(&gr.mine, &cam, &vp, exit_seg, |k| see_through(lr, k), scene, Some(gr.wall_view()), &mut mine_list);
                terrain::append_list(out, &mine_list, lights);
            });
        }

        // ---- textures
        let t_tex = fly::qpc();
        us_scene += us(t_view, t_tex);
        if cx.be.textures_lost {
            cx.cache.refill_all(cx.be, l);
            cx.be.textures_lost = false;
        }
        face_tex.clear();
        soft_tex.clear();
        for face in cx.list.faces.iter() {
            if cx.be.soft {
                soft_tex.push(l.resolve(data, face.tex).filter(|&j| l.tex8[j].is_some()));
                continue;
            }
            let (t, holes) = match l.resolve(data, face.tex) {
                Some(j) => (cx.cache.ensure(cx.be, l, j, *cx.frame), l.tex8[j].as_ref().is_some_and(|t| t.transparent)),
                None => (None, false),
            };
            face_tex.push((t, holes && t.is_some()));
        }

        // ---- draw
        let t_draw = fly::qpc();
        us_tex += us(t_tex, t_draw);
        if cx.be.soft {
            let wz = w as usize;
            let buf = &mut cx.soft_buf[..wz * h as usize];
            buf.fill(0);
            let tex8 = &l.tex8;
            let mut target = ascent_render::soft::Target { px: &mut buf[y0 * wz..(y0 + vh as usize) * wz], width: wz, height: vh as usize, stride: wz, rows: None };
            let st = ascent_render::soft::draw_list(cx.list, cx.soft_fade, &mut target, |i| match soft_tex[i].and_then(|j| tex8[j].as_ref()) {
                Some(t) => ascent_render::soft::FaceTex { texels: Some(&t.pixels), see_through: t.transparent, flat: 0 },
                None => ascent_render::soft::FaceTex { texels: None, see_through: false, flat: 0 },
            });
            px_total += u64::from(st.pixels);
            spans_total += u64::from(st.spans);
            affine_total += u64::from(st.affine_spans);
        } else {
            // Into the letterbox window; outside it the frame stays black.
            for v in cx.list.verts.iter_mut() {
                v.y += y0 as f32;
            }
            if !cx.be.clear_target {
                // Nothing clears the target for us: black it out by hand.
                if let Some((p, pitch, _)) = cx.be.lock_back() {
                    unsafe { core::ptr::write_bytes(p, 0, pitch * h as usize) };
                    cx.be.unlock_back(p);
                }
            }
        }
        let t_raster = fly::qpc();
        us_raster += us(t_draw, t_raster);
        if cx.be.begin_frame() {
            if !cx.be.soft {
                fly::draw_list(cx.be, cx.list, &face_tex, &full, cx.use_alpha, cx.use_key, &mut dstats);
            }
            cx.be.end_scene();
            if cx.be.soft {
                if let Some((p, pitch, bpp)) = cx.be.lock_back() {
                    let wz = w as usize;
                    let mut row = [0u32; 1024];
                    let (ya, yb) = if letterbox && band_frames >= 2 { (y0, y0 + vh as usize) } else { (0, h as usize) };
                    band_frames = if letterbox { band_frames.saturating_add(1) } else { 0 };
                    for y in ya..yb {
                        let src = &cx.soft_buf[y * wz..(y + 1) * wz];
                        unsafe {
                            if bpp == 8 {
                                fly::copy_qwords(p.add(y * pitch), src.as_ptr(), wz / 8);
                            } else if bpp == 16 && wz <= 2048 {
                                for (o, pair) in row.iter_mut().zip(src.chunks_exact(2)) {
                                    *o = u32::from(lut[pair[0] as usize]) | u32::from(lut[pair[1] as usize]) << 16;
                                }
                                fly::copy_qwords(p.add(y * pitch), row.as_ptr() as *const u8, wz / 4);
                            }
                        }
                    }
                    if cx.fps && !fps_text.is_empty() {
                        let scale = (w / 320).max(1);
                        let x = w.saturating_sub((fps_text.len() as u32 * 6 + 4) * scale);
                        unsafe { fly::draw_text(p, pitch, bpp, w, h, x, 4 * scale, scale, fps_text.as_bytes(), fps_white, 0) };
                    }
                    cx.be.unlock_back(p);
                }
            }
            let t_shot = fly::qpc();
            us_copy += us(t_raster, t_shot);
            if cx.automated && !shot_done[stage as usize] && el.stage_time >= 0.25 {
                shot_done[stage as usize] = true;
                shots += 1;
                let name = alloc::format!("EXIT{}.BMP", shots);
                fly::save_shot(cx.be, cx.dir, &name);
                log!("  [{:.2}] {} ({}): camera {:.1},{:.1},{:.1} segment {}, {} faces", el.time, name, stage.name(), cam.pos.x, cam.pos.y, cam.pos.z, seg, cx.list.faces.len());
            }
            let t_present = fly::qpc();
            let shot_us = us(t_shot, t_present);
            us_shot += shot_us;
            cx.be.present();
            frames += 1;
            let t_end = fly::qpc();
            fps_n += 1;
            if t_end - fps_t >= freq / 2 {
                fps_text.clear();
                let _ = write!(fps_text, "{:.1} FPS", fps_n as f32 * freq as f32 / (t_end - fps_t) as f32);
                fps_t = t_end;
                fps_n = 0;
            }
            us_present += us(t_present, t_end);
            us_draw += us(t_draw, t_end) - shot_us;
            stage_frames[stage as usize] += 1;
            stage_us[stage as usize] += us(now, t_end) - shot_us;
        } else {
            unsafe { Sleep(20) };
        }
        *cx.frame = cx.frame.wrapping_add(1);
        // A fast machine need not spin: about 60 frames a second is plenty.
        let spent_ms = ((fly::qpc() - now) * 1000 / cx.freq) as u32;
        if spent_ms < 15 {
            unsafe { Sleep(15 - spent_ms) };
        }
    }
    cx.be.clear_rows = saved_rows;
    let secs = (fly::qpc() - t0) as f32 / cx.freq as f32;
    log!("  exit sequence: {} frames in {:.1} s ({:.1} fps), {} screenshots", frames, secs, frames as f32 / secs.max(0.001), shots);
    if frames > 0 {
        let f = frames as f32;
        log!("  exit sequence: per frame sim {:.0} us, scene {:.0} us, textures {:.0} us, draw+present {:.0} us (rasterize {:.0}, lock+copy {:.0}, present {:.0}); {} pixels, {} spans ({} affine); screenshots {:.0} ms in all",
            us_sim / f, us_scene / f, us_tex / f, us_draw / f, us_raster / f, us_copy / f, us_present / f, px_total / u64::from(frames), spans_total / u64::from(frames), affine_total / u64::from(frames), us_shot / 1000.0);
        let mut line = String::from("  exit sequence: per stage");
        for (i, (&n, &t)) in stage_frames.iter().zip(stage_us.iter()).enumerate() {
            if n > 0 {
                let _ = write!(line, " {} {} frames {:.0} ms each;", EndStage::from_index(i).map_or("?", |s| s.name()), n, t / n as f32 / 1000.0);
            }
        }
        log!("{}", line);
    }
    true
}
