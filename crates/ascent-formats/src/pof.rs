//! Standalone polygon model files (`*.pof`, shareware HOG). The registered game has
//! the same models compiled into the HAM tables (`ham::PolyModel`).
//!
//! ```text
//! "PSPO" i16 version (6..8)
//! chunks: u32 id, i32 len, data[len]
//!   "OHDR": i32 n_models, fix radius, vec mins, vec maxs
//!   "SOBJ": i16 n, i16 parent, vec norm, vec pnt, vec offset, fix rad, i32 code offset
//!   "TXTR": i16 n, n NUL-terminated texture names
//!   "IDTA": the interpreter data (same opcode stream as `PolyModel::data`)
//!   "GUNS": i32 n, then per gun: i16 id, i16 submodel, vec point, [vec dir (v7+)]
//!   "ANIM": i16 n_frames, then per submodel, per frame: angvec (3 x i16: p, b, h)
//! ```
//! `SOBJ`, `GUNS` and `ANIM` feed the game: robot gun points and joint poses (the
//! registered HAM carries the same data compiled into `robot_info` / `Robot_joints`).

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Error, Reader, Result};

/// A submodel (`SOBJ`): its parent and offset in the parent's frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PofSubObject {
    pub parent: i16,
    /// 16.16 fixed.
    pub offset: [i32; 3],
    pub radius: i32,
    /// Offset of the submodel's code in the IDTA data.
    pub ptr: i32,
}

/// A gun (`GUNS`): where it sits, on which submodel, and where it points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PofGun {
    pub id: i16,
    pub submodel: i16,
    /// 16.16 fixed, in the submodel's frame.
    pub point: [i32; 3],
    pub dir: [i32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pof<'a> {
    pub version: i16,
    pub n_models: i32,
    /// Bounding radius (16.16 fixed).
    pub radius: i32,
    /// Interpreter data.
    pub data: &'a [u8],
    /// Texture names from the TXTR chunk (informational; the game takes texture lists
    /// from bitmaps.tbl).
    pub textures: Vec<String>,
    /// `subobjects[i]` is submodel `i` (the root has parent -1 / 255).
    pub subobjects: Vec<PofSubObject>,
    pub guns: Vec<PofGun>,
    /// Animation frames (Descent's 5 states), `anim[submodel][frame]` = (p, b, h) in
    /// 16-bit angle units. Empty when the model has no ANIM chunk.
    pub anim: Vec<Vec<[i16; 3]>>,
}

const fn tag(s: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*s)
}

pub fn parse(file: &[u8]) -> Result<Pof<'_>> {
    let mut r = Reader::new(file);
    if r.u32("POF signature")? != tag(b"PSPO") {
        return Err(Error::BadMagic { what: "POF model" });
    }
    let version = r.i16("POF version")?;
    if !(6..=8).contains(&version) {
        return Err(Error::Invalid { what: "POF version", value: version.into() });
    }
    let mut pof = Pof { version, n_models: 0, radius: 0, data: &[], textures: Vec::new(), subobjects: Vec::new(), guns: Vec::new(), anim: Vec::new() };
    let vec = |c: &mut Reader, what: &'static str| -> Result<[i32; 3]> { Ok([c.i32(what)?, c.i32(what)?, c.i32(what)?]) };
    while r.remaining() >= 8 {
        let id = r.u32("POF chunk id")?;
        let len = r.i32("POF chunk length")?;
        let len = usize::try_from(len).map_err(|_| Error::Invalid { what: "POF chunk length", value: len.into() })?;
        let body = r.bytes(len, "POF chunk")?;
        let mut c = Reader::new(body);
        match id {
            x if x == tag(b"OHDR") => {
                pof.n_models = c.i32("POF submodel count")?;
                pof.radius = c.i32("POF radius")?;
            }
            x if x == tag(b"SOBJ") => {
                let n = c.i16("POF submodel number")?;
                let parent = c.i16("POF submodel parent")?;
                let _norm = vec(&mut c, "POF submodel normal")?;
                let _pnt = vec(&mut c, "POF submodel point")?;
                let offset = vec(&mut c, "POF submodel offset")?;
                let radius = c.i32("POF submodel radius")?;
                let ptr = c.i32("POF submodel code offset")?;
                let n = usize::try_from(n).ok().filter(|&n| n < 10).ok_or(Error::Invalid { what: "POF submodel number", value: n.into() })?;
                if pof.subobjects.len() <= n {
                    pof.subobjects.resize(n + 1, PofSubObject { parent: -1, offset: [0; 3], radius: 0, ptr: 0 });
                }
                pof.subobjects[n] = PofSubObject { parent, offset, radius, ptr };
            }
            x if x == tag(b"GUNS") => {
                let n = c.i32("POF gun count")?;
                for _ in 0..n.clamp(0, 8) {
                    let id = c.i16("POF gun id")?;
                    let submodel = c.i16("POF gun submodel")?;
                    let point = vec(&mut c, "POF gun point")?;
                    let dir = if version >= 7 { vec(&mut c, "POF gun direction")? } else { [0; 3] };
                    pof.guns.push(PofGun { id, submodel, point, dir });
                }
            }
            x if x == tag(b"ANIM") => {
                let frames = usize::try_from(c.i16("POF animation frames")?).unwrap_or(0);
                if frames > 0 {
                    let n_models = (len - 2) / (6 * frames);
                    for _ in 0..n_models.min(10) {
                        let mut f = Vec::with_capacity(frames);
                        for _ in 0..frames {
                            f.push([c.i16("POF joint pitch")?, c.i16("POF joint bank")?, c.i16("POF joint heading")?]);
                        }
                        pof.anim.push(f);
                    }
                }
            }
            x if x == tag(b"TXTR") => {
                let n = c.i16("POF texture count")?;
                for _ in 0..n.max(0) {
                    let rest = &body[c.pos()..];
                    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                    pof.textures.push(String::from(core::str::from_utf8(&rest[..end]).unwrap_or("?")));
                    c.bytes((end + 1).min(rest.len()), "POF texture name")?;
                }
            }
            x if x == tag(b"IDTA") => pof.data = body,
            _ => {}
        }
    }
    if pof.data.is_empty() {
        return Err(Error::Invalid { what: "POF without IDTA chunk", value: 0 });
    }
    Ok(pof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parses_chunks() {
        let mut d = Vec::new();
        d.extend_from_slice(b"PSPO");
        d.extend_from_slice(&6i16.to_le_bytes());
        let chunk = |d: &mut Vec<u8>, id: &[u8; 4], body: &[u8]| {
            d.extend_from_slice(id);
            d.extend_from_slice(&(body.len() as i32).to_le_bytes());
            d.extend_from_slice(body);
        };
        let mut ohdr = vec![];
        for v in [2i32, 5 << 16, 0, 0, 0, 0, 0, 0] {
            ohdr.extend_from_slice(&v.to_le_bytes());
        }
        chunk(&mut d, b"OHDR", &ohdr);
        chunk(&mut d, b"TXTR", b"\x02\x00rbot010\0eye01\0");
        chunk(&mut d, b"GUNS", &[0; 4]);
        chunk(&mut d, b"IDTA", &[0, 0]);
        let p = parse(&d).unwrap();
        assert_eq!((p.n_models, p.radius, p.data), (2, 5 << 16, &[0u8, 0][..]));
        assert_eq!(p.textures, ["rbot010", "eye01"]);
        assert!(parse(&d[..6]).is_err());
    }
}
