//! View setup, portal traversal and clipping: mine + camera -> `RenderList`.
//!
//! Visibility works like a classic portal renderer. Starting in the camera's segment
//! with a frustum covering the screen, each open side (a child connection, or a wall
//! whose texture has see-through pixels) that faces the eye is clipped against the
//! current frustum; the clipped portal polygon's convex hull (as seen from the eye)
//! defines a narrower frustum (planes through the eye and each hull edge) for the child.
//!
//! The default walk (`ClipMode::Merged`, `Renderer::walk_merged`) is Descent's
//! `build_segment_list` with those hulls for its screen rectangles: breadth first, each
//! segment once per frame, a segment seen through several portals getting the hull of
//! all of them; its faces are clipped once to that window and drawn children before
//! parents (back to front), so painter's order needs no Z-buffer, including see-through
//! walls (grates, doors with windows), which come after what is behind them.
//! `ClipMode::Exact` is the older depth-first walk that clips to each path's own
//! frustum (no overdraw at all, but a lattice of open cubes is walked once per path).

use alloc::vec::Vec;
use core::mem::MaybeUninit;

use crate::geom::{MineGeom, Split};
use crate::math::{vec3, Mat3, Vec3};
use crate::model::{object_xform, Interpreter, ModelSet};
use crate::objects::{ObjectList, Shape};
use crate::TexKey;

/// Viewer position and orientation (rows right/up/forward, like Descent's `orient`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub pos: Vec3,
    pub orient: Mat3,
}

impl Camera {
    pub fn to_view(&self, p: Vec3) -> Vec3 {
        self.orient.transform(p - self.pos)
    }
}

/// Descent's default `Render_zoom` (0x9000): the vertical half-FOV tangent.
pub const DESCENT_ZOOM: f32 = 0.5625;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    /// Projection centre in pixels.
    pub cx: f32,
    pub cy: f32,
    /// Focal lengths in pixels: `sx = cx + fx * x / z`, `sy = cy - fy * y / z`.
    pub fx: f32,
    pub fy: f32,
    /// Near clip distance in world units.
    pub near: f32,
}

impl Viewport {
    /// Descent's projection for a `width x height` target with square pixels on a 4:3
    /// display: vertical half-FOV tangent 0.5625 (about 59 x 74 degrees at 4:3).
    pub fn descent(width: u32, height: u32) -> Self {
        let (w, h) = (width as f32, height as f32);
        let f = h * 0.5 / DESCENT_ZOOM;
        Self {
            width: w,
            height: h,
            cx: w * 0.5,
            cy: h * 0.5,
            fx: f,
            fy: f,
            near: 0.05,
        }
    }

    pub fn project(&self, p: Vec3) -> (f32, f32) {
        let iz = 1.0 / p.z;
        (self.cx + self.fx * p.x * iz, self.cy - self.fy * p.y * iz)
    }

    /// The four screen-edge planes (through the eye, normals pointing inwards).
    fn edge_planes(&self) -> [Vec3; 4] {
        [
            vec3(self.fx, 0.0, self.cx),
            vec3(-self.fx, 0.0, self.width - self.cx),
            vec3(0.0, -self.fy, self.cy),
            vec3(0.0, self.fy, self.height - self.cy),
        ]
    }
}

/// A projected vertex. `x, y` in pixels (top-left origin, y down), `z` view depth,
/// `inv_z = 1/z` for perspective-correct interpolation (interpolate `u*inv_z`,
/// `v*inv_z`, `inv_z` linearly in screen space). `u, v`: 1.0 = one texture repeat
/// (64 texels). `light`: 0 (black) .. 1 (full bright).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScreenVertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub inv_z: f32,
    pub u: f32,
    pub v: f32,
    pub light: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaceKind {
    /// The side's 4 corners, unclipped, in Descent's winding. Draw as one quad (NV1),
    /// or as two triangles using `Split::triangles`.
    Quad(Split),
    /// A convex polygon (3+ vertices, fan-triangulable) clipped to the visible area.
    Polygon,
}

/// One drawable face, in back-to-front order within `RenderList::faces`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub tex: TexKey,
    pub segment: u16,
    pub side: u8,
    pub kind: FaceKind,
    /// The side is a portal drawn over what is behind it (texture has transparency).
    /// For objects: the texture has transparent texels (sprites); draw colour-keyed.
    pub see_through: bool,
    /// The object (index into `ObjectList::objects`) this polygon belongs to; `None`
    /// for walls. Object faces have `side == OBJECT_SIDE`.
    pub object: Option<u16>,
    first: u32,
    count: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triangle {
    pub v: [ScreenVertex; 3],
    pub tex: TexKey,
    pub see_through: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    /// Corners in order around the quad. A clipped remainder triangle repeats its last vertex.
    pub v: [ScreenVertex; 4],
    pub tex: TexKey,
    pub see_through: bool,
}

/// `Face::side` of object polygons.
pub const OBJECT_SIDE: u8 = 0xFF;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub segment_visits: u32,
    pub portals_passed: u32,
    /// All faces, walls and objects.
    pub faces: u32,
    pub unclipped_quads: u32,
    /// Object draws (an object seen through two portals counts twice).
    pub objects_drawn: u32,
    /// Faces from objects (included in `faces`).
    pub object_faces: u32,
    /// Object polygons sent through frustum clipping (the object's bounding sphere
    /// crossed a frustum plane), including ones clipped away entirely.
    pub object_faces_clipped: u32,
    /// Wall faces sliced into depth bands (`Renderer::depth_bands`); each band counts
    /// in `faces`.
    pub banded_faces: u32,
}

/// The renderer's output: faces in painter's (back-to-front) order.
#[derive(Default)]
pub struct RenderList {
    pub verts: Vec<ScreenVertex>,
    pub faces: Vec<Face>,
    pub stats: Stats,
}

impl RenderList {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.faces.clear();
        self.stats = Stats::default();
    }

    pub fn face_verts(&self, f: &Face) -> &[ScreenVertex] {
        &self.verts[f.first as usize..f.first as usize + usize::from(f.count)]
    }

    /// Appends a face built outside the portal traversal (the end-level terrain,
    /// satellite and models, `terrain.rs`), drawn after everything already in the list.
    /// `verts` are projected and clipped already (3..=255 of them, else nothing is added).
    #[allow(clippy::too_many_arguments)]
    pub fn push_face(&mut self, verts: &[ScreenVertex], tex: TexKey, kind: FaceKind, see_through: bool, segment: u16, side: u8, object: Option<u16>) {
        if verts.len() < 3 || verts.len() > 255 {
            return;
        }
        let first = self.verts.len() as u32;
        self.verts.extend_from_slice(verts);
        self.faces.push(Face { tex, segment, side, kind, see_through, object, first, count: verts.len() as u8 });
        self.stats.faces += 1;
    }

    /// All faces as triangles, back to front. Quads are split along Descent's diagonal,
    /// polygons fanned from their first vertex.
    pub fn for_each_triangle(&self, mut f: impl FnMut(Triangle)) {
        for face in &self.faces {
            let v = self.face_verts(face);
            let mk = |a: usize, b: usize, c: usize| Triangle {
                v: [v[a], v[b], v[c]],
                tex: face.tex,
                see_through: face.see_through,
            };
            match face.kind {
                FaceKind::Quad(split) => {
                    for [a, b, c] in split.triangles() {
                        f(mk(a, b, c));
                    }
                }
                FaceKind::Polygon => {
                    for i in 1..v.len() - 1 {
                        f(mk(0, i, i + 1));
                    }
                }
            }
        }
    }

    pub fn triangles(&self) -> Vec<Triangle> {
        let mut out = Vec::new();
        self.for_each_triangle(|t| out.push(t));
        out
    }

    /// All faces as quads, back to front. Unclipped sides keep their 4 real corners
    /// (what the NV1's quad primitives want); clipped polygons are fanned into quads.
    pub fn for_each_quad(&self, mut f: impl FnMut(Quad)) {
        for face in &self.faces {
            let v = self.face_verts(face);
            let mk = |a: usize, b: usize, c: usize, d: usize| Quad {
                v: [v[a], v[b], v[c], v[d]],
                tex: face.tex,
                see_through: face.see_through,
            };
            let n = v.len();
            let mut i = 1;
            while i + 2 < n {
                f(mk(0, i, i + 1, i + 2));
                i += 2;
            }
            if i + 1 < n {
                f(mk(0, i, i + 1, i + 1));
            }
        }
    }

    pub fn quads(&self) -> Vec<Quad> {
        let mut out = Vec::new();
        self.for_each_quad(|q| out.push(q));
        out
    }
}

