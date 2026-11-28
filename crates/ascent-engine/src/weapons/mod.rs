//! Weapons (Descent 1 laser.c / weapon.c): the player's firing and weapon selection,
//! projectile objects (`Laser_create_new`), their per-tick behaviour (`Laser_do_weapon_
//! sequence`: lifetime, homing, fusion speed) and the collision responses in
//! `collide` (walls, robots, the player, other weapons, explosions, debris, drops).
//!
//! Projectiles are ordinary `Object`s of kind `WEAPON` moved by `physics::sim` like
//! everything else; the per-object data Descent keeps in `laser_info` / `expl_info`
//! lives in `Weapons::aux`, a slot-parallel array sized at construction, so nothing
//! here allocates per tick.

pub mod collide;
pub mod death;

use alloc::vec::Vec;

use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Mat3, Vec3};

use crate::api::{Event, PRIMARY_NAMES, SECONDARY_NAMES};
use crate::fvi::HitKind;
use crate::game::Game;
use crate::object::{object_flags, Movement, ObjId, Object, Render, MAX_OBJECTS};
use crate::physics::pf;
use crate::tables::{WeaponInfo, WeaponRender};
use crate::text;

/// Descent 1 weapon ids (laser.h).
pub mod wid {
    pub const LASER1: u8 = 0;
    pub const LASER4: u8 = 3;
    pub const CONCUSSION: u8 = 8;
    pub const FLARE: u8 = 9;
    pub const VULCAN: u8 = 11;
    pub const SPREADFIRE: u8 = 12;
    pub const PLASMA: u8 = 13;
    pub const FUSION: u8 = 14;
    pub const HOMING: u8 = 15;
    pub const PROXIMITY: u8 = 16;
    pub const SMART: u8 = 17;
    pub const MEGA: u8 = 18;
    pub const PLAYER_SMART_HOMING: u8 = 19;
    pub const ROBOT_SMART_HOMING: u8 = 29;
}

/// Primary / secondary weapon index -> weapon id.
pub const PRIMARY_IDS: [u8; 5] = [wid::LASER1, wid::VULCAN, wid::SPREADFIRE, wid::PLASMA, wid::FUSION];
pub const SECONDARY_IDS: [u8; 5] = [wid::CONCUSSION, wid::HOMING, wid::PROXIMITY, wid::SMART, wid::MEGA];

pub const LASER_INDEX: u8 = 0;
pub const VULCAN_INDEX: u8 = 1;
pub const SPREADFIRE_INDEX: u8 = 2;
pub const PLASMA_INDEX: u8 = 3;
pub const FUSION_INDEX: u8 = 4;
pub const CONCUSSION_INDEX: u8 = 0;
pub const HOMING_INDEX: u8 = 1;
pub const PROXIMITY_INDEX: u8 = 2;
pub const SMART_INDEX: u8 = 3;
pub const MEGA_INDEX: u8 = 4;

/// Sounds (sounds.h).
pub mod snd {
    pub const WEAPON_HIT_DOOR: i16 = 27;
    pub const WEAPON_HIT_BLASTABLE: i16 = 11;
    pub const BADASS_EXPLOSION: i16 = 11;
    pub const ROBOT_HIT_PLAYER: i16 = 17;
    pub const ROBOT_HIT: i16 = 20;
    pub const ROBOT_DESTROYED: i16 = 21;
    pub const CONTROL_CENTER_HIT: i16 = 30;
    pub const CONTROL_CENTER_DESTROYED: i16 = 31;
    pub const FUSION_WARMUP: i16 = 34;
    pub const PLAYER_GOT_HIT: i16 = 71;
    pub const GOOD_SELECTION_PRIMARY: i16 = 153;
    pub const GOOD_SELECTION_SECONDARY: i16 = 154;
    pub const ALREADY_SELECTED: i16 = 155;
    pub const BAD_SELECTION: i16 = 156;
}

/// Vclips (vclip.h).
pub mod vclip {
    pub const PLAYER_HIT: i16 = 1;
    pub const SMALL_EXPLOSION: i16 = 2;
    pub const VOLATILE_WALL_HIT: i16 = 5;
}

/// Seconds a homing missile flies straight before tracking.
pub const HOMING_STRAIGHT_TIME: f32 = 1.0 / 8.0;
/// Homing: smallest forward . to_goal that keeps a lock (`MIN_TRACKABLE_DOT`).
pub const MIN_TRACKABLE_DOT: f32 = 0.75;
pub const MAX_TRACKABLE_DIST: f32 = 250.0;
/// Seconds before a new weapon can fire after selecting it (`REARM_TIME`).
pub const REARM_TIME: f32 = 1.0;
/// Robot death explosion delay (`STANDARD_EXPL_DELAY`).
pub const STANDARD_EXPL_DELAY: f32 = 0.25;
/// Explosion size over object size (`EXPLOSION_SCALE`).
pub const EXPLOSION_SCALE: f32 = 2.5;
pub const EXTRA_SHIP_SCORE: i32 = 50_000;
/// Player ship gun numbers.
pub const GUN_CENTER: usize = 6;
pub const GUN_MISSILE: usize = 4;
pub const GUN_BOMB: usize = 7;

/// Per-object data the weapon and explosion code keeps (Descent's `laser_info` /
/// `expl_info`), indexed by object slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aux {
    /// Who fired it (the topmost shooter for children of weapons) and its signature.
    pub parent: Option<ObjId>,
    pub parent_sig: u32,
    /// `obj_type` of the shooter.
    pub parent_kind: u8,
    /// Damage multiplier (quad lasers 3/4, fusion charge).
    pub multiplier: f32,
    /// Game time the object was created.
    pub created: f32,
    /// Homing target.
    pub track: Option<ObjId>,
    pub track_sig: u32,
    /// Last object a persistent weapon hit (hit once per object).
    pub last_hit: Option<ObjId>,
    /// Explosions: the object to blow up / delete when `lifetime` falls below these.
    pub delete_obj: Option<ObjId>,
    pub spawn_time: f32,
    pub delete_time: f32,
}

impl Default for Aux {
    fn default() -> Self {
        Aux {
            parent: None,
            parent_sig: 0,
            parent_kind: 0,
            multiplier: 1.0,
            created: 0.0,
            track: None,
            track_sig: 0,
            last_hit: None,
            delete_obj: None,
            spawn_time: -1.0,
            delete_time: -1.0,
        }
    }
}

