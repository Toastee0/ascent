//! End-to-end tests on a tiny synthetic mine: two 20-unit cubes joined along +z.

use alloc::vec::Vec;

use ascent_formats::level::{Level, Segment, Uvl, SIDES};

use crate::geom::{triangulate, MineGeom, Split};
use crate::math::{vec3, Mat3, Vec3};
use crate::render::{Camera, FaceKind, RenderList, Renderer, Viewport};
use crate::TexKey;

const F1: i32 = 65536;

/// Descent cube corner layout: 0..3 front face (z min), 4..7 back face (z max);
/// v0 (+x,+y), v1 (+x,-y), v2 (-x,-y), v3 (-x,+y).
fn cube_corners(z0: i32, z1: i32) -> [[i32; 3]; 8] {
    let h = 10 * F1;
    let q = |x: i32, y: i32, z: i32| [x * h, y * h, z];
    [
        q(1, 1, z0),
        q(1, -1, z0),
        q(-1, -1, z0),
        q(-1, 1, z0),
        q(1, 1, z1),
        q(1, -1, z1),
        q(-1, -1, z1),
        q(-1, 1, z1),
    ]
}

/// Two segments; side 4 of segment 0 (back) connects to side 5 of segment 1 (front).
/// With `door`, that connection gets wall 0 (a door texture tmap 9).
fn two_segment_level(door: bool) -> Level {
    let mut vertices: Vec<[i32; 3]> = cube_corners(0, 20 * F1).to_vec();
    vertices.extend_from_slice(&cube_corners(20 * F1, 40 * F1)[4..]);
    let mut s0 = Segment {
        verts: [0, 1, 2, 3, 4, 5, 6, 7],
        matcen: -1,
        ..Default::default()
    };
    let mut s1 = Segment {
        verts: [4, 5, 6, 7, 8, 9, 10, 11],
        matcen: -1,
        ..Default::default()
    };
    s0.children[4] = Some(1);
    s1.children[5] = Some(0);
    if door {
        s0.sides[4].wall = Some(0);
    }
    for (si, s) in [&mut s0, &mut s1].into_iter().enumerate() {
        for side in 0..SIDES {
            let sd = &mut s.sides[side];
            sd.tmap = (si * 6 + side) as u16;
            if door && si == 0 && side == 4 {
                sd.tmap = 9;
            }
            sd.uvls = [(0, 0), (F1, 0), (F1, F1), (0, F1)].map(|(u, v)| Uvl { u, v, l: F1 / 2 });
        }
    }
    Level {
        version: 1,
        vertices,
        segments: alloc::vec![s0, s1],
        gamedata_range: 0..0,
    }
}

fn cam_at(pos: Vec3, forward: Vec3) -> Camera {
    Camera {
        pos,
        orient: Mat3::look_along(forward, vec3(0.0, 1.0, 0.0)),
    }
}

fn render(mine: &MineGeom, cam: &Camera, see: impl FnMut(TexKey) -> bool) -> RenderList {
    let vp = Viewport::descent(320, 240);
    let start = mine
        .find_segment(cam.pos, None)
        .expect("camera inside the mine");
    let mut list = RenderList::default();
    Renderer::new().render(mine, cam, &vp, start, see, &mut list);
    list
}

#[test]
fn side_normals_point_inward() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    for (si, seg) in mine.segs.iter().enumerate() {
        for side in 0..SIDES {
            let to_center = seg.center - mine.side_center(si, side);
            assert_eq!(seg.sides[side].split, Split::Quad);
            assert!(
                seg.sides[side].normals[0].dot(to_center) > 0.0,
                "seg {si} side {side}"
            );
        }
    }
    assert!(mine.contains(0, vec3(0.0, 0.0, 10.0), 0.0));
    assert!(!mine.contains(0, vec3(0.0, 0.0, 30.0), 0.0));
    assert_eq!(mine.find_segment(vec3(1.0, -2.0, 35.0), Some(0)), Some(1));
}

