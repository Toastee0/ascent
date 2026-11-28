//! `/NV1FLY [levelN] [/data:DIR] [/secs:N] [/kbbios]`: Descent's mine flown on the NV1 from
//! bare DOS, no driver in between. The shared renderer (`ascent-render`) decides which faces
//! are visible and in what order; every one is drawn as a quadratic texture-mapped quad (QTM,
//! class 0x0E) through channel 0 of the chip's FIFO, double-buffered at 640x480x15.
//!
//! Per face (programming-model §B.4/§B.5, "exact alternative for Ascent"):
//! - its corners are a bilinear patch in view space with Descent's (u, v) at each corner;
//! - the 9 control points are the patch at (s, t) in {0, 1/2, 1}^2, projected, sent as
//!   signed 12.4 (`ControlPointOut12d4`, 0x350+4k, k = column*3 + row, column along s);
//! - the texels come from resampling the 64x64 wall texture over the patch's (u, v) range
//!   into a W x H block (powers of two, 4..64, chosen from the patch's size on screen, so
//!   texels roughly match pixels: a manual mip), streamed as X1R5G5B5 pairs through
//!   `Color[0]`. Faces whose UVs span several tiles or sit at odd offsets need no special
//!   case: the resample wraps.
//! - a patch is split in four (SBQTM-style, at the same parameter midpoints, so the
//!   sub-patches share the parent's exact points) when a control point would leave the
//!   12.4 range (about +-2047 px: faces that run past the near plane do that), when it is
//!   longer than 96 px on screen (texel density), or when the texture swim of the
//!   quadratic map over its depth range would exceed `/swim:PX` (default 2 px). Faces
//!   the renderer clipped to the near plane arrive as polygons and are fanned into quads.
//!
//! Lighting is flat per patch through the palette's fade tables (Descent's own look at one
//! level per face); there is no beta object. See-through walls (grates) draw through a
//! second QTM object whose context carries the alpha bit, with A = 0 texels for index 255.
//!
//! Two objects per buffer (opaque / alpha) on subchannels 0..3, bound once; the context's
//! COLOR_BUFFER field (5 << 9) selects the second buffer, PFB_START 0 / 0x100000 shows it.
//! Nothing is printed to the screen while the NV mode is up: everything goes to NV1LOG.TXT.
//!
//! The ship is the engine's (`ascent-engine` `Game`: Descent's flight model, walls and
//! doors stop you, the same feel as the Win95 build), with the level's robots removed from
//! the pool so no AI runs; `/freecam` flies the Win95 `/fly` camera instead.
//!
//! Counters top left (fps with one decimal, patches, texel KB of the previous frame) as
//! 7-segment digits from the chip's solid rectangle object (class 0x0C, one per buffer),
//! drawn after the scene.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use ascent_engine::{Game, GameTables, Input, LevelData};
use ascent_formats::gamedata::{obj_type, GameData};
use ascent_formats::ham::Ham;
use ascent_formats::level::Level;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_render::math::vec3;
use ascent_render::objects::ObjectTables;
use ascent_render::{Camera, ClipMode, Mat3, MineGeom, ModelSet, RenderList, Renderer, TexKey, Vec3, Viewport};

use crate::kbd::{key, Keyboard};
use crate::nv1;
use crate::nvrender::*;
use crate::{clock, dos, dpmi};

pub struct Opts {
    pub level: u32,
    /// Directory holding DESCENT.HOG and DESCENT.PIG (with a trailing backslash, or empty).
    pub data: String,
    /// Exit after this many seconds (0 = until Esc).
    pub secs: u32,
    pub kb_bios: bool,
    /// The engine's ship physics (default); false = the free camera (`/freecam`).
    pub engine: bool,
    /// Resample cache budget in KB (`/cache:KB`; 0 = off; u32::MAX = from the free heap).
    pub cache_kb: u32,
    /// Texels in full bursts: wait for the whole 124-byte free count, write 31 dwords, one
    /// re-read per burst (`/burst`); default: write whatever is free after each re-read.
    pub burst: bool,
    /// Pixels per texel aimed at (`/density:N`, default 1.33): a block is the largest
    /// power of two at or below pixels / density.
    pub density: f32,
    /// Display lines: 480 (640x480) or 240 (`/320`: 320x240, UNVERIFIED on the chip).
    pub lines: u32,
    /// Texture swim allowed per patch in pixels (`/swim:PX`, default 2): how far a texel
    /// may land from its true perspective place because the QTM interpolates the texture
    /// quadratically along a patch; patches over it are split.
    pub swim: f32,
    /// Light difference allowed across a patch, in fade levels of 32 (`/light:N`, default
    /// 4): a patch is lit flat, so a wall whose corners differ more is split until each
    /// piece's step is under it (Descent's Gouraud look in steps; 0 = never split for light).
    pub light_step: u32,
}

