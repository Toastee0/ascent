//! Robot joint animation (Descent 1 ai.c `do_silly_animation` / `ai_frame_animation`,
//! robot.c `calc_gun_point`): each gun chain and the body move their joints towards the
//! pose of the robot's animation state (rest, alert, fire, recoil, flinch) at a fixed
//! angular rate, faster when flinching or attacking; a gun that reaches its pose
//! "achieves" the state. Gun points follow the joints.
//!
//! Angles are Descent's 16-bit `fixang` (65536 = one turn), pitch / bank / heading.

use ascent_formats::ham::{MAX_GUNS, MAX_SUBMODELS};
use ascent_render::math::{Mat3, Vec3};

use crate::game::Game;
use crate::robots::AI_FT;
use crate::object::ObjId;
use crate::robots::{ais, AiState};

/// Animation states (`AS_*`), the index into `RobotInfo::anim_states`.
pub mod anim_state {
    pub const REST: usize = 0;
    pub const ALERT: usize = 1;
    pub const FIRE: usize = 2;
    pub const RECOIL: usize = 3;
    pub const FLINCH: usize = 4;
}

/// `Mike_to_matt_xlate`: AI state (`AIS_*`) -> animation state.
const AI_TO_ANIM: [usize; 8] = [
    anim_state::REST,
    anim_state::REST,
    anim_state::ALERT,
    anim_state::ALERT,
    anim_state::FLINCH,
    anim_state::FIRE,
    anim_state::RECOIL,
    anim_state::REST,
];

/// `ANIM_RATE`: a sixteenth of a turn per second.
const ANIM_RATE: i32 = 65536 / 16;
const FLINCH_SCALE: i32 = 4;
const ATTACK_SCALE: i32 = 24;

/// A robot's joints: current angles, the goal pose's angles and the turning rate
/// (angle units per second) per submodel. Kept apart from `AiState` so the AI frame
/// doesn't copy it about.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JointAnim {
    pub anim_angles: JointAngles,
    pub goal_angles: JointAngles,
    pub delta_angles: [[i32; 3]; MAX_SUBMODELS],
}

/// A joint pose for drawing: angles (p, b, h) per submodel; submodel 0 never moves.
pub type JointAngles = [[i16; 3]; MAX_SUBMODELS];

/// `vm_angles_2_matrix` (shared with the model renderer).
pub use ascent_render::model::angles_to_matrix;

/// Signed shortest difference `to - from` of two angles.
fn ang_delta(to: i16, from: i16) -> i32 {
    i32::from(to.wrapping_sub(from))
}

impl Game {
    /// The renderer draws robots in their current joint pose: after `relink` rebuilt
    /// the scene list, copy each live robot's angles into it (`ObjectList::poses`).
    pub(crate) fn publish_robot_poses(&mut self) {
        let n = self.objects.scene_ids.len();
        for si in 0..n {
            let id = self.objects.scene_ids[si];
            let Some(st) = self.robots.ai.get(usize::from(id.0)) else { continue };
            let ja = &self.robots.joints[usize::from(id.0)];
            if !st.active || self.objects.get(id).map_or(true, |o| o.kind != ascent_formats::gamedata::obj_type::ROBOT) {
                continue;
            }
            if ja.anim_angles.iter().all(|a| *a == [0; 3]) {
                continue;
            }
            let scene = &mut self.objects.scene;
            if scene.poses.len() < scene.poses.capacity() {
                scene.pose_of[si] = scene.poses.len() as u16;
                scene.poses.push(ja.anim_angles);
            }
        }
    }

