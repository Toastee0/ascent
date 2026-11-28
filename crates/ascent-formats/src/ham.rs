//! The HAM game tables embedded at the start of the registered `DESCENT.PIG`
//! (`Pig::ham_range`), in Descent 1's `properties_read_cmp` order:
//!
//! ```text
//! i32 NumTextures, u16 Textures[800], TmapInfo[800] (26 bytes)
//! u8 Sounds[250], AltSounds[250]
//! i32 Num_vclips,       Vclip[70]        (82 bytes)
//! i32 Num_effects,      Eclip[60]        (130 bytes)
//! i32 Num_wall_anims,   Wclip[30]        (66 bytes)
//! i32 N_robot_types,    RobotInfo[30]    (486 bytes, each ends in 0xABCD)
//! i32 N_robot_joints,   JointPos[600]    (8 bytes)
//! i32 N_weapon_types,   WeaponInfo[30]   (115 bytes)
//! i32 N_powerup_types,  PowerupInfo[29]  (16 bytes)
//! i32 N_polygon_models, PolyModel[n] (734 bytes), then the n model data blobs
//! u16 Gauges[80], i32 Dying_modelnums[85], i32 Dead_modelnums[85]
//! u16 ObjBitmaps[210], u16 ObjBitmapPtrs[210]
//! PlayerShip (132 bytes), i32 Num_cockpits, u16 cockpit_bitmap[4]
//! u8 Sounds[250], AltSounds[250]
//! i32 Num_total_object_types, u8 ObjType[100], u8 ObjId[100], fix ObjStrength[100]
//! i32 First_multi_bitmap_num, i32 reactor n_guns, vec gun_points[4], vec gun_dirs[4]
//! i32 exit_modelnum, i32 destroyed_exit_modelnum
//! u16 GameBitmapXlat[1800]                                  // end of the blob
//! ```
//! Order and sizes follow the Descent 1 source release (bm.c / piggy.c) as read by
//! DXX-Rebirth's `properties_read_cmp`; `parse` checks that it consumes the blob
//! exactly and that every robot slot carries its `0xABCD` marker.

use alloc::vec::Vec;

use crate::{c_name, Error, Reader, Result};

pub const MAX_TEXTURES: usize = 800;

#[derive(Debug, Clone, PartialEq)]
pub struct TmapInfo {
    filename: [u8; 13],
    pub flags: u8,
    /// Light emitted by this texture (16.16 fixed).
    pub lighting: i32,
    /// Damage per second when touched (16.16 fixed).
    pub damage: i32,
    /// Effect clip (animated texture) index, or -1.
    pub eclip: i32,
}

impl TmapInfo {
    pub fn filename(&self) -> &str {
        c_name(&self.filename)
    }
}

pub mod tmap_flags {
    pub const VOLATILE: u8 = 1;
    pub const WATER: u8 = 2;
    pub const FORCE_FIELD: u8 = 4;
    pub const GOAL_BLUE: u8 = 8;
    pub const GOAL_RED: u8 = 16;
    pub const GOAL_HOARD: u8 = 32;
}

pub const MAX_SOUNDS: usize = 250;
pub const MAX_VCLIPS: usize = 70;
pub const MAX_EFFECTS: usize = 60;
pub const VCLIP_MAX_FRAMES: usize = 30;
pub const MAX_WALL_ANIMS: usize = 30;
pub const MAX_CLIP_FRAMES: usize = 20;
pub const MAX_ROBOT_TYPES: usize = 30;
pub const MAX_ROBOT_JOINTS: usize = 600;
pub const MAX_WEAPON_TYPES: usize = 30;
pub const MAX_POWERUP_TYPES: usize = 29;
pub const MAX_POLYGON_MODELS: usize = 85;
pub const MAX_SUBMODELS: usize = 10;
pub const MAX_GAUGE_BMS: usize = 80;
pub const MAX_OBJ_BITMAPS: usize = 210;
pub const N_COCKPIT_BITMAPS: usize = 4;
pub const MAX_OBJTYPE: usize = 100;
pub const MAX_CONTROLCEN_GUNS: usize = 4;
pub const MAX_BITMAP_FILES: usize = 1800;
/// Difficulty levels (per-difficulty arrays in robot_info).
pub const NDL: usize = 5;
pub const MAX_GUNS: usize = 8;
pub const N_ANIM_STATES: usize = 5;

pub const ROBOT_INFO_SIZE: usize = 486;
pub const WCLIP_SIZE: usize = 26 + 2 * MAX_CLIP_FRAMES;
pub const WEAPON_INFO_SIZE: usize = 115;
pub const POLYMODEL_SIZE: usize = 734;
pub const PLAYER_SHIP_SIZE: usize = 132;

