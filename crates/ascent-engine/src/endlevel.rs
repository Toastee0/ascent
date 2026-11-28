//! The exit sequence (Descent's `endlevel.c`): after the player flies through the exit
//! trigger, the ship flies itself down the exit tunnel while explosions chase it, a
//! camera overtakes it and looks back, the ship bursts out onto the planet surface, the
//! mine blows up behind it (the exit structure swaps for its wreck) and the camera
//! watches it fly off.
//!
//! Stages, as `Endlevel_sequence`:
//! - `Flythrough`: autopilot along the tunnel at 50 units/s, seen from the cockpit;
//!   small explosions on the tunnel walls ahead, big ones behind the ship.
//! - `Lookback`: a third of the way down the tunnel a camera starts 7 units ahead of
//!   the ship, flies on at 5/4 of its speed (for 2 s, then at its speed), a quarter of
//!   the tunnel's width off centre, looking back at the ship.
//! - `Outside`: once the camera reaches the last tunnel segment the view is the surface
//!   (2 s): the camera drifts back and down and banks level with the exit; when the
//!   ship crosses the tunnel mouth the mine explodes (big fireball, sound) and its
//!   lights go out.
//! - `Stopped`: the ship turns towards the space station (3 s).
//! - Descent 1 shipped with `SHORT_SEQUENCE`: the sequence ends here (`Done`). With
//!   `EndLevel::short_sequence` off, `Panning` (the camera turns onto the ship) and
//!   `Chasing` (follows it to the station) run as in the source.
//!
//! The sequence is the original's frame code run at the game's fixed tick (1/60 or
//! 1/30 s); the rest of the world (explosion clips, robots, which are switched off as
//! `SUSP_ROBOTS` does) keeps going through `Game::step`.
//!
//! Hooks the game loop needs (`game.rs` is not touched here): when `Event::LevelEnd`
//! arrives for a normal exit (not the secret exit, and not when the mine blew up),
//! `Game::start_endlevel` with the level's `.end` data and exit side; then, every frame,
//! `Game::endlevel_tick` until it returns `EndStage::Done`, drawing from the
//! `EndLevel` accessors (`camera`, `inside`, `ship`, `exit_model`, `exit_destroyed`,
//! `external_explosion`, the surface placement).

use alloc::vec::Vec;
use ascent_formats::endlevel::EndLevelData;
use ascent_formats::gamedata::obj_type;
use ascent_render::geom::MineGeom;
use ascent_render::math::{vec3, Mat3, Vec3};
use ascent_render::terrain::{OutsideScene, Terrain, SATELLITE_DIST, STATION_DIST};
use ascent_render::{Camera, TexKey};

use crate::api::{Event, Input};
use crate::fvi::HitKind;
use crate::game::Game;
use crate::mathx::{atan2, sin_cos, TAU};
use crate::object::{Movement, ObjId, Object, Render};

/// `FLY_SPEED`: units per second down the tunnel.
pub const FLY_SPEED: f32 = 50.0;
/// `FLY_ACCEL`: units per second per second towards the desired speed.
pub const FLY_ACCEL: f32 = 5.0;
/// `MAX_ANGSTEP`: the flythrough turns at most a quarter turn a second (angle units).
const MAX_ANGSTEP: f32 = 16384.0;
/// `MAX_SLIDE_PER_SEGMENT`: how far the camera's off-centre offset may grow per segment.
const MAX_SLIDE_PER_SEGMENT: f32 = 1.0;
/// `CHASE_TURN_RATE` (0x4000 / 4): a sixteenth of a turn per second, in angle units.
const CHASE_TURN_RATE: f32 = 4096.0;
/// `MIN_D` (0x100) in `find_exit_side`.
const MIN_D: f32 = 256.0 / 65536.0;
pub const VCLIP_BIG_PLAYER_EXPLOSION: i16 = 58;
pub const VCLIP_SMALL_EXPLOSION: i16 = 2;
/// `SOUND_BIG_ENDLEVEL_EXPLOSION` and `SOUND_TUNNEL_EXPLOSION` (both `SOUND_EXPLODING_WALL`).
pub const SOUND_BIG_ENDLEVEL_EXPLOSION: i16 = 31;
pub const SOUND_TUNNEL_EXPLOSION: i16 = 31;
/// The surface is pitched by this much against the exit (`exit_angles.p`, -0xa00).
const EXIT_PITCH: f32 = -2560.0;
/// Descent's `Side_opposite`.
const SIDE_OPPOSITE: [usize; 6] = [2, 3, 0, 1, 5, 4];
const WTOP: usize = 1;
const WBOTTOM: usize = 3;
const WBACK: usize = 4;
const WFRONT: usize = 5;
/// The ship flies in this far ahead of its centre when seen from the cockpit
/// (`Viewer->size * 3 / 4` forward).
const EYE_FORWARD: f32 = 0.75;
/// A sequence that never reaches its end (a broken tunnel) gives up after this long.
const MAX_SECONDS: f32 = 60.0;

/// `Endlevel_sequence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EndStage {
    Flythrough,
    Lookback,
    Outside,
    Stopped,
    Panning,
    Chasing,
    Done,
}

impl EndStage {
    /// Every stage, in order (`stage as usize` indexes it).
    pub const ALL: [EndStage; 7] = [EndStage::Flythrough, EndStage::Lookback, EndStage::Outside, EndStage::Stopped, EndStage::Panning, EndStage::Chasing, EndStage::Done];

    pub fn from_index(i: usize) -> Option<EndStage> {
        Self::ALL.get(i).copied()
    }

    pub fn name(self) -> &'static str {
        match self {
            EndStage::Flythrough => "flythrough",
            EndStage::Lookback => "lookback",
            EndStage::Outside => "outside",
            EndStage::Stopped => "stopped",
            EndStage::Panning => "panning",
            EndStage::Chasing => "chasing",
            EndStage::Done => "done",
        }
    }

    /// Drawn inside the mine (the portal renderer) rather than on the surface.
    pub fn inside(self) -> bool {
        matches!(self, EndStage::Flythrough | EndStage::Lookback)
    }
}