#[test]
fn nonplanar_side_picks_the_folding_away_diagonal() {
    // Front face of a cube (inward normal +z). Push v3 inward (+z): Descent splits 0-2.
    let p = [
        vec3(1.0, 1.0, 0.0),
        vec3(1.0, -1.0, 0.0),
        vec3(-1.0, -1.0, 0.0),
        vec3(-1.0, 1.0, 0.5),
    ];
    let reorder = |p: [Vec3; 4]| [p[3], p[2], p[1], p[0]];
    let (split, n) = triangulate(reorder(p));
    // In side order (3,2,1,0) the moved corner is side corner 0.
    assert_eq!(split, Split::Tri13);
    assert!(n[0].z > 0.0 && n[1].z > 0.0);
    // Move an adjacent corner instead.
    let p = [
        vec3(1.0, 1.0, 0.5),
        vec3(1.0, -1.0, 0.0),
        vec3(-1.0, -1.0, 0.0),
        vec3(-1.0, 1.0, 0.0),
    ];
    let (split, _) = triangulate(reorder(p));
    assert_eq!(split, Split::Tri02);
    // Either way the diagonal's midpoint lies outward of the other one's (the side
    // folds away from the segment interior), so faces never overlap from inside.
}

#[test]
fn portal_order_is_back_to_front() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let list = render(
        &mine,
        &cam_at(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0)),
        |_| false,
    );
    assert_eq!(list.stats.segment_visits, 2);
    let segs: Vec<u16> = list.faces.iter().map(|f| f.segment).collect();
    let first0 = segs.iter().position(|&s| s == 0).unwrap();
    assert!(
        segs[..first0].iter().all(|&s| s == 1),
        "segment 1 (far) before segment 0: {segs:?}"
    );
    assert!(segs[first0..].iter().all(|&s| s == 0));
    // Far end wall of segment 1 is visible, unclipped (it is well inside the portal).
    let back = list
        .faces
        .iter()
        .find(|f| f.segment == 1 && f.side == 4)
        .unwrap();
    assert_eq!(back.kind, FaceKind::Quad(Split::Quad));
    // The open side between them is not drawn.
    assert!(!list
        .faces
        .iter()
        .any(|f| (f.segment, f.side) == (0, 4) || (f.segment, f.side) == (1, 5)));
}

#[test]
fn looking_away_skips_the_portal() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let list = render(
        &mine,
        &cam_at(vec3(0.0, 0.0, 10.0), vec3(0.0, 0.0, -1.0)),
        |_| false,
    );
    assert_eq!(list.stats.segment_visits, 1);
    assert!(list.faces.iter().all(|f| f.segment == 0));
}

/// Point-in-convex-polygon test in screen space (either winding).
fn inside(poly: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut sign = 0.0f32;
    for i in 0..poly.len() {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % poly.len()];
        let c = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
        if c.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

/// Every screen sample is covered by exactly one opaque face: no gaps, no overdraw.
fn assert_exact_coverage(list: &RenderList) {
    let tris = list.triangles();
    let mut worst = 0;
    for sy in 0..48 {
        for sx in 0..64 {
            let (x, y) = (sx as f32 * 5.0 + 2.37, sy as f32 * 5.0 + 2.61);
            let n = tris
                .iter()
                .filter(|t| !t.see_through)
                .filter(|t| inside(&t.v.map(|v| (v.x, v.y)), x, y))
                .count();
            assert!(n >= 1, "gap at {x},{y}");
            worst = worst.max(n);
        }
    }
    assert_eq!(worst, 1, "overlapping faces");
}

#[test]
fn coverage_is_exact_from_several_views() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    for (pos, fwd) in [
        (vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0)),
        (vec3(5.0, 3.0, 15.0), vec3(-0.3, -0.2, 1.0)),
        (vec3(-8.0, 8.0, 1.0), vec3(1.0, -0.5, 1.0)),
        (vec3(0.0, 0.0, 19.9), vec3(0.2, 0.1, 1.0)), // right at the portal
        (vec3(0.0, 0.0, 30.0), vec3(0.0, 0.3, -1.0)), // from segment 1 back into 0
    ] {
        let list = render(&mine, &cam_at(pos, fwd), |_| false);
        assert_exact_coverage(&list);
    }
}

