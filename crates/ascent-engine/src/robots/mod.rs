//! Robots (Descent 1 ai.c): per-robot AI state, awareness from sight and sound, the
//! behaviour modes (still, chase, follow path, hide, run from, station), the
//! rest / search / lock / fire / recoil / flinch state machine with its joint
//! animation, movement (move towards / around / away from the player, evasion of the
//! player's shots), turning at the robot's turn rate and firing its weapon from its gun
//! points. Paths through the segment graph are in `path`, joint animation in `anim`,
//! robot-player / robot-robot contacts in `collide`.
//!
//! Each tick (`robots_update`, after the weapons): the awareness events of the tick
//! (shots hitting walls or robots, robots firing, the player bumping robots) spread
//! through nearby segments (`set_player_awareness_all`), then every live robot runs
//! `do_ai_frame`; far-away robots run less often, as in Descent. All per-robot state is
//! in slot-parallel arrays sized at construction: nothing allocates per tick.
//!
//! Bosses (teleporting, cloaking, the super boss's gating, the death roll) and robot
//! cloaking are in `boss`.
//! Robots that may open doors (the brain, runners) do so by bumping them
//! (`Game::robot_hit_wall`).

pub mod anim;
pub mod boss;
pub mod collide;
pub mod path;

use alloc::vec::Vec;

use ascent_formats::gamedata::obj_type;
use ascent_formats::ham::MAX_GUNS;
use ascent_render::math::Vec3;

use crate::api::Event;
use crate::game::{Game, TICK};
use crate::object::{object_flags, ObjId, MAX_OBJECTS};
use crate::weapons::{PA_NEARBY_ROBOT_FIRED, PA_PLAYER_COLLISION, PA_WEAPON_ROBOT_COLLISION};

use path::PathPool;

/// Behaviours (`AIB_*`) from the level editor.
pub mod aib {
    pub const STILL: u8 = 0x80;
    pub const NORMAL: u8 = 0x81;
    pub const HIDE: u8 = 0x82;
    pub const RUN_FROM: u8 = 0x83;
    pub const FOLLOW_PATH: u8 = 0x84;
    pub const STATION: u8 = 0x85;
}

/// Modes (`AIM_*`).
pub mod aim {
    pub const STILL: u8 = 0;
    pub const WANDER: u8 = 1;
    pub const FOLLOW_PATH: u8 = 2;
    pub const CHASE_OBJECT: u8 = 3;
    pub const RUN_FROM_OBJECT: u8 = 4;
    pub const HIDE: u8 = 5;
    pub const FOLLOW_PATH_2: u8 = 6;
    pub const OPEN_DOOR: u8 = 7;
}

/// Animation / attitude states (`AIS_*`).
pub mod ais {
    pub const NONE: u8 = 0;
    pub const REST: u8 = 1;
    pub const SRCH: u8 = 2;
    pub const LOCK: u8 = 3;
    pub const FLIN: u8 = 4;
    pub const FIRE: u8 = 5;
    pub const RECO: u8 = 6;
    pub const ERR: u8 = 7;
}

/// Seconds of one AI frame. Descent ran its AI once per rendered frame (20-30 fps on
/// a Pentium); here each robot thinks every other 1/60 s tick (half of them on even
/// ticks, half on odd), or every tick at 30 Hz, with this frame time.
pub const AI_FT: f32 = 2.0 * TICK;

/// Robot ids with special behaviour.
pub const ROBOT_BRAIN: u8 = 7;
/// `PLAYER_AWARENESS_INITIAL_TIME`.
const AWARENESS_TIME: f32 = 3.0;
const CHASE_TIME_LENGTH: f32 = 8.0;
const OVERALL_AGITATION_MAX: i32 = 100;
const MAX_AI_CLOAK_INFO: usize = 8;
const CLOAK_TIME_MAX: f32 = 30.0;
/// Weapon id of the proximity bomb that runaway robots drop.
const PROXIMITY_ID: u8 = 16;
/// `path_slot` value for "no path".
pub const NO_PATH: u8 = u8::MAX;

/// `Ai_transition_table[event][current][goal]`: the new goal state when something
/// happens (a robot fired, something was hit, the player bumped it, it was hurt).
const TRANSITION: [[[u8; 7]; 7]; 4] = {
    use ais::*;
    const E: u8 = ERR;
    [
        [
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, REST, LOCK, LOCK, LOCK, FIRE, RECO],
            [E, FIRE, FIRE, FIRE, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, FIRE],
        ],
        [
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, LOCK, FLIN, FLIN],
            [E, REST, LOCK, LOCK, LOCK, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, FIRE],
        ],
        [
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, RECO],
            [E, FLIN, FLIN, FLIN, LOCK, FLIN, FLIN],
            [E, REST, LOCK, LOCK, LOCK, FIRE, RECO],
            [E, LOCK, LOCK, LOCK, FLIN, FIRE, FIRE],
        ],
        [[E, FLIN, FLIN, FLIN, FLIN, FLIN, FLIN]; 7],
    ]
};

/// Descent's `ai_static` + `ai_local` for one robot slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiState {
    pub active: bool,
    // ai_static
    pub behavior: u8,
    pub current_gun: u8,
    /// `AIS_*`: where the robot is in its attack cycle, and where it is going.
    pub current_state: u8,
    pub goal_state: u8,
    /// Direction along the path (1 / -1) and the submode (`path::aism`).
    pub path_dir: i8,
    pub submode: i8,
    /// Frames of AI to skip (after being whacked).
    pub skip_ai_count: u8,
    pub hide_segment: i16,
    /// Path pool slot (`NO_PATH`: none), its length and the point being flown to.
    pub path_slot: u8,
    pub path_length: u16,
    pub cur_path_index: i16,
    /// A player shot heading this way (`danger_laser_num` / signature).
    pub danger_laser: Option<(ObjId, u32)>,
    // ai_local
    /// `PA_*` awareness of the player, and seconds left at that level.
    pub awareness: u8,
    pub awareness_time: f32,
    pub retry_count: u8,
    pub consecutive_retries: u8,
    pub mode: u8,
    /// Player visibility last time (0 hidden, 1 visible, 2 in the field of view).
    pub previous_visibility: u8,
    pub rapidfire_count: u8,
    pub goal_segment: i16,
    /// Seconds until the robot may fire again (counts below zero).
    pub next_fire: f32,
    /// Game times: player last seen, last attack sound, next lurking sound.
    pub time_player_seen: f32,
    pub time_player_sound_attacked: f32,
    pub next_misc_sound_time: f32,
    pub time_since_processed: f32,
    /// Per gun (and the body): the state it is animating to, and the last reached.
    pub gun_goal_state: [u8; MAX_GUNS + 1],
    pub achieved_state: [u8; MAX_GUNS + 1],
    /// `CLOAKED`: drawn cloaked (`Game::robot_cloak`), not trackable by homing weapons.
    pub cloaked: bool,
    /// Gated in by the boss (`matcen_creator == BOSS_GATE_MATCEN_NUM`).
    pub gated: bool,
}

