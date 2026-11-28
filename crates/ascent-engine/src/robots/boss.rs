//! Bosses and cloaked robots (Descent 1 ai.c `do_boss_stuff`, `do_super_boss_stuff`,
//! `init_boss_segments`, `teleport_boss`, `create_gated_robot`,
//! `start_boss_death_sequence`, `do_boss_dying_frame`; object.c
//! `draw_cloaked_object`).
//!
//! A boss cloaks for seven seconds every ten (at once when hit), and while cloaked
//! teleports to the centre of a random segment of its teleport list (the segments it
//! fits in, flooded from where it started) at most every eight seconds; shooting it
//! while cloaked brings the next teleport closer, its own firing too. Descent 1's
//! bosses are *not* invulnerable while cloaked: shots still hurt them (Descent 2
//! added that). The super boss (boss flag 2, the registered game's last level) also
//! "gates in" a robot from its list every few seconds while the player is near or
//! seen, at a random segment of its gate list, up to `2 * difficulty + 3` such robots
//! alive. When a boss's shields run out it does not explode at once: it tumbles for
//! six seconds in a rain of small explosions with its death cry, then blows up and
//! the mine's self-destruct countdown starts as if the reactor had been destroyed
//! (the level's reactor object is a ghost on boss levels).
//!
//! Robots of `cloak_type` 1 are always cloaked, type 2 ones while about to fire
//! (Descent's test, `next_fire < 1/2`); cloaked robots cannot be tracked by homing
//! weapons but are hit and hurt as usual. `Game::robot_cloak` tells the renderer how
//! to draw one.
//!
//! The boss state is set up on the first robot tick of a level (`boss_init`), from
//! buffers sized at construction: nothing allocates.

use ascent_formats::gamedata::{control_type, obj_type};
use ascent_render::math::{Mat3, Vec3};

use super::{aib, AiState};
use crate::api::{loop_key, Event};
use crate::game::Game;
use crate::object::{Movement, ObjId, Object, Render};
use crate::physics::pf;

/// `MAX_BOSS_TELEPORT_SEGS`.
pub const MAX_BOSS_SEGS: usize = 100;
/// `BOSS_CLOAK_DURATION`, `Boss_cloak_interval`, `Boss_teleport_interval`.
pub const BOSS_CLOAK_DURATION: f32 = 7.0;
pub const BOSS_CLOAK_INTERVAL: f32 = 10.0;
pub const BOSS_TELEPORT_INTERVAL: f32 = 8.0;
/// `BOSS_DEATH_DURATION`: the death roll; the death cry starts 2.68 s before its end.
pub const BOSS_DEATH_DURATION: f32 = 6.0;
const BOSS_DEATH_SOUND_DURATION: f32 = 0x2ae14 as f32 / 65536.0;
/// The super boss gates robots in while the player is this near (Descent compares a
/// quarter of the distance, so 4x 150) or in sight.
const BOSS_TO_PLAYER_GATE_DISTANCE: f32 = 150.0 * 4.0;
/// `Super_boss_gate_list`: robot types the super boss gates in.
pub const SUPER_BOSS_GATE_LIST: [u8; 21] = [0, 1, 8, 9, 10, 11, 12, 15, 16, 18, 19, 20, 22, 0, 8, 11, 19, 20, 8, 20, 8];
/// `VCLIP_MORPHING_ROBOT`: the gate-in / teleport flash (and its sound).
pub const VCLIP_MORPHING_ROBOT: i16 = 10;
/// The toaster: gated in as a runner.
const ROBOT_TOASTER: u8 = 10;
/// `RI_CLOAKED_ALWAYS`, `RI_CLOAKED_EXCEPT_FIRING`.
pub const CLOAKED_ALWAYS: u8 = 1;
pub const CLOAKED_EXCEPT_FIRING: u8 = 2;
/// `CLOAKED_FADE_LEVEL`: the darkening level of a fully cloaked object (of Descent's
/// 34 fade levels; 0 is black).
pub const CLOAKED_FADE_LEVEL: u8 = 28;
/// `CLOAK_FADEIN_DURATION_ROBOT` / `_FADEOUT_`.
const CLOAK_FADE_ROBOT: f32 = 1.0;
/// The level's boss effect clip (`BOSS_ECLIP_NUM`), animated while a gate-in nears.
pub const BOSS_ECLIP_NUM: u16 = 53;