/// Pitch, bank, heading in Descent's 16-bit angle units (65536 = one turn), held as
/// f32 and wrapped to -32768..32768 on every store as the `short` fields wrap.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Angles {
    pub p: f32,
    pub b: f32,
    pub h: f32,
}

fn wrap(a: f32) -> f32 {
    let mut a = a;
    while a >= 32768.0 {
        a -= 65536.0;
    }
    while a < -32768.0 {
        a += 65536.0;
    }
    a
}

const UNIT_TO_RAD: f32 = TAU / 65536.0;
const RAD_TO_UNIT: f32 = 65536.0 / TAU;

/// `vm_angles_2_matrix`.
pub fn angles_to_matrix(a: Angles) -> Mat3 {
    let (sp, cp) = sin_cos(a.p * UNIT_TO_RAD);
    let (sb, cb) = sin_cos(a.b * UNIT_TO_RAD);
    let (sh, ch) = sin_cos(a.h * UNIT_TO_RAD);
    let (sbsh, cbch, cbsh, sbch) = (sb * sh, cb * ch, cb * sh, sb * ch);
    Mat3 {
        r: vec3(cbch + sp * sbsh, sb * cp, sp * sbch - cbsh),
        u: vec3(sp * cbsh - sbch, cb * cp, sbsh + sp * cbch),
        f: vec3(sh * cp, -sp, ch * cp),
    }
}

/// `vm_extract_angles_matrix`.
pub fn extract_angles(m: &Mat3) -> Angles {
    let h = if m.f.x == 0.0 && m.f.z == 0.0 { 0.0 } else { atan2(m.f.x, m.f.z) };
    let (sh, ch) = sin_cos(h);
    let cp = if sh.abs() > ch.abs() { m.f.x / sh } else { m.f.z / ch };
    let p = if cp == 0.0 && m.f.y == 0.0 { 0.0 } else { atan2(-m.f.y, cp) };
    let b = if cp == 0.0 { 0.0 } else { atan2(m.r.y / cp, m.u.y / cp) };
    Angles { p: wrap(p * RAD_TO_UNIT), b: wrap(b * RAD_TO_UNIT), h: wrap(h * RAD_TO_UNIT) }
}

/// `vm_extract_angles_vector`: heading and pitch of a direction, no bank.
pub fn vector_angles(v: Vec3) -> Angles {
    let v = v.normalized();
    if v.len_sq() == 0.0 {
        return Angles::default();
    }
    let h = if v.x == 0.0 && v.z == 0.0 { 0.0 } else { atan2(v.x, v.z) };
    let cp = ascent_render::math::sqrt((1.0 - v.y * v.y).max(0.0));
    Angles { p: wrap(atan2(-v.y, cp) * RAD_TO_UNIT), b: 0.0, h: wrap(h * RAD_TO_UNIT) }
}

/// `delta_ang`: the shorter of `a - b` and `b - a` (wrapped); in practice `b - a`.
fn delta_ang(a: f32, b: f32) -> f32 {
    let (d0, d1) = (wrap(a - b), wrap(b - a));
    if d0.abs() < d1.abs() {
        d0
    } else {
        d1
    }
}

/// Rows of `src1` read in `src0`'s frame (`vm_matrix_x_matrix`).
fn mat_mul(src0: &Mat3, src1: &Mat3) -> Mat3 {
    let w = |v: Vec3| src0.r * v.x + src0.u * v.y + src0.f * v.z;
    Mat3 { r: w(src1.r), u: w(src1.u), f: w(src1.f) }
}

fn transpose(m: &Mat3) -> Mat3 {
    Mat3 { r: vec3(m.r.x, m.u.x, m.f.x), u: vec3(m.r.y, m.u.y, m.f.y), f: vec3(m.r.z, m.u.z, m.f.z) }
}

/// `chase_angles`: turns `cur` towards `desired` at `CHASE_TURN_RATE`, taking the
/// flipped equivalent (pitch through the pole) when that is closer. Returns the
/// p, b, h bits (1, 2, 4) of the angles that arrived.
fn chase_angles(cur: &mut Angles, desired: &Angles, dt: f32) -> u8 {
    let mut d = Angles { p: desired.p - cur.p, b: desired.b - cur.b, h: desired.h - cur.h };
    let total = d.p.abs() + d.b.abs() + d.h.abs();
    let alt = Angles { p: wrap(32768.0 - cur.p), b: wrap(cur.b + 32768.0), h: wrap(cur.h + 32768.0) };
    let ad = Angles { p: desired.p - alt.p, b: desired.b - alt.b, h: desired.h - alt.h };
    if ad.p.abs() + ad.b.abs() + ad.h.abs() < total {
        *cur = alt;
        d = ad;
    }
    let turn = dt * CHASE_TURN_RATE;
    let mut mask = 0;
    let mut one = |c: &mut f32, d: f32, want: f32, bit: u8| {
        if d.abs() < turn {
            *c = want;
            mask |= bit;
        } else {
            *c = wrap(*c + if d > 0.0 { turn } else { -turn });
        }
    };
    one(&mut cur.p, d.p, desired.p, 1);
    one(&mut cur.b, d.b, desired.b, 2);
    one(&mut cur.h, d.h, desired.h, 4);
    mask
}

/// What a side of a segment leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Child {
    Seg(usize),
    Exit,
    Solid,
}

/// One autopiloted thing (`flythrough_data` plus the object's position).
#[derive(Debug, Clone, Copy)]
pub struct Flyer {
    pub pos: Vec3,
    pub orient: Mat3,
    pub seg: usize,
    last_pos: Vec3,
    angles: Angles,
    /// Units per second.
    step: Vec3,
    /// Angle units per second (p, b, h).
    angstep: Angles,
    pub speed: f32,
    first_time: bool,
    offset_frac: f32,
    offset_dist: f32,
}