/// `ObjType` values (the editor's object list).
pub mod ol_type {
    pub const ROBOT: u8 = 1;
    pub const HOSTAGE: u8 = 2;
    pub const POWERUP: u8 = 3;
    pub const CONTROL_CENTER: u8 = 4;
    pub const PLAYER: u8 = 5;
    pub const CLUTTER: u8 = 6;
    pub const EXIT: u8 = 7;
}

/// A video clip: a sequence of game bitmaps (PIG index + 1) played at a fixed rate.
#[derive(Debug, Clone, PartialEq)]
pub struct Vclip {
    /// 16.16 fixed seconds per whole clip / per frame.
    pub play_time: i32,
    pub frame_time: i32,
    pub frames: Vec<u16>,
    /// Descent sound number played when the clip starts (explosions), or -1.
    pub sound: i16,
    /// Light the clip's objects give off (16.16 fixed; `lighting.c`).
    pub light_value: i32,
}

/// An effect clip: animates every wall side using `changing_wall_texture`.
#[derive(Debug, Clone, PartialEq)]
pub struct Eclip {
    pub vc: Vclip,
    /// The tmap number this clip animates (-1 = none).
    pub changing_wall_texture: i16,
    pub changing_object_texture: i16,
    pub flags: i32,
    /// The clip the wall shows once this one is shot out (-1 = none), or `dest_bm` below.
    pub crit_clip: i32,
    /// What the wall shows once this one is shot out (game bitmap, -1 = indestructible).
    pub dest_bm: i32,
    /// The explosion when it is shot out: vclip, the effect clip that replaces it, size.
    pub dest_vclip: i32,
    pub dest_eclip: i32,
    pub dest_size: f32,
    /// The looping sound every wall with this clip makes (-1 = silent).
    pub sound: i32,
}

/// Descent 1's `robot_info` (486 bytes): everything the renderer and the game need.
#[derive(Debug, Clone, PartialEq)]
pub struct RobotInfo {
    pub model_num: i32,
    pub n_guns: i32,
    /// Gun positions in the model's frame (16.16 fixed), on submodel `gun_submodels[i]`.
    pub gun_points: [[i32; 3]; MAX_GUNS],
    pub gun_submodels: [u8; MAX_GUNS],
    pub exp1_vclip: i16,
    pub exp1_sound: i16,
    pub exp2_vclip: i16,
    pub exp2_sound: i16,
    pub weapon_type: i16,
    /// What the robot drops when destroyed: powerup (or robot) id, maximum count,
    /// probability in sixteenths, and the type (`OBJ_ROBOT` = 2, else a powerup).
    pub contains_id: u8,
    pub contains_count: u8,
    pub contains_prob: u8,
    pub contains_type: u8,
    pub score_value: i32,
    /// 16.16 fixed.
    pub lighting: i32,
    pub strength: i32,
    pub mass: i32,
    pub drag: i32,
    /// Per difficulty level (16.16 fixed): cosine of the field of view, seconds between
    /// shots, seconds for a full turn, damage per shot (unused), shields (unused),
    /// maximum speed, distance at which the robot circles the player.
    pub field_of_view: [i32; NDL],
    pub firing_wait: [i32; NDL],
    pub turn_time: [i32; NDL],
    pub fire_power: [i32; NDL],
    pub shield: [i32; NDL],
    pub max_speed: [i32; NDL],
    pub circle_distance: [i32; NDL],
    pub rapidfire_count: [u8; NDL],
    pub evade_speed: [u8; NDL],
    /// 0 never, 1 always, 2 except when firing.
    pub cloak_type: u8,
    /// 0 fires, 1 charges and claws (the green "lunge" robots).
    pub attack_type: u8,
    pub boss_flag: u8,
    pub see_sound: u8,
    pub attack_sound: u8,
    pub claw_sound: u8,
    /// Per gun+1 and animation state: (n_joints, offset into the joint table).
    pub anim_states: [[(i16, i16); N_ANIM_STATES]; MAX_GUNS + 1],
}

/// Descent 1's `weapon_info` (115 packed bytes), one per weapon id.
#[derive(Debug, Clone, PartialEq)]
pub struct WeaponInfo {
    /// `WEAPON_RENDER_*`: -1 none, 0 laser (unused), 1 blob, 2 polygon model, 3 vclip.
    pub render_type: i8,
    pub model_num: i8,
    pub model_num_inner: i8,
    /// Goes on after hitting something (fusion).
    pub persistent: u8,
    pub flash_vclip: i8,
    pub flash_sound: i16,
    pub robot_hit_vclip: i8,
    pub robot_hit_sound: i16,
    pub wall_hit_vclip: i8,
    pub wall_hit_sound: i16,
    pub fire_count: u8,
    pub ammo_usage: u8,
    pub weapon_vclip: i8,
    pub destroyable: u8,
    pub matter: u8,
    pub bounce: u8,
    pub homing_flag: u8,
    /// 16.16 fixed.
    pub energy_usage: i32,
    pub fire_wait: i32,
    /// Game bitmap index of the blob / laser bitmap.
    pub bitmap: u16,
    pub blob_size: i32,
    pub flash_size: i32,
    pub impact_size: i32,
    pub strength: [i32; NDL],
    pub speed: [i32; NDL],
    pub mass: i32,
    pub drag: i32,
    pub thrust: i32,
    pub po_len_to_width_ratio: i32,
    pub light: i32,
    pub lifetime: i32,
    pub damage_radius: i32,
    /// Cockpit weapon-box picture (game bitmap index).
    pub picture: u16,
}