pub mod sound {
    /// `SOUND_BOSS_SHARE_SEE`: played at the boss when it teleports.
    pub const BOSS_SHARE_SEE: i16 = 183;
    /// `SOUND_BOSS_SHARE_DIE`: the death cry.
    pub const BOSS_SHARE_DIE: i16 = 185;
    /// `SOUND_BADASS_EXPLOSION`: the final blast.
    pub const BADASS_EXPLOSION: i16 = 11;
}

/// The level's boss (Descent's `Boss_*` globals).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Boss {
    /// `boss_init` has run for this level.
    pub ready: bool,
    /// The boss object and its signature (`None`: not a boss level).
    pub id: Option<ObjId>,
    pub sig: u32,
    /// The robot's `boss` flag: 1 the shareware / mid-game boss, 2 the super boss.
    pub flag: u8,
    /// Where it may teleport to, and where gated robots appear.
    pub teleport_segs: [u16; MAX_BOSS_SEGS],
    pub n_teleport: usize,
    pub gate_segs: [u16; MAX_BOSS_SEGS],
    pub n_gate: usize,
    /// Game times of the current / last cloak.
    pub cloak_start: f32,
    pub cloak_end: f32,
    pub last_teleport: f32,
    pub last_gate: f32,
    /// `Gate_interval`: 5 s, half a second less per difficulty level.
    pub gate_interval: f32,
    /// The death roll (`Boss_dying`, its start, the death cry started).
    pub dying: bool,
    pub dying_start: f32,
    pub dying_sound: bool,
    /// The roll is over: it blew up and the countdown started.
    pub exploded: bool,
    /// `Boss_hit_this_frame` (a weapon touched it), `Boss_been_hit` (it lost shields).
    pub hit_this_frame: bool,
    pub been_hit: bool,
    /// `BOSS_ECLIP_NUM` should animate (a gate-in is due within half an interval).
    pub gate_effect: bool,
    /// Its roar (`SOUND_BOSS_SHARE_SEE`) loops from its first teleport until it blows up.
    pub roaring: bool,
    /// Counts for tools and tests.
    pub teleports: u32,
    pub gated: u32,
}

impl Default for Boss {
    fn default() -> Self {
        Boss {
            ready: false,
            id: None,
            sig: 0,
            flag: 0,
            teleport_segs: [0; MAX_BOSS_SEGS],
            n_teleport: 0,
            gate_segs: [0; MAX_BOSS_SEGS],
            n_gate: 0,
            // Descent's game time is large by the time a boss level starts, so its
            // first cloak, teleport and gate-in are due at once.
            cloak_start: -1000.0,
            cloak_end: -1000.0,
            last_teleport: -1000.0,
            last_gate: -1000.0,
            gate_interval: 5.0,
            dying: false,
            dying_start: 0.0,
            dying_sound: false,
            exploded: false,
            hit_this_frame: false,
            been_hit: false,
            gate_effect: false,
            roaring: false,
            teleports: 0,
            gated: 0,
        }
    }
}

/// How to draw a cloaked object (`draw_cloaked_object`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CloakDraw {
    /// Drawn as usual with its light (and engine glow) scaled by this, 0..0.5:
    /// fading out as it cloaks, or in as it uncloaks.
    Fade(f32),
    /// Drawn as flat polygons that darken what lies behind them to this fade level
    /// (`Gr_scanline_darkening_level`: 0 black .. `CLOAKED_FADE_LEVEL` a faint
    /// shimmer; Descent has 34 levels).
    Darken(u8),
}

