//! Texture building: `TexKey` -> 64x64 palette-indexed texture (base with the rotated
//! overlay merged in, as Descent's texmerge.c pre-composes them), then optional
//! conversion to RGB1555 / keyed RGB565 for hardware backends.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use ascent_formats::palette::{Palette, FADE_LEVELS, SUPER_TRANSPARENT, TRANSPARENT};
use ascent_formats::pig::{flags, Pig};
use ascent_formats::{Error, Result};

use crate::TexKey;

/// Descent wall textures are 64x64; anything else is resampled to this size.
pub const TEX_SIZE: usize = 64;
/// Software lighting levels used by Descent's texture mapper (fade tables 0..=31).
pub const LIGHT_LEVELS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texture8 {
    /// `TEX_SIZE * TEX_SIZE` palette indices, row-major (row = v, column = u).
    pub pixels: Vec<u8>,
    /// Contains `TRANSPARENT` (255) texels: draw with colour key / alpha, and the wall
    /// can be seen through.
    pub transparent: bool,
}

/// Overlay texel for destination (y, x) at a given rotation (texmerge.c orientations).
pub fn rotated_index(rot: u8, y: usize, x: usize) -> usize {
    const M: usize = TEX_SIZE - 1;
    match rot & 3 {
        0 => TEX_SIZE * y + x,
        1 => TEX_SIZE * x + (M - y),
        2 => TEX_SIZE * (M - y) + (M - x),
        _ => TEX_SIZE * (M - x) + y,
    }
}

/// Merge an overlay onto a base texture. Overlay 255 shows the base; with
/// `super_transparent`, overlay 254 punches a transparent hole through both.
pub fn compose(base: &[u8], overlay: &[u8], rot: u8, super_transparent: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(TEX_SIZE * TEX_SIZE);
    for y in 0..TEX_SIZE {
        for x in 0..TEX_SIZE {
            let c = overlay[rotated_index(rot, y, x)];
            out.push(match c {
                TRANSPARENT => base[TEX_SIZE * y + x],
                SUPER_TRANSPARENT if super_transparent => TRANSPARENT,
                c => c,
            });
        }
    }
    out
}

/// Nearest-neighbour resample of a `w x h` bitmap to `TEX_SIZE x TEX_SIZE`.
fn to_size(px: Vec<u8>, w: usize, h: usize) -> Vec<u8> {
    if w == TEX_SIZE && h == TEX_SIZE {
        return px;
    }
    let mut out = Vec::with_capacity(TEX_SIZE * TEX_SIZE);
    for y in 0..TEX_SIZE {
        for x in 0..TEX_SIZE {
            out.push(
                px.get((y * h / TEX_SIZE) * w + x * w / TEX_SIZE)
                    .copied()
                    .unwrap_or(0),
            );
        }
    }
    out
}

/// Builds and caches composed textures from the PIG.
pub struct TextureBuilder<'a> {
    pig: &'a Pig<'a>,
    /// `tmap -> game bitmap index` (`Ham::textures`; PIG bitmap = index - 1).
    tmap_bitmaps: &'a [u16],
    cache: BTreeMap<TexKey, Option<Texture8>>,
}

impl<'a> TextureBuilder<'a> {
    pub fn new(pig: &'a Pig<'a>, tmap_bitmaps: &'a [u16]) -> Self {
        Self {
            pig,
            tmap_bitmaps,
            cache: BTreeMap::new(),
        }
    }

    /// PIG bitmap index for a tmap number.
    pub fn bitmap_index(&self, tmap: u16) -> Result<usize> {
        let game = *self
            .tmap_bitmaps
            .get(usize::from(tmap))
            .ok_or(Error::Invalid {
                what: "tmap number",
                value: tmap.into(),
            })?;
        let i = usize::from(game)
            .checked_sub(1)
            .filter(|&i| i < self.pig.bitmaps.len());
        i.ok_or(Error::Invalid {
            what: "tmap bitmap index",
            value: game.into(),
        })
    }

