//! The merged portal walk (`ClipMode::Merged`, one visit per segment) against the
//! exact one (`ClipMode::Exact`, one visit per path) on the real levels, from the
//! cameras of `tools/host-viewer/examples/holesweep.rs`: a camera at each segment's
//! centre (and half-way to each side) looking along its sides and the diagonals between
//! them. Merged windows are never smaller than any path's exact window, so the merged
//! walk must cover at least the pixels the exact one does (up to a
//! hairline pixel where the two tessellate a face differently). Skipped (with a note) when
//! the game data is absent.

use std::path::Path;

use ascent_formats::gamedata::GameData;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_render::math::Mat3;
use ascent_render::{Camera, ClipMode, MineGeom, RenderList, Renderer, Vec3, Viewport};

const W: u32 = 160;
const H: u32 = 120;

/// Pixels covered by `list` (pixel centres inside a triangle, holesweep's 0.75 px slack).
fn covered(list: &RenderList, mask: &mut [bool]) -> usize {
    mask.iter_mut().for_each(|m| *m = false);
    list.for_each_triangle(|t| {
        let [a, b, c] = t.v.map(|v| (v.x, v.y));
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
                if e(a, b, px, py) >= -0.75 && e(b, c, px, py) >= -0.75 && e(c, a, px, py) >= -0.75 {
                    mask[(y as u32 * W + x as u32) as usize] = true;
                }
            }
        }
    });
    mask.iter().filter(|m| **m).count()
}

/// holesweep's cameras for segment `seg`.
fn cams(mine: &MineGeom, seg: usize) -> Vec<Camera> {
    let s = &mine.segs[seg];
    let dirs: Vec<Vec3> = (0..6).map(|side| mine.side_center(seg, side) - s.center).collect();
    let mut looks = dirs.clone();
    for i in 0..6 {
        for j in i + 1..6 {
            looks.push(dirs[i].normalized() + dirs[j].normalized());
        }
    }
    let mut out = Vec::new();
    for (k, f) in looks.iter().enumerate() {
        if f.len_sq() < 1e-6 {
            continue;
        }
        for frac in [0.0f32, 0.5] {
            let pos = if k < 6 { s.center + dirs[k].scale(frac) } else if frac == 0.0 { s.center } else { continue };
            let n = f.normalized();
            let up = if n.y.abs() > 0.9 { Vec3 { x: 0.0, y: 0.0, z: 1.0 } } else { Vec3 { x: 0.0, y: 1.0, z: 0.0 } };
            out.push(Camera { pos, orient: Mat3::look_along(*f, up) });
        }
    }
    out
}

#[test]
fn merged_walk_covers_what_the_exact_walk_covers() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
    let Ok(hog) = std::fs::read(dir.join("DESCENT.HOG")) else {
        eprintln!("gamedata: no DESCENT.HOG, skipping");
        return;
    };
    let hog = Hog::parse(&hog).unwrap();
    let vp = Viewport::descent(W, H);
    let (mut exact, mut merged) = (Renderer::new(), Renderer::new());
    exact.clip = ClipMode::Exact;
    merged.clip = ClipMode::Merged;
    let (mut le, mut lm) = (RenderList::default(), RenderList::default());
    let mut mask = vec![false; (W * H) as usize];
    // Level 2 (the console room) in full, a sample of segments elsewhere (debug builds
    // are slow).
    for (name, step) in [("level02.rdl", 1), ("level01.rdl", 7), ("level03.rdl", 7), ("level07.rdl", 11), ("level18.rdl", 11)] {
        let Some(bytes) = hog.get(name) else { continue };
        let level = Level::parse(bytes).unwrap();
        let gd = GameData::parse(bytes, level.gamedata_range.clone()).ok();
        let mine = MineGeom::new(&level, gd.as_ref().map(|g| &g.walls[..]));
        let (mut views, mut fewer, mut total_e, mut total_m, mut visits_e, mut visits_m) = (0, 0, 0u64, 0u64, 0u64, 0u64);
        for seg in (0..mine.segs.len()).step_by(step) {
            for cam in cams(&mine, seg) {
                exact.render(&mine, &cam, &vp, seg, |_| false, &mut le);
                merged.render(&mine, &cam, &vp, seg, |_| false, &mut lm);
                let ce = covered(&le, &mut mask);
                let cm = covered(&lm, &mut mask);
                // A face the exact walk clips into two triangles may be one unclipped
                // quad in the merged walk (or the other way round): its other
                // diagonal can move a pixel centre on a hairline across the edge.
                assert!(cm + 2 >= ce, "{name} segment {seg}: merged covers {cm} px, exact {ce} (cam {:?})", cam);
                views += 1;
                fewer += usize::from(cm < ce);
                total_e += ce as u64;
                total_m += cm as u64;
                visits_e += u64::from(le.stats.segment_visits);
                visits_m += u64::from(lm.stats.segment_visits);
            }
        }
        eprintln!("{name}: {views} views, {total_m} px covered merged, {total_e} exact ({fewer} views a pixel or two short); segment visits {visits_m} merged, {visits_e} exact");
        assert!(total_m >= total_e);
        assert!(visits_m <= visits_e);
    }
}
