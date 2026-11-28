//! Hole finder: a camera at every segment's centre (and part-way to each side), looking
//! along each of its six sides and the diagonals between them, rendered with the shared
//! renderer; counts screen pixels no face covers. Inside a closed mine every pixel is
//! some wall, so uncovered pixels are holes (Carc's black shards in level 2's console
//! room, 2026-11-02). Prints the worst views with a `--cam` for the host viewer.
//! `cargo run --release -p host-viewer --example holesweep -- [DATA_DIR] [level02.rdl] [N]`
use ascent_formats::gamedata::GameData;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_render::{Camera, Mat3, MineGeom, RenderList, Renderer, Vec3, Viewport};

const W: u32 = 320;
const H: u32 = 240;

/// Marks the pixel centres inside triangle `t` (either winding).
fn fill(mask: &mut [bool], t: [(f32, f32); 3]) {
    let [a, b, c] = t;
    let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    if area.abs() < 1e-9 {
        return;
    }
    let s = area.signum();
    let x0 = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
    let x1 = a.0.max(b.0).max(c.0).ceil().min(W as f32) as i32;
    let y0 = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
    let y1 = a.1.max(b.1).max(c.1).ceil().min(H as f32) as i32;
    let e = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| s * ((q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0));
    for y in y0..y1 {
        for x in x0..x1 {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            // A small tolerance: hairline cracks between clipped pieces are a different
            // (much smaller) problem from the shards we're after.
            let tol = -0.75;
            if e(a, b, px, py) >= tol * 1.0 && e(b, c, px, py) >= tol && e(c, a, px, py) >= tol {
                mask[(y as u32 * W + x as u32) as usize] = true;
            }
        }
    }
}

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().unwrap_or_else(|| "gamedata".into());
    let name = a.next().unwrap_or_else(|| "level02.rdl".into());
    let top: usize = a.next().and_then(|s| s.parse().ok()).unwrap_or(15);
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
    let vp = Viewport::descent(W, H);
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
    let mut mask = vec![false; (W * H) as usize];
    let mut rows = Vec::new();
    for (seg, s) in mine.segs.iter().enumerate() {
        let dirs: Vec<Vec3> = (0..6).map(|side| mine.side_center(seg, side) - s.center).collect();
        let mut looks = dirs.clone();
        for i in 0..6 {
            for j in i + 1..6 {
                looks.push(dirs[i].normalized() + dirs[j].normalized());
            }
        }
        for (k, f) in looks.iter().enumerate() {
            if f.len_sq() < 1e-6 {
                continue;
            }
            // From the centre, and from half-way toward the side (closer to walls).
            for frac in [0.0f32, 0.5] {
                let pos = if k < 6 { s.center + dirs[k].scale(frac) } else if frac == 0.0 { s.center } else { continue };
                let n = f.normalized();
                let up = if n.y.abs() > 0.9 { Vec3 { x: 0.0, y: 0.0, z: 1.0 } } else { Vec3 { x: 0.0, y: 1.0, z: 0.0 } };
                let cam = Camera { pos, orient: Mat3::look_along(*f, up) };
                r.render(&mine, &cam, &vp, seg, |_| false, &mut list);
                mask.iter_mut().for_each(|m| *m = false);
                list.for_each_triangle(|t| fill(&mut mask, [(t.v[0].x, t.v[0].y), (t.v[1].x, t.v[1].y), (t.v[2].x, t.v[2].y)]));
                let holes = mask.iter().filter(|m| !**m).count();
                if holes > 0 {
                    rows.push((holes, seg, k, frac, cam));
                }
            }
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    println!("{name}: {} views with uncovered pixels (of {}x{})", rows.len(), W, H);
    for (holes, seg, k, frac, c) in rows.iter().take(top) {
        let (p, o) = (c.pos, &c.orient);
        println!(
            "  {holes:6} px  seg {seg:4} look {k:2} at {frac}  --cam {seg},{},{},{},{},{},{},{},{},{},{},{},{}",
            p.x, p.y, p.z, o.r.x, o.r.y, o.r.z, o.u.x, o.u.y, o.u.z, o.f.x, o.f.y, o.f.z
        );
    }
}
