//! Descent's automap (`automap.c`): the mine the player has seen as a wireframe,
//! orbited around the ship.
//!
//! `AutomapEdges::build` walks the visited segments once and extracts their edges with
//! Descent's rules: every edge is stored once (a hash on its two vertex numbers), it
//! remembers up to four of the sides that share it, a coloured wall (door, key door,
//! fuel/reactor/robot-maker segment, the start segment) wins over a plain one, grates
//! keep their diagonals, hidden ("secret") doors are drawn as plain walls, and edges
//! between two sides that are nearly coplanar are dropped as "not defining" so a long
//! straight tunnel is a few lines rather than a ladder. Edges that border an unvisited
//! segment are "frontier" edges and are drawn only when they are coloured.
//!
//! `draw` rotates the vertices into the orbit camera once per frame, then draws each
//! edge like Descent: an edge whose sides face both towards and away from the viewer
//! is a contour and is bright; an edge all of whose sides face away is drawn dim; the
//! rest fade with distance (1.0 at the nearest edge to 0.0 a thousand units behind it).
//! Key-coloured doors never fade. Lines are clipped to the near plane and to the map
//! rectangle and drawn into an 8-bit or 16-bit framebuffer.
//!
//! The platform owns the loop (keys, pause, page text); the host viewer renders the
//! same thing to a PNG.

use alloc::vec::Vec;

use ascent_formats::fnt::Font;
use ascent_formats::gamedata::wall_type;
use ascent_formats::level::special;
use ascent_formats::pcx::Image;

use crate::briefing::Backdrop;
use crate::geom::MineGeom;
use crate::hud::{Fb16, GlyphSet, PixelFormat};
use crate::math::{sqrt, vec3, Mat3, Vec3};
use crate::render::{Camera, DESCENT_ZOOM};

/// Descent's key flags on a wall (`KEY_BLUE` etc.).
pub const KEY_BLUE: u8 = 2;
pub const KEY_RED: u8 = 4;
pub const KEY_GOLD: u8 = 8;

/// What the edge builder needs to know about a wall on a side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoWall {
    /// `ascent_formats::gamedata::wall_type::*`.
    pub kind: u8,
    /// `KEY_*` flags.
    pub keys: u8,
    /// The door's wall clip is `WCF_HIDDEN` (a secret door: drawn as a plain wall).
    pub hidden: bool,
}

/// Colour ids (indices into `Colors`); the RGB values are Descent's 5-bit `BM_XRGB`
/// constants from `automap.c`, the key powerups and the player colour from `gauges.c`.
pub mod color {
    pub const NORMAL: u8 = 0;
    pub const DOOR: u8 = 1;
    pub const DOOR_BLUE: u8 = 2;
    pub const DOOR_GOLD: u8 = 3;
    pub const DOOR_RED: u8 = 4;
    pub const FUELCEN: u8 = 5;
    pub const CONTROLCEN: u8 = 6;
    pub const ROBOTMAKER: u8 = 7;
    pub const START: u8 = 8;
    /// Unvisited areas with the full-map powerup (dark blue).
    pub const UNKNOWN: u8 = 9;
    pub const HOSTAGE: u8 = 10;
    pub const KEY_RED: u8 = 11;
    pub const KEY_BLUE: u8 = 12;
    pub const KEY_GOLD: u8 = 13;
    pub const PLAYER: u8 = 14;
    /// The level name (green).
    pub const TEXT_GREEN: u8 = 15;
    /// The help lines (grey).
    pub const TEXT_GREY: u8 = 16;
    pub const COUNT: usize = 17;
}

/// 5-bit RGB per colour id.
const RGB5: [[u8; 3]; color::COUNT] = [
    [29, 29, 29],
    [21, 31, 11],
    [0, 0, 31],
    [31, 31, 0],
    [31, 0, 0],
    [29, 27, 13],
    [29, 0, 0],
    [29, 0, 31],
    [31, 0, 31],
    [0, 0, 25],
    [0, 31, 0],
    [31, 2, 2],
    [2, 2, 31],
    [31, 31, 5],
    [15, 15, 23],
    [0, 31, 0],
    [20, 20, 20],
];

/// Fade levels per colour (`gr_fade_table` has 32 usable levels; 31 is full bright).
pub const FADES: usize = 32;

/// Framebuffer colours for every (colour id, fade level), built once per screen format
/// and palette: 16-bit packs the faded RGB, 8-bit picks the palette's nearest entry.
pub struct Colors {
    lut: Vec<u16>,
}

impl Colors {
    pub fn new(format: PixelFormat, pal: &[[u8; 3]; 256]) -> Self {
        let mut lut = Vec::with_capacity(color::COUNT * FADES);
        for c in RGB5 {
            for f in 0..FADES {
                let rgb = c.map(|v| {
                    let v8 = u32::from((v << 3) | (v >> 2));
                    (v8 * f as u32 / (FADES as u32 - 1)) as u8
                });
                lut.push(if format.is_indexed() { u16::from(closest(pal, rgb)) } else { format.pack(rgb) });
            }
        }
        Self { lut }
    }

    /// `color` at fade level `fade` (0 black .. 31 full).
    #[inline]
    pub fn faded(&self, color: u8, fade: usize) -> u16 {
        self.lut[usize::from(color) * FADES + fade.min(FADES - 1)]
    }

    /// `color` at full brightness.
    #[inline]
    pub fn bright(&self, color: u8) -> u16 {
        self.faded(color, FADES - 1)
    }
}

