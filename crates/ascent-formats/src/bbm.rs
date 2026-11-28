//! IFF `.bbm` images (Deluxe Paint): `FORM` of type `PBM ` (chunky) or `ILBM`
//! (bitplanes), as used by the HOG's end-level/planet pictures (`earth.bbm`,
//! `moon01.bbm`, `lev01ter.bbm`...) and by Descent's original `cockpit.bbm` art.
//!
//! ```text
//! "FORM" u32be size, "PBM "|"ILBM"
//!   "BMHD" (20): u16be w, h, i16 x, y; u8 planes, masking, compression, pad;
//!                u16be transparent; u8 xaspect, yaspect; i16 page_w, page_h
//!   "CMAP": 8-bit RGB triplets
//!   "BODY": rows; compression 1 = ByteRun1 (n >= 0: n+1 literals; n < 0: 1-n copies)
//! ```
//! Chunks are padded to even sizes; unknown chunks are skipped. PBM rows are padded to
//! an even width; ILBM rows store `planes` (+1 with a mask) plane rows of
//! `ceil(w / 16) * 2` bytes each.

use alloc::vec::Vec;

use crate::pcx::Image;
use crate::{Error, Reader, Result};

fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Fill `out` from a ByteRun1 stream starting at `*pos`.
fn byterun1(src: &[u8], pos: &mut usize, out: &mut [u8]) -> Result<()> {
    let mut n = 0;
    let err = Error::Truncated { what: "BBM ByteRun1 data", offset: 0 };
    while n < out.len() {
        let c = *src.get(*pos).ok_or(err.clone())? as i8;
        *pos += 1;
        if c >= 0 {
            let k = (c as usize + 1).min(out.len() - n);
            let s = src.get(*pos..*pos + c as usize + 1).ok_or(err.clone())?;
            out[n..n + k].copy_from_slice(&s[..k]);
            *pos += c as usize + 1;
            n += k;
        } else if c != -128 {
            let v = *src.get(*pos).ok_or(err.clone())?;
            *pos += 1;
            let k = ((1 - i32::from(c)) as usize).min(out.len() - n);
            out[n..n + k].fill(v);
            n += k;
        }
    }
    Ok(())
}

pub fn parse(data: &[u8]) -> Result<Image> {
    let mut r = Reader::new(data);
    if r.bytes(4, "IFF magic")? != b"FORM" {
        return Err(Error::BadMagic { what: "IFF FORM" });
    }
    let form_end = (8 + be32(r.bytes(4, "IFF size")?, 0) as usize).min(data.len());
    let kind = r.array::<4>("IFF form type")?;
    let pbm = match &kind {
        b"PBM " => true,
        b"ILBM" => false,
        _ => return Err(Error::BadMagic { what: "IFF form type (PBM/ILBM)" }),
    };
    let mut bmhd: Option<&[u8]> = None;
    let mut palette = [[0u8; 3]; 256];
    let mut body: Option<&[u8]> = None;
    while r.pos() + 8 <= form_end {
        let id = r.array::<4>("IFF chunk id")?;
        let len = be32(r.bytes(4, "IFF chunk size")?, 0) as usize;
        let c = r.bytes(len, "IFF chunk")?;
        if len % 2 == 1 && r.remaining() > 0 {
            r.bytes(1, "IFF pad")?;
        }
        match &id {
            b"BMHD" if len >= 20 => bmhd = Some(c),
            b"CMAP" => {
                for (p, rgb) in palette.iter_mut().zip(c.chunks_exact(3)) {
                    *p = [rgb[0], rgb[1], rgb[2]];
                }
            }
            b"BODY" => body = Some(c),
            _ => {}
        }
    }
    let h = bmhd.ok_or(Error::Truncated { what: "BBM BMHD", offset: 0 })?;
    let body = body.ok_or(Error::Truncated { what: "BBM BODY", offset: 0 })?;
    let (width, height) = (be16(h, 0), be16(h, 2));
    let (planes, masking, compression) = (h[8], h[9], h[10]);
    if compression > 1 {
        return Err(Error::Invalid { what: "BBM compression", value: i64::from(compression) });
    }
    let (w, ht) = (usize::from(width), usize::from(height));
    let row_len = if pbm {
        w + (w & 1)
    } else {
        if planes == 0 || planes > 8 {
            return Err(Error::Invalid { what: "ILBM planes", value: i64::from(planes) });
        }
        w.div_ceil(16) * 2 * (usize::from(planes) + usize::from(masking == 1))
    };
    let mut row = alloc::vec![0u8; row_len];
    let mut pixels = Vec::with_capacity(w * ht);
    let mut pos = 0;
    for _ in 0..ht {
        if compression == 1 {
            byterun1(body, &mut pos, &mut row)?;
        } else {
            let s = body.get(pos..pos + row_len).ok_or(Error::Truncated { what: "BBM row", offset: pos })?;
            row.copy_from_slice(s);
            pos += row_len;
        }
        if pbm {
            pixels.extend_from_slice(&row[..w]);
        } else {
            let pb = w.div_ceil(16) * 2;
            pixels.extend((0..w).map(|x| {
                (0..usize::from(planes)).fold(0u8, |v, p| v | (((row[p * pb + x / 8] >> (7 - x % 8)) & 1) << p))
            }));
        }
    }
    Ok(Image { width, height, pixels, palette })
}

