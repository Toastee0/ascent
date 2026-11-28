//! Host-side reference viewer: renders Descent levels to PNG with the `ascent-render`
//! core and a software rasterizer that mimics Descent's look (fade-table lighting).
//!
//! ```text
//! cargo run --release -p host-viewer -- [--data gamedata] [--level level01.rdl]
//!     [--level-file path/to/any.rdl] [--out target/host-viewer] [--size 640x480] [--all]
//! ```
//! Writes `<level>-start.png` (player start), `<level>-corridor.png` (longest straight
//! run of segments), `<level>-door.png` (looking at a door), `<level>-grate.png`
//! (a see-through wall) and `<level>-back.png` (start, turned around), plus object
//! close-ups: `robotN` (the robot types nearest the start), `powerup`, `hostage` and
//! `reactor`. Registered data takes the object tables and models from the HAM;
//! shareware from bitmaps.tbl and the HOG's POF files.
//!
//! `--endlevel` plays the exit sequence of each level (default level 1) and writes
//! `<level>-exit-NN-<stage>.png` frames (`endlevel_preview`).
//!
//! `--models` writes `models.png` instead: every robot model plus the reactor and exit
//! models, each alone on a grey background from a three-quarter front view (a check
//! for textures and polygon order). Registered data only.
//!
//! `--aim robot|powerup|hostage|reactor` turns the start (or `--cam`) camera towards the
//! nearest such object and renders only that view; `--no-objects` hides objects.
//! `--hud` also composites the HUD (`ascent_render::hud`) over the start (or `--cam`)
//! view: `<level>-<view>-hud-full.png` (F3 full-screen HUD), `-hud-cockpit.png`
//! (cockpit, 3D view rendered into the top 2/3) and `-hud-cockpit565.png`, with timings.
//! With `OBJDBG=1` set, each view also lists object faces per (object, segment drawn in).

mod endlevel_preview;
mod hud_preview;
mod png;
mod raster;

use std::time::Instant;

use ascent_formats::gamedata::{wall_type, GameData};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Mat3, Vec3};
use ascent_render::objects::{level_objects, shareware_objects, ObjectList, ObjectTables};
use ascent_render::texture::TextureBuilder;
use ascent_render::{Camera, MineGeom, ModelSet, RenderList, Renderer, Scene, Viewport};

struct Args {
    data: String,
    levels: Vec<String>,
    /// Levels read from disk instead of the HOG (`--level-file`, e.g. levels built
    /// elsewhere); the HOG still supplies textures, models and the palette.
    level_files: Vec<String>,
    out: String,
    w: u32,
    h: u32,
    all: bool,
    /// Debug: clear to a garish colour so gaps show; ignore lighting.
    debug: bool,
    /// Use `ClipMode::NearOnly` (whole quads, painter's order) instead of exact clipping.
    near_only: bool,
    /// Render only this exact camera (from a /fly `CAM` log line): seg and 12 floats
    /// pos, r, u, f.
    cam: Option<(usize, [f32; 12])>,
    /// Turn the camera towards the nearest object of this type.
    aim: Option<u8>,
    objects: bool,
    models: bool,
    hud: bool,
    /// Draw the automap (the segments within a few portals of the start marked visited)
    /// instead of the views.
    automap: bool,
    /// `--endlevel`: the exit sequence (`endlevel_preview`).
    endlevel: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        data: "gamedata".into(),
        levels: Vec::new(),
        level_files: Vec::new(),
        out: "target/host-viewer".into(),
        w: 640,
        h: 480,
        all: false,
        debug: false,
        near_only: false,
        cam: None,
        aim: None,
        objects: true,
        models: false,
        hud: false,
        automap: false,
        endlevel: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--data" => a.data = it.next().expect("--data DIR"),
            "--level" => a.levels.push(it.next().expect("--level NAME")),
            "--level-file" => a.level_files.push(it.next().expect("--level-file PATH")),
            "--out" => a.out = it.next().expect("--out DIR"),
            "--size" => {
                let s = it.next().expect("--size WxH");
                let (w, h) = s.split_once('x').expect("WxH");
                a.w = w.parse().expect("width");
                a.h = h.parse().expect("height");
            }
            "--all" => a.all = true,
            "--debug" => a.debug = true,
            "--near-only" => a.near_only = true,
            "--no-objects" => a.objects = false,
            "--models" => a.models = true,
            "--hud" => a.hud = true,
            "--automap" => a.automap = true,
            "--endlevel" => a.endlevel = true,
            "--aim" => {
                a.aim = Some(match it.next().expect("--aim robot|powerup|hostage|reactor").as_str() {
                    "robot" => obj_type::ROBOT,
                    "powerup" => obj_type::POWERUP,
                    "hostage" => obj_type::HOSTAGE,
                    "reactor" => obj_type::CNTRLCEN,
                    k => panic!("unknown --aim kind {k}"),
                })
            }
            "--cam" => {
                // "seg,px,py,pz,rx,ry,rz,ux,uy,uz,fx,fy,fz"
                let s = it.next().expect("--cam seg,pos(3),r(3),u(3),f(3)");
                let mut parts = s.split(',');
                let seg = parts.next().expect("seg").trim().parse().expect("seg");
                let v: Vec<f32> = parts.map(|p| p.trim().parse().expect("float")).collect();
                a.cam = Some((seg, v.try_into().expect("exactly 12 floats after seg")));
            }
            _ => panic!("unknown argument {arg}"),
        }
    }
    a
}