// ------------------------------------------------------------------ data files

/// Reads `buf` fully from `f` (DOS reads are chunked to 64 KB - 16).
fn read_full(f: &mut dos::File, buf: &mut [u8]) -> Result<(), u16> {
    let mut done = 0;
    while done < buf.len() {
        let chunk = (buf.len() - done).min(0xFFF0);
        let n = f.read(&mut buf[done..done + chunk])?;
        if n == 0 {
            return Err(0xFFFE);
        }
        done += n;
    }
    Ok(())
}

/// One entry of a HOG file, read on its own: the directory is walked with seeks, so the
/// 6.8 MB archive never has to fit in memory next to the PIG.
fn hog_entry(path: &str, name: &str) -> Result<Vec<u8>, String> {
    let mut f = dos::File::open(path).map_err(|e| format!("{}: cannot open (DOS error {})", path, e))?;
    let size = f.size().map_err(|e| format!("{}: size (DOS error {})", path, e))? as usize;
    let mut magic = [0u8; 3];
    read_full(&mut f, &mut magic).map_err(|e| format!("{}: read (DOS error {})", path, e))?;
    if &magic != b"DHF" {
        return Err(format!("{}: not a HOG file", path));
    }
    let mut pos = 3usize;
    while pos + 17 <= size {
        let mut e = [0u8; 17];
        f.seek(0, pos as i32).map_err(|e| format!("{}: seek (DOS error {})", path, e))?;
        read_full(&mut f, &mut e).map_err(|e| format!("{}: read (DOS error {})", path, e))?;
        let n = e[..13].iter().position(|&b| b == 0).unwrap_or(13);
        let sz = i32::from_le_bytes([e[13], e[14], e[15], e[16]]).max(0) as usize;
        if e[..n].eq_ignore_ascii_case(name.as_bytes()) {
            let mut v = alloc::vec![0u8; sz];
            read_full(&mut f, &mut v).map_err(|e| format!("{}: read {} (DOS error {})", path, name, e))?;
            return Ok(v);
        }
        pos += 17 + sz;
    }
    Err(format!("{}: {} not in the HOG", path, name))
}

fn read_file(path: &str) -> Result<Vec<u8>, String> {
    let mut f = dos::File::open(path).map_err(|e| format!("{}: cannot open (DOS error {})", path, e))?;
    f.read_to_vec().map_err(|e| format!("{}: read (DOS error {})", path, e))
}

// ------------------------------------------------------------------ camera

fn x87_sincos(x: f32) -> (f32, f32) {
    let mut s = x as f64;
    let mut c = x as f64;
    unsafe {
        core::arch::asm!("fld qword ptr [{p}]", "fsin", "fstp qword ptr [{p}]", p = in(reg) &mut s as *mut f64);
        core::arch::asm!("fld qword ptr [{p}]", "fcos", "fstp qword ptr [{p}]", p = in(reg) &mut c as *mut f64);
    }
    (s as f32, c as f32)
}

/// Rotates the frame: pitch (nose down for a > 0), yaw (right), bank (right wing down).
fn rotate(m: &Mat3, pitch: f32, yaw: f32, bank: f32) -> Mat3 {
    let (mut r, mut u, mut f) = (m.r, m.u, m.f);
    if pitch != 0.0 {
        let (s, c) = x87_sincos(pitch);
        let nf = f * c - u * s;
        u = u * c + f * s;
        f = nf;
    }
    if yaw != 0.0 {
        let (s, c) = x87_sincos(yaw);
        let nf = f * c + r * s;
        r = r * c - f * s;
        f = nf;
    }
    if bank != 0.0 {
        let (s, c) = x87_sincos(bank);
        let nr = r * c - u * s;
        u = u * c + r * s;
        r = nr;
    }
    let _ = r;
    Mat3::look_along(f, u)
}

fn passable(mine: &MineGeom, seg: usize, side: usize) -> Option<usize> {
    let s = &mine.segs[seg].sides[side];
    if s.draw {
        None
    } else {
        s.child.map(usize::from)
    }
}

/// Distance of `p` inside a side's plane(s) (positive = inside the segment).
fn side_dist(mine: &MineGeom, seg: usize, side: usize, p: Vec3) -> f32 {
    let s = &mine.segs[seg].sides[side];
    let pts = mine.side_points(seg, side);
    let tris = s.split.triangles();
    let d0 = s.normals[0].dot(p - pts[tris[0][0]]);
    let d1 = s.normals[1].dot(p - pts[tris[1][0]]);
    if d0 < d1 { d0 } else { d1 }
}