    /// One tmap's bitmap as 64x64 indices, plus its PIG flags. For an animated texture
    /// the HAM table already names the frame (frame 0 for the level's static look).
    pub fn tmap_pixels(&self, tmap: u16) -> Result<(Vec<u8>, u8)> {
        let i = self.bitmap_index(tmap)?;
        let h = &self.pig.bitmaps[i];
        let px = self.pig.bitmap_pixels(i)?;
        Ok((
            to_size(px, usize::from(h.width), usize::from(h.height)),
            h.flags,
        ))
    }

    /// One PIG bitmap (by game bitmap index, i.e. PIG index + 1) as 64x64 indices.
    fn game_bitmap_pixels(&self, game: u16) -> Result<(Vec<u8>, u8)> {
        let i = usize::from(game)
            .checked_sub(1)
            .filter(|&i| i < self.pig.bitmaps.len())
            .ok_or(Error::Invalid { what: "game bitmap index", value: game.into() })?;
        let h = &self.pig.bitmaps[i];
        let px = self.pig.bitmap_pixels(i)?;
        Ok((to_size(px, usize::from(h.width), usize::from(h.height)), h.flags))
    }

    /// Build a composed texture without caching it.
    pub fn build(&self, key: TexKey) -> Result<Texture8> {
        self.build_with(key, |_| None)
    }

    /// Build `key` with some tmaps showing a different bitmap (an animation frame):
    /// `frame_of(tmap)` returns the game bitmap index to use instead, if any.
    pub fn build_with(&self, key: TexKey, frame_of: impl Fn(u16) -> Option<u16>) -> Result<Texture8> {
        if let Some(game) = key.as_bitmap() {
            let (pixels, _) = self.game_bitmap_pixels(game)?;
            let transparent = pixels.contains(&TRANSPARENT);
            return Ok(Texture8 { pixels, transparent });
        }
        if let Some(c) = key.as_flat() {
            return Ok(Texture8 { pixels: alloc::vec![c; TEX_SIZE * TEX_SIZE], transparent: false });
        }
        let pixels_of = |tmap: u16| match frame_of(tmap) {
            Some(game) => self.game_bitmap_pixels(game),
            None => self.tmap_pixels(tmap),
        };
        let (mut pixels, _) = pixels_of(key.base())?;
        if let Some(o) = key.overlay() {
            let (over, oflags) = pixels_of(o)?;
            pixels = compose(
                &pixels,
                &over,
                key.rotation(),
                oflags & flags::SUPER_TRANSPARENT != 0,
            );
        }
        let transparent = pixels.contains(&TRANSPARENT);
        Ok(Texture8 {
            pixels,
            transparent,
        })
    }

    /// Cached composed texture; `None` if the key does not resolve to bitmaps.
    pub fn get(&mut self, key: TexKey) -> Option<&Texture8> {
        if !self.cache.contains_key(&key) {
            let t = self.build(key).ok();
            self.cache.insert(key, t);
        }
        self.cache.get(&key).and_then(|t| t.as_ref())
    }

    /// Whether a wall with this texture can be seen through.
    pub fn see_through(&mut self, key: TexKey) -> bool {
        self.get(key).is_some_and(|t| t.transparent)
    }

    pub fn cached(&self) -> usize {
        self.cache.len()
    }
}

/// RGB1555: bit 15 set for opaque texels, `0` for transparent ones (NV1 / DirectDraw
/// 1555 surfaces).
pub fn to_rgb1555(t: &Texture8, pal: &Palette) -> Vec<u16> {
    t.pixels
        .iter()
        .map(|&c| {
            if c == TRANSPARENT {
                0
            } else {
                0x8000 | pal.rgb555(c)
            }
        })
        .collect()
}

