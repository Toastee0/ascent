//! The player's death and respawn (Descent 1 object.c `start_player_death_sequence`
//! / `dead_player_frame`, gameseq.c `DoPlayerDead` / `init_player_stats_new_ship` /
//! `StartLevel`): the ship tumbles for two seconds while the camera pulls back, blows
//! up (dropping what the player carried, with splash damage), and three seconds
//! later (or when the player fires) the level restarts with a new ship at the start
//! position, one life fewer; with no lives left it is game over.

use ascent_formats::gamedata::obj_type;
use ascent_render::math::{Mat3, Vec3};

use crate::api::Event;
use crate::fvi::HitKind;
use crate::game::{powerup, Game, INITIAL_ENERGY, INITIAL_SHIELDS, NDL};
use crate::object::{object_flags, Object, Render};
use crate::physics::pf;
use crate::text;
use crate::weapons::wid;

pub const DEATH_SEQUENCE_LENGTH: f32 = 5.0;
pub const DEATH_SEQUENCE_EXPLODE_TIME: f32 = 2.0;
/// Vclip of the player's reappearance.
pub const VCLIP_PLAYER_APPEARANCE: i16 = 61;

/// The death sequence in progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeathState {
    pub time_of_death: f32,
    pub exploded: bool,
    /// Where the dead player's camera is.
    pub camera_pos: Vec3,
    pub camera_seg: u16,
    /// The player's physics flags before dying (restored on respawn).
    saved_flags: u16,
    /// Set when the player fires after exploding: respawn now.
    aborted: bool,
    pub game_over: bool,
}

impl Game {
    /// `start_player_death_sequence`.
    fn start_death(&mut self) {
        let Some(p) = self.objects.get(self.player_id).copied() else { return };
        self.death = Some(DeathState { time_of_death: self.time, exploded: false, camera_pos: p.pos, camera_seg: p.segment, saved_flags: p.phys.flags, aborted: false, game_over: false });
        if let Some(po) = self.objects.get_mut(self.player_id) {
            po.phys.thrust = Vec3::ZERO;
            po.phys.rotthrust = Vec3::ZERO;
            po.phys.flags &= !(pf::LEVELLING | pf::WIGGLE | pf::USES_THRUST);
            po.shields = 1000.0;
            // Descent's player object is always RT_POLYOBJ, hidden only while it is the
            // viewer; the death camera takes over, so the ship is seen until it blows up
            // (Carc, test 13: dying in lava showed no ship).
            if let Some(m) = self.tables.objects.player_model {
                po.render = Render::Model { model: m, tmap_override: None };
            }
        }
        self.weapons.fusion_charge = 0.0;
        self.weapons.fusion_auto_fire = 0.0;
    }

    /// `set_camera_pos`: the camera trails the ship at `goal` units, pulled in to the
    /// nearest wall; when a wall is in the way it tries random directions.
    fn death_camera(&mut self, st: &mut DeathState, goal: f32) {
        let Some(p) = self.objects.get(self.player_id).copied() else { return };
        if (st.camera_pos - p.pos).len() >= goal {
            return;
        }
        let mut dir = st.camera_pos - p.pos;
        if dir.len_sq() < 1e-6 {
            dir = -p.orient.f;
        }
        let mut far = 1.0;
        for _ in 0..6 {
            let d = dir.normalized() * goal;
            let want = p.pos + d;
            let hit = self.sweep(usize::from(p.segment), p.pos, p.pos + d * far, 0.0);
            if hit.kind == HitKind::None {
                st.camera_pos = want;
                st.camera_seg = self.find_point_seg(want, usize::from(p.segment)).map_or(hit.seg, |s| s as u16);
                return;
            }
            dir = self.random_vector();
            far = 1.5;
        }
    }