impl Flyer {
    fn new(pos: Vec3, orient: Mat3, seg: usize, last_pos: Vec3, speed: f32) -> Self {
        Flyer {
            pos,
            orient,
            seg,
            last_pos,
            angles: Angles::default(),
            step: Vec3::ZERO,
            angstep: Angles::default(),
            speed,
            first_time: true,
            offset_frac: 0.0,
            offset_dist: 0.0,
        }
    }
}

/// The big fireball at the tunnel mouth (`external_explosion`).
#[derive(Debug, Clone, Copy)]
struct Fireball {
    pos: Vec3,
    size: f32,
    vclip: u16,
    time: f32,
    life: f32,
}

/// The state of one exit sequence (Descent keeps it in globals; here the game loop
/// holds it next to its `Game`).
#[derive(Debug, Clone)]
pub struct EndLevel {
    /// Stop after `Stopped`, as the shipped game (`SHORT_SEQUENCE`). Off: also pan and
    /// chase the ship to the station.
    pub short_sequence: bool,
    stage: EndStage,
    pub exit_seg: usize,
    pub exit_side: usize,
    pub transition_seg: usize,
    pub tunnel_length: usize,
    /// The tunnel's segments in order, from the player's segment at the trigger to the
    /// exit segment. The flyers follow it (`fly`): Descent re-derives the way on at
    /// every segment from the direction of motion, and once a flyer drifted into a
    /// segment beside the tunnel (the camera flies off centre; a long tunnel has side
    /// rooms) that rule took it on a tour of the mine until MAX_SECONDS. Carc's real
    /// NV1, level 2: 615 frames, 96 s at 4.5 fps (2026-11-06).
    path: Vec<usize>,
    /// `mine_exit_point` (the exit segment's centre), `mine_side_exit_point`,
    /// `mine_ground_exit_point`, `mine_exit_orient`.
    pub exit_point: Vec3,
    pub side_exit_point: Vec3,
    pub ground_exit_point: Vec3,
    pub exit_orient: Mat3,
    /// `surface_orient`: the terrain grid's frame.
    pub surface: Mat3,
    /// `(exit_point_bmx, exit_point_bmy)`.
    pub exit_cell: (i32, i32),
    pub satellite_pos: Vec3,
    pub satellite_up: Vec3,
    pub satellite_size: f32,
    pub station_pos: Vec3,
    cur_fly_speed: f32,
    desired_fly_speed: f32,
    ship: Flyer,
    cam: Flyer,
    timer: f32,
    explosion_wait1: f32,
    explosion_wait2: f32,
    bank_rate: f32,
    sound_count: u32,
    outside_mine: bool,
    fireball: Option<Fireball>,
    mine_destroyed: bool,
    player_angles: Angles,
    camera_angles: Angles,
    accum: f32,
    /// Seconds since the start, and since the current stage began.
    pub time: f32,
    pub stage_time: f32,
    /// When each stage began (seconds since the start), `None` if not reached.
    pub stage_started: [Option<f32>; 7],
    player_model: Option<u16>,
    ship_size: f32,
}

impl EndLevel {
    pub fn stage(&self) -> EndStage {
        self.stage
    }

    /// Draw the mine (portal renderer) rather than the surface.
    pub fn inside(&self) -> bool {
        self.stage.inside()
    }

    /// The view: camera and the segment to start the mine's traversal in. Inside: the
    /// cockpit (flythrough), then the camera looking back at the ship. Outside: the
    /// camera; its segment is the exit segment (the mine seen through the tunnel mouth).
    pub fn camera(&self, mine: &MineGeom) -> (Camera, usize) {
        match self.stage {
            EndStage::Flythrough => {
                let pos = self.ship.pos + self.ship.orient.f * (self.ship_size() * EYE_FORWARD);
                let seg = local_seg(mine, self.ship.seg, pos).unwrap_or(self.ship.seg);
                (Camera { pos, orient: self.ship.orient }, seg)
            }
            EndStage::Lookback => {
                // The camera flies forwards and looks backwards (heading turned 180).
                let o = &self.cam.orient;
                let seg = local_seg(mine, self.cam.seg, self.cam.pos).unwrap_or(self.cam.seg);
                (Camera { pos: self.cam.pos, orient: Mat3 { r: -o.r, u: o.u, f: -o.f } }, seg)
            }
            _ => (Camera { pos: self.cam.pos, orient: self.cam.orient }, self.exit_seg),
        }
    }

    fn ship_size(&self) -> f32 {
        self.ship_size
    }

    /// The ship's position and orientation.
    pub fn ship(&self) -> (Vec3, Mat3) {
        (self.ship.pos, self.ship.orient)
    }

    /// The ship's model (`None`: no model in this data set).
    pub fn ship_model(&self) -> Option<u16> {
        self.player_model
    }

    /// Where the exit structure stands (`draw_exit_model`: 15 units out along the exit
    /// segment's forward axis) and its orientation.
    pub fn exit_model(&self) -> (Vec3, Mat3) {
        (self.exit_point + self.exit_orient.f * 15.0, self.exit_orient)
    }

    /// The mine has blown up: draw the destroyed exit model.
    pub fn exit_destroyed(&self) -> bool {
        self.mine_destroyed
    }

    /// The ship has left the mine and the mine's lights went out (`flash_scale = 0`).
    pub fn lights_out(&self) -> bool {
        self.outside_mine
    }

    /// The big fireball at the tunnel mouth while it plays: (position, half width,
    /// half height, game bitmap of the current frame).
    pub fn external_explosion(&self, g: &Game) -> Option<(Vec3, f32, f32, u16)> {
        let fb = self.fireball?;
        let v = g.tables.vclips.get(usize::from(fb.vclip))?;
        if v.frames.is_empty() {
            return None;
        }
        let f = if v.frame_time > 0.0 { ((fb.time / v.frame_time) as usize).min(v.frames.len() - 1) } else { 0 };
        let (hw, hh) = if v.aspect > 1.0 { (fb.size, fb.size / v.aspect) } else { (fb.size * v.aspect, fb.size) };
        Some((fb.pos, hw, hh, v.frames[f]))
    }
}

