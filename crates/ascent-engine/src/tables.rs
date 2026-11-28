//! Game tables the simulation needs, from the registered HAM or the shareware
//! bitmaps.tbl: door animations (wall clips), the player ship's flight constants,
//! powerup and video clip data, plus the renderer's object tables.
//!
//! The HAM parser in `ascent-formats` skips the wall clips and the player ship; they
//! are read here straight from the HAM blob (`ham_extra`), whose layout up to them is
//! fixed-size apart from the polygon models (see `ascent_formats::ham`).

use alloc::string::String;
use alloc::vec::Vec;

use ascent_formats::ham::{Ham, MAX_GUNS, NDL as NDL_TABLE, N_ANIM_STATES};
use ascent_formats::hog::Hog;
use ascent_formats::pig::Pig;
use ascent_formats::pof;
use ascent_formats::tbl::{decode_bitmaps_bin, parse_player_ship, parse_robots, parse_textures, parse_weapons, TblTexture};
use ascent_formats::{Reader, Result};
use ascent_render::math::{fix_to_f32, Vec3};
use ascent_render::model::Submodel;
use ascent_render::objects::ObjectTables;
use ascent_render::ModelSet;

use crate::mathx::{sin_cos, TAU};

/// Wall clip flags (`WCF_*`).
pub mod wclip_flags {
    pub const EXPLODES: u16 = 1;
    pub const BLASTABLE: u16 = 2;
    /// Animates the base texture (`tmap_num`) instead of the overlay.
    pub const TMAP1: u16 = 4;
    pub const HIDDEN: u16 = 8;
}

/// A door / blastable wall animation (`wclip`).
#[derive(Debug, Clone, PartialEq)]
pub struct WallAnim {
    /// Seconds for the whole clip.
    pub play_time: f32,
    /// Texture (tmap) number of each frame.
    pub frames: Vec<u16>,
    pub open_sound: i16,
    pub close_sound: i16,
    pub flags: u16,
}

/// The player ship's flight constants (`player_ship`), in Descent units (16.16 values
/// as f32): thrust in units/s per physics tick, rotation in revolutions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerShip {
    pub mass: f32,
    pub drag: f32,
    pub max_thrust: f32,
    pub reverse_thrust: f32,
    pub brakes: f32,
    pub wiggle: f32,
    pub max_rotthrust: f32,
}

impl Default for PlayerShip {
    /// Descent 1's bitmaps.tbl `$PLAYER_SHIP` values.
    fn default() -> Self {
        PlayerShip { mass: 4.0, drag: 0.033, max_thrust: 7.8, reverse_thrust: 0.0, brakes: 0.0, wiggle: 0.5, max_rotthrust: 0.14 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerupInfo {
    pub vclip: i32,
    pub hit_sound: i16,
    /// Radius (world units).
    pub size: f32,
    /// Light it gives off (`Powerup_info[].light`).
    pub light: f32,
}

/// A sprite animation: game bitmaps per frame, seconds per frame, and the first
/// frame's shape (width / height ratio).
#[derive(Debug, Clone, PartialEq)]
pub struct VclipInfo {
    pub frame_time: f32,
    pub frames: Vec<u16>,
    pub aspect: f32,
    /// Descent sound number played when the clip starts (explosions), or -1.
    pub sound: i16,
    /// Light its objects give off (`Vclip[].light_value`), e.g. explosions.
    pub light: f32,
}

/// How a weapon object is drawn (`WEAPON_RENDER_*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WeaponRender {
    None,
    /// A camera-facing bitmap (game bitmap index) with its width / height ratio.
    Blob { bitmap: u16, aspect: f32 },
    /// Polygon model (lasers, missiles), with the inner model drawn inside it.
    Model { model: u16, inner: Option<u16> },
    /// A looping sprite animation (vclip number).
    Vclip(u16),
}

/// Descent's `weapon_info` in game units (seconds, world units, f32).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponInfo {
    pub render: WeaponRender,
    /// Keeps going after a hit (fusion).
    pub persistent: bool,
    /// Can be shot down by other weapons.
    pub destroyable: bool,
    pub matter: bool,
    pub bounce: bool,
    pub homing: bool,
    pub flash_vclip: i16,
    pub flash_sound: i16,
    pub flash_size: f32,
    pub robot_hit_vclip: i16,
    pub robot_hit_sound: i16,
    pub wall_hit_vclip: i16,
    pub wall_hit_sound: i16,
    pub impact_size: f32,
    pub blob_size: f32,
    pub fire_count: u8,
    pub ammo_usage: u8,
    pub energy_usage: f32,
    pub fire_wait: f32,
    /// Per difficulty level.
    pub strength: [f32; NDL_TABLE],
    pub speed: [f32; NDL_TABLE],
    pub mass: f32,
    pub drag: f32,
    pub thrust: f32,
    /// Length / width of the model (its radius is divided by this for the hit sphere).
    pub lw_ratio: f32,
    pub light: f32,
    pub lifetime: f32,
    /// Radius of the splash damage ("badass") explosion, 0 for none.
    pub damage_radius: f32,
}

/// Descent's `robot_info` in game units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RobotInfo {
    pub model: Option<u16>,
    pub n_guns: u8,
    /// In the frame of submodel `gun_submodels[i]`.
    pub gun_points: [Vec3; MAX_GUNS],
    pub gun_submodels: [u8; MAX_GUNS],
    pub exp1_vclip: i16,
    pub exp1_sound: i16,
    pub exp2_vclip: i16,
    pub exp2_sound: i16,
    pub weapon_type: i16,
    /// The drop: robots (else powerups) of `contains_id`, up to `contains_count`, with
    /// probability `contains_prob` / 16.
    pub contains_robots: bool,
    pub contains_id: u8,
    pub contains_count: u8,
    pub contains_prob: u8,
    pub score_value: i32,
    pub lighting: f32,
    pub strength: f32,
    pub mass: f32,
    pub drag: f32,
    /// Per difficulty level: cosine of the view cone (the robot sees the player when
    /// forward . to_player > this), seconds between shots, seconds per full turn,
    /// maximum speed, distance it keeps from the player.
    pub field_of_view: [f32; NDL_TABLE],
    pub firing_wait: [f32; NDL_TABLE],
    pub turn_time: [f32; NDL_TABLE],
    pub max_speed: [f32; NDL_TABLE],
    pub circle_distance: [f32; NDL_TABLE],
    pub rapidfire_count: [u8; NDL_TABLE],
    pub evade_speed: [u8; NDL_TABLE],
    pub cloak_type: u8,
    /// 1: charges and claws instead of firing.
    pub attack_type: u8,
    pub boss: u8,
    pub see_sound: u8,
    pub attack_sound: u8,
    pub claw_sound: u8,
    /// `[gun][state]` -> (joint count, first index into `GameTables::joints`); gun
    /// `n_guns` is the rest of the body. States: rest, alert, fire, recoil, flinch.
    pub anim_states: [[(u16, u16); N_ANIM_STATES]; MAX_GUNS + 1],
}