    /// `do_silly_animation`: set every joint's goal and rate from the robot's goal
    /// state. Returns false for robots without guns (they don't animate).
    pub(crate) fn robot_set_anim_goals(&mut self, id: ObjId, st: &mut AiState) -> bool {
        let Some(o) = self.objects.get(id) else { return false };
        let Some(r) = self.tables.robot(o.id).copied() else { return false };
        let n_guns = usize::from(r.n_guns);
        if n_guns == 0 {
            return false;
        }
        let n_models = r.model.and_then(|m| self.tables.model_submodels.get(usize::from(m))).map_or(0, |s| s.len()).min(MAX_SUBMODELS);
        let ja = &mut self.robots.joints[usize::from(id.0)];
        let state = AI_TO_ANIM[usize::from(st.goal_state & 7)];
        let scale = if r.attack_type != 0 {
            ATTACK_SCALE
        } else if state == anim_state::FLINCH || state == anim_state::RECOIL {
            FLINCH_SCALE
        } else {
            1
        };
        let mut at_goal = true;
        for gun in 0..=n_guns.min(MAX_GUNS) {
            for jp in self.tables.robot_joints(&r, gun, state) {
                let j = usize::from(jp.joint);
                if j >= n_models {
                    continue;
                }
                for k in 0..3 {
                    let goal = jp.angles[k];
                    let cur = ja.anim_angles[j][k];
                    if goal != cur {
                        // Descent's quirk: only gun 0's joints decide `at_goal` (the
                        // flag is never reset per gun).
                        if gun == 0 {
                            at_goal = false;
                        }
                        ja.goal_angles[j][k] = goal;
                        // Turn the short way round.
                        let d = i32::from(goal) - i32::from(cur);
                        let dir = if d >= 32768 {
                            -1
                        } else if d >= 0 {
                            1
                        } else if d >= -32768 {
                            -1
                        } else {
                            1
                        };
                        ja.delta_angles[j][k] = dir * ANIM_RATE * scale;
                    }
                }
            }
            if at_goal {
                st.achieved_state[gun] = st.gun_goal_state[gun];
                if st.achieved_state[gun] == ais::RECO {
                    st.gun_goal_state[gun] = ais::FIRE;
                }
                if st.achieved_state[gun] == ais::FLIN {
                    st.gun_goal_state[gun] = ais::LOCK;
                }
            }
        }
        if at_goal {
            st.current_state = st.goal_state;
        }
        true
    }
}

/// `ai_frame_animation`: move each joint (1..) towards its goal at its rate for one
/// tick, stopping on the goal.
pub(crate) fn step_joints(st: &mut JointAnim, n_models: usize) {
    for j in 1..n_models.min(MAX_SUBMODELS) {
        for k in 0..3 {
            let to_goal = ang_delta(st.goal_angles[j][k], st.anim_angles[j][k]);
            if to_goal != 0 {
                let step = (st.delta_angles[j][k] as f32 * AI_FT) as i32;
                let cur = &mut st.anim_angles[j][k];
                *cur = cur.wrapping_add(step as i16);
                if to_goal.abs() < step.abs() {
                    *cur = st.goal_angles[j][k];
                }
            }
        }
    }
}

/// `calc_gun_point`: gun `gun` of a robot in world space, through its joint chain.
pub fn gun_point(g: &Game, pos: Vec3, orient: &Mat3, robot: u8, gun: usize, angles: &JointAngles) -> Vec3 {
    let Some(r) = g.tables.robot(robot) else { return pos };
    let gun = if gun < usize::from(r.n_guns) { gun } else { 0 };
    let subs = r.model.and_then(|m| g.tables.model_submodels.get(usize::from(m)));
    let mut p = r.gun_points[gun];
    let mut mn = usize::from(r.gun_submodels[gun]);
    let mut hops = 0;
    while mn != 0 && hops < MAX_SUBMODELS {
        let Some(sub) = subs.and_then(|s| s.get(mn)) else { break };
        let m = angles_to_matrix(angles[mn.min(MAX_SUBMODELS - 1)]);
        p = m.r * p.x + m.u * p.y + m.f * p.z + sub.offset;
        mn = usize::from(sub.parent);
        if mn == 255 {
            break;
        }
        hops += 1;
    }
    pos + orient.r * p.x + orient.u * p.y + orient.f * p.z
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_matrix_matches_descent() {
        let m = angles_to_matrix([0, 0, 0]);
        assert!((m.r.x - 1.0).abs() < 1e-6 && (m.u.y - 1.0).abs() < 1e-6 && (m.f.z - 1.0).abs() < 1e-6);
        // Heading a quarter turn: forward swings to +x.
        let h = angles_to_matrix([0, 0, 16384]);
        assert!((h.f.x - 1.0).abs() < 1e-5 && h.r.z < -0.99);
        // Pitch a quarter turn: forward to -y (nose down in Descent).
        let p = angles_to_matrix([16384, 0, 0]);
        assert!((p.f.y + 1.0).abs() < 1e-5);
    }

    #[test]
    fn joints_move_at_the_anim_rate_and_stop_on_the_goal() {
        let mut st = JointAnim::default();
        st.goal_angles[1] = [4096, 0, -4096];
        st.delta_angles[1] = [ANIM_RATE, 0, -ANIM_RATE];
        step_joints(&mut st, 2);
        assert_eq!(st.anim_angles[1][0], (ANIM_RATE as f32 * AI_FT) as i16);
        for _ in 0..70 {
            step_joints(&mut st, 2);
        }
        assert_eq!(st.anim_angles[1], [4096, 0, -4096]);
    }
}