/// What the outside view draws with besides the sequence's own state: the level's
/// terrain and the textures the platform registered for it.
pub struct OutsideAssets<'a> {
    pub terrain: &'a Terrain,
    pub terrain_tex: TexKey,
    /// The satellite bitmap (`None`: not drawn).
    pub satellite_tex: Option<TexKey>,
    /// `ascent_render::terrain::starfield`.
    pub stars: &'a [Vec3],
    /// A flat white texture for the stars.
    pub star_tex: TexKey,
    /// Pixels per star.
    pub star_size: f32,
}

impl EndLevel {
    /// The surface scene as it stands now, for `ascent_render::terrain::render_outside`.
    pub fn outside_scene<'a>(&self, g: &Game, a: &OutsideAssets<'a>) -> OutsideScene<'a> {
        let objs = &g.tables.objects;
        let exit_model = if self.mine_destroyed { objs.exit_destroyed_model.or(objs.exit_model) } else { objs.exit_model };
        let (epos, eor) = self.exit_model();
        OutsideScene {
            terrain: a.terrain,
            terrain_tex: a.terrain_tex,
            ground: self.ground_exit_point,
            surface: self.surface,
            exit_cell: self.exit_cell,
            stars: a.stars,
            star_tex: a.star_tex,
            star_size: a.star_size,
            satellite: a.satellite_tex.map(|t| (self.satellite_pos, self.satellite_up, self.satellite_size, t)),
            exit_model: exit_model.map(|m| (m, epos, eor)),
            explosion: self.external_explosion(g),
            ship: self.player_model.map(|m| (m, self.ship.pos, self.ship.orient)),
        }
    }
}

fn opposite(side: usize) -> usize {
    SIDE_OPPOSITE[side % 6]
}

/// The segment holding `p`: `hint`, else one of its neighbours (`update_object_seg`
/// keeps the old segment when the point is in neither).
fn local_seg(mine: &MineGeom, hint: usize, p: Vec3) -> Option<usize> {
    let sg = mine.segs.get(hint)?;
    if mine.contains(hint, p, 1e-3) {
        return Some(hint);
    }
    sg.sides.iter().filter_map(|s| s.child.map(usize::from)).find(|&c| mine.contains(c, p, 1e-3))
}

/// `matt_find_connect_side`: through which side of `seg0` is `seg1`.
fn connect_side(mine: &MineGeom, seg0: usize, seg1: usize) -> Option<usize> {
    (0..6).rev().find(|&s| mine.segs[seg0].sides[s].child.map(usize::from) == Some(seg1))
}

impl Game {
    fn child_of(&self, el_exit: (usize, usize), seg: usize, side: usize) -> Child {
        if (seg, side) == el_exit {
            return Child::Exit;
        }
        match self.mine.segs.get(seg).and_then(|s| s.sides[side].child) {
            Some(c) => Child::Seg(usize::from(c)),
            None => Child::Solid,
        }
    }

    /// `find_exit_side`: the open side most in line with the way the object is moving.
    fn find_exit_side(&self, exit: (usize, usize), f: &Flyer) -> usize {
        let mut pref = (f.pos - f.last_pos).normalized();
        if pref.len_sq() == 0.0 {
            pref = f.orient.f;
        }
        let center = self.mine.segs[f.seg].center;
        let mut best = (-2.0f32, usize::MAX);
        for i in (0..6).rev() {
            if self.child_of(exit, f.seg, i) == Child::Solid {
                continue;
            }
            let sv = (self.mine.side_center(f.seg, i) - center).normalized();
            let mut d = sv.dot(pref);
            if d.abs() < MIN_D {
                d = 0.0;
            }
            if d > best.0 {
                best = (d, i);
            }
        }
        if best.1 == usize::MAX {
            0
        } else {
            best.1
        }
    }

