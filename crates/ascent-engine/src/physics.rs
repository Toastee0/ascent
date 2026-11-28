//! Descent's object physics (physics.c `do_physics_sim`): thrust and drag in 1/64 s
//! ticks, rotation with turn-roll, auto-levelling, and movement through the mine with
//! `fvi`, sliding along whatever is hit.

use ascent_render::math::{vec3, Mat3, Vec3};

use crate::fvi::{FviScratch, HitKind, MineView, SKIN};
use crate::mathx::{bank_to, rotate_local, sin_cos, TAU};
use crate::object::Object;

/// `phys_info.flags`
pub mod pf {
    /// Banks when turning.
    pub const TURNROLL: u16 = 1;
    /// Rolls towards the nearest wall's "up".
    pub const LEVELLING: u16 = 2;
    pub const BOUNCE: u16 = 4;
    /// The player's idle bob.
    pub const WIGGLE: u16 = 8;
    /// Stops dead on hitting a wall.
    pub const STICK: u16 = 16;
    /// Passes through objects.
    pub const PERSISTENT: u16 = 32;
    /// Thrust drives the velocity (else just drag).
    pub const USES_THRUST: u16 = 64;
}

/// Descent's physics tick (`FT`).
const FT: f32 = 1.0 / 64.0;
/// Levelling roll rate (`ROLL_RATE`, 1/8 revolution per second), radians.
const ROLL_RATE: f32 = 0.125 * TAU;
/// Smallest misalignment that levelling corrects (`DAMP_ANG`), radians.
const DAMP_ANG: f32 = (0x400 as f32 / 65536.0) * TAU;
/// Turn-roll per unit of heading rate (`TURNROLL_SCALE`).
const TURNROLL_SCALE: f32 = (0x4ec4 / 2) as f32 / 65536.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysInfo {
    /// World units per second.
    pub velocity: Vec3,
    /// Force (Descent units), world space.
    pub thrust: Vec3,
    pub mass: f32,
    pub drag: f32,
    /// Revolutions per second about the object's r (pitch), u (heading), f (bank).
    pub rotvel: Vec3,
    pub rotthrust: Vec3,
    /// Current bank from turning, radians.
    pub turnroll: f32,
    /// `pf::*`
    pub flags: u16,
}

impl Default for PhysInfo {
    fn default() -> Self {
        PhysInfo { velocity: Vec3::ZERO, thrust: Vec3::ZERO, mass: 1.0, drag: 0.0, rotvel: Vec3::ZERO, rotthrust: Vec3::ZERO, turnroll: 0.0, flags: 0 }
    }
}

/// Fixed-step drag/thrust integration, as Descent does it for a `dt` frame: whole
/// 1/64 s ticks, then a linear remainder.
fn integrate(v: Vec3, accel: Vec3, drag: f32, dt: f32) -> Vec3 {
    let ticks = dt * (1.0 / FT);
    let count = ticks as i32;
    let k = ticks - count as f32;
    let mut v = v;
    let keep = 1.0 - drag;
    for _ in 0..count {
        v = (v + accel) * keep;
    }
    v = v + accel * k;
    v * (1.0 - k * drag)
}

/// Rotation step (`do_physics_sim_rot`).
fn sim_rot(o: &mut Object, dt: f32) {
    let pi = &mut o.phys;
    // As for the velocity: a dying spin snaps to rest instead of decaying through
    // denormals (slow on the x87) for ever.
    if pi.rotvel.len_sq() < 1.0e-10 && pi.rotthrust == Vec3::ZERO {
        pi.rotvel = Vec3::ZERO;
    }
    if pi.turnroll.abs() < 1.0e-6 && pi.rotvel == Vec3::ZERO {
        pi.turnroll = 0.0;
    }
    if pi.rotvel == Vec3::ZERO && pi.rotthrust == Vec3::ZERO && pi.turnroll == 0.0 {
        return;
    }
    if pi.drag > 0.0 {
        let accel = if pi.flags & pf::USES_THRUST != 0 { pi.rotthrust * (1.0 / pi.mass) } else { Vec3::ZERO };
        pi.rotvel = integrate(pi.rotvel, accel, pi.drag * 2.5, dt);
    }
    let old_roll = pi.turnroll;
    let mut m = o.orient;
    if old_roll != 0.0 {
        m = rotate_local(&m, 0.0, 0.0, -old_roll);
    }
    m = rotate_local(&m, pi.rotvel.x * dt * TAU, pi.rotvel.y * dt * TAU, pi.rotvel.z * dt * TAU);
    let mut roll = old_roll;
    if pi.flags & pf::TURNROLL != 0 {
        // Bank into the turn, at most ROLL_RATE per second.
        let desired = pi.rotvel.y * TURNROLL_SCALE * TAU;
        let max = ROLL_RATE * dt;
        roll += (desired - roll).clamp(-max, max);
        pi.turnroll = roll;
    }
    if roll != 0.0 {
        m = rotate_local(&m, 0.0, 0.0, roll);
    }
    o.orient = m;
}

/// `do_physics_align_object`: roll towards the "up" of the side of the current segment
/// best aligned with the ship's up vector.
fn align(o: &mut Object, mv: &MineView, dt: f32) {
    let seg = &mv.mine.segs[usize::from(o.segment)];
    let mut best = (f32::MIN, Vec3::ZERO);
    for s in &seg.sides {
        let n = (s.normals[0] + s.normals[1]).normalized();
        let d = n.dot(o.orient.u);
        if d > best.0 {
            best = (d, n);
        }
    }
    let up = best.1;
    if up.dot(o.orient.f).abs() >= 0.5 {
        return;
    }
    let delta = bank_to(&o.orient, up) + o.phys.turnroll;
    if delta.abs() > DAMP_ANG {
        let max = ROLL_RATE * dt;
        let a = delta.clamp(-max, max);
        o.orient = rotate_local(&o.orient, 0.0, 0.0, a);
    }
}

