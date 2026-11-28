//! `Game`: one level's simulation, stepped at a fixed 60 Hz.
//!
//! Per tick (`tick`): player controls -> physics for every moving object (fvi
//! collision, sliding, door bumps) -> triggers the player flew through -> pickups ->
//! doors -> timers -> object lifetimes -> the renderer's object lists. Nothing in a
//! tick allocates: the object pool, wall tables, fvi scratch and event queue are
//! sized in `Game::new`.
//!
//! Extension points for track D (weapons, robots): `spawn` / `kill` / `objects`,
//! `damage_player`, `sweep` (fvi query), `objects_in_segment`, `wall_shot` (a weapon hit a wall:
//! blastables, doors), `fire_trigger` (the player flew through a trigger side), the `Movement::Physics` path (robots and weapons get the same
//! physics and wall callbacks as the player via `on_wall`), and the marked spots in `tick`.

use alloc::vec::Vec;
use core::fmt::Write;

use ascent_formats::gamedata::{obj_type, wall_type, GameData, RenderInfo};
use ascent_formats::level::Level;
use ascent_render::geom::MineGeom;
use ascent_render::math::{Mat3, Vec3};
use ascent_render::objects::ObjectList;
use ascent_render::render::WallView;
use ascent_render::{Camera, TexKey};

use crate::api::{Bonus, Event, HudState, Input, keys, PRIMARY_NAMES, Text};
use crate::fvi::{FviHit, FviScratch, MineView};
use crate::object::{Movement, ObjId, Object, Objects, Render};
use crate::physics::{self, pf, WallContact};
use crate::robots::Robots;
use crate::tables::GameTables;
use crate::walls::{TriggerAction, WallHit, WallState, Walls};
use crate::weapons::Weapons;
use crate::text;

/// Simulation step (seconds).
pub const TICK: f32 = 1.0 / 60.0;

/// The most a frame's rotation input may ask for, in units of the keyboard's full rate
/// (see `player_controls`); the platforms' steps are at most 0.1 s.
pub const MAX_ROTATE: f32 = 3.0;
pub const MAX_SHIELDS: f32 = 200.0;
pub const MAX_ENERGY: f32 = 200.0;
pub const INITIAL_SHIELDS: f32 = 100.0;
pub const INITIAL_ENERGY: f32 = 100.0;
pub const MAX_LASER_LEVEL: u8 = 3;
pub const CLOAK_TIME: f32 = 30.0;
pub const INVULNERABLE_TIME: f32 = 30.0;
pub const HOSTAGE_SCORE: i32 = 1000;
pub const VULCAN_AMMO_AMOUNT: i32 = 49 * 2;
pub const VULCAN_WEAPON_AMMO_AMOUNT: i32 = 196;
pub const VULCAN_AMMO_MAX: i32 = 392 * 2;
pub const SECONDARY_AMMO_MAX: [u8; 5] = [20, 10, 10, 5, 5];
/// Difficulty levels (Descent's NDL).
pub const NDL: u8 = 5;

/// Descent 1 powerup ids.
pub mod powerup {
    pub const EXTRA_LIFE: u8 = 0;
    pub const ENERGY: u8 = 1;
    pub const SHIELD_BOOST: u8 = 2;
    pub const LASER: u8 = 3;
    pub const KEY_BLUE: u8 = 4;
    pub const KEY_RED: u8 = 5;
    pub const KEY_GOLD: u8 = 6;
    pub const MISSILE_1: u8 = 10;
    pub const MISSILE_4: u8 = 11;
    pub const QUAD_FIRE: u8 = 12;
    pub const VULCAN_WEAPON: u8 = 13;
    pub const SPREADFIRE_WEAPON: u8 = 14;
    pub const PLASMA_WEAPON: u8 = 15;
    pub const FUSION_WEAPON: u8 = 16;
    pub const PROXIMITY_WEAPON: u8 = 17;
    pub const HOMING_AMMO_1: u8 = 18;
    pub const HOMING_AMMO_4: u8 = 19;
    pub const SMARTBOMB_WEAPON: u8 = 20;
    pub const MEGA_WEAPON: u8 = 21;
    pub const VULCAN_AMMO: u8 = 22;
    pub const CLOAK: u8 = 23;
    pub const INVULNERABILITY: u8 = 25;
}

/// Descent sound numbers the engine emits itself.
pub mod sound {
    /// A shot exploding on a volatile wall (lava).
    pub const VOLATILE_WALL_HIT: i16 = 21;
    pub const PLAYER_HIT_WALL: i16 = 70;
    /// The player scraping a damaging wall (lava).
    pub const VOLATILE_WALL_HISS: i16 = 151;
    pub const HOSTAGE_RESCUED: i16 = 91;
}

/// The player's inventory and status.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerState {
    pub shields: f32,
    pub energy: f32,
    pub score: i32,
    pub lives: i32,
    /// `api::keys::*`
    pub keys: u8,
    pub laser_level: u8,
    pub quad_lasers: bool,
    /// Bit i: owns primary weapon i.
    pub primaries: u8,
    pub primary: u8,
    pub secondary: u8,
    pub vulcan_ammo: i32,
    pub secondary_ammo: [u8; 5],
    /// Seconds of cloak / invulnerability left.
    pub cloak: f32,
    pub invulnerable: f32,
    pub hostages_on_board: u16,
    pub hostages_rescued: u16,
    pub dead: bool,
    /// Distance of the nearest homing weapon tracking the player this tick, or
    /// negative (Descent's `homing_object_dist`): the HUD's lock warning.
    pub homing_dist: f32,
    /// Typed cheats in force (`cheats`), for the whole game.
    pub cheats: crate::cheats::CheatFlags,
}

impl Default for PlayerState {
    fn default() -> Self {
        PlayerState {
            shields: INITIAL_SHIELDS,
            energy: INITIAL_ENERGY,
            score: 0,
            lives: 3,
            keys: 0,
            laser_level: 0,
            quad_lasers: false,
            primaries: 1,
            primary: 0,
            secondary: 0,
            vulcan_ammo: 0,
            secondary_ammo: [2, 0, 0, 0, 0],
            cloak: 0.0,
            invulnerable: 0.0,
            hostages_on_board: 0,
            hostages_rescued: 0,
            dead: false,
            homing_dist: -1.0,
            cheats: Default::default(),
        }
    }
}

/// A level to play: the parsed mine and its game data (objects, walls, triggers).
#[derive(Clone, Copy)]
pub struct LevelData<'a> {
    pub level: &'a Level,
    pub game: &'a GameData,
}

/// Where a tick's time goes, for the platform's statistics (`Game::prof`). The platform
/// supplies a cheap clock (the Pentium's time-stamp counter); without one nothing is
/// measured.
#[derive(Debug, Clone, Copy, Default)]
pub struct Profile {
    pub clock: Option<fn() -> u64>,
    /// Clock ticks per section (`prof::*`).
    pub acc: [u64; prof::N],
}

/// `Profile::acc` sections.
pub mod prof {
    /// `robots_update` (all of the AI).
    pub const AI: usize = 0;
    /// Robot vision (inside AI).
    pub const VIS: usize = 1;
    /// Joint animation (inside AI).
    pub const ANIM: usize = 2;
    /// Path searches (inside AI).
    pub const PATHS: usize = 3;
    /// Physics moves of robots.
    pub const ROBOT_PHYS: usize = 4;
    /// Physics moves of everything else.
    pub const PHYS: usize = 5;
    /// Weapons, explosions, object contacts.
    pub const WEAPONS: usize = 6;
    /// Rebuilding the object lists.
    pub const RELINK: usize = 7;
    pub const N: usize = 8;
    pub const NAMES: [&str; N] = ["AI", "vision", "anim", "paths", "robot physics", "other physics", "weapons", "relink"];
}