/// `draw_cloaked_object`'s choice for a robot cloaked from `start` to `end`.
pub fn cloak_draw(time: f32, start: f32, end: f32) -> CloakDraw {
    let total = end - start;
    let dt = time - start;
    let half = CLOAK_FADE_ROBOT * 0.5;
    let level = |x: f32| -> u8 {
        let v = (x * f32::from(CLOAKED_FADE_LEVEL)) as i32;
        v.clamp(0, i32::from(CLOAKED_FADE_LEVEL)) as u8
    };
    if dt < half {
        CloakDraw::Fade(half - dt.max(0.0))
    } else if dt < CLOAK_FADE_ROBOT {
        CloakDraw::Darken(level(dt - half))
    } else if time < end - CLOAK_FADE_ROBOT {
        // Descent steps the shimmer every 1/12 s between 28 and 24 and back.
        const TRI: [u8; 8] = [0, 1, 2, 3, 4, 3, 2, 1];
        let n = (time.max(0.0) * 12.0 / CLOAK_FADE_ROBOT) as u32;
        CloakDraw::Darken(CLOAKED_FADE_LEVEL - TRI[(n & 7) as usize])
    } else if time < end - half {
        CloakDraw::Darken(level(total - half - dt))
    } else {
        CloakDraw::Fade((half - (total - dt)).clamp(0.0, half))
    }
}

impl Game {
    /// The level's boss state.
    pub fn boss(&self) -> &Boss {
        &self.robots.boss
    }

    /// The live boss object (with its id), if any.
    pub fn boss_object(&self) -> Option<(ObjId, Object)> {
        let b = &self.robots.boss;
        let id = b.id?;
        self.objects.get(id).filter(|o| o.signature == b.sig && o.kind == obj_type::ROBOT).map(|o| (id, *o))
    }

    /// Whether robot `id` is cloaked now, and how to draw it (`None`: draw it
    /// normally). For the renderer: Descent draws cloaked robots with
    /// `draw_cloaked_object`.
    pub fn robot_cloak(&self, id: ObjId) -> Option<CloakDraw> {
        let o = self.objects.get(id).filter(|o| o.kind == obj_type::ROBOT)?;
        self.robots.ai.get(usize::from(id.0)).filter(|s| s.active && s.cloaked)?;
        let b = &self.robots.boss;
        if b.id == Some(id) && b.sig == o.signature {
            Some(cloak_draw(self.time, b.cloak_start, b.cloak_end))
        } else {
            Some(cloak_draw(self.time, self.time - 10.0, self.time + 10.0))
        }
    }

    /// Robot `id` is cloaked (homing weapons can't track it).
    pub(crate) fn robot_is_cloaked(&self, id: ObjId) -> bool {
        self.robots.ai.get(usize::from(id.0)).is_some_and(|s| s.active && s.cloaked)
    }

    /// `init_boss_segments` (both lists) on the level's first robot tick. On a boss
    /// level the reactor is a ghost (`init_controlcen_for_level`): it neither fires
    /// nor can be destroyed, and the boss's death starts the countdown instead.
    pub(crate) fn boss_init(&mut self) {
        self.robots.boss.ready = true;
        let mut found = None;
        for (id, o) in self.objects.iter() {
            if o.kind == obj_type::ROBOT && !o.is_dead() {
                if let Some(r) = self.tables.robot(o.id) {
                    if r.boss != 0 {
                        found = Some((id, *o, r.boss));
                        break;
                    }
                }
            }
        }
        let Some((id, o, flag)) = found else { return };
        let b = &mut self.robots.boss;
        b.id = Some(id);
        b.sig = o.signature;
        b.flag = flag;
        b.gate_interval = 5.0 - f32::from(self.difficulty) * 0.5;
        let start = usize::from(o.segment);
        let (segs, n) = self.boss_segments(start, Some(o.size * 0.75));
        self.robots.boss.teleport_segs = segs;
        self.robots.boss.n_teleport = n;
        let (segs, n) = self.boss_segments(start, None);
        self.robots.boss.gate_segs = segs;
        self.robots.boss.n_gate = n;
        if let Some(rid) = self.reactor.id.take() {
            if let Some(r) = self.objects.get_mut(rid) {
                r.kind = obj_type::GHOST;
                r.render = Render::None;
                self.reactor.seg = r.segment;
                self.reactor.pos = r.pos;
            }
        } else {
            self.reactor.seg = o.segment;
            self.reactor.pos = o.pos;
        }
    }