fn seg_of(mine: &MineGeom, seg: usize, p: Vec3) -> Option<usize> {
    if mine.contains(seg, p, 1e-3) {
        return Some(seg);
    }
    (0..6).filter_map(|side| passable(mine, seg, side)).find(|&c| mine.contains(c, p, 1e-3))
}

const SHIP_RADIUS: f32 = 1.5;

fn clear_of_walls(mine: &MineGeom, seg: usize, p: Vec3) -> bool {
    (0..6).all(|side| passable(mine, seg, side).is_some() || side_dist(mine, seg, side, p) >= SHIP_RADIUS)
}

/// The free camera's move with collision (as the Win95 build's `/fly`): stays in the
/// mine, SHIP_RADIUS from walls, sliding along them.
fn try_move(mine: &MineGeom, seg: &mut usize, pos: &mut Vec3, delta: Vec3) {
    let len = delta.len();
    let steps = ((len / 2.0) as usize + 1).min(64);
    let d = delta.scale(1.0 / steps as f32);
    for _ in 0..steps {
        let mut moved = false;
        for cand in [d, vec3(d.x, 0.0, 0.0), vec3(0.0, d.y, 0.0), vec3(0.0, 0.0, d.z)] {
            if cand.len_sq() == 0.0 {
                continue;
            }
            let np = *pos + cand;
            if let Some(ns) = seg_of(mine, *seg, np) {
                if clear_of_walls(mine, ns, np) || !clear_of_walls(mine, *seg, *pos) {
                    *pos = np;
                    *seg = ns;
                    moved = true;
                    break;
                }
            }
        }
        if !moved {
            break;
        }
    }
}

// ------------------------------------------------------------------ run

/// Everything loaded for one level.
struct LevelState {
    /// The free camera's mine (the engine's `Game` owns its own copy otherwise).
    mine: MineGeom,
    start: Camera,
    start_seg: usize,
    tex: Textures,
    game: Option<Game>,
    /// The humming sides (`game::hums_of`), for the level's looping sounds.
    hums: Vec<(u16, u8, i16)>,
}

/// Heap used right now, in KB, for the load log.
fn heap_kb() -> (usize, usize) {
    let (u, f) = crate::heap_stats();
    (u / 1024, f / 1024)
}