    /// `drop_player_eggs`: lasers, quad, cloak, weapons, ammo and missiles as powerups.
    fn drop_player_eggs(&mut self) {
        let Some(p) = self.objects.get(self.player_id).copied() else { return };
        let pl = self.player;
        let egg = |g: &mut Game, id: u8, count: u8| {
            if count > 0 {
                if g.mp.is_some() {
                    g.mp_drop_egg(&p, id, count);
                } else {
                    g.create_egg(&p, false, id, count);
                }
            }
        };
        egg(self, powerup::LASER, pl.laser_level);
        if pl.quad_lasers {
            egg(self, powerup::QUAD_FIRE, 1);
        }
        if pl.cloak > 0.0 {
            egg(self, powerup::CLOAK, 1);
        }
        for (bit, id) in [(2u8, powerup::VULCAN_WEAPON), (4, powerup::SPREADFIRE_WEAPON), (8, powerup::PLASMA_WEAPON), (16, powerup::FUSION_WEAPON)] {
            if pl.primaries & bit != 0 {
                egg(self, id, 1);
            }
        }
        egg(self, powerup::PROXIMITY_WEAPON, (pl.secondary_ammo[2] + 2) / 4);
        egg(self, powerup::SMARTBOMB_WEAPON, pl.secondary_ammo[3]);
        egg(self, powerup::MEGA_WEAPON, pl.secondary_ammo[4]);
        let homing = pl.secondary_ammo[1].min(6);
        egg(self, powerup::HOMING_AMMO_4, homing / 4);
        egg(self, powerup::HOMING_AMMO_1, homing % 4);
        if pl.primaries & 2 == 0 {
            let mut amount = pl.vulcan_ammo.min(200);
            while amount > 0 {
                egg(self, powerup::VULCAN_AMMO, 1);
                amount -= crate::game::VULCAN_AMMO_AMOUNT;
            }
        }
        let conc = pl.secondary_ammo[0].min(4);
        egg(self, powerup::MISSILE_4, conc / 4);
        egg(self, powerup::MISSILE_1, conc % 4);
    }