impl Default for AiState {
    fn default() -> Self {
        AiState {
            active: false,
            behavior: aib::NORMAL,
            current_gun: 0,
            current_state: ais::REST,
            goal_state: ais::SRCH,
            path_dir: 1,
            submode: 0,
            skip_ai_count: 0,
            hide_segment: -1,
            path_slot: NO_PATH,
            path_length: 0,
            cur_path_index: 0,
            danger_laser: None,
            awareness: 0,
            awareness_time: 0.0,
            retry_count: 0,
            consecutive_retries: 0,
            mode: aim::STILL,
            previous_visibility: 0,
            rapidfire_count: 0,
            goal_segment: -1,
            next_fire: 0.0,
            time_player_seen: 0.0,
            time_player_sound_attacked: 0.0,
            next_misc_sound_time: 0.0,
            time_since_processed: 0.0,
            gun_goal_state: [0; MAX_GUNS + 1],
            achieved_state: [0; MAX_GUNS + 1],
            cloaked: false,
            gated: false,
        }
    }
}

impl AiState {
    /// Has noticed the player (aware, or out of its rest state).
    pub fn awake(&self) -> bool {
        self.awareness > 0 || self.current_state != ais::REST || self.goal_state != ais::REST && self.goal_state != ais::SRCH || self.mode != aim::STILL && self.behavior == aib::STILL
    }
}

/// What the robots did (RESULT.TXT, tests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RobotStats {
    /// Robots that ran their AI this tick, and of those, awake ones.
    pub processed: u32,
    pub awake: u32,
    pub awake_max: u32,
    /// Shots robots fired; claw hits.
    pub shots: u32,
    pub claws: u32,
}

/// Where the robots believe a cloaked player is (`ai_cloak_info`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct CloakInfo {
    last_time: f32,
    last_position: Vec3,
}

pub struct Robots {
    pub ai: Vec<AiState>,
    /// Joint animation per slot (parallel to `ai`).
    pub joints: Vec<anim::JointAnim>,
    pub paths: PathPool,
    pub stats: RobotStats,
    /// `Overall_agitation`: rises with the noise of battle (wider field of view).
    pub agitation: i32,
    cloak: [CloakInfo; MAX_AI_CLOAK_INFO],
    /// Per segment: the awareness level this tick's events reached it with.
    new_awareness: Vec<u8>,
    touched: Vec<u16>,
    flood: Vec<(u16, u8)>,
    flood_mark: Vec<u32>,
    flood_gen: u32,
    /// Signature of the robot in each slot, to notice a slot reused by another object.
    sig: Vec<u32>,
    /// `Robot_firing_enabled` (tests of the player's weapons turn it off).
    pub firing: bool,
    /// Run the AI at all (off: robots drift, for measurements).
    pub enabled: bool,
    /// The level's boss.
    pub boss: boss::Boss,
}

impl Robots {
    pub fn new(segments: usize) -> Self {
        Robots {
            ai: alloc::vec![AiState::default(); MAX_OBJECTS],
            joints: alloc::vec![anim::JointAnim::default(); MAX_OBJECTS],
            paths: PathPool::new(segments),
            stats: RobotStats::default(),
            agitation: 0,
            cloak: [CloakInfo { last_time: 0.0, last_position: Vec3::ZERO }; MAX_AI_CLOAK_INFO],
            new_awareness: alloc::vec![0; segments],
            touched: Vec::with_capacity(segments),
            flood: Vec::with_capacity(segments),
            flood_mark: alloc::vec![0; segments],
            flood_gen: 0,
            sig: alloc::vec![0; MAX_OBJECTS],
            firing: true,
            enabled: true,
            boss: boss::Boss::default(),
        }
    }
}

/// `ai_behavior_to_mode`.
fn behavior_to_mode(b: u8) -> u8 {
    match b {
        aib::NORMAL => aim::CHASE_OBJECT,
        aib::HIDE => aim::HIDE,
        aib::RUN_FROM => aim::RUN_FROM_OBJECT,
        aib::FOLLOW_PATH => aim::FOLLOW_PATH,
        _ => aim::STILL,
    }
}

/// Per-frame values `compute_vis_and_vec` fills in once.
struct Vis {
    pos: Vec3,
    vec_to_player: Vec3,
    visibility: u8,
    done: bool,
}

impl Game {
    /// `do_ai_robot_hit`. Descent compares the behaviour with mode constants here, so
    /// it never changes anything; the awareness event of the hit does the work.
    pub(crate) fn robot_hit_by_player(&mut self, id: ObjId, awareness: u8) {
        let _ = (id, awareness);
    }

    /// `init_ai_object`: a robot was created (level load with its editor behaviour
    /// and hide segment, or a drop: `awake` robots already know about the player).
    pub(crate) fn robot_spawned(&mut self, id: ObjId, behavior: u8, hide_segment: i16, awake: bool) {
        let i = usize::from(id.0);
        let mut old = self.robots.ai[i];
        self.robots.paths.release(&mut old);
        let mut st = AiState::default();
        st.active = true;
        st.behavior = if (aib::STILL..=aib::STATION).contains(&behavior) { behavior } else { aib::NORMAL };
        st.mode = behavior_to_mode(st.behavior);
        st.time_player_seen = self.time;
        st.next_misc_sound_time = self.time;
        st.time_player_sound_attacked = self.time;
        if matches!(st.behavior, aib::HIDE | aib::FOLLOW_PATH | aib::STATION | aib::RUN_FROM) {
            st.hide_segment = hide_segment;
            st.goal_segment = hide_segment;
        }
        st.cloaked = self.objects.get(id).and_then(|o| self.tables.robot(o.id)).is_some_and(|r| r.cloak_type == boss::CLOAKED_ALWAYS);
        if awake {
            st.awareness = PA_WEAPON_ROBOT_COLLISION;
            st.awareness_time = AWARENESS_TIME;
        }
        self.robots.ai[i] = st;
        self.robots.joints[i] = anim::JointAnim::default();
        self.robots.sig[i] = self.objects.get(id).map_or(0, |o| o.signature);
        if let Some(o) = self.objects.get_mut(id) {
            o.phys.velocity = Vec3::ZERO;
            o.phys.flags |= crate::physics::pf::BOUNCE | crate::physics::pf::TURNROLL;
        }
    }

    /// `do_ai_robot_hit_attack`: a claw robot touching the player hits it.
    pub(crate) fn robot_touched_player(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let p = *self.player_object();
        if p.is_ghost() || r.attack_type != 1 || !self.robots.firing {
            return;
        }
        let i = usize::from(id.0);
        if self.robots.ai[i].next_fire <= 0.0 {
            if self.player.cloak <= 0.0 && (p.pos - o.pos).len() < o.size + p.size + 2.0 {
                // `collide_player_and_nasty_robot`.
                let point = p.pos + (o.pos - p.pos).normalized() * p.size;
                self.push_event(Event::Sound { id: i16::from(r.claw_sound), pos: Some(point), volume: 1.0 });
                let size = self.player_hit_flash_size(point);
                self.create_explosion(usize::from(p.segment), point, size, crate::weapons::vclip::PLAYER_HIT);
                self.bump_two_objects(self.player_id, id, false);
                self.damage_player(f32::from(self.difficulty + 1));
                self.robots.stats.claws += 1;
            }
            let mut st = self.robots.ai[i];
            st.goal_state = ais::RECO;
            self.set_next_fire_time(&mut st, &r);
            self.robots.ai[i] = st;
        }
    }

