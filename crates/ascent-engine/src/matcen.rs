//! Robot generators ("matcens") and fuel centers (Descent 1 `fuelcen.c`).
//!
//! A matcen is a segment marked `SEGMENT_IS_ROBOTMAKER` with a `RobotCenters` record
//! (the robot types it may make). A trigger switches it on (`trigger_matcen`): at most
//! three times a level, each time for `30 - 2 * difficulty` seconds and
//! `difficulty + 3` robots. While on, every 2-5 seconds (sooner when the player is
//! close) it plays the morphing-robot clip in the segment and half a clip later a
//! robot of a random allowed type appears at the segment's centre, facing the player
//! (`robotmaker_proc`). Anything sitting in the segment is hit and pushed out first
//! instead. Descent morphs the new robot in; Ascent skips the morph and the light the
//! matcen gives off.
//!
//! A fuel center (`SEGMENT_IS_FUELCEN`) gives the player 25 energy a second up to 100
//! while he is inside (`fuelcen_give_fuel`), with its humming sound.

use alloc::vec::Vec;

use ascent_formats::gamedata::{control_type, obj_type};
use ascent_formats::level::{special, Level};
use ascent_render::geom::MineGeom;
use ascent_render::math::{Mat3, Vec3};

use crate::api::Event;
use crate::game::Game;
use crate::object::{Movement, ObjId, Object, Render};
use crate::physics::pf;

/// `VCLIP_MORPHING_ROBOT`: the clip a matcen plays before a robot appears.
pub const VCLIP_MORPHING_ROBOT: i16 = 10;
/// `SOUND_REFUEL_STATION_GIVING_FUEL`.
pub const SOUND_REFUEL: i16 = 62;
/// `Fuelcen_give_amount`: energy per second.
pub const FUEL_PER_SEC: f32 = 25.0;
/// Fuel centers fill energy up to this (`i2f(100)` in `object_move_one`).
pub const FUEL_MAX: f32 = 100.0;
/// Seconds between refuel sounds (Descent restarts it every frame).
pub const FUEL_SOUND_SPACING: f32 = 0.25;
/// `Num_extry_robots`: robots the matcens may add to the level's own.
pub const EXTRA_ROBOTS: usize = 15;
/// `ROBOT_GEN_TIME`.
const ROBOT_GEN_TIME: f32 = 5.0;
/// Times a matcen can be switched on per level (`init_all_matcens`).
const LIVES: u8 = 3;
/// Robots one matcen can have made (3 activations of at most 7): enough to track all.
const MAX_MADE: usize = 24;

const SOUND_ROBOT_HIT: i16 = 20;
const SOUND_PLAYER_GOT_HIT: i16 = 71;
const VCLIP_PLAYER_HIT: i16 = 1;
/// The "toaster" (`object_id == 10`): it runs from the player.
const ROBOT_TOASTER: u8 = 10;

/// One robot generator (`FuelCenter` of type robotmaker plus its `matcen_info`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matcen {
    pub segment: u16,
    /// Bit i: robot type i may be made.
    pub robot_flags: u32,
    pub center: Vec3,
    /// Activations left.
    pub lives: u8,
    pub enabled: bool,
    /// 0: waiting for the next robot; 1: the morphing clip is playing.
    pub flag: u8,
    /// Robots left to make in this activation.
    pub capacity: i32,
    pub timer: f32,
    /// Seconds until it switches off.
    pub disable_time: f32,
    /// Robots it made, with their signatures (`matcen_creator`).
    made: [(ObjId, u32); MAX_MADE],
    n_made: u8,
}

/// The level's matcens and fuel center state.
pub struct Matcens {
    pub list: Vec<Matcen>,
    /// `Segment::special` per segment.
    pub special: Vec<u8>,
    /// Robots the level started with (`Gamesave_num_org_robots`).
    pub org_robots: usize,
    /// Robots made so far this level (all matcens).
    pub made_total: u32,
    fuel_sound: f32,
}

impl Matcens {
    /// The matcens of `level` (`init_all_matcens`): each robotmaker segment whose
    /// record exists, with three activations.
    pub fn new(level: &Level, records: &[ascent_formats::gamedata::Matcen], mine: &MineGeom) -> Self {
        let mut list = Vec::new();
        for (i, s) in level.segments.iter().enumerate() {
            if s.special != special::ROBOTMAKER {
                continue;
            }
            let Some(r) = usize::try_from(s.matcen).ok().and_then(|m| records.get(m)) else { continue };
            list.push(Matcen {
                segment: i as u16,
                robot_flags: r.robot_flags,
                center: mine.segs.get(i).map_or(Vec3::ZERO, |g| g.center),
                lives: LIVES,
                enabled: false,
                flag: 0,
                capacity: 0,
                timer: 0.0,
                disable_time: 0.0,
                made: [(ObjId(0), 0); MAX_MADE],
                n_made: 0,
            });
        }
        Matcens { list, special: level.segments.iter().map(|s| s.special).collect(), org_robots: 0, made_total: 0, fuel_sound: 0.0 }
    }