#[test]
fn near_plane_clips() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    // Close to the left wall, looking past it: the wall crosses the near plane (part of
    // it is behind the eye) without touching the near rectangle itself.
    let cam = cam_at(vec3(-9.0, 0.0, 10.0), vec3(-0.5, 0.0, 1.0));
    let list = render(&mine, &cam, |_| false);
    let vp = Viewport::descent(320, 240);
    assert!(list
        .verts
        .iter()
        .all(|v| v.z >= vp.near - 1e-4 && (v.inv_z - 1.0 / v.z).abs() < 1e-3));
    assert!(list.faces.iter().any(|f| f.kind == FaceKind::Polygon));
    assert_exact_coverage(&list);
}

#[test]
fn see_through_wall_is_drawn_after_what_is_behind_it() {
    let level = two_segment_level(true);
    let mine = MineGeom::new(&level, None);
    let cam = cam_at(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0));
    // Opaque door: segment 1 is hidden.
    let list = render(&mine, &cam, |_| false);
    assert_eq!(list.stats.segment_visits, 1);
    assert!(list.faces.iter().any(|f| (f.segment, f.side) == (0, 4)));
    // Grate: segment 1 first, then the grate, flagged see-through.
    let list = render(&mine, &cam, |k| k.base() == 9);
    assert_eq!(list.stats.segment_visits, 2);
    let gi = list
        .faces
        .iter()
        .position(|f| (f.segment, f.side) == (0, 4))
        .unwrap();
    assert!(list.faces[gi].see_through);
    assert!(list.faces.iter().rposition(|f| f.segment == 1).unwrap() < gi);
}

#[test]
fn quads_and_triangles_agree() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let list = render(
        &mine,
        &cam_at(vec3(-8.0, 8.0, 1.0), vec3(1.0, -0.5, 1.0)),
        |_| false,
    );
    let area = |p: &[(f32, f32)]| {
        let mut a = 0.0;
        for i in 0..p.len() {
            let (x0, y0) = p[i];
            let (x1, y1) = p[(i + 1) % p.len()];
            a += x0 * y1 - x1 * y0;
        }
        (a * 0.5).abs()
    };
    let ta: f32 = list
        .triangles()
        .iter()
        .map(|t| area(&t.v.map(|v| (v.x, v.y))))
        .sum();
    let qa: f32 = list
        .quads()
        .iter()
        .map(|q| area(&q.v.map(|v| (v.x, v.y))))
        .sum();
    assert!((ta - qa).abs() < 1.0, "{ta} vs {qa}");
    assert!((ta - 320.0 * 240.0).abs() < 2.0, "covers the screen: {ta}");
}

#[test]
fn texkey_fields() {
    let k = TexKey::new(12, 0x8000 | 300);
    assert_eq!((k.base(), k.overlay(), k.rotation()), (12, Some(300), 2));
    let k = TexKey::new(5, 0xC000);
    assert_eq!((k.overlay(), k.rotation()), (None, 0));
}

#[test]
fn near_only_mode_keeps_whole_quads() {
    use crate::render::ClipMode;
    let mine = MineGeom::new(&two_segment_level(false), None);
    let cam = cam_at(vec3(-8.0, 8.0, 1.0), vec3(1.0, -0.5, 1.0));
    let vp = Viewport::descent(320, 240);
    let mut exact = RenderList::default();
    let mut r = Renderer::new();
    r.render(&mine, &cam, &vp, 0, |_| false, &mut exact);
    let mut near = RenderList::default();
    r.clip = ClipMode::NearOnly;
    r.render(&mine, &cam, &vp, 0, |_| false, &mut near);
    let sides = |l: &RenderList| {
        let mut v: Vec<(u16, u8)> = l.faces.iter().map(|f| (f.segment, f.side)).collect();
        v.dedup();
        v
    };
    assert_eq!(sides(&exact), sides(&near), "same visible set, same order");
    // Only sides that cross the near plane are split up.
    for f in near.faces.iter().filter(|f| f.kind == FaceKind::Polygon) {
        let behind = mine
            .side_points(usize::from(f.segment), usize::from(f.side))
            .iter()
            .any(|&p| cam.to_view(p).z < vp.near);
        assert!(behind, "{f:?}");
    }
    assert!(near.stats.unclipped_quads > exact.stats.unclipped_quads);
}