fn load(opts: &Opts) -> Result<LevelState, String> {
    let hog_path = format!("{}DESCENT.HOG", opts.data);
    let pig_path = format!("{}DESCENT.PIG", opts.data);
    let heap0 = heap_kb();
    let pal_bytes = hog_entry(&hog_path, "palette.256")?;
    let pal = Palette::parse(&pal_bytes).map_err(|e| format!("palette.256: {}", e))?;
    let level_name = format!("LEVEL{:02}.RDL", opts.level);
    let level_bytes = hog_entry(&hog_path, &level_name)?;
    println!("  {}: {} bytes; palette.256 {} bytes", level_name, level_bytes.len(), pal_bytes.len());
    let pig_bytes = read_file(&pig_path)?;
    let pig = Pig::parse(&pig_bytes).map_err(|e| format!("DESCENT.PIG: {}", e))?;
    if pig.is_shareware() {
        return Err(String::from("DESCENT.PIG is the shareware one (no HAM tables); the registered files are needed"));
    }
    let heap_pig = heap_kb();
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).map_err(|e| format!("HAM: {}", e))?;
    let heap_ham = heap_kb();
    println!("  DESCENT.PIG: {} bytes, {} bitmaps, {} tmaps", pig_bytes.len(), pig.bitmaps.len(), ham.textures.len());
    let level = Level::parse(&level_bytes).map_err(|e| format!("{}: {}", level_name, e))?;
    let gd = match GameData::parse(&level_bytes, level.gamedata_range.clone()) {
        Ok(g) => Some(g),
        Err(e) => {
            println!("  {}: game data: {} (walls and player start unknown)", level_name, e);
            None
        }
    };
    let mine = MineGeom::new(&level, gd.as_ref().map(|g| &g.walls[..]));
    let mut tex = Textures::new(PigFile::open(&pig_path)?, ham.textures.clone(), &pal);
    let mut keys: Vec<TexKey> = mine.segs.iter().flat_map(|s| s.sides.iter().filter(|d| d.draw).map(|d| d.tex)).collect();
    keys.sort();
    keys.dedup();
    let (_, missing) = tex.prebuild(&keys);
    let heap_tex = heap_kb();
    let transparent = tex.list.iter().filter(|t| t.transparent).count();
    println!("  mine: {} segments, {} vertices; {} textures built from the PIG file in {} ms ({} see-through, {} missing)", mine.segs.len(), mine.verts.len(), tex.len(), tex.build_us / 1000, transparent, missing);
    let (start, start_seg) = match gd.as_ref().and_then(|g| g.player) {
        Some(p) => (Camera { pos: Vec3::from_fix(p.pos), orient: Mat3::from_fix(p.orient) }, usize::try_from(p.segment).unwrap_or(0)),
        None => (Camera { pos: mine.segs[0].center, orient: Mat3::look_along(mine.side_center(0, 4) - mine.segs[0].center, vec3(0.0, 1.0, 0.0)) }, 0),
    };
    let start_seg = mine.find_segment(start.pos, Some(start_seg)).unwrap_or(start_seg);
    let hums = crate::game::hums_of(&level, &crate::game::eclip_sounds(&ham));
    // The engine: Descent's ship from the HAM's tables, with the level's robots, their AI,
    // weapons, doors and the reactor (`/NOROBOTS` takes the robots out of the pool, as
    // native17 did; nothing draws objects yet).
    let game = match (&gd, opts.engine) {
        (Some(gd), true) => {
            let models = ModelSet::from_ham(&ham);
            let obj_tables = ObjectTables::from_ham(&ham);
            let tables = GameTables::registered(&pig_bytes[pig.ham_range.clone()], &ham, &pig, &models, &obj_tables);
            let mut g = Game::new(&tables, &LevelData { level: &level, game: gd });
            g.prof.clock = Some(crate::ticks::tsc);
            g.set_tick_hz(30);
            let robots: Vec<_> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(id, _)| id).collect();
            let n = robots.len();
            let keep = !crate::cmdline_has("/NOROBOTS");
            if !keep {
                for id in robots {
                    g.kill(id);
                }
            }
            g.step(&Input::default(), 0.0);
            let frames = g.wall_textures();
            let (fb, fm) = tex.prebuild(&frames);
            println!("  door and wall-clip frames: {} keys, {} built, {} missing", frames.len(), fb, fm);
            println!("  engine: ship mass {:.1} drag {:.3} thrust {:.1}; {} robots {}, {} objects", tables.ship.mass, tables.ship.drag, tables.ship.max_thrust, n, if keep { "alive (AI running, not drawn)" } else { "removed (/NOROBOTS)" }, g.objects.count());
            let heap_eng = heap_kb();
            println!("  heap: {} KB used before loading; PIG bytes +{} KB; HAM tables +{} KB; mine and {} textures +{} KB; engine tables, models and game +{} KB (peak {} KB used, {} KB free)",
                heap0.0, heap_pig.0 - heap0.0, heap_ham.0 - heap_pig.0, tex.len(), heap_tex.0 - heap_ham.0, heap_eng.0 - heap_tex.0, heap_eng.0, heap_eng.1);
            Some(g)
        }
        (None, true) => {
            println!("  engine: no game data in the level: free camera instead");
            None
        }
        _ => None,
    };
    // The PIG, its HAM tables and the level bytes have given what the run needs (the
    // game keeps its own copies): back to the heap, which sizes the resample cache.
    drop(ham);
    drop(pig);
    drop(pig_bytes);
    drop(level_bytes);
    let heap_end = heap_kb();
    println!("  heap after loading: {} KB used, {} KB free (PIG, HAM and level bytes dropped)", heap_end.0, heap_end.1);
    Ok(LevelState { mine, start, start_seg, tex, game, hums })
}

