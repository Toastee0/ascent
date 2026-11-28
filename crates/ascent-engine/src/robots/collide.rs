//! Robot-player and robot-robot contacts (Descent 1 collide.c `collide_robot_and_player`,
//! `collide_robot_and_robot`, `bump_two_objects`, physics.c `phys_apply_force` /
//! `phys_apply_rot`).
//!
//! Descent's fvi stops a moving sphere at the first object it touches; here the
//! physics moves every object against the walls only, and this pass then finds
//! robots overlapping the player or each other, pushes them apart (each by the other's
//! share of the mass, through `sweep` so nobody leaves the mine) and, when they were
//! closing, bumps them like `bump_two_objects` (force damage included). Without it a
//! robot knocked back by lasers bounces off the wall straight through the player.

use ascent_formats::gamedata::obj_type;
use ascent_render::math::Vec3;

use crate::api::Event;
use crate::game::Game;
use crate::mathx::{atan2, TAU};
use crate::object::{object_flags, Movement, ObjId, Object};
use crate::physics::pf;
use crate::weapons::{snd, PA_PLAYER_COLLISION, PA_WEAPON_ROBOT_COLLISION};

/// Most contacts handled per tick (a pile of robots); the rest wait a tick.
const MAX_PAIRS: usize = 32;

/// Physical contact: robots blowing up (the 1/4 s before their second explosion) still
/// get pushed, they just take no more damage.
fn collides(o: &Object) -> bool {
    o.movement == Movement::Physics && !o.is_dead()
}

impl Game {
    /// Per tick, after the moves: robots touching the player or each other.
    pub(crate) fn object_collisions(&mut self) {
        let mut pairs: [(ObjId, ObjId); MAX_PAIRS] = [(ObjId(0), ObjId(0)); MAX_PAIRS];
        let mut n = 0;
        let player = self.player_id;
        let pl = self.objects.get(player).copied().filter(|p| p.kind == obj_type::PLAYER && !self.player.dead);
        for k in 0..self.objects.live.len() {
            let id = self.objects.live[k];
            let Some(r) = self.objects.get(id) else { continue };
            if r.kind != obj_type::ROBOT || !collides(r) {
                continue;
            }
            let r = *r;
            if let Some(p) = pl {
                let rr = r.size + p.size;
                if (r.pos - p.pos).len_sq() < rr * rr && n < MAX_PAIRS {
                    pairs[n] = (id, player);
                    n += 1;
                }
            }
            let Some(list) = self.objects.by_segment.get(usize::from(r.segment)) else { continue };
            for &o in list {
                if o <= id {
                    continue;
                }
                let Some(oo) = self.objects.get(o) else { continue };
                if oo.kind != obj_type::ROBOT || !collides(oo) {
                    continue;
                }
                let rr = r.size + oo.size;
                if (r.pos - oo.pos).len_sq() < rr * rr && n < MAX_PAIRS && !pairs[..n].contains(&(id, o)) {
                    pairs[n] = (id, o);
                    n += 1;
                }
            }
        }
        for &(a, b) in &pairs[..n] {
            self.object_contact(a, b);
        }
    }

    /// Two overlapping objects: separate them, and bump them if they were closing.
    fn object_contact(&mut self, a: ObjId, b: ObjId) {
        let (Some(oa), Some(ob)) = (self.objects.get(a).copied(), self.objects.get(b).copied()) else { return };
        let d = oa.pos - ob.pos;
        let dist = d.len();
        let overlap = oa.size + ob.size - dist;
        if overlap <= 0.0 {
            return;
        }
        let n = if dist > 1e-4 { d * (1.0 / dist) } else { oa.orient.f };
        let closing = (oa.phys.velocity - ob.phys.velocity).dot(n) < 0.0;
        let (ma, mb) = (oa.phys.mass.max(0.1), ob.phys.mass.max(0.1));
        let share_a = mb / (ma + mb);
        self.nudge(a, n * (overlap * share_a));
        self.nudge(b, n * (-overlap * (1.0 - share_a)));
        if !closing {
            return;
        }
        let point = ob.pos + n * ob.size;
        if b == self.player_id && oa.flags & object_flags::EXPLODING == 0 {
            // `collide_robot_and_player`.
            self.push_awareness(PA_PLAYER_COLLISION, ob.segment, ob.pos);
            self.robot_hit_by_player(a, PA_WEAPON_ROBOT_COLLISION);
            self.robot_touched_player(a);
            self.push_event(Event::Sound { id: snd::ROBOT_HIT_PLAYER, pos: Some(point), volume: 1.0 });
        }
        self.bump_two_objects(a, b, true);
    }

