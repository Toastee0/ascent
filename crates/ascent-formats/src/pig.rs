//! `DESCENT.PIG`: bitmaps and sounds.
//!
//! Registered v1.4/1.5 layout:
//! ```text
//! i32 pig_data_start                // HAM game tables live in [4, pig_data_start)
//! @pig_data_start:
//!   i32 n_bitmaps, i32 n_sounds
//!   n_bitmaps × BitmapHeader (17 bytes)
//!   n_sounds  × SoundHeader  (20 bytes)
//!   data…                            // header offsets are relative to here
//! ```
//! Shareware layout: the same, but starting at offset 0 with no HAM block (the game
//! tables come from `bitmaps.bin` in the HOG instead).
//! Index 0 in Descent's bitmap table is the "bogus" bitmap, so PIG bitmap `i` is
//! game bitmap index `i + 1`; that mapping is left to the caller.

use alloc::vec::Vec;

use crate::{c_name, Error, Reader, Result};

pub mod flags {
    pub const TRANSPARENT: u8 = 1;
    pub const SUPER_TRANSPARENT: u8 = 2;
    pub const NO_LIGHTING: u8 = 4;
    pub const RLE: u8 = 8;
    pub const PAGED_OUT: u8 = 16;
    pub const RLE_BIG: u8 = 32;
}

const DBM_FLAG_ABM: u8 = 0x40;
const DBM_FLAG_LARGE: u8 = 0x80;
const DBM_FRAME_MASK: u8 = 0x3F;

const RLE_CODE: u8 = 0xE0;
const NOT_RLE_CODE: u8 = 0x1F;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmapHeader {
    name: [u8; 8],
    /// Frame number within an animation (`name#frame`), if this is an ABM frame.
    pub frame: Option<u8>,
    pub width: u16,
    pub height: u16,
    pub flags: u8,
    pub avg_color: u8,
    offset: u32,
}

