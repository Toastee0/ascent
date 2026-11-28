//! The game data block of a level (`Level::gamedata_range`): objects, walls, triggers,
//! matcens. Parsed so far: the whole object list (type, id, segment, placement, render
//! info; the player start is object 0 in every shipped level), the wall table (type
//! and flags per wall), the triggers, the reactor's door links and the matcens.
//!
//! Objects are variable-length records read in sequence from `object_offset`
//! (gamesave.c `read_object`):
//! ```text
//! u8 type, id, control_type, movement_type, render_type, flags
//! i16 segnum, vec pos, mat orient (rvec, uvec, fvec), fix size, shields, vec last_pos
//! u8 contains_type, contains_id, contains_count
//! movement: physics -> vec velocity, thrust; fix mass, drag, brakes; vec rotvel,
//!           rotthrust; i16 turnroll; u16 flags (64 bytes) | spinning -> vec spin_rate
//! control:  ai -> u8 behavior, u8 flags[11], i16 hide_segment, hide_index,
//!           path_length, cur_path_index, [version <= 25: i16 follow start/end]
//!           | explosion -> fix spawn, delete; i16 delete_objnum
//!           | weapon -> i16 parent_type, parent_num; i32 parent_signature
//!           | light -> fix intensity | powerup -> [version >= 25: i32 count]
//! render:   polyobj/morph -> i32 model, angvec anim_angles[10], i32 subobj_flags,
//!           i32 tmap_override | fireball/hostage/powerup/weapon vclip -> i32 vclip,
//!           fix frametime, u8 framenum
//! ```
//!
//! ```text
//! i16 signature (0x6705)  i16 version  i32 sizeof
//! char mine_filename[15]  i32 level  i32 player_offset  i32 player_sizeof
//! i32 object_offset  i32 object_howmany  i32 object_sizeof
//! i32 walls_offset   i32 walls_howmany   i32 walls_sizeof
//! ... doors, triggers, links, control, matcens (offset/howmany/sizeof each)
//! ```
//! Offsets are relative to the start of the level file, not of the game data block.

use alloc::vec::Vec;

use crate::level::Fix;
use crate::{Error, Reader, Result};

pub const SIGNATURE: i16 = 0x6705;
pub const OBJ_PLAYER: u8 = 4;

/// Wall types (`wall.type`).
pub mod wall_type {
    pub const NORMAL: u8 = 0;
    pub const BLASTABLE: u8 = 1;
    pub const DOOR: u8 = 2;
    /// Looks solid, but can be flown through.
    pub const ILLUSION: u8 = 3;
    /// Not drawn at all: just a trigger surface.
    pub const OPEN: u8 = 4;
    pub const CLOSED: u8 = 5;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wall {
    pub segment: i32,
    pub side: i32,
    pub hps: Fix,
    pub linked_wall: i32,
    pub kind: u8,
    pub flags: u8,
    pub state: u8,
    pub trigger: i8,
    pub clip_num: i8,
    pub keys: u8,
}

/// Position and orientation of an object as stored in the level (16.16 fixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub segment: i16,
    pub pos: [Fix; 3],
    /// Rows: right, up, forward (Descent's `vms_matrix` rvec/uvec/fvec).
    pub orient: [[Fix; 3]; 3],
}

/// Object types (`obj.type`).
pub mod obj_type {
    pub const WALL: u8 = 0;
    pub const FIREBALL: u8 = 1;
    pub const ROBOT: u8 = 2;
    pub const HOSTAGE: u8 = 3;
    pub const PLAYER: u8 = 4;
    pub const WEAPON: u8 = 5;
    pub const CAMERA: u8 = 6;
    pub const POWERUP: u8 = 7;
    pub const DEBRIS: u8 = 8;
    /// The reactor.
    pub const CNTRLCEN: u8 = 9;
    pub const FLARE: u8 = 10;
    pub const CLUTTER: u8 = 11;
    pub const GHOST: u8 = 12;
    pub const LIGHT: u8 = 13;
    pub const COOP: u8 = 14;
}