/// Vertex in view space with its attributes, as used during clipping.
#[derive(Debug, Clone, Copy, Default)]
struct ClipVert {
    p: Vec3,
    u: f32,
    v: f32,
    l: f32,
}

impl ClipVert {
    fn lerp(&self, o: &ClipVert, t: f32) -> ClipVert {
        ClipVert {
            p: self.p.lerp(o.p, t),
            u: self.u + (o.u - self.u) * t,
            v: self.v + (o.v - self.v) * t,
            l: self.l + (o.l - self.l) * t,
        }
    }
}

/// Model polygons have up to 25 vertices and each clip plane can add one.
const MAX_POLY: usize = 48;
/// Portal frusta get at most this many planes; extra edges are dropped (conservative).
const MAX_FRUSTUM: usize = 16;

/// A polygon being clipped. Its storage is left uninitialised (only `v[..n]` is ever
/// read): zero-filling 1.2 KB per polygon, several times per clipped face, was most of
/// the visibility pass's time on a P166.
#[derive(Clone, Copy)]
struct Poly {
    v: [MaybeUninit<ClipVert>; MAX_POLY],
    n: usize,
}

/// The convex hull, as seen from the eye (projected onto z = 1), of view-space
/// points in front of it; written to `out` in order around the hull. Returns the count.
fn view_hull(pts: &[ClipVert], out: &mut [Vec3; MAX_POLY]) -> usize {
    let n = pts.len().min(MAX_POLY);
    let mut idx = [0usize; MAX_POLY];
    let mut proj = [(0.0f32, 0.0f32); MAX_POLY];
    for i in 0..n {
        let p = pts[i].p;
        let iz = 1.0 / p.z.max(1e-6);
        proj[i] = (p.x * iz, p.y * iz);
        idx[i] = i;
    }
    let idx = &mut idx[..n];
    // insertion sort by (x, y): n is small
    for i in 1..n {
        let mut j = i;
        while j > 0 && (proj[idx[j]].0, proj[idx[j]].1) < (proj[idx[j - 1]].0, proj[idx[j - 1]].1) {
            idx.swap(j, j - 1);
            j -= 1;
        }
    }
    let cross = |o: usize, a: usize, b: usize| {
        let (o, a, b) = (proj[o], proj[a], proj[b]);
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    // Andrew's monotone chain
    let mut h = [0usize; 2 * MAX_POLY];
    let mut k = 0;
    for &i in idx.iter() {
        while k >= 2 && cross(h[k - 2], h[k - 1], i) <= 0.0 {
            k -= 1;
        }
        h[k] = i;
        k += 1;
    }
    let lower = k + 1;
    for &i in idx.iter().rev().skip(1) {
        while k >= lower && cross(h[k - 2], h[k - 1], i) <= 0.0 {
            k -= 1;
        }
        h[k] = i;
        k += 1;
    }
    let m = if n < 3 { n } else { (k - 1).min(MAX_POLY) };
    for i in 0..m {
        out[i] = pts[h[i]].p;
    }
    m
}

impl Poly {
    fn new() -> Self {
        Poly {
            v: [MaybeUninit::uninit(); MAX_POLY],
            n: 0,
        }
    }
    fn push(&mut self, v: ClipVert) {
        if self.n < MAX_POLY {
            self.v[self.n] = MaybeUninit::new(v);
            self.n += 1;
        }
    }
    fn verts(&self) -> &[ClipVert] {
        // SAFETY: v[..n] were written by `push`; MaybeUninit<T> has T's layout.
        unsafe { core::slice::from_raw_parts(self.v.as_ptr().cast::<ClipVert>(), self.n) }
    }
    /// Replaces the contents with `src` (copying only its vertices).
    fn set(&mut self, src: &Poly) {
        self.n = 0;
        for &v in src.verts() {
            self.push(v);
        }
    }
}

/// A plane `n . p + d >= 0` (inside).
#[derive(Debug, Clone, Copy)]
struct Plane {
    n: Vec3,
    d: f32,
}

impl Plane {
    fn dist(&self, p: Vec3) -> f32 {
        self.n.dot(p) + self.d
    }
}

/// Sutherland-Hodgman, in place: clip a convex polygon to the inside of `pl`. One wholly
/// inside (the usual case) is left untouched, one wholly outside emptied.
fn clip_in_place(p: &mut Poly, pl: &Plane) {
    let n = p.n;
    let mut d = [0.0f32; MAX_POLY];
    let mut inside = 0;
    for (i, v) in p.verts().iter().enumerate() {
        d[i] = pl.dist(v.p);
        inside += usize::from(d[i] >= 0.0);
    }
    if inside == n {
        return;
    }
    if inside == 0 {
        p.n = 0;
        return;
    }
    let mut out = Poly::new();
    let src = p.verts();
    let (mut prev, mut dp) = (src[n - 1], d[n - 1]);
    for (&cur, &dc) in src.iter().zip(&d[..n]) {
        if dc >= 0.0 {
            if dp < 0.0 {
                out.push(prev.lerp(&cur, dp / (dp - dc)));
            }
            out.push(cur);
        } else if dp >= 0.0 {
            out.push(prev.lerp(&cur, dp / (dp - dc)));
        }
        prev = cur;
        dp = dc;
    }
    p.set(&out);
}

/// `src` clipped to the inside of `pl`.
fn clip_poly(src: &Poly, pl: &Plane) -> Poly {
    let mut out = Poly::new();
    out.set(src);
    clip_in_place(&mut out, pl);
    out
}

/// How the portal walk runs and how faces are clipped once a segment is found visible.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClipMode {
    /// Each segment is visited once per frame with one merged window (see
    /// `Renderer::walk_merged`), like Descent's `build_segment_list`, and its faces are
    /// clipped once to that window. The window is the convex hull (as seen from the eye)
    /// of every portal opening the segment is seen through, so it can be larger than the
    /// union of the openings: a face may then be drawn where something nearer covers it,
    /// which the painter's order paints over (see `walk_merged` for when it can't).
    #[default]
    Merged,
    /// Depth-first walk that re-enters a segment once per path to it, clipping every
    /// face to the exact portal frustum of that path: no overdraw, no overlap, painter's
    /// order trivially right, but a lattice of open cubes (level 2's console room) is
    /// visited once per path and its walls drawn many times as slivers.
    Exact,
    /// The merged walk, but faces are clipped to the near plane only, so whole sides
    /// stay quads (fewer, bigger primitives for the NV1). Relies on the back-to-front
    /// order plus a screen clip rectangle; like Descent's own renderer it can overdraw
    /// and, rarely, let a far face show over a neighbouring portal.
    NearOnly,
}

