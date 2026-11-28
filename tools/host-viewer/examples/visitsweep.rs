//! Portal-walk cost over a whole level: a camera at every segment's centre, looking
//! along each of its six sides, rendered with the shared renderer. Prints the worst
//! views (segment visits, faces) and how many hit the renderer's visit cap, where it
//! stops walking and leaves holes. Carc saw level 2's hostage room break up and crawl
//! on three different cards (2026-11-02).
//! `cargo run --release -p host-viewer --example visitsweep -- [DATA_DIR] [level02.rdl] [N]`
//! (a level file path also works).
use ascent_formats::gamedata::GameData;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_render::{Camera, Mat3, MineGeom, RenderList, Renderer, Vec3, Viewport};

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().unwrap_or_else(|| "gamedata".into());
    let name = a.next().unwrap_or_else(|| "level02.rdl".into());
    let top: usize = a.next().and_then(|s| s.parse().ok()).unwrap_or(12);
    let data = match std::fs::read(&name) {
        Ok(d) => d,
        Err(_) => {
            let hog = std::fs::read(format!("{dir}/DESCENT.HOG")).expect("DESCENT.HOG");
            Hog::parse(&hog).unwrap().get(&name).expect("level in HOG").to_vec()
        }
    };
    let level = Level::parse(&data).unwrap();
    let gd = GameData::parse(&data, level.gamedata_range.clone()).ok();
    let mine = MineGeom::new(&level, gd.as_ref().map(|g| &g.walls[..]));
    let vp = Viewport::descent(640, 480);
    let mut r = Renderer::new();
    // CLIP=exact|nearonly|merged picks the walk (default: the renderer's default);
    // MAXEXP=N the merged walk's re-expansion limit.
    match std::env::var("CLIP").as_deref() {
        Ok("exact") => r.clip = ascent_render::ClipMode::Exact,
        Ok("nearonly") => r.clip = ascent_render::ClipMode::NearOnly,
        Ok("merged") => r.clip = ascent_render::ClipMode::Merged,
        _ => {}
    }
    if let Some(n) = std::env::var("MAXEXP").ok().and_then(|v| v.parse().ok()) {
        r.max_expansions = n;
    }
    let mut list = RenderList::default();
    let mut rows = Vec::new();
    let mut cams = std::collections::HashMap::new();
    let mut extra = std::collections::HashMap::new();
    for (seg, s) in mine.segs.iter().enumerate() {
        for side in 0..6 {
            let f = mine.side_center(seg, side) - s.center;
            if f.len_sq() < 1e-6 {
                continue;
            }
            let up = if f.normalized().y.abs() > 0.9 { Vec3 { x: 0.0, y: 0.0, z: 1.0 } } else { Vec3 { x: 0.0, y: 1.0, z: 0.0 } };
            let cam = Camera { pos: s.center, orient: Mat3::look_along(f, up) };
            r.render(&mine, &cam, &vp, seg, |_| false, &mut list);
            let mut segs: Vec<u16> = list.faces.iter().map(|f| f.segment).collect();
            segs.sort();
            segs.dedup();
            let horiz = f.normalized().y.abs() < 0.5;
            rows.push((list.stats.segment_visits, list.stats.faces, seg, side));
            extra.insert((seg, side), (segs.len(), horiz));
            cams.insert((seg, side), cam);
        }
    }
    let cap = r.max_visits;
    rows.sort_by(|a, b| b.cmp(a));
    let capped = rows.iter().filter(|r| r.0 > cap).count();
    let n = mine.segs.len() as u32;
    let over = rows.iter().filter(|r| r.0 > n).count();
    println!("{name}: {} segments, {} views; {} views visit more segments than the level has, {} hit the {cap}-visit cap", n, rows.len(), over, capped);
    println!("  visits  faces  seg side");
    let horiz_only = std::env::var("HORIZ").is_ok();
    for (v, f, seg, side) in rows.iter().filter(|r| !horiz_only || extra[&(r.2, r.3)].1).take(top) {
        print!("  segs-with-faces {:4}", extra[&(*seg, *side)].0);
        let c: &Camera = &cams[&(*seg, *side)];
        let (p, o) = (c.pos, &c.orient);
        println!("  {v:6} {f:6} {seg:4} {side}  --cam {seg},{},{},{},{},{},{},{},{},{},{},{},{}", p.x, p.y, p.z, o.r.x, o.r.y, o.r.z, o.u.x, o.u.y, o.u.z, o.f.x, o.f.y, o.f.z);
    }
    if let Some(g) = &gd {
        for o in g.objects.iter().filter(|o| o.kind == ascent_formats::gamedata::obj_type::HOSTAGE) {
            let p = o.placement.pos.map(|v| v as f32 / 65536.0);
            println!("hostage in seg {} at {:.1},{:.1},{:.1}", o.placement.segment, p[0], p[1], p[2]);
        }
    }
}