// ---- Objects in the painter's order -------------------------------------------------

fn scene_render(mine: &MineGeom, cam: &Camera, objs: &crate::ObjectList, models: &crate::ModelSet) -> RenderList {
    let vp = Viewport::descent(320, 240);
    let start = mine.find_segment(cam.pos, None).expect("camera inside the mine");
    let mut list = RenderList::default();
    let scene = crate::Scene { objects: objs, models };
    Renderer::new().render_scene(mine, cam, &vp, start, |_| false, Some(scene), &mut list);
    list
}

fn model_object(pos: Vec3, segment: u16) -> crate::SceneObject {
    crate::SceneObject {
        shape: crate::Shape::Model { model: 0, tmap_override: None },
        pos,
        orient: Mat3::IDENTITY,
        segment,
        radius: 12.0,
        light: 1.0,
        level_index: 0,
        kind: 2,
    }
}

fn sprite_object(pos: Vec3, segment: u16, half: f32) -> crate::SceneObject {
    crate::SceneObject {
        shape: crate::Shape::Sprite { bitmap: 5, half_w: half, half_h: half },
        radius: half,
        ..model_object(pos, segment)
    }
}

#[test]
fn objects_follow_their_segment_in_painter_order() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let models = crate::ModelSet { models: alloc::vec![crate::model::build::sample()] };
    // A small sprite deep in segment 1, seen from segment 0 through the portal.
    let objs = crate::ObjectList::new(&mine, alloc::vec![sprite_object(vec3(0.0, 0.0, 30.0), 1, 1.0)]);
    assert_eq!(objs.touching[0], [1]);
    let list = scene_render(&mine, &cam_at(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0)), &objs, &models);
    let at = list.faces.iter().position(|f| f.object == Some(0)).expect("sprite drawn");
    assert!(list.faces[..at].iter().all(|f| f.segment == 1 && f.object.is_none()), "after segment 1's walls");
    assert!(list.faces[at + 1..].iter().all(|f| f.segment == 0), "before segment 0's walls");
    let f = &list.faces[at];
    assert_eq!((f.side, f.tex, f.kind), (crate::OBJECT_SIDE, TexKey::bitmap(5), FaceKind::Polygon));
    assert_eq!(list.face_verts(f).len(), 4, "well inside the portal: not clipped");
    assert_eq!((list.stats.objects_drawn, list.stats.object_faces), (1, 1));
    // Quads/triangles outputs carry it too.
    assert_eq!(list.triangles().iter().filter(|t| t.tex == TexKey::bitmap(5)).count(), 2);
    assert_eq!(list.quads().iter().filter(|q| q.tex == TexKey::bitmap(5)).count(), 1);
}

#[test]
fn objects_are_clipped_to_the_portal_they_are_seen_through() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let models = crate::ModelSet::default();
    // A sprite deep in segment 1 (not overlapping segment 0), seen from near the right
    // wall of segment 0, so it reaches past the portal's right edge on screen.
    let objs = crate::ObjectList::new(&mine, alloc::vec![sprite_object(vec3(0.0, 0.0, 39.0), 1, 15.0)]);
    assert_eq!(objs.touching[0], [1]);
    let cam = cam_at(vec3(8.0, 0.0, 1.0), vec3(0.0, 0.0, 1.0));
    let list = scene_render(&mine, &cam, &objs, &models);
    let vp = Viewport::descent(320, 240);
    // The portal's screen rectangle: corners (+-10, +-10, 20) seen from (8, 0, 1).
    let (x0, y0) = vp.project(vec3(-18.0, 10.0, 19.0));
    let (x1, y1) = vp.project(vec3(2.0, -10.0, 19.0));
    let (sx1, _) = vp.project(vec3(7.0, 0.0, 38.0));
    assert!(sx1 > x1 + 5.0, "the unclipped sprite would reach past the portal");
    let f = list.faces.iter().find(|f| f.object == Some(0)).expect("sprite drawn");
    for v in list.face_verts(f) {
        assert!(v.x >= x0 - 0.01 && v.x <= x1 + 0.01 && v.y >= y0 - 0.01 && v.y <= y1 + 0.01, "{v:?}");
    }
    assert_eq!(list.stats.object_faces_clipped, 1);
}