/// A merged window: the convex hull of points on the z = 1 plane of view space (x/z,
/// y/z), counter-clockwise (x right, y up).
const HULL_MAX: usize = 24;
/// Hull edges shorter than this (z = 1 units) make no clip plane (`push_hull_planes`).
const HULL_MIN_EDGE: f32 = 5e-4;

#[derive(Clone, Copy)]
struct Hull {
    n: usize,
    p: [(f32, f32); HULL_MAX],
}

impl Hull {
    const EMPTY: Hull = Hull { n: 0, p: [(0.0, 0.0); HULL_MAX] };

    fn pts(&self) -> &[(f32, f32)] {
        &self.p[..self.n]
    }

    /// Whether every point of `o` is inside (or within `eps` of) this hull.
    fn contains(&self, o: &Hull) -> bool {
        const EPS: f32 = 1e-6;
        let h = self.pts();
        o.pts().iter().all(|&(x, y)| {
            (0..h.len()).all(|i| {
                let a = h[i];
                let b = h[(i + 1) % h.len()];
                let (ex, ey) = (b.0 - a.0, b.1 - a.1);
                let c = ex * (y - a.1) - ey * (x - a.0);
                c >= 0.0 || c * c <= EPS * EPS * (ex * ex + ey * ey)
            })
        })
    }

    /// The convex hull of `pts` (any order, any count), at most `HULL_MAX` vertices: a
    /// hull with more is grown (never shrunk) until it fits.
    fn of(pts: &mut [(f32, f32)]) -> Hull {
        pts.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
        let cross = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
        let mut h = [(0.0f32, 0.0f32); 2 * HULL_MAX * 4 + 2];
        let n = pts.len().min(h.len() / 2 - 1);
        let pts = &pts[..n];
        let mut k = 0;
        for &p in pts {
            while k >= 2 && cross(h[k - 2], h[k - 1], p) <= 0.0 {
                k -= 1;
            }
            h[k] = p;
            k += 1;
        }
        let lower = k + 1;
        for &p in pts.iter().rev().skip(1) {
            while k >= lower && cross(h[k - 2], h[k - 1], p) <= 0.0 {
                k -= 1;
            }
            h[k] = p;
            k += 1;
        }
        let mut m = if n < 3 { 0 } else { k - 1 };
        // Too many corners: replace an edge by the meeting point of its neighbours'
        // extensions (adds a sliver triangle), the smallest such sliver first.
        while m > HULL_MAX {
            let mut best: Option<(f32, usize, (f32, f32))> = None;
            for i in 0..m {
                let p0 = h[(i + m - 1) % m];
                let p1 = h[i];
                let p2 = h[(i + 1) % m];
                let p3 = h[(i + 2) % m];
                let d1 = (p1.0 - p0.0, p1.1 - p0.1);
                let d2 = (p3.0 - p2.0, p3.1 - p2.1);
                let den = d1.0 * d2.1 - d1.1 * d2.0;
                if den <= 1e-12 {
                    continue; // the neighbours don't converge outside this edge
                }
                // p1 + t d1 = p2 + s d2
                let t = ((p2.0 - p1.0) * d2.1 - (p2.1 - p1.1) * d2.0) / den;
                if t < 0.0 {
                    continue;
                }
                let x = (p1.0 + t * d1.0, p1.1 + t * d1.1);
                let area = cross(p1, x, p2).abs();
                if best.is_none_or(|b| area < b.0) {
                    best = Some((area, i, x));
                }
            }
            let Some((_, i, x)) = best else {
                // No edge can go (can't happen for a convex polygon with > 4 corners):
                // fall back to the bounding box.
                let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for &(x, y) in &h[..m] {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
                h[..4].copy_from_slice(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)]);
                m = 4;
                break;
            };
            // Corners i and i+1 become x.
            if i + 1 < m {
                h[i] = x;
                h.copy_within(i + 2..m, i + 1);
            } else {
                // the edge from the last corner to the first
                h[0] = x;
                // drop the last
            }
            m -= 1;
        }
        let mut out = Hull::EMPTY;
        out.n = m;
        out.p[..m].copy_from_slice(&h[..m]);
        out
    }

    /// The hull of this one and `o`.
    fn merged(&self, o: &Hull) -> Hull {
        let mut buf = [(0.0f32, 0.0f32); 2 * HULL_MAX];
        buf[..self.n].copy_from_slice(self.pts());
        buf[self.n..self.n + o.n].copy_from_slice(o.pts());
        Hull::of(&mut buf[..self.n + o.n])
    }
}

/// One segment in the merged walk.
#[derive(Clone, Copy)]
struct Window {
    seg: u16,
    /// Breadth-first depth: portals from the camera's segment on the shortest path.
    depth: u16,
    /// Times its portals were walked (a window that grows after that is walked again).
    expansions: u8,
    queued: bool,
    hull: Hull,
}

/// Reusable per-frame state (keeps allocations across frames).
#[derive(Default)]
pub struct Renderer {
    pub clip: ClipMode,
    view: Vec<Vec3>,
    planes: Vec<Plane>,
    on_path: Vec<bool>,
    /// Hard caps for degenerate data.
    pub max_depth: u32,
    pub max_visits: u32,
    /// Switch a model to its simpler version beyond `n * scale * radius` (Descent's
    /// `Simple_model_threshhold_scale`, 50). 0 disables level of detail.
    pub model_lod_scale: f32,
    /// Slice wall polygons into bands of view depth whose far/near ratio is at most
    /// this (0 or <= 1: off). Hardware without true perspective correction (the NV1:
    /// its HAL turns each triangle into a quadratic patch) bends texture lines across a
    /// primitive that spans a large depth range, e.g. a floor running from under the
    /// camera into the distance; small depth ratios keep that error invisible.
    pub depth_bands: f32,
    /// At most this many bands per face (the ratio grows to fit).
    pub max_bands: u32,
    interp: Interpreter,
    obj_order: Vec<(f32, u16)>,
    /// Extra light per mine vertex this frame (explosions, shots, flares: the engine's
    /// `dynamic_light`), added to the static light; empty = none.
    pub dynamic_light: Vec<f32>,
    /// Descent's headlight (`Beam_brightness`, 0.5): light near the viewer, more on faces
    /// turned towards it (`compute_headlight_light`). 0 = off.
    pub headlight: f32,
    /// Segments drawn in the last frame, each once (for the next frame's dynamic light).
    visited: Vec<u16>,
    visit_stamp: Vec<u32>,
    frame: u32,
    /// Merged walk: a segment whose window grows after its portals were walked has them
    /// walked again, up to this many times in all (then the growth only widens its own
    /// faces' clip, not what is seen through it).
    pub max_expansions: u8,
    windows: Vec<Window>,
    /// Segment -> index into `windows` (u32::MAX: not reached this frame).
    window_of: Vec<u32>,
    queue: Vec<u32>,
    /// (child window, parent window): the child is seen through a portal of the parent.
    edges: Vec<(u32, u32)>,
    edge_start: Vec<u32>,
    pending: Vec<u32>,
    /// Window indices in drawing order, and each window's place in it.
    order: Vec<u32>,
    draw_pos: Vec<u32>,
}