    /// `init_boss_segments`: breadth first from `start` through flyable sides, the
    /// segments a sphere of radius `fit` fits in somewhere (any, with `None`), up to
    /// `MAX_BOSS_SEGS`. Like Descent, the start may be listed twice.
    fn boss_segments(&mut self, start: usize, fit: Option<f32>) -> ([u16; MAX_BOSS_SEGS], usize) {
        let mut out = [0u16; MAX_BOSS_SEGS];
        let mut n = 0;
        if start >= self.mine.segs.len() {
            return (out, 0);
        }
        out[n] = start as u16;
        n += 1;
        let r = &mut self.robots;
        r.flood.clear();
        r.flood_gen = r.flood_gen.wrapping_add(1);
        if r.flood_gen == 0 {
            r.flood_mark.iter_mut().for_each(|m| *m = 0);
            r.flood_gen = 1;
        }
        r.flood.push((start as u16, 0));
        let mut head = 0;
        while head < self.robots.flood.len() && n < MAX_BOSS_SEGS {
            let s = usize::from(self.robots.flood[head].0);
            head += 1;
            for side in 0..6 {
                if n >= MAX_BOSS_SEGS {
                    break;
                }
                let Some(c) = self.mine.segs[s].sides[side].child else { continue };
                if !self.walls.fly[s * 6 + side] {
                    continue;
                }
                let ci = usize::from(c);
                let r = &mut self.robots;
                if r.flood_mark[ci] == r.flood_gen {
                    continue;
                }
                r.flood_mark[ci] = r.flood_gen;
                if r.flood.len() < r.flood.capacity() {
                    r.flood.push((c, 0));
                }
                if fit.map_or(true, |rad| self.boss_fits_in_seg(ci, rad)) {
                    out[n] = c;
                    n += 1;
                }
            }
        }
        self.robots.flood.clear();
        (out, n)
    }

    /// `boss_fits_in_seg`: a sphere of radius `rad` at the segment's centre, or half
    /// way to one of its corners, clear of the segment's solid sides. (Descent's
    /// `object_intersects_wall` also tests the segments the sphere pokes into.)
    fn boss_fits_in_seg(&self, seg: usize, rad: f32) -> bool {
        let sg = &self.mine.segs[seg];
        let c = sg.center;
        for k in 0..9 {
            let p = if k == 0 {
                c
            } else {
                let side = if k <= 4 { 4 } else { 5 };
                let v = self.mine.verts[usize::from(sg.sides[side].verts[(k - 1) & 3])];
                (c + v) * 0.5
            };
            let mut clear = true;
            for side in 0..6 {
                if sg.sides[side].child.is_some() && self.walls.fly[seg * 6 + side] {
                    continue;
                }
                let s = &sg.sides[side];
                let pts = self.mine.side_points(seg, side);
                let tris = s.split.triangles();
                let d0 = s.normals[0].dot(p - pts[tris[0][0]]);
                let d1 = s.normals[1].dot(p - pts[tris[1][0]]);
                if (if d0 < d1 { d0 } else { d1 }) < rad {
                    clear = false;
                    break;
                }
            }
            if clear {
                return true;
            }
        }
        false
    }