/// One robot joint pose (`jointpos`): submodel number and its angles (pitch, bank,
/// heading) in Descent's 16-bit angle units (65536 = a full turn).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JointPos {
    pub jointnum: i16,
    pub angles: [i16; 3],
}

pub const N_PLAYER_GUNS: usize = 8;

/// Descent 1's `player_ship` (132 bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerShip {
    pub model_num: i32,
    pub expl_vclip_num: i32,
    /// 16.16 fixed.
    pub mass: i32,
    pub drag: i32,
    pub max_thrust: i32,
    pub reverse_thrust: i32,
    pub brakes: i32,
    pub wiggle: i32,
    pub max_rotthrust: i32,
    /// Gun positions in the ship's frame (16.16 fixed): 0-1 lasers, 2-3 quad lasers,
    /// 4-5 missiles, 6 centre (vulcan, spreadfire, flares), 7 bombs / smart / mega.
    pub gun_points: [[i32; 3]; N_PLAYER_GUNS],
}

/// The reactor's guns (`N_controlcen_guns`, `controlcen_gun_points`,
/// `controlcen_gun_dirs`), in the reactor model's frame (16.16 fixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReactorGuns {
    pub n_guns: i32,
    pub gun_points: [[i32; 3]; MAX_CONTROLCEN_GUNS],
    pub gun_dirs: [[i32; 3]; MAX_CONTROLCEN_GUNS],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerupInfo {
    pub vclip_num: i32,
    pub hit_sound: i32,
    /// Sprite radius (16.16 fixed).
    pub size: i32,
    pub light: i32,
}

/// A polygon model: header (`polymodel`) plus its interpreted data (an opcode stream,
/// see `ascent-render`'s `model` module).
#[derive(Debug, Clone, PartialEq)]
pub struct PolyModel {
    pub n_models: u8,
    pub data: Vec<u8>,
    /// Offset of each submodel's code within `data`.
    pub submodel_ptrs: [i32; MAX_SUBMODELS],
    /// Submodel origin relative to its parent (16.16 fixed).
    pub submodel_offsets: [[i32; 3]; MAX_SUBMODELS],
    pub submodel_norms: [[i32; 3]; MAX_SUBMODELS],
    pub submodel_pnts: [[i32; 3]; MAX_SUBMODELS],
    pub submodel_rads: [i32; MAX_SUBMODELS],
    /// 255 = none (the root).
    pub submodel_parents: [u8; MAX_SUBMODELS],
    pub mins: [i32; 3],
    pub maxs: [i32; 3],
    /// Bounding radius (16.16 fixed); robots use it as their size.
    pub rad: i32,
    pub n_textures: u8,
    /// First entry in `Ham::obj_bitmap_ptrs`.
    pub first_texture: u16,
    /// Lower-detail model number + 1 (0 = none).
    pub simpler_model: u8,
}