    /// `start_endlevel_sequence`: begins the exit sequence for a player who has just
    /// flown through the exit trigger. `exit` is the mine's exit side (the side whose
    /// child is -2: `ascent_formats::endlevel::find_exit`). `None` when Descent would
    /// skip the sequence: the player is dead, or the way on from here is not a tunnel
    /// that ends at the exit.
    pub fn start_endlevel(&mut self, end: &EndLevelData, exit: (u16, u8)) -> Option<EndLevel> {
        let ex = (usize::from(exit.0), usize::from(exit.1) % 6);
        if self.player.dead || ex.0 >= self.mine.segs.len() {
            return None;
        }
        let p = *self.objects.get(self.player_id)?;
        let pseg = usize::from(p.segment);
        // Where the player came from: one tick back along its velocity (Descent's
        // `last_pos`), or straight behind it when it is not moving.
        let back = if p.phys.velocity.len_sq() > 1e-6 { p.phys.velocity * self.tick } else { p.orient.f };
        let ship = Flyer::new(p.pos, p.orient, pseg, p.pos - back, FLY_SPEED);

        // Count the tunnel's segments: on through opposite sides until the exit. The side
        // to start through: the one the ship is moving towards if a tunnel to the exit
        // starts there, else any open side that has one (a player sliding sideways into
        // the trigger used to send the sequence the way it was sliding).
        let straight_to_exit = |first: usize| -> bool {
            let (mut old, mut seg, mut steps) = (pseg, first, 0usize);
            loop {
                let Some(entry) = connect_side(&self.mine, seg, old) else { return false };
                match self.child_of(ex, seg, opposite(entry)) {
                    Child::Seg(s) => {
                        old = seg;
                        seg = s;
                    }
                    Child::Exit => return seg == ex.0,
                    Child::Solid => return false,
                }
                steps += 1;
                if steps > self.mine.segs.len() {
                    return false;
                }
            }
        };
        let preferred = self.find_exit_side(ex, &ship);
        let mut side = usize::MAX;
        for s in core::iter::once(preferred).chain(0..6) {
            if let Child::Seg(c) = self.child_of(ex, pseg, s) {
                if straight_to_exit(c) {
                    side = s;
                    break;
                }
            }
        }
        if side == usize::MAX {
            return None;
        }
        let first = match self.child_of(ex, pseg, side) {
            Child::Seg(s) => s,
            _ => return None,
        };
        let walk = |n: usize| -> Option<(usize, Child)> {
            let (mut old, mut seg) = (pseg, first);
            let mut steps = 0;
            loop {
                if steps == n {
                    return Some((seg, Child::Seg(seg)));
                }
                let entry = connect_side(&self.mine, seg, old)?;
                let next = self.child_of(ex, seg, opposite(entry));
                steps += 1;
                match next {
                    Child::Seg(s) => {
                        old = seg;
                        seg = s;
                    }
                    other => return Some((seg, other)),
                }
                if steps > self.mine.segs.len() {
                    return None;
                }
            }
        };
        let (last, end_kind) = walk(usize::MAX)?;
        if end_kind != Child::Exit || last != ex.0 {
            return None;
        }
        // tunnel_length: segments from `first` to the exit segment, inclusive.
        let tunnel_length = {
            let (mut old, mut seg, mut n) = (pseg, first, 1);
            while seg != ex.0 && n <= self.mine.segs.len() {
                let entry = connect_side(&self.mine, seg, old)?;
                match self.child_of(ex, seg, opposite(entry)) {
                    Child::Seg(s) => {
                        old = seg;
                        seg = s;
                        n += 1;
                    }
                    _ => break,
                }
            }
            n
        };
        let (transition_seg, _) = walk(tunnel_length / 3)?;
        let path: Vec<usize> = {
            let mut v = alloc::vec![pseg, first];
            let (mut old, mut seg) = (pseg, first);
            while seg != ex.0 && v.len() <= self.mine.segs.len() {
                let Some(entry) = connect_side(&self.mine, seg, old) else { break };
                match self.child_of(ex, seg, opposite(entry)) {
                    Child::Seg(s) => {
                        old = seg;
                        seg = s;
                        v.push(s);
                    }
                    _ => break,
                }
            }
            v
        };

        // load_endlevel_data's placement of the outside world.
        let exit_point = self.mine.segs[ex.0].center;
        let exit_orient = {
            let c = |s: usize| self.mine.side_center(ex.0, s);
            Mat3::look_along(c(WBACK) - c(WFRONT), c(WTOP) - c(WBOTTOM))
        };
        let side_exit_point = self.mine.side_center(ex.0, ex.1);
        let ground_exit_point = exit_point - exit_orient.u * 20.0;
        let deg = |d: i32| (d * 65536 / 360) as f32;
        let tilt = transpose(&angles_to_matrix(Angles { p: EXIT_PITCH, b: 0.0, h: deg(end.exit_heading) }));
        let surface = mat_mul(&exit_orient, &tilt);
        let local_to_world = |v: Vec3| surface.r * v.x + surface.u * v.y + surface.f * v.z;
        let dir = |(head, pitch): (i32, i32)| angles_to_matrix(Angles { p: -deg(pitch), b: 0.0, h: deg(head) }).f;
        let station_pos = exit_point + local_to_world(dir(end.station_dir)) * STATION_DIST;
        let sat_dir = local_to_world(dir(end.satellite_dir));
        let satellite_pos = exit_point + sat_dir * SATELLITE_DIST;
        let satellite_size = end.satellite_size as f32;
        let satellite_up = Mat3::look_along(sat_dir, surface.u).u * (satellite_size * 9.0 / 4.0);

        // The player is the autopilot's now; robots stop (SUSP_ROBOTS); nothing hurts.
        self.exited = true;
        self.robots.enabled = false;
        self.robots.firing = false;
        if let Some(po) = self.objects.get_mut(self.player_id) {
            po.movement = Movement::None;
            po.phys.velocity = Vec3::ZERO;
            po.phys.rotvel = Vec3::ZERO;
            po.phys.thrust = Vec3::ZERO;
            po.phys.rotthrust = Vec3::ZERO;
        }
        self.player.homing_dist = -1.0;
        let mut el = EndLevel {
            short_sequence: true,
            stage: EndStage::Flythrough,
            exit_seg: ex.0,
            exit_side: ex.1,
            transition_seg,
            tunnel_length,
            path,
            exit_point,
            side_exit_point,
            ground_exit_point,
            exit_orient,
            surface,
            exit_cell: end.exit_point,
            satellite_pos,
            satellite_up,
            satellite_size,
            station_pos,
            cur_fly_speed: FLY_SPEED,
            desired_fly_speed: FLY_SPEED,
            ship,
            cam: ship,
            timer: 0.0,
            explosion_wait1: 0.0,
            explosion_wait2: 0.0,
            bank_rate: 0.0,
            sound_count: 0,
            outside_mine: false,
            fireball: None,
            mine_destroyed: false,
            player_angles: Angles::default(),
            camera_angles: Angles::default(),
            accum: 0.0,
            time: 0.0,
            stage_time: 0.0,
            stage_started: [None; 7],
            player_model: self.tables.objects.player_model,
            ship_size: p.size,
        };
        el.stage_started[0] = Some(0.0);
        self.fly(&mut el, false, ex, 0.0);
        self.put_ship(&el);
        Some(el)
    }

