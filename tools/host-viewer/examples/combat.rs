//! Host reference frames of the running game (ascent-engine), for checking what the
//! emulated NV1 shows in combat: the player is put at a camera from a `/play` CAM log
//! line (or the level start), turns onto the nearest robot in sight and fires lasers;
//! frames are written while a bolt is in flight (`laser.png`), when the robot's death
//! explosion starts (`explode.png`) and a few ticks later (`explode2.png`).
//!
//! `cargo run --release -p host-viewer --example combat -- [DATA_DIR] [--level N]
//!     [--cam seg,px,py,pz,rx,ry,rz,ux,uy,uz,fx,fy,fz] [--out DIR]`
#[allow(dead_code)]
#[path = "../src/png.rs"]
mod png;
#[path = "../src/raster.rs"]
mod raster;

use ascent_engine::game::{Game, LevelData};
use ascent_engine::object::{object_flags, ObjId};
use ascent_engine::tables::GameTables;
use ascent_engine::Input;
use ascent_formats::gamedata::{obj_type, GameData};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_render::math::{vec3, Mat3, Vec3};
use ascent_render::objects::{shareware_objects, ObjectTables};
use ascent_render::texture::TextureBuilder;
use ascent_render::{ModelSet, RenderList, Renderer, Scene, Viewport};

fn atan2(y: f32, x: f32) -> f32 {
    y.atan2(x)
}

fn aim(g: &Game, target: ObjId) -> Input {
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
    Input {
        thrust: vec3(brake.x.clamp(-1.0, 1.0), brake.y.clamp(-1.0, 1.0), brake.z.clamp(-1.0, 1.0)),
        rotate: vec3(steer(pitch, rv.x * 2.0), steer(yaw, rv.y), 0.0),
        fire_primary: to.normalized().dot(p.orient.f) > 0.995,
        ..Default::default()
    }
}