/// Render types (`obj.render_type`).
pub mod render_type {
    pub const NONE: u8 = 0;
    pub const POLYOBJ: u8 = 1;
    pub const FIREBALL: u8 = 2;
    pub const LASER: u8 = 3;
    pub const HOSTAGE: u8 = 4;
    pub const POWERUP: u8 = 5;
    pub const MORPH: u8 = 6;
    pub const WEAPON_VCLIP: u8 = 7;
}

/// Control types (`obj.control_type`) that carry extra data.
pub mod control_type {
    pub const NONE: u8 = 0;
    pub const AI: u8 = 1;
    pub const EXPLOSION: u8 = 2;
    pub const FLYING: u8 = 4;
    pub const SLEW: u8 = 5;
    pub const FLYTHROUGH: u8 = 6;
    pub const WEAPON: u8 = 9;
    pub const REPAIRCEN: u8 = 10;
    pub const MORPH: u8 = 11;
    pub const DEBRIS: u8 = 12;
    pub const POWERUP: u8 = 13;
    pub const LIGHT: u8 = 14;
    pub const REMOTE: u8 = 15;
    pub const CNTRLCEN: u8 = 16;
}

/// Movement types (`obj.movement_type`).
pub mod movement_type {
    pub const NONE: u8 = 0;
    pub const PHYSICS: u8 = 1;
    pub const SPINNING: u8 = 3;
}

/// How an object is drawn, with the data stored for that render type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderInfo {
    None,
    /// A polygon model (`RT_POLYOBJ` / `RT_MORPH`). For robots and the reactor the game
    /// replaces `model` with the one from the HAM tables.
    Polyobj {
        model: i32,
        /// Per-submodel joint angles (pitch, bank, heading; 16-bit fixed angles).
        anim_angles: [[i16; 3]; 10],
        subobj_flags: i32,
        /// Texture override (tmap number) for every polygon, or -1.
        tmap_override: i32,
    },
    /// A sprite animation (`RT_FIREBALL`, `RT_HOSTAGE`, `RT_POWERUP`, `RT_WEAPON_VCLIP`).
    Vclip { vclip: i32, frametime: Fix, framenum: u8 },
    /// `RT_LASER`: drawn from the weapon tables.
    Laser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Object {
    /// `obj_type::*`
    pub kind: u8,
    /// Robot / powerup / ... number within its type. (Descent 1 maps robot ids >= 24
    /// to `id % 24`; that is left to the caller.)
    pub id: u8,
    pub control: u8,
    pub movement: u8,
    /// `render_type::*`
    pub render: u8,
    pub flags: u8,
    pub placement: Placement,
    /// Radius (16.16 fixed).
    pub size: Fix,
    pub shields: Fix,
    /// What the object drops: (type, id, count).
    pub contains: (u8, u8, u8),
    pub render_info: RenderInfo,
    /// Robots (`control_type::AI`): the editor's behaviour (`AIB_*`, 0x80 still, 0x81
    /// normal, 0x82 hide, 0x83 run from, 0x84 follow path, 0x85 station) and the
    /// segment to hide in / return to (-1 none). 0 / -1 for other objects.
    pub ai_behavior: u8,
    pub ai_hide_segment: i16,
}

pub struct GameData {
    pub version: i16,
    /// Object 0 when it is the player (it is in every shipped level).
    pub player: Option<Placement>,
    pub objects: Vec<Object>,
    pub walls: Vec<Wall>,
    /// Wall triggers (`Wall::trigger` indexes this).
    pub triggers: Vec<Trigger>,
    /// Doors opened when the reactor is destroyed: (segment, side).
    pub reactor_links: Vec<(i16, i16)>,
    /// Robot generators (`RobotCenters`); a segment's `matcen` indexes this.
    pub matcens: Vec<Matcen>,
}

