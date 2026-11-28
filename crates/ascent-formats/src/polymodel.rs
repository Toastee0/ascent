//! Decoding of Descent 1 polygon model data (`PolyModel::data`): an interpreted stream
//! of 16-bit opcodes, all little-endian, vectors as three 16.16 fixed values.
//!
//! ```text
//! 0 EOF
//! 1 DEFPOINTS   u16 op, u16 n, vec points[n]                            -> point list [0, n)
//! 7 DEFP_START  u16 op, u16 n, u16 start, u16 pad, vec points[n]        -> [start, start + n)
//! 2 FLATPOLY    u16 op, u16 n, vec point, vec normal, u16 color, u16 verts[n] (padded to odd)
//! 3 TMAPPOLY    as FLATPOLY with u16 texture instead of color, then uvl uvls[n] (fix u, v, l)
//! 4 SORTNORM    u16 op, u16 pad, vec normal, vec point, u16 front, u16 back   (32 bytes)
//! 5 RODBM       u16 op, u16 bitmap, vec top, fix top_width, vec bot, fix bot_width (36)
//! 6 SUBCALL     u16 op, u16 anim_index, vec offset, u16 code_offset, u16 pad    (20)
//! 8 GLOW        u16 op, u16 glow_index                                          (4)
//! ```
//! `SORTNORM` and `SUBCALL` offsets are relative to the opcode's own position. The
//! vertex index list holds `n` entries padded to an odd count, so that list plus the
//! 30-byte header keeps the uvls 4-byte aligned.

use crate::{Error, Reader, Result};

pub mod op {
    pub const EOF: u16 = 0;
    pub const DEFPOINTS: u16 = 1;
    pub const FLATPOLY: u16 = 2;
    pub const TMAPPOLY: u16 = 3;
    pub const SORTNORM: u16 = 4;
    pub const RODBM: u16 = 5;
    pub const SUBCALL: u16 = 6;
    pub const DEFP_START: u16 = 7;
    pub const GLOW: u16 = 8;
}

/// Descent's `MAX_POINTS_PER_POLY`.
pub const MAX_POINTS_PER_POLY: usize = 25;
/// Descent 1's `MAX_POLYGON_VECS` (size of the interpreter's point list).
pub const MAX_POLYGON_VECS: usize = 1000;

pub type FixVec = [i32; 3];

/// A polygon of a model: `verts[i]` index the point list; `uvls` only for TMAPPOLY.
#[derive(Debug, Clone, Copy)]
pub struct Poly<'a> {
    pub point: FixVec,
    pub normal: FixVec,
    /// Model texture number (TMAPPOLY) or colour (FLATPOLY: a palette index in the
    /// registered HAM, RGB555 in POF files until `ModelSet::remap_flat_colors`).
    pub value: u16,
    verts: &'a [u8],
    uvls: Option<&'a [u8]>,
    pub n: usize,
}

impl Poly<'_> {
    pub fn vert(&self, i: usize) -> usize {
        usize::from(u16::from_le_bytes([self.verts[2 * i], self.verts[2 * i + 1]]))
    }
    /// (u, v, l) of corner `i` in 16.16 fixed (TMAPPOLY only).
    pub fn uvl(&self, i: usize) -> Option<[i32; 3]> {
        let u = self.uvls?;
        let f = |k: usize| i32::from_le_bytes(u[12 * i + 4 * k..12 * i + 4 * k + 4].try_into().unwrap());
        Some([f(0), f(1), f(2)])
    }
    pub fn textured(&self) -> bool {
        self.uvls.is_some()
    }
}