#[derive(Default)]
pub struct Ham {
    /// `textures[tmap_num]` is a game bitmap index: PIG bitmap `index - 1` (0 is "bogus").
    pub textures: Vec<u16>,
    pub tmap_info: Vec<TmapInfo>,
    /// All 70 video clips (explosions, powerup and hostage animations...). The stored
    /// `Num_vclips` is 0 in the registered data, so every slot is kept; unused slots
    /// have no frames.
    pub vclips: Vec<Vclip>,
    /// Effect clips: animated wall textures (fans, force fields, lava, monitors...).
    pub eclips: Vec<Eclip>,
    pub robots: Vec<RobotInfo>,
    /// `Robot_joints[N_robot_joints]`: poses indexed by `RobotInfo::anim_states`.
    pub joints: Vec<JointPos>,
    /// `Weapon_info[N_weapon_types]`, by weapon id.
    pub weapons: Vec<WeaponInfo>,
    pub powerups: Vec<PowerupInfo>,
    pub models: Vec<PolyModel>,
    /// `Dying_modelnums[85]` / `Dead_modelnums[85]`: the model a model turns into while
    /// exploding / once destroyed, or -1.
    pub dying_models: Vec<i32>,
    pub dead_models: Vec<i32>,
    /// The player ship (flight constants and gun points); `None` if the tables failed.
    pub player_ship: Option<PlayerShip>,
    /// The reactor's guns.
    pub reactor_guns: ReactorGuns,
    /// Game bitmap indices of model textures, indexed through `obj_bitmap_ptrs`.
    pub obj_bitmaps: Vec<u16>,
    pub obj_bitmap_ptrs: Vec<u16>,
    pub player_model: i32,
    /// `(ObjType, ObjId)` pairs. The reactor's model is the `ObjId` of the
    /// `OL_CONTROL_CENTER` entry.
    pub obj_types: Vec<(u8, u8)>,
    pub exit_model: i32,
    pub destroyed_exit_model: i32,
    /// `Gauges[80]`: game bitmap index (PIG index + 1) of each cockpit/HUD gauge
    /// bitmap, indexed by Descent's `GAUGE_*` numbers (see `ascent-render::hud`).
    pub gauges: Vec<u16>,
    /// `cockpit_bitmap[4]`: full cockpit, rear view, status bar, (unused) as game
    /// bitmap indices; only the first `Num_cockpits` are kept.
    pub cockpit_bitmaps: Vec<u16>,
    /// `weapon_info[i].picture` (cockpit weapon-box picture, game bitmap index) for
    /// each live weapon type.
    pub weapon_pictures: Vec<u16>,
    /// Why the object tables (wall anims onwards) could not be read, and the blob
    /// offset they start at. The texture tables are still valid; the object fields are
    /// then empty.
    pub object_tables_error: Option<(Error, usize)>,
}

fn read_vclip(r: &mut Reader) -> Result<Vclip> {
    let play_time = r.i32("vclip play time")?;
    let num_frames = r.i32("vclip frame count")?;
    let frame_time = r.i32("vclip frame time")?;
    let _flags = r.i32("vclip flags")?;
    let sound = r.i16("vclip sound")?;
    let mut frames = [0u16; VCLIP_MAX_FRAMES];
    for f in frames.iter_mut() {
        *f = r.u16("vclip frame")?;
    }
    let light_value = r.i32("vclip light")?;
    // Unused slots in the fixed-size tables have num_frames = -1.
    let n = if num_frames < 0 {
        0
    } else {
        usize::try_from(num_frames)
            .ok()
            .filter(|&n| n <= VCLIP_MAX_FRAMES)
            .ok_or(Error::Invalid { what: "vclip frame count", value: num_frames.into() })?
    };
    Ok(Vclip { play_time, frame_time, frames: frames[..n].to_vec(), sound, light_value })
}

fn vec3(r: &mut Reader, what: &'static str) -> Result<[i32; 3]> {
    Ok([r.i32(what)?, r.i32(what)?, r.i32(what)?])
}

fn vecs<const N: usize>(r: &mut Reader, what: &'static str) -> Result<[[i32; 3]; N]> {
    let mut out = [[0; 3]; N];
    for v in out.iter_mut() {
        *v = vec3(r, what)?;
    }
    Ok(out)
}

fn ints<const N: usize>(r: &mut Reader, what: &'static str) -> Result<[i32; N]> {
    let mut out = [0; N];
    for v in out.iter_mut() {
        *v = r.i32(what)?;
    }
    Ok(out)
}