const MAX_CONTACTS: usize = 64;
const MAX_CROSSED: usize = 16;

pub struct Game {
    pub tables: GameTables,
    pub mine: MineGeom,
    pub walls: Walls,
    pub objects: Objects,
    pub player_id: ObjId,
    pub player: PlayerState,
    /// 0 (trainee) .. 4 (insane); Descent's default is 1.
    pub difficulty: u8,
    /// The player's idle bob (off for exact tests).
    pub wiggle: bool,
    /// Seconds since the level started.
    pub time: f32,
    /// Simulation ticks run so far.
    pub ticks: u64,
    /// Descent's screen flash (`PaletteRedAdd` etc.): added to every palette entry's
    /// 6-bit red, green, blue; hits flash red, pickups by kind. Fades by 16 a second.
    pub palette_add: [i32; 3],
    flash_fade: f32,
    /// Game time of the last lava hiss (`Last_volatile_scrape_sound_time`).
    volatile_hiss_time: f32,
    /// The lava flash's fraction of a step not yet added (see `scrape_player_on_wall`).
    volatile_flash: f32,
    /// Projectiles, explosions, the player's firing state (track D).
    pub weapons: Weapons,
    /// Robot AI state (track D).
    pub robots: Robots,
    /// Deterministic random state (`Game::rand`).
    pub rng: u32,
    /// The player's death sequence, while dying (track D).
    pub death: Option<crate::weapons::death::DeathState>,
    /// The reactor: its firing, and the countdown once it is destroyed (track E).
    pub reactor: crate::reactor::Reactor,
    /// Robot generators and fuel centers (`matcen`).
    pub matcens: crate::matcen::Matcens,
    /// Hostages the level started with (the full-rescue bonus).
    pub hostages_level: u16,
    /// Segments the player has been in, one bit each (Descent's `Automap_visited`).
    pub visited: Vec<u8>,
    /// The score at the level's start (the skill bonus is on this level's points).
    pub last_score: i32,
    /// Time per tick section (when the platform sets `prof.clock`).
    pub prof: Profile,
    /// The level's player start (position, orientation, segment), for respawns.
    pub start: (Vec3, Mat3, u16),
    /// Every player start of the level (`Player_init`): the `PLAYER` objects in file
    /// order, then the `COOP` ones. Multiplayer slot n starts at `starts[n]`.
    pub starts: Vec<(Vec3, Mat3, u16)>,
    /// The multiplayer match (`net`), once `mp_start` was called.
    pub(crate) mp: Option<crate::net::Multi>,
    fvi: FviScratch,
    events: Vec<Event>,
    accum: f32,
    /// Seconds per simulation tick: `TICK` (60 Hz), or 1/30 on slow machines
    /// (`set_tick_hz`).
    pub(crate) tick: f32,
    pub(crate) input: Input,
    message: Text,
    message_age: f32,
    pub(crate) exited: bool,
    /// The typed-key watchers (`cheats`).
    pub(crate) cheat_keys: crate::cheats::CheatKeys,
    /// Every side with a segment behind it, for a ghost player (`cheats::ghost_fly`).
    pub(crate) ghost_fly: Vec<bool>,
    /// While lunacy is on: the difficulty and robot firing tables it replaced.
    pub(crate) lunacy: Option<(u8, Vec<(f32, u8)>)>,
    /// The mine's exit side (child -2), and whether `flash` marked the way there.
    pub(crate) exit: Option<(u16, u8)>,
    pub(crate) exit_path_made: bool,
}