/// One decoded instruction.
#[derive(Debug, Clone, Copy)]
pub enum Op<'a> {
    Eof,
    /// Points `start..start + n`, raw (`point(i)`).
    DefPoints { start: usize, n: usize, raw: &'a [u8] },
    Poly(Poly<'a>),
    /// Draw `back` then `front` if the eye is in front of the plane, else the reverse.
    /// Absolute offsets into the model data.
    SortNorm { normal: FixVec, point: FixVec, front: usize, back: usize },
    Rod { bitmap: u16, top: FixVec, top_width: i32, bot: FixVec, bot_width: i32 },
    /// Run the code at `code` (absolute) translated by `offset`, rotated by
    /// `anim_angles[anim]`.
    SubCall { anim: u16, offset: FixVec, code: usize },
    Glow(u16),
}

impl Op<'_> {
    /// Point `i` of a `DefPoints` op.
    pub fn point(raw: &[u8], i: usize) -> FixVec {
        let f = |k: usize| i32::from_le_bytes(raw[12 * i + 4 * k..12 * i + 4 * k + 4].try_into().unwrap());
        [f(0), f(1), f(2)]
    }
}

fn vec(r: &mut Reader) -> Result<FixVec> {
    Ok([r.i32("model vector")?, r.i32("model vector")?, r.i32("model vector")?])
}

/// Decode the instruction at `at`; returns it and its size in bytes.
pub fn decode(data: &[u8], at: usize) -> Result<(Op<'_>, usize)> {
    let mut r = Reader::at(data, at);
    let opcode = r.u16("model opcode")?;
    if opcode == op::EOF {
        return Ok((Op::Eof, 2));
    }
    let sub = usize::from(r.u16("model opcode count")?);
    let rel = |o: u16| -> Result<usize> {
        let a = at + usize::from(o);
        if a + 2 <= data.len() && o != 0 {
            Ok(a)
        } else {
            Err(Error::Invalid { what: "model code offset", value: a as i64 })
        }
    };
    Ok(match opcode {
        op::DEFPOINTS => {
            let raw = r.bytes(12 * sub, "model points")?;
            (Op::DefPoints { start: 0, n: sub, raw }, 4 + 12 * sub)
        }
        op::DEFP_START => {
            let start = usize::from(r.u16("model point start")?);
            r.u16("model pad")?;
            let raw = r.bytes(12 * sub, "model points")?;
            (Op::DefPoints { start, n: sub, raw }, 8 + 12 * sub)
        }
        op::FLATPOLY | op::TMAPPOLY => {
            if !(3..=MAX_POINTS_PER_POLY).contains(&sub) {
                return Err(Error::Invalid { what: "model polygon vertex count", value: sub as i64 });
            }
            let point = vec(&mut r)?;
            let normal = vec(&mut r)?;
            let value = r.u16("model polygon texture/colour")?;
            let padded = (sub & !1) + 1;
            let verts = r.bytes(2 * padded, "model polygon vertices")?;
            let uvls = if opcode == op::TMAPPOLY { Some(r.bytes(12 * sub, "model polygon uvls")?) } else { None };
            let size = 30 + 2 * padded + if uvls.is_some() { 12 * sub } else { 0 };
            (Op::Poly(Poly { point, normal, value, verts: &verts[..2 * sub], uvls, n: sub }), size)
        }
        op::SORTNORM => {
            let normal = vec(&mut r)?;
            let point = vec(&mut r)?;
            let front = rel(r.u16("sortnorm front")?)?;
            let back = rel(r.u16("sortnorm back")?)?;
            (Op::SortNorm { normal, point, front, back }, 32)
        }
        op::RODBM => {
            let bitmap = sub as u16;
            let top = vec(&mut r)?;
            let top_width = r.i32("rod width")?;
            let bot = vec(&mut r)?;
            let bot_width = r.i32("rod width")?;
            (Op::Rod { bitmap, top, top_width, bot, bot_width }, 36)
        }
        op::SUBCALL => {
            let offset = vec(&mut r)?;
            let code = rel(r.u16("subcall offset")?)?;
            r.u16("subcall pad")?;
            (Op::SubCall { anim: sub as u16, offset, code }, 20)
        }
        op::GLOW => (Op::Glow(sub as u16), 4),
        other => return Err(Error::Invalid { what: "model opcode", value: other.into() }),
    })
}

