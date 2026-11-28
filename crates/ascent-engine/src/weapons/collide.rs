//! What happens when weapons hit things (Descent 1 collide.c, fireball.c): walls
//! (blastables, doors, triggers), robots, the player, the reactor, other weapons;
//! explosions as `FIREBALL` objects, splash ("badass") damage, the robot death
//! sequence with its delayed second explosion, debris and powerup drops.

use ascent_formats::gamedata::obj_type;
use ascent_render::math::{Mat3, Vec3};

use crate::api::Event;
use crate::game::{powerup, Game};
use crate::object::{object_flags, Movement, ObjId, Object, Render};
use crate::physics::{pf, WallContact};
use crate::walls::WallHit;
use crate::weapons::{snd, vclip, wid, Awareness, EXPLOSION_SCALE, PA_WEAPON_ROBOT_COLLISION, PA_WEAPON_WALL_COLLISION, STANDARD_EXPL_DELAY};

/// Lifetime of debris (seconds).
pub const DEBRIS_LIFE: f32 = 2.0;
const MAX_SMART_DISTANCE: f32 = 150.0;
const NUM_SMART_CHILDREN: usize = 6;
/// `CONTROL_CEN_SCORE`: points for destroying the reactor.
pub const CONTROL_CEN_SCORE: i32 = 5000;

impl Game {
    pub(crate) fn push_awareness(&mut self, level: u8, segment: u16, pos: Vec3) {
        if self.weapons.awareness.len() < self.weapons.awareness.capacity() {
            self.weapons.awareness.push(Awareness { segment, pos, level });
        }
    }

    /// `create_awareness_event` for a weapon: vulcan rounds only count one time in ten.
    fn weapon_awareness(&mut self, weapon: &Object, level: u8) {
        if weapon.id == wid::VULCAN && self.rand() > 3276 {
            return;
        }
        self.push_awareness(level, weapon.segment, weapon.pos);
    }

    // ---------------------------------------------------------------- explosions

    /// `object_create_explosion`: a fireball sprite of half-size `size` playing
    /// `vclip` once. Returns the object.
    pub fn create_explosion(&mut self, seg: usize, pos: Vec3, size: f32, vclip: i16) -> Option<ObjId> {
        let v = usize::try_from(vclip).ok()?;
        let vc = self.tables.vclips.get(v)?;
        if vc.frames.is_empty() {
            return None;
        }
        let life = vc.frame_time * vc.frames.len() as f32;
        let sound = vc.sound;
        let mut o = Object::new(obj_type::FIREBALL, vclip as u8, seg as u16, pos, Mat3::IDENTITY, size);
        o.render = Render::Vclip { vclip: vclip as u16, time: 0.0 };
        o.lifetime = life.max(self.tick);
        let id = self.spawn(o)?;
        *self.weapons.aux_mut(id) = Default::default();
        if sound >= 0 {
            self.push_event(Event::Sound { id: sound, pos: Some(pos), volume: 1.0 });
        }
        Some(id)
    }