/// A robot generator record (fuelcen.h `matcen_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Matcen {
    /// Bit i: robot type i may be made.
    pub robot_flags: u32,
    /// Unused by the game (16.16 fixed).
    pub hit_points: Fix,
    pub interval: Fix,
    /// The segment it is attached to.
    pub segment: i16,
    /// Index in the level's station list (the game recomputes it from the segments).
    pub fuelcen_num: i16,
}

impl GameData {
    /// `level` is the whole level file; `range` its `gamedata_range`.
    pub fn parse(level: &[u8], range: core::ops::Range<usize>) -> Result<Self> {
        let mut r = Reader::at(level, range.start);
        if r.i16("gamedata signature")? != SIGNATURE {
            return Err(Error::BadMagic { what: "level game data" });
        }
        let version = r.i16("gamedata version")?;
        r.bytes(4 + 15 + 4 + 4 + 4, "gamedata header")?;
        let mut table = |what| -> Result<(usize, usize, usize)> {
            let o = r.i32(what)?;
            let n = r.i32(what)?;
            let s = r.i32(what)?;
            let conv = |v: i32| usize::try_from(v).map_err(|_| Error::Invalid { what, value: v.into() });
            Ok((conv(o)?, conv(n)?, conv(s)?))
        };
        let (obj_off, obj_n, _obj_size) = table("object table")?;
        let (wall_off, wall_n, wall_size) = table("wall table")?;
        let _doors = table("door table")?;
        let (trig_off, trig_n, trig_size) = table("trigger table")?;
        let _links = table("link table")?;
        let (ctrl_off, ctrl_n, ctrl_size) = table("control center table")?;
        let matcen_table = table("matcen table").ok();

        let mut objects = Vec::with_capacity(obj_n.min(1000));
        let mut r = Reader::at(level, obj_off);
        for _ in 0..obj_n {
            objects.push(read_object(&mut r, version)?);
        }
        let player = objects.first().filter(|o| o.kind == OBJ_PLAYER).map(|o| o.placement);

        let mut walls = Vec::with_capacity(wall_n);
        if wall_n > 0 && wall_size < 24 {
            return Err(Error::Invalid { what: "wall record size", value: wall_size as i64 });
        }
        for i in 0..wall_n {
            let mut r = Reader::at(level, wall_off + i * wall_size);
            walls.push(Wall {
                segment: r.i32("wall segment")?,
                side: r.i32("wall side")?,
                hps: r.i32("wall hps")?,
                linked_wall: r.i32("wall link")?,
                kind: r.u8("wall type")?,
                flags: r.u8("wall flags")?,
                state: r.u8("wall state")?,
                trigger: r.u8("wall trigger")? as i8,
                clip_num: r.u8("wall clip")? as i8,
                keys: r.u8("wall keys")?,
            });
        }
        let triggers = read_triggers(level, trig_off, trig_n, trig_size)?;
        // One control center trigger record: the doors the reactor's destruction opens.
        let reactor_links = if ctrl_n > 0 && ctrl_size >= 2 + 4 * MAX_WALLS_PER_LINK {
            read_links(&mut Reader::at(level, ctrl_off), "control center trigger")?
        } else {
            Vec::new()
        };
        // Matcens are optional extras: a missing or odd table leaves the list empty.
        let matcens = matcen_table.and_then(|(o, n, s)| read_matcens(level, o, n, s).ok()).unwrap_or_default();
        Ok(Self { version, player, objects, walls, triggers, reactor_links, matcens })
    }
}

/// Wall links per trigger (`MAX_WALLS_PER_LINK`).
pub const MAX_WALLS_PER_LINK: usize = 10;

/// Descent 1 trigger flags (`trigger.flags`, v25 and earlier).
pub mod trigger_flags {
    /// Open (toggle) the linked doors.
    pub const CONTROL_DOORS: u16 = 1;
    pub const SHIELD_DAMAGE: u16 = 2;
    pub const ENERGY_DRAIN: u16 = 4;
    /// End of level.
    pub const EXIT: u16 = 8;
    /// Fires once only.
    pub const ONE_SHOT: u16 = 32;
    /// Turn on the linked segments' robot generators.
    pub const MATCEN: u16 = 64;
    pub const ILLUSION_OFF: u16 = 128;
    pub const SECRET_EXIT: u16 = 256;
    pub const ILLUSION_ON: u16 = 512;
}