/// Where the player's shots and hits went (RESULT.TXT, tests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WeaponStats {
    pub shots: u32,
    pub robot_hits: u32,
    pub wall_hits: u32,
    pub kills: u32,
    /// Monitors and the like shot out (`check_effect_blowup`).
    pub effects_blown: u32,
}

/// Something robots may notice (`create_awareness_event`): a shot hitting a wall or
/// a robot, the player bumping a robot, a robot firing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Awareness {
    pub segment: u16,
    pub pos: Vec3,
    /// `PA_*` level (1 nearby robot fired, 2 weapon hit wall, 3 player collision,
    /// 4 weapon hit robot).
    pub level: u8,
}

pub const PA_NEARBY_ROBOT_FIRED: u8 = 1;
pub const PA_WEAPON_WALL_COLLISION: u8 = 2;
pub const PA_PLAYER_COLLISION: u8 = 3;
pub const PA_WEAPON_ROBOT_COLLISION: u8 = 4;

pub struct Weapons {
    pub aux: Vec<Aux>,
    /// Weapons that moved this tick: (id, position and segment before the move).
    pub moved: Vec<(ObjId, Vec3, u16)>,
    /// Robots read these each tick (`set_player_awareness_all`), then clear them.
    pub awareness: Vec<Awareness>,
    pub stats: WeaponStats,
    /// Game time the primary / secondary / flare may fire again.
    pub next_primary: f32,
    pub next_secondary: f32,
    pub next_flare: f32,
    pub last_primary_fired: f32,
    pub spreadfire_toggle: bool,
    /// Alternates the left / right missile gun.
    pub missile_gun: u8,
    /// Fusion charge-up (seconds held).
    pub fusion_charge: f32,
    pub fusion_next_sound: f32,
    /// Fire the fusion cannon at this game time (0: not charging).
    pub fusion_auto_fire: f32,
    /// Last tick's inputs, for edge detection.
    pub prev_select: u8,
    pub prev_flare: bool,
    pub prev_bomb: bool,
    /// Laser bolts are spawned this far down the barrel (jitter, `Laser_offset`).
    pub laser_offset: f32,
    /// Robot kills this level.
    pub kills: u32,
    /// A shot the player fired this tick (robots in its line may dodge it).
    pub player_fired: Option<ObjId>,
    /// `Muzzle_data`: where robots last fired (game time, segment, position), a ring of
    /// `MUZZLE_QUEUE_MAX` (8); each lights the walls for 1/3 s (`lighting.rs`).
    pub muzzle: [Option<(f32, u16, Vec3)>; 8],
    pub muzzle_next: usize,
}

impl Weapons {
    pub fn new() -> Self {
        Weapons {
            aux: alloc::vec![Aux::default(); MAX_OBJECTS],
            moved: Vec::with_capacity(MAX_OBJECTS),
            awareness: Vec::with_capacity(64),
            stats: WeaponStats::default(),
            next_primary: 0.0,
            next_secondary: 0.0,
            next_flare: 0.0,
            last_primary_fired: -10.0,
            spreadfire_toggle: false,
            missile_gun: 0,
            fusion_charge: 0.0,
            fusion_next_sound: 0.0,
            fusion_auto_fire: 0.0,
            prev_select: 0,
            prev_flare: false,
            prev_bomb: false,
            laser_offset: 0.0,
            kills: 0,
            player_fired: None,
            muzzle: [None; 8],
            muzzle_next: 0,
        }
    }

    pub fn aux(&self, id: ObjId) -> &Aux {
        &self.aux[usize::from(id.0)]
    }

    pub fn aux_mut(&mut self, id: ObjId) -> &mut Aux {
        &mut self.aux[usize::from(id.0)]
    }

    /// `laser_are_related`: `w` (a weapon) must not collide with `other`: its parent
    /// (a proximity bomb may hit its owner after 2 s), or a sibling shot (unless one
    /// is a proximity bomb).
    pub fn related(&self, w: ObjId, wo: &Object, other: ObjId, oo: &Object, time: f32) -> bool {
        let a = self.aux(w);
        if a.parent == Some(other) && a.parent_sig == oo.signature {
            return wo.id != wid::PROXIMITY || a.created + 2.0 >= time;
        }
        if oo.kind == obj_type::WEAPON {
            let b = self.aux(other);
            if b.parent == Some(w) && b.parent_sig == wo.signature {
                return true;
            }
            if a.parent_sig == b.parent_sig && a.parent.is_some() {
                return wo.id != wid::PROXIMITY && oo.id != wid::PROXIMITY;
            }
        }
        false
    }
}

impl Default for Weapons {
    fn default() -> Self {
        Self::new()
    }
}

/// Local (right, up, forward) -> world for a frame.
pub fn to_world(m: &Mat3, l: Vec3) -> Vec3 {
    m.r * l.x + m.u * l.y + m.f * l.z
}

/// Quick length like Descent's `vm_vec_mag_quick` is not needed: the P166 x87 sqrt is fine.
fn len(v: Vec3) -> f32 {
    v.len()
}