/// What a wall hit looked like, for `sim`'s callback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallContact {
    pub seg: u16,
    pub side: u8,
    /// Speed into the wall (units/s, > 0).
    pub speed: f32,
    pub point: Vec3,
    pub normal: Vec3,
    /// Descent's `scrape_object_on_wall` rather than `collide_object_with_wall`: the
    /// move got (next to) nowhere into the wall, the object was already against it
    /// (`hit_speed` from the distance actually moved is not > 0).
    pub scrape: bool,
}

/// One physics step of `dt` seconds for a `Movement::Physics` object. `time` is the
/// game time (for the wiggle). `on_wall` is called for each wall contact (doors open,
/// damage, weapons explode...); it returns `true` to stop the object (e.g. it died).
/// `crossed` receives every side the object's centre passed.
pub fn sim(
    o: &mut Object,
    mv: &MineView,
    sc: &mut FviScratch,
    dt: f32,
    time: f32,
    wiggle: f32,
    on_wall: &mut dyn FnMut(&Object, WallContact) -> bool,
    crossed: &mut dyn FnMut(u16, u8),
) {
    sim_rot(o, dt);
    if o.phys.flags & pf::WIGGLE != 0 && wiggle != 0.0 {
        // Descent adds sin(game time) * wiggle each frame (scaled to 30 fps).
        let (s, _) = sin_cos(time * TAU);
        o.phys.velocity = o.phys.velocity + o.orient.u * (s * wiggle * 30.0 * dt);
    }
    let pi = &mut o.phys;
    if pi.drag > 0.0 {
        let accel = if pi.flags & pf::USES_THRUST != 0 { pi.thrust * (1.0 / pi.mass) } else { Vec3::ZERO };
        pi.velocity = integrate(pi.velocity, accel, pi.drag, dt);
    }
    // Fixed-point Descent's drag rounds a dying velocity to exactly zero; f32 would
    // creep on for ever (and into x87 denormals), sweeping every resting robot each
    // tick. Below 1/256 unit/s nothing visibly moves.
    if o.phys.velocity.len_sq() < 1.0 / 65536.0 && o.phys.thrust == Vec3::ZERO {
        o.phys.velocity = Vec3::ZERO;
    }
    if o.phys.velocity == Vec3::ZERO {
        if o.phys.flags & pf::LEVELLING != 0 {
            align(o, mv, dt);
        }
        return;
    }
    let start = o.pos;
    let mut sim_time = dt;
    let mut hit_any = false;
    let mut stopped = false;
    for _ in 0..8 {
        let frame_vec = o.phys.velocity * sim_time;
        if frame_vec.len_sq() < 1e-12 {
            break;
        }
        let hit = mv.sweep(sc, usize::from(o.segment), o.pos, o.pos + frame_vec, o.size);
        for &(s, d) in sc.crossed.iter() {
            crossed(s, d);
        }
        let save = o.pos;
        o.pos = hit.pos;
        o.segment = hit.seg;
        let HitKind::Wall { seg, side } = hit.kind else { break };
        hit_any = true;
        let moved = o.pos - save;
        let speed = -(moved.dot(hit.normal)) / (dt * hit.t).max(1e-6);
        let into = -(o.phys.velocity.dot(hit.normal));
        sim_time *= 1.0 - hit.t;
        // `do_physics_sim`: a hit whose move covered no distance into the wall (fvi
        // leaves objects up to SKIN off it, so a resting contact moves at most that)
        // is a scrape: lava burns then.
        let scrape = -(moved.dot(hit.normal)) <= 2.0 * SKIN || hit.t <= 0.0;
        if on_wall(o, WallContact { seg, side, speed: if speed > into { speed } else { into }, point: o.pos - hit.normal * o.size, normal: hit.normal, scrape }) {
            stopped = true;
            break;
        }
        if o.phys.flags & pf::STICK != 0 {
            o.phys.velocity = Vec3::ZERO;
            stopped = true;
            break;
        }
        // Slide (or bounce) along the wall.
        let mut wall_part = hit.normal.dot(o.phys.velocity);
        if wall_part < 0.0 && wall_part > -1.0 {
            wall_part = -1.0;
        }
        if wall_part > 0.0 && wall_part < 1.0 {
            wall_part = 1.0;
        }
        if o.phys.flags & pf::BOUNCE != 0 {
            wall_part *= 2.0;
        }
        o.phys.velocity = o.phys.velocity - hit.normal * wall_part;
    }
    // After hitting something, the velocity is what was actually achieved.
    if hit_any && !stopped && o.phys.flags & pf::BOUNCE == 0 {
        o.phys.velocity = (o.pos - start) * (1.0 / dt);
    }
    if o.phys.flags & pf::LEVELLING != 0 {
        align(o, mv, dt);
    }
}

/// Points the object's forward vector at `goal` at up to `rate` (Descent's
/// `physics_turn_towards_vector`, simplified: sets rotation velocity), for AI.
pub fn turn_towards(o: &mut Object, goal: Vec3, rate: f32) {
    let g = goal.normalized();
    let local = vec3(o.orient.r.dot(g), o.orient.u.dot(g), o.orient.f.dot(g));
    o.phys.rotvel = vec3(-local.y * rate, local.x * rate, 0.0);
}

/// Unit forward of a frame (convenience for track D).
pub fn forward(m: &Mat3) -> Vec3 {
    m.f
}