/// A wall trigger (switch.h `trigger`): what happens when the player flies through (or
/// shoots) the wall that refers to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    /// `trigger_flags::*`
    pub flags: u16,
    /// Shield damage / energy drain amount (16.16 fixed).
    pub value: Fix,
    /// Linked (segment, side) pairs.
    pub links: Vec<(i16, i16)>,
}

fn read_links(r: &mut Reader, what: &'static str) -> Result<Vec<(i16, i16)>> {
    let n = r.i16(what)?;
    let mut segs = [0i16; MAX_WALLS_PER_LINK];
    for s in segs.iter_mut() {
        *s = r.i16(what)?;
    }
    let mut sides = [0i16; MAX_WALLS_PER_LINK];
    for s in sides.iter_mut() {
        *s = r.i16(what)?;
    }
    let n = usize::try_from(n).unwrap_or(0).min(MAX_WALLS_PER_LINK);
    Ok(segs.iter().zip(sides.iter()).take(n).map(|(&a, &b)| (a, b)).collect())
}

/// Version 25 trigger records (every shipped Descent 1 level):
/// `u8 type (unused), i16 flags, fix value, fix time, u8 link_num, i16 num_links,
/// i16 seg[10], i16 side[10]` (54 bytes).
fn read_triggers(level: &[u8], off: usize, n: usize, size: usize) -> Result<Vec<Trigger>> {
    const V25_SIZE: usize = 1 + 2 + 4 + 5 + 2 + 4 * MAX_WALLS_PER_LINK;
    if n == 0 {
        return Ok(Vec::new());
    }
    if size < V25_SIZE {
        return Err(Error::Invalid { what: "trigger record size", value: size as i64 });
    }
    let mut out = Vec::with_capacity(n.min(100));
    for i in 0..n {
        let mut r = Reader::at(level, off + i * size);
        r.u8("trigger type")?;
        let flags = r.u16("trigger flags")?;
        let value = r.i32("trigger value")?;
        r.bytes(5, "trigger time/link")?;
        out.push(Trigger { flags, value, links: read_links(&mut r, "trigger links")? });
    }
    Ok(out)
}

/// `matcen_info` records: version 25 and earlier `i32 robot_flags, fix hit_points,
/// fix interval, i16 segnum, i16 fuelcen_num` (16 bytes); version 26 (20 bytes) adds a
/// second flags word after the first.
fn read_matcens(level: &[u8], off: usize, n: usize, size: usize) -> Result<Vec<Matcen>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if size < 16 || n > 100 {
        return Err(Error::Invalid { what: "matcen record size", value: size as i64 });
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let mut r = Reader::at(level, off + i * size);
        let robot_flags = r.i32("matcen robot flags")? as u32;
        if size >= 20 {
            r.i32("matcen robot flags 2")?;
        }
        out.push(Matcen {
            robot_flags,
            hit_points: r.i32("matcen hit points")?,
            interval: r.i32("matcen interval")?,
            segment: r.i16("matcen segment")?,
            fuelcen_num: r.i16("matcen fuelcen")?,
        });
    }
    Ok(out)
}

fn vector(r: &mut Reader, what: &'static str) -> Result<[Fix; 3]> {
    Ok([r.i32(what)?, r.i32(what)?, r.i32(what)?])
}