#[test]
fn object_straddling_a_portal_is_drawn_once_with_the_ancestor() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let models = crate::ModelSet { models: alloc::vec![crate::model::build::sample()] };
    // On the shared side (z = 20): overlaps both segments.
    let objs = crate::ObjectList::new(&mine, alloc::vec![model_object(vec3(0.0, 0.0, 21.0), 1)]);
    assert_eq!(objs.touching[0], [1, 0]);
    let list = scene_render(&mine, &cam_at(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0)), &objs, &models);
    // Drawn only in segment 0's visit (the ancestor), after all of segment 1.
    let segs: Vec<u16> = list.faces.iter().filter(|f| f.object.is_some()).map(|f| f.segment).collect();
    assert!(!segs.is_empty() && segs.iter().all(|&s| s == 0), "{segs:?}");
    let first = list.faces.iter().position(|f| f.object.is_some()).unwrap();
    assert!(list.faces[..first].iter().all(|f| f.segment == 1 || f.object.is_none()));
    assert_eq!(list.stats.objects_drawn, 1);
    // Models output their own polygons: the visible squares and the pentagon. Seen from
    // -z (camera at z = 2 looking +z), the -z-facing flat squares and nothing else.
    let keys: Vec<TexKey> = list.faces.iter().filter(|f| f.object.is_some()).map(|f| f.tex).collect();
    assert_eq!(keys, [TexKey::flat(7), TexKey::flat(9)]);
}

#[test]
fn objects_behind_the_camera_are_skipped() {
    let mine = MineGeom::new(&two_segment_level(false), None);
    let models = crate::ModelSet { models: alloc::vec![crate::model::build::sample()] };
    let objs = crate::ObjectList::new(&mine, alloc::vec![model_object(vec3(0.0, 0.0, 30.0), 1), sprite_object(vec3(0.0, 0.0, 3.0), 0, 1.0)]);
    // Looking away from both (camera at z = 10 facing -z sees only segment 0's back).
    let list = scene_render(&mine, &cam_at(vec3(0.0, 0.0, 10.0), vec3(0.0, 0.0, -1.0)), &objs, &models);
    // The sprite at z = 3 is in front of this camera; the model in segment 1 is not
    // visited at all.
    assert_eq!(list.stats.objects_drawn, 1);
    assert!(list.faces.iter().all(|f| f.object != Some(0)));
    let list = scene_render(&mine, &cam_at(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, -1.0)), &objs, &models);
    assert_eq!(list.stats.objects_drawn, 0, "sprite at z = 3 is behind a camera at z = 2 looking -z");
}

