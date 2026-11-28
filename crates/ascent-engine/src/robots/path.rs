//! Robot paths through the segment graph (Descent 1 aipath.c): a breadth-first search
//! from the robot's segment (`create_path_points`), turned into a list of segment
//! centres with a point just inside each shared side (`insert_center_points`), and
//! `ai_follow_path`, which steers the robot from point to point.
//!
//! Descent keeps every robot's path in one shared array that it garbage-collects;
//! here a fixed pool of path slots is sized at construction and a robot holds one
//! slot while it has a path, so nothing allocates while playing.

use alloc::vec::Vec;

use ascent_formats::gamedata::wall_type;
use ascent_render::math::Vec3;

use crate::fvi::HitKind;
use crate::game::Game;
use crate::robots::AI_FT;
use crate::object::ObjId;
use crate::robots::{aib, aim, AiState, NO_PATH};
use crate::walls::wall_flags;

/// `MAX_PATH_LENGTH`: segments in a path.
pub const MAX_PATH_LENGTH: usize = 30;
/// Points per path: the segments plus one point per side crossed.
pub const PATH_CAP: usize = 2 * MAX_PATH_LENGTH + 2;
/// Robots that can hold a path at once.
pub const PATH_SLOTS: usize = 128;
/// `MAX_DEPTH_TO_SEARCH_FOR_PLAYER`.
pub const MAX_DEPTH_TO_SEARCH_FOR_PLAYER: usize = 10;
/// `AVOID_SEG_LENGTH`.
const AVOID_SEG_LENGTH: usize = 7;

/// `AISM_*` submodes.
pub mod aism {
    pub const GOHIDE: i8 = 0;
    pub const HIDING: i8 = 1;
}

/// The path pool and the search scratch (all sized by `new`).
pub struct PathPool {
    /// `PATH_SLOTS * PATH_CAP` (segment, point).
    pub points: Vec<(u16, Vec3)>,
    free: Vec<u8>,
    stamp: Vec<u32>,
    gen: u32,
    queue: Vec<(u16, u16)>,
    depth: Vec<u16>,
    /// Paths created (statistics).
    pub created: u32,
}

impl PathPool {
    pub fn new(segments: usize) -> Self {
        PathPool {
            points: alloc::vec![(0, Vec3::ZERO); PATH_SLOTS * PATH_CAP],
            free: (0..PATH_SLOTS as u8).rev().collect(),
            stamp: alloc::vec![0; segments],
            gen: 0,
            queue: Vec::with_capacity(segments),
            depth: Vec::with_capacity(segments),
            created: 0,
        }
    }

    /// Gives a robot's slot back.
    pub fn release(&mut self, st: &mut AiState) {
        if st.path_slot != NO_PATH {
            if self.free.len() < self.free.capacity() {
                self.free.push(st.path_slot);
            }
            st.path_slot = NO_PATH;
        }
        st.path_length = 0;
        st.cur_path_index = 0;
    }

    /// The point list of a robot's path.
    pub fn path(&self, st: &AiState) -> &[(u16, Vec3)] {
        if st.path_slot == NO_PATH {
            return &[];
        }
        let base = usize::from(st.path_slot) * PATH_CAP;
        &self.points[base..base + usize::from(st.path_length).min(PATH_CAP)]
    }
}

impl Game {
    /// Can robot `st` (of type `robot`) pass side (seg, side)? Open sides, plus doors
    /// it may open (`ai_door_is_openable`: the brain and robots running away open
    /// keyless unlocked doors).
    fn ai_passable(&self, robot: u8, st: &AiState, seg: usize, side: usize) -> Option<usize> {
        let c = usize::from(self.mine.segs[seg].sides[side].child?);
        if self.walls.fly[seg * 6 + side] {
            return Some(c);
        }
        if robot == super::ROBOT_BRAIN || st.behavior == aib::RUN_FROM {
            if let Some(w) = self.walls.wall_at(seg, side).map(|w| self.walls.walls[w]) {
                if w.kind == wall_type::DOOR && w.keys == 0 && w.flags & wall_flags::DOOR_LOCKED == 0 {
                    return Some(c);
                }
            }
        }
        None
    }

