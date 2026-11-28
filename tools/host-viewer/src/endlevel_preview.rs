//! `--endlevel`: the exit sequence of each `--level` (default level 1) played headless
//! from the exit trigger, rendered with the Win95 software rasteriser
//! (`ascent_render::soft`) every half second and early in every stage:
//! `<level>-exit-NN-<stage>.png`. Letterboxed (Descent's 140 of 200 lines) from the
//! look-back on, as the game switches to `CM_LETTERBOX` there.

use std::time::Instant;

use ascent_engine::endlevel::{EndLevel, EndStage, OutsideAssets};
use ascent_engine::tables::GameTables;
use ascent_engine::Game;
use ascent_formats::gamedata::{trigger_flags, GameData};
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::palette::Palette;
use ascent_formats::{bbm, endlevel};
use ascent_render::math::Mat3;
use ascent_render::model::Interpreter;
use ascent_render::objects::ObjectTables;
use ascent_render::terrain::{self, Terrain};
use ascent_render::texture::{Texture8, TextureBuilder};
use ascent_render::{ModelSet, RenderList, Renderer, Scene, TexKey, Viewport};

use crate::png;

/// External texture numbers (`TexKey::external`).
const TERRAIN_TEX: u16 = 0;
const SATELLITE_TEX: u16 = 1;

fn iff(hog: &Hog, pal: &Palette, name: &str) -> Option<Texture8> {
    let d = hog.get(name)?;
    terrain::iff_texture(&bbm::parse(d).ok()?, bbm::transparent_color(d), pal)
}

/// The game with the player just through the level's exit trigger, flying on.
fn at_exit_trigger(t: &GameTables, hog: &Hog, name: &str) -> Option<(Game, (u16, u8))> {
    let bytes = hog.get(name)?;
    let level = Level::parse(bytes).ok()?;
    let gd = GameData::parse(bytes, level.gamedata_range.clone()).ok()?;
    let exit = endlevel::find_exit(&level)?;
    let w = gd.walls.iter().find(|w| w.trigger >= 0 && gd.triggers.get(w.trigger as usize).is_some_and(|tr| tr.flags & trigger_flags::EXIT != 0))?;
    let (seg, side) = (w.segment as usize, w.side as usize);
    let mut g = Game::new(t, &ascent_engine::LevelData { level: &level, game: &gd });
    g.wiggle = false;
    g.set_tick_hz(30);
    let into = usize::from(g.mine.segs[seg].sides[side].child?);
    let c = g.mine.side_center(seg, side);
    let dir = (g.mine.segs[into].center - c).normalized();
    let up = g.mine.side_center(into, 1) - g.mine.side_center(into, 3);
    let pid = g.player_id;
    let p = g.objects.get_mut(pid)?;
    p.pos = c + dir * 1.0;
    p.segment = into as u16;
    p.orient = Mat3::look_along(dir, up);
    p.phys.velocity = dir * 30.0;
    Some((g, exit))
}