    /// Advances the exit sequence by `dt` seconds of real time (in the game's fixed
    /// ticks, at most a quarter second per call) and the rest of the world with it.
    /// Returns the stage now running; `Done` when it is over.
    pub fn endlevel_tick(&mut self, el: &mut EndLevel, dt: f32) -> EndStage {
        if el.stage == EndStage::Done {
            return EndStage::Done;
        }
        let dt = if dt > 0.25 { 0.25 } else if dt > 0.0 { dt } else { 0.0 };
        el.accum += dt;
        let tick = self.tick;
        while el.accum >= tick && el.stage != EndStage::Done {
            el.accum -= tick;
            self.endlevel_frame(el, tick);
            el.time += tick;
            el.stage_time += tick;
            if el.time > MAX_SECONDS {
                self.set_stage(el, EndStage::Done);
            }
        }
        // Explosion clips and the rest of the world.
        self.step(&Input::default(), dt);
        el.stage
    }

    fn set_stage(&mut self, el: &mut EndLevel, s: EndStage) {
        el.stage = s;
        el.stage_time = 0.0;
        el.stage_started[s as usize] = Some(el.time);
    }

    /// Writes the ship's pose into the player object (for the object lists, sounds and
    /// the mine's own view of where the player is).
    fn put_ship(&mut self, el: &EndLevel) {
        if let Some(po) = self.objects.get_mut(self.player_id) {
            po.pos = el.ship.pos;
            po.orient = el.ship.orient;
            po.segment = el.ship.seg as u16;
        }
    }

    /// `object_create_explosion` (no sound of its own: the sequence plays its own).
    fn endlevel_explosion(&mut self, seg: usize, pos: Vec3, size: f32, vclip: i16) -> Option<ObjId> {
        let v = self.tables.vclips.get(usize::try_from(vclip).ok()?)?;
        if v.frames.is_empty() {
            return None;
        }
        let life = v.frame_time * v.frames.len() as f32;
        let mut o = Object::new(obj_type::FIREBALL, vclip as u8, seg as u16, pos, Mat3::IDENTITY, size);
        o.render = Render::Vclip { vclip: vclip as u16, time: 0.0 };
        o.lifetime = life.max(self.tick);
        let id = self.spawn(o)?;
        *self.weapons.aux_mut(id) = Default::default();
        Some(id)
    }

    /// `do_endlevel_flythrough` for the ship (`camera` false) or the camera.
    fn fly(&mut self, el: &mut EndLevel, camera: bool, exit: (usize, usize), dt: f32) {
        let mut f = if camera { el.cam } else { el.ship };
        let old_seg = f.seg;
        f.last_pos = f.pos;
        if !f.first_time {
            f.pos = f.pos + f.step * dt;
            f.angles = Angles { p: wrap(f.angles.p + f.angstep.p * dt), b: wrap(f.angles.b + f.angstep.b * dt), h: wrap(f.angles.h + f.angstep.h * dt) };
            f.orient = angles_to_matrix(f.angles);
        }
        if let Some(s) = local_seg(&self.mine, f.seg, f.pos) {
            f.seg = s;
        }
        if f.first_time || f.seg != old_seg {
            let entry = if f.first_time { None } else { connect_side(&self.mine, f.seg, old_seg) };
            // The way on: along the tunnel's path. On the path, the side to its next
            // segment (the exit side at its end); beside it, the side to the path's
            // furthest adjacent segment; off it entirely, Descent's rule (the side most
            // in line with the motion).
            let exit_side = match el.path.iter().position(|&s| s == f.seg) {
                Some(i) if i + 1 < el.path.len() => (0..6).find(|&s| self.child_of(exit, f.seg, s) == Child::Seg(el.path[i + 1])),
                Some(_) => (0..6).find(|&s| self.child_of(exit, f.seg, s) == Child::Exit),
                None => (0..6)
                    .filter_map(|s| match self.child_of(exit, f.seg, s) {
                        Child::Seg(c) => el.path.iter().position(|&p| p == c).map(|j| (j, s)),
                        _ => None,
                    })
                    .max()
                    .map(|(_, s)| s),
            };
            let exit_side = exit_side.unwrap_or_else(|| self.find_exit_side(exit, &f));
            // The side whose (inward) normal is most like the object's up: the floor.
            let sg = &self.mine.segs[f.seg];
            let mut up_side = 0;
            let mut largest = -1.0f32;
            for i in 0..6 {
                let d = sg.sides[i].normals[0].dot(f.orient.u);
                if d > largest {
                    largest = d;
                    up_side = i;
                }
            }
            let mut dest = self.mine.side_center(f.seg, exit_side);
            if f.offset_frac != 0.0 {
                // Slide off centre: a fraction of the way between the two remaining sides.
                let others: [usize; 2] = {
                    let mut o = [usize::MAX; 2];
                    let mut n = 0;
                    for i in 0..6 {
                        if Some(i) != entry && i != exit_side && i != up_side && i != opposite(up_side) && n < 2 {
                            o[n] = i;
                            n += 1;
                        }
                    }
                    o
                };
                if others[1] != usize::MAX {
                    let mut dist = (self.mine.side_center(f.seg, others[0]) - self.mine.side_center(f.seg, others[1])).len() * f.offset_frac;
                    if dist - f.offset_dist > MAX_SLIDE_PER_SEGMENT {
                        dist = f.offset_dist + MAX_SLIDE_PER_SEGMENT;
                    }
                    f.offset_dist = dist;
                    dest = dest + f.orient.r * dist;
                }
            }
            let to = dest - f.pos;
            let step_size = to.len();
            f.step = if step_size > 0.0 { to * (f.speed / step_size) } else { Vec3::ZERO };
            let cur = sg.center;
            let next = match self.child_of(exit, f.seg, exit_side) {
                Child::Seg(c) => self.mine.segs[c].center,
                // Past the exit (Descent reads a segment that isn't there): straight on.
                _ => cur + (self.mine.side_center(f.seg, exit_side) - cur) * 2.0,
            };
            let dest_orient = Mat3::look_along(next - cur, sg.sides[up_side].normals[0]);
            let dest_angles = extract_angles(&dest_orient);
            if f.first_time {
                f.angles = extract_angles(&f.orient);
            }
            let seg_time = if f.speed > 0.0 { step_size / f.speed } else { 0.0 };
            if seg_time > 0.0 {
                let c = |d: f32| (d / seg_time).clamp(-MAX_ANGSTEP, MAX_ANGSTEP);
                f.angstep = Angles { p: c(delta_ang(f.angles.p, dest_angles.p)), b: c(delta_ang(f.angles.b, dest_angles.b)), h: c(delta_ang(f.angles.h, dest_angles.h)) };
            } else {
                f.angles = dest_angles;
                f.angstep = Angles::default();
            }
        }
        f.first_time = false;
        if camera {
            el.cam = f;
        } else {
            el.ship = f;
        }
    }