/// Totals from `validate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModelStats {
    pub textured_polys: u32,
    pub flat_polys: u32,
    pub sortnorms: u32,
    pub subcalls: u32,
    pub rods: u32,
    /// Highest point index defined + 1.
    pub points: usize,
}

/// Walk every code path of a model (as Descent's `g3_validate_polygon_model` does),
/// checking that all instructions decode, offsets stay inside the data, polygons only
/// use defined points and texture numbers are below `n_textures`.
pub fn validate(data: &[u8], n_textures: usize) -> Result<ModelStats> {
    let mut st = ModelStats::default();
    walk(data, 0, n_textures, &mut st, 0)?;
    Ok(st)
}

fn walk(data: &[u8], mut at: usize, n_textures: usize, st: &mut ModelStats, depth: u32) -> Result<()> {
    if depth > 64 {
        return Err(Error::Invalid { what: "model nesting depth", value: depth.into() });
    }
    loop {
        let (op, size) = decode(data, at)?;
        match op {
            Op::Eof => return Ok(()),
            Op::DefPoints { start, n, .. } => {
                if start + n > MAX_POLYGON_VECS {
                    return Err(Error::Invalid { what: "model point count", value: (start + n) as i64 });
                }
                st.points = st.points.max(start + n);
            }
            Op::Poly(p) => {
                if let Some(i) = (0..p.n).map(|i| p.vert(i)).find(|&v| v >= st.points) {
                    return Err(Error::Invalid { what: "model polygon vertex", value: i as i64 });
                }
                if p.textured() {
                    st.textured_polys += 1;
                    if usize::from(p.value) >= n_textures {
                        return Err(Error::Invalid { what: "model texture number", value: p.value.into() });
                    }
                } else {
                    st.flat_polys += 1;
                }
            }
            Op::SortNorm { front, back, .. } => {
                st.sortnorms += 1;
                walk(data, front, n_textures, st, depth + 1)?;
                walk(data, back, n_textures, st, depth + 1)?;
            }
            Op::Rod { bitmap, .. } => {
                st.rods += 1;
                if usize::from(bitmap) >= n_textures {
                    return Err(Error::Invalid { what: "model rod bitmap", value: bitmap.into() });
                }
            }
            Op::SubCall { code, .. } => {
                st.subcalls += 1;
                walk(data, code, n_textures, st, depth + 1)?;
            }
            Op::Glow(_) => {}
        }
        at += size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn w(d: &mut Vec<u8>, v: &[u16]) {
        v.iter().for_each(|x| d.extend_from_slice(&x.to_le_bytes()));
    }
    fn l(d: &mut Vec<u8>, v: &[i32]) {
        v.iter().for_each(|x| d.extend_from_slice(&x.to_le_bytes()));
    }

    #[test]
    fn decodes_and_validates() {
        let mut d = Vec::new();
        w(&mut d, &[op::DEFPOINTS, 3]);
        l(&mut d, &[0, 0, 0, 65536, 0, 0, 0, 65536, 0]);
        let tri = d.len();
        w(&mut d, &[op::TMAPPOLY, 3]);
        l(&mut d, &[0, 0, 0, 0, 0, -65536]);
        w(&mut d, &[1, 0, 1, 2]); // texture 1, verts 0 1 2 (3 is already odd)
        l(&mut d, &[0, 0, 0, 65536, 0, 0, 0, 65536, 0]);
        w(&mut d, &[op::EOF]);
        let (o, size) = decode(&d, tri).unwrap();
        assert_eq!(size, 30 + 6 + 36);
        let Op::Poly(p) = o else { panic!() };
        assert_eq!((p.n, p.value, p.vert(2)), (3, 1, 2));
        assert_eq!(p.uvl(1), Some([65536, 0, 0]));
        assert_eq!(validate(&d, 2).unwrap().textured_polys, 1);
        assert!(validate(&d, 1).is_err(), "texture 1 out of range");
        assert!(validate(&d[..d.len() - 2], 2).is_err(), "missing EOF");
    }
}