fn read_object(r: &mut Reader, version: i16) -> Result<Object> {
    let kind = r.u8("object type")?;
    let id = r.u8("object id")?;
    let control = r.u8("object control type")?;
    let movement = r.u8("object movement type")?;
    let render = r.u8("object render type")?;
    let flags = r.u8("object flags")?;
    let segment = r.i16("object segment")?;
    let pos = vector(r, "object position")?;
    let orient = [vector(r, "object orientation")?, vector(r, "object orientation")?, vector(r, "object orientation")?];
    let size = r.i32("object size")?;
    let shields = r.i32("object shields")?;
    let _last_pos = vector(r, "object last position")?;
    let contains = (r.u8("object contains type")?, r.u8("object contains id")?, r.u8("object contains count")?);
    match movement {
        movement_type::NONE => {}
        // velocity, thrust, mass, drag, brakes, rotvel, rotthrust, turnroll, flags
        movement_type::PHYSICS => drop(r.bytes(12 + 12 + 4 + 4 + 4 + 12 + 12 + 2 + 2, "object physics")?),
        movement_type::SPINNING => drop(r.bytes(12, "object spin rate")?),
        m => return Err(Error::Invalid { what: "object movement type", value: m.into() }),
    }
    let (mut ai_behavior, mut ai_hide_segment) = (0u8, -1i16);
    match control {
        // behavior, flags[11], hide_segment, hide_index, path_length, cur_path_index
        control_type::AI => {
            ai_behavior = r.u8("object AI behavior")?;
            r.bytes(11, "object AI flags")?;
            ai_hide_segment = r.i16("object AI hide segment")?;
            r.bytes(3 * 2, "object AI path")?;
            if version <= 25 {
                r.bytes(4, "object AI follow path")?;
            }
        }
        control_type::EXPLOSION => drop(r.bytes(4 + 4 + 2, "object explosion info")?),
        control_type::WEAPON => drop(r.bytes(2 + 2 + 4, "object weapon info")?),
        control_type::LIGHT => drop(r.bytes(4, "object light info")?),
        control_type::POWERUP => {
            if version >= 25 {
                r.bytes(4, "object powerup count")?;
            }
        }
        control_type::NONE | control_type::FLYING | control_type::DEBRIS | control_type::SLEW | control_type::CNTRLCEN => {}
        c => return Err(Error::Invalid { what: "object control type", value: c.into() }),
    }
    let render_info = match render {
        render_type::NONE => RenderInfo::None,
        render_type::POLYOBJ | render_type::MORPH => {
            let model = r.i32("object model")?;
            let mut anim_angles = [[0i16; 3]; 10];
            for a in anim_angles.iter_mut() {
                *a = [r.i16("object anim angle")?, r.i16("object anim angle")?, r.i16("object anim angle")?];
            }
            let subobj_flags = r.i32("object subobj flags")?;
            let tmap_override = r.i32("object tmap override")?;
            RenderInfo::Polyobj { model, anim_angles, subobj_flags, tmap_override }
        }
        render_type::FIREBALL | render_type::HOSTAGE | render_type::POWERUP | render_type::WEAPON_VCLIP => RenderInfo::Vclip {
            vclip: r.i32("object vclip")?,
            frametime: r.i32("object vclip frame time")?,
            framenum: r.u8("object vclip frame")?,
        },
        render_type::LASER => RenderInfo::Laser,
        t => return Err(Error::Invalid { what: "object render type", value: t.into() }),
    };
    Ok(Object {
        kind,
        id,
        control,
        movement,
        render,
        flags,
        placement: Placement { segment, pos, orient },
        size,
        shields,
        contains,
        render_info,
        ai_behavior,
        ai_hide_segment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn i32s(d: &mut Vec<u8>, v: &[i32]) {
        v.iter().for_each(|x| d.extend_from_slice(&x.to_le_bytes()));
    }

    /// Header fields shared by every object record, up to and including `contains`.
    fn object_head(d: &mut Vec<u8>, kind_ctrl_move_render: [u8; 4], seg: i16, pos: [i32; 3]) {
        let [k, c, m, r] = kind_ctrl_move_render;
        d.extend_from_slice(&[k, 3, c, m, r, 0]);
        d.extend_from_slice(&seg.to_le_bytes());
        i32s(d, &pos);
        i32s(d, &[65536, 0, 0, 0, 65536, 0, 0, 0, 65536]);
        i32s(d, &[5 * 65536, 100 * 65536, 0, 0, 0]); // size, shields, last_pos
        d.extend_from_slice(&[0, 0, 0]);
    }

    #[test]
    fn parses_objects_and_walls() {
        let mut d = vec![0u8; 10]; // fake level prefix
        let start = d.len();
        d.extend_from_slice(&SIGNATURE.to_le_bytes());
        d.extend_from_slice(&25i16.to_le_bytes());
        d.extend_from_slice(&[0; 31]);
        let obj_off = start + 35 + 24 + 48;
        let (player_len, powerup_len) = (215, 92);
        let wall_off = obj_off + player_len + powerup_len;
        let trig_off = wall_off + 24;
        i32s(&mut d, &[obj_off as i32, 2, 264, wall_off as i32, 1, 24]);
        // doors, triggers (1), links, control center (none)
        i32s(&mut d, &[0, 0, 16, trig_off as i32, 1, 54, 0, 0, 0, 0, 0, 42]);
        // Player: slew control, physics movement, polygon model.
        object_head(&mut d, [OBJ_PLAYER, control_type::SLEW, movement_type::PHYSICS, render_type::POLYOBJ], 7, [1, 2, 3]);
        d.extend_from_slice(&[0; 64]);
        i32s(&mut d, &[43]);
        d.extend_from_slice(&[0; 60]);
        i32s(&mut d, &[0, -1]);
        assert_eq!(d.len(), obj_off + player_len);
        // Powerup: count (version 25), vclip render info.
        object_head(&mut d, [obj_type::POWERUP, control_type::POWERUP, movement_type::NONE, render_type::POWERUP], 9, [4, 5, 6]);
        i32s(&mut d, &[1, 36, 0]);
        d.push(2);
        assert_eq!(d.len(), wall_off);
        i32s(&mut d, &[3, 5, 100, -1]);
        d.extend_from_slice(&[2, 8, 0, 0xFF, 4, 1, 0, 0]);
        assert_eq!(d.len(), trig_off);
        // Trigger: open doors, value 0, 2 links (seg 5 side 1, seg 6 side 3).
        d.push(0);
        d.extend_from_slice(&trigger_flags::CONTROL_DOORS.to_le_bytes());
        d.extend_from_slice(&[0; 4 + 5]);
        d.extend_from_slice(&2i16.to_le_bytes());
        for v in [5i16, 6, 0, 0, 0, 0, 0, 0, 0, 0, 1, 3, 0, 0, 0, 0, 0, 0, 0, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }

        let g = GameData::parse(&d, start..d.len()).unwrap();
        assert_eq!(g.triggers.len(), 1);
        assert_eq!(g.triggers[0].flags, trigger_flags::CONTROL_DOORS);
        assert_eq!(g.triggers[0].links, vec![(5, 1), (6, 3)]);
        assert!(g.reactor_links.is_empty());
        let p = g.player.unwrap();
        assert_eq!(p.segment, 7);
        assert_eq!(p.pos, [1, 2, 3]);
        assert_eq!(p.orient[2], [0, 0, 65536]);
        assert_eq!(g.objects.len(), 2);
        assert!(matches!(g.objects[0].render_info, RenderInfo::Polyobj { model: 43, tmap_override: -1, .. }));
        let pw = &g.objects[1];
        assert_eq!((pw.kind, pw.id, pw.placement.segment, pw.size), (obj_type::POWERUP, 3, 9, 5 * 65536));
        assert_eq!(pw.render_info, RenderInfo::Vclip { vclip: 36, frametime: 0, framenum: 2 });
        assert_eq!(g.walls.len(), 1);
        assert_eq!((g.walls[0].segment, g.walls[0].side, g.walls[0].kind, g.walls[0].trigger), (3, 5, wall_type::DOOR, -1));
    }
}