/// A named camera placement.
struct View {
    name: String,
    cam: Camera,
    seg: usize,
}

const OPPOSITE: [usize; 6] = [2, 3, 0, 1, 5, 4];

/// Rough "up" for a segment: bottom side centre -> top side centre.
fn seg_up(mine: &MineGeom, seg: usize) -> Vec3 {
    (mine.side_center(seg, 1) - mine.side_center(seg, 3)).normalized()
}

/// Mean vertex light of a segment's drawn sides.
fn avg_light(mine: &MineGeom, seg: usize) -> f32 {
    let lights: Vec<f32> = mine.segs[seg]
        .sides
        .iter()
        .filter(|s| s.draw)
        .flat_map(|s| s.uvl.map(|c| c[2]))
        .collect();
    if lights.is_empty() {
        0.0
    } else {
        lights.iter().sum::<f32>() / lights.len() as f32
    }
}

/// Longest run of segments entered and left through opposite sides while staying
/// within ~12 degrees of the starting direction.
fn corridor_view(mine: &MineGeom) -> Option<View> {
    let mut best: Option<(f32, usize, usize, Vec3)> = None;
    for s0 in 0..mine.segs.len() {
        for exit in 0..6 {
            let Some(mut next) = mine.segs[s0].sides[exit].child.map(usize::from) else {
                continue;
            };
            if mine.segs[s0].sides[exit].draw || avg_light(mine, s0) < 0.12 {
                continue; // blocked by a wall, or an unlit area such as the exit tunnel
            }
            let start = mine.side_center(s0, OPPOSITE[exit]);
            let dir = (mine.side_center(s0, exit) - start).normalized();
            let (mut cur, mut end) = (s0, mine.side_center(s0, exit));
            let mut steps = 0;
            while steps < 64 {
                let Some(entry) =
                    (0..6).find(|&e| mine.segs[next].sides[e].child == Some(cur as u16))
                else {
                    break;
                };
                let out_side = OPPOSITE[entry];
                let c = mine.side_center(next, out_side);
                if (c - start).normalized().dot(dir) < 0.978 {
                    break;
                }
                end = c;
                steps += 1;
                cur = next;
                match mine.segs[next].sides[out_side].child {
                    Some(n) if !mine.segs[next].sides[out_side].draw => next = usize::from(n),
                    _ => break,
                }
            }
            let len = (end - start).len();
            if best.is_none_or(|b| len > b.0) {
                best = Some((len, s0, exit, end));
            }
        }
    }
    let (len, s0, exit, end) = best?;
    println!("  corridor: segment {s0} side {exit}, {len:.0} units");
    let start = mine.side_center(s0, OPPOSITE[exit]);
    let pos = start.lerp(mine.segs[s0].center, 0.5);
    let fwd = (end - pos).normalized();
    let up_pair = if exit == 1 || exit == 3 {
        mine.side_center(s0, 4) - mine.side_center(s0, 5)
    } else {
        seg_up(mine, s0)
    };
    Some(View {
        name: "corridor".into(),
        cam: Camera {
            pos,
            orient: Mat3::look_along(fwd, up_pair),
        },
        seg: s0,
    })
}

/// From the segment behind a matching side's segment, looking at that side; the
/// match nearest to `near` wins.
fn facing_view(
    mine: &MineGeom,
    near: Vec3,
    name: &'static str,
    mut want: impl FnMut(&ascent_render::geom::SideGeom) -> bool,
) -> Option<View> {
    let mut best: Option<(f32, View)> = None;
    for (si, seg) in mine.segs.iter().enumerate() {
        for side in 0..6 {
            let s = &seg.sides[side];
            if !want(s) {
                continue;
            }
            let Some(behind) = seg.sides[OPPOSITE[side]].child.map(usize::from) else {
                continue;
            };
            if seg.sides[OPPOSITE[side]].draw {
                continue;
            }
            let target = mine.side_center(si, side);
            let pos = mine.segs[behind].center;
            let d = (pos - near).len();
            if best.as_ref().is_none_or(|b| d < b.0) {
                let up = if side == 1 || side == 3 {
                    mine.side_center(si, 4) - mine.side_center(si, 5)
                } else {
                    seg_up(mine, si)
                };
                best = Some((
                    d,
                    View {
                        name: name.into(),
                        cam: Camera {
                            pos,
                            orient: Mat3::look_along(target - pos, up),
                        },
                        seg: behind,
                    },
                ));
            }
        }
    }
    best.map(|b| b.1)
}