    /// `do_endlevel_frame` for one tick of `dt` seconds.
    fn endlevel_frame(&mut self, el: &mut EndLevel, dt: f32) {
        let exit = (el.exit_seg, el.exit_side);
        if let Some(fb) = el.fireball.as_mut() {
            fb.time += dt;
            // ext_expl_halflife is the whole clip's life: the wreck shows from the first frame.
            el.mine_destroyed = true;
            if fb.time >= fb.life {
                el.fireball = None;
            }
        }
        if el.cur_fly_speed != el.desired_fly_speed {
            let delta = el.desired_fly_speed - el.cur_fly_speed;
            let acc = dt * FLY_ACCEL;
            el.cur_fly_speed = if delta.abs() < acc { el.desired_fly_speed } else if delta > 0.0 { el.cur_fly_speed + acc } else { el.cur_fly_speed - acc };
        }

        if !el.outside_mine {
            if el.stage == EndStage::Outside && (el.ship.pos - el.side_exit_point).dot(el.exit_orient.f) > 0.0 {
                // Out of the tunnel mouth: the mine goes up behind the ship.
                el.outside_mine = true;
                if let Some(v) = self.tables.vclips.get(VCLIP_BIG_PLAYER_EXPLOSION as usize).filter(|v| !v.frames.is_empty()) {
                    el.fireball = Some(Fireball { pos: el.side_exit_point, size: 50.0, vclip: VCLIP_BIG_PLAYER_EXPLOSION as u16, time: 0.0, life: v.frame_time * v.frames.len() as f32 });
                }
                self.push_event(Event::Sound { id: SOUND_BIG_ENDLEVEL_EXPLOSION, pos: Some(el.side_exit_point), volume: 0.75 });
            }
            // Explosions chasing the ship.
            el.explosion_wait1 -= dt;
            if el.explosion_wait1 < 0.0 {
                let s = &el.ship;
                let (r1, r2) = (self.rand(), self.rand());
                let p = s.pos - s.orient.f * (el.ship_size() * 5.0) + s.orient.r * ((r1 - 16384) as f32 * 15.0 / 65536.0) + s.orient.u * ((r2 - 16384) as f32 * 15.0 / 65536.0);
                if let Some(seg) = local_seg(&self.mine, s.seg, p) {
                    self.endlevel_explosion(seg, p, 20.0, VCLIP_BIG_PLAYER_EXPLOSION);
                    el.sound_count += 1;
                    if self.rand() < 10000 || el.sound_count == 7 {
                        self.push_event(Event::Sound { id: SOUND_TUNNEL_EXPLOSION, pos: Some(p), volume: 1.0 });
                        el.sound_count = 0;
                    }
                }
                el.explosion_wait1 = (8192 + self.rand() / 4) as f32 / 65536.0;
            }
        }

        // Little explosions on the tunnel walls ahead.
        if el.stage.inside() {
            el.explosion_wait2 -= dt;
            if el.explosion_wait2 < 0.0 {
                let s = el.ship;
                let (r1, r2, r3) = (self.rand(), self.rand(), self.rand());
                let ahead = if el.stage == EndStage::Flythrough { 200.0 } else { 60.0 };
                let p = s.pos + s.orient.r * ((r1 - 16384) as f32 * 100.0 / 65536.0) + s.orient.u * ((r2 - 16384) as f32 * 100.0 / 65536.0) + s.orient.f * (r3 as f32 * ahead / 65536.0);
                let hit = self.sweep(s.seg, s.pos, p, 0.0);
                if let HitKind::Wall { .. } = hit.kind {
                    let size = 3.0 + self.rand() as f32 * 6.0 / 65536.0;
                    self.endlevel_explosion(usize::from(hit.seg), hit.pos, size, VCLIP_SMALL_EXPLOSION);
                }
                el.explosion_wait2 = ((2560 + self.rand() / 8) / 2) as f32 / 65536.0;
            }
        }

        match el.stage {
            EndStage::Flythrough => {
                self.fly(el, false, exit, dt);
                if el.ship.seg == el.transition_seg {
                    self.set_stage(el, EndStage::Lookback);
                    // The camera: a copy of the ship's flight, faster, off centre.
                    let mut c = el.ship;
                    c.speed = el.cur_fly_speed * 5.0 / 4.0;
                    c.offset_frac = 0.25;
                    c.pos = c.pos + c.orient.f * 7.0;
                    el.cam = c;
                    el.timer = 2.0;
                    // The ship is seen from now on.
                    if let (Some(m), Some(po)) = (el.player_model, self.objects.get_mut(self.player_id)) {
                        po.render = Render::Model { model: m, tmap_override: None };
                    }
                }
            }
            EndStage::Lookback => {
                self.fly(el, false, exit, dt);
                self.fly(el, true, exit, dt);
                if el.timer > 0.0 {
                    el.timer -= dt;
                    if el.timer < 0.0 {
                        el.cam.speed = el.ship.speed;
                    }
                }
                if el.cam.seg == el.exit_seg {
                    self.set_stage(el, EndStage::Outside);
                    el.timer = 2.0;
                    // Turn the camera round to face the way it was looking.
                    el.cam.orient = Mat3 { r: -el.cam.orient.r, u: el.cam.orient.u, f: -el.cam.orient.f };
                    let ca = extract_angles(&el.cam.orient);
                    let ea = extract_angles(&el.exit_orient);
                    el.bank_rate = (-ea.b - ca.b) / 2.0;
                    // Outside, the ship is drawn by the external scene.
                    if let Some(po) = self.objects.get_mut(self.player_id) {
                        po.render = Render::None;
                    }
                }
            }
            EndStage::Outside => {
                let sp = el.cur_fly_speed;
                el.ship.pos = el.ship.pos + el.ship.orient.f * (dt * sp);
                if let Some(s) = local_seg(&self.mine, el.ship.seg, el.ship.pos) {
                    el.ship.seg = s;
                }
                el.cam.pos = el.cam.pos + el.cam.orient.f * (dt * -2.0 * sp) + el.cam.orient.u * (dt * -sp / 10.0);
                let mut ca = extract_angles(&el.cam.orient);
                ca.b = wrap(ca.b + el.bank_rate * dt);
                el.cam.orient = angles_to_matrix(ca);
                el.timer -= dt;
                if el.timer < 0.0 {
                    self.set_stage(el, EndStage::Stopped);
                    el.player_angles = extract_angles(&el.ship.orient);
                    el.timer = 3.0;
                }
            }
            EndStage::Stopped => {
                self.turn_ship_to_station(el, dt);
                el.timer -= dt;
                if el.timer < 0.0 {
                    if el.short_sequence {
                        self.set_stage(el, EndStage::Done);
                    } else {
                        self.set_stage(el, EndStage::Panning);
                        el.camera_angles = extract_angles(&el.cam.orient);
                        el.timer = 3.0;
                    }
                }
            }
            EndStage::Panning => {
                self.turn_ship_to_station(el, dt);
                let want = vector_angles(el.ship.pos - el.cam.pos);
                let mask = chase_angles(&mut el.camera_angles, &want, dt);
                el.cam.orient = angles_to_matrix(el.camera_angles);
                if mask & 5 == 5 {
                    self.set_stage(el, EndStage::Chasing);
                    el.ship.orient = Mat3::look_along(el.station_pos - el.ship.pos, el.surface.u);
                    el.desired_fly_speed *= 2.0;
                }
            }
            EndStage::Chasing => {
                let want = vector_angles(el.ship.pos - el.cam.pos);
                chase_angles(&mut el.camera_angles, &want, dt);
                el.cam.orient = angles_to_matrix(el.camera_angles);
                let d = (el.ship.pos - el.cam.pos).len();
                let speed_scale = d / 32.0;
                self.turn_ship_to_station(el, dt);
                el.cam.pos = el.cam.pos + el.cam.orient.f * (dt * speed_scale * el.cur_fly_speed);
                if (el.ship.pos - el.station_pos).len() < 10.0 {
                    self.set_stage(el, EndStage::Done);
                }
            }
            EndStage::Done => {}
        }
        self.put_ship(el);
    }