/// RGB565 with transparent texels set to `key`; opaque texels that would equal the
/// key are nudged by one blue step so they stay visible.
pub fn to_rgb565(t: &Texture8, pal: &Palette, key: u16) -> Vec<u16> {
    t.pixels
        .iter()
        .map(|&c| {
            if c == TRANSPARENT {
                return key;
            }
            let [r, g, b] = pal.rgb6[usize::from(c)].map(u16::from);
            let v = ((r >> 1) << 11) | (g << 5) | (b >> 1);
            if v == key {
                v ^ 1
            } else {
                v
            }
        })
        .collect()
}

/// Descent's software lighting: light 0..1 -> fade table level 0..=31 (the texture
/// mapper clamps to `NUM_LIGHTING_LEVELS - 1`).
pub fn light_level(light: f32) -> usize {
    let l = (light * LIGHT_LEVELS as f32) as i32;
    l.clamp(0, LIGHT_LEVELS as i32 - 1) as usize
}

/// Palette index of texel `c` under `light`, through the palette's fade tables.
pub fn shade(pal: &Palette, c: u8, light: f32) -> u8 {
    let lv = light_level(light).min(FADE_LEVELS - 1);
    pal.fade[lv][usize::from(c)]
}

/// A whole texture pre-lit to one fade level (for a flat-lit look on hardware that
/// has no per-vertex lighting).
pub fn lit_indexed(t: &Texture8, pal: &Palette, light: f32) -> Vec<u8> {
    t.pixels
        .iter()
        .map(|&c| {
            if c == TRANSPARENT {
                c
            } else {
                shade(pal, c, light)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        (0..TEX_SIZE * TEX_SIZE)
            .map(|i| f(i / TEX_SIZE, i % TEX_SIZE))
            .collect()
    }

    #[test]
    fn rotations_match_texmerge() {
        // Overlay with a single marked texel at row 0, column 1.
        let base = tex(|_, _| 7);
        let over = tex(|y, x| if (y, x) == (0, 1) { 9 } else { TRANSPARENT });
        let at = |t: &[u8]| {
            t.iter()
                .position(|&c| c == 9)
                .map(|i| (i / TEX_SIZE, i % TEX_SIZE))
        };
        assert_eq!(at(&compose(&base, &over, 0, false)), Some((0, 1)));
        // Rotation 1: dest(y,x) = top[64x + 63-y] -> top (0,1) lands at x=0, y=62.
        assert_eq!(at(&compose(&base, &over, 1, false)), Some((62, 0)));
        assert_eq!(at(&compose(&base, &over, 2, false)), Some((63, 62)));
        assert_eq!(at(&compose(&base, &over, 3, false)), Some((1, 63)));
        // Everything else shows the base.
        assert_eq!(
            compose(&base, &over, 0, false)
                .iter()
                .filter(|&&c| c == 7)
                .count(),
            TEX_SIZE * TEX_SIZE - 1
        );
    }

    #[test]
    fn super_transparency_punches_holes() {
        let base = tex(|_, _| 7);
        let over = tex(|y, _| {
            if y == 0 {
                SUPER_TRANSPARENT
            } else {
                TRANSPARENT
            }
        });
        let c = compose(&base, &over, 0, true);
        assert!(c[..TEX_SIZE].iter().all(|&p| p == TRANSPARENT));
        assert!(c[TEX_SIZE..].iter().all(|&p| p == 7));
        // Without the flag 254 is an ordinary colour.
        assert!(compose(&base, &over, 0, false)[..TEX_SIZE]
            .iter()
            .all(|&p| p == SUPER_TRANSPARENT));
    }

    #[test]
    fn light_levels_clamp() {
        assert_eq!(light_level(0.0), 0);
        assert_eq!(light_level(-1.0), 0);
        assert_eq!(light_level(0.5), 16);
        assert_eq!(light_level(1.0), 31);
        assert_eq!(light_level(7.0), 31);
    }

    #[test]
    fn resample_non_64() {
        let px: Vec<u8> = (0..32 * 32).map(|i| (i % 32) as u8).collect();
        let r = to_size(px, 32, 32);
        assert_eq!(r.len(), TEX_SIZE * TEX_SIZE);
        assert_eq!(&r[..4], &[0, 0, 1, 1]);
    }
}