fn nearest_robot(g: &mut Game) -> Option<ObjId> {
    let p = *g.player_object();
    let ids: Vec<ObjId> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT && o.flags & object_flags::EXPLODING == 0).map(|(i, _)| i).collect();
    let mut best: Option<(ObjId, f32)> = None;
    for id in ids {
        let o = *g.objects.get(id).unwrap();
        let d = (o.pos - p.pos).len();
        if d < 90.0 && best.map_or(true, |b| d < b.1) && g.visible(usize::from(p.segment), p.pos, o.pos) {
            best = Some((id, d));
        }
    }
    best.map(|b| b.0)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut dir = String::from("reference/shareware/rpm/usr/share/d1x/d1shar");
    let mut level_no = 1usize;
    let mut cam: Option<(u16, [f32; 12])> = None;
    let mut out = String::from("target/host-viewer/combat");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--level" => level_no = args.next().unwrap().parse().unwrap(),
            "--out" => out = args.next().unwrap(),
            "--cam" => {
                let v: Vec<f32> = args.next().unwrap().split(',').map(|s| s.trim().parse().unwrap()).collect();
                cam = Some((v[0] as u16, std::array::from_fn(|i| v[i + 1])));
            }
            _ => dir = a,
        }
    }
    let read = |n: &str| std::fs::read(format!("{dir}/{n}")).or_else(|_| std::fs::read(format!("{dir}/{}", n.to_ascii_lowercase()))).unwrap();
    let (hog_bytes, pig_bytes) = (read("DESCENT.HOG"), read("DESCENT.PIG"));
    let hog = Hog::parse(&hog_bytes).unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
    let rgb: [[u8; 3]; 256] = std::array::from_fn(|i| pal.rgb8(i as u8));
    let (tmaps, objs, models, tables) = if pig.is_shareware() {
        let bin = hog.get("bitmaps.bin").unwrap();
        let (o, m) = shareware_objects(bin, &hog, &pig);
        let t = GameTables::shareware_with_hog(bin, &hog, &pig, &m, &o);
        (ascent_formats::tbl::shareware_textures(bin, &pig), o, m, t)
    } else {
        let hb = &pig_bytes[pig.ham_range.clone()];
        let ham = Ham::parse(hb).unwrap();
        let (o, m) = (ObjectTables::from_ham(&ham), ModelSet::from_ham(&ham));
        let t = GameTables::registered(hb, &ham, &pig, &m, &o);
        (ham.textures.clone(), o, m, t)
    };
    let _ = objs;
    let mut names: Vec<String> = hog.entries().iter().map(|e| e.name().to_string()).filter(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".rdl") || n.ends_with(".sdl")
    }).collect();
    names.sort_by_key(|n| n.to_ascii_lowercase().trim_start_matches("level").split('.').next().unwrap_or("").parse::<u32>().unwrap_or(99));
    let name = &names[level_no - 1];
    let bytes = hog.get(name).unwrap();
    let level = Level::parse(bytes).unwrap();
    let gd = GameData::parse(bytes, level.gamedata_range.clone()).unwrap();
    let mut g = Game::new(&tables, &LevelData { level: &level, game: &gd });
    g.wiggle = false;
    if let Some((seg, c)) = cam {
        let id = g.player_id;
        let p = g.objects.get_mut(id).unwrap();
        p.pos = vec3(c[0], c[1], c[2]);
        p.orient = Mat3 { r: vec3(c[3], c[4], c[5]), u: vec3(c[6], c[7], c[8]), f: vec3(c[9], c[10], c[11]) };
        p.segment = seg;
        g.objects.relink(&g.mine, &g.tables);
    }
    std::fs::create_dir_all(&out).unwrap();
    let vp = Viewport::descent(640, 480);
    let mut renderer = Renderer::new();
    let mut list = RenderList::default();
    let mut tex = TextureBuilder::new(&pig, &tmaps);
    let mut render = |g: &Game, file: &str, tex: &mut TextureBuilder| {
        let (c, seg) = g.camera();
        renderer.render_dynamic(&g.mine, &c, &vp, seg, |k| tex.see_through(k), Some(Scene { objects: g.objects(), models: &models }), Some(g.wall_view()), &mut list);
        let mut fb = raster::Framebuffer::new(640, 480);
        list.for_each_triangle(|t| {
            let tx = tex.get(t.tex).cloned();
            raster::draw_triangle(&mut fb, &t, tx.as_ref(), &pal);
        });
        let path = format!("{out}/{file}");
        std::fs::write(&path, png::indexed(640, 480, &fb.px, &rgb)).unwrap();
        let o = c.orient;
        println!("wrote {path} (CAM seg {seg} pos {:.4},{:.4},{:.4} r {:.5},{:.5},{:.5} u {:.5},{:.5},{:.5} f {:.5},{:.5},{:.5})", c.pos.x, c.pos.y, c.pos.z, o.r.x, o.r.y, o.r.z, o.u.x, o.u.y, o.u.z, o.f.x, o.f.y, o.f.z);
    };
    let Some(target) = nearest_robot(&mut g) else {
        println!("no robot in sight");
        return;
    };
    let t0 = *g.objects.get(target).unwrap();
    if let (Some(w), Some(r)) = (g.tables.weapon(0), g.tables.robot(t0.id)) {
        println!("laser mass {} drag {} speed {:?}; robot mass {} drag {} phys {:?}", w.mass, w.drag, w.speed, r.mass, r.drag, t0.phys);
    }
    println!("target {target:?} robot type {} size {:.2} at {:.1} units", t0.id, t0.size, (t0.pos - g.player_object().pos).len());
    let (mut laser, mut explode, mut explode_tick, mut hit) = (false, false, 0u64, false);
    for _ in 0..60 * 60 {
        let input = if g.objects.get(target).is_some_and(|o| o.flags & object_flags::EXPLODING == 0) { aim(&g, target) } else { Input::default() };
        g.step(&input, 1.0 / 60.0);
        let now = g.time;
        let mut got_hit = false;
        for e in g.drain_events() {
            got_hit |= matches!(e, ascent_engine::Event::Sound { id: 71, .. });
            println!("  [{now:.2}s] {e:?}");
        }
        let ppos = g.player_object().pos;
        if std::env::var_os("TRACE").is_some() {
            if let Some(o) = g.objects.get(target) {
                println!("    t {:.2} robot dist {:.2} vel {:?} shields {:.1}", g.time, (o.pos - ppos).len(), o.phys.velocity, o.shields);
            }
        }
        if !laser && g.objects.iter().any(|(_, o)| o.kind == obj_type::WEAPON && (o.pos - ppos).len() > 6.0) {
            laser = true;
            render(&g, "laser.png", &mut tex);
        }
        if !explode && g.weapons.stats.kills > 0 {
            if let Some((_, f)) = g.objects.iter().find(|(_, o)| o.kind == obj_type::FIREBALL && o.size > 4.0) {
                for (i, o) in g.objects.iter().filter(|(_, o)| o.kind == obj_type::FIREBALL || o.kind == obj_type::ROBOT && (o.pos - ppos).len() < 30.0) {
                    println!("    {i:?} kind {} id {} size {:.2} pos {:?} dist {:.1} life {:.2}", o.kind, o.id, o.size, o.pos, (o.pos - ppos).len(), o.lifetime);
                }
                println!("explosion size {:.2} at {:.1} units from the player", f.size, (f.pos - ppos).len());
                explode = true;
                explode_tick = g.ticks;
                render(&g, "explode.png", &mut tex);
            }
        }
        if !hit && got_hit {
            // Descent's player-hit flash (VCLIP_PLAYER_HIT, half-size 5) on the hull,
            // a few units in front of the eye: render it when it is in view.
            let p = *g.player_object();
            let front = g.objects.iter().filter(|(_, o)| o.kind == obj_type::FIREBALL && o.id == 1).map(|(_, o)| p.orient.transform(o.pos - ppos)).find(|v| v.z > 1.0 && v.x.abs() < v.z);
            if let Some(v) = front {
                hit = true;
                println!("player-hit flash at view {v:.2?}");
                render(&g, "hit.png", &mut tex);
            }
        }
        if explode && g.ticks == explode_tick + 12 {
            render(&g, "explode2.png", &mut tex);
        }
        if explode && hit && g.ticks > explode_tick + 12 {
            break;
        }
    }
    let _: Vec3 = Vec3::ZERO;
}