    /// The ship turns towards the station and flies on (`EL_STOPPED` .. `EL_CHASING`).
    fn turn_ship_to_station(&mut self, el: &mut EndLevel, dt: f32) {
        let want = vector_angles(el.station_pos - el.ship.pos);
        chase_angles(&mut el.player_angles, &want, dt);
        el.ship.orient = angles_to_matrix(el.player_angles);
        el.ship.pos = el.ship.pos + el.ship.orient.f * (dt * el.cur_fly_speed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &Mat3, b: &Mat3) -> bool {
        let d = |x: Vec3, y: Vec3| (x - y).len();
        d(a.r, b.r) < 1e-3 && d(a.u, b.u) < 1e-3 && d(a.f, b.f) < 1e-3
    }

    #[test]
    fn angles_round_trip() {
        for &(p, b, h) in &[(0.0, 0.0, 0.0), (1000.0, -3000.0, 12000.0), (-8000.0, 20000.0, -30000.0), (16000.0, 100.0, 5.0)] {
            let a = Angles { p, b, h };
            let m = angles_to_matrix(a);
            let back = extract_angles(&m);
            assert!(close(&angles_to_matrix(back), &m), "{a:?} -> {back:?}");
            // Rows stay orthonormal.
            assert!((m.r.len() - 1.0).abs() < 1e-4 && m.r.dot(m.u).abs() < 1e-4 && m.u.dot(m.f).abs() < 1e-4);
        }
        // Heading turns right, pitch > 0 is nose down (Descent's signs).
        let m = angles_to_matrix(Angles { p: 0.0, b: 0.0, h: 16384.0 });
        assert!((m.f - vec3(1.0, 0.0, 0.0)).len() < 1e-4);
        let m = angles_to_matrix(Angles { p: 4096.0, b: 0.0, h: 0.0 });
        assert!(m.f.y < 0.0);
        let v = vector_angles(vec3(1.0, 0.0, 0.0));
        assert!((v.h - 16384.0).abs() < 2.0 && v.p.abs() < 1.0);
    }

    #[test]
    fn matrix_product_and_transpose() {
        let a = angles_to_matrix(Angles { p: 1234.0, b: -555.0, h: 9000.0 });
        let i = mat_mul(&a, &transpose(&a));
        // a * a^T read as Descent does is the identity frame expressed in a: rows of a^T
        // in a's frame are the world axes.
        assert!(close(&i, &Mat3::IDENTITY), "{i:?}");
    }

    #[test]
    fn chase_reaches_its_target() {
        let mut cur = Angles { p: 0.0, b: 0.0, h: 0.0 };
        let want = Angles { p: 2000.0, b: 0.0, h: -3000.0 };
        let mut mask = 0;
        for _ in 0..60 {
            mask = chase_angles(&mut cur, &want, 1.0 / 30.0);
        }
        assert_eq!(mask, 7);
        assert_eq!(cur, want);
    }
}