impl Game {
    /// C's `rand()`: 0..=32767, deterministic (xorshift32).
    pub fn rand(&mut self) -> i32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x >> 8) & 0x7fff) as i32
    }

    /// 0..1.
    pub fn frand(&mut self) -> f32 {
        self.rand() as f32 * (1.0 / 32768.0)
    }

    /// A random unit vector (`make_random_vector`).
    pub fn random_vector(&mut self) -> Vec3 {
        let v = vec3((self.rand() - 16384) as f32 + 0.5, (self.rand() - 16384) as f32, (self.rand() - 16384) as f32);
        v.normalized()
    }

    /// Energy a weapon costs at this difficulty (trainee / rookie pay less).
    fn energy_cost(&self, w: &WeaponInfo) -> f32 {
        if self.difficulty < 2 {
            w.energy_usage * f32::from(self.difficulty + 2) * 0.25
        } else {
            w.energy_usage
        }
    }

    /// `player_has_weapon` bits: 1 owns it, 2 has the energy, 4 has the ammo.
    pub fn player_has_weapon(&self, index: u8, secondary: bool) -> u8 {
        let p = &self.player;
        let mut r = 0;
        if !secondary {
            let w = self.tables.weapon(PRIMARY_IDS[usize::from(index)]);
            if p.primaries & (1 << index) != 0 {
                r |= 1;
            }
            let ammo = if index == VULCAN_INDEX { p.vulcan_ammo } else { 0 };
            if w.map_or(true, |w| i32::from(w.ammo_usage) <= ammo) {
                r |= 4;
            }
            if w.map_or(true, |w| w.energy_usage <= p.energy) {
                r |= 2;
            }
        } else {
            let w = self.tables.weapon(SECONDARY_IDS[usize::from(index)]);
            r |= 1; // secondaries are "owned" when there is ammo
            if w.map_or(true, |w| i32::from(w.ammo_usage) <= i32::from(p.secondary_ammo[usize::from(index)])) {
                r |= 4;
            }
            if w.map_or(true, |w| w.energy_usage <= p.energy) {
                r |= 2;
            }
        }
        r
    }

    /// `select_weapon`: switches with the rearm delay and the HUD message.
    pub fn select_weapon(&mut self, index: u8, secondary: bool, message: bool, rearm: bool) {
        if !secondary {
            if self.player.primary != index {
                if rearm {
                    self.push_event(Event::Sound { id: snd::GOOD_SELECTION_PRIMARY, pos: None, volume: 1.0 });
                    self.weapons.next_primary = self.time + REARM_TIME;
                } else {
                    self.weapons.next_primary = 0.0;
                }
            } else if rearm {
                self.push_event(Event::Sound { id: snd::ALREADY_SELECTED, pos: None, volume: 1.0 });
            }
            self.player.primary = index;
            if message {
                self.message(text!("{} selected!", PRIMARY_NAMES[usize::from(index)]));
            }
        } else {
            if self.player.secondary != index {
                if rearm {
                    self.push_event(Event::Sound { id: snd::GOOD_SELECTION_SECONDARY, pos: None, volume: 1.0 });
                    self.weapons.next_secondary = self.time + REARM_TIME;
                } else {
                    self.weapons.next_secondary = 0.0;
                }
            } else if rearm {
                self.push_event(Event::Sound { id: snd::ALREADY_SELECTED, pos: None, volume: 1.0 });
            }
            self.player.secondary = index;
            if message {
                self.message(text!("{} selected!", SECONDARY_NAMES[usize::from(index)]));
            }
        }
        self.weapons.fusion_charge = 0.0;
        self.weapons.fusion_auto_fire = 0.0;
    }

    /// `do_weapon_select`: the player pressed a weapon key.
    pub fn do_weapon_select(&mut self, index: u8, secondary: bool) {
        let have = self.player_has_weapon(index, secondary);
        if !secondary {
            let name = PRIMARY_NAMES[usize::from(index)];
            if have & 1 == 0 {
                self.message(text!("You don't have the {}!", name));
                self.push_event(Event::Sound { id: snd::BAD_SELECTION, pos: None, volume: 1.0 });
                return;
            }
            if have & 4 == 0 {
                self.message(text!("You don't have any ammo for the {}!", name));
                self.push_event(Event::Sound { id: snd::BAD_SELECTION, pos: None, volume: 1.0 });
                return;
            }
        } else if have != 7 {
            self.message(text!("You have no {}s!", SECONDARY_NAMES[usize::from(index)]));
            self.push_event(Event::Sound { id: snd::BAD_SELECTION, pos: None, volume: 1.0 });
            return;
        }
        self.select_weapon(index, secondary, true, true);
    }

    /// `auto_select_weapon`: the current weapon can't fire, pick the next best.
    pub fn auto_select_weapon(&mut self, secondary: bool) {
        if !secondary {
            if self.player_has_weapon(self.player.primary, false) == 7 {
                return;
            }
            let mut cur = self.player.primary;
            loop {
                cur = if cur == 0 { 4 } else { cur - 1 };
                // The fusion cannon "costs" nothing per shot: never auto-select it.
                if cur == FUSION_INDEX {
                    continue;
                }
                if cur == self.player.primary {
                    self.message(text!("No primary weapons available!"));
                    self.select_weapon(0, false, false, true);
                    return;
                }
                if self.player_has_weapon(cur, false) == 7 {
                    self.select_weapon(cur, false, true, true);
                    return;
                }
            }
        } else if self.player.secondary != PROXIMITY_INDEX && self.player_has_weapon(self.player.secondary, true) != 7 {
            if self.player.secondary > SMART_INDEX && self.player_has_weapon(SMART_INDEX, true) == 7 {
                self.select_weapon(SMART_INDEX, true, true, true);
            } else if self.player_has_weapon(HOMING_INDEX, true) == 7 {
                self.select_weapon(HOMING_INDEX, true, true, true);
            } else if self.player_has_weapon(CONCUSSION_INDEX, true) == 7 {
                self.select_weapon(CONCUSSION_INDEX, true, true, true);
            }
        }
    }

    /// `add_points_to_score`, with the extra life every 50000; nothing once cheats
    /// are on.
    pub fn add_score(&mut self, points: i32) {
        if points == 0 || self.player.cheats.enabled {
            return;
        }
        let prev = self.player.score;
        self.player.score += points;
        let extra = self.player.score / EXTRA_SHIP_SCORE - prev / EXTRA_SHIP_SCORE;
        if extra > 0 {
            self.player.lives += extra;
            self.message(text!("Extra life!"));
            let s = self.tables.powerups.first().map_or(-1, |p| p.hit_sound);
            if s >= 0 {
                self.push_event(Event::Sound { id: s, pos: None, volume: 1.0 });
            }
        }
    }

    /// The segment containing `pos`, starting from `hint` (`find_point_seg`).
    pub fn find_point_seg(&self, pos: Vec3, hint: usize) -> Option<usize> {
        if self.mine.contains(hint, pos, 1e-3) {
            return Some(hint);
        }
        for s in &self.mine.segs[hint].sides {
            if let Some(c) = s.child {
                if self.mine.contains(usize::from(c), pos, 1e-3) {
                    return Some(usize::from(c));
                }
            }
        }
        None
    }

    /// Line of sight between two points (`object_to_object_visibility`): no solid
    /// wall or closed door in between.
    pub fn visible(&mut self, seg: usize, from: Vec3, to: Vec3) -> bool {
        let hit = self.sweep(seg, from, to, 1.0 / 4096.0);
        hit.kind == HitKind::None
    }

    // ---------------------------------------------------------------- creation

    /// `Laser_create_new`: fires weapon `weapon` from `pos` (in `seg`) along `dir` for
    /// `parent`. Returns the new object.
    pub fn fire_weapon(&mut self, parent: ObjId, weapon: u8, pos: Vec3, seg: usize, dir: Vec3, make_sound: bool) -> Option<ObjId> {
        let w = *self.tables.weapon(weapon)?;
        let po = *self.objects.get(parent)?;
        let d = self.difficulty.min(4) as usize;
        let dir = dir.normalized();
        let (render, mut size, mut length) = match w.render {
            WeaponRender::Blob { bitmap, aspect } => {
                let s = w.blob_size;
                let (hw, hh) = if aspect > 1.0 { (s, s / aspect) } else { (s * aspect, s) };
                (Render::Sprite { bitmap, half_w: hw, half_h: hh }, s, 0.0)
            }
            WeaponRender::Model { model, .. } => {
                let r = self.tables.model_radii.get(usize::from(model)).copied().unwrap_or(1.0);
                (Render::Model { model, tmap_override: None }, r / w.lw_ratio.max(0.01), r * 2.0)
            }
            WeaponRender::Vclip(v) => (Render::Vclip { vclip: v, time: 0.0 }, w.blob_size, 0.0),
            WeaponRender::None => (Render::None, 1.0, 0.0),
        };
        if size <= 0.0 {
            size = 0.1;
        }
        let orient = if matches!(render, Render::Model { .. }) || w.homing { Mat3::look_along(dir, po.orient.u) } else { Mat3::look_along(dir, vec3(0.0, 1.0, 0.0)) };
        let mut o = Object::new(obj_type::WEAPON, weapon, seg as u16, pos, orient, size);
        o.movement = Movement::Physics;
        o.render = render;
        o.phys.mass = w.mass;
        o.phys.drag = w.drag;
        if w.bounce {
            o.phys.flags |= pf::BOUNCE;
        }
        if weapon == wid::FLARE {
            o.phys.flags |= pf::STICK;
        }
        if w.persistent {
            o.phys.flags |= pf::PERSISTENT;
        }
        // Smart bomb children bounce for their first half second so a wall right there
        // doesn't set them off.
        if weapon == wid::PLAYER_SMART_HOMING || weapon == wid::ROBOT_SMART_HOMING {
            o.phys.flags |= pf::BOUNCE;
        }
        o.shields = w.strength[d];
        o.lifetime = w.lifetime;
        if weapon == wid::FLARE {
            o.lifetime += (self.rand() - 16384) as f32 * (4.0 / 65536.0);
        }
        o.parent = Some(parent);
        let mut aux = Aux { parent: Some(parent), parent_sig: po.signature, parent_kind: po.kind, created: self.time, ..Default::default() };
        if po.kind == obj_type::WEAPON {
            // Children of weapons belong to the original shooter.
            let pa = *self.weapons.aux(parent);
            aux.parent = pa.parent;
            aux.parent_sig = pa.parent_sig;
            aux.parent_kind = pa.parent_kind;
            o.parent = pa.parent;
        }
        // The local player's quad lasers and fusion charge (a remote player's shot gets
        // its multiplier from the `Fire` event).
        if parent == self.player_id {
            if weapon == wid::FUSION {
                let c = self.weapons.fusion_charge;
                aux.multiplier = if c <= 0.0 { 1.0 } else if c <= 4.0 { 1.0 + c * 0.5 } else { 4.0 };
            } else if weapon <= wid::LASER4 && self.player.quad_lasers {
                aux.multiplier = 0.75;
            }
        }
        // do_muzzle_stuff: robot shots light the walls around the gun.
        if po.kind == obj_type::ROBOT {
            let k = self.weapons.muzzle_next;
            self.weapons.muzzle[k] = Some((self.time, seg as u16, pos));
            self.weapons.muzzle_next = (k + 1) % self.weapons.muzzle.len();
        }
        // Muzzle flash for robot shots (the player's own would fill the screen).
        if po.kind == obj_type::ROBOT && w.flash_vclip >= 0 {
            self.create_explosion(seg, pos, w.flash_size, w.flash_vclip);
        }
        if make_sound && w.flash_sound >= 0 {
            if parent == self.player_id {
                let volume = if weapon == wid::VULCAN { 0.5 } else { 1.0 };
                self.push_event(Event::Sound { id: w.flash_sound, pos: None, volume });
            } else {
                self.push_event(Event::Sound { id: w.flash_sound, pos: Some(pos), volume: 1.0 });
            }
        }
        // Move the bolt so its tail starts at the gun (and jitter it a little).
        if po.kind != obj_type::WEAPON && !matches!(w.render, WeaponRender::None) && weapon != wid::FLARE {
            let end = pos + dir * (self.weapons.laser_offset + length * 0.5);
            match self.find_point_seg(end, seg) {
                Some(s) => {
                    o.pos = end;
                    o.segment = s as u16;
                }
                None => {
                    let hit = self.sweep(seg, pos, end, 0.0);
                    if hit.kind == HitKind::None {
                        o.pos = hit.pos;
                        o.segment = hit.seg;
                    }
                }
            }
        }
        let mut parent_speed = 0.0;
        if weapon == wid::PROXIMITY {
            parent_speed = len(po.phys.velocity);
            if po.phys.velocity.dot(po.orient.f) < 0.0 {
                parent_speed = -parent_speed;
            }
        }
        let mut speed = w.speed[d];
        if weapon == wid::PLAYER_SMART_HOMING || weapon == wid::ROBOT_SMART_HOMING {
            speed *= 0.25;
        }
        if w.thrust != 0.0 {
            speed *= 0.5;
        }
        o.phys.velocity = dir * (speed + parent_speed);
        if w.thrust != 0.0 && speed + parent_speed > 0.0 {
            o.phys.thrust = o.phys.velocity * (w.thrust / (speed + parent_speed));
            o.phys.flags |= pf::USES_THRUST;
        }
        let _ = &mut length;
        let id = self.spawn(o)?;
        *self.weapons.aux_mut(id) = aux;
        Some(id)
    }

    /// `Laser_create_new_easy`: fire from a point near the shooter, finding the
    /// segment by tracing from the shooter's centre; nothing fires through a wall.
    pub fn fire_weapon_easy(&mut self, parent: ObjId, weapon: u8, pos: Vec3, dir: Vec3, make_sound: bool) -> Option<ObjId> {
        let po = *self.objects.get(parent)?;
        let hit = self.sweep(usize::from(po.segment), po.pos, pos, 0.0);
        if hit.kind != HitKind::None {
            return None;
        }
        self.fire_weapon(parent, weapon, hit.pos, usize::from(hit.seg), dir, make_sound)
    }

    /// `Laser_player_fire_spread_delay`: the player fires from gun `gun` with a spread.
    fn player_fire_gun(&mut self, weapon: u8, gun: usize, spread_r: f32, spread_u: f32, delay: f32, make_sound: bool, harmless: bool) -> Option<ObjId> {
        let p = *self.objects.get(self.player_id)?;
        let w = *self.tables.weapon(weapon)?;
        let mut pos = p.pos + to_world(&p.orient, self.tables.ship_guns[gun.min(7)]);
        if delay > 0.0 {
            pos = pos - p.orient.f * (delay * w.speed[self.difficulty.min(4) as usize]);
        }
        let hit = self.sweep(usize::from(p.segment), p.pos, pos, 1.0 / 4096.0);
        if hit.kind != HitKind::None || (pos - p.pos).len() > 5.0 {
            return None; // the gun is in a wall
        }
        let mut dir = p.orient.f;
        if spread_r != 0.0 || spread_u != 0.0 {
            dir = dir + p.orient.r * spread_r + p.orient.u * spread_u;
        }
        let id = self.fire_weapon(self.player_id, weapon, hit.pos, usize::from(hit.seg), dir, make_sound)?;
        if self.mp.is_some() {
            self.mp_fired(id, hit.pos, hit.seg, dir);
        }
        if let Some(o) = self.objects.get_mut(id) {
            if !make_sound {
                o.flags |= object_flags::SILENT;
            }
            if harmless {
                o.flags |= object_flags::HARMLESS;
            }
        }
        if w.homing {
            let goal = self.find_homing_object(id);
            let a = self.weapons.aux_mut(id);
            a.track = goal.map(|g| g.0);
            a.track_sig = goal.map_or(0, |g| g.1);
        }
        self.weapons.stats.shots += 1;
        self.weapons.player_fired = Some(id);
        self.push_event(Event::Fired { weapon });
        Some(id)
    }

    /// `do_laser_firing`: one volley of the player's primary weapon.
    fn do_laser_firing(&mut self, primary: u8, level: u8, quad: bool, spread_toggled: bool) {
        self.weapons.laser_offset = 2.0 * (self.rand() % 10) as f32 / 10.0;
        match primary {
            LASER_INDEX => {
                let w = level.min(wid::LASER4);
                self.player_fire_gun(w, 0, 0.0, 0.0, 0.0, true, false);
                self.player_fire_gun(w, 1, 0.0, 0.0, 0.0, false, false);
                if quad {
                    // Quad lasers: 1.5x the damage of two, so every other bolt is harmless.
                    self.player_fire_gun(w, 2, 0.0, 0.0, 0.0, false, false);
                    self.player_fire_gun(w, 3, 0.0, 0.0, 0.0, false, false);
                }
            }
            VULCAN_INDEX => {
                let sr = (self.rand() / 8 - 32767 / 16) as f32 / 65536.0;
                let su = (self.rand() / 8 - 32767 / 16) as f32 / 65536.0;
                self.player_fire_gun(wid::VULCAN, GUN_CENTER, sr, su, 0.0, true, false);
            }
            SPREADFIRE_INDEX => {
                let s = 1.0 / 16.0;
                if spread_toggled {
                    self.player_fire_gun(wid::SPREADFIRE, GUN_CENTER, s, 0.0, 0.0, false, false);
                    self.player_fire_gun(wid::SPREADFIRE, GUN_CENTER, -s, 0.0, 0.0, false, false);
                } else {
                    self.player_fire_gun(wid::SPREADFIRE, GUN_CENTER, 0.0, s, 0.0, false, false);
                    self.player_fire_gun(wid::SPREADFIRE, GUN_CENTER, 0.0, -s, 0.0, false, false);
                }
                self.player_fire_gun(wid::SPREADFIRE, GUN_CENTER, 0.0, 0.0, 0.0, true, false);
            }
            PLASMA_INDEX => {
                self.player_fire_gun(wid::PLASMA, 0, 0.0, 0.0, 0.0, true, false);
                self.player_fire_gun(wid::PLASMA, 1, 0.0, 0.0, 0.0, false, false);
            }
            FUSION_INDEX => {
                self.player_fire_gun(wid::FUSION, 0, 0.0, 0.0, 0.0, true, false);
                self.player_fire_gun(wid::FUSION, 1, 0.0, 0.0, 0.0, true, false);
                self.weapons.fusion_charge = 0.0;
                // Recoil.
                let f = self.player_object().orient.f;
                if let Some(p) = self.objects.get_mut(self.player_id) {
                    p.phys.velocity = p.phys.velocity - f * (128.0 / p.phys.mass.max(0.1));
                }
                let r = vec3(self.frand() - 0.5, self.frand() - 0.5, self.frand() - 0.5);
                if let Some(p) = self.objects.get_mut(self.player_id) {
                    p.phys.rotvel = p.phys.rotvel + r * 0.5;
                }
            }
            _ => {}
        }
    }

    /// `do_laser_firing_player`: the primary trigger is held.
    fn player_fire_primary(&mut self) {
        let primary = self.player.primary;
        let Some(w) = self.tables.weapon(PRIMARY_IDS[usize::from(primary)]).copied() else { return };
        let energy_used = self.energy_cost(&w);
        let ammo_used = i32::from(w.ammo_usage);
        // Released and pressed again: fire at once.
        if self.weapons.last_primary_fired + 2.0 * self.tick < self.time {
            self.weapons.next_primary = self.time;
        }
        self.weapons.last_primary_fired = self.time;
        let mut volleys = 0;
        while self.weapons.next_primary <= self.time && volleys < 4 {
            let can = self.player.energy >= energy_used && (primary != VULCAN_INDEX || self.player.vulcan_ammo >= ammo_used);
            if !can {
                break;
            }
            self.weapons.next_primary += self.player_fire_wait(w.fire_wait).max(self.tick);
            let level = self.player.laser_level;
            let mut toggled = false;
            if primary == SPREADFIRE_INDEX {
                toggled = self.weapons.spreadfire_toggle;
                self.weapons.spreadfire_toggle = !toggled;
            }
            let quad = self.player.quad_lasers;
            self.do_laser_firing(primary, level, quad, toggled);
            volleys += 1;
            self.player.energy = (self.player.energy - energy_used).max(0.0);
            if primary == VULCAN_INDEX {
                self.player.vulcan_ammo = (self.player.vulcan_ammo - ammo_used).max(0);
            }
            self.auto_select_weapon(false);
            if self.player.primary != primary {
                break;
            }
        }
    }

    /// `do_missile_firing`: fires the selected secondary once (or a proximity bomb
    /// for the bomb key).
    fn do_missile_firing(&mut self, secondary: u8) {
        if self.player.dead {
            return;
        }
        let i = usize::from(secondary);
        if self.player.secondary_ammo[i] == 0 {
            return;
        }
        let Some(w) = self.tables.weapon(SECONDARY_IDS[i]).copied() else { return };
        self.player.secondary_ammo[i] -= 1;
        self.weapons.next_secondary = self.time + self.player_fire_wait(w.fire_wait);
        match secondary {
            CONCUSSION_INDEX | HOMING_INDEX => {
                let gun = GUN_MISSILE + usize::from(self.weapons.missile_gun & 1);
                self.weapons.missile_gun = self.weapons.missile_gun.wrapping_add(1);
                self.player_fire_gun(SECONDARY_IDS[i], gun, 0.0, 0.0, 0.0, true, false);
            }
            PROXIMITY_INDEX | SMART_INDEX => {
                self.player_fire_gun(SECONDARY_IDS[i], GUN_BOMB, 0.0, 0.0, 0.0, true, false);
            }
            MEGA_INDEX => {
                self.player_fire_gun(wid::MEGA, GUN_BOMB, 0.0, 0.0, 0.0, true, false);
                let f = self.player_object().orient.f;
                if let Some(p) = self.objects.get_mut(self.player_id) {
                    p.phys.velocity = p.phys.velocity - f * (128.0 / p.phys.mass.max(0.1));
                }
            }
            _ => {}
        }
        self.auto_select_weapon(true);
    }

    /// `Flare_create`.
    fn fire_flare(&mut self) {
        let Some(w) = self.tables.weapon(wid::FLARE).copied() else { return };
        let cost = self.energy_cost(&w);
        if self.player.energy > 0.0 {
            self.player.energy -= cost;
            if self.player.energy <= 0.0 {
                self.player.energy = 0.0;
                self.auto_select_weapon(false);
            }
            self.player_fire_gun(wid::FLARE, GUN_CENTER, 0.0, 0.0, 0.0, true, false);
        }
    }

    /// The player's controls this tick: weapon keys, triggers, fusion charge-up.
    pub(crate) fn player_weapons(&mut self) {
        let input = self.input;
        // Weapon keys (edge triggered).
        if input.select != self.weapons.prev_select {
            self.weapons.prev_select = input.select;
            match input.select {
                1..=5 if !self.player.dead => self.do_weapon_select(input.select - 1, false),
                6..=10 if !self.player.dead => self.do_weapon_select(input.select - 6, true),
                _ => {}
            }
        }
        let flare_edge = input.flare && !self.weapons.prev_flare;
        let bomb_edge = input.bomb && !self.weapons.prev_bomb;
        self.weapons.prev_flare = input.flare;
        self.weapons.prev_bomb = input.bomb;
        if self.player.dead {
            self.weapons.fusion_charge = 0.0;
            self.weapons.fusion_auto_fire = 0.0;
            return;
        }
        // Primary.
        let fusion = self.player.primary == FUSION_INDEX;
        if input.fire_primary && self.weapons.next_primary <= self.time + 2.0 {
            if fusion {
                if self.weapons.next_primary <= self.time {
                    if self.player.energy < 2.0 && self.weapons.fusion_auto_fire == 0.0 {
                        // not enough to start charging
                    } else {
                        if self.weapons.fusion_charge == 0.0 {
                            self.player.energy -= 2.0;
                        }
                        self.weapons.fusion_charge += self.tick;
                        self.player.energy -= self.tick;
                        if self.player.energy <= 0.0 {
                            self.player.energy = 0.0;
                            self.weapons.fusion_auto_fire = self.time - 1.0; // fire now
                        } else {
                            self.weapons.fusion_auto_fire = self.time + self.tick * 0.5 + 1e-4;
                        }
                        if self.weapons.fusion_next_sound < self.time {
                            if self.weapons.fusion_charge > 2.0 {
                                self.push_event(Event::Sound { id: snd::BADASS_EXPLOSION, pos: None, volume: 1.0 });
                                let d = self.rand() as f32 * (4.0 / 32768.0);
                                self.damage_player(d);
                            } else {
                                self.push_awareness(PA_WEAPON_ROBOT_COLLISION, self.player_object().segment, self.player_object().pos);
                                self.push_event(Event::Sound { id: snd::FUSION_WARMUP, pos: None, volume: 1.0 });
                            }
                            self.weapons.fusion_next_sound = self.time + 0.125 + self.frand() * 0.25;
                        }
                    }
                }
            } else if self.weapons.next_primary <= self.time {
                self.player_fire_primary();
            }
        }
        if self.weapons.fusion_auto_fire != 0.0 {
            if !fusion {
                self.weapons.fusion_auto_fire = 0.0;
                self.weapons.fusion_charge = 0.0;
            } else if self.time + self.tick * 0.5 >= self.weapons.fusion_auto_fire {
                // Released (or out of energy): fire.
                self.weapons.fusion_auto_fire = 0.0;
                let Some(w) = self.tables.weapon(wid::FUSION).copied() else { return };
                self.weapons.next_primary = self.time + self.player_fire_wait(w.fire_wait);
                self.weapons.last_primary_fired = self.time;
                self.do_laser_firing(FUSION_INDEX, 0, false, false);
                self.auto_select_weapon(false);
            } else {
                // Shaking while charging.
                let bump = if self.weapons.fusion_charge > 2.0 { self.weapons.fusion_charge * 4.0 } else { 4.0 };
                let rv = self.random_vector();
                let r1 = (self.rand() - 16384) as f32 / (8.0 * 65536.0);
                let r2 = (self.rand() - 16384) as f32 / (8.0 * 65536.0);
                if let Some(p) = self.objects.get_mut(self.player_id) {
                    p.phys.rotvel.x += r1;
                    p.phys.rotvel.z += r2;
                    p.phys.velocity = p.phys.velocity + rv * (bump / p.phys.mass.max(0.1));
                }
            }
        }
        // Secondary (held: repeats at the weapon's rate).
        if input.fire_secondary && self.weapons.next_secondary <= self.time {
            let s = self.player.secondary;
            self.do_missile_firing(s);
        }
        if bomb_edge && self.player.secondary_ammo[usize::from(PROXIMITY_INDEX)] > 0 {
            let keep = self.weapons.next_secondary;
            self.do_missile_firing(PROXIMITY_INDEX);
            self.weapons.next_secondary = keep.max(self.time + 0.25);
        }
        if flare_edge && self.weapons.next_flare <= self.time {
            self.weapons.next_flare = self.time + 0.25;
            self.fire_flare();
        }
    }

    // ---------------------------------------------------------------- homing

    /// `find_homing_object(_complete)`: the robot (for the player's missiles) or the
    /// player (for a robot's) nearest the tracker's forward direction, within 250
    /// units and in sight. Returns the object and its signature.
    pub fn find_homing_object(&mut self, tracker: ObjId) -> Option<(ObjId, u32)> {
        let t = *self.objects.get(tracker)?;
        let a = *self.weapons.aux(tracker);
        let mut best: Option<(ObjId, u32, f32)> = None;
        if a.parent_kind != obj_type::PLAYER {
            if self.player.cloak > 0.0 || self.player.dead {
                return None;
            }
            let p = *self.objects.get(self.player_id)?;
            let to = p.pos - t.pos;
            if to.len() < MAX_TRACKABLE_DIST && to.normalized().dot(t.orient.f) > MIN_TRACKABLE_DOT && self.visible(usize::from(t.segment), t.pos, p.pos) {
                return Some((self.player_id, p.signature));
            }
            return None;
        }
        let n = self.objects.live.len();
        for k in 0..n {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id).copied() else { continue };
            // Can't track a cloaked robot. In a network game the other ships are
            // targets too (`find_homing_object_complete` with `OBJ_PLAYER`).
            let ship = o.kind == obj_type::PLAYER && Some(id) != a.parent && self.mp.is_some();
            if ship {
                if !self.mp_ship_trackable(id) {
                    continue;
                }
            } else if o.kind != obj_type::ROBOT || o.is_dead() || o.flags & object_flags::EXPLODING != 0 || self.robot_is_cloaked(id) {
                continue;
            }
            let to = o.pos - t.pos;
            if to.len_sq() >= MAX_TRACKABLE_DIST * MAX_TRACKABLE_DIST {
                continue;
            }
            let dot = to.normalized().dot(t.orient.f);
            if dot > MIN_TRACKABLE_DOT && best.map_or(true, |b| dot > b.2) && self.visible(usize::from(t.segment), t.pos, o.pos) {
                best = Some((id, o.signature, dot));
            }
        }
        best.map(|b| (b.0, b.1))
    }

    /// `object_is_trackable`: the goal is still there, uncloaked, within the turning
    /// cone and in sight.
    fn trackable(&mut self, tracker: &Object, goal: ObjId, sig: u32) -> bool {
        let Some(g) = self.objects.get(goal).copied() else { return false };
        if g.signature != sig || g.is_dead() {
            return false;
        }
        if goal == self.player_id && (self.player.cloak > 0.0 || self.player.dead) {
            return false;
        }
        if g.kind == obj_type::ROBOT && self.robot_is_cloaked(goal) {
            return false;
        }
        if goal != self.player_id && g.kind == obj_type::PLAYER && !self.mp_ship_trackable(goal) {
            return false;
        }
        let dot = (g.pos - tracker.pos).normalized().dot(tracker.orient.f);
        dot >= MIN_TRACKABLE_DOT && self.visible(usize::from(tracker.segment), tracker.pos, g.pos)
    }

    /// `track_track_goal`: keep the goal if it is still trackable, else look for a
    /// new one every fourth tick. A weapon tracking the player sets the HUD's homing
    /// warning (`homing_object_dist`).
    fn track_goal(&mut self, id: ObjId, o: &Object) -> Option<ObjId> {
        let goal = self.track_goal_inner(id, o);
        if goal == Some(self.player_id) {
            if let Some(p) = self.objects.get(self.player_id) {
                let d = (p.pos - o.pos).len();
                if self.player.homing_dist < 0.0 || d < self.player.homing_dist {
                    self.player.homing_dist = d;
                }
            }
        }
        goal
    }

    fn track_goal_inner(&mut self, id: ObjId, o: &Object) -> Option<ObjId> {
        let a = *self.weapons.aux(id);
        if let Some(g) = a.track {
            if self.trackable(o, g, a.track_sig) {
                return Some(g);
            }
        }
        if (u64::from(id.0) ^ self.ticks) % (4 / self.per_tick60()) == 0 {
            let found = self.find_homing_object(id);
            let a = self.weapons.aux_mut(id);
            a.track = found.map(|f| f.0);
            a.track_sig = found.map_or(0, |f| f.1);
            return a.track;
        }
        self.weapons.aux_mut(id).track = None;
        None
    }

    // ---------------------------------------------------------------- per tick

    /// `Laser_do_weapon_sequence` for one weapon that is still alive after this
    /// tick's collisions.
    fn weapon_sequence(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.is_dead() {
            return;
        }
        let Some(w) = self.tables.weapon(o.id).copied() else { return };
        let d = self.difficulty.min(4) as usize;
        // Old age: badass weapons blow up (the lifetime check runs before reap).
        if o.lifetime <= self.tick {
            if w.damage_radius > 0.0 {
                self.explode_badass_weapon(id);
            }
            self.kill(id);
            return;
        }
        // Weapons that stopped moving (jammed in a corner) are deleted.
        if (self.ticks ^ u64::from(o.signature)) & (3 >> (self.per_tick60() - 1)) == 0 && o.id != wid::FLARE && w.speed[d] > 0.0 && o.phys.velocity.len_sq() < 4.0 {
            self.kill(id);
            return;
        }
        let max_speed = w.speed[d];
        if o.id == wid::FUSION {
            if let Some(ob) = self.objects.get_mut(id) {
                ob.phys.velocity = ob.phys.velocity.normalized() * max_speed;
            }
        }
        if w.homing {
            let a = *self.weapons.aux(id);
            if a.created + HOMING_STRAIGHT_TIME < self.time {
                if o.id == wid::PLAYER_SMART_HOMING || o.id == wid::ROBOT_SMART_HOMING {
                    if let Some(ob) = self.objects.get_mut(id) {
                        ob.phys.flags &= !pf::BOUNCE;
                    }
                }
                if let Some(goal) = self.track_goal(id, &o) {
                    let gpos = self.objects.get(goal).map(|g| g.pos).unwrap_or(o.pos);
                    let to = (gpos - o.pos).normalized();
                    let mut speed = o.phys.velocity.len();
                    let mut vdir = if speed > 1e-4 { o.phys.velocity * (1.0 / speed) } else { o.orient.f };
                    if speed + 1.0 < max_speed {
                        speed = (speed + max_speed * self.tick * 0.5).min(max_speed);
                    }
                    let dot = vdir.dot(to);
                    vdir = vdir + to;
                    if !matches!(w.render, WeaponRender::Model { .. }) {
                        vdir = vdir + to; // the blobs track harder
                    }
                    let vdir = vdir.normalized();
                    let turned = (1.0 - dot).abs();
                    let mut lost = 0.0;
                    if turned > 1.0 / 8.0 {
                        lost = turned.min(0.25) * 16.0 * self.tick;
                    }
                    if let Some(ob) = self.objects.get_mut(id) {
                        ob.phys.velocity = vdir * speed;
                        ob.lifetime -= lost;
                        if matches!(w.render, WeaponRender::Model { .. }) {
                            // Turn the missile towards its velocity (`homing_missile_turn_towards_velocity`).
                            let f = (vdir * (self.tick * 8.0) + ob.orient.f).normalized();
                            ob.orient = Mat3::look_along(f, ob.orient.u);
                        }
                    }
                }
            }
        }
        if w.thrust != 0.0 {
            if let Some(ob) = self.objects.get_mut(id) {
                let s = ob.phys.velocity.len();
                if s > max_speed && s > 0.0 {
                    ob.phys.velocity = ob.phys.velocity * (max_speed / s);
                }
            }
        }
    }

    /// Everything weapons do in a tick, after the physics moved them: hits with walls
    /// (from the physics contacts) and objects (along this tick's path), then the
    /// weapon sequence; explosions and debris advance too.
    pub(crate) fn weapons_update(&mut self, contacts: &[(ObjId, crate::physics::WallContact)]) {
        self.player_weapons();
        let n = self.weapons.moved.len();
        for k in 0..n {
            let (id, p0, seg0) = self.weapons.moved[k];
            let Some(o) = self.objects.get(id).copied() else { continue };
            if o.kind != obj_type::WEAPON || o.is_dead() {
                continue;
            }
            // A wall first (the physics stopped the weapon there), unless an object
            // was hit on the way.
            let wall = contacts.iter().find(|c| c.0 == id).map(|c| c.1);
            let hit_obj = self.weapon_hits_object(id, &o, p0, seg0);
            if let Some((other, t, point)) = hit_obj {
                self.weapon_hit_object(id, other, point);
                let _ = t;
            }
            let Some(o2) = self.objects.get(id).copied() else { continue };
            if o2.is_dead() {
                continue;
            }
            if let Some(c) = wall {
                self.weapon_hit_wall(id, c);
            }
            self.weapon_sequence(id);
        }
        self.weapons.moved.clear();
        self.explosions_update();
    }

    /// Objects on a weapon's path this tick (sphere swept from `p0` to its new
    /// position): the first robot / player / reactor / weapon it reaches, with the
    /// contact point.
    fn weapon_hits_object(&mut self, id: ObjId, o: &Object, p0: Vec3, seg0: u16) -> Option<(ObjId, f32, Vec3)> {
        let d = o.pos - p0;
        let mut best: Option<(ObjId, f32)> = None;
        let segs = [usize::from(seg0), usize::from(o.segment)];
        for (si, &seg) in segs.iter().enumerate() {
            if si == 1 && segs[0] == segs[1] {
                break;
            }
            let Some(list) = self.objects.by_segment.get(seg) else { continue };
            for k in 0..list.len() {
                let other = self.objects.by_segment[seg][k];
                if other == id {
                    continue;
                }
                let Some(oo) = self.objects.get(other) else { continue };
                let oo = *oo;
                if oo.is_dead() {
                    continue;
                }
                let collides = match oo.kind {
                    obj_type::ROBOT => oo.flags & object_flags::EXPLODING == 0,
                    // A remote ship is a GHOST while dead.
                    obj_type::PLAYER => other != self.player_id || !self.player.dead,
                    obj_type::CNTRLCEN | obj_type::CLUTTER => oo.flags & object_flags::EXPLODING == 0,
                    obj_type::WEAPON => {
                        let a = self.tables.weapon(o.id).map_or(false, |w| w.destroyable);
                        let b = self.tables.weapon(oo.id).map_or(false, |w| w.destroyable);
                        (a || b) && oo.id != wid::FLARE && o.id != wid::FLARE
                    }
                    _ => false,
                };
                if !collides || self.weapons.related(id, o, other, &oo, self.time) {
                    continue;
                }
                if let Some(t) = sweep_sphere(p0, d, o.size, oo.pos, oo.size) {
                    if best.map_or(true, |b| t < b.1) {
                        best = Some((other, t));
                    }
                }
            }
        }
        best.map(|(other, t)| {
            let at = p0 + d * t;
            let oo = self.objects.get(other).copied().unwrap_or(*o);
            // The contact point on the other object's surface.
            let dir = (at - oo.pos).normalized();
            (other, t, oo.pos + dir * oo.size)
        })
    }
}

/// First `t` in 0..1 at which a sphere of radius `r` moving from `p0` by `d` touches
/// a sphere of radius `cr` at `c` (0 when already overlapping and approaching).
pub fn sweep_sphere(p0: Vec3, d: Vec3, r: f32, c: Vec3, cr: f32) -> Option<f32> {
    let m = p0 - c;
    let rr = r + cr;
    let b = m.dot(d);
    let cc = m.len_sq() - rr * rr;
    if cc <= 0.0 {
        return (b < 0.0 || d.len_sq() < 1e-8).then_some(0.0);
    }
    let a = d.len_sq();
    if a < 1e-10 || b >= 0.0 {
        return None;
    }
    let disc = b * b - a * cc;
    if disc < 0.0 {
        return None;
    }
    let t = (-b - ascent_render::math::sqrt(disc)) / a;
    (0.0..=1.0).contains(&t).then_some(t)
}