/// A lattice of `n`^3 open 20-unit cubes centred on the origin, every inner side a
/// connection (level 2's console room is such a lattice): one convex room cut into
/// cells. Segment index `a + n*b + n*n*c` for cell (x a, y b, z c).
fn lattice_level(n: usize) -> Level {
    let g = n + 1;
    let half = (n as i32) * 10;
    let vi = |i: usize, j: usize, k: usize| (i + g * j + g * g * k) as u16;
    let mut vertices = Vec::new();
    for k in 0..g {
        for j in 0..g {
            for i in 0..g {
                let c = |t: usize| (t as i32 * 20 - half) * F1;
                vertices.push([c(i), c(j), c(k)]);
            }
        }
    }
    let idx = |a: usize, b: usize, c: usize| (a + n * b + n * n * c) as i16;
    let mut segments = Vec::new();
    for c in 0..n {
        for b in 0..n {
            for a in 0..n {
                // Descent's corner order: 0 (+x+y), 1 (+x-y), 2 (-x-y), 3 (-x+y) at z min,
                // 4..7 the same at z max; sides 0 -x, 1 +y, 2 +x, 3 -y, 4 +z, 5 -z.
                let mut s = Segment {
                    verts: [
                        vi(a + 1, b + 1, c),
                        vi(a + 1, b, c),
                        vi(a, b, c),
                        vi(a, b + 1, c),
                        vi(a + 1, b + 1, c + 1),
                        vi(a + 1, b, c + 1),
                        vi(a, b, c + 1),
                        vi(a, b + 1, c + 1),
                    ],
                    matcen: -1,
                    ..Default::default()
                };
                s.children[0] = (a > 0).then(|| idx(a - 1, b, c));
                s.children[2] = (a + 1 < n).then(|| idx(a + 1, b, c));
                s.children[3] = (b > 0).then(|| idx(a, b - 1, c));
                s.children[1] = (b + 1 < n).then(|| idx(a, b + 1, c));
                s.children[5] = (c > 0).then(|| idx(a, b, c - 1));
                s.children[4] = (c + 1 < n).then(|| idx(a, b, c + 1));
                let si = segments.len();
                for side in 0..SIDES {
                    let sd = &mut s.sides[side];
                    sd.tmap = ((si * 6 + side) % 900) as u16;
                    sd.uvls = [(0, 0), (F1, 0), (F1, F1), (0, F1)].map(|(u, v)| Uvl { u, v, l: F1 / 2 });
                }
                segments.push(s);
            }
        }
    }
    Level {
        version: 1,
        vertices,
        segments,
        gamedata_range: 0..0,
    }
}

/// Area of the part of convex polygon `p` inside the screen rectangle `w` x `h`.
fn screen_area(p: &[(f32, f32)], w: f32, h: f32) -> f32 {
    let mut poly = p.to_vec();
    // (nx, ny, d): keep nx * x + ny * y + d >= 0
    for (nx, ny, d) in [(1.0, 0.0, 0.0), (-1.0, 0.0, w), (0.0, 1.0, 0.0), (0.0, -1.0, h)] {
        let mut out = Vec::new();
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            let (da, db) = (nx * a.0 + ny * a.1 + d, nx * b.0 + ny * b.1 + d);
            if da >= 0.0 {
                out.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
        }
        poly = out;
        if poly.len() < 3 {
            return 0.0;
        }
    }
    let mut a = 0.0;
    for i in 0..poly.len() {
        let (x0, y0) = poly[i];
        let (x1, y1) = poly[(i + 1) % poly.len()];
        a += x0 * y1 - x1 * y0;
    }
    (a * 0.5).abs()
}

fn render_with(mine: &MineGeom, cam: &Camera, mode: crate::render::ClipMode) -> RenderList {
    let vp = Viewport::descent(320, 240);
    let start = mine.find_segment(cam.pos, None).expect("camera inside the mine");
    let mut list = RenderList::default();
    let mut r = Renderer::new();
    r.clip = mode;
    r.render(mine, cam, &vp, start, |_| false, &mut list);
    list
}

/// Cameras into a 3x3x3 lattice: corner cell looking along the diagonal (every cell
/// is reached through several portals), the centre cell, along an axis, oblique.
fn lattice_cams() -> [Camera; 5] {
    [
        cam_at(vec3(-25.0, -25.0, -25.0), vec3(1.0, 1.0, 1.0)),
        cam_at(vec3(-25.0, -22.0, -28.0), vec3(1.0, 0.7, 1.3)),
        cam_at(vec3(0.0, 0.0, 0.0), vec3(0.2, 0.1, 1.0)),
        cam_at(vec3(-28.0, 5.0, -28.0), vec3(0.0, 0.0, 1.0)),
        cam_at(vec3(25.0, 25.0, -29.0), vec3(-0.6, -0.9, 0.5)),
    ]
}