/// Nearest entry of `pal` (8-bit RGB) to `c`, never the transparent index 255.
fn closest(pal: &[[u8; 3]; 256], c: [u8; 3]) -> u8 {
    let d = |p: &[u8; 3]| (0..3).map(|k| (i32::from(p[k]) - i32::from(c[k])).pow(2)).sum::<i32>();
    (0..255).min_by_key(|&i| d(&pal[i])).unwrap_or(0) as u8
}

// ---------------------------------------------------------------------------------
// Edge list

/// A structure-defining edge (drawn when its sides face the viewer).
const EF_DEFINING: u8 = 1;
/// Between a visited and an unvisited segment.
const EF_FRONTIER: u8 = 2;
/// Part of a hidden (secret) door.
const EF_SECRET: u8 = 4;
/// A grate's edge or diagonal: always drawn.
const EF_GRATE: u8 = 8;
/// Does not fade with distance (key doors).
const EF_NO_FADE: u8 = 16;
/// Beyond the segment limit (`set_limit`).
const EF_TOO_FAR: u8 = 32;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edge {
    /// Vertex numbers, `verts[0] < verts[1]`.
    pub verts: [u16; 2],
    /// The sides sharing this edge (up to four): segment and side.
    pub segs: [u16; 4],
    pub sides: [u8; 4],
    pub faces: u8,
    flags: u8,
    /// `color::*`.
    pub color: u8,
}

impl Edge {
    pub fn is_defining(&self) -> bool {
        self.flags & EF_DEFINING != 0
    }
    pub fn is_frontier(&self) -> bool {
        self.flags & EF_FRONTIER != 0
    }
    pub fn is_grate(&self) -> bool {
        self.flags & EF_GRATE != 0
    }
    pub fn is_secret(&self) -> bool {
        self.flags & EF_SECRET != 0
    }
    pub fn no_fade(&self) -> bool {
        self.flags & EF_NO_FADE != 0
    }
}

/// Open-addressed table from a vertex pair to an edge index.
struct EdgeTable {
    slots: Vec<u32>,
    mask: usize,
}

impl EdgeTable {
    const EMPTY: u32 = u32::MAX;

    fn new(expected: usize) -> Self {
        let cap = (expected * 2).max(64).next_power_of_two();
        Self { slots: alloc::vec![Self::EMPTY; cap], mask: cap - 1 }
    }

    fn hash(va: u16, vb: u16) -> usize {
        let key = (u32::from(va) << 16) | u32::from(vb);
        key.wrapping_mul(0x9E37_79B1).rotate_right(16) as usize
    }

    /// The slot holding `(va, vb)`'s edge, or the empty slot it would go in.
    fn find(&self, edges: &[Edge], va: u16, vb: u16) -> (usize, Option<u32>) {
        let mut h = Self::hash(va, vb) & self.mask;
        loop {
            let s = self.slots[h];
            if s == Self::EMPTY {
                return (h, None);
            }
            if edges[s as usize].verts == [va, vb] {
                return (h, Some(s));
            }
            h = (h + 1) & self.mask;
        }
    }

    fn grow(&mut self, edges: &[Edge]) {
        let cap = self.slots.len() * 2;
        self.slots = alloc::vec![Self::EMPTY; cap];
        self.mask = cap - 1;
        for (i, e) in edges.iter().enumerate() {
            let (h, _) = self.find(edges, e.verts[0], e.verts[1]);
            self.slots[h] = i as u32;
        }
    }
}

/// The automap's edge list for one state of the visited set.
pub struct AutomapEdges {
    pub edges: Vec<Edge>,
    /// Per segment: portals from the player's segment through visited segments
    /// (1 = the player's segment; 0 = unvisited).
    depth: Vec<u8>,
    /// The deepest visited segment.
    pub max_depth: u8,
    /// Segments deeper than this are left out (`set_limit`).
    pub limit: u8,
}