    pub fn is_fuelcen(&self, seg: usize) -> bool {
        self.special.get(seg) == Some(&special::FUELCEN)
    }
}

impl Game {
    /// `trigger_matcen`: a trigger switched on the matcen in `segment`. Ignored when it
    /// is already on, has no activations left, or the segment is no matcen.
    pub fn matcen_on(&mut self, segment: u16) {
        let d = i32::from(self.difficulty);
        let Some(m) = self.matcens.list.iter_mut().find(|m| m.segment == segment) else { return };
        if m.enabled || m.lives == 0 {
            return;
        }
        m.lives -= 1;
        m.timer = 1000.0; // the first robot comes right away
        m.enabled = true;
        m.capacity = d + 3;
        m.disable_time = (30 - 2 * d) as f32; // MATCEN_LIFE
    }

    /// `fuelcen_update_all` for the matcens: one tick of each switched-on one
    /// (`robotmaker_proc`).
    pub(crate) fn matcens_frame(&mut self) {
        let mut alive: Option<usize> = None;
        for i in 0..self.matcens.list.len() {
            if !self.matcens.list[i].enabled {
                continue;
            }
            let mut m = self.matcens.list[i];
            self.robotmaker(&mut m, &mut alive);
            self.matcens.list[i] = m;
        }
    }