/// Run-time state of the mine's walls as the renderer sees it: per side, a texture
/// override (a door's current animation frame) and whether a normally drawn side is
/// switched off (an illusory wall turned off, a blasted wall). The game updates it as
/// doors move; `None` / an empty view draws the static level. Indexed `seg * 6 + side`.
#[derive(Debug, Clone, Default)]
pub struct WallView {
    sides: Vec<SideView>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SideView {
    /// Draw with this texture instead of the level's.
    pub tex: Option<TexKey>,
    /// Don't draw the side (and see / pass through it if it is a connection).
    pub hidden: bool,
}

impl WallView {
    /// A view of `segments` segments with no overrides.
    pub fn new(segments: usize) -> Self {
        Self { sides: alloc::vec![SideView::default(); segments * 6] }
    }
    pub fn get(&self, seg: usize, side: usize) -> SideView {
        self.sides.get(seg * 6 + side).copied().unwrap_or_default()
    }
    pub fn set(&mut self, seg: usize, side: usize, v: SideView) {
        if let Some(s) = self.sides.get_mut(seg * 6 + side) {
            *s = v;
        }
    }
    /// Removes every override (back to the static level).
    pub fn clear(&mut self) {
        self.sides.iter_mut().for_each(|s| *s = SideView::default());
    }
}

/// Objects to draw with the mine: their placements and the models they use.
#[derive(Clone, Copy)]
pub struct Scene<'a> {
    pub objects: &'a ObjectList,
    pub models: &'a ModelSet,
}

struct Frame<'a, F> {
    mine: &'a MineGeom,
    vp: &'a Viewport,
    cam: &'a Camera,
    eye: Vec3,
    see_through: F,
    scene: Option<Scene<'a>>,
    walls: Option<&'a WallView>,
}