    /// The boss part of `do_ai_frame` (`do_boss_stuff` / `do_super_boss_stuff`),
    /// before the time slicing: runs every AI frame, near the player or not.
    pub(crate) fn boss_frame(&mut self, id: ObjId, st: &mut AiState, flag: u8, dist_to_player: f32, visibility: u8) {
        let b = self.robots.boss;
        if b.id != Some(id) || self.objects.get(id).map(|o| o.signature) != Some(b.sig) {
            return;
        }
        let t = self.time;
        if b.roaring {
            // The roar follows it (`digi_sync_sounds` on a sound linked to an object).
            if let Some(pos) = self.objects.get(id).map(|o| o.pos) {
                self.push_event(Event::Loop { key: loop_key::BOSS_ROAR, id: sound::BOSS_SHARE_SEE, pos, volume: 1.0, max_distance: 512.0 });
            }
        }
        let b = &mut self.robots.boss;
        if b.last_teleport > t {
            b.last_teleport = t;
        }
        if b.last_gate > t {
            b.last_gate = t;
        }
        if b.dying {
            if !b.exploded {
                self.boss_dying_frame(id);
            }
            return;
        }
        if st.cloaked {
            let b = self.robots.boss;
            if t - b.cloak_start > BOSS_CLOAK_DURATION / 3.0 && b.cloak_end - t > BOSS_CLOAK_DURATION / 3.0 && t - b.last_teleport > BOSS_TELEPORT_INTERVAL {
                self.teleport_boss(id, st);
            } else if b.hit_this_frame {
                let b = &mut self.robots.boss;
                b.hit_this_frame = false;
                b.last_teleport -= BOSS_TELEPORT_INTERVAL / 4.0;
            }
            if t > self.robots.boss.cloak_end {
                st.cloaked = false;
            }
        } else {
            let b = &mut self.robots.boss;
            if t - b.cloak_end > BOSS_CLOAK_INTERVAL || b.hit_this_frame {
                b.hit_this_frame = false;
                b.cloak_start = t;
                b.cloak_end = t + BOSS_CLOAK_DURATION;
                st.cloaked = true;
            }
        }
        if flag == 2 {
            self.super_boss_gating(dist_to_player, visibility);
        }
    }

    /// The gating half of `do_super_boss_stuff`.
    fn super_boss_gating(&mut self, dist_to_player: f32, visibility: u8) {
        let t = self.time;
        let b = &mut self.robots.boss;
        if dist_to_player < BOSS_TO_PLAYER_GATE_DISTANCE || visibility != 0 {
            b.gate_effect = t - b.last_gate > b.gate_interval * 0.5;
            if t - b.last_gate > b.gate_interval {
                let k = (self.rand() as usize * SUPER_BOSS_GATE_LIST.len()) >> 15;
                let kind = SUPER_BOSS_GATE_LIST[k.min(SUPER_BOSS_GATE_LIST.len() - 1)];
                self.gate_in_robot(kind);
            }
        } else {
            b.gate_effect = false;
        }
    }

