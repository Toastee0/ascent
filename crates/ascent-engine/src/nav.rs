//! Routes through the mine and a simple autopilot that flies them with ordinary
//! `Input` (used by the automated `/play` tests and the headless tests). Not part of
//! the per-frame game path: `route` allocates.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use ascent_formats::gamedata::wall_type;
use ascent_render::math::{vec3, Vec3};

use crate::api::Input;
use crate::game::Game;
use crate::mathx::atan2;
use crate::walls::wall_flags;

/// Can the player get through (seg, side), counting doors it can open by bumping?
pub fn traversable(g: &Game, seg: usize, side: usize, keys: u8) -> bool {
    let s = &g.mine.segs[seg].sides[side];
    if s.child.is_none() {
        return false;
    }
    if g.walls.fly[seg * 6 + side] {
        return true;
    }
    match g.walls.wall_at(seg, side).map(|w| g.walls.walls[w]) {
        Some(w) => w.kind == wall_type::DOOR && w.flags & wall_flags::DOOR_LOCKED == 0 && (w.keys == 0 || keys & w.keys != 0),
        None => true,
    }
}

/// Shortest route (fewest segments) from `from` to the first segment side satisfying
/// `goal(seg, side)`, as the list of sides to pass, ending with the goal side itself.
pub fn route(g: &Game, from: usize, keys: u8, goal: impl Fn(usize, usize) -> bool) -> Option<Vec<(u16, u8)>> {
    let n = g.mine.segs.len();
    let mut prev: Vec<Option<(u16, u8)>> = alloc::vec![None; n];
    let mut seen = alloc::vec![false; n];
    let mut q = VecDeque::new();
    seen[from] = true;
    q.push_back(from);
    while let Some(s) = q.pop_front() {
        for side in 0..6 {
            if goal(s, side) {
                let mut path = alloc::vec![(s as u16, side as u8)];
                let mut cur = s;
                while let Some((ps, pside)) = prev[cur] {
                    path.push((ps, pside));
                    cur = usize::from(ps);
                }
                path.reverse();
                return Some(path);
            }
            if !traversable(g, s, side, keys) {
                continue;
            }
            let c = usize::from(g.mine.segs[s].sides[side].child.unwrap());
            if !seen[c] {
                seen[c] = true;
                prev[c] = Some((s as u16, side as u8));
                q.push_back(c);
            }
        }
    }
    None
}

/// Flies through a list of points by steering and thrusting like a player would.
pub struct Pilot {
    pub points: Vec<Vec3>,
    pub next: usize,
    /// Cruise thrust (0..1).
    pub throttle: f32,
}

impl Pilot {
    /// Waypoints: each side's centre, then a point `beyond` units past the last side.
    pub fn along(g: &Game, sides: &[(u16, u8)], beyond: f32) -> Pilot {
        let mut points = Vec::new();
        for &(s, d) in sides {
            points.push(g.mine.side_center(usize::from(s), usize::from(d)));
        }
        if let Some(&(s, d)) = sides.last() {
            let (s, d) = (usize::from(s), usize::from(d));
            let n = (g.mine.segs[s].sides[d].normals[0] + g.mine.segs[s].sides[d].normals[1]).normalized();
            points.push(g.mine.side_center(s, d) - n * beyond);
        }
        Pilot { points, next: 0, throttle: 1.0 }
    }

    pub fn done(&self) -> bool {
        self.next >= self.points.len()
    }

    /// Controls for this frame: point the nose at the next waypoint and thrust (in
    /// all three axes) towards a velocity aimed at it, slowing down near it.
    pub fn input(&mut self, g: &Game) -> Input {
        let p = g.player_object();
        while self.next < self.points.len() && (self.points[self.next] - p.pos).len_sq() < 4.0 * 4.0 {
            self.next += 1;
        }
        let Some(&target) = self.points.get(self.next) else { return Input::default() };
        let to = target - p.pos;
        let local = vec3(p.orient.r.dot(to), p.orient.u.dot(to), p.orient.f.dot(to));
        let yaw = atan2(local.x, local.z);
        let pitch = -atan2(local.y, local.z);
        let rv = p.phys.rotvel;
        let steer = |err: f32, rate: f32| (err * 3.0 - rate * 8.0).clamp(-1.0, 1.0);
        // Desired velocity: towards the target, at most 25 * throttle units/s.
        let dist = to.len();
        let speed = (dist * 2.0).min(40.0 * self.throttle);
        let want = to * (speed / dist.max(1e-3));
        let dv = want - p.phys.velocity;
        let t = vec3(p.orient.r.dot(dv), p.orient.u.dot(dv), p.orient.f.dot(dv)) * 0.2;
        Input {
            thrust: vec3(t.x.clamp(-1.0, 1.0), t.y.clamp(-1.0, 1.0), t.z.clamp(-1.0, 1.0)),
            rotate: vec3(steer(pitch, rv.x * 2.0), steer(yaw, rv.y), 0.0),
            ..Default::default()
        }
    }
}