/// The transparent colour index of an IFF image (`BMHD` masking 2, "has transparent
/// colour"), as Descent's `iff_transparent_color`; `None` for other masking modes or
/// unreadable data.
pub fn transparent_color(data: &[u8]) -> Option<u8> {
    if data.get(..4)? != b"FORM" {
        return None;
    }
    let mut pos = 12;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let len = be32(data, pos + 4) as usize;
        if id == b"BMHD" {
            let h = data.get(pos + 8..pos + 8 + 20)?;
            return (h[9] == 2).then(|| be16(h, 12) as u8);
        }
        pos += 8 + len + (len & 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn chunk(out: &mut Vec<u8>, id: &[u8; 4], d: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        out.extend_from_slice(d);
        if d.len() % 2 == 1 {
            out.push(0);
        }
    }

    fn form(kind: &[u8; 4], planes: u8, compression: u8, body: &[u8]) -> Vec<u8> {
        let mut bmhd = vec![0u8; 20];
        bmhd[1] = 3; // w = 3
        bmhd[3] = 2; // h = 2
        bmhd[8] = planes;
        bmhd[10] = compression;
        let mut c = Vec::new();
        c.extend_from_slice(kind);
        chunk(&mut c, b"BMHD", &bmhd);
        chunk(&mut c, b"CMAP", &[1, 2, 3, 4, 5, 6, 7]);
        chunk(&mut c, b"BODY", body);
        let mut d = b"FORM".to_vec();
        d.extend_from_slice(&(c.len() as u32).to_be_bytes());
        d.extend(c);
        d
    }

    #[test]
    fn decodes_pbm_byterun1() {
        // rows are 4 bytes (3 + pad): row 0 literal 9,8,7,0 ; row 1 run of 4 x 5
        let d = form(b"PBM ", 8, 1, &[3, 9, 8, 7, 0, 0xFD, 5]);
        let img = parse(&d).unwrap();
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(img.pixels, [9, 8, 7, 5, 5, 5]);
        assert_eq!(img.palette[1], [4, 5, 6]);
    }

    #[test]
    fn decodes_ilbm_planes() {
        // 2 planes, uncompressed; each plane row is 2 bytes.
        // row 0: plane0 = 101, plane1 = 011 -> pixels 1, 2, 3
        // row 1: plane0 = 000, plane1 = 100 -> pixels 2, 0, 0
        let body = [0b1010_0000, 0, 0b0110_0000, 0, 0, 0, 0b1000_0000, 0];
        let img = parse(&form(b"ILBM", 2, 0, &body)).unwrap();
        assert_eq!(img.pixels, [1, 2, 3, 2, 0, 0]);
    }
}