/// A joint pose: submodel number and (pitch, bank, heading) in 16-bit angle units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JointPos {
    pub joint: u8,
    pub angles: [i16; 3],
}

/// The reactor's guns in its model frame (`controlcen_gun_points` / `_dirs`); none
/// known (shareware tables): it fires from its centre.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ReactorGuns {
    pub n: u8,
    pub points: [Vec3; 4],
    pub dirs: [Vec3; 4],
}

/// What a wall effect clip (an animated wall texture: monitors, fans) does besides
/// animating (`eclip`): what a shot does to it, its hum.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EclipInfo {
    /// The tmap this clip animates (-1 = none).
    pub wall_tmap: i16,
    /// The tmap the wall shows once shot out (-1 = it cannot be shot out).
    pub dest_tmap: i16,
    /// The explosion when it is shot out.
    pub dest_vclip: i16,
    pub dest_size: f32,
    /// The clip it switches to once the reactor is destroyed (-1 = none).
    pub crit_clip: i16,
    /// The looping sound its walls make (-1 = silent).
    pub sound: i16,
}

/// A wall texture's `TmapInfo` gameplay fields.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TmapProps {
    /// Shield damage per second to a player scraping it (`damage`; lava 10).
    pub damage: f32,
    /// `TMI_VOLATILE`: shots hitting it make a bigger, damaging explosion (lava).
    pub volatile: bool,
}

#[derive(Debug, Clone, Default)]
pub struct GameTables {
    /// Indexed by a wall's `clip_num`.
    pub wall_anims: Vec<Option<WallAnim>>,
    /// Indexed by effect clip number.
    pub eclips: Vec<EclipInfo>,
    /// Per tmap, the effect clip animating it (-1 = none; `TmapInfo::eclip_num`).
    pub tmap_eclip: Vec<i16>,
    /// Per tmap, what touching it does (`TmapInfo::damage`, `TmapInfo::flags`).
    pub tmap_props: Vec<TmapProps>,
    pub ship: PlayerShip,
    /// The player ship's gun points (ship frame): 0-1 lasers, 2-3 quad lasers, 4-5
    /// missiles, 6 centre (vulcan, spreadfire, flare), 7 bombs / smart / mega.
    pub ship_guns: [Vec3; 8],
    /// The player ship's explosion vclip (-1: the default small explosion).
    pub ship_expl_vclip: i16,
    /// Indexed by powerup id.
    pub powerups: Vec<PowerupInfo>,
    /// Indexed by vclip number.
    pub vclips: Vec<VclipInfo>,
    /// Indexed by weapon id (Descent's `Weapon_info`).
    pub weapons: Vec<WeaponInfo>,
    /// Indexed by robot id; `None` for robots this data set lacks (shareware).
    pub robots: Vec<Option<RobotInfo>>,
    /// Joint poses referenced by `RobotInfo::anim_states`.
    pub joints: Vec<JointPos>,
    /// Robot models, reactor model (for drawing objects).
    pub objects: ObjectTables,
    pub reactor_guns: ReactorGuns,
    /// Radius of each polygon model.
    pub model_radii: Vec<f32>,
    /// Submodels of each polygon model (gun points, debris, joints).
    pub model_submodels: Vec<Vec<Submodel>>,
    /// The model each model turns into while exploding (the player ship), if any.
    pub dying_models: Vec<Option<u16>>,
    pub shareware: bool,
}