impl Game {
    pub fn new(tables: &GameTables, level: &LevelData) -> Game {
        let gd = level.game;
        let mine = MineGeom::new(level.level, Some(&gd.walls));
        let walls = Walls::new(level.level, gd, &mine);
        let nseg = mine.segs.len();
        let mut objects = Objects::new(nseg);
        // The player first, so it is ObjId(0).
        let (pos, orient, seg, size) = match gd.objects.first().filter(|o| o.kind == obj_type::PLAYER) {
            Some(o) => (Vec3::from_fix(o.placement.pos), Mat3::from_fix(o.placement.orient), o.placement.segment, fix(o.size)),
            None => (mine.segs[0].center, Mat3::IDENTITY, 0, 0.0),
        };
        let seg = mine.find_segment(pos, usize::try_from(seg).ok()).unwrap_or(0);
        let mut p = Object::new(obj_type::PLAYER, 0, seg as u16, pos, orient, if size > 0.0 { size } else { 4.6 });
        p.movement = Movement::Physics;
        p.shields = INITIAL_SHIELDS;
        p.level_index = Some(0);
        p.phys = physics::PhysInfo {
            mass: tables.ship.mass,
            drag: tables.ship.drag,
            flags: pf::TURNROLL | pf::LEVELLING | pf::WIGGLE | pf::USES_THRUST,
            ..Default::default()
        };
        let player_id = objects.spawn(p).expect("empty pool");
        let mut starts = Vec::new();
        for kind in [obj_type::PLAYER, obj_type::COOP] {
            for o in gd.objects.iter().filter(|o| o.kind == kind) {
                let pos = Vec3::from_fix(o.placement.pos);
                if let Some(s) = mine.find_segment(pos, usize::try_from(o.placement.segment).ok()) {
                    starts.push((pos, Mat3::from_fix(o.placement.orient), s as u16));
                }
            }
        }
        for (i, o) in gd.objects.iter().enumerate() {
            let render = match o.kind {
                obj_type::PLAYER | obj_type::COOP => continue,
                obj_type::ROBOT => {
                    let n = tables.objects.robot_models.len().max(1);
                    let tmap_override = match o.render_info {
                        RenderInfo::Polyobj { tmap_override, .. } => u16::try_from(tmap_override).ok(),
                        _ => None,
                    };
                    match tables.objects.robot_models.get(usize::from(o.id) % n).copied().flatten() {
                        Some(model) => Render::Model { model, tmap_override },
                        None => Render::None,
                    }
                }
                obj_type::CNTRLCEN => tables.objects.reactor_model.map_or(Render::None, |model| Render::Model { model, tmap_override: None }),
                obj_type::POWERUP => match tables.powerups.get(usize::from(o.id)).and_then(|p| u16::try_from(p.vclip).ok()) {
                    Some(vclip) => Render::Vclip { vclip, time: 0.0 },
                    None => continue,
                },
                obj_type::HOSTAGE => match o.render_info {
                    RenderInfo::Vclip { vclip, .. } => u16::try_from(vclip).map_or(Render::None, |vclip| Render::Vclip { vclip, time: 0.0 }),
                    _ => Render::None,
                },
                _ => match o.render_info {
                    RenderInfo::Polyobj { model, tmap_override, .. } => {
                        u16::try_from(model).map_or(Render::None, |model| Render::Model { model, tmap_override: u16::try_from(tmap_override).ok() })
                    }
                    _ => Render::None,
                },
            };
            let pos = Vec3::from_fix(o.placement.pos);
            let seg = mine.find_segment(pos, usize::try_from(o.placement.segment).ok()).unwrap_or(o.placement.segment.max(0) as usize);
            let size = if o.kind == obj_type::POWERUP {
                tables.powerups.get(usize::from(o.id)).map_or(fix(o.size), |p| p.size)
            } else {
                fix(o.size)
            };
            let mut ob = Object::new(o.kind, o.id, seg as u16, pos, Mat3::from_fix(o.placement.orient), size);
            ob.control = o.control;
            ob.shields = fix(o.shields);
            ob.render = render;
            ob.contains = o.contains;
            ob.level_index = Some(i as u16);
            if objects.spawn(ob).is_none() {
                break;
            }
        }
        let reactor = crate::reactor::Reactor::new(objects.iter().find(|(_, o)| o.kind == obj_type::CNTRLCEN).map(|(id, _)| id));
        let hostages_level = objects.iter().filter(|(_, o)| o.kind == obj_type::HOSTAGE).count() as u16;
        let mut matcens = crate::matcen::Matcens::new(level.level, &gd.matcens, &mine);
        matcens.org_robots = objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).count();
        let mut g = Game {
            tables: tables.clone(),
            fvi: FviScratch::new(nseg),
            mine,
            walls,
            objects,
            player_id,
            player: PlayerState::default(),
            difficulty: 1,
            wiggle: true,
            time: 0.0,
            ticks: 0,
            weapons: Weapons::new(),
            robots: Robots::new(nseg),
            rng: 0x2545_F491,
            death: None,
            reactor,
            matcens,
            hostages_level,
            visited: alloc::vec![0u8; (nseg + 7) / 8],
            last_score: 0,
            prof: Profile::default(),
            start: (pos, orient, seg as u16),
            starts,
            mp: None,
            events: Vec::with_capacity(256),
            accum: 0.0,
            palette_add: [0; 3],
            flash_fade: 0.0,
            volatile_hiss_time: 0.0,
            volatile_flash: 0.0,
            tick: TICK,
            input: Input::default(),
            message: Text::default(),
            message_age: 0.0,
            exited: false,
            cheat_keys: Default::default(),
            ghost_fly: Vec::new(),
            lunacy: None,
            exit: ascent_formats::endlevel::find_exit(level.level),
            exit_path_made: false,
        };
        g.objects.relink(&g.mine, &g.tables);
        g.visit(seg as u16);
        // Robots: physics like Descent's `verify_object` / `init_ai_object`.
        for k in 0..g.objects.live.len() {
            let id = g.objects.live[k];
            let Some(o) = g.objects.get(id).copied() else { continue };
            if o.kind == obj_type::ROBOT {
                if let Some(r) = g.tables.robot(o.id).copied() {
                    if let Some(ob) = g.objects.get_mut(id) {
                        ob.movement = Movement::Physics;
                        ob.phys.mass = r.mass;
                        ob.phys.drag = r.drag;
                        ob.phys.flags = pf::BOUNCE | pf::TURNROLL;
                        if let Some(m) = r.model {
                            if let Some(&rad) = g.tables.model_radii.get(usize::from(m)) {
                                ob.size = rad;
                            }
                        }
                    }
                }
                let (behavior, hide) = o.level_index.and_then(|i| gd.objects.get(usize::from(i))).map_or((0, -1), |lo| (lo.ai_behavior, lo.ai_hide_segment));
                g.robot_spawned(id, behavior, hide, false);
            }
        }
        g
    }

    // ------------------------------------------------------------------ interface

    /// Runs the simulation at `hz` ticks per second: 60 (the default) or 30. Descent ran
    /// everything once per rendered frame (20-30 fps on a Pentium), so a 30 Hz tick is
    /// what it would have done there, at half the physics cost of 60 Hz.
    pub fn set_tick_hz(&mut self, hz: u32) {
        self.tick = if hz <= 30 { 1.0 / 30.0 } else { TICK };
    }

    /// Seconds per simulation tick.
    pub fn tick_secs(&self) -> f32 {
        self.tick
    }

    /// Simulation ticks per second (60 or 30).
    pub fn tick_hz(&self) -> u64 {
        if self.tick > TICK * 1.5 { 30 } else { 60 }
    }

    /// 1/60 s periods per tick (1 or 2): for things done every N sixtieths of a second.
    pub(crate) fn per_tick60(&self) -> u64 {
        60 / self.tick_hz()
    }

    /// Advances the game by `dt` seconds of real time, in fixed ticks (at most a
    /// quarter second per call, so a stall doesn't run hundreds of ticks).
    pub fn step(&mut self, input: &Input, dt: f32) {
        self.input = *input;
        // `Game_turbo_mode`: `FrameTime *= 2`.
        let dt = if self.player.cheats.turbo { dt * 2.0 } else { dt };
        self.accum += if dt > 0.25 { 0.25 } else if dt > 0.0 { dt } else { 0.0 };
        let mut ticked = false;
        while self.accum >= self.tick {
            self.accum -= self.tick;
            self.tick();
            ticked = true;
        }
        if ticked {
            // The renderer's object list, once per frame rather than once per tick.
            let t0 = self.prof_start();
            self.objects.relink(&self.mine, &self.tables);
            self.publish_robot_poses();
            self.cloak_scene();
            self.prof_stop(prof::RELINK, t0);
        }
    }

    /// The player's view: camera and its segment (the trailing camera while dying).
    pub fn camera(&self) -> (Camera, usize) {
        if let Some((pos, orient, seg)) = self.death_camera_view() {
            return (Camera { pos, orient }, usize::from(seg));
        }
        match self.objects.get(self.player_id) {
            Some(p) => (Camera { pos: p.pos, orient: p.orient }, usize::from(p.segment)),
            None => (Camera { pos: Vec3::ZERO, orient: Mat3::IDENTITY }, 0),
        }
    }

    /// The objects to draw (ascent-render's list, kept in sync every tick).
    /// Cloaked robots in the renderer's list: fading in or out they keep their shape
    /// with the light scaled down; fully cloaked, Descent darkens what lies behind
    /// their polygons to a fade level, which the renderers approximate by drawing the
    /// model nearly black (a dark ghost against a lit wall, nothing against a dark one).
    fn cloak_scene(&mut self) {
        for i in 0..self.objects.scene_ids.len() {
            let id = self.objects.scene_ids[i];
            if let Some(c) = self.robot_cloak(id) {
                let l = &mut self.objects.scene.objects[i].light;
                *l = match c {
                    crate::robots::boss::CloakDraw::Fade(f) => *l * f,
                    crate::robots::boss::CloakDraw::Darken(k) => (1.0 - f32::from(k) / 34.0) * 0.35,
                };
            }
        }
    }

    pub fn objects(&self) -> &ObjectList {
        &self.objects.scene
    }

    /// Door frames and switched-off walls, for `Renderer::render_dynamic`.
    pub fn wall_view(&self) -> &WallView {
        &self.walls.view
    }

    /// Every texture key `wall_view` may use (door animation frames), to pre-build.
    pub fn wall_textures(&self) -> Vec<TexKey> {
        let mut v = Vec::new();
        self.walls.frame_textures(&self.tables, &mut v);
        v.sort();
        v.dedup();
        v
    }

    pub fn hud(&self) -> HudState {
        let p = &self.player;
        HudState {
            shields: p.shields.max(0.0) as i32,
            energy: p.energy.max(0.0) as i32,
            score: p.score,
            lives: p.lives,
            keys: p.keys,
            laser_level: p.laser_level,
            quad_lasers: p.quad_lasers,
            primary: p.primary,
            secondary: p.secondary,
            primaries_owned: p.primaries,
            vulcan_ammo: p.vulcan_ammo,
            secondary_ammo: p.secondary_ammo,
            cloaked: p.cloak > 0.0,
            invulnerable: p.invulnerable > 0.0,
            cloak_secs: p.cloak,
            invuln_secs: p.invulnerable,
            hostages_on_board: p.hostages_on_board,
            hostages_rescued: p.hostages_rescued,
            message: if self.message_age < 3.0 { self.message } else { Text::default() },
            message_age: self.message_age,
            dead: p.dead,
            homing_lock: p.homing_dist >= 0.0,
            missile_gun: self.weapons.missile_gun,
            level_time: self.time,
            countdown: self.reactor.seconds_left(),
        }
    }

    /// `init_player_stats_level`: the player's state at the start of a new level from
    /// the end of the previous one. Score, lives, weapons and ammo carry over; keys,
    /// hostages on board, cloak and invulnerability do not; shields and energy are at
    /// least their starting values and the concussion missiles at least
    /// `2 + NDL - difficulty`.
    pub fn carry_over(&mut self, prev: &PlayerState) {
        let mut p = *prev;
        p.keys = 0;
        p.hostages_on_board = 0;
        p.cloak = 0.0;
        p.invulnerable = 0.0;
        p.dead = false;
        p.shields = p.shields.max(INITIAL_SHIELDS);
        p.energy = p.energy.max(INITIAL_ENERGY);
        p.secondary_ammo[0] = p.secondary_ammo[0].max(2 + NDL - self.difficulty.min(NDL - 1));
        self.player = p;
        self.last_score = p.score;
        if let Some(po) = self.objects.get_mut(self.player_id) {
            po.shields = p.shields;
        }
    }

    /// `DoEndLevelScoreGlitz`: the end-of-level bonuses, added to the score. Shields
    /// and energy count 10 and 5 points each, hostages on board 500 (and 1000 more
    /// when every hostage of the level was rescued), all times difficulty + 1; from
    /// hotshot up, the level's points earn (difficulty - 1) / 2 more, in hundreds.
    /// A cheater gets none.
    pub fn level_bonus(&mut self) -> Bonus {
        if self.player.cheats.enabled {
            return Bonus::default();
        }
        let d = i32::from(self.difficulty);
        let p = self.player;
        let level_points = p.score - self.last_score;
        let mut skill = if d > 1 { level_points * (d - 1) / 2 } else { 0 };
        skill -= skill % 100;
        let shield = p.shields.max(0.0) as i32 * 10 * (d + 1);
        let energy = p.energy.max(0.0) as i32 * 5 * (d + 1);
        let hostage = i32::from(p.hostages_on_board) * 500 * (d + 1);
        let full_rescue = if p.hostages_on_board == self.hostages_level { i32::from(p.hostages_on_board) * 1000 * (d + 1) } else { 0 };
        let total = shield + energy + hostage + skill + full_rescue;
        self.player.score += total;
        Bonus { shield, energy, hostage, skill, full_rescue, total }
    }

    /// Events since the last call (sounds, messages, level end...).
    pub fn drain_events(&mut self) -> impl Iterator<Item = Event> + '_ {
        self.events.drain(..)
    }

    pub fn player_object(&self) -> &Object {
        self.objects.get(self.player_id).expect("player object")
    }

    /// The player has been in segment `seg` (the automap draws these).
    pub fn visited(&self, seg: usize) -> bool {
        self.visited.get(seg / 8).is_some_and(|b| b & (1 << (seg % 8)) != 0)
    }

    fn visit(&mut self, seg: u16) {
        if let Some(b) = self.visited.get_mut(usize::from(seg) / 8) {
            *b |= 1 << (seg % 8);
        }
    }

    // ------------------------------------------------------------------ track D API

    /// Adds an object (weapon, robot, debris...). `None` if the pool is full.
    pub fn spawn(&mut self, o: Object) -> Option<ObjId> {
        self.objects.spawn(o)
    }

    /// Removes an object at the end of the current tick.
    pub fn kill(&mut self, id: ObjId) {
        self.objects.kill(id);
    }

    /// Sweeps a sphere through the mine (walls and closed doors only): where it stops,
    /// what it hit, which segment it ends in. The sides its centre crossed are in
    /// `last_crossed`.
    pub fn sweep(&mut self, seg: usize, p0: Vec3, p1: Vec3, radius: f32) -> FviHit {
        let mv = MineView { mine: &self.mine, fly: &self.walls.fly };
        mv.sweep(&mut self.fvi, seg, p0, p1, radius)
    }

    /// Line of sight from `p0` (in `seg`) to `p1` through open sides: the centre
    /// line's walk through the portals reaches the segment holding `p1`. Much cheaper
    /// than a sphere `sweep` (robot vision runs it for every robot near the player).
    pub fn ray_clear(&self, seg: usize, p0: Vec3, p1: Vec3) -> bool {
        // Leave each segment by the side the line crosses first (its faces' inward
        // normals; `fvi::trace_centre` without building face arrays); a solid side
        // blocks, reaching a segment that holds `p1` is a clear view.
        let mut seg = seg;
        for _ in 0..64 {
            let Some(sg) = self.mine.segs.get(seg) else { return false };
            let mut exit: Option<(f32, usize)> = None;
            for (side, s) in sg.sides.iter().enumerate() {
                let tris = s.split.triangles();
                let nf = if s.split == ascent_render::Split::Quad { 1 } else { 2 };
                for k in 0..nf {
                    let v = self.mine.verts[usize::from(s.verts[tris[k][0]])];
                    let n = s.normals[k];
                    let d1 = n.dot(p1 - v);
                    if d1 >= -1e-4 {
                        continue;
                    }
                    let d0 = n.dot(p0 - v);
                    let t = if d0 > 0.0 { d0 / (d0 - d1) } else { 0.0 };
                    if exit.map_or(true, |e| t < e.0) {
                        exit = Some((t, side));
                    }
                }
            }
            let Some((_, side)) = exit else { return true };
            match sg.sides[side].child {
                Some(c) if self.walls.fly[seg * 6 + side] => seg = usize::from(c),
                _ => return false,
            }
        }
        false
    }

    /// Sides crossed by the last `sweep` / physics move.
    pub fn last_crossed(&self) -> &[(u16, u8)] {
        &self.fvi.crossed
    }

    /// Objects whose sphere overlaps segment `seg` (as of the last tick).
    pub fn objects_in_segment(&self, seg: usize) -> &[ObjId] {
        self.objects.by_segment.get(seg).map_or(&[], |v| &v[..])
    }

    /// Damages the player (robot weapons, explosions); honours invulnerability.
    /// Nothing hurts the player once he has left the level.
    pub fn damage_player(&mut self, amount: f32) {
        if self.player.dead || self.exited {
            return;
        }
        let d = amount as i32;
        if self.player.invulnerable > 0.0 {
            self.palette_flash(0, 0, d * 4); // blue
            return;
        }
        self.palette_flash(d * 4, -(amount / 2.0) as i32, -(amount / 2.0) as i32); // red
        self.player.shields -= amount;
        if self.player.shields < 0.0 {
            self.player.dead = true;
            self.events.push(Event::Death);
        }
    }

    /// A weapon hit wall side (seg, side): returns what kind of wall it was
    /// (blastables: track D tracks hit points and calls `walls.blast`). A shot never
    /// fires the side's trigger: Descent 1's `collide_weapon_and_wall` has no
    /// `check_trigger` (shot triggers are Descent 2's, and only for blown-out wall
    /// switches). Shooting level 1's exit door used to end the level here, reactor
    /// alive, door locked, the player outside the tunnel.
    pub fn wall_shot(&mut self, seg: usize, side: usize) -> WallHit {
        let kind = self.walls.wall_at(seg, side).map(|w| self.walls.walls[w].kind);
        match kind {
            Some(wall_type::BLASTABLE) => WallHit::Blastable,
            Some(wall_type::DOOR) => WallHit::Door,
            _ => WallHit::NotSpecial,
        }
    }

    /// Opens the reactor-linked doors (track E: the reactor was destroyed).
    pub fn reactor_destroyed(&mut self) {
        let mut sounds: [(i16, u16, u8); 8] = [(0, 0, 0); 8];
        let mut n = 0;
        self.walls.open_reactor_doors(&self.tables, &self.mine, &mut |s, seg, side| {
            if n < sounds.len() {
                sounds[n] = (s, seg, side);
                n += 1;
            }
        });
        for &(s, seg, side) in &sounds[..n] {
            self.side_sound(s, seg, side);
        }
    }

    /// Shows a HUD message (not repeated while the same text is up).
    pub fn message(&mut self, t: Text) {
        if t == self.message && self.message_age < 3.0 {
            return;
        }
        self.message = t;
        self.message_age = 0.0;
        self.push(Event::Message(t));
    }

    pub(crate) fn prof_start(&self) -> u64 {
        self.prof.clock.map_or(0, |c| c())
    }

    pub(crate) fn prof_stop(&mut self, section: usize, t0: u64) {
        if let Some(c) = self.prof.clock {
            self.prof.acc[section] += c().wrapping_sub(t0);
        }
    }

    pub(crate) fn push_event(&mut self, e: Event) {
        if self.events.len() < self.events.capacity() {
            self.events.push(e);
        }
    }

    fn push(&mut self, e: Event) {
        self.push_event(e);
    }

    fn side_sound(&mut self, id: i16, seg: u16, side: u8) {
        let pos = self.mine.side_center(usize::from(seg), usize::from(side));
        self.push(Event::Sound { id, pos: Some(pos), volume: 1.0 });
    }

    // ------------------------------------------------------------------ the tick

    fn tick(&mut self) {
        self.ticks += 1;
        self.player.homing_dist = -1.0;
        self.fade_palette_flash();
        self.time += self.tick;
        self.message_age += self.tick;
        self.sync_lunacy();
        let ghost = self.ghost_fly();
        self.player_controls();

        // Physics for every moving object. Wall contacts and crossed sides are queued
        // and handled after the move (they change door/wall state the move reads).
        let mut contacts: [(ObjId, WallContact, bool); MAX_CONTACTS] = [(ObjId(0), NO_CONTACT, false); MAX_CONTACTS];
        let mut ncontacts = 0;
        let mut crossed: [(u16, u8); MAX_CROSSED] = [(0, 0); MAX_CROSSED];
        let mut ncrossed = 0;
        self.weapons.moved.clear();
        for k in 0..self.objects.live.len() {
            let id = self.objects.live[k];
            let Some(mut o) = self.objects.get(id).copied() else { continue };
            match o.movement {
                Movement::Physics => {
                    let t0 = self.prof_start();
                    let is_player = id == self.player_id;
                    let is_weapon = o.kind == obj_type::WEAPON;
                    if is_weapon && self.weapons.moved.len() < self.weapons.moved.capacity() {
                        self.weapons.moved.push((id, o.pos, o.segment));
                    }
                    // A ghost player (`astral`) passes every side with a segment behind it.
                    let fly = if is_player && ghost { &self.ghost_fly[..] } else { &self.walls.fly[..] };
                    let mv = MineView { mine: &self.mine, fly };
                    let wiggle = if is_player && self.wiggle { self.tables.ship.wiggle } else { 0.0 };
                    physics::sim(
                        &mut o,
                        &mv,
                        &mut self.fvi,
                        self.tick,
                        self.time,
                        wiggle,
                        &mut |ob, c| {
                            if ncontacts < MAX_CONTACTS {
                                // "moving forward": only then does Descent complain about keys.
                                contacts[ncontacts] = (id, c, ob.orient.f.dot(ob.phys.velocity) > 0.0);
                                ncontacts += 1;
                            }
                            // Weapons stop where they hit (they explode there); bouncing
                            // ones carry on and flares stick (the physics zeroes them).
                            is_weapon && ob.phys.flags & (pf::BOUNCE | pf::STICK) == 0
                        },
                        &mut |s, d| {
                            if is_player && ncrossed < MAX_CROSSED {
                                crossed[ncrossed] = (s, d);
                                ncrossed += 1;
                            }
                        },
                    );
                    if is_player {
                        self.visit(o.segment);
                    }
                    self.prof_stop(if o.kind == obj_type::ROBOT { prof::ROBOT_PHYS } else { prof::PHYS }, t0);
                }
                Movement::Spinning(rate) => {
                    o.orient = crate::mathx::rotate_local(&o.orient, rate.x * self.tick * crate::mathx::TAU, rate.y * self.tick * crate::mathx::TAU, rate.z * self.tick * crate::mathx::TAU);
                }
                Movement::None => {}
            }
            if let Render::Vclip { vclip, time } = o.render {
                o.render = Render::Vclip { vclip, time: time + self.tick };
            }
            if let Some(slot) = self.objects.get_mut(id) {
                *slot = o;
            }
        }
        // Track D: weapons (hits with the walls just recorded and with objects along
        // this tick's path, firing, explosions), then the robots.
        let mut weapon_contacts: [(ObjId, WallContact); MAX_CONTACTS] = [(ObjId(0), NO_CONTACT); MAX_CONTACTS];
        let mut nwc = 0;
        for &(id, c, _) in &contacts[..ncontacts] {
            match self.objects.get(id).map(|o| o.kind) {
                Some(obj_type::WEAPON) if id != self.player_id => {
                    weapon_contacts[nwc] = (id, c);
                    nwc += 1;
                }
                // A robot scraping a wall (Descent's physics retries): the AI notices
                // when it keeps getting stuck.
                Some(obj_type::ROBOT) => {
                    let st = &mut self.robots.ai[usize::from(id.0)];
                    st.retry_count = st.retry_count.saturating_add(1);
                }
                _ => {}
            }
        }
        // Multiplayer: remote ships move (before the shots look for what they hit).
        if self.mp.is_some() {
            self.mp_tick();
        }
        let t0 = self.prof_start();
        self.object_collisions();
        self.weapons_update(&weapon_contacts[..nwc]);
        self.prof_stop(prof::WEAPONS, t0);
        let t0 = self.prof_start();
        self.robots_update();
        self.prof_stop(prof::AI, t0);
        self.death_update();

        for &(id, c, forward) in &contacts[..ncontacts] {
            if id == self.player_id {
                // `collide_player_and_wall` returns at once on a wall that does damage
                // (no bonk, no wall_hit_process); only scraping it hurts.
                if self.side_damage(c) > 0.0 {
                    if c.scrape {
                        self.scrape_player_on_wall(c);
                    }
                } else {
                    self.player_hit_wall(c, forward);
                }
            } else {
                self.robot_hit_wall(id, c);
            }
        }
        for &(s, d) in &crossed[..ncrossed] {
            self.fire_trigger(usize::from(s), usize::from(d));
        }
        self.pickups();
        self.update_doors();
        // Once out of the level the countdown no longer matters (the mine can't take
        // a life after the exit), matcens and fuel centers stop.
        if !self.exited {
            self.reactor_frame();
            self.matcens_frame();
            self.fuelcen_frame();
        }

        let p = &mut self.player;
        p.cloak = (p.cloak - self.tick).max(0.0);
        p.invulnerable = (p.invulnerable - self.tick).max(0.0);
        if let Some(po) = self.objects.get_mut(self.player_id) {
            po.shields = self.player.shields;
        }
        self.objects.reap(self.tick);
        let t0 = self.prof_start();
        self.objects.relink_with(&self.mine, &self.tables, false);
        self.prof_stop(prof::RELINK, t0);
    }

    /// `read_flying_controls`: input -> thrust and rotational thrust.
    fn player_controls(&mut self) {
        let ship = self.tables.ship;
        let input = self.input;
        let dead = self.player.dead || self.exited;
        let Some(p) = self.objects.get_mut(self.player_id) else { return };
        if dead {
            p.phys.thrust = Vec3::ZERO;
            p.phys.rotthrust = Vec3::ZERO;
            return;
        }
        let c = |v: f32, m: f32| v.clamp(-m, m);
        let t = input.thrust;
        p.phys.thrust = (p.orient.r * c(t.x, 2.0) + p.orient.u * c(t.y, 2.0) + p.orient.f * c(t.z, 2.0)) * ship.max_thrust;
        // Descent clamps keyboard pitch to half the heading rate. Rotation may run past
        // the keyboard's rate (1.0) up to MAX_ROTATE: the mouse scales with the real frame
        // time while a step is at most 0.1 s, so on a slow machine (the NV1 at 3-5 fps,
        // real frames of 0.2-0.4 s) a frame's mouse movement clamped at 1.0 lost most of
        // itself (Carc, test 22: "it stops accepting mouse inputs"). 3.0 keeps the mouse
        // whole for frames up to 0.3 s; keyboard and joystick never exceed 1.0.
        let r = input.rotate;
        p.phys.rotthrust = Vec3 { x: c(r.x, MAX_ROTATE) * 0.5, y: c(r.y, MAX_ROTATE), z: c(r.z, 1.0) } * ship.max_rotthrust;
    }

    /// `collide_player_and_wall`: bonk damage and sound, doors, keys.
    /// `collide_robot_and_wall`: the brain, and robots running from the player, open
    /// a closed door they bump into if it takes no key and is not locked.
    fn robot_hit_wall(&mut self, id: ObjId, c: WallContact) {
        let Some(o) = self.objects.get(id) else { return };
        if o.kind != obj_type::ROBOT {
            return;
        }
        let st = &self.robots.ai[usize::from(id.0)];
        if o.id != crate::robots::ROBOT_BRAIN && st.behavior != crate::robots::aib::RUN_FROM {
            return;
        }
        let Some(wi) = self.walls.wall_at(usize::from(c.seg), usize::from(c.side)) else { return };
        let w = self.walls.walls[wi];
        let keyed = w.keys & (keys::BLUE | keys::RED | keys::GOLD) != 0;
        if w.kind != wall_type::DOOR || keyed || w.state != crate::walls::door_state::CLOSED || w.flags & crate::walls::wall_flags::DOOR_LOCKED != 0 {
            return;
        }
        let mut snd: Option<(i16, u16, u8)> = None;
        if self.walls.open_door(&self.tables, wi, &mut |s, seg, side| snd = Some((s, seg, side))) {
            if let Some((s, seg, side)) = snd {
                self.side_sound(s, seg, side);
            }
            self.push(Event::DoorOpening { segment: c.seg, side: c.side });
        }
    }

    /// `TmapInfo[tmap_num].damage` of the contact's side: its base texture only.
    fn side_damage(&self, c: WallContact) -> f32 {
        let Some(sd) = self.mine.segs.get(usize::from(c.seg)).and_then(|s| s.sides.get(usize::from(c.side))) else { return 0.0 };
        self.tables.tmap(sd.tex.base()).damage
    }

    /// `scrape_object_on_wall` for the player on a damaging wall (lava): damage for
    /// the frame, a red flash, the hiss (at most every 1/4 s), and a shove off the
    /// wall with a random spin.
    fn scrape_player_on_wall(&mut self, c: WallContact) {
        if self.player.dead || self.exited {
            return;
        }
        let damage = self.side_damage(c) * self.tick;
        if self.player.invulnerable <= 0.0 {
            self.damage_player(damage);
        }
        // PALETTE_FLASH_ADD(f2i(damage*4), 0, 0): at Descent's ~30 fps that is a step
        // a frame; at our 60 Hz tick f2i would round it to nothing, so the fraction
        // carries over to the next scrape.
        self.volatile_flash += damage * 4.0;
        let red = self.volatile_flash as i32;
        self.volatile_flash -= red as f32;
        self.palette_flash(red, 0, 0);
        if self.time > self.volatile_hiss_time + 0.25 || self.time < self.volatile_hiss_time {
            self.volatile_hiss_time = self.time;
            self.push(Event::Sound { id: sound::VOLATILE_WALL_HISS, pos: Some(c.point), volume: 1.0 });
        }
        // hit_dir: the side's (first) normal, a little randomized; bump_one_object(obj,
        // &hit_dir, F1_0*8) is phys_apply_force: velocity += 8 / mass along it.
        let n = self.mine.segs[usize::from(c.seg)].sides[usize::from(c.side)].normals[0];
        let hit_dir = (n + self.random_vector() * (1.0 / 8.0)).normalized();
        let (rx, rz) = (self.rand(), self.rand());
        if let Some(p) = self.objects.get_mut(self.player_id) {
            p.phys.velocity = p.phys.velocity + hit_dir * (8.0 / p.phys.mass.max(0.1));
            // rotvel = (rand() - 16384) / 2: up to 1/8 turn a second.
            p.phys.rotvel.x = (rx - 16384) as f32 / 2.0 / 65536.0;
            p.phys.rotvel.z = (rz - 16384) as f32 / 2.0 / 65536.0;
        }
    }

    fn player_hit_wall(&mut self, c: WallContact, forward: bool) {
        const WALL_DAMAGE_SCALE: f32 = 128.0;
        const WALL_DAMAGE_THRESHOLD: f32 = 1.0 / 3.0;
        const WALL_LOUDNESS_SCALE: f32 = 20.0;
        let damage = c.speed / WALL_DAMAGE_SCALE;
        if damage >= WALL_DAMAGE_THRESHOLD {
            let volume = ((c.speed - WALL_DAMAGE_SCALE * WALL_DAMAGE_THRESHOLD) / WALL_LOUDNESS_SCALE).min(1.0);
            if volume > 0.0 {
                self.push(Event::Sound { id: sound::PLAYER_HIT_WALL, pos: Some(c.point), volume });
            }
            if self.player.invulnerable <= 0.0 && self.player.shields > 10.0 && !self.exited {
                // apply_damage_to_player: the red flash with the damage.
                let d = damage as i32;
                self.palette_flash(d * 4, -(damage / 2.0) as i32, -(damage / 2.0) as i32);
                self.player.shields -= damage;
            }
        }
        let mut snd: Option<(i16, u16, u8)> = None;
        let r = self.walls.hit(&self.tables, usize::from(c.seg), usize::from(c.side), self.player.keys, &mut |s, seg, side| snd = Some((s, seg, side)));
        if let Some((s, seg, side)) = snd {
            self.side_sound(s, seg, side);
            self.push(Event::DoorOpening { segment: c.seg, side: c.side });
        }
        if r == WallHit::NoKey && forward {
            let w = self.walls.wall_at(usize::from(c.seg), usize::from(c.side)).map(|w| self.walls.walls[w]);
            let t = match w.map(|w| w.keys) {
                Some(keys::BLUE) if self.player.keys & keys::BLUE == 0 => text!("BLUE Access denied"),
                Some(keys::RED) if self.player.keys & keys::RED == 0 => text!("RED Access denied"),
                Some(keys::GOLD) if self.player.keys & keys::GOLD == 0 => text!("YELLOW Access denied"),
                _ => text!("You cannot open this door."),
            };
            self.message(t);
        }
    }

    /// `check_trigger`: the player flew through side (seg, side) of segment `seg`
    /// (`tick` calls this for every side it crossed). Exits, damage, matcens, doors.
    pub fn fire_trigger(&mut self, seg: usize, side: usize) {
        let mut acts: [Option<TriggerAction>; 12] = [None; 12];
        let mut na = 0;
        let mut sounds: [(i16, u16, u8); 12] = [(0, 0, 0); 12];
        let mut ns = 0;
        self.walls.check_trigger(
            &self.tables,
            &self.mine,
            seg,
            side,
            &mut |s, sg, sd| {
                if ns < sounds.len() {
                    sounds[ns] = (s, sg, sd);
                    ns += 1;
                }
            },
            &mut |a| {
                if na < acts.len() {
                    acts[na] = Some(a);
                    na += 1;
                }
            },
        );
        for &(s, sg, sd) in &sounds[..ns] {
            self.side_sound(s, sg, sd);
        }
        for a in acts[..na].iter().flatten() {
            match *a {
                TriggerAction::Exit { secret } => {
                    // Descent only gets here once the reactor is gone (the exit door is
                    // locked until then).
                    if !self.exited {
                        self.exited = true;
                        // The robots stay on screen behind the score, harmless.
                        self.robots.firing = false;
                        let bonus = self.level_bonus();
                        self.push(Event::LevelEnd { secret, bonus });
                    }
                }
                TriggerAction::ShieldDamage(v) => self.damage_player(v),
                TriggerAction::EnergyDrain(v) => self.player.energy = (self.player.energy - v).max(0.0),
                TriggerAction::Matcen { segment } => {
                    self.matcen_on(segment);
                    self.push(Event::MatcenOn { segment });
                }
            }
        }
    }

    /// Doors: animate; a closing automatic door waits while anything pokes into it.
    fn update_doors(&mut self) {
        let mut sounds: [(i16, u16, u8); 8] = [(0, 0, 0); 8];
        let mut ns = 0;
        let mine = &self.mine;
        let objs = &self.objects;
        let mut obstructed = |w: &WallState| -> bool {
            let mv = MineView { mine, fly: &[] };
            let mut sides = [(usize::from(w.seg), usize::from(w.side)), (usize::MAX, 0)];
            if let Some((cs, cside)) = crate::walls::connect_side(mine, usize::from(w.seg), usize::from(w.side)) {
                sides[1] = (cs, cside);
            }
            sides.iter().filter(|s| s.0 != usize::MAX).any(|&(s, d)| {
                objs.by_segment[s].iter().any(|&id| objs.get(id).is_some_and(|o| o.size > 0.0 && mv.side_dist(s, d, o.pos) < o.size))
            })
        };
        self.walls.update(&self.tables, mine, self.tick, &mut obstructed, &mut |s, seg, side| {
            if ns < sounds.len() {
                sounds[ns] = (s, seg, side);
                ns += 1;
            }
        });
        for &(s, seg, side) in &sounds[..ns] {
            self.side_sound(s, seg, side);
        }
    }

    /// The player touching powerups and hostages.
    fn pickups(&mut self) {
        if self.player.dead {
            return;
        }
        let Some(p) = self.objects.get(self.player_id).copied() else { return };
        let mut found: [ObjId; 8] = [ObjId(0); 8];
        let mut n = 0;
        let seg = usize::from(p.segment);
        let mut segs = [usize::MAX; 7];
        segs[0] = seg;
        for (k, s) in self.mine.segs[seg].sides.iter().enumerate() {
            if let Some(c) = s.child {
                segs[k + 1] = usize::from(c);
            }
        }
        for &s in segs.iter().filter(|&&s| s != usize::MAX) {
            for &id in &self.objects.by_segment[s] {
                let Some(o) = self.objects.get(id) else { continue };
                if !crate::object::is_pickup(o.kind) || o.is_dead() || found[..n].contains(&id) {
                    continue;
                }
                let r = p.size + o.size;
                if (o.pos - p.pos).len_sq() < r * r && n < found.len() {
                    found[n] = id;
                    n += 1;
                }
            }
        }
        for &id in &found[..n] {
            let Some(o) = self.objects.get(id).copied() else { continue };
            let used = if o.kind == obj_type::HOSTAGE {
                self.palette_flash(0, 0, 25); // small blue flash
                self.player.hostages_on_board += 1;
                self.player.hostages_rescued += 1;
                self.add_score(HOSTAGE_SCORE);
                self.push(Event::Sound { id: sound::HOSTAGE_RESCUED, pos: None, volume: 1.0 });
                self.message(text!("Hostage rescued!"));
                true
            } else {
                self.do_powerup(o.id)
            };
            if used {
                self.objects.kill(id);
                if self.mp.is_some() {
                    self.mp_picked(&o);
                }
            }
        }
    }

    fn boost(&self) -> f32 {
        3.0 + 3.0 * f32::from(NDL - self.difficulty.min(NDL - 1))
    }

    /// `PALETTE_FLASH_ADD`: adds to the screen flash, each channel capped at 30.
    pub fn palette_flash(&mut self, r: i32, g: i32, b: i32) {
        for (c, d) in self.palette_add.iter_mut().zip([r, g, b]) {
            *c = (*c + d).min(30);
        }
    }

    /// `diminish_palette_towards_normal`: every channel 16 units a second towards 0.
    fn fade_palette_flash(&mut self) {
        if self.palette_add == [0; 3] {
            self.flash_fade = 0.0;
            return;
        }
        self.flash_fade += self.tick * 16.0;
        let dec = self.flash_fade as i32;
        self.flash_fade -= dec as f32;
        for c in &mut self.palette_add {
            *c = if *c > 0 { (*c - dec).max(0) } else { (*c + dec).min(0) };
        }
    }

    fn pick_up_energy(&mut self) -> bool {
        if self.player.energy < MAX_ENERGY {
            self.palette_flash(15, 15, 7);
            self.player.energy = (self.player.energy + self.boost()).min(MAX_ENERGY);
            let e = self.player.energy as i32;
            self.message(text!("Energy boosted to {}", e));
            true
        } else {
            self.message(text!("Your Energy is maxed out!"));
            false
        }
    }

    fn pick_up_primary(&mut self, w: u8) -> bool {
        let name = PRIMARY_NAMES[usize::from(w)];
        if self.player.primaries & (1 << w) != 0 {
            self.message(text!("You already have the {} cannon!", name));
            return false;
        }
        self.player.primaries |= 1 << w;
        self.palette_flash(7, 14, 21);
        if w > self.player.primary {
            self.select_weapon(w, false, false, true);
        }
        self.message(text!("{} cannon!", name));
        true
    }

    fn pick_up_secondary(&mut self, w: u8, count: u8) -> bool {
        const NAMES: [&str; 5] = ["Concussion Missile", "Homing Missile", "Proximity Bomb", "Smart Missile", "Mega Missile"];
        let i = usize::from(w);
        let max = SECONDARY_AMMO_MAX[i];
        let have = self.player.secondary_ammo[i];
        if have >= max {
            self.message(text!("You already have {} {}s!", have, NAMES[i]));
            return false;
        }
        let new = (have + count).min(max);
        self.player.secondary_ammo[i] = new;
        // A better missile than the selected one (not bombs), or the selected one is
        // out: switch to it (`pick_up_secondary`).
        if self.player.secondary < w && w != 2 {
            self.select_weapon(w, true, false, true);
        }
        if w != 2 && self.player.secondary_ammo[usize::from(self.player.secondary)] == 0 {
            self.select_weapon(w, true, false, true);
        }
        let got = new - have;
        if got > 1 {
            self.palette_flash(15, 15, 15);
        } else {
            self.palette_flash(10, 10, 10);
        }
        self.message(text!("{} {}{}", got, NAMES[i], if got > 1 { "s" } else { "" }));
        true
    }

    fn pick_up_vulcan_ammo(&mut self, amount: i32) -> bool {
        if self.player.vulcan_ammo >= VULCAN_AMMO_MAX {
            return false;
        }
        let had = self.player.vulcan_ammo;
        self.player.vulcan_ammo = (had + amount).min(VULCAN_AMMO_MAX);
        if self.player.primaries & 2 != 0 && self.player.primary < 1 && had == 0 {
            self.select_weapon(1, false, false, true);
        }
        true
    }

    /// `do_powerup`: Descent 1's pickup rules. Returns true if the powerup was used.
    pub fn do_powerup(&mut self, id: u8) -> bool {
        let used = match id {
            powerup::EXTRA_LIFE => {
                self.palette_flash(15, 15, 15);
                self.player.lives += 1;
                self.message(text!("EXTRA LIFE!"));
                true
            }
            powerup::ENERGY => self.pick_up_energy(),
            powerup::SHIELD_BOOST => {
                if self.player.shields < MAX_SHIELDS {
                    self.palette_flash(0, 0, 15);
                    self.player.shields = (self.player.shields + self.boost()).min(MAX_SHIELDS);
                    let s = self.player.shields as i32;
                    self.message(text!("Shield boosted to {}", s));
                    true
                } else {
                    self.message(text!("Your Shield is maxed out!"));
                    false
                }
            }
            powerup::LASER => {
                if self.player.laser_level >= MAX_LASER_LEVEL {
                    self.message(text!("Your Laser is maxed out!"));
                    self.pick_up_energy()
                } else {
                    self.palette_flash(10, 0, 10);
                    self.player.laser_level += 1;
                    let l = self.player.laser_level + 1;
                    self.message(text!("Laser boosted to {}", l));
                    true
                }
            }
            powerup::KEY_BLUE | powerup::KEY_RED | powerup::KEY_GOLD => {
                let (k, name) = match id {
                    powerup::KEY_BLUE => (keys::BLUE, "BLUE"),
                    powerup::KEY_RED => (keys::RED, "RED"),
                    _ => (keys::GOLD, "YELLOW"),
                };
                if self.player.keys & k != 0 {
                    false
                } else {
                    self.player.keys |= k;
                    match id {
                        powerup::KEY_BLUE => self.palette_flash(0, 0, 15),
                        powerup::KEY_RED => self.palette_flash(15, 0, 0),
                        _ => self.palette_flash(15, 15, 7),
                    }
                    self.message(text!("{} Access granted", name));
                    true
                }
            }
            powerup::MISSILE_1 => self.pick_up_secondary(0, 1),
            powerup::MISSILE_4 => self.pick_up_secondary(0, 4),
            powerup::HOMING_AMMO_1 => self.pick_up_secondary(1, 1),
            powerup::HOMING_AMMO_4 => self.pick_up_secondary(1, 4),
            powerup::PROXIMITY_WEAPON => self.pick_up_secondary(2, 4),
            powerup::SMARTBOMB_WEAPON => self.pick_up_secondary(3, 1),
            powerup::MEGA_WEAPON => self.pick_up_secondary(4, 1),
            powerup::QUAD_FIRE => {
                if self.player.quad_lasers {
                    self.message(text!("You already have Quad Lasers!"));
                    self.pick_up_energy()
                } else {
                    self.palette_flash(15, 15, 7);
                    self.player.quad_lasers = true;
                    self.message(text!("Quad Lasers!"));
                    true
                }
            }
            powerup::VULCAN_WEAPON => {
                let got = self.pick_up_primary(1);
                let ammo = self.pick_up_vulcan_ammo(VULCAN_WEAPON_AMMO_AMOUNT);
                if !got && ammo {
                    self.message(text!("Vulcan Ammo!"));
                }
                got || ammo
            }
            powerup::SPREADFIRE_WEAPON | powerup::PLASMA_WEAPON | powerup::FUSION_WEAPON => {
                let w = id - powerup::SPREADFIRE_WEAPON + 2;
                self.pick_up_primary(w) || self.pick_up_energy()
            }
            powerup::VULCAN_AMMO => {
                if self.pick_up_vulcan_ammo(VULCAN_AMMO_AMOUNT) {
                    self.palette_flash(7, 14, 21);
                    self.message(text!("Vulcan Ammo!"));
                    true
                } else {
                    self.message(text!("You already have {} Vulcan rounds!", VULCAN_AMMO_MAX));
                    false
                }
            }
            powerup::CLOAK => {
                if self.player.cloak > 0.0 {
                    self.message(text!("You already are Cloaked!"));
                    false
                } else {
                    self.palette_flash(-10, -10, -10);
                    self.player.cloak = CLOAK_TIME;
                    self.message(text!("Cloaking Device!"));
                    true
                }
            }
            powerup::INVULNERABILITY => {
                if self.player.invulnerable > 0.0 {
                    self.message(text!("You already are Invulnerable!"));
                    false
                } else {
                    self.palette_flash(7, 14, 21);
                    self.player.invulnerable = INVULNERABLE_TIME;
                    self.message(text!("Invulnerability!"));
                    true
                }
            }
            _ => false,
        };
        if used {
            let snd = self.tables.powerups.get(usize::from(id)).map_or(-1, |p| p.hit_sound);
            if snd >= 0 {
                self.push(Event::Sound { id: snd, pos: None, volume: 1.0 });
            }
            self.push(Event::Pickup { id });
        }
        used
    }

    /// For tests and tools: a short status line.
    pub fn describe(&self, out: &mut impl Write) {
        let p = self.player_object();
        let _ = write!(out, "seg {} pos ({:.1}, {:.1}, {:.1}) vel {:.1}", p.segment, p.pos.x, p.pos.y, p.pos.z, p.phys.velocity.len());
    }
}

const NO_CONTACT: WallContact = WallContact { seg: 0, side: 0, speed: 0.0, point: Vec3::ZERO, normal: Vec3::ZERO, scrape: false };

fn fix(v: i32) -> f32 {
    ascent_render::math::fix_to_f32(v)
}