    /// `create_path_points`: breadth-first from `start` until `end` (None: as far as
    /// `max_depth` allows), in random side order if asked, never through `avoid`.
    /// Writes the path into the robot's slot; false if it has none and none is free.
    #[allow(clippy::too_many_arguments)]
    fn create_path_points(&mut self, id: ObjId, st: &mut AiState, start: usize, end: Option<usize>, max_depth: usize, random: bool, safety: bool, avoid: Option<usize>) -> bool {
        let t0 = self.prof_start();
        let ok = self.create_path_points_inner(id, st, start, end, max_depth, random, safety, avoid);
        self.prof_stop(crate::game::prof::PATHS, t0);
        ok
    }

    #[allow(clippy::too_many_arguments)]
    fn create_path_points_inner(&mut self, id: ObjId, st: &mut AiState, start: usize, end: Option<usize>, max_depth: usize, random: bool, safety: bool, avoid: Option<usize>) -> bool {
        let Some(robot) = self.objects.get(id).map(|o| o.id) else { return false };
        let (mut random, mut avoid) = (random, avoid);
        if st.behavior == aib::RUN_FROM {
            random = true;
            avoid = Some(usize::from(self.player_object().segment));
        }
        let max_depth = max_depth.clamp(1, MAX_PATH_LENGTH);
        if st.path_slot == NO_PATH {
            match self.robots.paths.free.pop() {
                Some(s) => st.path_slot = s,
                None => return false,
            }
        }
        let mut order = [0usize, 1, 2, 3, 4, 5];
        if random {
            for i in 0..6 {
                let j = ((self.rand() as usize) * 6) >> 15;
                order.swap(i, j);
            }
        }
        let pool = &mut self.robots.paths;
        pool.gen = pool.gen.wrapping_add(1);
        if pool.gen == 0 {
            pool.stamp.iter_mut().for_each(|s| *s = 0);
            pool.gen = 1;
        }
        let gen = pool.gen;
        pool.queue.clear();
        pool.depth.clear();
        if let Some(a) = avoid {
            if Some(a) != end && a != start && a < pool.stamp.len() {
                pool.stamp[a] = gen;
            }
        }
        pool.stamp[start] = gen;
        let mut end_seg = end;
        let mut cur = start;
        let mut cur_depth = 0u16;
        let mut head = 0;
        'search: while Some(cur) != end_seg {
            for &side in &order {
                let Some(child) = self.ai_passable_raw(robot, st, cur, side) else { continue };
                let pool = &mut self.robots.paths;
                if pool.stamp[child] != gen {
                    pool.stamp[child] = gen;
                    pool.queue.push((cur as u16, child as u16));
                    pool.depth.push(cur_depth + 1);
                    if usize::from(cur_depth + 1) == max_depth {
                        end_seg = Some(child);
                        break 'search;
                    }
                }
            }
            let pool = &self.robots.paths;
            if head >= pool.queue.len() {
                // Nowhere further to go: end at the last segment reached.
                end_seg = pool.queue.last().map(|q| usize::from(q.1));
                break;
            }
            cur = usize::from(pool.queue[head].1);
            cur_depth = pool.depth[head];
            head += 1;
        }
        // Walk back from the end to the start, writing the path reversed.
        let base = usize::from(st.path_slot) * PATH_CAP;
        let mut n = 0usize;
        let pool = &mut self.robots.paths;
        if let Some(e) = end_seg.filter(|&e| e != start) {
            let mut qi = pool.queue.iter().rposition(|q| usize::from(q.1) == e);
            while let Some(i) = qi {
                let (parent, this) = pool.queue[i];
                if n < MAX_PATH_LENGTH {
                    pool.points[base + n] = (this, self.mine.segs[usize::from(this)].center);
                    n += 1;
                }
                if usize::from(parent) == start {
                    break;
                }
                qi = pool.queue[..i].iter().rposition(|q| q.1 == parent);
            }
        }
        pool.points[base + n] = (start as u16, self.mine.segs[start].center);
        n += 1;
        pool.points[base..base + n].reverse();
        if safety && n > 1 {
            // `insert_center_points`: before each segment, a point just past the side
            // it is entered through (1/16 of the way back towards the segment before).
            let last = n - 1;
            for i in (1..=last).rev() {
                let (seg_i, p_i) = pool.points[base + i];
                let (seg_p, p_p) = pool.points[base + i - 1];
                pool.points[base + 2 * i] = (seg_i, p_i);
                let side = (0..6).find(|&k| self.mine.segs[usize::from(seg_p)].sides[k].child == Some(seg_i)).unwrap_or(0);
                let c = self.mine.side_center(usize::from(seg_p), side);
                let np = (p_p - c) * (1.0 / 16.0);
                pool.points[base + 2 * i - 1] = (seg_i, c - np);
            }
            n = 2 * last + 1;
        }
        st.path_length = n as u16;
        st.cur_path_index = 0;
        pool.created += 1;
        true
    }

    fn ai_passable_raw(&self, robot: u8, st: &AiState, seg: usize, side: usize) -> Option<usize> {
        self.ai_passable(robot, st, seg, side)
    }

    /// `create_path`: to the robot's goal segment (hide behaviour).
    pub(crate) fn create_path(&mut self, id: ObjId, st: &mut AiState) {
        let Some(seg) = self.objects.get(id).map(|o| usize::from(o.segment)) else { return };
        match usize::try_from(st.goal_segment).ok().filter(|&g| g < self.mine.segs.len()) {
            None => self.create_n_segment_path(id, st, 3, None),
            Some(goal) => {
                if self.create_path_points(id, st, seg, Some(goal), MAX_PATH_LENGTH, false, false, None) {
                    st.path_dir = 1;
                    st.submode = aism::HIDING;
                }
            }
        }
    }

    /// `create_path_to_player`: chase the player through up to `max_length` segments.
    pub(crate) fn create_path_to_player(&mut self, id: ObjId, st: &mut AiState, max_length: usize, safety: bool) {
        let Some(seg) = self.objects.get(id).map(|o| usize::from(o.segment)) else { return };
        st.time_player_seen = self.time;
        let goal = usize::from(self.player_object().segment);
        st.goal_segment = goal as i16;
        if self.create_path_points(id, st, seg, Some(goal), max_length, true, safety, None) {
            st.path_dir = 1;
            st.submode = aism::GOHIDE;
            st.mode = aim::FOLLOW_PATH;
            st.awareness = 0;
        }
    }

    /// `create_path_to_station`: back to the hide segment.
    pub(crate) fn create_path_to_station(&mut self, id: ObjId, st: &mut AiState, max_length: usize) {
        let Some(seg) = self.objects.get(id).map(|o| usize::from(o.segment)) else { return };
        st.time_player_seen = self.time;
        let Some(goal) = usize::try_from(st.hide_segment).ok().filter(|&g| g < self.mine.segs.len()) else { return };
        if self.create_path_points(id, st, seg, Some(goal), max_length, true, true, None) {
            st.path_dir = 1;
            st.mode = aim::FOLLOW_PATH;
            st.awareness = 0;
        }
    }

    /// `create_n_segment_path`: wander `length` segments (avoiding one).
    pub(crate) fn create_n_segment_path(&mut self, id: ObjId, st: &mut AiState, length: usize, avoid: Option<usize>) {
        let Some(seg) = self.objects.get(id).map(|o| usize::from(o.segment)) else { return };
        if self.create_path_points(id, st, seg, None, length, true, false, avoid) {
            st.path_dir = 1;
            st.submode = -1;
            st.mode = aim::FOLLOW_PATH;
        }
    }

    /// `move_object_to_goal`: far from the player a robot just jumps along its path.
    fn move_object_to_goal(&mut self, id: ObjId, st: &mut AiState, goal: Vec3, goal_seg: u16) {
        st.cur_path_index += i16::from(st.path_dir);
        if st.cur_path_index <= 0 || st.cur_path_index >= st.path_length as i16 {
            if st.behavior == aib::STATION {
                self.create_path_to_station(id, st, 15);
                return;
            }
            st.cur_path_index = st.cur_path_index.clamp(0, st.path_length as i16 - 1);
            st.path_dir = -st.path_dir;
        }
        let seg = self.find_point_seg(goal, usize::from(goal_seg)).or_else(|| self.mine.find_segment(goal, Some(usize::from(goal_seg))));
        if let (Some(o), Some(s)) = (self.objects.get_mut(id), seg) {
            o.pos = goal;
            o.segment = s as u16;
        }
    }

    /// `ai_follow_path`.
    pub(crate) fn ai_follow_path(&mut self, id: ObjId, st: &mut AiState, player_visibility: u8) {
        let Some(o) = self.objects.get(id).copied() else { return };
        if st.path_slot == NO_PATH || st.path_length == 0 {
            if st.mode == aim::RUN_FROM_OBJECT {
                self.create_n_segment_path(id, st, 5, None);
                st.mode = aim::RUN_FROM_OBJECT;
            } else {
                self.create_path(id, st);
            }
        }
        let player_seg = usize::from(self.player_object().segment);
        if st.path_length < 2 {
            if st.mode == aim::RUN_FROM_OBJECT {
                let avoid = (player_seg != usize::from(o.segment)).then_some(player_seg);
                self.create_n_segment_path(id, st, AVOID_SEG_LENGTH, avoid);
                st.mode = aim::RUN_FROM_OBJECT;
            } else {
                st.mode = aim::STILL;
            }
            return;
        }
        if st.submode == aism::HIDING && st.behavior == aib::HIDE {
            return;
        }
        let point = |g: &Game, st: &AiState, i: i16| g.robots.paths.path(st).get(i.max(0) as usize).copied().unwrap_or((o.segment, o.pos));
        let (goal_seg, mut goal) = point(self, st, st.cur_path_index);
        let mut dist_to_goal = (goal - o.pos).len();
        let viewer = if self.player.dead { self.camera().0.pos } else { self.player_object().pos };
        let dist_to_player = (o.pos - viewer).len();
        let d = usize::from(self.difficulty.min(4));
        // Far away: hop from point to point, at about half speed on average.
        if dist_to_player > 200.0 {
            if dist_to_goal < 2.0 {
                self.move_object_to_goal(id, st, goal, goal_seg);
            } else {
                let speed = self.tables.robot(o.id).map_or(10.0, |r| r.max_speed[d]) * 0.5;
                let travel = speed * AI_FT;
                if travel >= dist_to_goal || ((self.rand() >> 1) as f32) < travel / dist_to_goal * 65536.0 {
                    self.move_object_to_goal(id, st, goal, goal_seg);
                }
            }
            if st.mode == aim::HIDE {
                st.mode = aim::STILL;
            }
            return;
        }
        if st.mode == aim::RUN_FROM_OBJECT {
            if player_visibility == 0 && st.awareness == 0 {
                let k = (1.0 - AI_FT * 0.5).max(0.5);
                if let Some(ob) = self.objects.get_mut(id) {
                    ob.phys.velocity = ob.phys.velocity * k;
                }
                return;
            }
            let from = st.cur_path_index.max(0) as usize;
            if self.robots.paths.path(st).iter().skip(from).any(|p| usize::from(p.0) == player_seg) {
                let avoid = (player_seg != usize::from(o.segment)).then_some(player_seg);
                self.create_n_segment_path(id, st, AVOID_SEG_LENGTH, avoid);
                st.mode = aim::RUN_FROM_OBJECT;
            }
            if player_visibility != 0 {
                st.awareness = 1;
                st.awareness_time = 1.0;
            }
        }
        if st.cur_path_index < 0 {
            st.cur_path_index = 0;
        } else if st.cur_path_index >= st.path_length as i16 {
            if st.mode == aim::RUN_FROM_OBJECT {
                self.create_n_segment_path(id, st, AVOID_SEG_LENGTH, Some(player_seg));
                st.mode = aim::RUN_FROM_OBJECT;
            } else {
                st.cur_path_index = st.path_length as i16 - 1;
            }
        }
        goal = point(self, st, st.cur_path_index).1;
        let original = (st.cur_path_index, st.path_dir);
        let threshold = o.phys.velocity.len() * AI_FT * 2.0 + 2.0;
        let mut forced_break = false;
        while dist_to_goal < threshold && !forced_break {
            st.cur_path_index += i16::from(st.path_dir);
            if st.cur_path_index >= st.path_length as i16 || st.cur_path_index < 0 {
                if st.mode == aim::HIDE {
                    st.mode = aim::STILL;
                    return;
                } else if st.behavior == aib::STATION {
                    self.create_path_to_station(id, st, 15);
                    let last = self.robots.paths.path(st).last().map_or(-1, |p| p.0 as i16);
                    if st.hide_segment != last {
                        st.mode = aim::STILL;
                    }
                    return;
                } else if st.mode == aim::FOLLOW_PATH && st.behavior != aib::FOLLOW_PATH {
                    self.create_path_to_player(id, st, 10, true);
                } else if st.mode == aim::RUN_FROM_OBJECT {
                    self.create_n_segment_path(id, st, AVOID_SEG_LENGTH, Some(player_seg));
                    st.mode = aim::RUN_FROM_OBJECT;
                } else {
                    // Follow-path robots: jump to the far end if it is in sight, else
                    // turn round.
                    let len = st.path_length as i16;
                    let opposite = if (st.cur_path_index - len).abs() < st.cur_path_index { 0 } else { len - 1 };
                    let end = point(self, st, opposite).1;
                    let hit = self.sweep(usize::from(o.segment), o.pos, end, o.size);
                    if !matches!(hit.kind, HitKind::Wall { .. }) {
                        st.cur_path_index = opposite;
                    } else {
                        st.path_dir = -st.path_dir;
                    }
                }
                break;
            }
            goal = point(self, st, st.cur_path_index).1;
            dist_to_goal = (goal - o.pos).len();
            if (st.cur_path_index, st.path_dir) == original {
                self.create_path_to_player(id, st, 3, true);
                forced_break = true;
            }
        }
        self.ai_path_set_orient_and_vel(id, st, goal);
    }

    /// `ai_path_set_orient_and_vel`: head for the goal point, slower when it is behind.
    fn ai_path_set_orient_and_vel(&mut self, id: ObjId, st: &AiState, goal: Vec3) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let Some(r) = self.tables.robot(o.id).copied() else { return };
        let d = usize::from(self.difficulty.min(4));
        let mut max_speed = r.max_speed[d];
        if st.mode == aim::RUN_FROM_OBJECT {
            max_speed *= 1.5;
        }
        let to_goal = (goal - o.pos).normalized();
        let mut v = o.phys.velocity.normalized();
        let mut dot = to_goal.dot(o.orient.f);
        if dot < -15.0 / 16.0 {
            v = to_goal;
        } else {
            v = v + to_goal * 0.5;
        }
        let v = v.normalized();
        if dot < 0.0 {
            dot *= -0.25;
        }
        if let Some(ob) = self.objects.get_mut(id) {
            ob.phys.velocity = v * (max_speed * dot);
        }
        let rate = if st.mode == aim::RUN_FROM_OBJECT { r.turn_time[4] * 0.5 } else { r.turn_time[d] };
        self.ai_turn_towards_vector(id, to_goal, rate);
    }

    /// `attempt_to_resume_path`: stuck on a path; step back a point, or start over.
    pub(crate) fn attempt_to_resume_path(&mut self, id: ObjId, st: &mut AiState) {
        if st.behavior == aib::STATION && self.rand() > 8192 {
            st.hide_segment = self.objects.get(id).map_or(-1, |o| o.segment as i16);
            st.mode = aim::STILL;
        }
        let ni = st.cur_path_index - i16::from(st.path_dir);
        if ni >= 0 && ni < st.path_length as i16 {
            st.cur_path_index = ni;
        } else {
            self.move_towards_segment_center(id);
            self.create_path_to_station(id, st, 15);
        }
    }

    /// `move_towards_segment_center`: nudge a stuck robot a body length towards the
    /// middle of its segment.
    pub(crate) fn move_towards_segment_center(&mut self, id: ObjId) {
        let Some(o) = self.objects.get(id).copied() else { return };
        let c = self.mine.segs[usize::from(o.segment)].center;
        let to = c - o.pos;
        let dist = to.len();
        let target = if dist < o.size { c } else { o.pos + to * (o.size / dist) };
        let hit = self.sweep(usize::from(o.segment), o.pos, target, 0.0);
        if let Some(ob) = self.objects.get_mut(id) {
            ob.pos = hit.pos;
            ob.segment = hit.seg;
        }
    }
}
