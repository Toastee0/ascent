//! Render-ready mine geometry: the parsed `Level` (16.16 fixed) converted once to f32,
//! with per-side texture keys, uv/light, triangulation and normals precomputed.

use alloc::vec::Vec;

use ascent_formats::gamedata::{wall_type, Wall};
use ascent_formats::level::{Level, EXIT, SIDES, SIDE_TO_VERTS};

use crate::math::{fix_to_f32, Vec3};
use crate::TexKey;

/// How a side's quad is split. Descent keeps planar sides as quads; a non-planar side
/// is split along the diagonal that makes it fold *away* from the segment interior
/// (gameseg.c `add_side_as_2_triangles`: `dot(normal(v0,v1,v2), v3 - v1) >= 0` picks 0-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Split {
    #[default]
    Quad,
    /// Triangles (0,1,2) and (0,2,3).
    Tri02,
    /// Triangles (0,1,3) and (1,2,3).
    Tri13,
}

impl Split {
    /// The two triangles of the side (corner indices 0..4). For `Quad` it is the 0-2
    /// split, which is what a triangle-only backend should draw for a planar side.
    pub const fn triangles(self) -> [[usize; 3]; 2] {
        match self {
            Split::Quad | Split::Tri02 => [[0, 1, 2], [0, 2, 3]],
            Split::Tri13 => [[0, 1, 3], [1, 2, 3]],
        }
    }
}

/// Descent's `PLANE_DIST_TOLERANCE` (250 in 16.16 fixed).
pub const PLANE_DIST_TOLERANCE: f32 = 250.0 / 65536.0;

#[derive(Debug, Clone, Default)]
pub struct SideGeom {
    /// Vertex indices into `MineGeom::verts`, in Descent's side winding.
    pub verts: [u16; 4],
    /// Per-corner (u, v, light). u, v: 1.0 = one texture repeat. Light: 0..1 (clamped).
    pub uvl: [[f32; 3]; 4],
    pub tex: TexKey,
    /// The side has a visible surface (solid wall, door, grate, ...).
    pub draw: bool,
    /// Neighbouring segment, if the side is a connection (exits excluded).
    pub child: Option<u16>,
    /// Wall type (see `ascent_formats::gamedata::wall_type`), if the side has a wall.
    pub wall_type: Option<u8>,
    pub split: Split,
    /// Inward-pointing unit normals of the side's two triangles (equal for `Quad`).
    pub normals: [Vec3; 2],
}

#[derive(Debug, Clone, Default)]
pub struct SegGeom {
    pub sides: [SideGeom; SIDES],
    pub center: Vec3,
    /// Segment static light (0..1), used by Descent for objects, not for walls.
    pub static_light: f32,
}

pub struct MineGeom {
    pub verts: Vec<Vec3>,
    pub segs: Vec<SegGeom>,
}