#[allow(clippy::too_many_arguments)]
pub fn run(hog: &Hog, pig: &ascent_formats::pig::Pig, pig_bytes: &[u8], pal: &Palette, rgb: &[[u8; 3]; 256], tex: &mut TextureBuilder, models: &ModelSet, objs: &ObjectTables, levels: &[String], out: &str, w: u32, h: u32) {
    let tables = if pig.is_shareware() {
        let bin = hog.get("bitmaps.bin").expect("bitmaps.bin");
        GameTables::shareware_with_hog(bin, hog, pig, models, objs)
    } else {
        let hb = &pig_bytes[pig.ham_range.clone()];
        let ham = ascent_formats::ham::Ham::parse(hb).expect("HAM");
        GameTables::registered(hb, &ham, pig, models, objs)
    };
    // A level without its own .end file uses level 1's (load_endlevel_data).
    let first = hog.entries().iter().map(|e| e.name().to_string()).find(|n| n.to_ascii_lowercase().starts_with("level01.")).unwrap_or_default();
    let fade: Vec<u8> = pal.fade.iter().flatten().copied().collect();
    let white = pal.closest_15bpp(0x7fff);
    let stars = terrain::starfield(1);
    let mut renderer = Renderer::new();
    let mut list = RenderList::default();
    let mut mine_list = RenderList::default();
    let mut interp = Interpreter::new();
    for name in levels {
        let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
        let Some(end) = endlevel::load(hog, name, &first) else {
            println!("{name}: no end-level data");
            continue;
        };
        let Some((mut g, exit)) = at_exit_trigger(&tables, hog, name) else {
            println!("{name}: no exit trigger");
            continue;
        };
        let Some(mut el) = g.start_endlevel(&end, exit) else {
            println!("{name}: no exit sequence from the trigger");
            continue;
        };
        let hm = bbm::parse(hog.get(&end.height_map).expect("height map")).expect("height map BBM");
        let ter = Terrain::new(&hm.pixels, usize::from(hm.width), usize::from(hm.height)).expect("terrain grid");
        let ext: [Option<Texture8>; 2] = [iff(hog, pal, &end.terrain_bitmap), iff(hog, pal, &end.satellite_bitmap)];
        println!(
            "{name}: {:?}; tunnel {} segments (exit segment {} side {}, transition {}); terrain {}x{} {}, satellite {} size {}",
            end, el.tunnel_length, el.exit_seg, el.exit_side, el.transition_seg, ter.w, ter.h, end.terrain_bitmap, end.satellite_bitmap, end.satellite_size
        );
        let assets = OutsideAssets {
            terrain: &ter,
            terrain_tex: TexKey::external(TERRAIN_TEX),
            satellite_tex: ext[1].as_ref().map(|_| TexKey::external(SATELLITE_TEX)),
            stars: &stars,
            star_tex: TexKey::flat(white),
            star_size: (w / 320).max(1) as f32,
        };
        let dt = g.tick_secs();
        let mut shot = 0;
        let mut next_t = 0.0f32;
        let mut stage_shot = [false; 7];
        loop {
            let st = el.stage();
            let due_stage = !stage_shot[st as usize] && el.stage_time >= 0.25;
            if st != EndStage::Done && (el.time >= next_t || due_stage) {
                if el.time >= next_t {
                    next_t += 0.5;
                }
                stage_shot[st as usize] = true;
                let fb = render(&g, &el, &assets, &ext, tex, models, &fade, &mut renderer, &mut interp, &mut list, &mut mine_list, w, h);
                let path = format!("{out}/{stem}-exit-{shot:02}-{}.png", st.name());
                std::fs::write(&path, png::indexed(w, h, &fb, rgb)).expect("write PNG");
                let (cam, seg) = el.camera(&g.mine);
                println!("  {:5.2} s {:10} seg {:3} cam {:.1},{:.1},{:.1} f {:.2},{:.2},{:.2}: {} faces -> {path}", el.time, st.name(), seg, cam.pos.x, cam.pos.y, cam.pos.z, cam.orient.f.x, cam.orient.f.y, cam.orient.f.z, list.faces.len());
                shot += 1;
            }
            if g.endlevel_tick(&mut el, dt) == EndStage::Done || el.time > 60.0 {
                break;
            }
            let _ = g.drain_events().count();
        }
        let s: Vec<String> = el.stage_started.iter().enumerate().filter_map(|(i, t)| t.map(|t| format!("{} {:.2}", ["flythrough", "lookback", "outside", "stopped", "panning", "chasing", "done"][i], t))).collect();
        println!("  stages: {}", s.join(", "));
    }
}

/// One frame of the sequence into an 8-bit `w x h` image.
#[allow(clippy::too_many_arguments)]
fn render(
    g: &Game,
    el: &EndLevel,
    assets: &OutsideAssets,
    ext: &[Option<Texture8>; 2],
    tex: &mut TextureBuilder,
    models: &ModelSet,
    fade: &[u8],
    renderer: &mut Renderer,
    interp: &mut Interpreter,
    list: &mut RenderList,
    mine_list: &mut RenderList,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let t0 = Instant::now();
    let letterbox = el.stage() >= EndStage::Lookback;
    let full = Viewport::descent(w, h);
    let vh = if letterbox { h * 140 / 200 } else { h };
    let vp = Viewport { height: vh as f32, cy: vh as f32 * 0.5, ..full };
    let y0 = ((h - vh) / 2) as usize;
    let (cam, seg) = el.camera(&g.mine);
    if el.inside() {
        let scene = Some(Scene { objects: g.objects(), models });
        renderer.render_dynamic(&g.mine, &cam, &vp, seg, |k| tex.see_through(k), scene, Some(g.wall_view()), list);
    } else {
        let sc = el.outside_scene(g, assets);
        let lights = if el.lights_out() { 0.0 } else { 1.0 };
        let exit_seg = el.exit_seg;
        terrain::render_outside(&sc, models, interp, &cam, &vp, list, &mut |out: &mut RenderList| {
            let scene = Some(Scene { objects: g.objects(), models });
            renderer.render_dynamic(&g.mine, &cam, &vp, exit_seg, |k| tex.see_through(k), scene, Some(g.wall_view()), mine_list);
            terrain::append_list(out, mine_list, lights);
        });
    }
    let faces: Vec<Option<Texture8>> = list
        .faces
        .iter()
        .map(|f| match f.tex.as_external() {
            Some(n) => ext.get(usize::from(n)).cloned().flatten(),
            None => tex.get(f.tex).cloned(),
        })
        .collect();
    let mut px = vec![0u8; (w * h) as usize];
    {
        let view = &mut px[y0 * w as usize..(y0 + vh as usize) * w as usize];
        let mut target = ascent_render::soft::Target { px: view, width: w as usize, height: vh as usize, stride: w as usize, rows: None };
        ascent_render::soft::draw_list(list, fade, &mut target, |i| match &faces[i] {
            Some(t) => ascent_render::soft::FaceTex { texels: Some(&t.pixels), see_through: t.transparent, flat: 0 },
            None => ascent_render::soft::FaceTex { texels: None, see_through: false, flat: 0x10 },
        });
    }
    let _ = t0;
    px
}