impl AutomapEdges {
    /// Extracts the edges of the visited segments. `specials` is `Segment::special`
    /// per segment, `start_seg` the level's player start (drawn magenta), `player_seg`
    /// where the player is now (segment depths count from it), `visited(seg)` the
    /// segments the player has been in, `wall(seg, side)` the wall on a side.
    pub fn build(mine: &MineGeom, specials: &[u8], start_seg: usize, player_seg: usize, visited: &dyn Fn(usize) -> bool, wall: &dyn Fn(usize, usize) -> Option<AutoWall>) -> Self {
        let mut b = Builder { edges: Vec::with_capacity(mine.verts.len() * 2), table: EdgeTable::new(mine.verts.len() * 4) };
        let nseg = mine.segs.len();
        for s in 0..nseg {
            if visited(s) {
                b.add_segment(mine, specials, start_seg, s, wall);
            }
        }
        for s in 0..nseg {
            if !visited(s) {
                b.add_unknown_segment(mine, s);
            }
        }
        // Edges between two nearly coplanar sides of different segments do not define
        // the shape: a straight tunnel is drawn as its outline only.
        for e in &mut b.edges {
            let n = usize::from(e.faces);
            'pairs: for i in 0..n {
                for j in i + 1..n {
                    if e.segs[i] != e.segs[j] {
                        let ni = mine.segs[usize::from(e.segs[i])].sides[usize::from(e.sides[i])].normals[0];
                        let nj = mine.segs[usize::from(e.segs[j])].sides[usize::from(e.sides[j])].normals[0];
                        if ni.dot(nj) > 0.9 {
                            e.flags &= !EF_DEFINING;
                            break 'pairs;
                        }
                    }
                }
            }
        }
        let mut out = Self { edges: b.edges, depth: alloc::vec![0; nseg], max_depth: 1, limit: 1 };
        out.set_depths(mine, player_seg, visited);
        out
    }

    /// Breadth-first portal depth from `player_seg` through visited segments
    /// (`set_segment_depths`). Visited segments it cannot reach get the deepest value.
    fn set_depths(&mut self, mine: &MineGeom, player_seg: usize, visited: &dyn Fn(usize) -> bool) {
        let nseg = mine.segs.len();
        let mut queue: Vec<u16> = Vec::with_capacity(nseg);
        if player_seg < nseg {
            self.depth[player_seg] = 1;
            queue.push(player_seg as u16);
        }
        let mut head = 0;
        let mut max = 1u8;
        while head < queue.len() {
            let s = usize::from(queue[head]);
            head += 1;
            let d = self.depth[s];
            for side in &mine.segs[s].sides {
                if let Some(c) = side.child.map(usize::from) {
                    if c < nseg && self.depth[c] == 0 && visited(c) {
                        self.depth[c] = d.saturating_add(1);
                        max = max.max(self.depth[c]);
                        queue.push(c as u16);
                    }
                }
            }
        }
        for s in 0..nseg {
            if self.depth[s] == 0 && visited(s) {
                self.depth[s] = max;
            }
        }
        self.max_depth = max;
        self.set_limit(max);
    }

    /// Shows only segments within `limit` portals of the player (Descent's -/= keys).
    pub fn set_limit(&mut self, limit: u8) {
        self.limit = limit.clamp(1, self.max_depth.max(1));
        for e in &mut self.edges {
            let near = (0..usize::from(e.faces)).any(|i| self.depth[usize::from(e.segs[i])] <= self.limit);
            if near {
                e.flags &= !EF_TOO_FAR;
            } else {
                e.flags |= EF_TOO_FAR;
            }
        }
    }

    /// Portal depth of a segment (0: unvisited).
    pub fn depth(&self, seg: usize) -> u8 {
        self.depth.get(seg).copied().unwrap_or(0)
    }
}

struct Builder {
    edges: Vec<Edge>,
    table: EdgeTable,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn add_edge(&mut self, va: u16, vb: u16, color: u8, side: u8, seg: u16, hidden: bool, grate: bool, no_fade: bool) {
        let (va, vb) = if va > vb { (vb, va) } else { (va, vb) };
        if self.edges.len() * 2 >= self.table.slots.len() {
            self.table.grow(&self.edges);
        }
        let (slot, found) = self.table.find(&self.edges, va, vb);
        let e = match found {
            None => {
                self.table.slots[slot] = self.edges.len() as u32;
                self.edges.push(Edge { verts: [va, vb], segs: [seg, 0, 0, 0], sides: [side, 0, 0, 0], faces: 1, flags: EF_DEFINING, color });
                self.edges.last_mut().unwrap()
            }
            Some(i) => {
                let e = &mut self.edges[i as usize];
                if color != color::NORMAL {
                    e.color = color;
                }
                let n = usize::from(e.faces);
                if n < 4 {
                    e.segs[n] = seg;
                    e.sides[n] = side;
                    e.faces += 1;
                }
                e
            }
        };
        if grate {
            e.flags |= EF_GRATE;
        }
        if hidden {
            e.flags |= EF_SECRET;
        }
        if no_fade {
            e.flags |= EF_NO_FADE;
        }
    }

    fn mark_frontier(&mut self, va: u16, vb: u16) {
        let (va, vb) = if va > vb { (vb, va) } else { (va, vb) };
        if let (_, Some(i)) = self.table.find(&self.edges, va, vb) {
            self.edges[i as usize].flags |= EF_FRONTIER;
        }
    }

    fn add_segment(&mut self, mine: &MineGeom, specials: &[u8], start_seg: usize, s: usize, wall: &dyn Fn(usize, usize) -> Option<AutoWall>) {
        let seg = &mine.segs[s];
        for (sn, side) in seg.sides.iter().enumerate() {
            let mut hidden = false;
            let mut grate = false;
            let mut no_fade = false;
            let mut color: Option<u8> = None;
            if side.child.is_none() {
                color = Some(color::NORMAL);
            }
            match specials.get(s).copied().unwrap_or(special::NOTHING) {
                special::FUELCEN => color = Some(color::FUELCEN),
                special::CONTROLCEN => color = Some(color::CONTROLCEN),
                special::ROBOTMAKER => color = Some(color::ROBOTMAKER),
                _ => {}
            }
            if let Some(w) = wall(s, sn) {
                match w.kind {
                    wall_type::DOOR => {
                        if let Some(c) = key_color(w.keys) {
                            no_fade = true;
                            color = Some(c);
                        } else if !w.hidden {
                            // A plain door: the far side's wall may be the key-coloured one.
                            let other = side.child.and_then(|c| connect_side(mine, s, usize::from(c))).and_then(|(cs, cside)| wall(cs, cside));
                            color = Some(match other.and_then(|o| key_color(o.keys)) {
                                Some(c) => {
                                    no_fade = true;
                                    c
                                }
                                None => color::DOOR,
                            });
                        } else {
                            color = Some(color::NORMAL);
                            hidden = true;
                        }
                    }
                    wall_type::CLOSED => {
                        // Grates draw with their diagonals.
                        color = Some(color::NORMAL);
                        grate = true;
                    }
                    wall_type::BLASTABLE => color = Some(color::DOOR),
                    _ => {}
                }
            }
            if s == start_seg {
                color = Some(color::START);
            }
            let Some(color) = color else { continue };
            let v = side.verts;
            let seg16 = s as u16;
            let sn8 = sn as u8;
            for k in 0..4 {
                self.add_edge(v[k], v[(k + 1) & 3], color, sn8, seg16, hidden, false, no_fade);
            }
            if grate {
                self.add_edge(v[0], v[2], color, sn8, seg16, hidden, true, no_fade);
                self.add_edge(v[1], v[3], color, sn8, seg16, hidden, true, no_fade);
            }
        }
    }