/// Gun chains of a model: which gun (or `n_guns` for the body) each submodel belongs
/// to; submodel 0 is -1 (never animates). Descent's `robot_set_angles`.
fn gun_of_submodel(n_models: usize, n_guns: usize, gun_submodels: &[u8], parents: &[u8]) -> [i8; 10] {
    let mut gun_nums = [n_guns as i8; 10];
    gun_nums[0] = -1;
    for g in 0..n_guns {
        let mut m = usize::from(gun_submodels[g]);
        let mut hops = 0;
        while m != 0 && m < n_models.min(10) && hops < 10 {
            gun_nums[m] = g as i8;
            m = usize::from(parents[m]);
            hops += 1;
        }
    }
    gun_nums
}

/// Appends a robot's joint poses from its POF animation (`anim[submodel][state]`),
/// grouped by gun then state like `robot_set_angles`, and returns the `anim_states` table.
fn set_robot_angles(joints: &mut Vec<JointPos>, n_models: usize, n_guns: usize, gun_submodels: &[u8], parents: &[u8], anim: &[Vec<[i16; 3]>]) -> [[(u16, u16); N_ANIM_STATES]; MAX_GUNS + 1] {
    let mut states = [[(0u16, 0u16); N_ANIM_STATES]; MAX_GUNS + 1];
    if anim.is_empty() {
        return states;
    }
    let gun_nums = gun_of_submodel(n_models, n_guns, gun_submodels, parents);
    for g in 0..=n_guns.min(MAX_GUNS) {
        for state in 0..N_ANIM_STATES {
            let start = joints.len();
            for m in 0..n_models.min(10) {
                if gun_nums[m] == g as i8 {
                    let angles = anim.get(m).and_then(|f| f.get(state)).copied().unwrap_or([0; 3]);
                    joints.push(JointPos { joint: m as u8, angles });
                }
            }
            states[g][state] = ((joints.len() - start) as u16, start as u16);
        }
    }
    states
}

fn aspect_of(pig: &Pig, game_bitmap: u16) -> f32 {
    usize::from(game_bitmap)
        .checked_sub(1)
        .and_then(|i| pig.bitmaps.get(i))
        .map_or(1.0, |h| f32::from(h.width.max(1)) / f32::from(h.height.max(1)))
}

/// Wall clips and the player ship from the registered HAM blob (`Pig::ham_range`).
pub fn ham_extra(ham: &[u8]) -> Result<(Vec<Option<WallAnim>>, crate::tables::PlayerShip)> {
    use ascent_formats::ham::*;
    const TMAP_INFO_SIZE: usize = 26;
    const VCLIP_SIZE: usize = 82;
    const ECLIP_SIZE: usize = 130;
    let wclip_at = 4 + MAX_TEXTURES * 2 + MAX_TEXTURES * TMAP_INFO_SIZE + 2 * MAX_SOUNDS + 4 + MAX_VCLIPS * VCLIP_SIZE + 4 + MAX_EFFECTS * ECLIP_SIZE;
    let mut r = Reader::at(ham, wclip_at);
    let n = usize::try_from(r.i32("wall anim count")?).unwrap_or(0).min(MAX_WALL_ANIMS);
    let mut anims = Vec::with_capacity(n);
    for _ in 0..MAX_WALL_ANIMS {
        let play_time = fix_to_f32(r.i32("wclip play time")?);
        let nf = r.i16("wclip frame count")?;
        let mut frames = Vec::new();
        for i in 0..MAX_CLIP_FRAMES {
            let f = r.u16("wclip frame")?;
            if (i as i16) < nf {
                frames.push(f);
            }
        }
        let open_sound = r.i16("wclip open sound")?;
        let close_sound = r.i16("wclip close sound")?;
        let flags = r.i16("wclip flags")? as u16;
        r.bytes(14, "wclip filename")?;
        if anims.len() < n {
            anims.push((nf > 0 && play_time > 0.0).then_some(WallAnim { play_time, frames, open_sound, close_sound, flags }));
        }
    }
    // robots, joints, weapons, powerups
    r.bytes(4 + MAX_ROBOT_TYPES * ROBOT_INFO_SIZE, "robots")?;
    r.bytes(4 + MAX_ROBOT_JOINTS * 8, "joints")?;
    r.bytes(4 + MAX_WEAPON_TYPES * WEAPON_INFO_SIZE, "weapons")?;
    r.bytes(4 + MAX_POWERUP_TYPES * 16, "powerups")?;
    let n_models = usize::try_from(r.i32("model count")?).unwrap_or(0).min(MAX_POLYGON_MODELS);
    let mut data = 0usize;
    for _ in 0..n_models {
        let h = r.bytes(POLYMODEL_SIZE, "model header")?;
        data += usize::try_from(i32::from_le_bytes([h[4], h[5], h[6], h[7]])).unwrap_or(0);
    }
    r.bytes(data, "model data")?;
    r.bytes(2 * MAX_GAUGE_BMS + 8 * MAX_POLYGON_MODELS + 4 * MAX_OBJ_BITMAPS, "gauges, dying models, obj bitmaps")?;
    let _model = r.i32("ship model")?;
    let _expl = r.i32("ship explosion")?;
    let mut f = || r.i32("player ship").map(fix_to_f32);
    let ship = crate::tables::PlayerShip { mass: f()?, drag: f()?, max_thrust: f()?, reverse_thrust: f()?, brakes: f()?, wiggle: f()?, max_rotthrust: f()? };
    let sane = ship.mass > 0.1 && ship.mass < 100.0 && ship.drag > 0.0 && ship.drag < 1.0 && ship.max_thrust > 0.0 && ship.max_rotthrust > 0.0;
    Ok((anims, if sane { ship } else { crate::tables::PlayerShip::default() }))
}