impl BitmapHeader {
    pub fn name(&self) -> &str {
        c_name(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundHeader {
    name: [u8; 8],
    /// Uncompressed length in bytes (8-bit unsigned mono, 11025 Hz).
    pub length: u32,
    /// Bytes stored in the PIG. Equal to `length` except in the shareware PIG, whose
    /// sounds are compressed.
    pub data_length: u32,
    offset: u32,
}

impl SoundHeader {
    pub fn name(&self) -> &str {
        c_name(&self.name)
    }

    pub fn is_compressed(&self) -> bool {
        self.data_length != self.length
    }
}

pub struct Pig<'a> {
    data: &'a [u8],
    /// Byte range of the embedded HAM tables (parsed elsewhere).
    pub ham_range: core::ops::Range<usize>,
    data_start: usize,
    pub bitmaps: Vec<BitmapHeader>,
    pub sounds: Vec<SoundHeader>,
}

impl<'a> Pig<'a> {
    /// Parse either layout: registered (leading data-start offset + HAM block) or
    /// shareware (counts at offset 0, `ham_range` empty).
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        // A registered PIG's first word is an offset (~500KB), far above any bitmap count,
        // so plausible counts at offset 0 identify the shareware layout unambiguously.
        if Self::counts_plausible(data, 0) {
            return Self::parse_at(data, 0);
        }
        let first = Reader::new(data).i32("PIG header")?;
        match usize::try_from(first) {
            Ok(start) if start >= 8 && start <= data.len() && Self::counts_plausible(data, start) => {
                Self::parse_at(data, start)
            }
            _ => Err(Error::Invalid { what: "PIG data start", value: first.into() }),
        }
    }

    /// True for the shareware layout (no embedded HAM tables).
    pub fn is_shareware(&self) -> bool {
        self.ham_range.is_empty()
    }

    fn counts_plausible(data: &[u8], at: usize) -> bool {
        let mut r = Reader::at(data, at);
        matches!((r.i32(""), r.i32("")), (Ok(b), Ok(s)) if count(b, "").is_ok() && count(s, "").is_ok())
    }

    fn parse_at(data: &'a [u8], start: usize) -> Result<Self> {
        let mut r = Reader::at(data, start);
        let n_bitmaps = count(r.i32("PIG bitmap count")?, "PIG bitmap count")?;
        let n_sounds = count(r.i32("PIG sound count")?, "PIG sound count")?;

        let mut bitmaps = Vec::with_capacity(n_bitmaps);
        for _ in 0..n_bitmaps {
            let name = r.array("bitmap name")?;
            let dflags = r.u8("bitmap dflags")?;
            let width = u16::from(r.u8("bitmap width")?)
                + if dflags & DBM_FLAG_LARGE != 0 { 256 } else { 0 };
            let height = u16::from(r.u8("bitmap height")?);
            let flags = r.u8("bitmap flags")?;
            let avg_color = r.u8("bitmap avg color")?;
            let offset = r.u32("bitmap offset")?;
            let frame = (dflags & DBM_FLAG_ABM != 0).then_some(dflags & DBM_FRAME_MASK);
            bitmaps.push(BitmapHeader { name, frame, width, height, flags, avg_color, offset });
        }

        let mut sounds = Vec::with_capacity(n_sounds);
        for _ in 0..n_sounds {
            let name = r.array("sound name")?;
            let length = r.u32("sound length")?;
            let data_length = r.u32("sound data length")?;
            let offset = r.u32("sound offset")?;
            sounds.push(SoundHeader { name, length, data_length, offset });
        }

        let ham_range = if start == 0 { 0..0 } else { 4..start };
        Ok(Self { data, ham_range, data_start: r.pos(), bitmaps, sounds })
    }

    pub fn find_bitmap(&self, name: &str, frame: Option<u8>) -> Option<usize> {
        self.bitmaps
            .iter()
            .position(|b| b.frame == frame && b.name().eq_ignore_ascii_case(name))
    }

    /// Decode bitmap `index` into `width * height` palette indices.
    pub fn bitmap_pixels(&self, index: usize) -> Result<Vec<u8>> {
        let h = &self.bitmaps[index];
        let (w, ht) = (usize::from(h.width), usize::from(h.height));
        let mut r = Reader::at(self.data, self.data_start + h.offset as usize);
        if h.flags & flags::RLE == 0 {
            return Ok(r.bytes(w * ht, "bitmap pixels")?.to_vec());
        }

        let _total = r.u32("RLE size")?;
        let mut line_lens = Vec::with_capacity(ht);
        for _ in 0..ht {
            line_lens.push(if h.flags & flags::RLE_BIG != 0 {
                usize::from(r.u16("RLE line size")?)
            } else {
                usize::from(r.u8("RLE line size")?)
            });
        }
        let mut out = Vec::with_capacity(w * ht);
        for len in line_lens {
            let line = r.bytes(len, "RLE line")?;
            let before = out.len();
            rle_decode_line(line, &mut out)?;
            // Pad/trim so a malformed line can't shear the rest of the image.
            out.resize(before + w, 0);
        }
        Ok(out)
    }

    /// Raw 8-bit unsigned samples for sound `index`. Compressed (shareware) sounds are
    /// an error until their decompressor is implemented; see `sound_stored`.
    pub fn sound_samples(&self, index: usize) -> Result<&'a [u8]> {
        let s = &self.sounds[index];
        if s.is_compressed() {
            return Err(Error::Invalid { what: "compressed sound (shareware PIG)", value: index as i64 });
        }
        self.sound_stored(index)
    }

    /// The sound's bytes exactly as stored in the PIG (compressed for shareware).
    pub fn sound_stored(&self, index: usize) -> Result<&'a [u8]> {
        let s = &self.sounds[index];
        Reader::at(self.data, self.data_start + s.offset as usize).bytes(s.data_length as usize, "sound")
    }
}

fn count(n: i32, what: &'static str) -> Result<usize> {
    // Descent 1 has ~1800 bitmaps and ~250 sounds; anything huge is a misparse.
    if (0..=8192).contains(&n) {
        Ok(n as usize)
    } else {
        Err(Error::Invalid { what, value: n.into() })
    }
}