    /// The solid sides of an unvisited segment mark the edges they share with visited
    /// ones as the frontier.
    fn add_unknown_segment(&mut self, mine: &MineGeom, s: usize) {
        for side in &mine.segs[s].sides {
            if side.child.is_none() {
                let v = side.verts;
                for k in 0..4 {
                    self.mark_frontier(v[k], v[(k + 1) & 3]);
                }
            }
        }
    }
}

fn key_color(keys: u8) -> Option<u8> {
    if keys & KEY_BLUE != 0 {
        Some(color::DOOR_BLUE)
    } else if keys & KEY_GOLD != 0 {
        Some(color::DOOR_GOLD)
    } else if keys & KEY_RED != 0 {
        Some(color::DOOR_RED)
    } else {
        None
    }
}

/// The side of `child` that leads back to `seg` (`find_connect_side`).
fn connect_side(mine: &MineGeom, seg: usize, child: usize) -> Option<(usize, usize)> {
    let c = mine.segs.get(child)?;
    c.sides.iter().position(|s| s.child == Some(seg as u16)).map(|side| (child, side))
}

// ---------------------------------------------------------------------------------
// The orbit camera

/// Descent's `fixang` 9000: the default pitch of the map view (about 49 degrees).
pub const PITCH_DEFAULT: f32 = 9000.0 / 65536.0 * TAU;
/// `ZOOM_DEFAULT`, `ZOOM_MIN_VALUE`, `ZOOM_MAX_VALUE`: the orbit distance.
pub const DIST_DEFAULT: f32 = 200.0;
pub const DIST_MIN: f32 = 100.0;
pub const DIST_MAX: f32 = 2000.0;
/// `ZOOM_SPEED_FACTOR`: units per second of forward thrust.
pub const DIST_SPEED: f32 = 1500.0;
/// `SLIDE_SPEED`: units per second of sliding.
pub const SLIDE_SPEED: f32 = 350.0;
/// How far the view target may slide from the ship.
pub const SLIDE_LIMIT: f32 = 1000.0;
/// Turn rates, radians per second: heading, and pitch/bank at half.
pub const TURN_RATE: f32 = PI;
/// Beyond this many units behind the nearest edge, edges are too dim to draw.
pub const FARTHEST: f32 = 1000.0;
/// `Automap_zoom` (0x9000): the same zoom as the game view (`DESCENT_ZOOM`), so the
/// map window projects like the mine view.
pub const AUTOMAP_ZOOM: f32 = DESCENT_ZOOM;
/// Near clip distance for lines (world units).
pub const NEAR: f32 = 1.0;

const PI: f32 = core::f32::consts::PI;
const TAU: f32 = 2.0 * PI;

/// `(sin x, cos x)` without `std`, to ~1e-6.
fn sin_cos(x: f32) -> (f32, f32) {
    let k = (x * (1.0 / TAU) + if x >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32;
    let mut r = x - k * TAU;
    let mut csign = 1.0;
    if r > PI * 0.5 {
        r = PI - r;
        csign = -1.0;
    } else if r < -PI * 0.5 {
        r = -PI - r;
        csign = -1.0;
    }
    let r2 = r * r;
    let s = r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 + r2 * (-1.0 / 5040.0 + r2 * (1.0 / 362_880.0)))));
    let c = 1.0 + r2 * (-0.5 + r2 * (1.0 / 24.0 + r2 * (-1.0 / 720.0 + r2 * (1.0 / 40320.0 - r2 * (1.0 / 3_628_800.0)))));
    (s, c * csign)
}

/// Descent's `vm_angles_2_matrix`: pitch, bank and heading (radians) to a frame.
pub fn angles_to_matrix(pitch: f32, bank: f32, heading: f32) -> Mat3 {
    let (sp, cp) = sin_cos(pitch);
    let (sb, cb) = sin_cos(bank);
    let (sh, ch) = sin_cos(heading);
    let sbsh = sb * sh;
    let cbch = cb * ch;
    let cbsh = cb * sh;
    let sbch = sb * ch;
    Mat3 {
        r: vec3(cbch + sp * sbsh, sb * cp, sp * sbch - cbsh),
        u: vec3(sp * cbsh - sbch, cb * cp, sbsh + sp * cbch),
        f: vec3(sh * cp, -sp, ch * cp),
    }
}

/// `local` (a frame in `base`'s coordinates) expressed in world coordinates
/// (Descent's `vm_matrix_x_matrix(dest, base, local)`).
pub fn compose(base: &Mat3, local: &Mat3) -> Mat3 {
    let w = |v: Vec3| base.r * v.x + base.u * v.y + base.f * v.z;
    Mat3 { r: w(local.r), u: w(local.u), f: w(local.f) }
}

/// The map camera: angles relative to the ship's frame, an orbit distance, and the
/// point it looks at (the ship, unless slid).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomapView {
    pub pitch: f32,
    pub heading: f32,
    pub bank: f32,
    pub dist: f32,
    pub target: Vec3,
}

impl AutomapView {
    pub fn new(player_pos: Vec3) -> Self {
        Self { pitch: PITCH_DEFAULT, heading: 0.0, bank: 0.0, dist: DIST_DEFAULT, target: player_pos }
    }