    /// `object_create_badass_explosion`: an explosion that damages and pushes every
    /// robot, the player and the reactor within `max_distance` (falling off with
    /// distance, line of sight required). `parent` is the shooter.
    #[allow(clippy::too_many_arguments)]
    pub fn create_badass_explosion(&mut self, seg: usize, pos: Vec3, size: f32, vclip: i16, max_damage: f32, max_distance: f32, max_force: f32, parent: Option<ObjId>, parent_kind: u8, parent_robot_id: u8) -> Option<ObjId> {
        let expl = self.create_explosion(seg, pos, size, vclip);
        if max_damage <= 0.0 || max_distance <= 0.0 {
            return expl;
        }
        let n = self.objects.live.len();
        for k in 0..n {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id).copied() else { continue };
            if o.is_dead() {
                continue;
            }
            let eligible = match o.kind {
                obj_type::CNTRLCEN => true,
                // Only the local ship: a remote one's machine decides about it.
                obj_type::PLAYER => id == self.player_id,
                // A robot's badass weapon doesn't hurt its own kind.
                obj_type::ROBOT => !(parent_kind == obj_type::ROBOT && o.id == parent_robot_id),
                _ => false,
            };
            if !eligible {
                continue;
            }
            let dist = (o.pos - pos).len();
            if dist >= max_distance {
                continue;
            }
            if !self.visible(seg, pos, o.pos) {
                continue;
            }
            let damage = max_damage - dist * max_damage / max_distance;
            let force = max_force - dist * max_force / max_distance;
            let vforce = (o.pos - pos).normalized() * force;
            match o.kind {
                obj_type::ROBOT => {
                    if let Some(ob) = self.objects.get_mut(id) {
                        ob.phys.velocity = ob.phys.velocity + vforce * (1.0 / ob.phys.mass.max(0.1));
                        // Whacked robots turn towards the blast.
                        let d = (7 - i32::from(self.difficulty.min(4))) as f32 / 8.0;
                        let rot = vforce * (-2.0 * d / ob.phys.mass.max(0.1));
                        ob.phys.rotvel = ob.phys.rotvel + Vec3 { x: rot.x, y: rot.y, z: 0.0 } * (1.0 / 64.0);
                    }
                    if o.shields >= 0.0 && self.damage_robot(id, damage, parent) && parent == Some(self.player_id) {
                        let score = self.tables.robot(o.id).map_or(0, |r| r.score_value);
                        self.add_score(score);
                        self.push_event(Event::RobotKilled { robot: o.id, score });
                    }
                }
                obj_type::CNTRLCEN => {
                    if o.shields >= 0.0 {
                        self.damage_reactor(id, damage);
                    }
                }
                obj_type::PLAYER => {
                    let mut f = vforce;
                    if parent.is_some() && parent != Some(self.player_id) {
                        f = f * 0.5;
                    }
                    if let Some(p) = self.objects.get_mut(id) {
                        p.phys.velocity = p.phys.velocity + vforce * (1.0 / p.phys.mass.max(0.1));
                        p.phys.rotvel = p.phys.rotvel + Vec3 { x: f.x, y: f.y, z: 0.0 } * (0.5 / (64.0 * p.phys.mass.max(0.1)));
                    }
                    if o.shields >= 0.0 {
                        self.damage_player_from(damage, parent, 255);
                    }
                }
                _ => {}
            }
        }
        expl
    }

    /// `explode_badass_weapon`: the weapon's splash explosion where it is.
    pub fn explode_badass_weapon(&mut self, id: ObjId) -> Option<ObjId> {
        let o = *self.objects.get(id)?;
        let w = *self.tables.weapon(o.id)?;
        let a = *self.weapons.aux(id);
        let d = self.difficulty.min(4) as usize;
        self.push_event(Event::Sound { id: snd::BADASS_EXPLOSION, pos: Some(o.pos), volume: 1.0 });
        let parent_robot = a.parent.and_then(|p| self.objects.get(p)).filter(|p| p.kind == obj_type::ROBOT).map_or(255, |p| p.id);
        let e = self.create_badass_explosion(usize::from(o.segment), o.pos, w.impact_size, w.robot_hit_vclip, w.strength[d], w.damage_radius, w.strength[d], a.parent, a.parent_kind, parent_robot);
        if o.id == wid::SMART {
            self.create_smart_children(id);
        }
        e
    }

    /// `create_smart_children`: a smart missile bursts into six homing blobs aimed at
    /// the robots (or the player, for a robot's) in sight within 150 units.
    fn create_smart_children(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let a = *self.weapons.aux(id);
        let mut targets: [(ObjId, u32); 30] = [(ObjId(0), 0); 30];
        let mut n = 0;
        let live = self.objects.live.len();
        for k in 0..live {
            let t = self.objects.live[k];
            let Some(to) = self.objects.get(t).copied() else { continue };
            if Some(t) == a.parent || to.is_dead() {
                continue;
            }
            let ok = match to.kind {
                obj_type::ROBOT => a.parent_kind != obj_type::ROBOT && to.flags & object_flags::EXPLODING == 0,
                obj_type::PLAYER => t != self.player_id || !self.player.dead,
                _ => false,
            };
            if !ok || (to.pos - o.pos).len() >= MAX_SMART_DISTANCE {
                continue;
            }
            if self.visible(usize::from(o.segment), o.pos, to.pos) && n < targets.len() {
                targets[n] = (t, to.signature);
                n += 1;
            }
        }
        let child = if a.parent_kind == obj_type::PLAYER { wid::PLAYER_SMART_HOMING } else { wid::ROBOT_SMART_HOMING };
        for i in 0..NUM_SMART_CHILDREN {
            let goal = if n > 0 { Some(targets[(self.rand() as usize * n) >> 15]) } else { None };
            let dir = match goal {
                None => self.random_vector(),
                Some((g, _)) => {
                    let gp = self.objects.get(g).map_or(o.pos, |g| g.pos);
                    let r = self.random_vector();
                    ((gp - o.pos).normalized() + r * 0.25).normalized()
                }
            };
            if let Some(c) = self.fire_weapon(id, child, o.pos, usize::from(o.segment), dir, i == 0) {
                let ax = self.weapons.aux_mut(c);
                ax.track = goal.map(|g| g.0);
                ax.track_sig = goal.map_or(0, |g| g.1);
            }
        }
    }

    // ---------------------------------------------------------------- walls

    /// `check_effect_blowup`: a shot at a wall whose overlay is a destructible effect
    /// clip (a monitor) shoots it out: the clip's explosion at the hit, the overlay
    /// replaced by its destroyed look (rotation kept), its hum silenced. Descent also
    /// tests the texel under the hit for transparency; the overlays that can be shot
    /// out are opaque screens, so every hit on the side counts here.
    pub(crate) fn check_effect_blowup(&mut self, seg: usize, side: usize, point: Vec3) -> bool {
        let Some(tex) = self.mine.segs.get(seg).and_then(|s| s.sides.get(side)).map(|s| s.tex) else { return false };
        let Some(overlay) = tex.overlay() else { return false };
        let Some(ec) = self.tables.eclip_of_tmap(overlay).copied() else { return false };
        if ec.dest_tmap < 0 {
            return false;
        }
        self.create_explosion(seg, point, ec.dest_size, ec.dest_vclip);
        if ec.sound >= 0 {
            self.push_event(Event::LoopStop { key: crate::api::loop_key::side(seg as u16, side as u8) });
        }
        let rot = u16::from(tex.rotation()) << 14;
        self.mine.segs[seg].sides[side].tex = ascent_render::TexKey::new(tex.base(), ec.dest_tmap as u16 | rot);
        self.weapons.stats.effects_blown += 1;
        true
    }

    /// `collide_weapon_and_wall`.
    pub(crate) fn weapon_hit_wall(&mut self, id: ObjId, c: WallContact) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.phys.flags & pf::BOUNCE != 0 || o.is_dead() {
            return;
        }
        let Some(w) = self.tables.weapon(o.id).copied() else { return };
        let a = *self.weapons.aux(id);
        let (seg, side) = (usize::from(c.seg), usize::from(c.side));
        let player_shot = a.parent_kind == obj_type::PLAYER;
        self.check_effect_blowup(seg, side, c.point);
        // Triggers, blastables and doors (`wall_hit_process`).
        let mut kind = self.wall_shot(seg, side);
        if kind == WallHit::Blastable {
            if let Some(wi) = self.walls.wall_at(seg, side) {
                self.walls.damage(&self.tables, &self.mine, wi, o.shields);
            }
        } else if player_shot {
            let keys = self.player.keys;
            let mut snd_out: Option<(i16, u16, u8)> = None;
            kind = self.walls.hit(&self.tables, seg, side, keys, &mut |s, sg, sd| snd_out = Some((s, sg, sd)));
            if let Some((s, sg, sd)) = snd_out {
                let p = self.mine.side_center(usize::from(sg), usize::from(sd));
                self.push_event(Event::Sound { id: s, pos: Some(p), volume: 1.0 });
                self.push_event(Event::DoorOpening { segment: sg, side: sd });
            }
        } else {
            kind = WallHit::NotSpecial;
        }
        let has_wall = self.walls.wall_at(seg, side).is_some();
        let silent = o.flags & object_flags::SILENT != 0;
        // The wall is volatile if either its texture or its overlay is (lava): the
        // shot makes a bigger explosion there that hurts and shoves whatever is near,
        // the player who fired it included.
        let tex = self.mine.segs[seg].sides[side].tex;
        let volatile = self.tables.tmap(tex.base()).volatile || tex.overlay().is_some_and(|t| self.tables.tmap(t).volatile);
        if volatile {
            // VOLATILE_WALL_EXPL_STRENGTH, _IMPACT_SIZE, _DAMAGE_FORCE, _DAMAGE_RADIUS.
            const EXPL_STRENGTH: f32 = 10.0;
            const IMPACT_SIZE: f32 = 3.0;
            const DAMAGE_FORCE: f32 = 5.0;
            const DAMAGE_RADIUS: f32 = 30.0;
            let d = self.difficulty.min(4) as usize;
            self.push_event(Event::Sound { id: crate::game::sound::VOLATILE_WALL_HIT, pos: Some(c.point), volume: 1.0 });
            let parent_robot = a.parent.and_then(|p| self.objects.get(p)).filter(|p| p.kind == obj_type::ROBOT).map_or(255, |p| p.id);
            self.create_badass_explosion(
                seg,
                c.point,
                w.impact_size + IMPACT_SIZE,
                vclip::VOLATILE_WALL_HIT,
                w.strength[d] / 4.0 + EXPL_STRENGTH,
                w.damage_radius + DAMAGE_RADIUS,
                w.strength[d] / 2.0 + DAMAGE_FORCE,
                a.parent,
                a.parent_kind,
                parent_robot,
            );
        } else {
            if (!player_shot || !has_wall || kind == WallHit::NotSpecial) && w.wall_hit_sound >= 0 && !silent {
                self.push_event(Event::Sound { id: w.wall_hit_sound, pos: Some(o.pos), volume: 1.0 });
            }
            if w.wall_hit_vclip >= 0 {
                if w.damage_radius > 0.0 {
                    self.explode_badass_weapon(id);
                } else {
                    self.create_explosion(usize::from(o.segment), o.pos, w.impact_size, w.wall_hit_vclip);
                }
            }
        }
        if player_shot {
            if !silent && a.parent == Some(self.player_id) {
                self.weapon_awareness(&o, PA_WEAPON_WALL_COLLISION);
                self.weapons.stats.wall_hits += 1;
            }
            if o.id != wid::FLARE {
                self.kill(id);
            }
            if !silent {
                match kind {
                    WallHit::NoKey => self.push_event(Event::Sound { id: snd::WEAPON_HIT_DOOR, pos: Some(o.pos), volume: 1.0 }),
                    WallHit::Blastable => self.push_event(Event::Sound { id: snd::WEAPON_HIT_BLASTABLE, pos: Some(o.pos), volume: 1.0 }),
                    _ => {}
                }
            }
        } else {
            self.kill(id);
        }
    }

    // ---------------------------------------------------------------- objects

    /// `maybe_kill_weapon`: most weapons die on a hit; persistent ones and weapons
    /// hit by weapons lose shields instead.
    fn maybe_kill_weapon(&mut self, id: ObjId, other: &Object) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.id == wid::PROXIMITY {
            self.kill(id);
            return;
        }
        if o.phys.flags & pf::PERSISTENT != 0 || other.kind == obj_type::WEAPON {
            if o.phys.flags & pf::PERSISTENT == 0 {
                let loss = if other.kind == obj_type::WEAPON { other.shields * 0.5 } else { other.shields * 0.25 };
                if let Some(ob) = self.objects.get_mut(id) {
                    ob.shields -= loss;
                    if ob.shields <= 0.0 {
                        ob.shields = 0.0;
                        ob.flags |= object_flags::SHOULD_BE_DEAD;
                    }
                }
            }
        } else {
            self.kill(id);
        }
    }

    /// `collide_*_and_weapon`: weapon `id` reached object `other` at `point`.
    pub(crate) fn weapon_hit_object(&mut self, id: ObjId, other: ObjId, point: Vec3) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(oo) = self.objects.get(other).copied() else { return };
        let Some(w) = self.tables.weapon(o.id).copied() else { return };
        let a = *self.weapons.aux(id);
        let damage = o.shields * a.multiplier;
        match oo.kind {
            obj_type::ROBOT => {
                if o.phys.flags & pf::PERSISTENT != 0 {
                    if a.last_hit == Some(other) {
                        return;
                    }
                    self.weapons.aux_mut(id).last_hit = Some(other);
                }
                if a.parent_sig == oo.signature {
                    return;
                }
                // `Boss_hit_this_frame`: it cloaks (or teleports sooner).
                self.boss_touched(other);
                // `Ugly_robot_cheat` (`pletch`).
                self.paint_robot(other);
                if w.damage_radius > 0.0 {
                    self.explode_badass_weapon(id);
                }
                if a.parent_kind == obj_type::PLAYER && oo.flags & object_flags::EXPLODING == 0 {
                    if a.parent == Some(self.player_id) {
                        self.weapon_awareness(&o, PA_WEAPON_ROBOT_COLLISION);
                        self.robot_hit_by_player(other, PA_WEAPON_ROBOT_COLLISION);
                    }
                    let r = self.tables.robot(oo.id).copied();
                    if let Some(r) = r {
                        if r.exp1_vclip >= 0 {
                            self.create_explosion(usize::from(o.segment), point, oo.size * 0.5 * 3.0 / 4.0, r.exp1_vclip);
                        }
                        if r.exp1_sound >= 0 {
                            self.push_event(Event::Sound { id: r.exp1_sound, pos: Some(point), volume: 1.0 });
                        }
                    }
                    if o.flags & object_flags::HARMLESS == 0 {
                        self.weapons.stats.robot_hits += 1;
                        self.push_event(Event::RobotHit { robot: oo.id, damage });
                        if !self.damage_robot(other, damage, a.parent) {
                            self.bump_robot(other, &o);
                        } else if a.parent == Some(self.player_id) {
                            let score = self.tables.robot(oo.id).map_or(0, |r| r.score_value);
                            self.add_score(score);
                            self.weapons.stats.kills += 1;
                            self.push_event(Event::RobotKilled { robot: oo.id, score });
                        }
                    }
                }
                self.maybe_kill_weapon(id, &oo);
            }
            obj_type::PLAYER if other != self.player_id => {
                // Another player's ship (`collide_player_and_weapon` for a remote
                // player): the hit shows and the shot ends here, but only that ship's
                // own machine decides the damage.
                if o.phys.flags & pf::PERSISTENT != 0 {
                    if a.last_hit == Some(other) {
                        return;
                    }
                    self.weapons.aux_mut(id).last_hit = Some(other);
                }
                let s = if self.mp_ship_invulnerable(other) { snd::WEAPON_HIT_DOOR } else { snd::PLAYER_GOT_HIT };
                self.push_event(Event::Sound { id: s, pos: Some(point), volume: 1.0 });
                let size = self.player_hit_flash_size(point);
                self.create_explosion(usize::from(oo.segment), point, size, vclip::PLAYER_HIT);
                if w.damage_radius > 0.0 {
                    self.explode_badass_weapon(id);
                }
                self.maybe_kill_weapon(id, &oo);
            }
            obj_type::PLAYER => {
                if o.phys.flags & pf::PERSISTENT != 0 {
                    if a.last_hit == Some(other) {
                        return;
                    }
                    self.weapons.aux_mut(id).last_hit = Some(other);
                }
                let s = if self.player.invulnerable > 0.0 { snd::WEAPON_HIT_DOOR } else { snd::PLAYER_GOT_HIT };
                self.push_event(Event::Sound { id: s, pos: Some(point), volume: 1.0 });
                let size = self.player_hit_flash_size(point);
                self.create_explosion(usize::from(oo.segment), point, size, vclip::PLAYER_HIT);
                if w.damage_radius > 0.0 {
                    self.explode_badass_weapon(id);
                }
                self.maybe_kill_weapon(id, &oo);
                // Bump (no damage from the bump itself).
                if let Some(p) = self.objects.get_mut(other) {
                    let force = o.phys.velocity * (2.0 * o.phys.mass * p.phys.mass / (o.phys.mass + p.phys.mass).max(0.01));
                    p.phys.velocity = p.phys.velocity + force * (0.25 / p.phys.mass.max(0.1));
                }
                if w.damage_radius <= 0.0 && o.flags & object_flags::HARMLESS == 0 {
                    self.damage_player_from(damage, a.parent, o.id);
                }
                // Robots become aware of a hit player.
                self.push_awareness(PA_WEAPON_ROBOT_COLLISION, oo.segment, oo.pos);
            }
            obj_type::CNTRLCEN => {
                if a.parent_kind == obj_type::PLAYER {
                    if w.damage_radius > 0.0 {
                        self.explode_badass_weapon(id);
                    } else {
                        self.create_explosion(usize::from(oo.segment), point, oo.size * 0.25, vclip::SMALL_EXPLOSION);
                    }
                    self.push_event(Event::Sound { id: snd::CONTROL_CENTER_HIT, pos: Some(point), volume: 1.0 });
                    self.damage_reactor(other, damage);
                } else {
                    self.create_explosion(usize::from(oo.segment), point, oo.size * 0.25, vclip::SMALL_EXPLOSION);
                }
                self.maybe_kill_weapon(id, &oo);
            }
            obj_type::CLUTTER => {
                if let Some(c) = self.objects.get_mut(other) {
                    if c.shields >= 0.0 {
                        c.shields -= o.shields;
                    }
                }
                self.create_explosion(usize::from(oo.segment), point, oo.size * 0.25, vclip::SMALL_EXPLOSION);
                if self.objects.get(other).is_some_and(|c| c.shields < 0.0 && c.flags & object_flags::EXPLODING == 0) {
                    self.explode_object(other, STANDARD_EXPL_DELAY);
                }
                self.maybe_kill_weapon(id, &oo);
            }
            obj_type::WEAPON => {
                let Some(w2) = self.tables.weapon(oo.id).copied() else { return };
                if !(w.destroyable || w2.destroyable) {
                    return;
                }
                // Smart bomb children don't toast each other.
                if o.id == oo.id && a.parent == self.weapons.aux(other).parent {
                    return;
                }
                let mut detonated = [false; 2];
                for (k, (x, xo, xw)) in [(id, o, w), (other, oo, w2)].into_iter().enumerate() {
                    if !xw.destroyable {
                        continue;
                    }
                    if xw.damage_radius > 0.0 {
                        let dist = (o.pos - oo.pos).len();
                        if dist < 5.0 {
                            let victim = if k == 0 { oo } else { o };
                            self.maybe_kill_weapon(x, &victim);
                            if self.objects.get(x).is_some_and(|ob| ob.is_dead()) {
                                self.explode_badass_weapon(x);
                                if xw.robot_hit_sound >= 0 {
                                    self.push_event(Event::Sound { id: xw.robot_hit_sound, pos: Some(point), volume: 1.0 });
                                }
                            }
                        } else if let Some(ob) = self.objects.get_mut(x) {
                            ob.lifetime = ob.lifetime.min((dist / 64.0).min(1.0));
                        }
                        detonated[k] = true;
                    }
                    let _ = xo;
                }
                if detonated[0] {
                    self.maybe_kill_weapon(other, &o);
                }
                if detonated[1] {
                    self.maybe_kill_weapon(id, &oo);
                }
            }
            _ => {}
        }
    }

    /// Size of the player-hit flash (`VCLIP_PLAYER_HIT`). Descent makes it 5 units
    /// (half-size) on the ship's hull, ~4.6 units from the eye, which fills the whole
    /// view in the first person (as big blocky texels on the NV1). We keep Descent's
    /// size for other viewers but limit it to about a third of the screen seen from
    /// the cockpit (a deliberate deviation, lead's call).
    pub(crate) fn player_hit_flash_size(&self, point: Vec3) -> f32 {
        let (cam, _) = self.camera();
        let dist = (point - cam.pos).len();
        (dist * 0.3).clamp(0.5, 5.0)
    }

    /// `bump_two_objects` for a weapon that didn't kill a robot: push the robot.
    fn bump_robot(&mut self, robot: ObjId, weapon: &Object) {
        if let Some(r) = self.objects.get_mut(robot) {
            let m1 = weapon.phys.mass.max(0.01);
            let m2 = r.phys.mass.max(0.1);
            let force = (weapon.phys.velocity - r.phys.velocity) * (2.0 * m1 * m2 / (m1 + m2));
            r.phys.velocity = r.phys.velocity + force * (1.0 / m2);
            // `bump_this_object`: turn towards a fraction of the force.
            let f2 = force * (1.0 / (4 + i32::from(self.difficulty)) as f32);
            crate::robots::collide::phys_apply_rot(r, f2);
        }
    }

    // ---------------------------------------------------------------- damage

    /// `apply_damage_to_robot`: returns true when the robot died (a boss starts its
    /// death roll instead of exploding).
    pub fn damage_robot(&mut self, id: ObjId, damage: f32, killer: Option<ObjId>) -> bool {
        let Some(o) = self.objects.get(id).copied() else { return false };
        if o.flags & object_flags::EXPLODING != 0 || o.shields < 0.0 || o.is_dead() {
            return false;
        }
        let boss = self.tables.robot(o.id).is_some_and(|r| r.boss != 0);
        if boss {
            self.robots.boss.been_hit = true;
        }
        let shields = o.shields - damage;
        if let Some(ob) = self.objects.get_mut(id) {
            ob.shields = shields;
        }
        if shields < 0.0 {
            self.weapons.kills += 1;
            let _ = killer;
            if boss {
                self.start_boss_death(id);
            } else {
                self.explode_object(id, STANDARD_EXPL_DELAY);
            }
            return true;
        }
        false
    }

    /// `apply_damage_to_controlcen`: the reactor's shields; at zero it is destroyed
    /// (doors linked to it open, `Event::ReactorDestroyed` for track E's countdown,
    /// `CONTROL_CEN_SCORE` points).
    pub fn damage_reactor(&mut self, id: ObjId, damage: f32) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.flags & object_flags::EXPLODING != 0 || o.shields < 0.0 {
            return;
        }
        let shields = o.shields - damage;
        if let Some(ob) = self.objects.get_mut(id) {
            ob.shields = shields;
        }
        self.reactor.been_hit = true;
        if shields < 0.0 {
            self.start_countdown(Some(id));
            self.reactor_destroyed();
            self.add_score(CONTROL_CEN_SCORE);
            self.push_event(Event::ReactorDestroyed);
            self.push_event(Event::Sound { id: snd::CONTROL_CENTER_DESTROYED, pos: Some(o.pos), volume: 1.0 });
            self.explode_object(id, 0.0);
        }
    }

    /// `explode_object`: blow up a robot / reactor / clutter / debris, after
    /// `delay` seconds (a placeholder fireball times the second explosion).
    pub fn explode_object(&mut self, id: ObjId, delay: f32) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.flags & object_flags::EXPLODING != 0 {
            return;
        }
        if let Some(ob) = self.objects.get_mut(id) {
            ob.flags |= object_flags::EXPLODING;
        }
        if delay > 0.0 {
            let mut ph = Object::new(obj_type::FIREBALL, 255, o.segment, o.pos, Mat3::IDENTITY, 0.0);
            ph.lifetime = delay;
            match self.spawn(ph) {
                Some(pid) => {
                    let a = self.weapons.aux_mut(pid);
                    *a = Default::default();
                    a.delete_obj = Some(id);
                    a.spawn_time = 0.0;
                    a.delete_time = -1.0;
                }
                None => self.maybe_delete_object(id),
            }
            return;
        }
        let vclip = self.explosion_vclip(&o, 0);
        match self.create_explosion(usize::from(o.segment), o.pos, o.size * EXPLOSION_SCALE, vclip) {
            Some(e) => {
                if o.kind != obj_type::DEBRIS && o.movement == Movement::Physics {
                    if let Some(eo) = self.objects.get_mut(e) {
                        eo.movement = Movement::Physics;
                        eo.phys = o.phys;
                        eo.phys.flags = 0;
                    }
                }
                if matches!(o.render, Render::Model { .. }) && o.kind != obj_type::DEBRIS {
                    self.explode_model(id);
                }
                self.maybe_delete_object(id);
            }
            None => self.maybe_delete_object(id),
        }
    }

    /// `get_explosion_vclip`.
    fn explosion_vclip(&self, o: &Object, stage: u8) -> i16 {
        if o.kind == obj_type::ROBOT {
            if let Some(r) = self.tables.robot(o.id) {
                if stage == 0 && r.exp1_vclip > -1 {
                    return r.exp1_vclip;
                }
                if stage == 1 && r.exp2_vclip > -1 {
                    return r.exp2_vclip;
                }
            }
        } else if o.kind == obj_type::PLAYER && self.tables.ship_expl_vclip > -1 {
            return self.tables.ship_expl_vclip;
        }
        vclip::SMALL_EXPLOSION
    }

    /// `maybe_delete_object`: switch to the destroyed model if there is one, else
    /// remove the object (the player's ship just stops being drawn).
    fn maybe_delete_object(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.kind == obj_type::PLAYER {
            if let Some(p) = self.objects.get_mut(id) {
                p.render = Render::None;
            }
            return;
        }
        if o.kind == obj_type::CNTRLCEN {
            if let (Render::Model { model, .. }, Some(dead)) = (o.render, self.tables.objects.reactor_dead_model) {
                let _ = model;
                if let Some(ob) = self.objects.get_mut(id) {
                    ob.render = Render::Model { model: dead, tmap_override: None };
                    ob.flags |= object_flags::EXPLODING;
                }
                return;
            }
        }
        self.kill(id);
    }

    /// `explode_model`: debris for every submodel but the body.
    fn explode_model(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Render::Model { model, tmap_override } = o.render else { return };
        let n = self.tables.model_submodels.get(usize::from(model)).map_or(0, |s| s.len());
        for k in 1..n {
            self.create_debris(&o, model, tmap_override, k as u8);
        }
    }

    /// `object_create_debris`: submodel `k` of `parent`'s model flies off.
    fn create_debris(&mut self, parent: &Object, model: u16, tmap_override: Option<u16>, k: u8) {
        let Some(sub) = self.tables.model_submodels.get(usize::from(model)).and_then(|s| s.get(usize::from(k))).copied() else { return };
        let size = sub.radius.max(0.25);
        let mut o = Object::new(obj_type::DEBRIS, 0, parent.segment, parent.pos, parent.orient, size);
        o.render = Render::Submodel { model, submodel: k, tmap_override };
        o.movement = Movement::Physics;
        let dir = self.random_vector();
        let speed = 10.0 + 30.0 * self.frand();
        o.phys.velocity = dir * speed + parent.phys.velocity;
        o.phys.rotvel = Vec3 { x: 10.0 * 0x2000 as f32 / (3.0 * 65536.0), y: 10.0 * 0x4000 as f32 / (3.0 * 65536.0), z: 10.0 * 0x7000 as f32 / (3.0 * 65536.0) };
        o.phys.mass = (parent.phys.mass * size / parent.size.max(0.1)).max(0.1);
        o.phys.drag = 0.0;
        o.lifetime = DEBRIS_LIFE;
        if let Some(id) = self.spawn(o) {
            *self.weapons.aux_mut(id) = Default::default();
        }
    }

    // ---------------------------------------------------------------- drops

    /// `maybe_replace_powerup_with_energy`: a weapon the player already has drops as
    /// energy (vulcan: as ammo) instead.
    fn replace_powerup(&self, id: u8) -> u8 {
        let p = &self.player;
        match id {
            powerup::VULCAN_WEAPON if p.primaries & 2 != 0 => powerup::VULCAN_AMMO,
            powerup::SPREADFIRE_WEAPON if p.primaries & 4 != 0 => powerup::ENERGY,
            powerup::PLASMA_WEAPON if p.primaries & 8 != 0 => powerup::ENERGY,
            powerup::FUSION_WEAPON if p.primaries & 16 != 0 => powerup::ENERGY,
            powerup::QUAD_FIRE if p.quad_lasers => powerup::ENERGY,
            powerup::LASER if p.laser_level >= crate::game::MAX_LASER_LEVEL => powerup::ENERGY,
            _ => id,
        }
    }

    /// `object_create_egg`: drops `count` powerups (or robots) of `id` where `o` is.
    pub fn create_egg(&mut self, o: &Object, robots: bool, id: u8, count: u8) {
        let old_mag = o.phys.velocity.len();
        for _ in 0..count {
            if robots {
                let Some(r) = self.tables.robot(id).copied() else { return };
                let Some(model) = r.model else { return };
                let size = self.tables.model_radii.get(usize::from(model)).copied().unwrap_or(4.0);
                let mut v = o.phys.velocity.normalized();
                v = v + Vec3 { x: (self.rand() - 16384) as f32 * (2.0 / 65536.0), y: (self.rand() - 16384) as f32 * (2.0 / 65536.0), z: (self.rand() - 16384) as f32 * (2.0 / 65536.0) };
                let v = v.normalized() * ((32.0 + old_mag) * 2.0);
                let mut n = Object::new(obj_type::ROBOT, id, o.segment, o.pos, Mat3::IDENTITY, size);
                n.render = Render::Model { model, tmap_override: None };
                n.movement = Movement::Physics;
                n.phys.velocity = v;
                n.phys.mass = r.mass;
                n.phys.drag = r.drag;
                n.phys.flags = pf::LEVELLING;
                n.shields = r.strength;
                n.control = ascent_formats::gamedata::control_type::AI;
                if let Some(nid) = self.spawn(n) {
                    *self.weapons.aux_mut(nid) = Default::default();
                    self.robot_spawned(nid, crate::robots::aib::NORMAL, -1, true);
                }
            } else {
                let id = self.replace_powerup(id);
                let Some(p) = self.tables.powerups.get(usize::from(id)).copied() else { return };
                let Ok(vc) = u16::try_from(p.vclip) else { return };
                let s = old_mag + 32.0;
                let mut v = o.phys.velocity;
                v = v + Vec3 { x: s * (self.frand() - 0.5), y: s * (self.frand() - 0.5), z: s * (self.frand() - 0.5) };
                let mut n = Object::new(obj_type::POWERUP, id, o.segment, o.pos, Mat3::IDENTITY, p.size);
                n.render = Render::Vclip { vclip: vc, time: 0.0 };
                n.movement = Movement::Physics;
                n.phys.velocity = v;
                n.phys.drag = 512.0 / 65536.0;
                n.phys.mass = 1.0;
                n.phys.flags = pf::BOUNCE;
                n.control = ascent_formats::gamedata::control_type::POWERUP;
                if matches!(id, powerup::MISSILE_1 | powerup::MISSILE_4 | powerup::SHIELD_BOOST | powerup::ENERGY) {
                    n.lifetime = (self.frand() + 3.0) * 64.0;
                }
                if let Some(nid) = self.spawn(n) {
                    *self.weapons.aux_mut(nid) = Default::default();
                }
            }
        }
    }

    // ---------------------------------------------------------------- sequence

    /// `do_explosion_sequence` / `do_debris_frame` for every fireball and piece of
    /// debris: the delayed second explosion, drops, debris, and the final removal.
    pub(crate) fn explosions_update(&mut self) {
        let n = self.objects.live.len();
        for k in 0..n {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id).copied() else { continue };
            if o.is_dead() {
                continue;
            }
            if o.kind == obj_type::DEBRIS {
                if o.lifetime <= self.tick {
                    self.explode_object(id, 0.0);
                }
                continue;
            }
            if o.kind != obj_type::FIREBALL {
                continue;
            }
            let a = *self.weapons.aux(id);
            if a.delete_obj.is_none() {
                continue;
            }
            let left = o.lifetime - self.tick;
            if a.spawn_time >= 0.0 && left <= a.spawn_time {
                self.weapons.aux_mut(id).spawn_time = -1.0;
                let Some(del) = a.delete_obj else { continue };
                let Some(d) = self.objects.get(del).copied() else { continue };
                let v = self.explosion_vclip(&d, 1);
                let expl = self.create_explosion(usize::from(d.segment), d.pos, d.size * EXPLOSION_SCALE, v);
                // Drops: the level's contents, else the robot type's.
                if d.contains.2 > 0 {
                    let robots = d.contains.0 == obj_type::ROBOT;
                    self.create_egg(&d, robots, d.contains.1, d.contains.2);
                } else if d.kind == obj_type::ROBOT {
                    if let Some(r) = self.tables.robot(d.id).copied() {
                        if r.contains_count > 0 && ((self.rand() * 16) >> 15) < i32::from(r.contains_prob) {
                            let count = (((self.rand() * i32::from(r.contains_count)) >> 15) + 1) as u8;
                            self.create_egg(&d, r.contains_robots, r.contains_id, count);
                        }
                    }
                }
                if d.kind == obj_type::ROBOT {
                    if let Some(r) = self.tables.robot(d.id) {
                        if r.exp2_sound > -1 {
                            self.push_event(Event::Sound { id: r.exp2_sound, pos: Some(d.pos), volume: 1.0 });
                        }
                    }
                }
                if matches!(d.render, Render::Model { .. }) {
                    self.explode_model(del);
                }
                match expl {
                    Some(e) => {
                        if d.movement == Movement::Physics {
                            if let Some(eo) = self.objects.get_mut(e) {
                                eo.movement = Movement::Physics;
                                eo.phys = d.phys;
                                eo.phys.flags = 0;
                            }
                        }
                        let life = self.objects.get(e).map_or(0.0, |eo| eo.lifetime);
                        let ea = self.weapons.aux_mut(e);
                        ea.delete_time = life * 0.5;
                        ea.delete_obj = Some(del);
                        ea.spawn_time = -1.0;
                    }
                    None => self.maybe_delete_object(del),
                }
            }
            let a = *self.weapons.aux(id);
            if a.delete_time >= 0.0 && left <= a.delete_time {
                self.weapons.aux_mut(id).delete_time = -1.0;
                if let Some(del) = a.delete_obj {
                    self.maybe_delete_object(del);
                }
            }
        }
    }
}
