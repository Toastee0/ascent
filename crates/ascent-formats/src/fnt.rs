//! Descent `.fnt` fonts (`font1-1.fnt`, `font2-*.fnt`, `font3-1.fnt` in the HOG).
//!
//! ```text
//! "PSFN", u32 datasize                       // bytes after this 8-byte header, before the palette
//! @8: u16 w, u16 h, i16 flags, i16 baseline, u8 minchar, u8 maxchar, u16 bytewidth,
//!     u32 data, u32 chars (unused), u32 widths, u32 kerndata   // offsets from @8
//! @8+datasize: u8 palette[256][3] (6-bit)    // colour fonts only
//! ```
//! Glyph data: fixed-width fonts store `nchars` glyphs of `w x h`; proportional fonts
//! store a `u16` width per glyph and pack the glyphs back to back. Mono glyphs are
//! 1 bit per pixel, MSB first, each row padded to a byte; colour glyphs are one
//! palette index per pixel (255 = transparent). Kerning data is `(first, second,
//! advance)` byte triplets (glyph indices, i.e. `char - minchar`) ending at 255.
//! Layout as read by Descent 1's `gr_init_font` / DXX-Rebirth's `font.cpp`.

use alloc::vec::Vec;

use crate::{Error, Reader, Result};

pub mod flags {
    pub const COLOR: i16 = 1;
    pub const PROPORTIONAL: i16 = 2;
    pub const KERNED: i16 = 4;
}