    /// The fire key: back to the default view.
    pub fn reset(&mut self, player_pos: Vec3) {
        *self = Self::new(player_pos);
    }

    /// Applies one frame of controls (`dt` seconds): `rotate` = (pitch, heading, bank)
    /// and `thrust` = (sideways, up, forward), each -1..1 as the game's `Input`.
    pub fn control(&mut self, player_pos: Vec3, player_orient: &Mat3, rotate: Vec3, thrust: Vec3, dt: f32) {
        self.dist -= thrust.z * DIST_SPEED * dt;
        self.pitch += rotate.x * TURN_RATE * 0.5 * dt;
        self.heading += rotate.y * TURN_RATE * dt;
        self.bank += rotate.z * TURN_RATE * 0.5 * dt;
        if thrust.x != 0.0 || thrust.y != 0.0 {
            let m = self.matrix(player_orient);
            let t = self.target + m.u * (thrust.y * SLIDE_SPEED * dt) + m.r * (thrust.x * SLIDE_SPEED * dt);
            if (t - player_pos).len_sq() <= SLIDE_LIMIT * SLIDE_LIMIT {
                self.target = t;
            }
        }
        self.dist = self.dist.clamp(DIST_MIN, DIST_MAX);
    }

    /// The view frame: the ship's frame turned by the map angles.
    pub fn matrix(&self, player_orient: &Mat3) -> Mat3 {
        compose(player_orient, &angles_to_matrix(self.pitch, self.bank, self.heading))
    }

    /// The camera: `dist` behind the target along the view frame.
    pub fn camera(&self, player_orient: &Mat3) -> Camera {
        let orient = self.matrix(player_orient);
        Camera { pos: self.target - orient.f * self.dist, orient }
    }
}

// ---------------------------------------------------------------------------------
// Drawing

/// A pixel rectangle, `x1`/`y1` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> i32 {
        self.y1 - self.y0
    }
}

/// Where Descent's 320x400 automap page puts things, scaled to a `w` x `h` screen:
/// the map window, the "Automap" title, the level name (inside the map window) and
/// the three help lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub map: Rect,
    pub title: (i32, i32),
    pub name: (i32, i32),
    pub help: [(i32, i32); 3],
}

impl Layout {
    pub fn new(w: usize, h: usize) -> Self {
        let x = |v: i32| v * w as i32 / 320;
        let y = |v: i32| v * h as i32 / 400;
        Self {
            map: Rect { x0: x(16), y0: y(69), x1: x(16 + 288), y1: y(69 + 272) },
            title: (x(40), y(22)),
            name: (x(16 + 5), y(69 + 5)),
            help: [(x(70), y(353)), (x(70), y(369)), (x(70), y(385))],
        }
    }
}

/// The page behind the map: `map.pcx` scaled to the screen, or black.
pub struct Page {
    backdrop: Option<Backdrop>,
    black: u16,
}

impl Page {
    /// `img`: `map.pcx` (drawn with the game palette, as Descent did); `None` clears
    /// to black.
    pub fn new(img: Option<&Image>, w: usize, h: usize, format: PixelFormat) -> Self {
        Self { backdrop: img.map(|i| Backdrop::new(i, w, h, format)), black: 0 }
    }

    pub fn clear(&self, fb: &mut Fb16) {
        match &self.backdrop {
            Some(b) => b.blit(fb, 0, 0),
            None => {
                for y in 0..fb.height {
                    fb.fill(y * fb.stride, fb.width, self.black);
                }
            }
        }
    }
}

/// The page's text: "Automap" in the big font; the level name (green), the level time
/// (right-aligned) inside the map window and the help lines in the small font, as
/// Descent. Fonts are pre-scaled by the HUD's integer factor for the screen.
pub struct PageText {
    big: GlyphSet,
    small: GlyphSet,
    k: i32,
}

/// The help lines under the map.
pub const HELP: [&[u8]; 3] = [b"Turn the ship to turn the map", b"Slide to move the map, thrust to zoom", b"Tab or Esc returns to the game"];

impl PageText {
    /// `big`: `font1-1.fnt` (falls back to `small`), `small`: `font3-1.fnt`. `pal` is
    /// the palette the screen shows (8-bit).
    pub fn new(big: Option<&Font>, small: &Font, w: usize, h: usize, format: PixelFormat, pal: &[[u8; 3]; 256]) -> Self {
        let k = (w / 320).min(h / 200).max(1);
        let g = |f: &Font| if format.is_indexed() { GlyphSet::new_indexed_rgb(f, k, k, pal) } else { GlyphSet::new(f, k, k, format) };
        Self { big: g(big.unwrap_or(small)), small: g(small), k: k as i32 }
    }

    /// Draws the title, `name` and `time` (already formatted) and the help lines.
    pub fn draw(&self, fb: &mut Fb16, layout: &Layout, colors: &Colors, name: &[u8], time: &[u8]) {
        let grey = colors.bright(color::TEXT_GREY);
        let green = colors.bright(color::TEXT_GREEN);
        self.big.draw(fb, layout.title.0, layout.title.1, b"Automap", grey);
        self.small.draw(fb, layout.name.0, layout.name.1, name, green);
        let tw = self.small.text_width(time);
        self.small.draw(fb, layout.map.x1 - 5 * self.k - tw, layout.name.1, time, green);
        for (i, line) in HELP.iter().enumerate() {
            self.small.draw(fb, layout.help[i].0, layout.help[i].1, line, grey);
        }
    }
}

