//! "Find vector intersection": a sphere swept along a line through the mine, like
//! Descent's `fvi`. Only the segments the sweep can reach are examined: the start
//! segment, then (depth first) every neighbour whose shared side the sphere can touch
//! and pass, so the cost depends on the local geometry, never on the level size.
//!
//! Solid sides (walls, closed doors) are tested exactly: the sphere against each
//! side's face(s), edges (capsules) and corners, giving the first contact and its
//! normal. A separate walk of the sphere's *centre* through the portals it crosses
//! gives the segment it ends in and the sides it passed (for triggers).

use ascent_render::geom::MineGeom;
use ascent_render::math::{sqrt, Vec3};

/// Scratch buffers reused across queries (no allocation after `new`).
pub struct FviScratch {
    stamp: alloc::vec::Vec<u32>,
    gen: u32,
    stack: alloc::vec::Vec<u16>,
    /// Sides (segment, side) the centre crossed in the last query, in order.
    pub crossed: alloc::vec::Vec<(u16, u8)>,
    /// Segments examined by the last query (its own segment first).
    pub visited: alloc::vec::Vec<u16>,
}

impl FviScratch {
    pub fn new(segments: usize) -> Self {
        FviScratch {
            stamp: alloc::vec![0; segments],
            gen: 0,
            stack: alloc::vec::Vec::with_capacity(64),
            crossed: alloc::vec::Vec::with_capacity(16),
            visited: alloc::vec::Vec::with_capacity(64),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitKind {
    /// Travelled the whole way.
    None,
    /// Stopped by a solid side of `seg`.
    Wall { seg: u16, side: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FviHit {
    pub kind: HitKind,
    /// Where the centre stops.
    pub pos: Vec3,
    /// Segment containing `pos`.
    pub seg: u16,
    /// Unit normal of what was hit (pointing back towards the sphere).
    pub normal: Vec3,
    /// Fraction of the move made (0..1).
    pub t: f32,
}

/// Mine + per-side passability, the static part of a query.
#[derive(Clone, Copy)]
pub struct MineView<'a> {
    pub mine: &'a MineGeom,
    /// `fly[seg * 6 + side]`: the sphere may pass this side.
    pub fly: &'a [bool],
}

/// Keeps the stopped sphere this far off the surface it hit (numerical slack).
pub(crate) const SKIN: f32 = 1.0 / 256.0;
const MAX_POLY: usize = 4;

impl MineView<'_> {
    fn passable(&self, seg: usize, side: usize) -> Option<usize> {
        let s = &self.mine.segs[seg].sides[side];
        let c = usize::from(s.child?);
        self.fly[seg * 6 + side].then_some(c)
    }

    /// Faces of a side: (vertex count, vertices, inward normal); 1 for planar sides.
    fn faces(&self, seg: usize, side: usize) -> ([[Vec3; MAX_POLY]; 2], [usize; 2], [Vec3; 2], usize) {
        let s = &self.mine.segs[seg].sides[side];
        let p = self.mine.side_points(seg, side);
        match s.split {
            ascent_render::Split::Quad => ([p, p], [4, 4], s.normals, 1),
            sp => {
                let t = sp.triangles();
                let tri = |k: usize| [p[t[k][0]], p[t[k][1]], p[t[k][2]], p[t[k][2]]];
                ([tri(0), tri(1)], [3, 3], s.normals, 2)
            }
        }
    }

    /// Sweeps a sphere of radius `rad` from `p0` (in segment `seg0`) to `p1`.
    pub fn sweep(&self, sc: &mut FviScratch, seg0: usize, p0: Vec3, p1: Vec3, rad: f32) -> FviHit {
        let d = p1 - p0;
        let len_sq = d.len_sq();
        let mut best_t = 1.0f32;
        let mut best: Option<(u16, u8, Vec3)> = None;
        sc.gen = sc.gen.wrapping_add(1);
        if sc.gen == 0 {
            sc.stamp.iter_mut().for_each(|s| *s = 0);
            sc.gen = 1;
        }
        sc.stack.clear();
        sc.visited.clear();
        if seg0 < self.mine.segs.len() {
            sc.stack.push(seg0 as u16);
            sc.stamp[seg0] = sc.gen;
        }
        while let Some(seg) = sc.stack.pop() {
            let seg = usize::from(seg);
            if sc.visited.len() < sc.visited.capacity() {
                sc.visited.push(seg as u16);
            }
            for side in 0..6 {
                let (faces, nv, normals, nf) = self.faces(seg, side);
                // Quick reject: the whole sweep stays more than `rad` inside this side.
                let mut near = false;
                for k in 0..nf {
                    let d0 = normals[k].dot(p0 - faces[k][0]);
                    let d1 = d0 + normals[k].dot(d);
                    if (if d0 < d1 { d0 } else { d1 }) <= rad + SKIN {
                        near = true;
                    }
                }
                if !near {
                    continue;
                }
                if let Some(child) = self.passable(seg, side) {
                    if sc.stamp[child] != sc.gen && self.capsule_near_side(seg, side, p0, p1, rad) {
                        sc.stamp[child] = sc.gen;
                        if sc.stack.len() < sc.stack.capacity() {
                            sc.stack.push(child as u16);
                        }
                    }
                    continue;
                }
                for k in 0..nf {
                    if let Some((t, n)) = sweep_poly(p0, d, rad, &faces[k][..nv[k]], normals[k]) {
                        if t < best_t || (best.is_none() && t <= best_t) {
                            best_t = t;
                            best = Some((seg as u16, side as u8, n));
                        }
                    }
                }
            }
        }
        // Back off a little so the next query doesn't start in contact.
        let t = if best.is_some() && len_sq > 0.0 {
            let back = SKIN / sqrt(len_sq);
            if best_t > back { best_t - back } else { 0.0 }
        } else {
            best_t
        };
        let pos = p0 + d * t;
        let seg = self.trace_centre(sc, seg0, p0, pos);
        match best {
            Some((s, side, n)) => FviHit { kind: HitKind::Wall { seg: s, side }, pos, seg, normal: n, t },
            None => FviHit { kind: HitKind::None, pos, seg, normal: Vec3::ZERO, t },
        }
    }

    /// Can a sphere moving p0 -> p1 reach side `side` of `seg` (near its polygon)?
    fn capsule_near_side(&self, seg: usize, side: usize, p0: Vec3, p1: Vec3, rad: f32) -> bool {
        let pts = self.mine.side_points(seg, side);
        let c = (pts[0] + pts[1] + pts[2] + pts[3]) * 0.25;
        let mut r2 = 0.0f32;
        for p in pts {
            let l = (p - c).len_sq();
            if l > r2 {
                r2 = l;
            }
        }
        // squared distance from c to segment p0..p1
        let d = p1 - p0;
        let dd = d.len_sq();
        let t = if dd > 0.0 { ((c - p0).dot(d) / dd).clamp(0.0, 1.0) } else { 0.0 };
        let dist2 = (p0 + d * t - c).len_sq();
        let reach = sqrt(r2) + rad + SKIN;
        dist2 <= reach * reach
    }

    /// Follows the centre from `seg0` along p0 -> p1 through passable sides; returns
    /// the segment holding `p1` and records the crossed sides in `sc.crossed`.
    pub fn trace_centre(&self, sc: &mut FviScratch, seg0: usize, p0: Vec3, p1: Vec3) -> u16 {
        sc.crossed.clear();
        let mut seg = seg0;
        let n = self.mine.segs.len();
        if seg >= n {
            return seg0 as u16;
        }
        for _ in 0..32 {
            // The side through which the line leaves `seg` first, if p1 is outside it.
            let mut exit: Option<(f32, usize)> = None;
            for side in 0..6 {
                let (faces, _, normals, nf) = self.faces(seg, side);
                for k in 0..nf {
                    let d1 = normals[k].dot(p1 - faces[k][0]);
                    if d1 >= -1e-4 {
                        continue;
                    }
                    let d0 = normals[k].dot(p0 - faces[k][0]);
                    let t = if d0 > 0.0 { d0 / (d0 - d1) } else { 0.0 };
                    if exit.map_or(true, |e| t < e.0) {
                        exit = Some((t, side));
                    }
                }
            }
            let Some((_, side)) = exit else { return seg as u16 };
            match self.passable(seg, side) {
                Some(c) => {
                    if sc.crossed.len() < sc.crossed.capacity() {
                        sc.crossed.push((seg as u16, side as u8));
                    }
                    seg = c;
                }
                None => return seg as u16,
            }
        }
        seg as u16
    }

    /// Distance of `p` inside side `side` of `seg` (min over its faces; > 0 inside).
    pub fn side_dist(&self, seg: usize, side: usize, p: Vec3) -> f32 {
        let (faces, _, normals, nf) = self.faces(seg, side);
        let mut m = f32::MAX;
        for k in 0..nf {
            let v = normals[k].dot(p - faces[k][0]);
            if v < m {
                m = v;
            }
        }
        m
    }
}

/// First contact (t in 0..1, normal) of a sphere at `p0` moving by `d` with a convex
/// polygon (vertices in Descent winding, `n` its unit normal pointing to the free
/// side). Contacts while moving away from the surface are ignored.
pub fn sweep_poly(p0: Vec3, d: Vec3, rad: f32, v: &[Vec3], n: Vec3) -> Option<(f32, Vec3)> {
    let dist0 = n.dot(p0 - v[0]);
    if dist0 < -rad {
        return None; // entirely behind the face
    }
    let dn = n.dot(d);
    if dn < 0.0 {
        if dist0 >= rad {
            let t = (dist0 - rad) / -dn;
            if t > 1.0 {
                return None;
            }
            if inside(p0 + d * t, v, n) {
                return Some((t, n));
            }
        } else if inside(p0 - n * dist0, v, n) {
            return Some((0.0, n)); // overlapping the face and pushing further in
        }
    } else if dist0 >= rad {
        return None; // never reaches the plane
    }
    // Edges and corners.
    let mut best: Option<(f32, Vec3)> = None;
    let k = v.len();
    for i in 0..k {
        let (a, b) = (v[i], v[(i + 1) % k]);
        for hit in [sweep_edge(p0, d, rad, a, b), sweep_point(p0, d, rad, a)].into_iter().flatten() {
            if best.map_or(true, |b| hit.0 < b.0) {
                best = Some(hit);
            }
        }
    }
    best
}

fn inside(q: Vec3, v: &[Vec3], n: Vec3) -> bool {
    let k = v.len();
    (0..k).all(|i| {
        let (a, b) = (v[i], v[(i + 1) % k]);
        (b - a).cross(q - a).dot(n) >= -1e-4
    })
}

fn sweep_edge(p0: Vec3, d: Vec3, rad: f32, a: Vec3, b: Vec3) -> Option<(f32, Vec3)> {
    let e = b - a;
    let l2 = e.len_sq();
    if l2 < 1e-8 {
        return None;
    }
    let il2 = 1.0 / l2;
    let m = p0 - a;
    let dp = d - e * (d.dot(e) * il2);
    let mp = m - e * (m.dot(e) * il2);
    let qa = dp.len_sq();
    let qb = 2.0 * mp.dot(dp);
    let qc = mp.len_sq() - rad * rad;
    let t = if qc <= 0.0 {
        if qb >= 0.0 {
            return None; // touching but not approaching
        }
        0.0
    } else {
        if qa < 1e-12 || qb >= 0.0 {
            return None;
        }
        let disc = qb * qb - 4.0 * qa * qc;
        if disc < 0.0 {
            return None;
        }
        let t = (-qb - sqrt(disc)) / (2.0 * qa);
        if !(0.0..=1.0).contains(&t) {
            return None;
        }
        t
    };
    let s = (m + d * t).dot(e) * il2;
    if !(0.0..=1.0).contains(&s) {
        return None;
    }
    let nrm = (mp + dp * t).normalized();
    (nrm.dot(d) < 0.0).then_some((t, nrm))
}

fn sweep_point(p0: Vec3, d: Vec3, rad: f32, v: Vec3) -> Option<(f32, Vec3)> {
    let m = p0 - v;
    let qa = d.len_sq();
    let qb = 2.0 * m.dot(d);
    let qc = m.len_sq() - rad * rad;
    if qb >= 0.0 || qa < 1e-12 {
        return None;
    }
    let t = if qc <= 0.0 {
        0.0
    } else {
        let disc = qb * qb - 4.0 * qa * qc;
        if disc < 0.0 {
            return None;
        }
        let t = (-qb - sqrt(disc)) / (2.0 * qa);
        if !(0.0..=1.0).contains(&t) {
            return None;
        }
        t
    };
    Some((t, (m + d * t).normalized()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascent_render::math::vec3;

    fn square() -> [Vec3; 4] {
        // z = 0 plane, normal +z, Descent winding (b-a) x (c-b) = +z
        [vec3(-1.0, -1.0, 0.0), vec3(1.0, -1.0, 0.0), vec3(1.0, 1.0, 0.0), vec3(-1.0, 1.0, 0.0)]
    }

    #[test]
    fn face_edge_corner() {
        let v = square();
        let n = vec3(0.0, 0.0, 1.0);
        // straight on
        let (t, nn) = sweep_poly(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, -2.0), 0.5, &v, n).unwrap();
        assert!((t - 0.75).abs() < 1e-5 && nn == n);
        // moving away / parallel: nothing
        assert!(sweep_poly(vec3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 2.0), 0.5, &v, n).is_none());
        assert!(sweep_poly(vec3(0.0, 0.0, 0.5), vec3(0.5, 0.0, 0.0), 0.5, &v, n).is_none());
        // past the edge at x = 1: hits the edge capsule
        let (t, nn) = sweep_poly(vec3(1.3, 0.0, 2.0), vec3(0.0, 0.0, -2.0), 0.5, &v, n).unwrap();
        let z = 2.0 - 2.0 * t; // centre height at contact: (0.3, z) at distance 0.5 from the edge
        assert!((0.09 + z * z - 0.25).abs() < 1e-4, "{t}");
        assert!(nn.x > 0.0 && nn.z > 0.0);
        // missing entirely
        assert!(sweep_poly(vec3(2.0, 0.0, 2.0), vec3(0.0, 0.0, -2.0), 0.5, &v, n).is_none());
        // a corner
        assert!(sweep_poly(vec3(1.2, 1.2, 1.0), vec3(-0.0, 0.0, -2.0), 0.5, &v, n).is_some());
    }
}