impl GameTables {
    /// Registered data: `ham_bytes` is the PIG's HAM blob, `ham` its parse.
    pub fn registered(ham_bytes: &[u8], ham: &Ham, pig: &Pig, models: &ModelSet, objects: &ObjectTables) -> Self {
        let (wall_anims, ship) = ham_extra(ham_bytes).unwrap_or_default();
        let vclips = ham
            .vclips
            .iter()
            .map(|v| VclipInfo {
                frame_time: fix_to_f32(v.frame_time),
                aspect: v.frames.first().map_or(1.0, |&f| aspect_of(pig, f)),
                frames: v.frames.clone(),
                sound: v.sound,
                light: fix_to_f32(v.light_value),
            })
            .collect();
        let powerups = ham
            .powerups
            .iter()
            .map(|p| PowerupInfo { vclip: p.vclip_num, hit_sound: p.hit_sound as i16, size: fix_to_f32(p.size), light: fix_to_f32(p.light) })
            .collect();
        let model = |m: i32| u16::try_from(m).ok().filter(|&m| usize::from(m) < models.models.len());
        let f5 = |v: &[i32; NDL_TABLE]| v.map(fix_to_f32);
        let weapons = ham
            .weapons
            .iter()
            .enumerate()
            .map(|(i, w)| WeaponInfo {
                render: match w.render_type {
                    1 | 0 => WeaponRender::Blob { bitmap: w.bitmap, aspect: aspect_of(pig, w.bitmap) },
                    2 => match objects.weapon_models.get(i).copied().flatten() {
                        Some((m, inner)) => WeaponRender::Model { model: m, inner },
                        None => WeaponRender::None,
                    },
                    3 => WeaponRender::Vclip(u16::try_from(w.weapon_vclip).unwrap_or(0)),
                    _ => WeaponRender::None,
                },
                persistent: w.persistent != 0,
                destroyable: w.destroyable != 0,
                matter: w.matter != 0,
                bounce: w.bounce != 0,
                homing: w.homing_flag != 0,
                flash_vclip: i16::from(w.flash_vclip),
                flash_sound: w.flash_sound,
                flash_size: fix_to_f32(w.flash_size),
                robot_hit_vclip: i16::from(w.robot_hit_vclip),
                robot_hit_sound: w.robot_hit_sound,
                wall_hit_vclip: i16::from(w.wall_hit_vclip),
                wall_hit_sound: w.wall_hit_sound,
                impact_size: fix_to_f32(w.impact_size),
                blob_size: fix_to_f32(w.blob_size),
                fire_count: w.fire_count.max(1),
                ammo_usage: w.ammo_usage,
                energy_usage: fix_to_f32(w.energy_usage),
                fire_wait: fix_to_f32(w.fire_wait),
                strength: f5(&w.strength),
                speed: f5(&w.speed),
                mass: fix_to_f32(w.mass),
                drag: fix_to_f32(w.drag),
                thrust: fix_to_f32(w.thrust),
                lw_ratio: fix_to_f32(w.po_len_to_width_ratio),
                light: fix_to_f32(w.light),
                lifetime: fix_to_f32(w.lifetime),
                damage_radius: fix_to_f32(w.damage_radius),
            })
            .collect();
        let joints = ham.joints.iter().map(|j| JointPos { joint: u8::try_from(j.jointnum).unwrap_or(0), angles: j.angles }).collect();
        let robots = ham
            .robots
            .iter()
            .map(|r| {
                let mut anim_states = [[(0u16, 0u16); N_ANIM_STATES]; MAX_GUNS + 1];
                for (g, gun) in r.anim_states.iter().enumerate() {
                    for (s, &(n, off)) in gun.iter().enumerate() {
                        anim_states[g][s] = (u16::try_from(n).unwrap_or(0), u16::try_from(off).unwrap_or(0));
                    }
                }
                Some(RobotInfo {
                    model: model(r.model_num),
                    n_guns: u8::try_from(r.n_guns).unwrap_or(0).min(MAX_GUNS as u8),
                    gun_points: r.gun_points.map(Vec3::from_fix),
                    gun_submodels: r.gun_submodels,
                    exp1_vclip: r.exp1_vclip,
                    exp1_sound: r.exp1_sound,
                    exp2_vclip: r.exp2_vclip,
                    exp2_sound: r.exp2_sound,
                    weapon_type: r.weapon_type,
                    contains_robots: r.contains_type == ascent_formats::gamedata::obj_type::ROBOT,
                    contains_id: r.contains_id,
                    contains_count: r.contains_count,
                    contains_prob: r.contains_prob,
                    score_value: r.score_value,
                    lighting: fix_to_f32(r.lighting),
                    strength: fix_to_f32(r.strength),
                    mass: fix_to_f32(r.mass),
                    drag: fix_to_f32(r.drag),
                    field_of_view: f5(&r.field_of_view),
                    firing_wait: f5(&r.firing_wait),
                    turn_time: f5(&r.turn_time),
                    max_speed: f5(&r.max_speed),
                    circle_distance: f5(&r.circle_distance),
                    rapidfire_count: r.rapidfire_count,
                    evade_speed: r.evade_speed,
                    cloak_type: r.cloak_type,
                    attack_type: r.attack_type,
                    boss: r.boss_flag,
                    see_sound: r.see_sound,
                    attack_sound: r.attack_sound,
                    claw_sound: r.claw_sound,
                    anim_states,
                })
            })
            .collect();
        let (ship_guns, ship_expl_vclip) = match &ham.player_ship {
            Some(p) => (p.gun_points.map(Vec3::from_fix), i16::try_from(p.expl_vclip_num).unwrap_or(-1)),
            None => ([Vec3::ZERO; 8], -1),
        };
        let eclips = ham
            .eclips
            .iter()
            .map(|e| EclipInfo {
                wall_tmap: e.changing_wall_texture,
                dest_tmap: i16::try_from(e.dest_bm).unwrap_or(-1),
                dest_vclip: i16::try_from(e.dest_vclip).unwrap_or(-1),
                dest_size: e.dest_size,
                crit_clip: i16::try_from(e.crit_clip).unwrap_or(-1),
                sound: i16::try_from(e.sound).unwrap_or(-1),
            })
            .collect();
        let tmap_eclip = ham.tmap_info.iter().map(|t| i16::try_from(t.eclip).unwrap_or(-1)).collect();
        let tmap_props = ham
            .tmap_info
            .iter()
            .map(|t| TmapProps { damage: t.damage as f32 / 65536.0, volatile: t.flags & ascent_formats::ham::tmap_flags::VOLATILE != 0 })
            .collect();
        GameTables {
            wall_anims,
            eclips,
            tmap_eclip,
            tmap_props,
            ship,
            ship_guns,
            ship_expl_vclip,
            powerups,
            vclips,
            weapons,
            robots,
            joints,
            objects: objects.clone(),
            model_radii: models.models.iter().map(|m| m.radius).collect(),
            model_submodels: models.models.iter().map(|m| m.submodels.clone()).collect(),
            dying_models: ham.dying_models.iter().map(|&m| model(m)).collect(),
            reactor_guns: ReactorGuns {
                n: u8::try_from(ham.reactor_guns.n_guns).unwrap_or(0).min(4),
                points: ham.reactor_guns.gun_points.map(Vec3::from_fix),
                dirs: ham.reactor_guns.gun_dirs.map(|d| Vec3::from_fix(d).normalized()),
            },
            shareware: false,
        }
    }