/// `mm:ss` of `secs` into `out` (no allocation).
pub fn format_time(secs: f32, out: &mut [u8; 5]) -> &[u8] {
    let t = if secs < 0.0 { 0 } else { secs as u32 };
    let (m, s) = ((t / 60).min(99), t % 60);
    *out = [b'0' + (m / 10) as u8, b'0' + (m % 10) as u8, b':', b'0' + (s / 10) as u8, b'0' + (s % 10) as u8];
    out
}

/// A sphere marker (hostages, keys).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Marker {
    pub pos: Vec3,
    pub radius: f32,
    pub color: u8,
}

/// The ship, drawn as a sphere with a forward arrow and an up tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ship {
    pub pos: Vec3,
    pub orient: Mat3,
    pub size: f32,
}

/// Per-frame buffers, allocated once per mine.
pub struct Scratch {
    /// Every mine vertex in view space.
    pts: Vec<Vec3>,
    /// Indices of the bright edges, sorted far to near before drawing.
    bright: Vec<u32>,
}

impl Scratch {
    pub fn new(mine: &MineGeom, edges: &AutomapEdges) -> Self {
        Self { pts: alloc::vec![Vec3::ZERO; mine.verts.len()], bright: Vec::with_capacity(edges.edges.len()) }
    }
}

/// Projection into `rect`: Descent's projection at `AUTOMAP_ZOOM` (a vertical half-FOV
/// tangent of `AUTOMAP_ZOOM`, square pixels).
struct Proj {
    rect: Rect,
    cx: f32,
    cy: f32,
    f: f32,
}

impl Proj {
    fn new(rect: Rect) -> Self {
        let f = rect.height() as f32 * 0.5 / AUTOMAP_ZOOM;
        Self { rect, cx: (rect.x0 + rect.x1) as f32 * 0.5, cy: (rect.y0 + rect.y1) as f32 * 0.5, f }
    }

    /// A line between two view-space points, clipped to the near plane and the rect.
    fn line(&self, fb: &mut Fb16, mut a: Vec3, mut b: Vec3, c: u16) {
        if a.z < NEAR && b.z < NEAR {
            return;
        }
        if a.z < NEAR {
            a = a.lerp(b, (NEAR - a.z) / (b.z - a.z));
        } else if b.z < NEAR {
            b = b.lerp(a, (NEAR - b.z) / (a.z - b.z));
        }
        let pa = (self.cx + a.x / a.z * self.f, self.cy - a.y / a.z * self.f);
        let pb = (self.cx + b.x / b.z * self.f, self.cy - b.y / b.z * self.f);
        line2(fb, self.rect, pa, pb, c);
    }

    /// A circle of world radius `r` around view-space `p` (Descent's `g3_draw_sphere`).
    fn sphere(&self, fb: &mut Fb16, p: Vec3, r: f32, c: u16) {
        if p.z < NEAR {
            return;
        }
        let (cx, cy) = (self.cx + p.x / p.z * self.f, self.cy - p.y / p.z * self.f);
        let rs = r / p.z * self.f;
        if rs < 1.0 {
            line2(fb, self.rect, (cx, cy), (cx + 1.0, cy), c);
            return;
        }
        let n = if rs < 6.0 { 8 } else { 16 };
        let mut prev = (cx + rs, cy);
        for i in 1..=n {
            let (s, co) = sin_cos(i as f32 * TAU / n as f32);
            let q = (cx + rs * co, cy + rs * s);
            line2(fb, self.rect, prev, q, c);
            prev = q;
        }
    }
}