    /// `gate_in_robot` + `create_gated_robot`: robot type `kind` appears at a random
    /// point of a random gate segment, in a flash, unless too many gated robots are
    /// about or something is in the way (then it tries again a quarter interval later).
    fn gate_in_robot(&mut self, kind: u8) -> Option<ObjId> {
        let t = self.time;
        let retry = t - 3.0 * self.robots.boss.gate_interval / 4.0;
        let n = self.robots.boss.n_gate;
        if n == 0 {
            return None;
        }
        let seg = usize::from(self.robots.boss.gate_segs[((self.rand() as usize * n) >> 15).min(n - 1)]);
        let Some(r) = self.tables.robot(kind).copied() else {
            self.robots.boss.last_gate = retry;
            return None;
        };
        let Some(model) = r.model else {
            self.robots.boss.last_gate = retry;
            return None;
        };
        let size = self.tables.model_radii.get(usize::from(model)).copied().unwrap_or(4.0);
        let mut count = 0;
        for k in 0..self.objects.live.len() {
            let oid = self.objects.live[k];
            if self.objects.get(oid).is_some_and(|o| o.kind == obj_type::ROBOT && !o.is_dead()) && self.robots.ai[usize::from(oid.0)].active && self.robots.ai[usize::from(oid.0)].gated {
                count += 1;
            }
        }
        if count > 2 * i32::from(self.difficulty) + 3 {
            self.robots.boss.last_gate = retry;
            return None;
        }
        // `pick_random_point_in_seg`: up to half way from the centre to a corner.
        let c = self.mine.segs[seg].center;
        let k = ((self.rand() as usize * 8) >> 15).min(7);
        let side = if k < 4 { 4 } else { 5 };
        let v = self.mine.verts[usize::from(self.mine.segs[seg].sides[side].verts[k & 3])];
        let pos = c + (v - c) * (self.rand() as f32 / 65536.0);
        // `check_object_object_intersection`.
        let blocked = self.objects.by_segment[seg].iter().any(|&oid| {
            self.objects.get(oid).is_some_and(|o| matches!(o.kind, obj_type::PLAYER | obj_type::ROBOT | obj_type::CNTRLCEN) && (o.pos - pos).len() < size + o.size)
        });
        if blocked {
            self.robots.boss.last_gate = retry;
            return None;
        }
        let mut o = Object::new(obj_type::ROBOT, kind, seg as u16, pos, Mat3::IDENTITY, size);
        o.render = Render::Model { model, tmap_override: None };
        o.movement = Movement::Physics;
        o.phys.mass = r.mass;
        o.phys.drag = r.drag;
        o.phys.flags = pf::LEVELLING;
        o.shields = r.strength;
        o.control = control_type::AI;
        let Some(nid) = self.spawn(o) else {
            self.robots.boss.last_gate = retry;
            return None;
        };
        *self.weapons.aux_mut(nid) = Default::default();
        let behavior = if kind == ROBOT_TOASTER { aib::RUN_FROM } else { aib::NORMAL };
        self.robot_spawned(nid, behavior, -1, false);
        self.robots.ai[usize::from(nid.0)].gated = true;
        self.create_explosion(seg, pos, 10.0, VCLIP_MORPHING_ROBOT);
        self.robots.boss.last_gate = t;
        self.robots.boss.gated += 1;
        Some(nid)
    }

    /// `teleport_boss`: to the centre of a random teleport segment, facing the
    /// player, free to fire at once.
    fn teleport_boss(&mut self, id: ObjId, st: &mut AiState) {
        let n = self.robots.boss.n_teleport;
        if n == 0 {
            return;
        }
        let seg = self.robots.boss.teleport_segs[((self.rand() as usize * n) >> 15).min(n - 1)];
        let pos = self.mine.segs[usize::from(seg)].center;
        let ppos = self.player_object().pos;
        if let Some(o) = self.objects.get_mut(id) {
            o.pos = pos;
            o.segment = seg;
            let dir = ppos - pos;
            if dir.len_sq() > 1e-6 {
                o.orient = Mat3::look_along(dir, o.orient.u);
            }
        }
        let b = &mut self.robots.boss;
        b.last_teleport = self.time;
        b.teleports += 1;
        if let Some(s) = self.tables.vclips.get(VCLIP_MORPHING_ROBOT as usize).map(|v| v.sound).filter(|&s| s >= 0) {
            self.push_event(Event::Sound { id: s, pos: Some(pos), volume: 1.0 });
        }
        // The roar starts over at every teleport and loops, linked to the boss, heard
        // twice as far as other sounds (`digi_link_sound_to_object2(..., 1, F1_0, F1_0*512)`).
        self.push_event(Event::LoopStop { key: loop_key::BOSS_ROAR });
        self.push_event(Event::Loop { key: loop_key::BOSS_ROAR, id: sound::BOSS_SHARE_SEE, pos, volume: 1.0, max_distance: 512.0 });
        self.robots.boss.roaring = true;
        st.next_fire = 0.0;
    }