    /// `ai_reset_all_paths`: every robot forgets its path (level restart).
    pub(crate) fn robots_reset_paths(&mut self) {
        for i in 0..self.robots.ai.len() {
            let mut st = self.robots.ai[i];
            if st.path_slot != NO_PATH {
                self.robots.paths.release(&mut st);
                self.robots.ai[i] = st;
            }
        }
    }

    /// `ai_do_cloak_stuff`: the robots learn where the player really is.
    pub(crate) fn ai_do_cloak_stuff(&mut self) {
        let p = self.player_object().pos;
        for c in self.robots.cloak.iter_mut() {
            c.last_position = p;
            c.last_time = self.time;
        }
    }

    /// `set_player_awareness_all`: this tick's events spread up to four segments
    /// away (a robot hit becomes "something was hit" beyond its own segment) and wake
    /// the robots there.
    fn process_awareness(&mut self) {
        let n = self.weapons.awareness.len();
        if n == 0 {
            return;
        }
        for k in 0..n {
            let ev = self.weapons.awareness[k];
            if matches!(ev.level, 2..=4) {
                self.ai_do_cloak_stuff();
            }
            if (self.rand() * (i32::from(ev.level) + 4)) >> 15 > 4 {
                self.robots.agitation = (self.robots.agitation + 1).min(OVERALL_AGITATION_MAX);
            }
            // Breadth-first to depth 4 (`pae_aux`).
            let r = &mut self.robots;
            r.flood.clear();
            let s0 = usize::from(ev.segment);
            if s0 >= r.new_awareness.len() {
                continue;
            }
            r.flood_gen = r.flood_gen.wrapping_add(1);
            if r.flood_gen == 0 {
                r.flood_mark.iter_mut().for_each(|m| *m = 0);
                r.flood_gen = 1;
            }
            r.flood_mark[s0] = r.flood_gen;
            r.flood.push((ev.segment, 0));
            let mut head = 0;
            while head < r.flood.len() {
                let (s, depth) = r.flood[head];
                head += 1;
                let level = if depth == 0 || ev.level != 4 { ev.level } else { 3 };
                let s = usize::from(s);
                if r.new_awareness[s] == 0 {
                    r.touched.push(s as u16);
                }
                if r.new_awareness[s] < level {
                    r.new_awareness[s] = level;
                }
                if depth < 4 {
                    for side in &self.mine.segs[s].sides {
                        if let Some(c) = side.child {
                            if r.flood_mark[usize::from(c)] != r.flood_gen && r.flood.len() < r.flood.capacity() {
                                r.flood_mark[usize::from(c)] = r.flood_gen;
                                r.flood.push((c, depth + 1));
                            }
                        }
                    }
                }
            }
        }
        for k in 0..self.objects.live.len() {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id) else { continue };
            if o.kind != obj_type::ROBOT {
                continue;
            }
            let lvl = self.robots.new_awareness.get(usize::from(o.segment)).copied().unwrap_or(0);
            let st = &mut self.robots.ai[usize::from(id.0)];
            if st.active && lvl > st.awareness {
                st.awareness = lvl;
                st.awareness_time = AWARENESS_TIME;
            }
        }
        let r = &mut self.robots;
        for &s in &r.touched {
            r.new_awareness[usize::from(s)] = 0;
        }
        r.touched.clear();
    }

    /// `set_robot_location_info`: robots near the middle of the player's view when
    /// the player fires learn of the shot (they may dodge it).
    fn mark_danger_lasers(&mut self) {
        let Some(shot) = self.weapons.player_fired.take() else { return };
        let Some(sig) = self.objects.get(shot).map(|o| o.signature) else { return };
        let p = *self.player_object();
        for k in 0..self.objects.live.len() {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id) else { continue };
            if o.kind != obj_type::ROBOT {
                continue;
            }
            let v = p.orient.transform(o.pos - p.pos);
            if v.z > 0.0 && v.x.abs() < 4.0 && v.y.abs() < 4.0 {
                self.robots.ai[usize::from(id.0)].danger_laser = Some((shot, sig));
            }
        }
    }

    /// Per tick robot update (`do_ai_frame_all` + `do_ai_frame` for each robot).
    pub(crate) fn robots_update(&mut self) {
        if !self.robots.boss.ready {
            self.boss_init();
        }
        if !self.robots.enabled {
            self.weapons.awareness.clear();
            self.weapons.player_fired = None;
            return;
        }
        self.process_awareness();
        self.weapons.awareness.clear();
        self.mark_danger_lasers();
        self.robots.stats.processed = 0;
        self.robots.stats.awake = 0;
        for k in 0..self.objects.live.len() {
            let id = self.objects.live[k];
            let i = usize::from(id.0);
            let Some(o) = self.objects.get(id) else { continue };
            let robot = o.kind == obj_type::ROBOT;
            if !robot || self.robots.sig[i] != o.signature {
                // The slot holds something else now: free the old robot's path.
                if self.robots.ai[i].active {
                    let mut st = self.robots.ai[i];
                    self.robots.paths.release(&mut st);
                    st.active = false;
                    self.robots.ai[i] = st;
                }
                continue;
            }
            if o.is_dead() || o.flags & object_flags::EXPLODING != 0 || !self.robots.ai[i].active {
                continue;
            }
            if self.robots.ai[i].awake() {
                self.robots.stats.awake += 1;
            }
            if self.tick < AI_FT && (u64::from(id.0) + self.ticks) & 1 != 0 {
                continue; // this robot thinks on the other ticks (`AI_FT`)
            }
            let mut st = self.robots.ai[i];
            self.do_ai_frame(id, &mut st);
            self.robots.ai[i] = st;
        }
        let s = &mut self.robots.stats;
        s.awake_max = s.awake_max.max(s.awake);
    }

    // ---------------------------------------------------------------- helpers

    /// `ai_turn_towards_vector`: swing the nose towards `goal` (unit) so a full turn
    /// takes `rate` seconds.
    pub(crate) fn ai_turn_towards_vector(&mut self, id: ObjId, goal: Vec3, rate: f32) {
        let Some(o) = self.objects.get_mut(id) else { return };
        if goal.len_sq() < 1.0e-6 {
            return;
        }
        if o.id == 14 {
            // The baby spider turns with physics.
            collide::physics_turn_towards_vector(o, goal, rate);
            return;
        }
        let mut f = goal;
        if goal.dot(o.orient.f) < 1.0 - AI_FT * 0.5 {
            let scale = if rate > 0.0 { AI_FT / rate } else { 1.0 };
            let nf = goal * scale + o.orient.f;
            f = if nf.len_sq() < 1.0 / 65536.0 { goal } else { nf.normalized() };
        }
        // `vm_vector_2_matrix` with the old right vector as the hint.
        let u = f.cross(o.orient.r).normalized();
        if u.len_sq() < 0.5 {
            o.orient = ascent_render::math::Mat3::look_along(f, o.orient.u);
            return;
        }
        let r = u.cross(f);
        o.orient = ascent_render::math::Mat3 { r, u, f };
    }

    /// `ai_turn_randomly`.
    fn ai_turn_randomly(&mut self, id: ObjId, vec_to_player: Vec3, rate: f32, previous_visibility: u8) {
        if previous_visibility != 0 && self.rand() > 0x7400 {
            self.ai_turn_towards_vector(id, vec_to_player, rate);
            return;
        }
        let Some(o) = self.objects.get_mut(id) else { return };
        let mut c = o.phys.rotvel;
        c.y += 1.0 / 64.0;
        c.x += c.y * (1.0 / 6.0);
        c.y += c.z * 0.25;
        c.z += c.x * 0.1;
        for v in [&mut c.x, &mut c.y, &mut c.z] {
            if v.abs() > 1.0 / 8.0 {
                *v *= 0.25;
            }
        }
        o.phys.rotvel = c;
    }

    /// `set_next_fire_time`: rapid-fire bursts, then the full wait.
    fn set_next_fire_time(&self, st: &mut AiState, r: &crate::tables::RobotInfo) {
        let d = usize::from(self.difficulty.min(4));
        st.rapidfire_count += 1;
        if st.rapidfire_count < r.rapidfire_count[d] {
            st.next_fire = (r.firing_wait[d] * 0.5).min(1.0 / 8.0);
        } else {
            st.rapidfire_count = 0;
            st.next_fire = r.firing_wait[d];
        }
    }

    /// Where the robots think the player is (`Believed_player_pos`).
    pub(crate) fn believed_player_pos(&self, id: ObjId) -> Vec3 {
        if self.player.cloak > 0.0 {
            self.robots.cloak[usize::from(id.0) & (MAX_AI_CLOAK_INFO - 1)].last_position
        } else {
            self.player_object().pos
        }
    }

    /// `player_is_visible_from_object`: 0 blocked, 1 in sight, 2 in the field of view.
    pub(crate) fn player_visible_from(&mut self, id: ObjId, pos: &mut Vec3, fov: f32, vec_to_player: Vec3) -> u8 {
        let Some(o) = self.objects.get(id).copied() else { return 0 };
        let start = if *pos != o.pos {
            match self.find_point_seg(*pos, usize::from(o.segment)) {
                Some(s) => s,
                None => {
                    *pos = o.pos;
                    self.move_towards_segment_center(id);
                    usize::from(o.segment)
                }
            }
        } else {
            usize::from(o.segment)
        };
        let target = self.believed_player_pos(id);
        if !self.ray_clear(start, *pos, target) {
            return 0;
        }
        let o = self.objects.get(id).copied().unwrap_or(o);
        if vec_to_player.dot(o.orient.f) > fov - self.robots.agitation as f32 * (512.0 / 65536.0) {
            2
        } else {
            1
        }
    }

    /// `compute_vis_and_vec`: the player's direction and visibility, once per frame,
    /// with the robot's see / attack sounds.
    fn compute_vis(&mut self, id: ObjId, st: &mut AiState, v: &mut Vis) {
        if v.done {
            return;
        }
        let t0 = self.prof_start();
        self.compute_vis_inner(id, st, v);
        self.prof_stop(crate::game::prof::VIS, t0);
    }

    fn compute_vis_inner(&mut self, id: ObjId, st: &mut AiState, v: &mut Vis) {

        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let d = usize::from(self.difficulty.min(4));
        let fov = r.field_of_view[d];
        if self.player.cloak > 0.0 {
            let ci = usize::from(id.0) % MAX_AI_CLOAK_INFO;
            let dt = self.time - self.robots.cloak[ci].last_time;
            if dt > 2.0 {
                self.robots.cloak[ci].last_time = self.time;
                let rv = self.random_vector();
                self.robots.cloak[ci].last_position = self.robots.cloak[ci].last_position + rv * (8.0 * dt);
            }
            let to = self.robots.cloak[ci].last_position - v.pos;
            let dist = to.len();
            v.vec_to_player = to.normalized();
            let mut pos = v.pos;
            v.visibility = self.player_visible_from(id, &mut pos, fov, v.vec_to_player);
            v.pos = pos;
            if st.next_misc_sound_time < self.time && st.next_fire < 1.0 && dist < 20.0 {
                st.next_misc_sound_time = self.time + (self.rand() as f32 + 65536.0) * f32::from(7 - self.difficulty.min(4)) / 65536.0;
                self.push_event(Event::Sound { id: i16::from(r.see_sound), pos: Some(v.pos), volume: 1.0 });
            }
        } else {
            let to = self.player_object().pos - v.pos;
            v.vec_to_player = if to.len_sq() > 1e-8 { to.normalized() } else { Vec3 { x: 1.0, y: 0.0, z: 0.0 } };
            let mut pos = v.pos;
            v.visibility = self.player_visible_from(id, &mut pos, fov, v.vec_to_player);
            v.pos = pos;
            if v.visibility == 2 && st.previous_visibility != 2 && (st.goal_state == ais::REST || st.current_state == ais::REST) {
                st.goal_state = ais::FIRE;
                st.current_state = ais::FIRE;
            }
            if !self.player_exploded() && st.previous_visibility != v.visibility && v.visibility == 2 {
                if st.previous_visibility == 0 {
                    if st.time_player_seen + 0.5 < self.time {
                        self.push_event(Event::Sound { id: i16::from(r.see_sound), pos: Some(v.pos), volume: 1.0 });
                        st.time_player_sound_attacked = self.time;
                        st.next_misc_sound_time = self.time + 1.0 + self.rand() as f32 * 4.0 / 65536.0;
                    }
                } else if st.time_player_sound_attacked + 0.25 < self.time {
                    self.push_event(Event::Sound { id: i16::from(r.attack_sound), pos: Some(v.pos), volume: 1.0 });
                    st.time_player_sound_attacked = self.time;
                }
            }
            if v.visibility == 2 && st.next_misc_sound_time < self.time {
                st.next_misc_sound_time = self.time + (self.rand() as f32 + 65536.0) * f32::from(7 - self.difficulty.min(4)) / (2.0 * 65536.0);
                self.push_event(Event::Sound { id: i16::from(r.attack_sound), pos: Some(v.pos), volume: 1.0 });
            }
            st.previous_visibility = v.visibility;
        }
        v.done = true;
        if v.visibility != 0 {
            st.time_player_seen = self.time;
        }
    }

    /// `ai_fire_laser_at_player`.
    fn ai_fire_at_player(&mut self, id: ObjId, st: &mut AiState, fire_point: Vec3) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        if self.player_exploded() || !self.robots.firing {
            return;
        }
        if self.player.cloak > 0.0 {
            let ct = self.robots.cloak[usize::from(id.0) % MAX_AI_CLOAK_INFO].last_time;
            if self.time - ct > CLOAK_TIME_MAX / 4.0 && self.rand() as f32 > (self.time - ct) / CLOAK_TIME_MAX * 65536.0 * 0.5 {
                self.set_next_fire_time(st, &r);
                return;
            }
        }
        // Aim at where the player is believed to be, worse on easier levels.
        let spread = f32::from(crate::game::NDL - self.difficulty.min(4) - 1) * 4.0 / 65536.0;
        let b = self.believed_player_pos(id);
        let aim = Vec3 {
            x: b.x + (self.rand() - 16384) as f32 * spread,
            y: b.y + (self.rand() - 16384) as f32 * spread,
            z: b.z + (self.rand() - 16384) as f32 * spread,
        };
        let _ = self.rand(); // Descent draws one more for its (dead) lead-the-target branch
        let dir = (aim - fire_point).normalized();
        let Ok(weapon) = u8::try_from(r.weapon_type) else { return };
        if let Some(w) = self.fire_weapon_easy(id, weapon, fire_point, dir, true) {
            self.robots.stats.shots += 1;
            if self.tables.weapon(weapon).is_some_and(|wi| wi.homing) {
                let goal = self.find_homing_object(w);
                let a = self.weapons.aux_mut(w);
                a.track = goal.map(|g| g.0);
                a.track_sig = goal.map_or(0, |g| g.1);
            }
        }
        if r.boss != 0 {
            self.boss_fired(id);
        }
        self.push_awareness(PA_NEARBY_ROBOT_FIRED, o.segment, o.pos);
        if (self.rand() * (i32::from(PA_NEARBY_ROBOT_FIRED) + 4)) >> 15 > 4 {
            self.robots.agitation = (self.robots.agitation + 1).min(OVERALL_AGITATION_MAX);
        }
        self.set_next_fire_time(st, &r);
    }

    // ---------------------------------------------------------------- movement

    fn clamp_speed(&mut self, id: ObjId, max_speed: f32) {
        if let Some(o) = self.objects.get_mut(id) {
            if o.phys.velocity.len() > max_speed {
                o.phys.velocity = o.phys.velocity * 0.75;
            }
        }
    }

    /// `move_towards_vector`.
    fn move_towards_vector(&mut self, id: ObjId, goal: Vec3) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let d = self.difficulty.min(4);
        let v = o.phys.velocity;
        let vn = v.normalized();
        let nv = if vn.dot(o.orient.f) < 0.75 {
            v * 0.5 + goal * (AI_FT * 32.0)
        } else {
            v + goal * (AI_FT * 64.0 * f32::from(d + 5) * 0.25)
        };
        if let Some(ob) = self.objects.get_mut(id) {
            ob.phys.velocity = nv;
        }
        let mut max = r.max_speed[usize::from(d)];
        if r.attack_type == 1 {
            max *= 2.0;
        }
        self.clamp_speed(id, max);
    }

    /// `move_around_player`: circle (evade) the player; `fast` > 0 is an evasion of
    /// that strength, -1 a plain circling, 0 nothing.
    fn move_around_player(&mut self, id: ObjId, vec_to_player: Vec3, fast: i32) {
        if fast == 0 {
            return;
        }
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let d = usize::from(self.difficulty.min(4));
        // Descent picks one of four directions from the frame count, slowly varying
        // with the object number; at 30 AI frames a second: dir_change 48 << 3, shift
        // 4 + 3.
        let objnum = u64::from(id.0);
        let (dir_change, count) = (48u64 << 3, 3u64);
        let frame = (self.ticks * self.per_tick60()) >> 1;
        let dir = ((frame + (count + 1) * (objnum * 13)) & dir_change) >> (4 + count);
        let s = AI_FT * 32.0;
        let v = vec_to_player;
        let mut e = match dir {
            0 => Vec3 { x: v.z, y: v.y, z: -v.x },
            1 => Vec3 { x: -v.z, y: v.y, z: v.x },
            2 => Vec3 { x: -v.y, y: v.x, z: v.z },
            _ => Vec3 { x: v.y, y: -v.x, z: v.z },
        } * s;
        if fast > 0 && vec_to_player.dot(o.orient.f) > r.field_of_view[d] && self.player.cloak <= 0.0 {
            let ds = if r.strength > 0.0 { (o.shields / r.strength).clamp(0.0, 1.0) } else { 0.0 };
            e = e * (fast as f32 + ds);
        }
        if let Some(ob) = self.objects.get_mut(id) {
            ob.phys.velocity = ob.phys.velocity + e;
        }
        self.clamp_speed(id, r.max_speed[d]);
    }

    /// `move_away_from_player`.
    fn move_away_from_player(&mut self, id: ObjId, vec_to_player: Vec3, attack_type: u8) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let mut v = o.phys.velocity - vec_to_player * (AI_FT * 16.0);
        if attack_type != 0 {
            let objnum = u64::from(id.0);
            let k = (objnum ^ ((((self.ticks * self.per_tick60()) >> 1) + 3 * objnum) >> 5)) & 3;
            let s = AI_FT * 32.0;
            v = v + match k {
                0 => o.orient.u * s,
                1 => o.orient.u * -s,
                2 => o.orient.r * s,
                _ => o.orient.r * -s,
            };
        }
        if let Some(ob) = self.objects.get_mut(id) {
            ob.phys.velocity = v;
        }
        self.clamp_speed(id, r.max_speed[usize::from(self.difficulty.min(4))]);
    }

    /// `ai_move_relative_to_player`: dodge a shot heading this way, else keep the
    /// robot's distance (claw robots charge, then back off).
    fn ai_move_relative_to_player(&mut self, id: ObjId, st: &mut AiState, dist_to_player: f32, vec_to_player: Vec3, circle_distance: f32, evade_only: bool) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let d = usize::from(self.difficulty.min(4));
        if let Some((l, sig)) = st.danger_laser {
            if let Some(lo) = self.objects.get(l).copied().filter(|lo| lo.kind == obj_type::WEAPON && lo.signature == sig) {
                let to_laser = lo.pos - o.pos;
                let dist = to_laser.len();
                let to_laser = to_laser.normalized();
                if to_laser.dot(o.orient.f) > r.field_of_view[d] {
                    let lf = if matches!(lo.render, crate::object::Render::Model { .. }) { lo.orient.f } else { lo.phys.velocity.normalized() };
                    let laser_to_robot = (o.pos - lo.pos).normalized();
                    if lf.dot(laser_to_robot) > 7.0 / 8.0 && dist < 80.0 {
                        self.move_around_player(id, vec_to_player, i32::from(r.evade_speed[d]));
                    }
                }
                return;
            }
        }
        if r.attack_type == 0 && evade_only {
            return;
        }
        st.danger_laser = None;
        if r.attack_type == 1 {
            if (st.next_fire > r.firing_wait[d] * 0.25 && dist_to_player < 30.0) || self.player.dead {
                if self.rand() < 8192 {
                    self.move_around_player(id, vec_to_player, -1);
                } else {
                    self.move_away_from_player(id, vec_to_player, 1);
                }
            } else {
                self.move_towards_vector(id, vec_to_player);
            }
        } else if dist_to_player < circle_distance {
            self.move_away_from_player(id, vec_to_player, 0);
        } else if dist_to_player < circle_distance * 2.0 {
            self.move_around_player(id, vec_to_player, -1);
        } else {
            self.move_towards_vector(id, vec_to_player);
        }
    }

    /// `do_firing_stuff`: lined up -> fire, roughly facing -> lock on.
    fn do_firing_stuff(&mut self, id: ObjId, st: &mut AiState, visibility: u8, vec_to_player: Vec3) {
        if visibility == 0 {
            return;
        }
        let Some(o) = self.objects.get(id) else { return };
        let dot = o.orient.f.dot(vec_to_player);
        if dot >= 7.0 / 8.0 || self.player.cloak > 0.0 {
            if matches!(st.goal_state, ais::NONE | ais::REST | ais::SRCH | ais::LOCK) {
                st.goal_state = ais::FIRE;
                if st.awareness <= PA_NEARBY_ROBOT_FIRED {
                    st.awareness = PA_NEARBY_ROBOT_FIRED;
                    st.awareness_time = AWARENESS_TIME;
                }
            }
        } else if dot >= 0.5 && matches!(st.goal_state, ais::NONE | ais::REST | ais::SRCH) {
            st.goal_state = ais::LOCK;
        }
    }

    /// `ai_do_actual_firing_stuff`.
    #[allow(clippy::too_many_arguments)]
    fn ai_do_actual_firing(&mut self, id: ObjId, st: &mut AiState, vec_to_player: Vec3, dist_to_player: f32, gun_point: Option<Vec3>, visibility: u8, animates: bool, hit_dist: f32) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let n_guns = r.n_guns.max(1);
        if visibility == 2 {
            if !animates || st.next_fire <= 0.0 {
                if o.orient.f.dot(vec_to_player) >= 7.0 / 8.0 {
                    if st.current_gun < r.n_guns {
                        if r.attack_type == 1 {
                            let p = *self.player_object();
                            if !self.player_exploded() && dist_to_player < o.size + p.size + 2.0 {
                                self.robots.ai[usize::from(id.0)] = *st;
                                self.robot_touched_player(id);
                                *st = self.robots.ai[usize::from(id.0)];
                            } else {
                                return;
                            }
                        } else if let Some(gp) = gun_point {
                            self.ai_fire_at_player(id, st, gp);
                        }
                        if !matches!(st.behavior, aib::RUN_FROM | aib::STILL | aib::FOLLOW_PATH) && matches!(st.mode, aim::FOLLOW_PATH | aim::STILL) {
                            st.mode = aim::CHASE_OBJECT;
                        }
                    }
                    st.goal_state = ais::RECO;
                    st.gun_goal_state[usize::from(st.current_gun).min(MAX_GUNS)] = ais::RECO;
                    st.current_gun = (st.current_gun + 1) % n_guns;
                }
            }
        } else if u8::try_from(r.weapon_type).ok().and_then(|w| self.tables.weapon(w)).is_some_and(|w| w.homing) {
            // Homing weapons are fired even without a clear view.
            if (!animates || st.achieved_state[usize::from(st.current_gun).min(MAX_GUNS)] == ais::FIRE) && st.next_fire <= 0.0 && hit_dist > 40.0 {
                if let Some(gp) = gun_point {
                    self.ai_fire_at_player(id, st, gp);
                }
                st.goal_state = ais::RECO;
                st.gun_goal_state[usize::from(st.current_gun).min(MAX_GUNS)] = ais::RECO;
            }
            st.current_gun = (st.current_gun + 1) % n_guns;
        }
    }

    // ---------------------------------------------------------------- the frame

    /// `do_ai_frame` for one robot.
    fn do_ai_frame(&mut self, id: ObjId, st: &mut AiState) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let d = usize::from(self.difficulty.min(4));
        if st.skip_ai_count > 0 {
            st.skip_ai_count -= 1;
            return;
        }
        if st.goal_state == ais::FLIN && st.next_fire < 0.0 {
            st.goal_state = ais::FIRE;
        }
        let obj_ref = u64::from(id.0) ^ self.ticks;
        if st.next_fire > -8.0 {
            st.next_fire -= AI_FT;
        }
        if st.time_since_processed < 256.0 {
            st.time_since_processed += AI_FT;
        }
        // Robots cloaked except when firing: cloaked as the next shot nears.
        if r.cloak_type == boss::CLOAKED_EXCEPT_FIRING {
            st.cloaked = st.next_fire < 0.5;
        }
        let previous_visibility = st.previous_visibility;
        let believed = self.believed_player_pos(id);
        let mut dist_to_player = (believed - o.pos).len();
        let mut gun_point = None;
        let mut vis = Vis { pos: o.pos, vec_to_player: Vec3::ZERO, visibility: 0, done: false };
        // Agitated robots go looking for the player.
        if st.behavior != aib::RUN_FROM && st.behavior != aib::STILL && self.robots.agitation > 70 && dist_to_player < 200.0 && (self.rand() as f32) < AI_FT * 65536.0 * 0.25 && self.rand() * (self.robots.agitation - 40) > 5 * 65536 {
            let len = 4 + (self.robots.agitation / 8) as usize + d;
            self.create_path_to_player(id, st, len, true);
            return;
        }
        // Stuck against walls (`retry_count`): find another way.
        if st.retry_count > 0 {
            st.consecutive_retries = st.consecutive_retries.saturating_add(st.retry_count);
            st.retry_count = 0;
            if st.consecutive_retries > 3 {
                match st.mode {
                    aim::CHASE_OBJECT => {
                        let len = 4 + (self.robots.agitation / 8) as usize + d;
                        self.create_path_to_player(id, st, len, true);
                    }
                    aim::STILL => {
                        if !matches!(st.behavior, aib::STILL | aib::STATION) {
                            self.attempt_to_resume_path(id, st);
                        }
                    }
                    aim::FOLLOW_PATH => self.attempt_to_resume_path(id, st),
                    aim::RUN_FROM_OBJECT => {
                        self.move_towards_segment_center(id);
                        if let Some(ob) = self.objects.get_mut(id) {
                            ob.phys.velocity = Vec3::ZERO;
                        }
                        self.create_n_segment_path(id, st, 5, None);
                        st.mode = aim::RUN_FROM_OBJECT;
                    }
                    aim::HIDE => {
                        self.move_towards_segment_center(id);
                        if let Some(ob) = self.objects.get_mut(id) {
                            ob.phys.velocity = Vec3::ZERO;
                        }
                        if self.robots.agitation > 50 - d as i32 * 4 {
                            let len = 4 + (self.robots.agitation / 8) as usize;
                            self.create_path_to_player(id, st, len, true);
                        } else {
                            self.create_n_segment_path(id, st, 5, None);
                        }
                    }
                    aim::OPEN_DOOR => self.create_n_segment_path(id, st, 5, None),
                    _ => {}
                }
                st.consecutive_retries = 0;
            }
        } else {
            st.consecutive_retries /= 2;
        }
        // Awareness fades a level every two seconds.
        if st.awareness > 0 {
            if st.awareness_time > 0.0 {
                st.awareness_time -= AI_FT;
                if st.awareness_time <= 0.0 {
                    st.awareness_time = 2.0;
                    st.awareness -= 1;
                }
            } else {
                st.awareness -= 1;
                st.awareness_time = 2.0;
            }
        } else {
            st.goal_state = ais::REST;
        }
        // The player died: sometimes go and have a look.
        if self.player.dead && st.awareness == 0 && dist_to_player < 200.0 && (self.rand() as f32) < AI_FT * 65536.0 / 8.0 && st.behavior != aib::STILL && st.behavior != aib::RUN_FROM {
            if !(st.mode == aim::FOLLOW_PATH && st.cur_path_index < st.path_length as i16 - 1) {
                if dist_to_player < 30.0 {
                    self.create_n_segment_path(id, st, 5, None);
                } else {
                    self.create_path_to_player(id, st, 20, true);
                }
            }
        }
        if (st.awareness == PA_WEAPON_ROBOT_COLLISION || st.awareness >= PA_PLAYER_COLLISION) && !matches!(st.behavior, aib::STILL | aib::FOLLOW_PATH | aib::RUN_FROM) && o.id != ROBOT_BRAIN {
            st.mode = aim::CHASE_OBJECT;
        }
        if st.goal_state == ais::FLIN && st.current_state == ais::FLIN {
            st.goal_state = ais::LOCK;
        }
        // Joint animation (close robots only).
        let n_models = r.model.and_then(|m| self.tables.model_submodels.get(usize::from(m))).map_or(0, |s| s.len());
        let animates = if dist_to_player < 100.0 {
            let t0 = self.prof_start();
            let a = self.robot_set_anim_goals(id, st);
            if a {
                anim::step_joints(&mut self.robots.joints[usize::from(id.0)], n_models);
            }
            self.prof_stop(crate::game::prof::ANIM, t0);
            a
        } else {
            st.current_state = st.goal_state;
            false
        };
        if r.boss != 0 {
            // Bosses don't flinch; they cloak, teleport, gate robots in and die slowly.
            if st.goal_state == ais::FLIN {
                st.goal_state = ais::FIRE;
            }
            if st.current_state == ais::FLIN {
                st.current_state = ais::FIRE;
            }
            let (mut dtp, mut pv) = (dist_to_player, 0);
            if r.boss == 2 {
                if st.next_fire <= 0.0 && dist_to_player < 200.0 && r.n_guns > 0 && r.attack_type == 0 {
                    let angles = self.robots.joints[usize::from(id.0)].anim_angles;
                    let gp = anim::gun_point(self, o.pos, &o.orient, o.id, usize::from(st.current_gun), &angles);
                    gun_point = Some(gp);
                    vis.pos = gp;
                }
                self.compute_vis(id, st, &mut vis);
                pv = vis.visibility;
                // A cloaked player's believed position would make it gate wrongly.
                if self.player.cloak > 0.0 {
                    pv = 0;
                    dtp = (self.player_object().pos - o.pos).len();
                }
            }
            let teleports = self.robots.boss.teleports;
            self.boss_frame(id, st, r.boss, dtp, pv);
            if self.robots.boss.teleports != teleports {
                return; // somewhere else now: carry on next frame
            }
        }
        // Time slicing: far robots think less often, unless hit.
        if st.awareness < PA_WEAPON_ROBOT_COLLISION - 1 {
            if dist_to_player > 250.0 && st.time_since_processed <= 2.0 {
                return;
            } else if !(st.behavior == aib::STATION && st.mode == aim::FOLLOW_PATH && st.hide_segment != o.segment as i16) {
                if (dist_to_player > 150.0 && st.time_since_processed <= 1.0) || (dist_to_player > 100.0 && st.time_since_processed <= 0.5) {
                    return;
                }
            }
        }
        st.time_since_processed = -(f32::from((id.0 & 3) as u8) * AI_FT) * 0.5;
        // The gun point (it is where the robot looks from) only once the robot thinks
        // this frame; Descent computes it first, but nothing before here uses it.
        if gun_point.is_none() && st.next_fire <= 0.0 && dist_to_player < 200.0 && r.n_guns > 0 && r.attack_type == 0 {
            let angles = self.robots.joints[usize::from(id.0)].anim_angles;
            let gp = anim::gun_point(self, o.pos, &o.orient, o.id, usize::from(st.current_gun), &angles);
            gun_point = Some(gp);
            vis.pos = gp;
        }
        self.robots.stats.processed += 1;
        let p_size = self.player_object().size;
        // The brain runs from the player and opens doors.
        if o.id == ROBOT_BRAIN {
            if self.player_object().segment == o.segment {
                self.compute_vis(id, st, &mut vis);
                self.move_away_from_player(id, vis.vec_to_player, 0);
            } else if st.mode != aim::STILL {
                if st.mode != aim::FOLLOW_PATH {
                    self.create_n_segment_path(id, st, 8 + d, None);
                }
            } else {
                self.compute_vis(id, st, &mut vis);
                if vis.visibility != 0 {
                    self.create_n_segment_path(id, st, 8 + d, None);
                }
            }
        }
        let turn_time = r.turn_time[d];
        match st.mode {
            aim::CHASE_OBJECT => {
                let mut circle = r.circle_distance[d] + p_size;
                if r.attack_type != 1 {
                    circle += f32::from((id.0 & 0xf) as u8) * 0.5;
                }
                self.compute_vis(id, st, &mut vis);
                if vis.visibility < 2 && previous_visibility == 2 {
                    self.create_path_to_player(id, st, 8, true);
                } else if vis.visibility == 0 && dist_to_player > 80.0 {
                    if st.behavior == aib::STATION {
                        st.goal_segment = st.hide_segment;
                        self.create_path_to_station(id, st, 15);
                    } else {
                        self.create_n_segment_path(id, st, 5, None);
                    }
                    return self.ai_frame_end(id, st, &mut vis, dist_to_player, gun_point, animates, previous_visibility, obj_ref);
                }
                if st.current_state == ais::REST && st.goal_state == ais::REST && vis.visibility != 0 && (self.rand() as f32) < AI_FT * 65536.0 * f32::from(vis.visibility) && dist_to_player * 256.0 < (self.rand() * i32::from(vis.visibility)) as f32 {
                    st.goal_state = ais::SRCH;
                    st.current_state = ais::SRCH;
                }
                if self.time - st.time_player_seen > CHASE_TIME_LENGTH {
                    self.create_path_to_player(id, st, 10, true);
                } else if st.current_state != ais::REST && st.goal_state != ais::REST {
                    self.ai_move_relative_to_player(id, st, dist_to_player, vis.vec_to_player, circle, false);
                    if obj_ref & 1 != 0 && matches!(st.goal_state, ais::SRCH | ais::LOCK) {
                        if vis.visibility != 0 {
                            self.ai_turn_towards_vector(id, vis.vec_to_player, turn_time);
                        } else {
                            self.ai_turn_randomly(id, vis.vec_to_player, turn_time, previous_visibility);
                        }
                    }
                    self.do_firing_stuff(id, st, vis.visibility, vis.vec_to_player);
                }
            }
            aim::RUN_FROM_OBJECT => {
                self.compute_vis(id, st, &mut vis);
                if vis.visibility != 0 && st.awareness == 0 {
                    st.awareness = PA_WEAPON_ROBOT_COLLISION;
                }
                self.ai_follow_path(id, st, vis.visibility);
                if st.goal_state != ais::FLIN || st.current_state == ais::FLIN {
                    st.goal_state = ais::LOCK;
                }
                if st.next_fire <= 0.0 && vis.visibility != 0 {
                    let o = self.objects.get(id).copied().unwrap_or(o);
                    let back = -o.orient.f;
                    self.fire_weapon_easy(id, PROXIMITY_ID, o.pos + back, back, true);
                    st.next_fire = 5.0;
                }
            }
            aim::FOLLOW_PATH => {
                self.compute_vis(id, st, &mut vis);
                self.ai_follow_path(id, st, vis.visibility);
                if st.goal_state != ais::FLIN || st.current_state == ais::FLIN {
                    st.goal_state = ais::LOCK;
                }
                if st.behavior != aib::FOLLOW_PATH && st.behavior != aib::RUN_FROM {
                    self.do_firing_stuff(id, st, vis.visibility, vis.vec_to_player);
                }
                if vis.visibility == 2 && st.behavior != aib::FOLLOW_PATH && st.behavior != aib::RUN_FROM && o.id != ROBOT_BRAIN {
                    if r.attack_type == 0 {
                        st.mode = aim::CHASE_OBJECT;
                    }
                } else if vis.visibility == 0 && st.behavior == aib::NORMAL && st.mode == aim::FOLLOW_PATH {
                    st.mode = aim::STILL;
                    self.robots.paths.release(st);
                }
            }
            aim::HIDE => {
                self.compute_vis(id, st, &mut vis);
                self.ai_follow_path(id, st, vis.visibility);
                if st.goal_state != ais::FLIN || st.current_state == ais::FLIN {
                    st.goal_state = ais::LOCK;
                }
            }
            aim::STILL => {
                if dist_to_player < 120.0 + d as f32 * 20.0 || st.awareness >= PA_WEAPON_ROBOT_COLLISION - 1 {
                    self.compute_vis(id, st, &mut vis);
                    if vis.visibility != 0 || previous_visibility != 0 || self.rand() > 0x4000 {
                        self.ai_turn_towards_vector(id, vis.vec_to_player, turn_time);
                    }
                    self.do_firing_stuff(id, st, vis.visibility, vis.vec_to_player);
                    if vis.visibility != 0 {
                        if r.attack_type == 1 {
                            st.behavior = aib::NORMAL;
                            self.ai_move_relative_to_player(id, st, dist_to_player, vis.vec_to_player, 0.0, false);
                        } else {
                            self.ai_move_relative_to_player(id, st, dist_to_player, vis.vec_to_player, 0.0, true);
                        }
                    } else if o.segment as i16 != st.hide_segment && dist_to_player > 80.0 && st.behavior == aib::STATION {
                        st.goal_segment = st.hide_segment;
                        self.create_path_to_station(id, st, 15);
                    }
                }
            }
            aim::OPEN_DOOR => {}
            _ => st.mode = aim::CHASE_OBJECT,
        }
        dist_to_player = dist_to_player.max(0.0);
        self.ai_frame_end(id, st, &mut vis, dist_to_player, gun_point, animates, previous_visibility, obj_ref);
    }

    /// The tail of `do_ai_frame`: awareness -> state transition, then the state's
    /// turning and firing.
    #[allow(clippy::too_many_arguments)]
    fn ai_frame_end(&mut self, id: ObjId, st: &mut AiState, vis: &mut Vis, dist_to_player: f32, gun_point: Option<Vec3>, animates: bool, previous_visibility: u8, obj_ref: u64) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let turn_time = r.turn_time[usize::from(self.difficulty.min(4))];
        self.compute_vis(id, st, vis);
        if vis.visibility == 2 && st.awareness == 0 {
            st.awareness = PA_PLAYER_COLLISION;
        }
        if !animates {
            st.current_state = st.goal_state;
        }
        if st.awareness > 0 {
            let ev = usize::from(st.awareness.min(4) - 1);
            let mut ng = TRANSITION[ev][usize::from(st.current_state.min(6))][usize::from(st.goal_state.min(6))];
            if st.awareness == PA_WEAPON_ROBOT_COLLISION {
                st.awareness -= 1;
                st.awareness_time = 3.0;
            }
            if ng == ais::ERR {
                ng = ais::REST;
            }
            if st.current_state == ais::NONE {
                st.current_state = ais::REST;
            }
            st.goal_state = ng;
        }
        if st.goal_state == ais::FIRE {
            for g in 0..usize::from(r.n_guns).min(MAX_GUNS) {
                st.gun_goal_state[g] = ais::FIRE;
            }
        }
        if st.next_fire < 0.0 && st.goal_state == ais::FIRE {
            st.current_state = ais::FIRE;
        }
        // How far the view reaches, for homing robots firing blind.
        let hit_dist = 1000.0;
        if st.goal_state != ais::FLIN && o.id != ROBOT_BRAIN {
            match st.current_state {
                ais::NONE => {
                    if o.orient.f.dot(vis.vec_to_player) >= 0.5 && st.goal_state == ais::REST {
                        st.goal_state = ais::SRCH;
                    }
                }
                ais::REST => {
                    if st.goal_state == ais::REST && st.next_fire <= 0.0 && vis.visibility != 0 {
                        st.goal_state = ais::FIRE;
                    }
                }
                ais::SRCH | ais::LOCK => {
                    if vis.visibility != 0 {
                        self.ai_turn_towards_vector(id, vis.vec_to_player, turn_time);
                    } else {
                        self.ai_turn_randomly(id, vis.vec_to_player, turn_time, previous_visibility);
                    }
                }
                ais::FIRE => {
                    if vis.visibility != 0 {
                        self.ai_turn_towards_vector(id, vis.vec_to_player, turn_time);
                    } else {
                        self.ai_turn_randomly(id, vis.vec_to_player, turn_time, previous_visibility);
                    }
                    self.ai_do_actual_firing(id, st, vis.vec_to_player, dist_to_player, gun_point, vis.visibility, animates, hit_dist);
                }
                ais::RECO => {
                    if obj_ref & 3 == 0 {
                        if vis.visibility != 0 {
                            self.ai_turn_towards_vector(id, vis.vec_to_player, turn_time);
                        } else {
                            self.ai_turn_randomly(id, vis.vec_to_player, turn_time, previous_visibility);
                        }
                    }
                }
                ais::FLIN => {}
                _ => {
                    st.goal_state = ais::REST;
                    st.current_state = ais::REST;
                }
            }
        }
        if vis.visibility == 0 && r.n_guns > 0 {
            st.current_gun = (st.current_gun + 1) % r.n_guns;
        }
    }

    /// The robot AI slot of an object (for tools and tests).
    pub fn robot_ai(&self, id: ObjId) -> Option<&AiState> {
        self.robots.ai.get(usize::from(id.0)).filter(|s| s.active)
    }

    /// A robot's current path (segment, point), for tools and tests.
    pub fn robot_path(&self, id: ObjId) -> &[(u16, Vec3)] {
        match self.robot_ai(id) {
            Some(st) => self.robots.paths.path(st),
            None => &[],
        }
    }

    /// Re-initialises a robot's AI with an editor behaviour (`aib::*`) and hide /
    /// station segment, as a level would (tools and tests).
    pub fn set_robot_behavior(&mut self, id: ObjId, behavior: u8, hide_segment: i16) {
        self.robot_spawned(id, behavior, hide_segment, false);
    }

    /// Makes a robot fully aware of the player, as if it had just been hit (tools and
    /// the automated tests' stress option).
    pub fn wake_robot(&mut self, id: ObjId) {
        if let Some(st) = self.robots.ai.get_mut(usize::from(id.0)).filter(|s| s.active) {
            st.awareness = PA_WEAPON_ROBOT_COLLISION;
            st.awareness_time = AWARENESS_TIME;
        }
    }

    /// `create_path_to_player` for one robot (tools and tests; the AI does this itself).
    pub fn robot_create_path_to_player(&mut self, id: ObjId, max_length: usize) {
        let i = usize::from(id.0);
        let mut st = self.robots.ai[i];
        self.create_path_to_player(id, &mut st, max_length, true);
        self.robots.ai[i] = st;
    }

    /// The current joint angles of a robot, for drawing it in its pose.
    pub fn robot_pose(&self, id: ObjId) -> Option<&anim::JointAngles> {
        self.robot_ai(id).map(|_| &self.robots.joints[usize::from(id.0)].anim_angles)
    }
}