/// One 486-byte `robot_info`, plus whether its `always_0xabcd` marker is set.
fn read_robot(r: &mut Reader) -> Result<(RobotInfo, bool)> {
    let start = r.pos();
    let model_num = r.i32("robot model")?;
    let n_guns = r.i32("robot guns")?;
    let gun_points = vecs::<MAX_GUNS>(r, "robot gun points")?;
    let gun_submodels = r.array::<MAX_GUNS>("robot gun submodels")?;
    let exp1_vclip = r.i16("robot exp1 vclip")?;
    let exp1_sound = r.i16("robot exp1 sound")?;
    let exp2_vclip = r.i16("robot exp2 vclip")?;
    let exp2_sound = r.i16("robot exp2 sound")?;
    let weapon_type = r.i16("robot weapon")?;
    let [contains_id, contains_count, contains_prob, contains_type] = r.array::<4>("robot contains")?;
    let score_value = r.i32("robot score")?;
    let lighting = r.i32("robot lighting")?;
    let strength = r.i32("robot strength")?;
    let mass = r.i32("robot mass")?;
    let drag = r.i32("robot drag")?;
    let field_of_view = ints::<NDL>(r, "robot field of view")?;
    let firing_wait = ints::<NDL>(r, "robot firing wait")?;
    let turn_time = ints::<NDL>(r, "robot turn time")?;
    let fire_power = ints::<NDL>(r, "robot fire power")?;
    let shield = ints::<NDL>(r, "robot shield")?;
    let max_speed = ints::<NDL>(r, "robot max speed")?;
    let circle_distance = ints::<NDL>(r, "robot circle distance")?;
    let rapidfire_count = r.array::<NDL>("robot rapidfire count")?;
    let evade_speed = r.array::<NDL>("robot evade speed")?;
    let cloak_type = r.u8("robot cloak")?;
    let attack_type = r.u8("robot attack")?;
    let boss_flag = r.u8("robot boss")?;
    let see_sound = r.u8("robot see sound")?;
    let attack_sound = r.u8("robot attack sound")?;
    let claw_sound = r.u8("robot claw sound")?;
    let mut anim_states = [[(0i16, 0i16); N_ANIM_STATES]; MAX_GUNS + 1];
    for gun in anim_states.iter_mut() {
        for st in gun.iter_mut() {
            *st = (r.i16("robot joint count")?, r.i16("robot joint offset")?);
        }
    }
    let magic = r.i32("robot always_0xabcd")?;
    debug_assert_eq!(r.pos() - start, ROBOT_INFO_SIZE);
    let ri = RobotInfo {
        model_num,
        n_guns,
        gun_points,
        gun_submodels,
        exp1_vclip,
        exp1_sound,
        exp2_vclip,
        exp2_sound,
        weapon_type,
        contains_id,
        contains_count,
        contains_prob,
        contains_type,
        score_value,
        lighting,
        strength,
        mass,
        drag,
        field_of_view,
        firing_wait,
        turn_time,
        fire_power,
        shield,
        max_speed,
        circle_distance,
        rapidfire_count,
        evade_speed,
        cloak_type,
        attack_type,
        boss_flag,
        see_sound,
        attack_sound,
        claw_sound,
        anim_states,
    };
    Ok((ri, magic == 0xABCD))
}

/// One 115-byte packed `weapon_info`.
fn read_weapon(r: &mut Reader) -> Result<WeaponInfo> {
    let start = r.pos();
    let w = WeaponInfo {
        render_type: r.u8("weapon render type")? as i8,
        model_num: r.u8("weapon model")? as i8,
        model_num_inner: r.u8("weapon inner model")? as i8,
        persistent: r.u8("weapon persistent")?,
        flash_vclip: r.u8("weapon flash vclip")? as i8,
        flash_sound: r.i16("weapon flash sound")?,
        robot_hit_vclip: r.u8("weapon robot hit vclip")? as i8,
        robot_hit_sound: r.i16("weapon robot hit sound")?,
        wall_hit_vclip: r.u8("weapon wall hit vclip")? as i8,
        wall_hit_sound: r.i16("weapon wall hit sound")?,
        fire_count: r.u8("weapon fire count")?,
        ammo_usage: r.u8("weapon ammo usage")?,
        weapon_vclip: r.u8("weapon vclip")? as i8,
        destroyable: r.u8("weapon destroyable")?,
        matter: r.u8("weapon matter")?,
        bounce: r.u8("weapon bounce")?,
        homing_flag: {
            let h = r.u8("weapon homing")?;
            r.bytes(3, "weapon padding")?;
            h
        },
        energy_usage: r.i32("weapon energy usage")?,
        fire_wait: r.i32("weapon fire wait")?,
        bitmap: r.u16("weapon bitmap")?,
        blob_size: r.i32("weapon blob size")?,
        flash_size: r.i32("weapon flash size")?,
        impact_size: r.i32("weapon impact size")?,
        strength: ints::<NDL>(r, "weapon strength")?,
        speed: ints::<NDL>(r, "weapon speed")?,
        mass: r.i32("weapon mass")?,
        drag: r.i32("weapon drag")?,
        thrust: r.i32("weapon thrust")?,
        po_len_to_width_ratio: r.i32("weapon length/width")?,
        light: r.i32("weapon light")?,
        lifetime: r.i32("weapon lifetime")?,
        damage_radius: r.i32("weapon damage radius")?,
        picture: r.u16("weapon picture")?,
    };
    debug_assert_eq!(r.pos() - start, WEAPON_INFO_SIZE);
    Ok(w)
}