    /// The boss fired: it may teleport sooner.
    pub(crate) fn boss_fired(&mut self, id: ObjId) {
        if self.robots.boss.id == Some(id) {
            self.robots.boss.last_teleport -= BOSS_TELEPORT_INTERVAL / 2.0;
        }
    }

    /// A weapon touched robot `id` (`collide_robot_and_weapon`).
    pub(crate) fn boss_touched(&mut self, id: ObjId) {
        if self.robots.boss.id == Some(id) {
            self.robots.boss.hit_this_frame = true;
        }
    }

    /// `start_boss_death_sequence`: the boss's shields ran out.
    pub(crate) fn start_boss_death(&mut self, id: ObjId) {
        let sig = self.objects.get(id).map_or(0, |o| o.signature);
        if !self.robots.boss.ready {
            self.boss_init();
        }
        let b = &mut self.robots.boss;
        if b.id != Some(id) || b.sig != sig {
            // Not the boss the level set up (a second one): take it over.
            b.id = Some(id);
            b.sig = sig;
        }
        if !b.dying {
            b.dying = true;
            b.dying_start = self.time;
            b.dying_sound = false;
        }
    }

    /// `do_boss_dying_frame`: the death roll, small explosions all over it, the
    /// death cry, and after six seconds the blast and the countdown.
    fn boss_dying_frame(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let t = self.time - self.robots.boss.dying_start;
        if let Some(ob) = self.objects.get_mut(id) {
            ob.phys.rotvel = Vec3 { x: t / 9.0, y: t / 5.0, z: t / 7.0 };
        }
        // Descent: `rand() < FrameTime * 8` (16) as fixes, once per frame.
        let ft = super::AI_FT * 65536.0;
        if t > BOSS_DEATH_DURATION - BOSS_DEATH_SOUND_DURATION {
            if !self.robots.boss.dying_sound {
                self.robots.boss.dying_sound = true;
                self.push_event(Event::Sound { id: sound::BOSS_SHARE_DIE, pos: Some(o.pos), volume: 1.0 });
            } else if (self.rand() as f32) < ft * 16.0 {
                let scale = (1.0 + self.rand() as f32 / 65536.0) * 8.0;
                self.small_fireball_on(&o, scale);
            }
        } else if (self.rand() as f32) < ft * 8.0 {
            let scale = (0.5 + self.rand() as f32 / 65536.0) * 8.0;
            self.small_fireball_on(&o, scale);
        }
        if t > BOSS_DEATH_DURATION {
            // `do_controlcen_destroyed_stuff(NULL)`.
            self.reactor_destroyed();
            self.start_countdown(None);
            self.push_event(Event::ReactorDestroyed);
            self.explode_object(id, crate::weapons::STANDARD_EXPL_DELAY);
            self.push_event(Event::Sound { id: sound::BADASS_EXPLOSION, pos: Some(o.pos), volume: 1.0 });
            // The object is gone: its roar with it.
            self.push_event(Event::LoopStop { key: loop_key::BOSS_ROAR });
            self.robots.boss.roaring = false;
            self.robots.boss.exploded = true;
        }
    }

    /// `create_small_fireball_on_object` (for a robot: no extra sound).
    fn small_fireball_on(&mut self, o: &Object, size_scale: f32) {
        let rv = self.random_vector();
        let pos = o.pos + rv * (o.size * 0.5);
        let size = size_scale * (1.0 + self.rand() as f32 * 4.0 / 65536.0);
        if let Some(seg) = self.find_point_seg(pos, usize::from(o.segment)) {
            self.create_explosion(seg, pos, size, crate::weapons::vclip::SMALL_EXPLOSION);
        }
    }
}