impl<F> Frame<'_, F> {
    /// (drawn, texture) of a side, after the wall view's overrides.
    fn side_state(&self, seg: usize, side: usize) -> (bool, TexKey) {
        let s = &self.mine.segs[seg].sides[side];
        match self.walls {
            Some(w) => {
                let v = w.get(seg, side);
                (s.draw && !v.hidden, v.tex.unwrap_or(s.tex))
            }
            None => (s.draw, s.tex),
        }
    }
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            max_depth: 200,
            max_visits: 8192,
            model_lod_scale: 50.0,
            // Off: on the NV1 the bend comes from the 2.30 HAL mapping each triangle as a
            // quad with a collapsed corner, and banding only multiplies the kinks.
            depth_bands: 0.0,
            max_bands: 12,
            headlight: 0.5,
            max_expansions: 4,
            ..Default::default()
        }
    }

    /// Segments drawn in the last frame.
    pub fn visited(&self) -> &[u16] {
        &self.visited
    }

    /// `compute_headlight_light` at view-space point `p` (`MAX_DIST` 64 units) on a face
    /// whose `face_light` is how squarely it faces the viewer.
    fn headlight_at(&self, p: Vec3, face_light: f32) -> f32 {
        if self.headlight <= 0.0 || p.len_sq() >= 64.0 * 64.0 {
            return 0.0;
        }
        let d = p.len();
        self.headlight * (64.0 - d) / 32.0 * (0.25 + face_light.max(0.0) / 2.0)
    }

    /// Render the mine as seen by `cam` from inside segment `start` (see
    /// `MineGeom::find_segment`). `see_through(key)` says whether a composed texture has
    /// transparent texels: such walls are drawn *and* looked through.
    pub fn render(
        &mut self,
        mine: &MineGeom,
        cam: &Camera,
        vp: &Viewport,
        start: usize,
        see_through: impl FnMut(TexKey) -> bool,
        out: &mut RenderList,
    ) {
        self.render_scene(mine, cam, vp, start, see_through, None, out);
    }

    /// `render` plus the scene's objects, inserted into the painter's order: after the
    /// faces of each visited segment they overlap, sorted far to near, clipped to that
    /// segment's portal frustum (skipped when an overlapped segment is an ancestor in
    /// the traversal, which draws them later with a wider frustum; in the merged walk,
    /// drawn once, after the last-drawn segment they overlap, clipped to the hull of the
    /// windows of all the drawn segments they overlap). Object faces have
    /// `Face::object` set and textures `TexKey::bitmap` / `TexKey::flat` (or a wall
    /// texture for a tmap override); `see_through` is also asked about those keys.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene(
        &mut self,
        mine: &MineGeom,
        cam: &Camera,
        vp: &Viewport,
        start: usize,
        see_through: impl FnMut(TexKey) -> bool,
        scene: Option<Scene<'_>>,
        out: &mut RenderList,
    ) {
        self.render_dynamic(mine, cam, vp, start, see_through, scene, None, out);
    }

    /// `render_scene` with the game's run-time wall state (open doors, door animation
    /// frames, walls switched off). A side the view hides is not drawn and, if it is a
    /// connection, is looked through; an overridden texture is drawn instead of the
    /// level's (and asked about with `see_through`, so a door's open frames let the
    /// traversal pass).
    #[allow(clippy::too_many_arguments)]
    pub fn render_dynamic(
        &mut self,
        mine: &MineGeom,
        cam: &Camera,
        vp: &Viewport,
        start: usize,
        see_through: impl FnMut(TexKey) -> bool,
        scene: Option<Scene<'_>>,
        walls: Option<&WallView>,
        out: &mut RenderList,
    ) {
        out.clear();
        self.frame = self.frame.wrapping_add(1);
        self.visited.clear();
        self.visit_stamp.resize(mine.segs.len(), 0);
        self.view.clear();
        self.view.extend(mine.verts.iter().map(|&p| cam.to_view(p)));
        self.on_path.clear();
        self.on_path.resize(mine.segs.len(), false);
        self.planes.clear();
        let near = Plane {
            n: vec3(0.0, 0.0, 1.0),
            d: -vp.near,
        };
        self.planes.push(near);
        for n in vp.edge_planes() {
            self.planes.push(Plane { n, d: 0.0 });
        }
        if start >= mine.segs.len() {
            return;
        }
        let mut fr = Frame {
            mine,
            vp,
            cam,
            eye: cam.pos,
            see_through,
            scene,
            walls,
        };
        if self.clip == ClipMode::Exact {
            let len = self.planes.len();
            self.visit(&mut fr, start, 0..len, 0, out);
        } else {
            self.walk_merged(&mut fr, start, out);
        }
    }

    /// Pushes the near plane and the planes through the eye and each edge of `h`
    /// (normals inwards) onto `self.planes`; returns their range.
    fn push_hull_planes(&mut self, h: &Hull, near: f32) -> core::ops::Range<usize> {
        let start = self.planes.len();
        self.planes.push(Plane { n: vec3(0.0, 0.0, 1.0), d: -near });
        let p = h.pts();
        for i in 0..p.len() {
            let a = vec3(p[i].0, p[i].1, 1.0);
            let b = p[(i + 1) % p.len()];
            let b = vec3(b.0, b.1, 1.0);
            // Counter-clockwise seen from the eye looking down +z: a x b points inwards.
            // Skipping a very short edge (corners closer than about a fifth of a pixel
            // at 640x480): its direction is mostly rounding noise and would cut a pixel
            // off the faces beyond the corner. The neighbouring edges bound the window
            // there instead, a hair wider.
            let (ex, ey) = (b.x - a.x, b.y - a.y);
            if ex * ex + ey * ey < HULL_MIN_EDGE * HULL_MIN_EDGE {
                continue;
            }
            self.planes.push(Plane { n: a.cross(b), d: 0.0 });
        }
        if self.planes.len() - start < 4 && p.len() >= 3 {
            // A window smaller than that everywhere (a sub-pixel opening): every edge,
            // rather than an unbounded window.
            self.planes.truncate(start + 1);
            for i in 0..p.len() {
                let a = vec3(p[i].0, p[i].1, 1.0);
                let b = p[(i + 1) % p.len()];
                let n = a.cross(vec3(b.0, b.1, 1.0));
                if n.len_sq() > 0.0 {
                    self.planes.push(Plane { n, d: 0.0 });
                }
            }
        }
        start..self.planes.len()
    }

    /// The merged walk (`ClipMode::Merged` / `NearOnly`): Descent's `build_segment_list`
    /// with view-space convex hulls for its screen rectangles.
    ///
    /// 1. Breadth first from the camera's segment, whose window is the screen. Each
    ///    window's open sides that face the eye are clipped to the window's frustum (the
    ///    near plane and the planes through the eye and each hull edge); the clipped
    ///    opening's hull (or, with the eye in the opening, the parent's whole window) is
    ///    the child's window from that portal. A child reached before gets the hull of
    ///    its old window and the new one, unless the old one already contains it
    ///    (Descent's rule, with rectangles: grow the window to the bounding box of both).
    ///    A window that grows after its own portals were walked is queued to walk them
    ///    again (Descent's `processed[rp] = 0`), at most `max_expansions` times in all;
    ///    after that the growth only widens its own faces' clip.
    /// 2. Drawing order: every child before every parent it was seen through (a
    ///    topological order of the portal graph), and among segments free to go, the
    ///    deepest first (Descent's reverse `Render_list` order). A portal cycle (a warped
    ///    side facing the eye from both segments) is broken by drawing its deepest
    ///    segment first.
    /// 3. Each segment's faces, clipped once to its window, then its objects.
    ///
    /// The compromise (Descent's too, and `NearOnly`'s): a window is the convex hull of
    /// the openings, so a face can be drawn in the hull's gaps, where in truth something
    /// nearer hides it: a pillar between two openings, the solid frame between two cubes
    /// of a lattice. A nearer surface in the same direction (whatever the ray from the eye
    /// hits there) that is a parent, or a parent's parent, of the far segment is drawn
    /// after it and paints over the excess. One that is not on any portal path to it (the
    /// far face is behind a wall of a segment reached another way) is ordered only by
    /// depth, so if it is no deeper than the far segment it is drawn first and the far
    /// face shows through it. Exact clipping never does that.
    fn walk_merged<F: FnMut(TexKey) -> bool>(&mut self, fr: &mut Frame<'_, F>, start: usize, out: &mut RenderList) {
        let mine = fr.mine;
        let near = fr.vp.near;
        let nsegs = mine.segs.len();
        self.windows.clear();
        self.window_of.clear();
        self.window_of.resize(nsegs, u32::MAX);
        self.queue.clear();
        self.edges.clear();
        let screen = {
            let vp = fr.vp;
            let (x0, x1) = (-vp.cx / vp.fx, (vp.width - vp.cx) / vp.fx);
            let (y0, y1) = ((vp.cy - vp.height) / vp.fy, vp.cy / vp.fy);
            let mut h = Hull::EMPTY;
            h.n = 4;
            h.p[..4].copy_from_slice(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)]);
            h
        };
        self.windows.push(Window { seg: start as u16, depth: 0, expansions: 0, queued: true, hull: screen });
        self.window_of[start] = 0;
        self.queue.push(0);

        // 1. Breadth-first walk, merging windows.
        let mut head = 0;
        while head < self.queue.len() {
            let wi = self.queue[head] as usize;
            head += 1;
            if out.stats.segment_visits >= self.max_visits {
                break;
            }
            out.stats.segment_visits += 1;
            let w = &mut self.windows[wi];
            w.queued = false;
            w.expansions = w.expansions.saturating_add(1);
            let (seg, depth, hull) = (usize::from(w.seg), w.depth, w.hull);
            if u32::from(depth) >= self.max_depth {
                continue;
            }
            self.planes.clear();
            let frustum = self.push_hull_planes(&hull, near);
            for side in 0..6 {
                let s = &mine.segs[seg].sides[side];
                let Some(child) = s.child.map(usize::from) else {
                    continue;
                };
                if child >= nsegs || child == seg {
                    continue;
                }
                let (draw, tex) = fr.side_state(seg, side);
                if draw && !(fr.see_through)(tex) {
                    continue;
                }
                if !(mine.tri_faces(seg, side, 0, fr.eye) || mine.tri_faces(seg, side, 1, fr.eye)) {
                    continue;
                }
                let portal = self.view_poly(fr, seg, side, &[0, 1, 2, 3]);
                let zmax = portal.verts().iter().fold(f32::MIN, |m, v| if v.p.z > m { v.p.z } else { m });
                if zmax <= 1e-4 {
                    continue; // entirely behind the eye
                }
                let opening = if portal.verts().iter().any(|v| v.p.z < near) {
                    // The eye is (nearly) in the portal: the parent's whole window.
                    hull
                } else {
                    let mut clipped = portal;
                    self.clip_to(&mut clipped, frustum.clone());
                    if clipped.n < 3 {
                        continue;
                    }
                    let mut pts = [(0.0f32, 0.0f32); MAX_POLY];
                    for (d, v) in pts.iter_mut().zip(clipped.verts()) {
                        let iz = 1.0 / v.p.z;
                        *d = (v.p.x * iz, v.p.y * iz);
                    }
                    let h = Hull::of(&mut pts[..clipped.n]);
                    if h.n < 3 {
                        continue;
                    }
                    h
                };
                out.stats.portals_passed += 1;
                let ci = self.window_of[child];
                if ci == u32::MAX {
                    let ci = self.windows.len() as u32;
                    self.windows.push(Window { seg: child as u16, depth: depth + 1, expansions: 0, queued: true, hull: opening });
                    self.window_of[child] = ci;
                    self.queue.push(ci);
                    self.edges.push((ci, wi as u32));
                } else {
                    self.edges.push((ci, wi as u32));
                    let cw = &mut self.windows[ci as usize];
                    if !cw.hull.contains(&opening) {
                        cw.hull = cw.hull.merged(&opening);
                        if !cw.queued && cw.expansions < self.max_expansions {
                            cw.queued = true;
                            self.queue.push(ci);
                        }
                    }
                }
            }
        }

        // 2. Drawing order: children before parents, deepest first among the free.
        let n = self.windows.len();
        self.edges.sort_unstable();
        self.edges.dedup();
        self.edge_start.clear();
        self.edge_start.resize(n + 1, 0);
        // pending[w]: children of w not drawn yet
        self.pending.clear();
        self.pending.resize(n, 0);
        for &(c, p) in &self.edges {
            if c != p {
                self.pending[p as usize] += 1;
            }
            self.edge_start[c as usize + 1] += 1;
        }
        for i in 0..n {
            self.edge_start[i + 1] += self.edge_start[i];
        }
        self.order.clear();
        self.draw_pos.clear();
        self.draw_pos.resize(n, u32::MAX);
        let key = |w: &Window, i: usize| (u32::from(w.depth) << 16) | (i as u32 & 0xFFFF);
        let mut ready: alloc::collections::BinaryHeap<(u32, u32)> = alloc::collections::BinaryHeap::new();
        for i in 0..n {
            if self.pending[i] == 0 {
                ready.push((key(&self.windows[i], i), i as u32));
            }
        }
        while self.order.len() < n {
            let wi = match ready.pop() {
                Some((_, wi)) => wi as usize,
                None => {
                    // A cycle: its deepest segment goes first.
                    let mut best = None;
                    for i in 0..n {
                        if self.draw_pos[i] == u32::MAX && best.is_none_or(|(k, _)| key(&self.windows[i], i) > k) {
                            best = Some((key(&self.windows[i], i), i));
                        }
                    }
                    match best {
                        Some((_, i)) => i,
                        None => break,
                    }
                }
            };
            if self.draw_pos[wi] != u32::MAX {
                continue;
            }
            self.draw_pos[wi] = self.order.len() as u32;
            self.order.push(wi as u32);
            for e in self.edge_start[wi] as usize..self.edge_start[wi + 1] as usize {
                let p = self.edges[e].1 as usize;
                if p != wi && self.draw_pos[p] == u32::MAX {
                    self.pending[p] = self.pending[p].saturating_sub(1);
                    if self.pending[p] == 0 {
                        ready.push((key(&self.windows[p], p), p as u32));
                    }
                }
            }
        }

        // 3. Faces and objects, in that order.
        for k in 0..self.order.len() {
            let wi = self.order[k] as usize;
            let (seg, hull) = (usize::from(self.windows[wi].seg), self.windows[wi].hull);
            if self.visit_stamp[seg] != self.frame {
                self.visit_stamp[seg] = self.frame;
                self.visited.push(seg as u16);
            }
            self.planes.clear();
            let frustum = self.push_hull_planes(&hull, near);
            self.draw_faces(fr, seg, frustum.clone(), out);
            if fr.scene.is_some() {
                self.draw_objects(fr, seg, frustum, out);
            }
        }
    }

    fn view_poly<F>(&self, fr: &Frame<'_, F>, seg: usize, side: usize, corners: &[usize]) -> Poly {
        let s = &fr.mine.segs[seg].sides[side];
        // render.c: static light, plus dynamic light, plus the headlight (scaled by how
        // squarely the side faces the viewer, times `Face_reflectivity` 0.5), saturated.
        let face_light = -fr.cam.orient.f.dot(s.normals[0]) * 0.5;
        let mut p = Poly::new();
        for &c in corners {
            let [u, v, l] = s.uvl[c];
            let vi = usize::from(s.verts[c]);
            let at = self.view[vi];
            let l = l + self.dynamic_light.get(vi).copied().unwrap_or(0.0) + self.headlight_at(at, face_light);
            p.push(ClipVert { p: at, u, v, l: l.min(1.0) });
        }
        p
    }

    fn visit<F: FnMut(TexKey) -> bool>(
        &mut self,
        fr: &mut Frame<'_, F>,
        seg: usize,
        frustum: core::ops::Range<usize>,
        depth: u32,
        out: &mut RenderList,
    ) {
        out.stats.segment_visits += 1;
        if out.stats.segment_visits > self.max_visits {
            return;
        }
        if self.visit_stamp[seg] != self.frame {
            self.visit_stamp[seg] = self.frame;
            self.visited.push(seg as u16);
        }
        self.on_path[seg] = true;
        let mine = fr.mine;

        // 1. Recurse through portals.
        for side in 0..6 {
            let s = &mine.segs[seg].sides[side];
            let Some(child) = s.child.map(usize::from) else {
                continue;
            };
            if self.on_path[child] || depth >= self.max_depth {
                continue;
            }
            let (draw, tex) = fr.side_state(seg, side);
            if draw && !(fr.see_through)(tex) {
                continue;
            }
            if !(mine.tri_faces(seg, side, 0, fr.eye) || mine.tri_faces(seg, side, 1, fr.eye)) {
                continue;
            }
            let base = self.planes.len();
            let portal = self.view_poly(fr, seg, side, &[0, 1, 2, 3]);
            let zmax = portal
                .verts()
                .iter()
                .fold(f32::MIN, |m, v| if v.p.z > m { v.p.z } else { m });
            if zmax <= 1e-4 {
                continue; // entirely behind the eye
            }
            let child_frustum = if portal.verts().iter().any(|v| v.p.z < fr.vp.near) {
                // The eye is (nearly) in the portal: keep the parent frustum. Conservative;
                // this segment's own walls are drawn afterwards and cover any excess.
                frustum.clone()
            } else {
                let mut clipped = portal;
                for i in frustum.clone() {
                    clip_in_place(&mut clipped, &self.planes[i]);
                    if clipped.n < 3 {
                        break;
                    }
                }
                if clipped.n < 3 {
                    continue;
                }
                let start = self.planes.len();
                let near = self.planes[frustum.start]; // always the near plane
                self.planes.push(near);
                // A warped side (a sloped console top, say) can look concave from the
                // eye; edge planes of a concave outline cut away part of the opening
                // (the black wedges Carc saw in level 2's console room, 2026-11-02).
                // Bound the opening by its convex hull as seen from the eye instead.
                let mut hull = [Vec3::ZERO; MAX_POLY];
                let hn = view_hull(clipped.verts(), &mut hull);
                let hull = &hull[..hn];
                let c = hull.iter().fold(Vec3::ZERO, |a, &v| a + v).scale(1.0 / hn as f32);
                for i in 0..hn {
                    if self.planes.len() - start > MAX_FRUSTUM {
                        break;
                    }
                    let a = hull[i];
                    let b = hull[(i + 1) % hn];
                    let mut n = a.cross(b);
                    let len_sq = n.len_sq();
                    if len_sq < 1e-12 * a.len_sq() * b.len_sq() || len_sq == 0.0 {
                        continue; // degenerate edge
                    }
                    if n.dot(c) < 0.0 {
                        n = -n;
                    }
                    self.planes.push(Plane { n, d: 0.0 });
                }
                start..self.planes.len()
            };
            out.stats.portals_passed += 1;
            self.visit(fr, child, child_frustum, depth + 1, out);
            self.planes.truncate(base);
        }

        // 2. This segment's own faces (after everything behind them).
        self.draw_faces(fr, seg, frustum.clone(), out);
        if fr.scene.is_some() {
            self.draw_objects(fr, seg, frustum, out);
        }
        self.on_path[seg] = false;
    }

    /// A segment's own faces, clipped to `frustum` (per `self.clip`).
    fn draw_faces<F: FnMut(TexKey) -> bool>(
        &mut self,
        fr: &mut Frame<'_, F>,
        seg: usize,
        frustum: core::ops::Range<usize>,
        out: &mut RenderList,
    ) {
        let mine = fr.mine;
        for side in 0..6 {
            let s = &mine.segs[seg].sides[side];
            let (draw, tex) = fr.side_state(seg, side);
            if !draw {
                continue;
            }
            let see_through = s.child.is_some() && (fr.see_through)(tex);
            let vis = [
                mine.tri_faces(seg, side, 0, fr.eye),
                mine.tri_faces(seg, side, 1, fr.eye),
            ];
            let tris = s.split.triangles();
            let pieces: &[&[usize]] = match (s.split, vis) {
                (_, [false, false]) => continue,
                (Split::Quad, _) | (_, [true, true]) => &[&[0, 1, 2, 3]],
                (_, [true, false]) => &[&tris[0]],
                (_, [false, true]) => &[&tris[1]],
            };
            let full = self.view_poly(fr, seg, side, &[0, 1, 2, 3]);
            let inside = full
                .verts()
                .iter()
                .all(|v| frustum.clone().all(|i| self.planes[i].dist(v.p) >= 0.0));
            if inside && pieces[0].len() == 4 {
                self.emit(
                    fr.vp,
                    &full,
                    tex,
                    seg,
                    side,
                    FaceKind::Quad(s.split),
                    see_through,
                    out,
                );
                out.stats.unclipped_quads += 1;
                continue;
            }
            // Clip a quad as its two fixed triangles (even planar ones): gouraud light is
            // linear within each, so clipping can't move the lighting diagonal as the
            // camera moves (it did, as shimmer, when whole quads were clipped and re-fanned).
            let pieces: &[&[usize]] = if pieces[0].len() == 4 && (s.split != Split::Quad || self.clip != ClipMode::NearOnly) {
                &[&tris[0], &tris[1]]
            } else {
                pieces
            };
            if self.clip == ClipMode::NearOnly {
                // Visible through the portal at all? Then emit it clipped to the near plane only.
                let visible = pieces.iter().any(|c| {
                    let mut q = self.view_poly(fr, seg, side, c);
                    self.clip_to(&mut q, frustum.clone());
                    q.n >= 3
                });
                if !visible {
                    continue;
                }
                if pieces[0].len() == 4 && full.verts().iter().all(|v| v.p.z >= fr.vp.near) {
                    self.emit(
                        fr.vp,
                        &full,
                        tex,
                        seg,
                        side,
                        FaceKind::Quad(s.split),
                        see_through,
                        out,
                    );
                    out.stats.unclipped_quads += 1;
                    continue;
                }
                for corners in pieces {
                    let p = clip_poly(
                        &self.view_poly(fr, seg, side, corners),
                        &self.planes[frustum.start],
                    );
                    if p.n >= 3 {
                        self.emit(
                            fr.vp,
                            &p,
                            tex,
                            seg,
                            side,
                            FaceKind::Polygon,
                            see_through,
                            out,
                        );
                    }
                }
                continue;
            }
            for corners in pieces {
                let mut p = self.view_poly(fr, seg, side, corners);
                self.clip_to(&mut p, frustum.clone());
                if p.n >= 3 {
                    self.emit(
                        fr.vp,
                        &p,
                        tex,
                        seg,
                        side,
                        FaceKind::Polygon,
                        see_through,
                        out,
                    );
                }
            }
        }
    }

    /// Objects overlapping `seg`, far to near, after the segment's own faces.
    fn draw_objects<F: FnMut(TexKey) -> bool>(
        &mut self,
        fr: &mut Frame<'_, F>,
        seg: usize,
        frustum: core::ops::Range<usize>,
        out: &mut RenderList,
    ) {
        let Some(scene) = fr.scene else { return };
        let Some(list) = scene.objects.by_segment.get(seg) else { return };
        let mut order = core::mem::take(&mut self.obj_order);
        order.clear();
        let merged = self.clip != ClipMode::Exact;
        for &oi in list {
            let touching = &scene.objects.touching[usize::from(oi)];
            let later = |t: u16| {
                let t = usize::from(t);
                if t == seg {
                    return false;
                }
                if merged {
                    // The merged walk: drawn with the last-drawn segment it overlaps.
                    let (w, me) = (self.window_of.get(t).copied().unwrap_or(u32::MAX), self.window_of[seg]);
                    w != u32::MAX && self.draw_pos[w as usize] > self.draw_pos[me as usize]
                } else {
                    // An ancestor that the object also overlaps draws it later,
                    // unclipped by this segment's narrower frustum.
                    self.on_path[t]
                }
            };
            if touching.iter().any(|&t| later(t)) {
                continue;
            }
            let o = &scene.objects.objects[usize::from(oi)];
            order.push((fr.cam.to_view(o.pos).z, oi));
        }
        // Far to near (insertion sort: lists are tiny).
        for i in 1..order.len() {
            let mut j = i;
            while j > 0 && order[j - 1].0 < order[j].0 {
                order.swap(j - 1, j);
                j -= 1;
            }
        }
        for &(_, oi) in &order {
            if merged && scene.objects.touching[usize::from(oi)].len() > 1 {
                // Clipped to the hull of the windows of every drawn segment it overlaps.
                let mut h = self.windows[self.window_of[seg] as usize].hull;
                for &t in &scene.objects.touching[usize::from(oi)] {
                    let w = self.window_of.get(usize::from(t)).copied().unwrap_or(u32::MAX);
                    if w != u32::MAX && usize::from(t) != seg {
                        h = h.merged(&self.windows[w as usize].hull);
                    }
                }
                let base = self.planes.len();
                let f = self.push_hull_planes(&h, fr.vp.near);
                self.draw_object(fr, scene, oi, seg, f, out);
                self.planes.truncate(base);
            } else {
                self.draw_object(fr, scene, oi, seg, frustum.clone(), out);
            }
        }
        self.obj_order = order;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_object<F: FnMut(TexKey) -> bool>(
        &mut self,
        fr: &mut Frame<'_, F>,
        scene: Scene<'_>,
        oi: u16,
        seg: usize,
        frustum: core::ops::Range<usize>,
        out: &mut RenderList,
    ) {
        let o = &scene.objects.objects[usize::from(oi)];
        let c = fr.cam.to_view(o.pos);
        // Bounding sphere against the frustum: skip, or draw without clipping.
        let mut inside = true;
        for i in frustum.clone() {
            let pl = &self.planes[i];
            let r = o.radius * pl.n.len();
            let d = pl.dist(c);
            if d < -r {
                return;
            }
            if d < r {
                inside = false;
            }
        }
        out.stats.objects_drawn += 1;
        let vp = fr.vp;
        // compute_object_light: plus the headlight and its segment's dynamic light (the
        // average over the segment's eight vertices: sides 4 and 5 hold them all).
        let light = {
            let sg = &fr.mine.segs[usize::from(o.segment).min(fr.mine.segs.len() - 1)];
            let dl = &self.dynamic_light;
            let dynamic = if dl.is_empty() {
                0.0
            } else {
                sg.sides[4].verts.iter().chain(&sg.sides[5].verts).map(|&v| dl.get(usize::from(v)).copied().unwrap_or(0.0)).sum::<f32>() / 8.0
            };
            (o.light + self.headlight_at(c, 1.0) + dynamic).min(1.0)
        };
        match o.shape {
            Shape::Sprite { bitmap, half_w, half_h } => {
                let mut p = Poly::new();
                for (dx, dy, u, v) in [(-1.0, 1.0, 0.0, 0.0), (1.0, 1.0, 1.0, 0.0), (1.0, -1.0, 1.0, 1.0), (-1.0, -1.0, 0.0, 1.0)] {
                    p.push(ClipVert { p: vec3(c.x + dx * half_w, c.y + dy * half_h, c.z), u, v, l: 1.0 });
                }
                let tex = TexKey::bitmap(bitmap);
                let see = (fr.see_through)(tex);
                put_object_poly(&self.planes, &frustum, inside, vp, &mut p, tex, see, seg, oi, out);
            }
            Shape::Submodel { model, submodel, tmap_override } => {
                let Some(m) = scene.models.models.get(usize::from(model)) else { return };
                let xf = object_xform(fr.cam, o.pos, &o.orient);
                let mut interp = core::mem::take(&mut self.interp);
                let planes = &self.planes;
                let see = &mut fr.see_through;
                let _ = interp.draw_submodel(m, submodel, &xf, light, tmap_override, &mut |mp| {
                    let mut p = Poly::new();
                    for (v, uv) in mp.verts.iter().zip(mp.uv) {
                        p.push(ClipVert { p: *v, u: uv[0], v: uv[1], l: mp.light });
                    }
                    let st = see(mp.tex);
                    put_object_poly(planes, &frustum, inside, vp, &mut p, mp.tex, st, seg, oi, out);
                });
                self.interp = interp;
            }
            Shape::Model { model, tmap_override } => {
                let models = &scene.models.models;
                let Some(mut m) = models.get(usize::from(model)) else { return };
                if self.model_lod_scale > 0.0 {
                    let mut n = 1.0;
                    while let Some(s) = m.simpler.and_then(|s| models.get(usize::from(s))) {
                        if c.z <= n * self.model_lod_scale * m.radius {
                            break;
                        }
                        m = s;
                        n += 1.0;
                    }
                }
                let xf = object_xform(fr.cam, o.pos, &o.orient);
                let mut interp = core::mem::take(&mut self.interp);
                let planes = &self.planes;
                let see = &mut fr.see_through;
                let pose = scene.objects.pose(usize::from(oi));
                let _ = interp.draw_posed(m, &xf, light, tmap_override, pose, &mut |mp| {
                    let mut p = Poly::new();
                    for (v, uv) in mp.verts.iter().zip(mp.uv) {
                        p.push(ClipVert { p: *v, u: uv[0], v: uv[1], l: mp.light });
                    }
                    let st = see(mp.tex);
                    put_object_poly(planes, &frustum, inside, vp, &mut p, mp.tex, st, seg, oi, out);
                });
                self.interp = interp;
            }
        }
    }

    fn clip_to(&self, p: &mut Poly, frustum: core::ops::Range<usize>) {
        for i in frustum {
            clip_in_place(p, &self.planes[i]);
            if p.n < 3 {
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit(
        &self,
        vp: &Viewport,
        p: &Poly,
        tex: TexKey,
        seg: usize,
        side: usize,
        kind: FaceKind,
        see_through: bool,
        out: &mut RenderList,
    ) {
        let (mut zmin, mut zmax) = (f32::MAX, 0.0f32);
        for v in p.verts() {
            zmin = zmin.min(v.p.z);
            zmax = zmax.max(v.p.z);
        }
        // NearOnly exists to keep sides as whole quads: no banding there.
        if self.clip != ClipMode::NearOnly && self.depth_bands > 1.0 && zmin > 0.0 && zmax > zmin * self.depth_bands {
            // Bands z in [lo, lo * k]: k = depth_bands, squared until the face needs at
            // most max_bands slices.
            let bands = |k: f32| {
                let (mut z, mut n) = (zmin, 0u32);
                while z < zmax && n <= 64 {
                    z *= k;
                    n += 1;
                }
                n
            };
            let mut k = self.depth_bands;
            while bands(k) > self.max_bands.max(1) {
                k *= k;
            }
            out.stats.banded_faces += 1;
            let mut lo = zmin;
            while lo < zmax {
                let hi = if lo * k * 1.0001 >= zmax { zmax } else { lo * k };
                let near = Plane { n: vec3(0.0, 0.0, 1.0), d: -lo };
                let far = Plane { n: vec3(0.0, 0.0, -1.0), d: hi };
                let b = clip_poly(&clip_poly(p, &near), &far);
                if b.n >= 3 {
                    self.push_face(vp, &b, tex, seg, side, FaceKind::Polygon, see_through, out);
                }
                lo = hi;
            }
            return;
        }
        self.push_face(vp, p, tex, seg, side, kind, see_through, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_face(&self, vp: &Viewport, p: &Poly, tex: TexKey, seg: usize, side: usize, kind: FaceKind, see_through: bool, out: &mut RenderList) {
        let first = out.verts.len() as u32;
        push_verts(vp, p, out);
        out.faces.push(Face {
            tex,
            segment: seg as u16,
            side: side as u8,
            kind,
            see_through,
            object: None,
            first,
            count: p.n as u8,
        });
        out.stats.faces += 1;
    }
}

fn push_verts(vp: &Viewport, p: &Poly, out: &mut RenderList) {
    for v in p.verts() {
        let iz = 1.0 / v.p.z;
        let (x, y) = vp.project(v.p);
        out.verts.push(ScreenVertex {
            x,
            y,
            z: v.p.z,
            inv_z: iz,
            u: v.u,
            v: v.v,
            light: v.l,
        });
    }
}

/// Clip an object polygon to the frustum (unless the whole object is inside it, which
/// also guarantees it is beyond the near plane) and append it.
#[allow(clippy::too_many_arguments)]
fn put_object_poly(
    planes: &[Plane],
    frustum: &core::ops::Range<usize>,
    inside: bool,
    vp: &Viewport,
    q: &mut Poly,
    tex: TexKey,
    see_through: bool,
    seg: usize,
    object: u16,
    out: &mut RenderList,
) {
    if !inside {
        out.stats.object_faces_clipped += 1;
        for i in frustum.clone() {
            clip_in_place(q, &planes[i]);
            if q.n < 3 {
                return;
            }
        }
    }
    let first = out.verts.len() as u32;
    push_verts(vp, q, out);
    out.faces.push(Face {
        tex,
        segment: seg as u16,
        side: OBJECT_SIDE,
        kind: FaceKind::Polygon,
        see_through,
        object: Some(object),
        first,
        count: q.n as u8,
    });
    out.stats.faces += 1;
    out.stats.object_faces += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cv(x: f32, y: f32, z: f32) -> ClipVert {
        ClipVert {
            p: vec3(x, y, z),
            u: x,
            v: y,
            l: z,
        }
    }

    #[test]
    fn clip_keeps_inside_and_interpolates() {
        let mut p = Poly::new();
        for v in [
            cv(-1.0, 0.0, 1.0),
            cv(1.0, 0.0, 1.0),
            cv(1.0, 0.0, 3.0),
            cv(-1.0, 0.0, 3.0),
        ] {
            p.push(v);
        }
        // Keep x >= 0.
        let c = clip_poly(
            &p,
            &Plane {
                n: vec3(1.0, 0.0, 0.0),
                d: 0.0,
            },
        );
        assert_eq!(c.n, 4);
        for v in c.verts() {
            assert!(v.p.x >= -1e-6);
            assert!(
                (v.u - v.p.x).abs() < 1e-6 && (v.l - v.p.z).abs() < 1e-6,
                "attributes follow position"
            );
        }
        // Fully outside / fully inside.
        assert_eq!(
            clip_poly(
                &p,
                &Plane {
                    n: vec3(0.0, 0.0, 1.0),
                    d: -5.0
                }
            )
            .n,
            0
        );
        assert_eq!(
            clip_poly(
                &p,
                &Plane {
                    n: vec3(0.0, 0.0, 1.0),
                    d: -0.5
                }
            )
            .n,
            4
        );
        // Near plane z >= 2 cuts the quad in half.
        let c = clip_poly(
            &p,
            &Plane {
                n: vec3(0.0, 0.0, 1.0),
                d: -2.0,
            },
        );
        assert_eq!(c.n, 4);
        assert!(c.verts().iter().all(|v| v.p.z >= 2.0 - 1e-6));
    }

    #[test]
    fn projection_matches_descent_fov() {
        let vp = Viewport::descent(640, 480);
        // A point at the vertical half-FOV tangent hits the top edge.
        let (x, y) = vp.project(vec3(0.0, DESCENT_ZOOM, 1.0));
        assert!((x - 320.0).abs() < 1e-3 && y.abs() < 1e-3);
        // Horizontal half-FOV tangent at 4:3 is 0.75.
        let (x, _) = vp.project(vec3(0.75, 0.0, 1.0));
        assert!((x - 640.0).abs() < 1e-3);
    }
}