/// One scanline of Descent RLE: a byte with the top 3 bits set (0xE0) is a run of
/// `byte & 0x1F` copies of the next byte; a run of length 0 terminates the line.
fn rle_decode_line(src: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let mut it = src.iter().copied();
    while let Some(b) = it.next() {
        if b & RLE_CODE != RLE_CODE {
            out.push(b);
            continue;
        }
        let n = usize::from(b & NOT_RLE_CODE);
        if n == 0 {
            return Ok(());
        }
        let v = it.next().ok_or(Error::Truncated { what: "RLE run value", offset: 0 })?;
        out.extend(core::iter::repeat(v).take(n));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn header(name: &str, dflags: u8, w: u8, h: u8, flags: u8, offset: u32) -> Vec<u8> {
        let mut out = vec![0u8; 8];
        out[..name.len()].copy_from_slice(name.as_bytes());
        out.extend_from_slice(&[dflags, w, h, flags, 7]);
        out.extend_from_slice(&offset.to_le_bytes());
        out
    }

    /// PIG with a fake 6-byte HAM blob, one raw 2x2, one RLE 3x2 ABM frame, one sound.
    fn sample() -> Vec<u8> {
        let ham = b"HAMHAM";
        let raw = [1u8, 2, 3, 4];
        // Line 0: run of 3×9 + end. Line 1: literal 5, run 2×6, end.
        let lines: [&[u8]; 2] = [&[0xE3, 9, 0xE0], &[5, 0xE2, 6, 0xE0]];
        let mut rle = Vec::new();
        let total = 4 + 2 + lines.iter().map(|l| l.len()).sum::<usize>();
        rle.extend_from_slice(&(total as u32).to_le_bytes());
        rle.extend(lines.iter().map(|l| l.len() as u8));
        lines.iter().for_each(|l| rle.extend_from_slice(l));
        let snd = [128u8, 129, 130];

        let mut d = Vec::new();
        d.extend_from_slice(&((4 + ham.len()) as i32).to_le_bytes());
        d.extend_from_slice(ham);
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&1i32.to_le_bytes());
        d.extend(header("rawbmp", 0, 2, 2, 0, 0));
        d.extend(header("door01", DBM_FLAG_ABM | 3, 3, 2, flags::RLE | flags::TRANSPARENT, 4));
        d.extend_from_slice(b"laser\0\0\0");
        d.extend_from_slice(&3u32.to_le_bytes());
        d.extend_from_slice(&3u32.to_le_bytes());
        d.extend_from_slice(&((4 + rle.len()) as u32).to_le_bytes());
        d.extend_from_slice(&raw);
        d.extend(rle);
        d.extend_from_slice(&snd);
        d
    }

    #[test]
    fn parses_headers() {
        let d = sample();
        let pig = Pig::parse(&d).unwrap();
        assert_eq!(&d[pig.ham_range.clone()], b"HAMHAM");
        assert_eq!(pig.bitmaps.len(), 2);
        assert_eq!(pig.bitmaps[1].name(), "door01");
        assert_eq!(pig.bitmaps[1].frame, Some(3));
        assert_eq!(pig.find_bitmap("DOOR01", Some(3)), Some(1));
        assert_eq!(pig.find_bitmap("door01", None), None);
        assert_eq!(pig.sounds[0].name(), "laser");
    }

    #[test]
    fn decodes_raw_rle_and_sound() {
        let d = sample();
        let pig = Pig::parse(&d).unwrap();
        assert_eq!(pig.bitmap_pixels(0).unwrap(), [1, 2, 3, 4]);
        assert_eq!(pig.bitmap_pixels(1).unwrap(), [9, 9, 9, 5, 6, 6]);
        assert_eq!(pig.sound_samples(0).unwrap(), [128, 129, 130]);
    }

    #[test]
    fn parses_shareware_layout_without_ham() {
        // Shareware: the same directory and data, but starting at offset 0 with no HAM block.
        let d = sample();
        let shareware = &d[4 + 6..];
        let pig = Pig::parse(shareware).unwrap();
        assert!(pig.is_shareware());
        assert_eq!(pig.bitmaps.len(), 2);
        assert_eq!(pig.bitmap_pixels(1).unwrap(), [9, 9, 9, 5, 6, 6]);
        assert_eq!(pig.sound_samples(0).unwrap(), [128, 129, 130]);
        assert!(!Pig::parse(&d).unwrap().is_shareware());
    }

    #[test]
    fn large_flag_adds_256_to_width() {
        let mut d = sample();
        let hdr0 = 4 + 6 + 8 + 8; // dflags of first header
        d[hdr0] = DBM_FLAG_LARGE;
        let pig = Pig::parse(&d).unwrap();
        assert_eq!(pig.bitmaps[0].width, 258);
    }
}