    /// Shareware data: the HOG's `bitmaps.bin` (encoded bitmaps.tbl). Without the HOG
    /// the robots have no gun points or joint poses (`shareware_with_hog` has them).
    pub fn shareware(bitmaps_bin: &[u8], pig: &Pig, models: &ModelSet, objects: &ObjectTables) -> Self {
        Self::shareware_inner(bitmaps_bin, None, pig, models, objects)
    }

    /// Shareware data with the HOG, for the robot and player-ship POF data (gun
    /// points, joint animation).
    pub fn shareware_with_hog(bitmaps_bin: &[u8], hog: &Hog, pig: &Pig, models: &ModelSet, objects: &ObjectTables) -> Self {
        Self::shareware_inner(bitmaps_bin, Some(hog), pig, models, objects)
    }

    fn shareware_inner(bitmaps_bin: &[u8], hog: Option<&Hog>, pig: &Pig, models: &ModelSet, objects: &ObjectTables) -> Self {
        let text = decode_bitmaps_bin(bitmaps_bin);
        let frames_of = |name: &str| pig.bitmaps.iter().filter(|b| b.frame.is_some() && b.name().eq_ignore_ascii_case(name)).count().min(255) as u8;
        let textures = parse_textures(&text, frames_of);
        let mut t = GameTables {
            objects: objects.clone(),
            model_radii: models.models.iter().map(|m| m.radius).collect(),
            model_submodels: models.models.iter().map(|m| m.submodels.clone()).collect(),
            dying_models: alloc::vec![None; models.models.len()],
            shareware: true,
            ..Default::default()
        };
        let game_bitmap = |n: &str| pig.find_bitmap(n, None).or_else(|| pig.find_bitmap(n, Some(0))).map_or(0, |i| (i + 1) as u16);
        t.weapons = parse_weapons(&text)
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let Some(w) = w else { return WeaponInfo::unused() };
                WeaponInfo {
                    render: match w.render_type {
                        1 | 0 => {
                            let b = w.bitmap.as_deref().map_or(0, game_bitmap);
                            WeaponRender::Blob { bitmap: b, aspect: aspect_of(pig, b) }
                        }
                        2 => match objects.weapon_models.get(i).copied().flatten() {
                            Some((m, inner)) => WeaponRender::Model { model: m, inner },
                            None => WeaponRender::None,
                        },
                        3 => WeaponRender::Vclip(u16::try_from(w.weapon_vclip).unwrap_or(0)),
                        _ => WeaponRender::None,
                    },
                    persistent: w.persistent,
                    destroyable: w.destroyable,
                    matter: w.matter,
                    bounce: w.bounce,
                    homing: w.homing,
                    flash_vclip: w.flash_vclip,
                    flash_sound: w.flash_sound,
                    flash_size: w.flash_size,
                    robot_hit_vclip: w.robot_hit_vclip,
                    robot_hit_sound: w.robot_hit_sound,
                    wall_hit_vclip: w.wall_hit_vclip,
                    wall_hit_sound: w.wall_hit_sound,
                    impact_size: w.impact_size,
                    blob_size: w.blob_size,
                    fire_count: w.fire_count.max(1),
                    ammo_usage: w.ammo_usage,
                    energy_usage: w.energy_usage,
                    fire_wait: w.fire_wait,
                    strength: w.strength,
                    speed: w.speed,
                    mass: w.mass,
                    drag: w.drag,
                    thrust: w.thrust,
                    lw_ratio: w.lw_ratio,
                    light: w.light,
                    lifetime: w.lifetime,
                    damage_radius: w.damage_radius,
                }
            })
            .collect();
        let robots = parse_robots(&text);
        t.robots = robots
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let r = r.as_ref()?;
                let model = objects.robot_models.get(i).copied().flatten();
                let pof_bytes = hog.and_then(|h| h.get(&r.pof));
                let pof = pof_bytes.and_then(|d| pof::parse(d).ok());
                let mut gun_points = [Vec3::ZERO; MAX_GUNS];
                let mut gun_submodels = [0u8; MAX_GUNS];
                let mut n_guns = 0u8;
                let mut anim_states = [[(0u16, 0u16); N_ANIM_STATES]; MAX_GUNS + 1];
                if let Some(p) = &pof {
                    for g in &p.guns {
                        if let Ok(id) = usize::try_from(g.id) {
                            if id < MAX_GUNS {
                                gun_points[id] = Vec3::from_fix(g.point);
                                gun_submodels[id] = u8::try_from(g.submodel).unwrap_or(0);
                                n_guns = n_guns.max(id as u8 + 1);
                            }
                        }
                    }
                    let parents: Vec<u8> = p.subobjects.iter().map(|s| u8::try_from(s.parent).unwrap_or(255)).collect();
                    let n_models = usize::try_from(p.n_models).unwrap_or(0).min(parents.len());
                    anim_states = set_robot_angles(&mut t.joints, n_models, usize::from(n_guns), &gun_submodels, &parents, &p.anim);
                }
                // Field of view: degrees in the table, the cosine in the game.
                let fov = r.field_of_view.map(|deg| sin_cos(deg.clamp(0.0, 179.0) * (TAU / 360.0)).1);
                Some(RobotInfo {
                    model,
                    n_guns,
                    gun_points,
                    gun_submodels,
                    exp1_vclip: r.exp1_vclip,
                    exp1_sound: r.exp1_sound,
                    exp2_vclip: r.exp2_vclip,
                    exp2_sound: r.exp2_sound,
                    weapon_type: r.weapon_type,
                    contains_robots: r.contains_robots,
                    contains_id: r.contains_id,
                    contains_count: r.contains_count,
                    contains_prob: r.contains_prob,
                    score_value: r.score_value,
                    lighting: r.lighting,
                    strength: r.strength,
                    mass: r.mass,
                    drag: r.drag,
                    field_of_view: fov,
                    firing_wait: r.firing_wait,
                    turn_time: r.turn_time,
                    max_speed: r.max_speed,
                    circle_distance: r.circle_distance,
                    rapidfire_count: r.rapidfire_count,
                    evade_speed: r.evade_speed,
                    cloak_type: r.cloak_type,
                    attack_type: r.attack_type,
                    boss: r.boss,
                    see_sound: r.see_sound,
                    attack_sound: r.attack_sound,
                    claw_sound: r.claw_sound,
                    anim_states,
                })
            })
            .collect();
        if let Some((ship_pof, expl)) = parse_player_ship(&text) {
            t.ship_expl_vclip = i16::try_from(expl).unwrap_or(-1);
            if let Some(p) = hog.and_then(|h| h.get(&ship_pof)).and_then(|d| pof::parse(d).ok()) {
                for g in &p.guns {
                    if let Ok(id) = usize::try_from(g.id) {
                        if id < 8 {
                            t.ship_guns[id] = Vec3::from_fix(g.point);
                        }
                    }
                }
            }
        }
        let text = core::str::from_utf8(&text).unwrap_or("");
        // (kind, params line) waiting for its file-name line
        let mut pending: Option<(u8, String)> = None;
        for raw in text.lines() {
            let line = raw.split(';').next().unwrap_or("").trim();
            let body = line.trim_start_matches('@').trim();
            if body.is_empty() || body.starts_with('!') {
                continue;
            }
            if body.starts_with('$') {
                pending = None;
                let word = body.split_whitespace().next().unwrap_or("");
                match word {
                    "$WCLIP" => pending = Some((0, String::from(body))),
                    "$VCLIP" => pending = Some((1, String::from(body))),
                    "$POWERUP" | "$POWERUP_UNUSED" => t.powerups.push(PowerupInfo {
                        vclip: param(body, "vclip_num").and_then(|v| v.parse().ok()).unwrap_or(-1),
                        hit_sound: param(body, "hit_sound").and_then(|v| v.parse().ok()).unwrap_or(-1),
                        size: param(body, "size").and_then(|v| v.parse().ok()).unwrap_or(3.0),
                        light: param(body, "light").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                    }),
                    "$PLAYER_SHIP" => {
                        let p = |k: &str, d: f32| param(body, k).and_then(|v| v.parse().ok()).unwrap_or(d);
                        let d = PlayerShip::default();
                        t.ship = PlayerShip {
                            mass: p("mass", d.mass),
                            drag: p("drag", d.drag),
                            max_thrust: p("max_thrust", d.max_thrust),
                            reverse_thrust: p("reverse_thrust", d.reverse_thrust),
                            brakes: p("brakes", d.brakes),
                            wiggle: p("wiggle", d.wiggle),
                            max_rotthrust: p("max_rotthrust", d.max_rotthrust),
                        };
                    }
                    _ => {}
                }
                continue;
            }
            let Some((kind, params)) = pending.take() else { continue };
            let file = body.split_whitespace().next().unwrap_or("");
            let name = file.split('.').next().unwrap_or("");
            let num = param(&params, "clip_num").and_then(|v| v.parse::<usize>().ok());
            let time: f32 = param(&params, "time").and_then(|v| v.parse().ok()).unwrap_or(1.0);
            let Some(num) = num.filter(|&n| n < 100) else { continue };
            if kind == 0 {
                // Door frames are consecutive tmaps named `name#k` in the texture list.
                let mut frames: Vec<(u8, u16)> = textures
                    .iter()
                    .enumerate()
                    .filter_map(|(i, tx)| match tx {
                        TblTexture::Frame(n, k) if n.eq_ignore_ascii_case(name) => Some((*k, i as u16)),
                        _ => None,
                    })
                    .collect();
                frames.sort();
                let flag = |k: &str, f: u16| if param(&params, k).is_some_and(|v| v != "0") { f } else { 0 };
                let flags = flag("explodes", wclip_flags::EXPLODES)
                    | flag("blastable", wclip_flags::BLASTABLE)
                    | flag("tmap1_flag", wclip_flags::TMAP1)
                    | flag("hidden", wclip_flags::HIDDEN);
                if t.wall_anims.len() <= num {
                    t.wall_anims.resize(num + 1, None);
                }
                if !frames.is_empty() {
                    t.wall_anims[num] = Some(WallAnim {
                        play_time: time,
                        frames: frames.into_iter().map(|f| f.1).collect(),
                        open_sound: param(&params, "open_sound").and_then(|v| v.parse().ok()).unwrap_or(-1),
                        close_sound: param(&params, "close_sound").and_then(|v| v.parse().ok()).unwrap_or(-1),
                        flags,
                    });
                }
            } else {
                let frames: Vec<u16> = (0..=255u8).map_while(|k| pig.find_bitmap(name, Some(k)).map(|i| (i + 1) as u16)).collect();
                if t.vclips.len() <= num {
                    t.vclips.resize(num + 1, VclipInfo { frame_time: 0.0, frames: Vec::new(), aspect: 1.0, sound: -1, light: 0.0 });
                }
                if !frames.is_empty() {
                    t.vclips[num] = VclipInfo {
                        frame_time: time / frames.len() as f32,
                        aspect: aspect_of(pig, frames[0]),
                        frames,
                        sound: param(&params, "sound_num").and_then(|v| v.parse().ok()).unwrap_or(-1),
                        light: param(&params, "vlighting").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0).max(0.0),
                    };
                }
            }
        }
        // The wall effect clips: what a shot does to a monitor, the fan's hum.
        let eclips = ascent_formats::tbl::shareware_eclips(bitmaps_bin);
        let n_tmaps = textures.len();
        t.tmap_eclip = alloc::vec![-1; n_tmaps];
        t.tmap_props = ascent_formats::tbl::shareware_tmap_info(bitmaps_bin, pig)
            .iter()
            .map(|i| TmapProps { damage: i.damage, volatile: i.flags & ascent_formats::tbl::TMI_VOLATILE != 0 })
            .collect();
        for (i, e) in eclips.iter().enumerate() {
            if let (Ok(ci), Some(slot)) = (i16::try_from(e.clip_num), usize::try_from(e.clip_num).ok()) {
                if t.eclips.len() <= slot {
                    t.eclips.resize(slot + 1, EclipInfo { wall_tmap: -1, dest_tmap: -1, dest_vclip: -1, dest_size: 0.0, crit_clip: -1, sound: -1 });
                }
                t.eclips[slot] = EclipInfo {
                    wall_tmap: i16::try_from(e.tmap).unwrap_or(-1),
                    dest_tmap: e.dest_tmap.and_then(|d| i16::try_from(d).ok()).unwrap_or(-1),
                    dest_vclip: e.dest_vclip,
                    dest_size: e.dest_size,
                    crit_clip: e.crit_clip,
                    sound: e.sound,
                };
                if let Some(x) = t.tmap_eclip.get_mut(e.tmap) {
                    *x = ci;
                }
                let _ = i;
            }
        }
        t
    }

    /// What wall texture `tmap` does when touched (unknown tmaps: nothing).
    pub fn tmap(&self, tmap: u16) -> TmapProps {
        self.tmap_props.get(usize::from(tmap & 0x3FFF)).copied().unwrap_or_default()
    }

    /// The effect clip animating wall texture `tmap`, if any.
    pub fn eclip_of_tmap(&self, tmap: u16) -> Option<&EclipInfo> {
        let i = *self.tmap_eclip.get(usize::from(tmap))?;
        usize::try_from(i).ok().and_then(|i| self.eclips.get(i))
    }

    pub fn wall_anim(&self, clip: i8) -> Option<&WallAnim> {
        usize::try_from(clip).ok().and_then(|c| self.wall_anims.get(c)).and_then(|a| a.as_ref())
    }

    pub fn weapon(&self, id: u8) -> Option<&WeaponInfo> {
        self.weapons.get(usize::from(id))
    }

    pub fn robot(&self, id: u8) -> Option<&RobotInfo> {
        self.robots.get(usize::from(id)).and_then(|r| r.as_ref())
    }

    /// The joint poses of robot `id`'s gun `gun` (or its body, gun = n_guns) in `state`.
    pub fn robot_joints(&self, r: &RobotInfo, gun: usize, state: usize) -> &[JointPos] {
        let (n, off) = r.anim_states[gun.min(MAX_GUNS)][state.min(N_ANIM_STATES - 1)];
        let (n, off) = (usize::from(n), usize::from(off));
        self.joints.get(off..(off + n).min(self.joints.len())).unwrap_or(&[])
    }
}

impl WeaponInfo {
    /// An unused weapon slot (`$WEAPON_UNUSED`, registered-only weapons in shareware).
    pub fn unused() -> Self {
        WeaponInfo {
            render: WeaponRender::None,
            persistent: false,
            destroyable: true,
            matter: false,
            bounce: false,
            homing: false,
            flash_vclip: -1,
            flash_sound: -1,
            flash_size: 0.0,
            robot_hit_vclip: -1,
            robot_hit_sound: -1,
            wall_hit_vclip: -1,
            wall_hit_sound: -1,
            impact_size: 0.0,
            blob_size: 0.0,
            fire_count: 1,
            ammo_usage: 0,
            energy_usage: 0.0,
            fire_wait: 0.25,
            strength: [1.0; NDL_TABLE],
            speed: [10.0; NDL_TABLE],
            mass: 1.0,
            drag: 0.0,
            thrust: 0.0,
            lw_ratio: 10.0,
            light: 0.0,
            lifetime: 12.0,
            damage_radius: 0.0,
        }
    }
}

fn param<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|t| t.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}