fn clamp01(x: f32) -> f32 {
    #[allow(clippy::manual_clamp)] // f32::clamp would also do; this avoids its NaN assert path
    if x < 0.0 {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

impl MineGeom {
    /// Build from a parsed level. `walls` is the level's wall table
    /// (`GameData::walls`); without it every wall side is treated as drawn.
    pub fn new(level: &Level, walls: Option<&[Wall]>) -> Self {
        let verts: Vec<Vec3> = level.vertices.iter().map(|&v| Vec3::from_fix(v)).collect();
        let mut segs = Vec::with_capacity(level.segments.len());
        for seg in &level.segments {
            let mut g = SegGeom {
                static_light: clamp01(fix_to_f32(seg.static_light)),
                ..Default::default()
            };
            let mut c = Vec3::ZERO;
            for &v in &seg.verts {
                c = c + verts[usize::from(v)];
            }
            g.center = c.scale(1.0 / 8.0);
            for side in 0..SIDES {
                let sd = &seg.sides[side];
                let s = &mut g.sides[side];
                s.verts = SIDE_TO_VERTS[side].map(|i| seg.verts[i]);
                s.child = match seg.children[side] {
                    Some(c) if c != EXIT && c >= 0 => Some(c as u16),
                    _ => None,
                };
                s.wall_type = sd.wall.map(|w| {
                    walls
                        .and_then(|t| t.get(usize::from(w)))
                        .map_or(wall_type::CLOSED, |w| w.kind)
                });
                s.draw = seg.side_is_rendered(side) && s.wall_type != Some(wall_type::OPEN);
                if seg.side_is_rendered(side) {
                    s.tex = TexKey::new(sd.tmap, sd.tmap2);
                    s.uvl = sd
                        .uvls
                        .map(|t| [fix_to_f32(t.u), fix_to_f32(t.v), clamp01(fix_to_f32(t.l))]);
                }
                let p = s.verts.map(|i| verts[usize::from(i)]);
                let (split, normals) = triangulate(p);
                s.split = split;
                s.normals = normals;
            }
            segs.push(g);
        }
        Self { verts, segs }
    }

    pub fn side_points(&self, seg: usize, side: usize) -> [Vec3; 4] {
        self.segs[seg].sides[side]
            .verts
            .map(|i| self.verts[usize::from(i)])
    }

    /// Centre of a side (average of its corners).
    pub fn side_center(&self, seg: usize, side: usize) -> Vec3 {
        let p = self.side_points(seg, side);
        (p[0] + p[1] + p[2] + p[3]).scale(0.25)
    }

    /// True if `p` is inside segment `seg` (within `eps` world units of its sides).
    pub fn contains(&self, seg: usize, p: Vec3, eps: f32) -> bool {
        (0..SIDES).all(|side| {
            let s = &self.segs[seg].sides[side];
            let pts = self.side_points(seg, side);
            (0..2).all(|t| s.normals[t].dot(p - pts[s.split.triangles()[t][0]]) >= -eps)
        })
    }

    /// Segment containing `p`, trying `hint` and its neighbours first.
    pub fn find_segment(&self, p: Vec3, hint: Option<usize>) -> Option<usize> {
        if let Some(h) = hint.filter(|&h| h < self.segs.len()) {
            if self.contains(h, p, 1e-3) {
                return Some(h);
            }
            for s in &self.segs[h].sides {
                if let Some(c) = s.child.map(usize::from) {
                    if self.contains(c, p, 1e-3) {
                        return Some(c);
                    }
                }
            }
        }
        (0..self.segs.len()).find(|&s| self.contains(s, p, 1e-3))
    }

    /// `true` if the viewer at `eye` sees the inner face of triangle `tri` (0 or 1) of a side.
    pub fn tri_faces(&self, seg: usize, side: usize, tri: usize, eye: Vec3) -> bool {
        let s = &self.segs[seg].sides[side];
        let corner = s.split.triangles()[tri][0];
        s.normals[tri].dot(eye - self.verts[usize::from(s.verts[corner])]) >= 0.0
    }
}

/// Unit normal of triangle (a, b, c) in Descent's winding; points into the segment.
fn tri_normal(a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    (b - a).cross(c - b).normalized()
}

/// Descent's planarity test and diagonal choice for one side.
pub fn triangulate(p: [Vec3; 4]) -> (Split, [Vec3; 2]) {
    let n012 = tri_normal(p[0], p[1], p[2]);
    let dist3 = n012.dot(p[3] - p[0]);
    if dist3.abs() <= PLANE_DIST_TOLERANCE {
        // Planar: one normal, averaged over both halves for robustness.
        let n = (n012 + tri_normal(p[0], p[2], p[3])).normalized();
        return (Split::Quad, [n, n]);
    }
    if n012.dot(p[3] - p[1]) >= 0.0 {
        (Split::Tri02, [n012, tri_normal(p[0], p[2], p[3])])
    } else {
        (
            Split::Tri13,
            [tri_normal(p[0], p[1], p[3]), tri_normal(p[1], p[2], p[3])],
        )
    }
}
