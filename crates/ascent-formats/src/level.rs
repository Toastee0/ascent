//! Compiled Descent 1 levels (registered `*.RDL` and shareware `*.SDL`, level version 1).
//!
//! ```text
//! "LVLP" i32 version i32 minedata_offset i32 gamedata_offset i32 hostagetext_offset
//! @minedata_offset:
//!   u8 compiled_version, n_vertices, n_segments   // i16 each in RDL, i32 each in SDL
//!   n_vertices × (fix x, fix y, fix z)
//!   n_segments × Segment (variable length, see `parse_segment`)
//! @gamedata_offset: objects, walls, triggers, matcens (not parsed yet)
//! ```

use alloc::vec::Vec;

use crate::{Error, Reader, Result};

pub const SIDES: usize = 6;
/// Side `i` uses these 4 of the segment's 8 vertices (Descent's `Side_to_verts`).
pub const SIDE_TO_VERTS: [[usize; 4]; SIDES] =
    [[7, 6, 2, 3], [0, 4, 7, 3], [0, 1, 5, 4], [2, 6, 5, 1], [4, 5, 6, 7], [3, 2, 1, 0]];

/// A vertex in 16.16 fixed point world units.
pub type Fix = i32;
pub type Vertex = [Fix; 3];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Uvl {
    /// Texture coordinates and light in 16.16 fixed; u,v = 1.0 spans one texture.
    pub u: Fix,
    pub v: Fix,
    pub l: Fix,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Side {
    /// Wall number (doors, grates, ...), if any.
    pub wall: Option<u8>,
    pub tmap: u16,
    /// Overlay texture (0 = none). Top 2 bits are the overlay rotation.
    pub tmap2: u16,
    pub uvls: [Uvl; 4],
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Segment {
    /// Neighbouring segment through each side; `None` is solid. (-2 = exit is `Some(EXIT)`.)
    pub children: [Option<i16>; SIDES],
    pub verts: [u16; 8],
    pub special: u8,
    pub matcen: i8,
    pub value: i16,
    pub static_light: Fix,
    pub sides: [Side; SIDES],
}

pub const EXIT: i16 = -2;

/// `Segment::special` values (fuelcen.h `SEGMENT_IS_*`).
pub mod special {
    pub const NOTHING: u8 = 0;
    pub const FUELCEN: u8 = 1;
    pub const REPAIRCEN: u8 = 2;
    pub const CONTROLCEN: u8 = 3;
    pub const ROBOTMAKER: u8 = 4;
}

impl Segment {
    /// A side is drawn (and stores texture data) when it is solid or has a wall (door,
    /// grate, ...). Exit sides (child `EXIT`) are open, like normal connections.
    pub fn side_is_rendered(&self, side: usize) -> bool {
        self.children[side].is_none() || self.sides[side].wall.is_some()
    }
}

pub struct Level {
    pub version: i32,
    pub vertices: Vec<Vertex>,
    pub segments: Vec<Segment>,
    /// Byte range of the not-yet-parsed game data (objects, walls, triggers).
    pub gamedata_range: core::ops::Range<usize>,
}

impl Level {
    /// Parse an RDL or SDL level. Shareware SDL mine data uses the older encoding (32-bit
    /// counts, no presence bitmasks). The mine data must end exactly at the game data
    /// offset, which tells the two encodings apart reliably.
    pub fn parse(data: &[u8]) -> Result<Self> {
        Self::parse_as(data, MineFormat::Compact).or_else(|e| Self::parse_as(data, MineFormat::Old).map_err(|_| e))
    }

    fn parse_as(data: &[u8], format: MineFormat) -> Result<Self> {
        let mut r = Reader::new(data);
        if r.bytes(4, "level signature")? != b"LVLP" {
            return Err(Error::BadMagic { what: "RDL level" });
        }
        let version = r.i32("level version")?;
        let mine_off = offset(r.i32("minedata offset")?, data.len(), "minedata offset")?;
        let game_off = offset(r.i32("gamedata offset")?, data.len(), "gamedata offset")?;

        let mut r = Reader::at(data, mine_off);
        let _compiled_version = r.u8("compiled version")?;
        let mut count = |what| -> Result<usize> {
            let n = match format {
                MineFormat::Compact => i32::from(r.i16(what)?),
                MineFormat::Old => r.i32(what)?,
            };
            Ok(usize::try_from(n).unwrap_or(usize::MAX))
        };
        let n_vertices = count("vertex count")?;
        let n_segments = count("segment count")?;
        if n_vertices > 8 * 900 || n_segments > 900 {
            return Err(Error::Invalid { what: "level vertex/segment count", value: n_vertices as i64 });
        }

        let mut vertices = Vec::with_capacity(n_vertices);
        for _ in 0..n_vertices {
            vertices.push([r.i32("vertex")?, r.i32("vertex")?, r.i32("vertex")?]);
        }
        let mut segments = Vec::with_capacity(n_segments);
        for _ in 0..n_segments {
            let seg = parse_segment(&mut r, format)?;
            if let Some(&v) = seg.verts.iter().find(|&&v| usize::from(v) >= n_vertices) {
                return Err(Error::Invalid { what: "segment vertex index", value: v.into() });
            }
            if let Some(c) = seg.children.iter().flatten().find(|&&c| c != EXIT && (c < 0 || c as usize >= n_segments)) {
                return Err(Error::Invalid { what: "segment child index", value: (*c).into() });
            }
            segments.push(seg);
        }
        if r.pos() != game_off {
            return Err(Error::Invalid { what: "mine data end (expected gamedata offset)", value: r.pos() as i64 });
        }
        Ok(Self { version, vertices, segments, gamedata_range: game_off..data.len() })
    }

    /// The 4 world-space corners of a segment side, in Descent's winding order.
    pub fn side_verts(&self, seg: &Segment, side: usize) -> [Vertex; 4] {
        SIDE_TO_VERTS[side].map(|i| self.vertices[usize::from(seg.verts[i])])
    }
}

#[derive(Clone, Copy)]
enum MineFormat {
    /// Registered RDL: 16-bit counts; child and wall presence bitmasks.
    Compact,
    /// Shareware SDL: 32-bit counts; every child, special and wall slot stored.
    Old,
}

fn offset(v: i32, len: usize, what: &'static str) -> Result<usize> {
    usize::try_from(v).ok().filter(|&o| o <= len).ok_or(Error::Invalid { what, value: v.into() })
}

fn parse_segment(r: &mut Reader, format: MineFormat) -> Result<Segment> {
    let mut s = Segment::default();
    let mask = match format {
        MineFormat::Compact => r.u8("segment child mask")?,
        MineFormat::Old => 0x7F,
    };
    for (side, child) in s.children.iter_mut().enumerate() {
        if mask & (1 << side) != 0 {
            *child = Some(r.i16("segment child")?).filter(|&c| c != -1);
        }
    }
    for v in s.verts.iter_mut() {
        *v = r.u16("segment vertex")?;
    }
    // Bit 6 of the child mask flags "has special data" (fuel center, matcen, ...).
    if mask & (1 << SIDES) != 0 {
        s.special = r.u8("segment special")?;
        s.matcen = r.u8("segment matcen")? as i8;
        s.value = r.i16("segment value")?;
    } else {
        s.matcen = -1;
    }
    s.static_light = i32::from(r.u16("segment static light")?) << 4;

    let wall_mask = match format {
        MineFormat::Compact => r.u8("segment wall mask")?,
        MineFormat::Old => 0x3F,
    };
    for (side, sd) in s.sides.iter_mut().enumerate() {
        if wall_mask & (1 << side) != 0 {
            sd.wall = Some(r.u8("side wall number")?).filter(|&w| w != 255);
        }
    }
    for side in 0..SIDES {
        if !s.side_is_rendered(side) {
            continue;
        }
        let sd = &mut s.sides[side];
        let t = r.u16("side tmap")?;
        sd.tmap = t & 0x7FFF;
        // Compact RDL flags an overlay with bit 15; the old SDL format always stores it.
        if t & 0x8000 != 0 || matches!(format, MineFormat::Old) {
            sd.tmap2 = r.u16("side tmap2")?;
        }
        for uvl in sd.uvls.iter_mut() {
            uvl.u = i32::from(r.i16("uvl u")?) << 5;
            uvl.v = i32::from(r.i16("uvl v")?) << 5;
            uvl.l = i32::from(r.u16("uvl l")?) << 1;
        }
    }
    Ok(s)
}