    /// `init_player_stats_new_ship` + `StartLevel`: the new ship at the level start.
    pub(crate) fn respawn(&mut self) {
        let d = self.difficulty.min(NDL - 1);
        let p = &mut self.player;
        p.energy = INITIAL_ENERGY;
        p.shields = INITIAL_SHIELDS;
        p.laser_level = 0;
        p.hostages_on_board = 0;
        p.vulcan_ammo = 0;
        p.secondary_ammo = [2 + NDL - d, 0, 0, 0, 0];
        p.primaries = 1;
        p.primary = 0;
        p.secondary = 0;
        p.quad_lasers = false;
        p.cloak = 0.0;
        p.invulnerable = 0.0;
        p.dead = false;
        let (pos, orient, seg) = self.start;
        let saved = self.death.map_or(pf::TURNROLL | pf::LEVELLING | pf::WIGGLE | pf::USES_THRUST, |d| d.saved_flags);
        if let Some(po) = self.objects.get_mut(self.player_id) {
            po.kind = obj_type::PLAYER;
            po.pos = pos;
            po.orient = orient;
            po.segment = seg;
            po.phys.velocity = Vec3::ZERO;
            po.phys.rotvel = Vec3::ZERO;
            po.phys.turnroll = 0.0;
            po.phys.flags = saved;
            po.flags &= !(object_flags::EXPLODING | object_flags::SHOULD_BE_DEAD);
            po.shields = INITIAL_SHIELDS;
            po.render = Render::None;
        }
        // `clear_transient_objects(0)`: shots (but not proximity bombs), explosions, debris.
        // Not in a network game: the other players' shots fly on.
        for k in 0..if self.mp.is_some() { 0 } else { self.objects.live.len() } {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id) else { continue };
            let gone = match o.kind {
                obj_type::WEAPON => o.id != wid::PROXIMITY,
                obj_type::FIREBALL | obj_type::DEBRIS => true,
                _ => false,
            };
            if gone {
                self.kill(id);
            }
        }
        self.weapons.next_primary = 0.0;
        self.weapons.next_secondary = 0.0;
        self.weapons.fusion_charge = 0.0;
        self.weapons.fusion_auto_fire = 0.0;
        self.robots_reset_paths();
        // The reappearance effect.
        let size = self.objects.get(self.player_id).map_or(4.0, |o| o.size);
        self.create_explosion(usize::from(seg), pos, size, VCLIP_PLAYER_APPEARANCE);
        self.death = None;
        let lives = self.player.lives;
        self.push_event(Event::Respawn { lives });
    }

    /// Per tick: runs the death sequence once `damage_player` set `dead`.
    pub(crate) fn death_update(&mut self) {
        if self.player.dead && self.death.is_none() {
            self.start_death();
        }
        let Some(mut st) = self.death else { return };
        if st.game_over {
            return;
        }
        let t = self.time - st.time_of_death;
        let input = self.input;
        if st.exploded && (input.fire_primary || input.fire_secondary) {
            st.aborted = true;
        }
        // Tumble, slowing down until the explosion.
        let spin = (DEATH_SEQUENCE_EXPLODE_TIME - t).max(0.0);
        if let Some(p) = self.objects.get_mut(self.player_id) {
            p.phys.rotvel = Vec3 { x: spin * 0.25, y: spin * 0.5, z: spin / 3.0 };
        }
        let goal = (t * 8.0).min(20.0) + self.objects.get(self.player_id).map_or(4.0, |o| o.size);
        self.death_camera(&mut st, goal);
        if t > DEATH_SEQUENCE_EXPLODE_TIME {
            if !st.exploded {
                st.exploded = true;
                let h = self.player.hostages_on_board;
                let msg = match h {
                    0 => text!("Your ship has been destroyed!"),
                    1 => text!("Your ship was destroyed with a hostage!"),
                    _ => text!("Your ship was destroyed with {} hostages!", h),
                };
                self.message(msg);
                self.drop_player_eggs();
                // `explode_badass_player`: 50 damage over 40 units, then the ship explodes.
                let Some(p) = self.objects.get(self.player_id).copied() else { return };
                let vclip = if self.tables.ship_expl_vclip > -1 { self.tables.ship_expl_vclip } else { crate::weapons::vclip::SMALL_EXPLOSION };
                self.create_badass_explosion(usize::from(p.segment), p.pos, p.size, vclip, 50.0, 40.0, 150.0, Some(self.player_id), obj_type::PLAYER, 255);
                self.push_event(Event::Sound { id: crate::weapons::snd::BADASS_EXPLOSION, pos: Some(p.pos), volume: 1.0 });
                self.create_explosion(usize::from(p.segment), p.pos, p.size * crate::weapons::EXPLOSION_SCALE, vclip);
                if let Some(po) = self.objects.get_mut(self.player_id) {
                    po.render = Render::None;
                    po.kind = obj_type::GHOST;
                    po.phys.velocity = Vec3::ZERO;
                    po.phys.rotvel = Vec3::ZERO;
                }
            }
        } else if self.rand() < (self.tick * 4.0 * 32768.0) as i32 {
            // Small fires on the dying ship.
            let Some(p) = self.objects.get(self.player_id).copied() else { return };
            let off = self.random_vector() * (p.size * 0.5);
            self.create_explosion(usize::from(p.segment), p.pos + off, 1.0, crate::weapons::vclip::SMALL_EXPLOSION);
        }
        if st.exploded && (st.aborted || t > DEATH_SEQUENCE_LENGTH) {
            // `DoPlayerDead`.
            if self.mp.is_some() {
                self.death = Some(st);
                self.mp_respawn();
                return;
            }
            self.player.lives -= 1;
            if self.player.lives <= 0 {
                self.player.lives = 0;
                st.game_over = true;
                self.death = Some(st);
                self.push_event(Event::GameOver);
                return;
            }
            self.death = Some(st);
            self.respawn();
            return;
        }
        self.death = Some(st);
    }

    /// The dead player's camera (`Dead_player_camera`): behind the tumbling ship.
    pub fn death_camera_view(&self) -> Option<(Vec3, Mat3, u16)> {
        let st = self.death?;
        let p = self.objects.get(self.player_id)?;
        let f = p.pos - st.camera_pos;
        if f.len_sq() < 1e-6 {
            return None;
        }
        Some((st.camera_pos, Mat3::look_along(f, p.orient.u), st.camera_seg))
    }

    /// For tests: the player is dead and the sequence has exploded the ship.
    pub fn player_exploded(&self) -> bool {
        self.death.is_some_and(|d| d.exploded)
    }

    /// For tests and the platform: no lives left.
    pub fn game_over(&self) -> bool {
        self.death.is_some_and(|d| d.game_over)
    }
}

impl Object {
    /// The player's ship is a "ghost" (no collisions) while blown up.
    pub fn is_ghost(&self) -> bool {
        self.kind == obj_type::GHOST
    }
}