/// Liang-Barsky clip of a screen-space segment to `rect`, then a Bresenham line.
pub fn line2(fb: &mut Fb16, rect: Rect, a: (f32, f32), b: (f32, f32), c: u16) {
    let (x0, y0) = (rect.x0 as f32, rect.y0 as f32);
    let (x1, y1) = (rect.x1 as f32 - 1.0, rect.y1 as f32 - 1.0);
    if x1 < x0 || y1 < y0 {
        return;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    // Each boundary: p * t <= q.
    for (p, q) in [(-dx, a.0 - x0), (dx, x1 - a.0), (-dy, a.1 - y0), (dy, y1 - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    let ax = (a.0 + dx * t0 + 0.5) as i32;
    let ay = (a.1 + dy * t0 + 0.5) as i32;
    let bx = (a.0 + dx * t1 + 0.5) as i32;
    let by = (a.1 + dy * t1 + 0.5) as i32;
    bresenham(fb, rect, ax, ay, bx, by, c);
}

fn bresenham(fb: &mut Fb16, rect: Rect, mut x0: i32, mut y0: i32, x1: i32, y1: i32, c: u16) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let stride = fb.stride;
    loop {
        if x0 >= rect.x0 && x0 < rect.x1 && y0 >= rect.y0 && y0 < rect.y1 && (x0 as usize) < fb.width && (y0 as usize) < fb.height {
            fb.fill(y0 as usize * stride + x0 as usize, 1, c);
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

/// Draws the map into `rect`: the edges, the ship and the markers, from `cam`
/// (`AutomapView::camera`).
pub fn draw(fb: &mut Fb16, rect: Rect, mine: &MineGeom, edges: &AutomapEdges, cam: &Camera, colors: &Colors, scratch: &mut Scratch, ship: &Ship, markers: &[Marker]) {
    let proj = Proj::new(rect);
    for (i, v) in mine.verts.iter().enumerate() {
        scratch.pts[i] = cam.to_view(*v);
    }
    scratch.bright.clear();
    let mut min_z = f32::MAX;
    for (i, e) in edges.edges.iter().enumerate() {
        if e.flags & EF_TOO_FAR != 0 {
            continue;
        }
        if e.flags & EF_FRONTIER != 0 && e.flags & EF_SECRET == 0 && e.color == color::NORMAL {
            continue;
        }
        let (va, vb) = (usize::from(e.verts[0]), usize::from(e.verts[1]));
        let (pa, pb) = (scratch.pts[va], scratch.pts[vb]);
        if pb.z < min_z {
            min_z = pb.z;
        }
        if pa.z < NEAR && pb.z < NEAR {
            continue;
        }
        // Which of the edge's sides show the viewer their outer face.
        let world = mine.verts[va];
        let (mut facing, mut away) = (0, 0);
        let mut j = 0;
        while j < usize::from(e.faces) && (facing == 0 || away == 0) {
            let n = mine.segs[usize::from(e.segs[j])].sides[usize::from(e.sides[j])].normals[0];
            if n.dot(cam.pos - world) > 0.0 {
                away += 1;
            } else {
                facing += 1;
            }
            j += 1;
        }
        if facing > 0 && away > 0 {
            scratch.bright.push(i as u32);
        } else if e.flags & (EF_DEFINING | EF_GRATE) != 0 {
            if facing == 0 {
                let c = if e.flags & EF_NO_FADE != 0 { colors.bright(e.color) } else { colors.faded(e.color, 8) };
                proj.line(fb, pa, pb, c);
            } else {
                scratch.bright.push(i as u32);
            }
        }
    }
    if min_z < 0.0 {
        min_z = 0.0;
    }
    // Far to near, so near lines win where they cross.
    let pts = &scratch.pts;
    let el = &edges.edges;
    scratch.bright.sort_unstable_by(|&a, &b| {
        let za = pts[usize::from(el[a as usize].verts[0])].z;
        let zb = pts[usize::from(el[b as usize].verts[0])].z;
        zb.partial_cmp(&za).unwrap_or(core::cmp::Ordering::Equal)
    });
    for &i in &scratch.bright {
        let e = &edges.edges[i as usize];
        let pa = scratch.pts[usize::from(e.verts[0])];
        let pb = scratch.pts[usize::from(e.verts[1])];
        let dist = (pa.z - min_z).max(0.0);
        if dist >= FARTHEST {
            continue;
        }
        let c = if e.flags & EF_NO_FADE != 0 { colors.bright(e.color) } else { colors.faded(e.color, ((1.0 - dist / FARTHEST) * 31.0) as usize) };
        proj.line(fb, pa, pb, c);
    }
    // The ship: a sphere, an arrow along its forward vector, a tick along its up vector.
    let c = colors.bright(color::PLAYER);
    let centre = cam.to_view(ship.pos);
    proj.sphere(fb, centre, ship.size, c);
    let tip = cam.to_view(ship.pos + ship.orient.f * (ship.size * 3.0));
    proj.line(fb, centre, tip, c);
    for side in [1.0, -1.0] {
        let head = cam.to_view(ship.pos + ship.orient.f * (ship.size * 2.0) + ship.orient.r * (ship.size * side));
        proj.line(fb, tip, head, c);
    }
    let up = cam.to_view(ship.pos + ship.orient.u * (ship.size * 2.0));
    proj.line(fb, centre, up, c);
    for m in markers {
        proj.sphere(fb, cam.to_view(m.pos), m.radius, colors.bright(m.color));
    }
}

/// Distance from `a` to `b` (for callers checking the slide limit).
pub fn dist(a: Vec3, b: Vec3) -> f32 {
    sqrt((a - b).len_sq())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascent_formats::level::{Level, Segment, SIDES};

    /// Two cubes of side 20 along z: segment 0 at z 0..20, segment 1 at z 20..40,
    /// joined through 0's back side (4) and 1's front side (5).
    fn two_cubes() -> MineGeom {
        // Descent's vertex order: 0..3 the front face, 4..7 the back face.
        let cube = |z0: f32| -> [[i32; 3]; 8] {
            let f = |v: f32| (v * 65536.0) as i32;
            [
                [f(0.0), f(20.0), f(z0)],
                [f(20.0), f(20.0), f(z0)],
                [f(20.0), f(0.0), f(z0)],
                [f(0.0), f(0.0), f(z0)],
                [f(0.0), f(20.0), f(z0 + 20.0)],
                [f(20.0), f(20.0), f(z0 + 20.0)],
                [f(20.0), f(0.0), f(z0 + 20.0)],
                [f(0.0), f(0.0), f(z0 + 20.0)],
            ]
        };
        let a = cube(0.0);
        let b = cube(20.0);
        let mut vertices: Vec<[i32; 3]> = a.to_vec();
        vertices.extend_from_slice(&b[4..]);
        let mut s0 = Segment { verts: [0, 1, 2, 3, 4, 5, 6, 7], ..Default::default() };
        s0.children[4] = Some(1);
        let mut s1 = Segment { verts: [4, 5, 6, 7, 8, 9, 10, 11], ..Default::default() };
        s1.children[5] = Some(0);
        let level = Level { version: 1, vertices, segments: alloc::vec![s0, s1], gamedata_range: 0..0 };
        let mine = MineGeom::new(&level, None);
        assert_eq!(SIDES, 6);
        // Normals point inwards: the centre is inside.
        assert!(mine.contains(0, mine.segs[0].center, 0.0), "cube winding");
        assert!(mine.contains(1, mine.segs[1].center, 0.0), "cube winding");
        mine
    }

    #[test]
    fn edges_are_deduped_and_frontier_marked() {
        let mine = two_cubes();
        let specials = [0u8, 0];
        let none = |_: usize, _: usize| None;
        // Both visited: 20 unique edges (two cubes share 4), each shared edge seen from
        // sides of both segments; the 4 edges along the join are not defining (the
        // walls on either side are coplanar).
        let all = AutomapEdges::build(&mine, &specials, 99, 0, &|_| true, &none);
        assert_eq!(all.edges.len(), 20);
        assert!(all.edges.iter().all(|e| e.faces >= 2), "every cube edge is on two sides");
        assert_eq!(all.edges.iter().filter(|e| !e.is_defining()).count(), 4);
        assert!(all.edges.iter().all(|e| !e.is_frontier()));
        assert_eq!(all.max_depth, 2);
        assert_eq!(all.depth(1), 2);
        // Only segment 0 visited: its 12 edges, the 4 on the open side are the frontier.
        let part = AutomapEdges::build(&mine, &specials, 0, 0, &|s| s == 0, &none);
        assert_eq!(part.edges.len(), 12);
        assert_eq!(part.edges.iter().filter(|e| e.is_frontier()).count(), 4);
        assert!(part.edges.iter().all(|e| e.color == color::START));
        // A blue door on the join colours its edges and never fades.
        let door = |s: usize, side: usize| (s == 0 && side == 4).then_some(AutoWall { kind: wall_type::DOOR, keys: KEY_BLUE, hidden: false });
        let d = AutomapEdges::build(&mine, &specials, 99, 0, &|_| true, &door);
        let blue: Vec<&Edge> = d.edges.iter().filter(|e| e.color == color::DOOR_BLUE).collect();
        assert_eq!(blue.len(), 4);
        assert!(blue.iter().all(|e| e.no_fade()));
        // The segment limit hides the far cube.
        let mut lim = AutomapEdges::build(&mine, &specials, 99, 0, &|_| true, &none);
        lim.set_limit(1);
        assert_eq!(lim.edges.iter().filter(|e| e.flags & EF_TOO_FAR != 0).count(), 8);
    }

    #[test]
    fn lines_are_clipped_to_the_rect() {
        let mut px = alloc::vec![0u8; 40 * 30];
        let mut fb = Fb16::new8(&mut px, 40, 30, 40);
        let rect = Rect { x0: 10, y0: 5, x1: 30, y1: 25 };
        // A long diagonal through the rect: pixels only inside it, and some there.
        line2(&mut fb, rect, (-50.0, -40.0), (90.0, 70.0), 7);
        let inside = |x: usize, y: usize| x >= 10 && x < 30 && y >= 5 && y < 25;
        let mut n = 0;
        for y in 0..30 {
            for x in 0..40 {
                if px[y * 40 + x] != 0 {
                    assert!(inside(x, y), "pixel outside the rect at {x},{y}");
                    n += 1;
                }
            }
        }
        assert!(n >= 15, "{n} pixels drawn");
        // Entirely outside: nothing.
        px.fill(0);
        let mut fb = Fb16::new8(&mut px, 40, 30, 40);
        line2(&mut fb, rect, (0.0, 0.0), (5.0, 29.0), 7);
        assert!(fb.pixels8().iter().all(|&p| p == 0));
        // A horizontal line clipped at both ends spans exactly the rect's width.
        line2(&mut fb, rect, (-100.0, 10.0), (100.0, 10.0), 9);
        assert_eq!(fb.pixels8()[10 * 40..11 * 40].iter().filter(|&&p| p == 9).count(), 20);
        // The near plane: a segment entirely behind the camera draws nothing, one
        // crossing it draws something.
        px.fill(0);
        let mut fb = Fb16::new8(&mut px, 40, 30, 40);
        let proj = Proj::new(rect);
        proj.line(&mut fb, vec3(0.0, 0.0, -5.0), vec3(1.0, 0.0, -3.0), 3);
        assert!(fb.pixels8().iter().all(|&p| p == 0));
        proj.line(&mut fb, vec3(0.0, 0.0, -5.0), vec3(1.0, 0.0, 10.0), 3);
        assert!(fb.pixels8().iter().any(|&p| p == 3));
    }

    #[test]
    fn orbit_camera_sits_behind_the_target() {
        let v = AutomapView::new(vec3(10.0, 0.0, 0.0));
        let cam = v.camera(&Mat3::IDENTITY);
        assert!((dist(cam.pos, v.target) - DIST_DEFAULT).abs() < 1e-2);
        // Looking at the target.
        let to = cam.to_view(v.target);
        assert!(to.x.abs() < 1e-2 && to.y.abs() < 1e-2 && (to.z - DIST_DEFAULT).abs() < 1e-2);
        // The frame stays orthonormal.
        let m = cam.orient;
        assert!((m.r.len() - 1.0).abs() < 1e-4 && (m.u.len() - 1.0).abs() < 1e-4 && (m.f.len() - 1.0).abs() < 1e-4);
        assert!(m.r.dot(m.u).abs() < 1e-4 && m.u.dot(m.f).abs() < 1e-4);
        // Zoom clamps.
        let mut v2 = v;
        v2.control(v.target, &Mat3::IDENTITY, Vec3::ZERO, vec3(0.0, 0.0, 1.0), 10.0);
        assert_eq!(v2.dist, DIST_MIN);
        v2.control(v.target, &Mat3::IDENTITY, Vec3::ZERO, vec3(0.0, 0.0, -1.0), 10.0);
        assert_eq!(v2.dist, DIST_MAX);
    }
}
