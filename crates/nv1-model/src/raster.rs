//! Framebuffer surface, pixel writes and clipping.

use crate::color::Rgba;

/// Where PGRAPH draws: a linear region of VRAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    /// Byte offset of pixel (0, 0) in VRAM.
    pub base: u32,
    /// Bytes per scanline.
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    /// 8, 16 or 32. (4 bpp canvases are not modelled.)
    pub bpp: u32,
}

/// Inclusive-exclusive clip rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Clip {
    pub fn intersect(self, o: Clip) -> Clip {
        Clip { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
}

/// Byte range of VRAM touched since the last `take`, so the host can refresh its display.
#[derive(Clone, Copy, Debug, Default)]
pub struct Dirty {
    pub lo: u32,
    pub hi: u32,
}

impl Dirty {
    pub fn add(&mut self, off: u32, len: u32) {
        if self.hi <= self.lo {
            self.lo = off;
            self.hi = off + len;
        } else {
            self.lo = self.lo.min(off);
            self.hi = self.hi.max(off + len);
        }
    }
    pub fn take(&mut self) -> Option<(u32, u32)> {
        if self.hi > self.lo {
            let r = (self.lo, self.hi);
            *self = Dirty::default();
            Some(r)
        } else {
            None
        }
    }
}

/// A render target bound to VRAM for the duration of one method.
pub struct Target<'a> {
    pub vram: &'a mut [u8],
    pub surf: Surface,
    pub clip: Clip,
    pub dirty: &'a mut Dirty,
}

impl<'a> Target<'a> {
    /// Write one pixel, honouring the clip and alpha (A = 0 leaves the pixel untouched, any
    /// other alpha is treated as opaque).
    // UNVERIFIED: partial alpha (A8 formats) is blended by the ITV in hardware; the model
    // only implements the 1-bit case (programming-model §B.6).
    #[inline]
    pub fn put(&mut self, x: i32, y: i32, c: Rgba) {
        if x < self.clip.x0 || x >= self.clip.x1 || y < self.clip.y0 || y >= self.clip.y1 {
            return;
        }
        if c.a == 0 {
            return;
        }
        let bpp = self.surf.bpp;
        let off = self.surf.base as u64 + y as u64 * self.surf.pitch as u64 + x as u64 * (bpp as u64 / 8);
        let bytes = bpp / 8;
        let off = off as usize;
        if off + bytes as usize > self.vram.len() {
            return;
        }
        match bpp {
            8 => {
                // UNVERIFIED: an 8 bpp canvas stores the gray/index value; RGB sources use green.
                self.vram[off] = c.g;
            }
            16 => {
                let v = c.to_x1r5g5b5();
                self.vram[off..off + 2].copy_from_slice(&v.to_le_bytes());
            }
            _ => {
                let v = (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32;
                self.vram[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        self.dirty.add(off as u32, bytes);
    }

    pub fn get(&self, x: i32, y: i32) -> Option<Rgba> {
        if x < 0 || y < 0 || x as u32 >= self.surf.width || y as u32 >= self.surf.height {
            return None;
        }
        let off = (self.surf.base + y as u32 * self.surf.pitch + x as u32 * self.surf.bpp / 8) as usize;
        match self.surf.bpp {
            8 => self.vram.get(off).map(|&v| Rgba::gray(v)),
            16 => Some(Rgba::from_x1r5g5b5(u16::from_le_bytes([*self.vram.get(off)?, *self.vram.get(off + 1)?]))),
            _ => {
                let b = self.vram.get(off..off + 4)?;
                Some(Rgba::rgb(b[2], b[1], b[0]))
            }
        }
    }

    /// Solid rectangle fill.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, c: Rgba) {
        let r = Clip { x0: x, y0: y, x1: x.saturating_add(w as i32), y1: y.saturating_add(h as i32) }.intersect(self.clip);
        if r.is_empty() {
            return;
        }
        for yy in r.y0..r.y1 {
            for xx in r.x0..r.x1 {
                self.put(xx, yy, c);
            }
        }
    }
}

/// Decode a packed `y<<16 | x` pair of signed 16-bit values.
#[inline]
pub fn s16_pair(v: u32) -> (i32, i32) {
    ((v as u16 as i16) as i32, ((v >> 16) as u16 as i16) as i32)
}

/// Decode a packed `h<<16 | w` pair of unsigned 16-bit values.
#[inline]
pub fn u16_pair(v: u32) -> (u32, u32) {
    (v & 0xFFFF, v >> 16)
}
