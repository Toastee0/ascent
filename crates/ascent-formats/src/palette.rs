//! `*.256` palettes: 256 × RGB (6-bit VGA DAC values), followed by the 34 light-fade
//! tables (each maps a palette index to a darker index) that Descent's software
//! renderer uses for lighting.

use crate::{Error, Reader, Result};

pub const FADE_LEVELS: usize = 34;
/// Index 255 is transparent in textures; 254 is "supertransparent" (TMAP2 overlays).
pub const TRANSPARENT: u8 = 255;
pub const SUPER_TRANSPARENT: u8 = 254;

pub struct Palette {
    /// 6-bit-per-channel VGA DAC values (0..=63).
    pub rgb6: [[u8; 3]; 256],
    /// `fade[level][index]`; level 0 is black, `FADE_LEVELS - 1` is close to full-bright.
    pub fade: [[u8; 256]; FADE_LEVELS],
}

impl Palette {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let mut rgb6 = [[0u8; 3]; 256];
        for c in rgb6.iter_mut() {
            *c = r.array("palette RGB")?;
            if let Some(&v) = c.iter().find(|&&v| v > 63) {
                return Err(Error::Invalid { what: "6-bit palette component", value: v.into() });
            }
        }
        let mut fade = [[0u8; 256]; FADE_LEVELS];
        for t in fade.iter_mut() {
            *t = r.array("fade table")?;
        }
        Ok(Self { rgb6, fade })
    }

    /// 8-bit RGB, scaling 6-bit DAC values so 63 maps to 255.
    pub fn rgb8(&self, index: u8) -> [u8; 3] {
        self.rgb6[index as usize].map(|v| (v << 2) | (v >> 4))
    }

    /// RGB555 as used by 15bpp framebuffers / NV1 texels (bit 15 clear).
    pub fn rgb555(&self, index: u8) -> u16 {
        let [r, g, b] = self.rgb6[index as usize].map(|v| u16::from(v >> 1));
        (r << 10) | (g << 5) | b
    }

    /// Descent's `gr_find_closest_color_15bpp`: the palette index (0..=253, never the
    /// transparent colours) nearest an RGB555 colour, by squared distance in 6-bit
    /// units. Polygon models store their flat colours this way.
    pub fn closest_15bpp(&self, rgb: u16) -> u8 {
        let want = [i32::from((rgb >> 10) & 31) * 2, i32::from((rgb >> 5) & 31) * 2, i32::from(rgb & 31) * 2];
        let mut best = (i32::MAX, 0u8);
        for i in 0..254usize {
            let c = self.rgb6[i];
            let d: i32 = (0..3).map(|k| (want[k] - i32::from(c[k])).pow(2)).sum();
            if d < best.0 {
                best = (d, i as u8);
                if d == 0 {
                    break;
                }
            }
        }
        best.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn sample() -> Vec<u8> {
        let mut d = Vec::new();
        for i in 0..256u32 {
            d.extend_from_slice(&[(i % 64) as u8, 63, 0]);
        }
        for level in 0..FADE_LEVELS {
            d.extend((0..256).map(|i| ((i * level) / (FADE_LEVELS - 1)) as u8));
        }
        d
    }

    #[test]
    fn parses_and_converts() {
        let p = Palette::parse(&sample()).unwrap();
        assert_eq!(p.rgb8(1), [4, 255, 0]);
        assert_eq!(p.rgb555(63), (31 << 10) | (31 << 5));
        assert_eq!(p.fade[0][200], 0);
        assert_eq!(p.fade[FADE_LEVELS - 1][200], 200);
    }

    #[test]
    fn rejects_8bit_values() {
        let mut d = sample();
        d[0] = 64;
        assert!(matches!(Palette::parse(&d), Err(Error::Invalid { .. })));
    }
}