/// Returns true when the run went through (frames drawn, FIFO never stuck).
pub fn run(last_bus: u8, pic_master: u8, opts: &Opts) -> bool {
    println!();
    println!("=================================================================");
    println!("  ASCENT x NV1: flying level {} natively on the chip", opts.level);
    println!("=================================================================");
    let mut fails = 0;
    let Some((nv, _two_mb)) = nv1::open(last_bus, |ok, what| {
        println!("  [{}] {}", if ok { "ok" } else { "FAIL" }, what);
        if !ok {
            fails += 1;
        }
    }) else {
        return false;
    };
    if fails > 0 {
        println!("  not an NV1 with 2 MB (or PAUTH breached): not flying");
        return false;
    }
    if nv1::inside_windows() {
        println!("  inside Windows: restart in MS-DOS mode to fly");
        return false;
    }
    println!(">> loading {}DESCENT.HOG / DESCENT.PIG, level {}", opts.data, opts.level);
    let mut l = match load(opts) {
        Ok(l) => l,
        Err(e) => {
            println!("  FAIL: {}", e);
            return false;
        }
    };
    if let Ok(free) = dpmi::largest_free_block() {
        println!("  DPMI largest free block now: {} KB", free / 1024);
    }

    println!(">> chip up: PFIFO/PGRAPH as NVRM leaves them, four QTM objects (opaque/alpha x two buffers) + two RECTs");
    nv.bring_up();
    let objects = object_table();
    nv1::write_ramht(&nv, &objects);
    clock::open(&nv);
    nv.burst.set(opts.burst);
    bench(&nv, &l.tex);
    let (w, h) = (if opts.lines == 240 { 320 } else { 640 }, opts.lines);
    println!(">> {}x{}x15, two buffers at PFB_START 0 / 0x100000; log continues in NV1LOG.TXT{}", w, h, if h == 240 { " (320x240 as the Windows driver sets it, traced 2026-11-07)" } else { "" });
    nv.enter_mode(h);
    nv1::write_ramht(&nv, &objects); // RAMIN is not readable across the PFB reconfiguration
    println!("  RAMHT: {}", nv1::ramht_dump(&nv, &objects));
    // Both buffers black through PDFB (the VGA text lived there), timed: the same PCI
    // path the texels take (§H.2 #6 asks for the real PIO rate; the doc figure is ~20 MB/s).
    // Only the two buffers (0..0x196000): RAMIN (RAMHT included) lives at the top of VRAM,
    // and native16's clear of all 2 MB wiped it on Carc's NV1 (the lookup for the first
    // bind failed, RAMHT read back as zeros). The emulator keeps RAMIN apart and never saw it.
    let tz = clear_buffers(&nv);
    println!("  PCI: 1.2 MB of dword writes to VRAM in {} us = {} KB/s", tz, if tz > 0 { 1200 * 1000 * 1000 / tz } else { 0 });
    nv.wr(nv1::PFB_START, 0);
    let (free, bound) = bind_objects(&nv);
    println!("  after binding: {} context switch(es), {} trap(s) serviced; PGRAPH_INTR_0={:#x} INTR_1={:#x}", nv.ctxsw.get(), nv.traps.get(), nv.rd(nv1::PGRAPH_INTR_0), nv.rd(nv1::PGRAPH_INTR_1));
    {
        let u = nv.uclip_regs();
        println!("  clip: {}; ABS_UCLIP reads back x {:#x}..{:#x} y {:#x}..{:#x}", if chip_clip() { "the chip's user clip (/UCLIP: the QTM contexts carry bit 7)" } else { "plain QTM contexts (native17's; /UCLIP turns the chip's user clip on)" }, u[0], u[1], u[2], u[3]);
        println!("  canvas: CANVAS_MAX {:#x} ({}); patches crossing the screen edge are split and clamped in software", nv.rd(nv1::PGRAPH_CANVAS_MAX), if crate::nvrender::canvas_clip() { "/CANVAS: the screen" } else { "the whole coordinate space, as NVRM; /CANVAS makes it the screen" });
    }

    // The game's side (game.rs, sound.rs, input.rs): ASCENT.CFG, the audio before the
    // cache takes the free heap, and the player's controls (ASCENT.CFG's bindings, or
    // Descent's DOS keys without one).
    crate::ticks::calibrate();
    let (cfg, cfg_notes) = crate::cfg::load();
    for n in &cfg_notes {
        println!("  {}", n);
    }
    let controls = if crate::cfg::exists() { cfg.controls.clone() } else { crate::cfg::Controls::descent_dos() };
    let mut audio = if l.game.is_some() { crate::sound::open_logged(&opts.data, &cfg, pic_master, crate::dpmi::version().pic_slave) } else { None };
    if let (Some(a), Some(g)) = (audio.as_mut(), &l.game) {
        crate::game::start_level_audio(a, opts.level as i32, g, &l.hums);
    }
    let mut ev_buf: Vec<ascent_engine::api::Event> = Vec::with_capacity(256);
    let mut level_over = false;
    let mouse = if controls.mouse && cfg.controls.mouse { crate::mouse::Mouse::open() } else { None };
    let joy = if cfg.joystick { crate::joy::Joy::open(cfg.joy_cal) } else { None };
    let mut dev = crate::input::Devices { kb: Keyboard::open(pic_master, opts.kb_bios), mouse, joy };
    println!("  controls: {}", if crate::cfg::exists() { "ASCENT.CFG's bindings" } else { "Descent's DOS keys (no ASCENT.CFG)" });
    crate::dosfile::com1("ASCENT-INPUT-READY"); // the emulator automation times its keys from here
    let vp = {
        let mut v = Viewport::descent(w, h);
        v.near = 0.25;
        v
    };
    let mut renderer = Renderer::new();
    renderer.clip = ClipMode::NearOnly;
    let mut list = RenderList::default();
    // Cache budget: what the heap has left after loading, less a reserve for the render
    // lists and the engine's per-tick allocations, at most 6 MB; or /cache:KB.
    let cache_kb = if opts.cache_kb == u32::MAX {
        let free_kb = crate::heap_stats().1 / 1024;
        free_kb.saturating_sub(2048).min(6144) as u32
    } else {
        opts.cache_kb
    };
    let mut draw = Draw { nv: &nv, free, back: 1, vp, density: Density::new(opts.density), swim: opts.swim, light_step: opts.light_step as f32 / 32.0, buf: Vec::with_capacity(2048), st: FrameStats::default(), cache: Cache::new(cache_kb as usize * 1024) };
    println!("  density: {:.2} pixels per texel aimed at (/density:N); texture swim allowed {:.1} px per patch (/swim:PX); light step {} of 32 levels per patch (/light:N)", opts.density, opts.swim, opts.light_step);
    println!("  resample cache: {} KB budget ({}), blocks kept {} frames", cache_kb, if opts.cache_kb == u32::MAX { "from the free heap" } else { "/cache" }, CACHE_KEEP_FRAMES);
    let mut cam = l.start;
    let mut seg = l.start_seg;
    if let Some(g) = &l.game {
        (cam, seg) = g.camera();
    }
    let t_start = clock::now_us(&nv);
    let mut t_prev = t_start;
    let mut frames = 0u32;
    let (mut f12_prev, mut shots) = (false, 0u32);
    let (mut sum_render, mut sum_draw, mut sum_flip, mut sum_patches, mut sum_dwords) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut sum_stream_us = 0u64;
    let mut sum_fifo = nv1::FifoStats::default();
    let (mut max_frame, mut min_frame) = (0u64, u64::MAX);
    let mut vblank_missed = 0u32;
    let mut idle_missed = 0u32;
    let mut esc = false;
    let mut moves = 0u32;
    // The counters: fps over the last 8 frames, last frame's patches and texel KB.
    let mut recent = [0u64; 8];
    let mut shown = (0u32, 0u32, 0u32);
    println!(">> flying: frame log every 32 frames (time/render/draw/flip in ms, faces, patches, texel dwords, splits, culled)");
    println!(">>   counters top left, 7-segment: fps (one decimal), patches, texel KB of the previous frame");

    loop {
        let t0 = clock::now_us(&nv);
        let tex = &mut l.tex;
        let see = |k: TexKey| tex.see_through(k);
        match &l.game {
            Some(g) => renderer.render_dynamic(&g.mine, &cam, &vp, seg, see, None, Some(g.wall_view()), &mut list),
            None => renderer.render(&l.mine, &cam, &vp, seg, see, &mut list),
        }
        let t1 = clock::now_us(&nv);
        draw.st = FrameStats::default();
        draw.back ^= 1;
        draw.cache.frame = frames + 1;
        let cache_before = (draw.cache.hits, draw.cache.misses);
        let fifo_before = nv.fifo_stats();
        for f in &list.faces {
            draw.st.faces += 1;
            let Some(ti) = l.tex.get(f.tex) else {
                draw.st.skipped += 1;
                continue;
            };
            let alpha = l.tex.list[ti].transparent;
            draw.face(&l.tex, list.face_verts(f), ti, alpha);
        }
        // Counters on top of the scene (drawn before the frame's own timing is known: the
        // previous frames' numbers): fps x10, patches, texel KB.
        {
            let mut buf = [0u8; 8];
            let n = digits(shown.0, &mut buf, true);
            draw.counter(8, 8, &buf[..n]);
            let n = digits(shown.1, &mut buf, false);
            draw.counter(8, 8 + LINE_ADV, &buf[..n]);
            let n = digits(shown.2, &mut buf, false);
            draw.counter(8, 8 + 2 * LINE_ADV, &buf[..n]);
        }
        draw.st.settle();
        let t2 = clock::now_us(&nv);
        if !wait_idle(&nv) {
            idle_missed += 1;
        }
        if frames % 32 == 0 {
            // The frame about to be shown, as VRAM holds it.
            let (lit, n) = census(&nv, draw.back, 0, 0, w, h);
            println!("  check f{}: {} of {} sampled pixels of the frame are lit (read back from VRAM){}", frames + 1, lit, n, if lit * 8 < n { ": THE PICTURE IS NOT REACHING MEMORY" } else { "" });
        }
        if !nv.wait_vblank(2_000_000) {
            vblank_missed += 1;
        }
        nv.wr(nv1::PFB_START, if draw.back == 1 { 0x10_0000 } else { 0 });
        let t3 = clock::now_us(&nv);
        frames += 1;
        let dt_us = t3 - t_prev;
        t_prev = t3;
        sum_render += t1 - t0;
        sum_draw += t2 - t1;
        sum_flip += t3 - t2;
        sum_patches += u64::from(draw.st.patches);
        sum_dwords += u64::from(draw.st.texel_dwords);
        sum_stream_us += draw.st.us_stream;
        max_frame = max_frame.max(dt_us);
        min_frame = min_frame.min(dt_us);
        let fifo = nv.fifo_stats().minus(&fifo_before);
        sum_fifo = sum_fifo.plus(&fifo);
        recent[(frames % 8) as usize] = dt_us;
        let window: u64 = recent.iter().sum();
        let fps10 = if window > 0 { (recent.iter().filter(|&&t| t > 0).count() as u64 * 10_000_000 / window) as u32 } else { 0 };
        shown = (fps10, draw.st.patches, draw.st.texel_dwords / 256);
        if frames % 32 == 1 || nv.stuck.get() {
            println!("  f{:<5} {:5}.{:1} ms (render {:3} draw {:3} = geo {:3} setup {:3} resample {:3} stream {:3} insert {:2}; flip {:3}) faces {:3} patches {:4} dwords {:6} splits {:3} culled {:3}{}{} cache {}/{} ({} KB, {} blocks) sw {} tr {} seg {} pos {:.1},{:.1},{:.1}",
                frames, dt_us / 1000, (dt_us % 1000) / 100, (t1 - t0) / 1000, (t2 - t1) / 1000, draw.st.us_geo / 1000, draw.st.us_setup / 1000, draw.st.us_resample / 1000, draw.st.us_stream / 1000, draw.st.us_insert / 1000, (t3 - t2) / 1000,
                draw.st.faces, draw.st.patches, draw.st.texel_dwords, draw.st.splits, draw.st.culled,
                if draw.st.clamped > 0 { format!(" clamped {}", draw.st.clamped) } else { String::new() },
                if draw.st.skipped > 0 { format!(" notex {}", draw.st.skipped) } else { String::new() },
                draw.cache.hits - cache_before.0, draw.cache.misses - cache_before.1, draw.cache.bytes / 1024, draw.cache.len(),
                nv.ctxsw.get(), nv.traps.get(), seg, cam.pos.x, cam.pos.y, cam.pos.z);
            let st = &draw.st;
            println!("         splits: {} by the swim budget alone (largest swim seen {}.{:02} px), {} by the light step alone", st.swim_splits, st.swim_max / 100, st.swim_max % 100, st.light_splits);
            println!("         stream {} us for {} dwords = {} KB/s; waits {} us in {} spin waits ({} spins), {} free re-reads ({} per patch), {} traps serviced in waits",
                st.us_stream, st.texel_dwords, if st.us_stream > 0 { u64::from(st.texel_dwords) * 4 * 1000 / st.us_stream } else { 0 },
                fifo.wait_us, fifo.waits, fifo.spins, fifo.free_reads, if st.patches > 0 { fifo.free_reads / st.patches } else { 0 }, fifo.serviced);
        }
        if nv.stuck.get() {
            break;
        }
        // Input.
        let now = clock::now_us(&nv);
        dev.poll();
        // F12 screenshot / F11 dump-and-quit, as in the game (shots.rs).
        let f12 = dev.kb.hit(0x58);
        if f12 && !f12_prev {
            crate::shots::screenshot(&nv, w, h, &mut shots);
        }
        f12_prev = f12;
        if dev.kb.hit(0x57) {
            crate::shots::dump(&nv, "F11 in the flight test");
            println!("  dump: quitting as asked (F11)");
            break;
        }
        if dev.kb.down(key::ESC, now) {
            esc = true;
            break;
        }
        if opts.secs > 0 && now - t_start >= u64::from(opts.secs) * 1_000_000 {
            break;
        }
        let dt = (dt_us as f32 / 1_000_000.0).min(0.1);
        let axis = |pos: bool, neg: bool| (pos as i32 - neg as i32) as f32;
        let k = |c: u8| dev.kb.down(c, now);
        let fast = k(key::LSHIFT) || k(key::RSHIFT);
        // Descent's keyboard: up = nose down, left/right turn, Q/E bank, A/Z forward/back,
        // numpad 1/3 slide, 7/9 bank too, numpad -/+ slide down/up, Shift = faster.
        let pitch = axis(k(key::UP), k(key::DOWN));
        let yaw = axis(k(key::RIGHT), k(key::LEFT));
        let bank = axis(k(key::E) || k(key::KP9), k(key::Q) || k(key::KP7));
        let fwd = axis(k(key::A), k(key::Z));
        let side = axis(k(key::KP3), k(key::KP1));
        let up = axis(k(key::KP_PLUS), k(key::KP_MINUS));
        if l.game.is_none() && (fwd != 0.0 || side != 0.0 || up != 0.0) {
            moves += 1;
        }
        match &mut l.game {
            Some(g) => {
                // The engine's Input: axes -1..1, 2 = boost; rotate.x > 0 nose down,
                // .y > 0 turn right, .z > 0 right wing down.
                let input = crate::input::player_input(&mut dev, &controls, cfg.invert_pitch, dt);
                if input.thrust.len_sq() > 0.0 {
                    moves += 1;
                }
                g.step(&input, dt);
                // Every event onto the sound as the Win95 build does (game.rs).
                let o = crate::game::handle_events(g, audio.as_ref(), (now - t_start) as f32 / 1e6, &mut ev_buf);
                if let Some((secret, _)) = o.level_end {
                    println!("  level end ({}): the flight is over", if secret { "secret exit" } else { "exit" });
                    level_over = true;
                }
                if o.game_over {
                    level_over = true;
                }
                if let Some(a) = audio.as_ref() {
                    crate::game::listener(a, g);
                }
                (cam, seg) = g.camera();
            }
            None => {
                let _ = &level_over;
                let speed = 30.0 * if fast { 3.0 } else { 1.0 } * dt;
                let turn = 1.4 * dt;
                cam.orient = rotate(&cam.orient, pitch * turn, yaw * turn, bank * 2.0 * dt);
                let delta = cam.orient.f.scale(fwd * speed) + cam.orient.r.scale(side * speed) + cam.orient.u.scale(up * speed);
                if delta.len_sq() > 0.0 {
                    try_move(&l.mine, &mut seg, &mut cam.pos, delta);
                }
            }
        }
        if level_over {
            break;
        }
    }
    let t_end = clock::now_us(&nv);
    let (switches, traps, stuck) = (nv.ctxsw.get(), nv.traps.get(), nv.stuck.get());
    let intr = (nv.rd(nv1::PFIFO_INTR_0), nv.rd(nv1::PGRAPH_INTR_0), nv.rd(nv1::PGRAPH_INTR_1));
    let kb_irqs = dev.kb.irqs();
    dev.kb.close();
    if let Some(a) = audio.take() {
        println!("  audio: {}", a.stats_line());
        a.shutdown();
    }
    nv.leave_mode();
    let total_ms = (t_end - t_start) / 1000;
    println!(">> back in text mode. {} frames in {} ms{}{}", frames, total_ms,
        if esc { " (Esc)" } else if opts.secs > 0 { " (/secs)" } else { "" },
        if stuck { " - the FIFO got STUCK, see the log" } else { "" });
    if frames > 0 {
        println!("  per frame: {} ms average ({}..{} ms), render {} draw {} flip {} ms; {} patches, {} texel dwords ({} KB)",
            total_ms / u64::from(frames), min_frame / 1000, max_frame / 1000,
            sum_render / u64::from(frames) / 1000, sum_draw / u64::from(frames) / 1000, sum_flip / u64::from(frames) / 1000,
            sum_patches / u64::from(frames), sum_dwords / u64::from(frames), sum_dwords / u64::from(frames) * 4 / 1024);
    }
    println!("  chip: {} context switch(es), {} trap(s) serviced; {} idle timeouts, {} vblank timeouts; PFIFO_INTR_0={:#x} PGRAPH_INTR_0={:#x} INTR_1={:#x}; bind drained {}",
        switches, traps, idle_missed, vblank_missed, intr.0, intr.1, intr.2, bound);
    if frames > 0 {
        let f = u64::from(frames);
        let st_us = sum_stream_us / f;
        println!("  stream: {} us per frame for {} dwords = {} KB/s effective ({}); of it {} us waiting on the free count in {} spin waits, {} free re-reads per frame. {}",
            st_us, sum_dwords / f, if st_us > 0 { sum_dwords / f * 4 * 1000 / st_us } else { 0 }, if opts.burst { "full 31-dword bursts" } else { "whatever is free per re-read" },
            sum_fifo.wait_us / f, sum_fifo.waits / frames, sum_fifo.free_reads / frames,
            if sum_fifo.wait_us * 2 > sum_stream_us { "Waiting on the chip dominates: the chip is the limit, the texel budget is the lever." } else { "The writes themselves dominate: PCI write cost, not the chip." });
    }
    println!("  resample cache: {} hits, {} misses, {} evicted, {} refused; {} blocks ({} KB) of {} KB at the end",
        draw.cache.hits, draw.cache.misses, draw.cache.evicted, draw.cache.refused, draw.cache.len(), draw.cache.bytes / 1024, draw.cache.budget / 1024);
    println!("  input: {} keyboard IRQs, {} frames with thrust keys; {}; final seg {} pos {:.1},{:.1},{:.1}", kb_irqs, moves,
        if l.game.is_some() { "engine ship" } else { "free camera" }, seg, cam.pos.x, cam.pos.y, cam.pos.z);
    if let Some(g) = &l.game {
        crate::game::log_profile(g, &[0; ascent_engine::game::prof::N], 0);
    }
    frames > 0 && !stuck
}