/// One 734-byte `polymodel` header; returns it with its data size.
fn read_polymodel_header(r: &mut Reader) -> Result<(PolyModel, usize)> {
    let start = r.pos();
    let n_models = r.i32("model submodel count")?;
    let size = r.i32("model data size")?;
    r.bytes(4, "model data pointer")?;
    let submodel_ptrs = ints::<MAX_SUBMODELS>(r, "submodel ptrs")?;
    let submodel_offsets = vecs::<MAX_SUBMODELS>(r, "submodel offsets")?;
    let submodel_norms = vecs::<MAX_SUBMODELS>(r, "submodel norms")?;
    let submodel_pnts = vecs::<MAX_SUBMODELS>(r, "submodel points")?;
    let submodel_rads = ints::<MAX_SUBMODELS>(r, "submodel radii")?;
    let submodel_parents = r.array::<MAX_SUBMODELS>("submodel parents")?;
    let _submodel_mins = vecs::<MAX_SUBMODELS>(r, "submodel mins")?;
    let _submodel_maxs = vecs::<MAX_SUBMODELS>(r, "submodel maxs")?;
    let mins = vec3(r, "model mins")?;
    let maxs = vec3(r, "model maxs")?;
    let rad = r.i32("model radius")?;
    let n_textures = r.u8("model texture count")?;
    let first_texture = r.u16("model first texture")?;
    let simpler_model = r.u8("model simpler")?;
    debug_assert_eq!(r.pos() - start, POLYMODEL_SIZE);
    let n_models = u8::try_from(n_models)
        .ok()
        .filter(|&n| (1..=MAX_SUBMODELS as u8).contains(&n))
        .ok_or(Error::Invalid { what: "model submodel count", value: n_models.into() })?;
    let size = usize::try_from(size)
        .ok()
        .filter(|&n| n > 0 && n < 1 << 20)
        .ok_or(Error::Invalid { what: "model data size", value: size.into() })?;
    let pm = PolyModel {
        n_models,
        data: Vec::new(),
        submodel_ptrs,
        submodel_offsets,
        submodel_norms,
        submodel_pnts,
        submodel_rads,
        submodel_parents,
        mins,
        maxs,
        rad,
        n_textures,
        first_texture,
        simpler_model,
    };
    Ok((pm, size))
}