/// Pixel value of an unset pixel in `Glyph::pixels` (mono and colour fonts alike).
pub const CLEAR: u8 = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glyph {
    pub width: u16,
    /// `width * Font::height` pixels, row-major. Mono: 1 = set, `CLEAR` = unset.
    /// Colour: palette index, `CLEAR` = transparent.
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Font {
    /// Nominal glyph width (every glyph's width for fixed fonts).
    pub width: u16,
    pub height: u16,
    pub flags: i16,
    pub baseline: i16,
    pub min_char: u8,
    pub max_char: u8,
    /// Indexed by `char - min_char`.
    pub glyphs: Vec<Glyph>,
    /// `(first, second, advance)` with glyph indices.
    pub kerning: Vec<[u8; 3]>,
    /// Colour fonts: their own 6-bit palette (Descent remaps it to the game palette).
    pub palette: Option<[[u8; 3]; 256]>,
}

impl Font {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        if r.bytes(4, "font magic")? != b"PSFN" {
            return Err(Error::BadMagic { what: "font (PSFN)" });
        }
        let datasize = r.u32("font data size")? as usize;
        let body = Reader::at(data, 8).bytes(datasize, "font data")?;
        let mut h = Reader::new(body);
        let width = h.u16("font width")?;
        let height = h.u16("font height")?;
        let fl = h.i16("font flags")?;
        let baseline = h.i16("font baseline")?;
        let min_char = h.u8("font minchar")?;
        let max_char = h.u8("font maxchar")?;
        let _bytewidth = h.u16("font bytewidth")?;
        let data_off = h.u32("font data offset")? as usize;
        let _chars = h.u32("font chars")?;
        let widths_off = h.u32("font widths offset")? as usize;
        let kern_off = h.u32("font kerning offset")? as usize;
        if max_char < min_char || height == 0 || height > 64 {
            return Err(Error::Invalid { what: "font char range / height", value: i64::from(height) });
        }
        let n = usize::from(max_char - min_char) + 1;
        let color = fl & flags::COLOR != 0;
        let mut widths = Vec::with_capacity(n);
        if fl & flags::PROPORTIONAL != 0 {
            let mut w = Reader::at(body, widths_off);
            for _ in 0..n {
                widths.push(w.u16("font glyph width")?);
            }
        } else {
            widths.resize(n, width);
        }
        let hgt = usize::from(height);
        let mut g = Reader::at(body, data_off);
        let mut glyphs = Vec::with_capacity(n);
        for &w in &widths {
            let wu = usize::from(w);
            if wu > 256 {
                return Err(Error::Invalid { what: "font glyph width", value: i64::from(w) });
            }
            let mut pixels = Vec::with_capacity(wu * hgt);
            if color {
                pixels.extend_from_slice(g.bytes(wu * hgt, "font colour glyph")?);
            } else {
                let bw = wu.div_ceil(8);
                let rows = g.bytes(bw * hgt, "font mono glyph")?;
                for row in rows.chunks_exact(bw.max(1)).take(hgt) {
                    pixels.extend((0..wu).map(|x| if row[x / 8] & (0x80 >> (x % 8)) != 0 { 1 } else { CLEAR }));
                }
            }
            glyphs.push(Glyph { width: w, pixels });
        }
        let mut kerning = Vec::new();
        if fl & flags::KERNED != 0 {
            let mut k = Reader::at(body, kern_off);
            loop {
                let a = k.u8("font kerning")?;
                if a == 255 {
                    break;
                }
                kerning.push([a, k.u8("font kerning")?, k.u8("font kerning")?]);
            }
        }
        let palette = if color {
            let mut p = Reader::at(data, 8 + datasize);
            let mut pal = [[0u8; 3]; 256];
            for c in pal.iter_mut() {
                *c = p.array("font palette")?;
            }
            Some(pal)
        } else {
            None
        };
        Ok(Self { width, height, flags: fl, baseline, min_char, max_char, glyphs, kerning, palette })
    }

    pub fn is_color(&self) -> bool {
        self.flags & flags::COLOR != 0
    }

    pub fn glyph(&self, c: u8) -> Option<&Glyph> {
        c.checked_sub(self.min_char).and_then(|i| self.glyphs.get(usize::from(i)))
    }

    /// Horizontal advance after `c` when followed by `next` (0 = end of string), in
    /// font pixels: the glyph width, or the kerning table's value; characters outside
    /// the font advance like a space (half the nominal width for proportional fonts).
    pub fn advance(&self, c: u8, next: u8) -> u16 {
        let Some(g) = self.glyph(c) else {
            return if self.flags & flags::PROPORTIONAL != 0 { self.width / 2 } else { self.width };
        };
        if self.flags & flags::KERNED != 0 && next != 0 && next != b'\n' && self.glyph(next).is_some() {
            let (a, b) = (c - self.min_char, next - self.min_char);
            if let Some(k) = self.kerning.iter().find(|k| k[0] == a && k[1] == b) {
                return u16::from(k[2]);
            }
        }
        g.width
    }

    /// Width in font pixels of one line of text (stops at `\n`).
    pub fn text_width(&self, s: &[u8]) -> u32 {
        let mut w = 0;
        for (i, &c) in s.iter().enumerate() {
            if c == b'\n' {
                break;
            }
            w += u32::from(self.advance(c, s.get(i + 1).copied().unwrap_or(0)));
        }
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A 2-glyph ('A','B') proportional, kerned mono font: A is 3 wide, B 9 wide.
    fn sample() -> Vec<u8> {
        let mut body = Vec::new();
        let hdr = 28u32;
        let widths_off = hdr;
        let data_off = widths_off + 4;
        // A: 3x2 rows 0b101_, 0b010_ ; B: 9x2 (2 bytes per row)
        let glyph_data = [0b1010_0000u8, 0b0100_0000, 0xFF, 0x80, 0x00, 0x00];
        let kern_off = data_off + glyph_data.len() as u32;
        body.extend_from_slice(&5u16.to_le_bytes());
        body.extend_from_slice(&2u16.to_le_bytes());
        body.extend_from_slice(&(flags::PROPORTIONAL | flags::KERNED).to_le_bytes());
        body.extend_from_slice(&1i16.to_le_bytes());
        body.extend_from_slice(&[b'A', b'B']);
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&data_off.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&widths_off.to_le_bytes());
        body.extend_from_slice(&kern_off.to_le_bytes());
        body.extend_from_slice(&3u16.to_le_bytes());
        body.extend_from_slice(&9u16.to_le_bytes());
        body.extend_from_slice(&glyph_data);
        body.extend_from_slice(&[0, 1, 2, 255]);
        let mut d = b"PSFN".to_vec();
        d.extend_from_slice(&(body.len() as u32).to_le_bytes());
        d.extend(body);
        d
    }

    #[test]
    fn parses_proportional_kerned_mono() {
        let f = Font::parse(&sample()).unwrap();
        assert_eq!((f.height, f.min_char, f.max_char), (2, b'A', b'B'));
        let a = f.glyph(b'A').unwrap();
        assert_eq!(a.pixels, vec![1, CLEAR, 1, CLEAR, 1, CLEAR]);
        let b = f.glyph(b'B').unwrap();
        assert_eq!(b.width, 9);
        assert_eq!(&b.pixels[..9], &[1; 9]);
        assert!(b.pixels[9..].iter().all(|&p| p == CLEAR));
        assert_eq!(f.advance(b'A', b'B'), 2); // kerned
        assert_eq!(f.advance(b'A', 0), 3);
        assert_eq!(f.advance(b' ', 0), 2); // not in font: half the nominal width
        assert_eq!(f.text_width(b"AB\nAAAA"), 11);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut d = sample();
        d[0] = b'X';
        assert!(matches!(Font::parse(&d), Err(Error::BadMagic { .. })));
    }
}