    /// Moves an object by `delta`, stopping at walls.
    fn nudge(&mut self, id: ObjId, delta: Vec3) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if delta.len_sq() < 1e-10 {
            return;
        }
        let hit = self.sweep(usize::from(o.segment), o.pos, o.pos + delta, o.size);
        if let Some(ob) = self.objects.get_mut(id) {
            ob.pos = hit.pos;
            ob.segment = hit.seg;
        }
    }

    /// `bump_two_objects`: equal and opposite forces from the relative velocity.
    pub fn bump_two_objects(&mut self, a: ObjId, b: ObjId, damage: bool) {
        let (Some(oa), Some(ob)) = (self.objects.get(a).copied(), self.objects.get(b).copied()) else { return };
        let (ma, mb) = (oa.phys.mass.max(0.01), ob.phys.mass.max(0.01));
        let force = (oa.phys.velocity - ob.phys.velocity) * (2.0 * ma * mb / (ma + mb));
        self.bump_this_object(b, &oa, force, damage);
        self.bump_this_object(a, &ob, -force, damage);
    }

    /// `bump_this_object`: the player takes a quarter of the force; robots (not
    /// bosses) all of it plus a turn towards it; force damage when asked.
    fn bump_this_object(&mut self, id: ObjId, other: &Object, force: Vec3, damage: bool) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.phys.flags & pf::PERSISTENT != 0 || o.movement != Movement::Physics {
            return;
        }
        match o.kind {
            obj_type::PLAYER => {
                let f2 = force * 0.25;
                if let Some(p) = self.objects.get_mut(id) {
                    p.phys.velocity = p.phys.velocity + f2 * (1.0 / p.phys.mass.max(0.1));
                }
                if damage {
                    let dmg = f2.len() / o.phys.mass.max(0.1) / 8.0;
                    self.damage_player(dmg);
                }
            }
            obj_type::ROBOT | obj_type::CLUTTER | obj_type::CNTRLCEN => {
                if o.kind == obj_type::ROBOT && self.tables.robot(o.id).is_some_and(|r| r.boss != 0) {
                    return;
                }
                let f2 = force * (1.0 / (4 + u32::from(self.difficulty)) as f32);
                if let Some(r) = self.objects.get_mut(id) {
                    r.phys.velocity = r.phys.velocity + force * (1.0 / r.phys.mass.max(0.1));
                    phys_apply_rot(r, f2);
                }
                if damage && o.kind == obj_type::ROBOT {
                    let attack = self.tables.robot(o.id).map_or(0, |r| r.attack_type);
                    let dmg = force.len() / o.phys.mass.max(0.1) / 8.0 / if attack == 1 { 4.0 } else { 2.0 };
                    let by_player = other.kind == obj_type::PLAYER;
                    if self.damage_robot(id, dmg, Some(self.player_id).filter(|_| by_player)) && by_player {
                        let score = self.tables.robot(o.id).map_or(0, |r| r.score_value);
                        self.add_score(score);
                        self.push_event(Event::RobotKilled { robot: o.id, score });
                    }
                }
            }
            _ => {}
        }
    }
}

/// `phys_apply_rot`: an instantaneous whack turns the object towards the force, faster
/// for light objects (`physics_turn_towards_vector`: rotvel in revolutions per second,
/// pitch > 0 nose down, heading > 0 to the right).
pub fn phys_apply_rot(o: &mut Object, force: Vec3) {
    let mag = force.len() / 8.0;
    let mass = o.phys.mass.max(0.01);
    let rate = if mag < 1.0 / 256.0 || mag < mass * (1.0 / 16384.0) {
        4.0
    } else {
        let r = mass / mag;
        let min = if o.kind == obj_type::ROBOT { 0.25 } else { 0.5 };
        if r < min {
            min
        } else {
            r
        }
    };
    physics_turn_towards_vector(o, force, rate);
}

/// `physics_turn_towards_vector`: set the rotation velocity so the nose would point
/// along `goal` in `rate` seconds.
pub fn physics_turn_towards_vector(o: &mut Object, goal: Vec3, rate: f32) {
    if goal.len_sq() < 1e-12 {
        return;
    }
    let m = &o.orient;
    let (x, y, z) = (m.r.dot(goal), m.u.dot(goal), m.f.dot(goal));
    // Heading and pitch errors in revolutions (Descent works in world angles; for the
    // small corrections this makes the two agree).
    let mut dh = atan2(x, z) * (1.0 / TAU);
    let mut dp = -atan2(y, ascent_render::math::sqrt(x * x + z * z)) * (1.0 / TAU);
    dh /= rate;
    dp /= rate;
    if dp.abs() < 1.0 / 16.0 {
        dp *= 4.0;
    }
    if dh.abs() < 1.0 / 16.0 {
        dh *= 4.0;
    }
    saturate(&mut o.phys.rotvel.x, dp);
    saturate(&mut o.phys.rotvel.y, dh);
    o.phys.rotvel.z = 0.0;
}

/// `physics_set_rotvel_and_saturate`: small reversals add up instead of flipping.
fn saturate(dest: &mut f32, delta: f32) {
    if (delta < 0.0) != (*dest < 0.0) {
        if delta.abs() < 1.0 / 8.0 {
            *dest = delta / 4.0;
        } else {
            *dest = delta;
        }
    } else {
        *dest = delta;
    }
}