#[test]
fn merged_walk_draws_every_lattice_wall_once() {
    use crate::render::ClipMode;
    use alloc::collections::BTreeMap;
    let mine = MineGeom::new(&lattice_level(3), None);
    for (ci, cam) in lattice_cams().iter().enumerate() {
        let exact = render_with(&mine, cam, ClipMode::Exact);
        let merged = render_with(&mine, cam, ClipMode::Merged);
        // Each segment walked about once (27 cells), not once per path.
        assert!(merged.stats.segment_visits <= 27, "cam {ci}: {} visits", merged.stats.segment_visits);
        // Every wall is drawn in one go: its pieces (the two triangles of a clipped
        // side) are adjacent in the list, and it shows up nowhere else.
        let mut runs: BTreeMap<(u16, u8), usize> = BTreeMap::new();
        for (i, f) in merged.faces.iter().enumerate() {
            let key = (f.segment, f.side);
            if i == 0 || (merged.faces[i - 1].segment, merged.faces[i - 1].side) != key {
                *runs.entry(key).or_default() += 1;
            }
        }
        for (key, n) in &runs {
            assert_eq!(*n, 1, "cam {ci}: wall {key:?} drawn {n} times");
            assert!(mine.segs[usize::from(key.0)].sides[usize::from(key.1)].child.is_none(), "an open side drawn");
        }
        // The same walls as the exact walk (in a convex room every outer wall facing
        // the eye inside the view is visible), which draws some of them many times.
        // (Counting walls with a pixel of area on screen: the exact walk also emits
        // degenerate slivers along portal edges.)
        let walls = |l: &RenderList| -> alloc::collections::BTreeSet<(u16, u8)> {
            let mut area: BTreeMap<(u16, u8), f32> = BTreeMap::new();
            for f in &l.faces {
                let p: Vec<(f32, f32)> = l.face_verts(f).iter().map(|v| (v.x, v.y)).collect();
                *area.entry((f.segment, f.side)).or_default() += screen_area(&p, 320.0, 240.0);
            }
            area.into_iter().filter(|&(_, a)| a >= 1.0).map(|(k, _)| k).collect()
        };
        assert_eq!(walls(&exact), walls(&merged), "cam {ci}");
        // In a convex room nothing hides anything: every wall exactly where it
        // projects, so the screen is covered once, no gaps, no overlap.
        assert_exact_coverage(&merged);
        if ci == 0 {
            assert!(exact.stats.segment_visits > 2 * merged.stats.segment_visits, "{} vs {}", exact.stats.segment_visits, merged.stats.segment_visits);
            assert!(exact.stats.faces > merged.stats.faces);
        }
    }
}

#[test]
fn merged_walk_draws_children_before_parents() {
    use crate::render::ClipMode;
    let mine = MineGeom::new(&lattice_level(3), None);
    for cam in lattice_cams() {
        let list = render_with(&mine, &cam, ClipMode::Merged);
        // Last position of each segment in the list.
        let mut pos = alloc::vec![None; mine.segs.len()];
        for (i, f) in list.faces.iter().enumerate() {
            pos[usize::from(f.segment)] = Some(i);
        }
        // A cell nearer the camera along a ray is drawn after the farther one: along
        // each axis pointing away from the camera's cell, positions decrease.
        let cell = |p: Vec3| ((p.x + 30.0) / 20.0) as usize + 3 * ((p.y + 30.0) / 20.0) as usize + 9 * ((p.z + 30.0) / 20.0) as usize;
        let home = cell(cam.pos);
        for (seg, s) in mine.segs.iter().enumerate() {
            for side in 0..SIDES {
                let Some(child) = s.sides[side].child.map(usize::from) else { continue };
                // The portal faces the eye from `seg`: `child` is behind it.
                if !mine.tri_faces(seg, side, 0, cam.pos) {
                    continue;
                }
                if let (Some(a), Some(b)) = (pos[seg], pos[child]) {
                    assert!(b < a, "home {home}: segment {child} (behind) drawn after {seg}");
                }
            }
        }
    }
}

#[test]
fn near_only_uses_the_merged_walk() {
    use crate::render::ClipMode;
    let mine = MineGeom::new(&lattice_level(3), None);
    let cam = &lattice_cams()[0];
    let list = render_with(&mine, cam, ClipMode::NearOnly);
    assert!(list.stats.segment_visits <= 27);
    assert!(list.faces.iter().all(|f| matches!(f.kind, FaceKind::Quad(_)) || list.face_verts(f).iter().any(|v| v.z < 1.0)));
}