    fn robotmaker(&mut self, m: &mut Matcen, alive: &mut Option<usize>) {
        if m.disable_time > 0.0 {
            m.disable_time -= self.tick;
            if m.disable_time <= 0.0 {
                m.enabled = false;
            }
        }
        if m.capacity <= 0 || m.robot_flags == 0 {
            return;
        }
        // Wait while the mine holds its own robots plus 15 more.
        let n = *alive.get_or_insert_with(|| self.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT && !o.is_dead()).count());
        if n >= self.matcens.org_robots + EXTRA_ROBOTS {
            return;
        }
        m.timer += self.tick;
        let seg = usize::from(m.segment);
        if m.flag == 0 {
            let dist = (self.player_object().pos - m.center).len();
            let mut top = dist / 64.0 + self.rand() as f32 * (2.0 / 65536.0) + 2.0;
            if top > ROBOT_GEN_TIME {
                top = ROBOT_GEN_TIME + self.rand() as f32 / 65536.0;
            }
            if top < 2.0 {
                top = 1.5 + self.rand() as f32 * (2.0 / 65536.0);
            }
            if m.timer <= top {
                return;
            }
            // Not more than difficulty + 3 of its robots alive at once.
            let made = self.live_made(m);
            if made > i32::from(self.difficulty) + 3 {
                m.timer /= 2.0;
                return;
            }
            // Whack anything sitting in the segment instead.
            let mut hit = None;
            for &id in self.objects_in_segment(seg) {
                let Some(o) = self.objects.get(id) else { continue };
                if usize::from(o.segment) != seg || o.is_dead() {
                    continue;
                }
                if o.kind == obj_type::ROBOT || o.kind == obj_type::PLAYER {
                    hit = Some((id, o.kind));
                    break;
                }
            }
            if let Some((id, kind)) = hit {
                self.matcen_whack(id, kind == obj_type::PLAYER);
                m.timer = top / 2.0;
                return;
            }
            if self.create_explosion(seg, m.center, 10.0, VCLIP_MORPHING_ROBOT).is_none() {
                if let Some(s) = self.tables.vclips.get(VCLIP_MORPHING_ROBOT as usize).map(|v| v.sound).filter(|&s| s >= 0) {
                    self.push_event(Event::Sound { id: s, pos: Some(m.center), volume: 1.0 });
                }
            }
            m.flag = 1;
            m.timer = 0.0;
        } else {
            let play = self.tables.vclips.get(VCLIP_MORPHING_ROBOT as usize).map_or(0.0, |v| v.frame_time * v.frames.len() as f32);
            if m.timer <= play / 2.0 {
                return;
            }
            m.capacity -= 1;
            m.flag = 0;
            m.timer = 0.0;
            // A random type among the allowed ones.
            let mut types = [0u8; 32];
            let mut nt = 0;
            for b in 0..32 {
                if m.robot_flags & (1 << b) != 0 {
                    types[nt] = b as u8;
                    nt += 1;
                }
            }
            let kind = if nt == 1 { types[0] } else { types[(self.rand() as usize * nt) / 32768] };
            if let Some(id) = self.make_robot(seg, m.center, kind) {
                self.matcens.made_total += 1;
                let sig = self.objects.get(id).map_or(0, |o| o.signature);
                if usize::from(m.n_made) == MAX_MADE {
                    self.compact_made(m);
                }
                if usize::from(m.n_made) < MAX_MADE {
                    m.made[usize::from(m.n_made)] = (id, sig);
                    m.n_made += 1;
                }
            }
        }
    }

    /// Robots this matcen made that are still alive.
    fn live_made(&self, m: &Matcen) -> i32 {
        m.made[..usize::from(m.n_made)]
            .iter()
            .filter(|&&(id, sig)| self.objects.get(id).is_some_and(|o| o.signature == sig && o.kind == obj_type::ROBOT && !o.is_dead()))
            .count() as i32
    }

    fn compact_made(&self, m: &mut Matcen) {
        let mut k = 0;
        for j in 0..usize::from(m.n_made) {
            let (id, sig) = m.made[j];
            if self.objects.get(id).is_some_and(|o| o.signature == sig && o.kind == obj_type::ROBOT) {
                m.made[k] = (id, sig);
                k += 1;
            }
        }
        m.n_made = k as u8;
    }

    /// `create_morph_robot` (without the morph): robot type `kind` at `pos`, facing
    /// the player, on a 6-segment random path.
    fn make_robot(&mut self, seg: usize, pos: Vec3, kind: u8) -> Option<ObjId> {
        let r = self.tables.robot(kind).copied()?;
        let model = r.model?;
        let size = self.tables.model_radii.get(usize::from(model)).copied().unwrap_or(4.0);
        let to_player = self.player_object().pos - pos;
        let orient = if to_player.len_sq() > 1e-6 { Mat3::look_along(to_player, Mat3::IDENTITY.u) } else { Mat3::IDENTITY };
        let mut o = Object::new(obj_type::ROBOT, kind, seg as u16, pos, orient, size);
        o.render = Render::Model { model, tmap_override: None };
        o.movement = Movement::Physics;
        o.phys.mass = r.mass;
        o.phys.drag = r.drag;
        o.phys.flags = pf::LEVELLING;
        o.shields = r.strength;
        o.control = control_type::AI;
        let id = self.spawn(o)?;
        *self.weapons.aux_mut(id) = Default::default();
        let behavior = if kind == ROBOT_TOASTER { crate::robots::aib::RUN_FROM } else { crate::robots::aib::NORMAL };
        self.robot_spawned(id, behavior, -1, false);
        let i = usize::from(id.0);
        let mut st = self.robots.ai[i];
        self.create_n_segment_path(id, &mut st, 6, None);
        self.robots.ai[i] = st;
        Some(id)
    }

    /// `collide_robot_and_materialization_center` /
    /// `collide_player_and_materialization_center`: a hit and a push out through the
    /// segment's (last) open side.
    fn matcen_whack(&mut self, id: ObjId, player: bool) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let seg = usize::from(o.segment);
        self.push_event(Event::Sound { id: if player { SOUND_PLAYER_GOT_HIT } else { SOUND_ROBOT_HIT }, pos: Some(o.pos), volume: 1.0 });
        if player {
            self.create_explosion(seg, o.pos, 5.0, VCLIP_PLAYER_HIT);
        } else if let Some(v) = self.tables.robot(o.id).map(|r| r.exp1_vclip).filter(|&v| v > -1) {
            self.create_explosion(seg, o.pos, o.size * 3.0 / 8.0, v);
        }
        let mut dir = Vec3::ZERO;
        for side in 0..6 {
            let open = self.mine.segs[seg].sides[side].child.is_some() && self.walls.fly.get(seg * 6 + side).copied().unwrap_or(false);
            if open {
                dir = (self.mine.side_center(seg, side) - o.pos).normalized();
                if player {
                    let r = self.random_vector() * 0.25;
                    dir = (dir + r).normalized();
                }
            }
        }
        let force = if player { 64.0 } else { 8.0 };
        if let Some(ob) = self.objects.get_mut(id) {
            if ob.movement == Movement::Physics {
                ob.phys.velocity = ob.phys.velocity + dir * (force / ob.phys.mass.max(0.01));
            }
        }
        if player {
            self.damage_player(4.0);
        } else {
            self.damage_robot(id, 1.0, None);
        }
    }

    /// `fuelcen_give_fuel` (from `object_move_one`): energy for the player in a fuel
    /// center, up to 100.
    pub(crate) fn fuelcen_frame(&mut self) {
        let Some(p) = self.objects.get(self.player_id) else { return };
        if self.player.dead || !self.matcens.is_fuelcen(usize::from(p.segment)) {
            self.matcens.fuel_sound = 0.0;
            return;
        }
        let room = FUEL_MAX - self.player.energy;
        if room <= 0.0 {
            return;
        }
        self.player.energy += (self.tick * FUEL_PER_SEC).min(room);
        self.matcens.fuel_sound -= self.tick;
        if self.matcens.fuel_sound <= 0.0 {
            self.matcens.fuel_sound += FUEL_SOUND_SPACING;
            if self.matcens.fuel_sound <= 0.0 {
                self.matcens.fuel_sound = FUEL_SOUND_SPACING;
            }
            self.push_event(Event::Sound { id: SOUND_REFUEL, pos: None, volume: 0.5 });
        }
    }
}