impl Ham {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let n = count(r.i32("HAM texture count")?, MAX_TEXTURES, "HAM texture count")?;
        // Both tables are stored at their full MAX_TEXTURES size; only the first `n` are live.
        let mut textures = Vec::with_capacity(n);
        for i in 0..MAX_TEXTURES {
            let b = r.u16("HAM texture bitmap index")?;
            if i < n {
                textures.push(b);
            }
        }
        let mut tmap_info = Vec::with_capacity(n);
        for i in 0..MAX_TEXTURES {
            let t = TmapInfo {
                filename: r.array("tmap filename")?,
                flags: r.u8("tmap flags")?,
                lighting: r.i32("tmap lighting")?,
                damage: r.i32("tmap damage")?,
                eclip: r.i32("tmap eclip")?,
            };
            if i < n {
                tmap_info.push(t);
            }
        }
        // Sound remap tables, then the vclips and the effect clips.
        r.bytes(2 * MAX_SOUNDS, "HAM sound tables")?;
        count(r.i32("HAM vclip count")?, MAX_VCLIPS, "HAM vclip count")?;
        let mut vclips = Vec::with_capacity(MAX_VCLIPS);
        for _ in 0..MAX_VCLIPS {
            vclips.push(read_vclip(&mut r)?);
        }
        let n_eclips = count(r.i32("HAM eclip count")?, MAX_EFFECTS, "HAM eclip count")?;
        let mut eclips = Vec::with_capacity(n_eclips);
        for i in 0..MAX_EFFECTS {
            let vc = read_vclip(&mut r)?;
            let _time_left = r.i32("eclip time left")?;
            let _frame_count = r.i32("eclip frame count")?;
            let changing_wall_texture = r.i16("eclip wall texture")?;
            let changing_object_texture = r.i16("eclip object texture")?;
            let flags = r.i32("eclip flags")?;
            let crit_clip = r.i32("eclip crit clip")?;
            let dest_bm = r.i32("eclip dest bitmap")?;
            let dest_vclip = r.i32("eclip dest vclip")?;
            let dest_eclip = r.i32("eclip dest eclip")?;
            let dest_size = r.i32("eclip dest size")? as f32 / 65536.0;
            let sound = r.i32("eclip sound")?;
            // segnum, sidenum: the one wall a critical clip is on, set at run time.
            r.bytes(2 * 4, "eclip wall")?;
            if i < n_eclips {
                eclips.push(Eclip { vc, changing_wall_texture, changing_object_texture, flags, crit_clip, dest_bm, dest_vclip, dest_eclip, dest_size, sound });
            }
        }
        let mut ham = Self { textures, tmap_info, vclips, eclips, ..Default::default() };
        // The object tables are not needed to draw walls: a data set whose tables do
        // not match this layout still loads, without objects.
        let at = r.pos();
        if let Err(e) = ham.parse_object_tables(&mut r) {
            ham = Self { object_tables_error: Some((e, at)), ..Self::with_walls_only(ham) };
        }
        Ok(ham)
    }

    fn with_walls_only(h: Self) -> Self {
        Self { textures: h.textures, tmap_info: h.tmap_info, vclips: h.vclips, eclips: h.eclips, ..Default::default() }
    }

    /// Wall anims .. GameBitmapXlat (everything after the effect clips).
    fn parse_object_tables(&mut self, r: &mut Reader) -> Result<()> {
        // Door animations: not needed yet.
        count(r.i32("HAM wall anim count")?, MAX_WALL_ANIMS, "HAM wall anim count")?;
        r.bytes(MAX_WALL_ANIMS * WCLIP_SIZE, "HAM wall anims")?;

        let n_robots = count(r.i32("HAM robot count")?, MAX_ROBOT_TYPES, "HAM robot count")?;
        let mut robots = Vec::with_capacity(n_robots);
        for i in 0..MAX_ROBOT_TYPES {
            let (ri, magic_ok) = read_robot(r)?;
            if i < n_robots {
                if !magic_ok {
                    return Err(Error::Invalid { what: "robot_info always_0xabcd", value: i as i64 });
                }
                robots.push(ri);
            }
        }
        let n_joints = count(r.i32("HAM joint count")?, MAX_ROBOT_JOINTS, "HAM joint count")?;
        let mut joints = Vec::with_capacity(n_joints);
        for i in 0..MAX_ROBOT_JOINTS {
            let jointnum = r.i16("HAM joint number")?;
            let angles = [r.i16("HAM joint pitch")?, r.i16("HAM joint bank")?, r.i16("HAM joint heading")?];
            if i < n_joints {
                joints.push(JointPos { jointnum, angles });
            }
        }
        let n_weapons = count(r.i32("HAM weapon count")?, MAX_WEAPON_TYPES, "HAM weapon count")?;
        let mut weapons = Vec::with_capacity(n_weapons);
        for i in 0..MAX_WEAPON_TYPES {
            let w = read_weapon(r)?;
            if i < n_weapons {
                weapons.push(w);
            }
        }
        let weapon_pictures = weapons.iter().map(|w| w.picture).collect();

        let n_powerups = count(r.i32("HAM powerup count")?, MAX_POWERUP_TYPES, "HAM powerup count")?;
        let mut powerups = Vec::with_capacity(n_powerups);
        for i in 0..MAX_POWERUP_TYPES {
            let p = PowerupInfo {
                vclip_num: r.i32("powerup vclip")?,
                hit_sound: r.i32("powerup sound")?,
                size: r.i32("powerup size")?,
                light: r.i32("powerup light")?,
            };
            if i < n_powerups {
                powerups.push(p);
            }
        }

        // Only the live polygon models are stored: all headers, then all data blobs.
        let n_models = count(r.i32("HAM model count")?, MAX_POLYGON_MODELS, "HAM model count")?;
        let mut models = Vec::with_capacity(n_models);
        let mut sizes = Vec::with_capacity(n_models);
        for _ in 0..n_models {
            let (m, size) = read_polymodel_header(r)?;
            models.push(m);
            sizes.push(size);
        }
        for (m, size) in models.iter_mut().zip(sizes) {
            m.data = r.bytes(size, "model data")?.to_vec();
        }

        let mut gauges = Vec::with_capacity(MAX_GAUGE_BMS);
        for _ in 0..MAX_GAUGE_BMS {
            gauges.push(r.u16("HAM gauges")?);
        }
        let mut dying_models = Vec::with_capacity(MAX_POLYGON_MODELS);
        for _ in 0..MAX_POLYGON_MODELS {
            dying_models.push(r.i32("HAM dying models")?);
        }
        let mut dead_models = Vec::with_capacity(MAX_POLYGON_MODELS);
        for _ in 0..MAX_POLYGON_MODELS {
            dead_models.push(r.i32("HAM dead models")?);
        }
        let mut obj_bitmaps = Vec::with_capacity(MAX_OBJ_BITMAPS);
        for _ in 0..MAX_OBJ_BITMAPS {
            obj_bitmaps.push(r.u16("ObjBitmaps")?);
        }
        let mut obj_bitmap_ptrs = Vec::with_capacity(MAX_OBJ_BITMAPS);
        for _ in 0..MAX_OBJ_BITMAPS {
            obj_bitmap_ptrs.push(r.u16("ObjBitmapPtrs")?);
        }
        let player_model = r.i32("player ship model")?;
        let expl_vclip_num = r.i32("player ship explosion vclip")?;
        let [mass, drag, max_thrust, reverse_thrust, brakes, wiggle, max_rotthrust] = ints::<7>(r, "player ship constants")?;
        let gun_points = vecs::<N_PLAYER_GUNS>(r, "player ship gun points")?;
        let player_ship = PlayerShip { model_num: player_model, expl_vclip_num, mass, drag, max_thrust, reverse_thrust, brakes, wiggle, max_rotthrust, gun_points };
        let n_cockpits = count(r.i32("HAM cockpit count")?, N_COCKPIT_BITMAPS, "HAM cockpit count")?;
        let mut cockpit_bitmaps = Vec::with_capacity(n_cockpits);
        for i in 0..N_COCKPIT_BITMAPS {
            let b = r.u16("HAM cockpit bitmaps")?;
            if i < n_cockpits {
                cockpit_bitmaps.push(b);
            }
        }
        r.bytes(2 * MAX_SOUNDS, "HAM sound tables (again)")?;
        let n_types = count(r.i32("HAM object type count")?, MAX_OBJTYPE, "HAM object type count")?;
        let types = r.bytes(MAX_OBJTYPE, "ObjType")?;
        let ids = r.bytes(MAX_OBJTYPE, "ObjId")?;
        let obj_types = types.iter().zip(ids).take(n_types).map(|(&t, &i)| (t, i)).collect();
        r.bytes(4 * MAX_OBJTYPE, "ObjStrength")?;
        let _first_multi_bitmap = r.i32("First_multi_bitmap_num")?;
        let mut reactor_guns = ReactorGuns { n_guns: r.i32("reactor gun count")?, ..Default::default() };
        for p in &mut reactor_guns.gun_points {
            *p = vec3(r, "reactor gun point")?;
        }
        for d in &mut reactor_guns.gun_dirs {
            *d = vec3(r, "reactor gun direction")?;
        }
        let exit_model = r.i32("exit model")?;
        let destroyed_exit_model = r.i32("destroyed exit model")?;
        // The PIG then stores GameBitmapXlat[1800] (identity in the shipped data): skipped.
        r.bytes(2 * MAX_BITMAP_FILES, "GameBitmapXlat")?;
        if r.remaining() != 0 {
            return Err(Error::Invalid { what: "HAM trailing bytes", value: r.remaining() as i64 });
        }
        self.robots = robots;
        self.joints = joints;
        self.weapons = weapons;
        self.powerups = powerups;
        self.models = models;
        self.dying_models = dying_models;
        self.dead_models = dead_models;
        self.player_ship = Some(player_ship);
        self.reactor_guns = reactor_guns;
        self.obj_bitmaps = obj_bitmaps;
        self.obj_bitmap_ptrs = obj_bitmap_ptrs;
        self.player_model = player_model;
        self.obj_types = obj_types;
        self.exit_model = exit_model;
        self.destroyed_exit_model = destroyed_exit_model;
        self.gauges = gauges;
        self.cockpit_bitmaps = cockpit_bitmaps;
        self.weapon_pictures = weapon_pictures;
        Ok(())
    }

    /// Game bitmap indices (PIG index + 1) of a model's textures, in the order the
    /// model data's texture numbers use: `ObjBitmaps[ObjBitmapPtrs[first_texture + i]]`.
    pub fn model_textures(&self, model: usize) -> Vec<u16> {
        let Some(m) = self.models.get(model) else { return Vec::new() };
        (0..usize::from(m.n_textures))
            .map(|i| {
                self.obj_bitmap_ptrs
                    .get(usize::from(m.first_texture) + i)
                    .and_then(|&p| self.obj_bitmaps.get(usize::from(p)))
                    .copied()
                    .unwrap_or(0)
            })
            .collect()
    }

    /// The reactor's polygon model (`ObjId` of the `OL_CONTROL_CENTER` object type).
    pub fn reactor_model(&self) -> Option<usize> {
        self.obj_types.iter().find(|t| t.0 == ol_type::CONTROL_CENTER).map(|t| usize::from(t.1))
    }

    /// First frame (game bitmap index) of a vclip.
    pub fn vclip_first_frame(&self, vclip: usize) -> Option<u16> {
        self.vclips.get(vclip).and_then(|v| v.frames.first()).copied()
    }
}

fn count(n: i32, max: usize, what: &'static str) -> Result<usize> {
    usize::try_from(n).ok().filter(|&n| n <= max).ok_or(Error::Invalid { what, value: n.into() })
}

/// Byte offset of `Sounds[MAX_SOUNDS]` in the HAM blob: after `NumTextures`,
/// `Textures[800]` (u16) and `TmapInfo[800]` (26 bytes each).
pub const SOUNDS_OFFSET: usize = 4 + 2 * MAX_TEXTURES + 26 * MAX_TEXTURES;

/// Descent's sound remap tables from a HAM blob (`&pig[pig.ham_range]`): `Sounds[250]`
/// and `AltSounds[250]` (low-memory substitutes). `Sounds[n]` is the PIG sound index
/// of Descent sound number `n`; 255 = no sound.
pub fn sound_tables(ham: &[u8]) -> Result<(&[u8], &[u8])> {
    let mut r = Reader::at(ham, SOUNDS_OFFSET);
    Ok((r.bytes(MAX_SOUNDS, "HAM Sounds")?, r.bytes(MAX_SOUNDS, "HAM AltSounds")?))
}