/// Candidate close-ups of a scene object, best first: the camera sits at the centre
/// of a segment near the object (its own, or up to three open sides away), ideally
/// about 3.5 radii away, looking at it.
fn object_views(mine: &MineGeom, objs: &ObjectList, oi: usize, name: &str) -> Vec<View> {
    let o = &objs.objects[oi];
    let home = usize::from(o.segment);
    let want = 3.5 * o.radius + 4.0;
    let mut cands: Vec<(f32, usize)> = Vec::new();
    let mut frontier = vec![home];
    let mut seen = vec![home];
    for _ in 0..4 {
        let mut next = Vec::new();
        for &s in &frontier {
            let d = (mine.segs[s].center - o.pos).len();
            if d > 2.2 * o.radius {
                // Prefer seeing the object from the front (its forward vector).
                let front = (mine.segs[s].center - o.pos).normalized().dot(o.orient.f);
                cands.push(((d - want).abs() + 12.0 * (1.0 - front), s));
            }
            for side in &mine.segs[s].sides {
                if let Some(c) = side.child.map(usize::from) {
                    if !side.draw && !seen.contains(&c) {
                        seen.push(c);
                        next.push(c);
                    }
                }
            }
        }
        frontier = next;
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    cands
        .into_iter()
        .map(|(_, seg)| {
            let pos = mine.segs[seg].center;
            View {
                name: name.to_string(),
                cam: Camera {
                    pos,
                    orient: Mat3::look_along(o.pos - pos, seg_up(mine, home)),
                },
                seg,
            }
        })
        .collect()
}

/// How many faces of object `oi` a view draws.
#[allow(clippy::too_many_arguments)]
fn object_faces_seen(
    mine: &MineGeom,
    view: &View,
    vp: &Viewport,
    tex: &mut TextureBuilder,
    renderer: &mut Renderer,
    list: &mut RenderList,
    scene: Scene<'_>,
    oi: usize,
) -> usize {
    let seg = mine.find_segment(view.cam.pos, Some(view.seg)).unwrap_or(view.seg);
    renderer.render_scene(mine, &view.cam, vp, seg, |k| tex.see_through(k), Some(scene), list);
    list.faces.iter().filter(|f| f.object == Some(oi as u16)).count()
}

/// The first candidate view that really shows the object (at least `min_faces`).
#[allow(clippy::too_many_arguments)]
fn first_showing(
    cands: Vec<View>,
    mine: &MineGeom,
    vp: &Viewport,
    tex: &mut TextureBuilder,
    renderer: &mut Renderer,
    list: &mut RenderList,
    scene: Scene<'_>,
    oi: usize,
    min_faces: usize,
) -> Option<View> {
    cands
        .into_iter()
        .find(|v| object_faces_seen(mine, v, vp, tex, renderer, list, scene, oi) >= min_faces)
}

/// Index of the scene object of type `kind` nearest to `p`.
fn nearest_object(objs: &ObjectList, kind: u8, p: Vec3) -> Option<usize> {
    (0..objs.objects.len())
        .filter(|&i| objs.objects[i].kind == kind)
        .min_by(|&a, &b| {
            let d = |i: usize| (objs.objects[i].pos - p).len_sq();
            d(a).total_cmp(&d(b))
        })
}

#[allow(clippy::too_many_arguments)]
fn render_view(
    mine: &MineGeom,
    view: &View,
    vp: &Viewport,
    tex: &mut TextureBuilder,
    pal: &Palette,
    renderer: &mut Renderer,
    list: &mut RenderList,
    debug: bool,
    scene: Option<Scene<'_>>,
) -> raster::Framebuffer {
    let seg = mine
        .find_segment(view.cam.pos, Some(view.seg))
        .unwrap_or(view.seg);
    {
        let (c, o) = (&view.cam.pos, &view.cam.orient);
        println!("  CAM {} seg {} pos {:.4},{:.4},{:.4} r {:.5},{:.5},{:.5} u {:.5},{:.5},{:.5} f {:.5},{:.5},{:.5}",
            view.name, seg, c.x, c.y, c.z, o.r.x, o.r.y, o.r.z, o.u.x, o.u.y, o.u.z, o.f.x, o.f.y, o.f.z);
    }
    let t0 = Instant::now();
    renderer.render_scene(mine, &view.cam, vp, seg, |k| tex.see_through(k), scene, list);
    let t_vis = t0.elapsed();
    let mut fb = raster::Framebuffer::new(vp.width as usize, vp.height as usize);
    if debug {
        let magenta = (0..=255u8).min_by_key(|&i| {
            let [r, g, b] = pal.rgb8(i).map(i32::from);
            (r - 255).pow(2) + g.pow(2) + (b - 255).pow(2)
        });
        fb.px.fill(magenta.unwrap());
    }
    let t1 = Instant::now();
    if std::env::var_os("ASCENT_SOFT").is_some() {
        // ascent-render::soft (the Win9x software renderer) instead of the reference
        // rasterizer, for side-by-side comparison.
        let faces: Vec<Option<ascent_render::texture::Texture8>> = list.faces.iter().map(|f| tex.get(f.tex).cloned()).collect();
        let fade: Vec<u8> = pal.fade.iter().flatten().copied().collect();
        let (w, h) = (fb.w, fb.px.len() / fb.w);
        let mut target = ascent_render::soft::Target { px: &mut fb.px, width: w, height: h, stride: w, rows: None };
        let st = ascent_render::soft::draw_list(list, &fade, &mut target, |i| match &faces[i] {
            Some(t) => ascent_render::soft::FaceTex { texels: Some(&t.pixels), see_through: t.transparent, flat: 0 },
            None => ascent_render::soft::FaceTex { texels: None, see_through: false, flat: 0x10 },
        });
        println!("  soft: {} faces, {} pixels in {:.2} ms", st.faces, st.pixels, t1.elapsed().as_secs_f64() * 1000.0);
        let _ = (t_vis, debug);
        return fb;
    }
    let mut tris = 0;
    list.for_each_triangle(|t| {
        tris += 1;
        let mut t = t;
        if debug {
            t.v.iter_mut().for_each(|v| v.light = 0.99);
        }
        let tx = tex.get(t.tex).cloned();
        raster::draw_triangle(&mut fb, &t, tx.as_ref(), pal);
    });
    let mut obj_tris = 0;
    for f in list.faces.iter().filter(|f| f.object.is_some()) {
        obj_tris += list.face_verts(f).len() - 2;
    }
    if std::env::var_os("OBJDBG").is_some() {
        let mut per: std::collections::BTreeMap<(u16, u16), usize> = Default::default();
        for f in list.faces.iter().filter(|f| f.object.is_some()) {
            *per.entry((f.object.unwrap(), f.segment)).or_default() += 1;
        }
        println!("    object faces by (object, drawn in segment): {per:?}");
    }
    println!(
        "  {:9} seg {:3}: {} segment visits, {} portals, {} faces ({} unclipped quads), {} triangles; objects: {} drawn, {} faces ({} clipped), {} triangles; visibility {:.2?}, raster {:.2?}",
        view.name,
        seg,
        list.stats.segment_visits,
        list.stats.portals_passed,
        list.stats.faces,
        list.stats.unclipped_quads,
        tris,
        list.stats.objects_drawn,
        list.stats.object_faces,
        list.stats.object_faces_clipped,
        obj_tris,
        t_vis,
        t1.elapsed()
    );
    fb
}

/// Draw one model alone into `fb` (tile at `ox, oy`, size `w x h`), camera looking at
/// the model's origin from its front-left, slightly above. `yaw` in radians-ish steps.
#[allow(clippy::too_many_arguments)]
fn draw_model_tile(
    fb: &mut raster::Framebuffer,
    ox: usize,
    oy: usize,
    w: usize,
    h: usize,
    model: &ascent_render::Model,
    dir: Vec3,
    tex: &mut TextureBuilder,
    pal: &Palette,
) -> usize {
    use ascent_render::model::{object_xform, Interpreter};
    use ascent_render::{ScreenVertex, Triangle};
    let mut tile = raster::Framebuffer::new(w, h);
    tile.px.fill(pal.fade[31][usize::from(GREY)]);
    let eye = dir.normalized().scale(model.radius * 2.2);
    let cam = Camera { pos: eye, orient: Mat3::look_along(-eye, vec3(0.0, 1.0, 0.0)) };
    let vp = Viewport::descent(w as u32, h as u32);
    let xf = object_xform(&cam, Vec3::ZERO, &Mat3::IDENTITY);
    let mut tris = Vec::new();
    let mut interp = Interpreter::new();
    interp
        .draw(model, &xf, 1.0, None, &mut |p| {
            if p.verts.iter().any(|v| v.z < 0.1) {
                return;
            }
            let sv: Vec<ScreenVertex> = p
                .verts
                .iter()
                .zip(p.uv)
                .map(|(v, uv)| {
                    let (x, y) = vp.project(*v);
                    ScreenVertex { x, y, z: v.z, inv_z: 1.0 / v.z, u: uv[0], v: uv[1], light: p.light }
                })
                .collect();
            for i in 1..sv.len() - 1 {
                tris.push(Triangle { v: [sv[0], sv[i], sv[i + 1]], tex: p.tex, see_through: false });
            }
        })
        .expect("model runs");
    for t in &tris {
        let tx = tex.get(t.tex).cloned();
        raster::draw_triangle(&mut tile, t, tx.as_ref(), pal);
    }
    for y in 0..h {
        let row = (oy + y) * fb.w + ox;
        fb.px[row..row + w].copy_from_slice(&tile.px[y * w..(y + 1) * w]);
    }
    tris.len()
}

const SHEET_TILE: (usize, usize) = (160, 120);
const SHEET_COLS: usize = 7;

/// Palette index used as the model sheet background.
const GREY: u8 = 0x10;

fn model_sheet(ham: &Ham, models: &ModelSet, tex: &mut TextureBuilder, pal: &Palette, out: &str) -> Vec<u8> {
    let mut list: Vec<(String, usize)> = ham
        .robots
        .iter()
        .enumerate()
        .map(|(i, r)| (format!("robot {i}"), r.model_num as usize))
        .collect();
    list.extend(ham.reactor_model().map(|m| ("reactor".to_string(), m)));
    list.push(("exit".into(), ham.exit_model as usize));
    let (tw, th, cols) = (SHEET_TILE.0, SHEET_TILE.1, SHEET_COLS);
    let rows = list.len().div_ceil(cols);
    let mut fb = raster::Framebuffer::new(tw * cols, th * rows);
    fb.px.fill(pal.fade[31][usize::from(GREY)]);
    for (k, (name, m)) in list.iter().enumerate() {
        let (cx, cy) = (k % cols, k / cols);
        // Front three-quarter view, slightly from above.
        let n = draw_model_tile(&mut fb, cx * tw, cy * th, tw, th, &models.models[*m], vec3(-0.8, 0.45, 1.0), tex, pal);
        println!("  {name}: model {m}, {n} triangles");
    }
    let _ = out;
    fb.px
}

/// How many portals from the start the automap preview counts as visited.
const AUTOMAP_DEPTH: usize = 8;

/// The automap page (`ascent_render::automap`) for a level as the player would see it
/// after exploring `AUTOMAP_DEPTH` portals from the start: 8-bit pixels in the game
/// palette, `w` x `h`.
fn automap_png(hog: &Hog, level: &Level, gd: Option<&GameData>, mine: &MineGeom, start: &View, rgb: &[[u8; 3]; 256], w: usize, h: usize) -> Vec<u8> {
    use ascent_render::automap::{self as am, AutoWall, AutomapEdges, AutomapView, Colors, Layout, Marker, Page, PageText, Scratch, Ship};
    use ascent_render::hud::{Fb16, PixelFormat};

    // Breadth-first through the portals from the start.
    let nseg = mine.segs.len();
    let mut depth = vec![0usize; nseg];
    let mut visited = vec![false; nseg];
    let mut queue = vec![start.seg.min(nseg - 1)];
    visited[queue[0]] = true;
    let mut head = 0;
    while head < queue.len() {
        let s = queue[head];
        head += 1;
        if depth[s] >= AUTOMAP_DEPTH {
            continue;
        }
        for side in &mine.segs[s].sides {
            if let Some(c) = side.child.map(usize::from) {
                if !visited[c] {
                    visited[c] = true;
                    depth[c] = depth[s] + 1;
                    queue.push(c);
                }
            }
        }
    }
    // Walls by (segment, side). The HAM's wall clips are not parsed here, so no door
    // counts as hidden.
    let mut side_wall = vec![None::<AutoWall>; nseg * 6];
    if let Some(g) = gd {
        for w in &g.walls {
            if let (Ok(s), Ok(d)) = (usize::try_from(w.segment), usize::try_from(w.side)) {
                if s < nseg && d < 6 {
                    side_wall[s * 6 + d] = Some(AutoWall { kind: w.kind, keys: w.keys, hidden: false });
                }
            }
        }
    }
    let specials: Vec<u8> = level.segments.iter().map(|s| s.special).collect();
    let t0 = Instant::now();
    let edges = AutomapEdges::build(mine, &specials, start.seg, start.seg, &|s| visited[s], &|s, d| side_wall[s * 6 + d]);
    println!("  automap: {} edges from {} segments in {:.2} ms", edges.edges.len(), queue.len(), t0.elapsed().as_secs_f64() * 1e3);

    let fmt = PixelFormat::INDEXED8;
    let colors = Colors::new(fmt, rgb);
    let layout = Layout::new(w, h);
    let map_img = hog.get("map.pcx").and_then(|d| ascent_formats::pcx::parse(d).ok());
    let page = Page::new(map_img.as_ref(), w, h, fmt);
    let font = |n: &str| hog.get(n).and_then(|d| ascent_formats::fnt::Font::parse(d).ok());
    let (big, small) = (font("font1-1.fnt"), font("font3-1.fnt"));
    let text = small.as_ref().map(|s| PageText::new(big.as_ref(), s, w, h, fmt, rgb));
    let mut markers = Vec::new();
    if let Some(g) = gd {
        for o in &g.objects {
            let seg = usize::try_from(o.placement.segment).unwrap_or(usize::MAX);
            let pos = Vec3::from_fix(o.placement.pos);
            let size = o.size as f32 / 65536.0;
            match o.kind {
                obj_type::HOSTAGE => markers.push(Marker { pos, radius: size, color: am::color::HOSTAGE }),
                obj_type::POWERUP if seg < nseg && visited[seg] => {
                    let color = match o.id {
                        4 => am::color::KEY_BLUE,
                        5 => am::color::KEY_RED,
                        6 => am::color::KEY_GOLD,
                        _ => continue,
                    };
                    markers.push(Marker { pos, radius: size * 4.0, color });
                }
                _ => {}
            }
        }
    }
    let ship = Ship { pos: start.cam.pos, orient: start.cam.orient, size: 4.6 };
    let view = AutomapView::new(start.cam.pos);
    let mut scratch = Scratch::new(mine, &edges);
    let mut px = vec![0u8; w * h];
    let mut fb = Fb16::new8(&mut px, w, h, w);
    let t1 = Instant::now();
    page.clear(&mut fb);
    am::draw(&mut fb, layout.map, mine, &edges, &view.camera(&start.cam.orient), &colors, &mut scratch, &ship, &markers);
    if let Some(t) = &text {
        let mut buf = [0u8; 5];
        t.draw(&mut fb, &layout, &colors, b"Level 1: Lunar Outpost", am::format_time(754.0, &mut buf));
    }
    println!("  automap frame: {:.2} ms", t1.elapsed().as_secs_f64() * 1e3);
    px
}

fn main() {
    let args = parse_args();
    let hog_bytes = std::fs::read(format!("{}/DESCENT.HOG", args.data)).expect("read DESCENT.HOG");
    let pig_bytes = std::fs::read(format!("{}/DESCENT.PIG", args.data)).expect("read DESCENT.PIG");
    let hog = Hog::parse(&hog_bytes).expect("parse HOG");
    let pig = Pig::parse(&pig_bytes).expect("parse PIG");
    let pal = Palette::parse(hog.get("palette.256").expect("palette.256")).expect("parse palette");
    let rgb: [[u8; 3]; 256] = std::array::from_fn(|i| pal.rgb8(i as u8));

    let ham = (!pig.is_shareware()).then(|| Ham::parse(&pig_bytes[pig.ham_range.clone()]).expect("parse HAM"));
    let tmap_bitmaps: Vec<u16> = match &ham {
        // Shareware: texture numbering comes from the encoded bitmaps.tbl in the HOG.
        None => ascent_formats::tbl::shareware_textures(hog.get("bitmaps.bin").expect("bitmaps.bin"), &pig),
        Some(h) => h.textures.clone(),
    };
    let (tables, models) = match &ham {
        Some(h) => (ObjectTables::from_ham(h), ModelSet::from_ham(h)),
        None => shareware_objects(hog.get("bitmaps.bin").expect("bitmaps.bin"), &hog, &pig),
    };
    println!(
        "{} models; {} of {} robot types drawable",
        models.models.len(),
        tables.robot_models.iter().filter(|m| m.is_some()).count(),
        tables.robot_models.len()
    );
    let mut tex = TextureBuilder::new(&pig, &tmap_bitmaps);

    if args.models {
        let ham = ham.as_ref().expect("--models needs the registered HAM tables");
        std::fs::create_dir_all(&args.out).expect("create output dir");
        let px = model_sheet(ham, &models, &mut tex, &pal, &args.out);
        let w = SHEET_TILE.0 * SHEET_COLS;
        let h = px.len() / w;
        let path = format!("{}/models.png", args.out);
        std::fs::write(&path, png::indexed(w as u32, h as u32, &px, &rgb)).expect("write PNG");
        println!("wrote {path}");
        return;
    }

    if args.endlevel {
        std::fs::create_dir_all(&args.out).expect("create output dir");
        let mut lv = args.levels.clone();
        let all: Vec<String> = hog.entries().iter().map(|e| e.name().to_string()).filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".rdl") || n.ends_with(".sdl")
        }).collect();
        if args.all {
            lv = all.clone();
        } else if lv.is_empty() {
            lv.extend(all.iter().find(|n| n.to_ascii_lowercase().starts_with("level01")).cloned());
        }
        endlevel_preview::run(&hog, &pig, &pig_bytes, &pal, &rgb, &mut tex, &models, &tables, &lv, &args.out, args.w, args.h);
        return;
    }

    let mut levels = args.levels.clone();
    let files: Vec<(String, Vec<u8>)> = args
        .level_files
        .iter()
        .map(|p| {
            let name = std::path::Path::new(p).file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned());
            (name, std::fs::read(p).unwrap_or_else(|e| panic!("read {p}: {e}")))
        })
        .collect();
    levels.extend(files.iter().map(|(n, _)| n.clone()));
    if args.all || levels.is_empty() {
        let all: Vec<String> = hog
            .entries()
            .iter()
            .map(|e| e.name().to_string())
            .filter(|n| {
                let n = n.to_ascii_lowercase();
                n.ends_with(".rdl") || n.ends_with(".sdl")
            })
            .collect();
        if args.all {
            levels = all;
        } else {
            levels.push(all.first().cloned().expect("no levels in HOG"));
        }
    }
    std::fs::create_dir_all(&args.out).expect("create output dir");
    let vp = Viewport::descent(args.w, args.h);
    let mut renderer = Renderer::new();
    if args.near_only {
        renderer.clip = ascent_render::ClipMode::NearOnly;
    }
    let mut list = RenderList::default();

    for name in &levels {
        let data = match files.iter().find(|(n, _)| n == name) {
            Some((_, d)) => &d[..],
            None => hog.get(name).unwrap_or_else(|| panic!("{name} not in HOG")),
        };
        let level = Level::parse(data).expect("parse level");
        let gd = GameData::parse(data, level.gamedata_range.clone());
        let gd = match gd {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("{name}: game data: {e}");
                None
            }
        };
        let mine = MineGeom::new(&level, gd.as_ref().map(|g| &g.walls[..]));
        println!(
            "{name}: {} segments, {} walls",
            mine.segs.len(),
            gd.as_ref().map_or(0, |g| g.walls.len())
        );

        let objs = match &gd {
            Some(g) if args.objects => {
                let (o, skipped) = level_objects(g, &tables, &models, &pig, &mine);
                println!("  {} objects drawable, skipped {:?}", o.len(), skipped);
                ObjectList::new(&mine, o)
            }
            _ => ObjectList::default(),
        };
        let scene = Some(Scene { objects: &objs, models: &models });
        let start = match gd.as_ref().and_then(|g| g.player) {
            Some(p) => View {
                name: "start".into(),
                cam: Camera {
                    pos: Vec3::from_fix(p.pos),
                    orient: Mat3::from_fix(p.orient),
                },
                seg: usize::try_from(p.segment).unwrap_or(0),
            },
            None => View {
                name: "start".into(),
                cam: Camera {
                    pos: mine.segs[0].center,
                    orient: Mat3::look_along(
                        mine.side_center(0, 4) - mine.segs[0].center,
                        vec3(0.0, 1.0, 0.0),
                    ),
                },
                seg: 0,
            },
        };
        let back = View {
            name: "back".into(),
            cam: Camera {
                pos: start.cam.pos,
                orient: Mat3 {
                    r: -start.cam.orient.r,
                    u: start.cam.orient.u,
                    f: -start.cam.orient.f,
                },
            },
            seg: start.seg,
        };
        if args.automap {
            let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
            let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            let path = format!("{}/{stem}-{ext}-automap.png", args.out);
            let px = automap_png(&hog, &level, gd.as_ref(), &mine, &start, &rgb, args.w as usize, args.h as usize);
            std::fs::write(&path, png::indexed(args.w, args.h, &px, &rgb)).expect("write PNG");
            println!("  wrote {path}");
            continue;
        }
        let mut views = vec![];
        if let Some((seg, c)) = args.cam {
            views.push(View {
                name: "cam".into(),
                cam: Camera {
                    pos: vec3(c[0], c[1], c[2]),
                    orient: Mat3 {
                        r: vec3(c[3], c[4], c[5]),
                        u: vec3(c[6], c[7], c[8]),
                        f: vec3(c[9], c[10], c[11]),
                    },
                },
                seg,
            });
        }
        let door = facing_view(&mine, start.cam.pos, "door", |s| {
            s.wall_type == Some(wall_type::DOOR)
        });
        let grate = facing_view(&mine, start.cam.pos, "grate", |s| {
            s.draw
                && s.child.is_some()
                && s.wall_type != Some(wall_type::DOOR)
                && tex.see_through(s.tex)
        });
        if let Some(kind) = args.aim {
            // The nearest object of that type the camera can actually see when turned
            // towards it (nearest by straight distance if none is visible).
            let base = views.pop().unwrap_or(View { name: start.name.clone(), ..start });
            let mut cands: Vec<usize> = (0..objs.objects.len()).filter(|&i| objs.objects[i].kind == kind).collect();
            cands.sort_by(|&a, &b| {
                let d = |i: usize| (objs.objects[i].pos - base.cam.pos).len_sq();
                d(a).total_cmp(&d(b))
            });
            let up = base.cam.orient.u;
            let aimed = |i: usize| View {
                name: format!("{}-aim", base.name),
                cam: Camera { pos: base.cam.pos, orient: Mat3::look_along(objs.objects[i].pos - base.cam.pos, up) },
                seg: base.seg,
            };
            let sc = Scene { objects: &objs, models: &models };
            let pick = cands
                .iter()
                .copied()
                .find(|&i| object_faces_seen(&mine, &aimed(i), &vp, &mut tex, &mut renderer, &mut list, sc, i) > 0)
                .or(cands.first().copied());
            match pick {
                Some(i) => {
                    let o = &objs.objects[i];
                    println!("  aiming at object {} (segment {}, {:.0} units) at {:.3},{:.3},{:.3} radius {:.1}", o.level_index, o.segment, (o.pos - base.cam.pos).len(), o.pos.x, o.pos.y, o.pos.z, o.radius);
                    views.push(aimed(i));
                }
                None => println!("  no object of type {kind} to aim at"),
            }
        } else if views.is_empty() {
            let p0 = start.cam.pos;
            views.push(start);
            views.push(back);
            views.extend(corridor_view(&mine));
            views.extend(door);
            views.extend(grate);
            // Close-ups of the robot types nearest the start, then one of each other kind.
            let mut by_dist: Vec<usize> = (0..objs.objects.len()).collect();
            by_dist.sort_by(|&a, &b| (objs.objects[a].pos - p0).len_sq().total_cmp(&(objs.objects[b].pos - p0).len_sq()));
            let sc = Scene { objects: &objs, models: &models };
            let mut robot_shapes = Vec::new();
            for &i in &by_dist {
                let o = &objs.objects[i];
                if o.kind == obj_type::ROBOT && !robot_shapes.contains(&o.shape) && robot_shapes.len() < 3 {
                    let name = format!("robot{}", robot_shapes.len() + 1);
                    let c = object_views(&mine, &objs, i, &name);
                    if let Some(v) = first_showing(c, &mine, &vp, &mut tex, &mut renderer, &mut list, sc, i, 8) {
                        robot_shapes.push(o.shape);
                        views.push(v);
                    }
                }
            }
            for (kind, name) in [(obj_type::POWERUP, "powerup"), (obj_type::HOSTAGE, "hostage"), (obj_type::CNTRLCEN, "reactor")] {
                if let Some(i) = nearest_object(&objs, kind, p0) {
                    let c = object_views(&mine, &objs, i, name);
                    views.extend(first_showing(c, &mine, &vp, &mut tex, &mut renderer, &mut list, sc, i, 1));
                }
            }
        }

        let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
        let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        for v in &views {
            let fb = render_view(
                &mine,
                v,
                &vp,
                &mut tex,
                &pal,
                &mut renderer,
                &mut list,
                args.debug,
                scene,
            );
            let dbg = match (args.debug, args.near_only) {
                (false, false) => "",
                (true, false) => "-debug",
                (false, true) => "-nearonly",
                (true, true) => "-nearonly-debug",
            };
            let path = format!("{}/{stem}-{ext}-{}{dbg}.png", args.out, v.name);
            std::fs::write(&path, png::indexed(args.w, args.h, &fb.px, &rgb)).expect("write PNG");
            if args.hud && (v.name == "start" || v.name == "cam") {
                let top_vp = Viewport::descent(args.w, args.h * 2 / 3);
                let top = render_view(&mine, v, &top_vp, &mut tex, &pal, &mut renderer, &mut list, args.debug, scene);
                let prefix = format!("{}/{stem}-{ext}-{}", args.out, v.name);
                hud_preview::write(&prefix, &hog, &pig, ham.as_ref(), &pal, args.w as usize, args.h as usize, &fb.px, &top.px);
            }
        }
    }
    println!("{} composed textures cached", tex.cached());
}
