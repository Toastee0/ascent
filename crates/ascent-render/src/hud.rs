//! Descent's HUD and cockpit, drawn in software into a 16-bit framebuffer, or an 8-bit
//! palette-indexed one ([`PixelFormat::INDEXED8`], as Descent itself drew it) (no_std +
//! alloc).
//!
//! Two views, following Descent 1 (`gauges.c` / DXX-Rebirth `gauges.cpp`):
//! - [`CockpitMode::FullScreen`] (F3 "no cockpit"): score top right, lives and keys top
//!   left, shield/energy text bottom left, weapon names + ammo bottom right, the
//!   message lines at the top, the bitmap reticle in the middle.
//! - [`CockpitMode::Cockpit`]: `cockpit.bbm` over the screen (its window is
//!   transparent), energy bars, numerical shield/energy, ship + shield ring, keys,
//!   weapon boxes with pictures and ammo, homing warning; plus score, lives, messages
//!   and reticle over the 3D view. Descent renders the 3D view into the top 2/3 of the
//!   screen in this mode; the reticle is centred there.
//!
//! Scaling: positions in Descent's 320x200 space map to the screen with
//! `ceil(x * W / 320)`, `ceil(y * H / 200)` (2x and 2.4x at 640x480), so the gauges
//! land exactly on the scaled cockpit. Fonts, the reticle and HUD icons use the integer
//! scale `min(W/320, H/200)` (2x) like DXX-Rebirth's aspect-preserving `HUD_SCALE_AR`,
//! which keeps the 5-pixel `font3-1` crisp.
//!
//! # Integration (for the engine / `play.rs`)
//!
//! ```ignore
//! // Once, after loading the data (and again if the screen size or pixel format changes):
//! let fmt = PixelFormat::from_masks(r_mask, g_mask, b_mask).unwrap_or(PixelFormat::RGB555);
//! let assets = HudAssets::load(&hog, &pig, &ham, &palette, 640, 480, fmt)?;
//! // 2 = front + back buffer flip chain. `preserved_from_row`: first screen row that the
//! // 3D pass leaves untouched from frame to frame (see below); `None` = redraw all.
//! let mut hud = HudRenderer::new(2, None);
//!
//! // Every frame, after EndScene and before Present:
//! let mut view = HudView::default();          // plain Copy data, fill from Game state
//! view.mode = CockpitMode::Cockpit;
//! view.shields = shields; view.energy = energy; view.score = score; view.lives = lives;
//! view.keys = KEY_BLUE | KEY_RED; view.primary = 0; view.laser_level = 0;
//! view.secondary = 0; view.secondary_ammo = [3, 0, 0, 0, 0];
//! view.primary_ready = true; view.secondary_ready = true; view.time_ms = now_ms;
//! view.messages[0] = HudText::new("Blue key!");
//! if let Some((p, pitch, bpp)) = be.lock_back() {
//!     if bpp == 16 {
//!         let mut fb = unsafe { Fb16::from_raw(p, 640, 480, pitch, fmt) };
//!         hud.draw(&mut fb, &assets, &view);
//!     }
//!     be.unlock_back(p);
//! }
//! ```
//! `draw_hud(&mut fb, &assets, &view)` is the stateless form (always redraws
//! everything). `fly.rs` locks the back buffer the same way for its fps text.
//!
//! The pixel format must be the back buffer's (NV1: 555). `lock_back` does not report
//! the masks; `gfx_d3d` logs them at start-up (`pf_string`), so either add a small
//! accessor there or pick 555 when the device is the NV1 and 565 otherwise.
//!
//! **Cost / caching.** Text, reticle and icons are a few thousand pixels. The cockpit
//! is the expensive part: ~150k opaque pixels at 640x480, ~300 KB of writes over PCI
//! into a locked VRAM surface each frame. `HudRenderer` avoids most of it when the 3D
//! pass does not touch the bottom of the screen: in cockpit mode render the 3D view
//! into the top `2/3` of the screen (rows `0..320` at 480; `play.rs` uses
//! `Viewport::descent(w, 2h/3)` and limits the backend's clear to those rows with
//! `clear_rows`) and pass `preserved_from_row = Some(321)` (one row of slack for the
//! bottom edge of the 3D view). Then each flip buffer gets the full cockpit once; after
//! that a frame writes the cockpit's window frame above the preserved row (~47k pixels
//! at 640x480: the struts the 3D pass painted over), the rows of the energy bars and
//! numerical display that straddle it, the gauges whose values changed, and the text
//! and reticle. Call `invalidate()` after anything else draws over the screen (mode
//! switches, lost surfaces, level changes). `HudRenderer::stats` reports the pixels
//! written in the last frame. The remaining per-frame cost is the window frame: drawing
//! `cockpit_indexed()`'s upper part as keyed textured quads in the D3D pass would remove
//! it (then set `software_cockpit = false`).

use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;

use ascent_formats::fnt::{self, Font};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_formats::tbl;

// ---------------------------------------------------------------------------------
// Pixel formats and the framebuffer view

/// A 16-bit RGB layout (bit positions and widths of each channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    pub r_shift: u8,
    pub r_bits: u8,
    pub g_shift: u8,
    pub g_bits: u8,
    pub b_shift: u8,
    pub b_bits: u8,
}

impl PixelFormat {
    /// x1555 / 555: the NV1's screen format.
    pub const RGB555: Self = Self { r_shift: 10, r_bits: 5, g_shift: 5, g_bits: 5, b_shift: 0, b_bits: 5 };
    pub const RGB565: Self = Self { r_shift: 11, r_bits: 5, g_shift: 5, g_bits: 6, b_shift: 0, b_bits: 5 };
    /// 8-bit palette indices into the game palette (no RGB channels): colours are the
    /// palette's nearest entries, as Descent's `gr_getcolor` picked them.
    pub const INDEXED8: Self = Self { r_shift: 0, r_bits: 0, g_shift: 0, g_bits: 0, b_shift: 0, b_bits: 0 };

    pub fn is_indexed(self) -> bool {
        self.r_bits == 0
    }

    /// From DirectDraw-style channel masks (e.g. `0x7C00, 0x03E0, 0x001F`).
    pub fn from_masks(r: u32, g: u32, b: u32) -> Option<Self> {
        fn ch(m: u32) -> Option<(u8, u8)> {
            if m == 0 || m > 0xFFFF {
                return None;
            }
            // Shift loops rather than trailing_zeros/trailing_ones: those compile to
            // `tzcnt` (rep bsf), which the Win95 build's Pentium instruction audit rejects.
            let (mut v, mut shift, mut bits) = (m, 0u8, 0u8);
            while v & 1 == 0 {
                v >>= 1;
                shift += 1;
            }
            while v & 1 == 1 {
                v >>= 1;
                bits += 1;
            }
            // Contiguous (nothing left above the run) and at most 8 bits wide.
            (v == 0 && bits <= 8).then_some((shift, bits))
        }
        let ((rs, rb), (gs, gb), (bs, bb)) = (ch(r)?, ch(g)?, ch(b)?);
        Some(Self { r_shift: rs, r_bits: rb, g_shift: gs, g_bits: gb, b_shift: bs, b_bits: bb })
    }

    pub fn pack(self, [r, g, b]: [u8; 3]) -> u16 {
        let c = |v: u8, s: u8, n: u8| (u16::from(v) >> (8 - n)) << s;
        c(r, self.r_shift, self.r_bits) | c(g, self.g_shift, self.g_bits) | c(b, self.b_shift, self.b_bits)
    }

    /// Back to 8-bit RGB (previews, tests).
    pub fn unpack(self, p: u16) -> [u8; 3] {
        let c = |s: u8, n: u8| {
            let v = (p >> s) & ((1 << n) - 1);
            let v8 = (v << (8 - n)) as u8;
            v8 | (v8 >> n)
        };
        [c(self.r_shift, self.r_bits), c(self.g_shift, self.g_bits), c(self.b_shift, self.b_bits)]
    }
}

/// The framebuffer's pixel storage.
enum Px<'a> {
    W16(&'a mut [u16]),
    /// [`PixelFormat::INDEXED8`]: one byte per pixel (colours are palette indices).
    W8(&'a mut [u8]),
}

/// A 16-bit framebuffer, or an 8-bit indexed one: `height` rows of `stride` pixels
/// (`stride >= width`).
pub struct Fb16<'a> {
    px: Px<'a>,
    pub width: usize,
    pub height: usize,
    /// Row pitch in pixels.
    pub stride: usize,
    pub format: PixelFormat,
    /// `track_tiles`: log2 of the tile size, tiles per row, and per tile the box written.
    tile_shift: u32,
    tile_cols: usize,
    boxes: Option<&'a mut [TileBox]>,
}

/// The part of a tile written to: `[x0, y0, x1, y1]` in screen pixels, end exclusive;
/// [`EMPTY_BOX`] when nothing was.
pub type TileBox = [u16; 4];
pub const EMPTY_BOX: TileBox = [u16::MAX, u16::MAX, 0, 0];

impl<'a> Fb16<'a> {
    pub fn new(px: &'a mut [u16], width: usize, height: usize, stride: usize, format: PixelFormat) -> Self {
        assert!(stride >= width && px.len() >= stride * height.saturating_sub(1) + width, "Fb16: buffer too small");
        Self { px: Px::W16(px), width, height, stride, format, tile_shift: 0, tile_cols: 0, boxes: None }
    }

    /// An 8-bit palette-indexed framebuffer ([`PixelFormat::INDEXED8`]).
    pub fn new8(px: &'a mut [u8], width: usize, height: usize, stride: usize) -> Self {
        assert!(stride >= width && px.len() >= stride * height.saturating_sub(1) + width, "Fb16: buffer too small");
        Self { px: Px::W8(px), width, height, stride, format: PixelFormat::INDEXED8, tile_shift: 0, tile_cols: 0, boxes: None }
    }

    /// A locked surface (`lock_back`'s pointer and byte pitch): 8-bit when `format` is
    /// [`PixelFormat::INDEXED8`], else 16-bit.
    ///
    /// # Safety
    /// `ptr` must point to `height` rows of `pitch_bytes` bytes, writable (and 2-byte
    /// aligned for 16 bits), for as long as the returned view lives.
    pub unsafe fn from_raw(ptr: *mut u8, width: usize, height: usize, pitch_bytes: usize, format: PixelFormat) -> Self {
        if format.is_indexed() {
            let len = pitch_bytes * height.saturating_sub(1) + width;
            return Self::new8(core::slice::from_raw_parts_mut(ptr, len), width, height, pitch_bytes);
        }
        let stride = pitch_bytes / 2;
        let len = stride * height.saturating_sub(1) + width;
        Self::new(core::slice::from_raw_parts_mut(ptr as *mut u16, len), width, height, stride, format)
    }

    /// The 16-bit pixels (empty for an 8-bit framebuffer).
    pub fn pixels(&self) -> &[u16] {
        match &self.px {
            Px::W16(p) => p,
            Px::W8(_) => &[],
        }
    }

    /// Mutable 16-bit rows (`stride` pixels apart), for whole-screen drawing such as
    /// briefings (empty for an 8-bit framebuffer).
    pub fn pixels_mut(&mut self) -> &mut [u16] {
        match &mut self.px {
            Px::W16(p) => p,
            Px::W8(_) => &mut [],
        }
    }

    /// The 8-bit pixels (empty for a 16-bit framebuffer).
    pub fn pixels8(&self) -> &[u8] {
        match &self.px {
            Px::W8(p) => p,
            Px::W16(_) => &[],
        }
    }

    /// From here on, grows `boxes[ty * cols + tx]` (`cols` = tiles per row) to cover
    /// what the drawing writes in each `1 << shift`-pixel square tile, so a caller that
    /// keeps the HUD in tiles only clears, compares and uploads those parts.
    pub fn track_tiles(&mut self, shift: u32, boxes: &'a mut [TileBox]) {
        self.tile_shift = shift;
        self.tile_cols = (self.width + (1 << shift) - 1) >> shift;
        self.boxes = Some(boxes);
    }

    #[inline]
    fn touch(&mut self, at: usize, n: usize) {
        let Some(boxes) = self.boxes.as_deref_mut() else { return };
        if n == 0 {
            return;
        }
        let (y, x) = (at / self.stride, at % self.stride);
        let s = self.tile_shift;
        for tx in x >> s..=(x + n - 1) >> s {
            if let Some(b) = boxes.get_mut((y >> s) * self.tile_cols + tx) {
                let (a, e) = (x.max(tx << s), (x + n).min((tx + 1) << s));
                *b = [b[0].min(a as u16), b[1].min(y as u16), b[2].max(e as u16), b[3].max(y as u16 + 1)];
            }
        }
    }

    /// Pixels `at..at + n` (an index into the rows) in colour `c`.
    pub(crate) fn fill(&mut self, at: usize, n: usize, c: u16) {
        self.touch(at, n);
        match &mut self.px {
            Px::W16(p) => p[at..at + n].fill(c),
            Px::W8(p) => store8(&mut p[at..at + n], |_| c as u8),
        }
    }

    /// Pixels `at..` from `src` (colours in this framebuffer's format).
    pub(crate) fn copy(&mut self, at: usize, src: &[u16]) {
        self.touch(at, src.len());
        match &mut self.px {
            Px::W16(p) => p[at..at + src.len()].copy_from_slice(src),
            Px::W8(p) => store8(&mut p[at..at + src.len()], |i| src[i] as u8),
        }
    }
}

/// Writes `dst[i] = px(i)` with aligned 32-bit stores where it can: the HUD draws into
/// video memory, where every store is a bus transaction (byte stores cost 4x).
#[inline(always)]
fn store8(dst: &mut [u8], px: impl Fn(usize) -> u8) {
    let n = dst.len();
    let head = (dst.as_ptr() as usize).wrapping_neg() & 3;
    let mut i = 0;
    while i < n && i < head {
        dst[i] = px(i);
        i += 1;
    }
    while i + 4 <= n {
        let w = u32::from(px(i)) | u32::from(px(i + 1)) << 8 | u32::from(px(i + 2)) << 16 | u32::from(px(i + 3)) << 24;
        // SAFETY: i..i + 4 is inside dst, and dst + i is 4-aligned (past the head).
        unsafe { dst.as_mut_ptr().add(i).cast::<u32>().write(w) };
        i += 4;
    }
    while i < n {
        dst[i] = px(i);
        i += 1;
    }
}

// ---------------------------------------------------------------------------------
// Pre-scaled, pre-converted bitmaps as opaque spans

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    x: u16,
    len: u16,
    /// Offset into `Sprite::px` (unused for masks).
    off: u32,
}

/// A bitmap already scaled to screen size and converted to the framebuffer format,
/// stored as rows of opaque spans: drawing is one `copy_from_slice` (or `fill`, for
/// font masks) per span; transparent pixels are never touched.
#[derive(Debug, Clone, Default)]
pub struct Sprite {
    pub w: u16,
    pub h: u16,
    spans: Vec<Span>,
    /// `rows[y]..rows[y + 1]` are row `y`'s spans.
    rows: Vec<u32>,
    /// Converted pixels; empty for a mask (drawn in a single colour).
    px: Vec<u16>,
}

/// Screen extent of Descent coordinate `v` on an axis of `screen` pixels whose
/// Descent size is `base` (320 or 200): `ceil(v * screen / base)`.
fn up(v: i32, screen: usize, base: i32) -> i32 {
    (v * screen as i32 + base - 1).div_euclid(base)
}

impl Sprite {
    /// General builder: destination pixel `(x, y)` takes source pixel
    /// `(xs[x], ys[y])`; `color(index)` returns `None` for transparent pixels.
    fn build(src: &[u8], src_w: usize, xs: &[u16], ys: &[u16], color: &dyn Fn(u8) -> Option<u16>, mask: bool) -> Self {
        let mut s = Sprite { w: xs.len() as u16, h: ys.len() as u16, ..Default::default() };
        s.rows.push(0);
        for &sy in ys {
            let row = &src[usize::from(sy) * src_w..];
            let mut x = 0;
            while x < xs.len() {
                if color(row[usize::from(xs[x])]).is_none() {
                    x += 1;
                    continue;
                }
                let start = x;
                let off = s.px.len() as u32;
                while x < xs.len() {
                    match color(row[usize::from(xs[x])]) {
                        Some(c) => {
                            if !mask {
                                s.px.push(c);
                            }
                            x += 1;
                        }
                        None => break,
                    }
                }
                s.spans.push(Span { x: start as u16, len: (x - start) as u16, off });
            }
            s.rows.push(s.spans.len() as u32);
        }
        s
    }

    /// Integer scale `kx` x `ky` (fonts, icons, reticle).
    pub fn scaled(src: &[u8], w: usize, h: usize, kx: usize, ky: usize, color: &dyn Fn(u8) -> Option<u16>) -> Self {
        let xs: Vec<u16> = (0..w * kx).map(|x| (x / kx) as u16).collect();
        let ys: Vec<u16> = (0..h * ky).map(|y| (y / ky) as u16).collect();
        Self::build(src, w, &xs, &ys, color, false)
    }

    /// A bitmap placed at Descent position `(lx, ly)` on a 320x200 screen scaled to
    /// `sw x sh`; returns the sprite and its screen position. Neighbouring placed
    /// bitmaps tile exactly (the cockpit and its gauges).
    #[allow(clippy::too_many_arguments)]
    pub fn placed(src: &[u8], w: usize, h: usize, lx: i32, ly: i32, sw: usize, sh: usize, color: &dyn Fn(u8) -> Option<u16>) -> (Self, i32, i32) {
        let (x0, x1) = (up(lx, sw, 320), up(lx + w as i32, sw, 320));
        let (y0, y1) = (up(ly, sh, 200), up(ly + h as i32, sh, 200));
        let xs: Vec<u16> = (x0..x1).map(|x| ((x * 320).div_euclid(sw as i32) - lx).clamp(0, w as i32 - 1) as u16).collect();
        let ys: Vec<u16> = (y0..y1).map(|y| ((y * 200).div_euclid(sh as i32) - ly).clamp(0, h as i32 - 1) as u16).collect();
        (Self::build(src, w, &xs, &ys, color, false), x0, y0)
    }

    pub fn opaque_pixels(&self) -> usize {
        self.spans.iter().map(|s| usize::from(s.len)).sum()
    }

    /// Opaque pixels in sprite rows `0..row`.
    pub fn opaque_pixels_above(&self, row: i32) -> usize {
        let rows = row.clamp(0, i32::from(self.h)) as usize;
        self.spans[..self.rows[rows] as usize].iter().map(|s| usize::from(s.len)).sum()
    }

    /// Draws at `(ox, oy)`, clipped to `clip` (x0, y0, x1, y1, exclusive) and the
    /// framebuffer. `fill` draws a mask (or any sprite) in one colour. Returns the
    /// number of pixels written.
    fn draw(&self, fb: &mut Fb16, ox: i32, oy: i32, clip: Rect, fill: Option<u16>) -> usize {
        let c = clip.intersect(Rect::new(0, 0, fb.width as i32, fb.height as i32));
        let ry0 = (c.y0 - oy).max(0);
        let ry1 = (c.y1 - oy).min(i32::from(self.h));
        if ry0 >= ry1 || ox >= c.x1 || ox + i32::from(self.w) <= c.x0 {
            return 0;
        }
        let inside_x = ox >= c.x0 && ox + i32::from(self.w) <= c.x1;
        let mut n = 0;
        for ry in ry0..ry1 {
            let base = (oy + ry) as usize * fb.stride;
            let spans = &self.spans[self.rows[ry as usize] as usize..self.rows[ry as usize + 1] as usize];
            for s in spans {
                let (mut a, mut b) = (ox + i32::from(s.x), ox + i32::from(s.x) + i32::from(s.len));
                let mut off = s.off as usize;
                if !inside_x {
                    if a < c.x0 {
                        off += (c.x0 - a) as usize;
                        a = c.x0;
                    }
                    b = b.min(c.x1);
                    if a >= b {
                        continue;
                    }
                }
                let len = (b - a) as usize;
                match fill {
                    Some(col) => fb.fill(base + a as usize, len, col),
                    None => fb.copy(base + a as usize, &self.px[off..off + len]),
                }
                n += len;
            }
        }
        n
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Rect {
    const ALL: Rect = Rect { x0: i32::MIN / 2, y0: i32::MIN / 2, x1: i32::MAX / 2, y1: i32::MAX / 2 };
    fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }
    fn intersect(self, o: Rect) -> Rect {
        Rect::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1))
    }
    fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
}

fn fill_rect(fb: &mut Fb16, r: Rect, color: u16) -> usize {
    let r = r.intersect(Rect::new(0, 0, fb.width as i32, fb.height as i32));
    if r.is_empty() {
        return 0;
    }
    for y in r.y0..r.y1 {
        fb.fill(y as usize * fb.stride + r.x0 as usize, (r.x1 - r.x0) as usize, color);
    }
    ((r.x1 - r.x0) * (r.y1 - r.y0)) as usize
}

// ---------------------------------------------------------------------------------
// Fonts

/// A Descent font pre-rendered at an integer scale: one mask sprite per glyph (mono
/// fonts, drawn in any colour) or colour sprite (colour fonts), plus scaled advances.
#[derive(Debug, Clone)]
pub struct GlyphSet {
    glyphs: Vec<Option<Sprite>>,
    min_char: u8,
    /// Scaled advance per glyph index.
    advance: Vec<u16>,
    /// Scaled advance for characters outside the font.
    space: u16,
    kerning: Vec<[u8; 3]>,
    kx: u16,
    /// Scaled glyph height.
    pub height: u16,
    color: bool,
}

impl GlyphSet {
    pub fn new(font: &Font, kx: usize, ky: usize, format: PixelFormat) -> Self {
        Self::build(font, kx, ky, &|rgb6| format.pack(rgb6.map(|v| (v << 2) | (v >> 4))))
    }

    /// For an 8-bit framebuffer: a colour font's own palette mapped to the nearest
    /// entries of the game palette `pal`.
    pub fn new_indexed(font: &Font, kx: usize, ky: usize, pal: &Palette) -> Self {
        Self::build(font, kx, ky, &|[r, g, b]| u16::from(closest(pal, r, g, b)))
    }

    /// As `new_indexed`, for a screen showing the 8-bit RGB palette `pal` (a PCX's).
    pub fn new_indexed_rgb(font: &Font, kx: usize, ky: usize, pal: &[[u8; 3]; 256]) -> Self {
        let near = |c: [u8; 3]| {
            let d = |p: &[u8; 3]| (0..3).map(|k| (i32::from(p[k]) - i32::from(c[k])).pow(2)).sum::<i32>();
            (0..256).min_by_key(|&i| d(&pal[i])).unwrap_or(0) as u16
        };
        Self::build(font, kx, ky, &|rgb6| near(rgb6.map(|v| (v << 2) | (v >> 4))))
    }

    /// `color` maps a colour font's 6-bit palette entries to framebuffer colours.
    fn build(font: &Font, kx: usize, ky: usize, color: &dyn Fn([u8; 3]) -> u16) -> Self {
        let lut: Option<[u16; 256]> = font.palette.map(|p| core::array::from_fn(|i| color(p[i])));
        let h = usize::from(font.height);
        let glyphs = font
            .glyphs
            .iter()
            .map(|g| {
                let w = usize::from(g.width);
                (w > 0).then(|| match &lut {
                    Some(l) => Sprite::scaled(&g.pixels, w, h, kx, ky, &|p| (p != fnt::CLEAR).then(|| l[usize::from(p)])),
                    None => Sprite::scaled(&g.pixels, w, h, kx, ky, &|p| (p != fnt::CLEAR).then_some(0)),
                })
            })
            .map(|s| {
                s.map(|mut s| {
                    if lut.is_none() {
                        s.px = Vec::new(); // a mask
                    }
                    s
                })
            })
            .collect();
        let advance = font.glyphs.iter().map(|g| g.width * kx as u16).collect();
        let space = font.advance(0, 0) * kx as u16;
        Self {
            glyphs,
            min_char: font.min_char,
            advance,
            space,
            kerning: if font.flags & fnt::flags::KERNED != 0 { font.kerning.clone() } else { Vec::new() },
            kx: kx as u16,
            height: (h * ky) as u16,
            color: lut.is_some(),
        }
    }

    fn index(&self, c: u8) -> Option<usize> {
        c.checked_sub(self.min_char).map(usize::from).filter(|&i| i < self.glyphs.len())
    }

    fn advance(&self, c: u8, next: u8) -> i32 {
        let Some(i) = self.index(c) else { return i32::from(self.space) };
        if !self.kerning.is_empty() {
            if let Some(j) = self.index(next) {
                if let Some(k) = self.kerning.iter().find(|k| usize::from(k[0]) == i && usize::from(k[1]) == j) {
                    return i32::from(u16::from(k[2]) * self.kx);
                }
            }
        }
        i32::from(self.advance[i])
    }

    /// Width in pixels of the first line of `s`.
    pub fn text_width(&self, s: &[u8]) -> i32 {
        let mut w = 0;
        for (i, &c) in s.iter().enumerate() {
            if c == b'\n' {
                break;
            }
            w += self.advance(c, s.get(i + 1).copied().unwrap_or(0));
        }
        w
    }

    /// Draws one line of text (stops at `\n`); mono fonts in `color`. Returns the
    /// pixels written.
    pub fn draw(&self, fb: &mut Fb16, x: i32, y: i32, s: &[u8], color: u16) -> usize {
        self.draw_clipped(fb, x, y, s, color, Rect::ALL)
    }

    fn draw_clipped(&self, fb: &mut Fb16, x: i32, y: i32, s: &[u8], color: u16, clip: Rect) -> usize {
        let fill = (!self.color).then_some(color);
        let (mut x, mut n) = (x, 0);
        for (i, &c) in s.iter().enumerate() {
            if c == b'\n' {
                break;
            }
            if let Some(Some(g)) = self.index(c).map(|i| &self.glyphs[i]) {
                n += g.draw(fb, x, y, clip, fill);
            }
            x += self.advance(c, s.get(i + 1).copied().unwrap_or(0));
        }
        n
    }
}

/// A short fixed-capacity text buffer (no allocation); `core::fmt::Write` target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HudText {
    len: u8,
    buf: [u8; 47],
}

impl Default for HudText {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl core::fmt::Debug for HudText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", core::str::from_utf8(self.bytes()).unwrap_or("?"))
    }
}

impl HudText {
    pub const EMPTY: Self = Self { len: 0, buf: [0; 47] };

    /// `s`, truncated to 47 bytes.
    pub fn new(s: &str) -> Self {
        let mut t = Self::EMPTY;
        let _ = t.write_str(s);
        t
    }

    pub fn bytes(&self) -> &[u8] {
        &self.buf[..usize::from(self.len)]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl Write for HudText {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if usize::from(self.len) == self.buf.len() {
                break;
            }
            self.buf[usize::from(self.len)] = b;
            self.len += 1;
        }
        Ok(())
    }
}

macro_rules! text {
    ($($arg:tt)*) => {{
        let mut t = HudText::EMPTY;
        let _ = write!(t, $($arg)*);
        t
    }};
}

// ---------------------------------------------------------------------------------
// The HUD's input

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CockpitMode {
    /// F3 "no cockpit": text HUD over the full-screen 3D view.
    #[default]
    FullScreen,
    /// The cockpit bitmap with gauges; the 3D view is the top 2/3 of the screen.
    Cockpit,
}

pub const KEY_BLUE: u8 = 1;
pub const KEY_GOLD: u8 = 2;
pub const KEY_RED: u8 = 4;

/// Everything the HUD shows, as plain `Copy` data (the engine maps its state onto it).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HudView {
    pub mode: CockpitMode,
    /// Rounded shield and energy (Descent's `f2ir`), 0..200.
    pub shields: i32,
    pub energy: i32,
    pub score: i32,
    /// Lives including the current ship (Descent shows `lives - 1` spare ships).
    pub lives: u8,
    /// Points just scored, shown under the score while `score_added_fade > 0`
    /// (Descent: `fade = clamp(time_left * 20 + 12, 10, 31)`, green level 0..31).
    pub score_added: i32,
    pub score_added_fade: u8,
    /// `KEY_BLUE | KEY_GOLD | KEY_RED`.
    pub keys: u8,
    /// 0 laser, 1 vulcan, 2 spreadfire, 3 plasma, 4 fusion.
    pub primary: u8,
    /// 0..3 (shown as 1..4).
    pub laser_level: u8,
    pub quad_lasers: bool,
    /// Vulcan rounds as Descent displays them (`vulcan_ammo_scale`).
    pub vulcan_ammo: u16,
    /// 0 concussion, 1 homing, 2 proximity bomb, 3 smart, 4 mega.
    pub secondary: u8,
    pub secondary_ammo: [u8; 5],
    /// Reticle state: the primary can fire now (has the weapon, energy/ammo, not
    /// reloading), the secondary likewise; `missile_gun` is Descent's alternating
    /// missile gun counter (the reticle shows which side fires next).
    pub primary_ready: bool,
    pub secondary_ready: bool,
    pub missile_gun: u8,
    /// A homing missile is locked on (blinking "LOCK" / cockpit warning light).
    pub homing_lock: bool,
    pub cloaked: bool,
    pub invulnerable: bool,
    /// Game time in milliseconds (blinking, invulnerability animation).
    pub time_ms: u32,
    /// HUD message lines, oldest first; empty entries are skipped.
    pub messages: [HudText; 3],
    /// The reactor countdown's seconds left ("T-n s" below the messages).
    pub countdown: Option<i16>,
    pub hide_reticle: bool,
}

// ---------------------------------------------------------------------------------
// Assets

/// Indices into Descent's `Gauges[]` table (`gauges.c`).
#[allow(dead_code)]
mod gauge {
    pub const SHIELDS: usize = 0; // 0..9: 100%..0%
    pub const INVULNERABLE: usize = 10; // 10..19
    pub const ENERGY_LEFT: usize = 21;
    pub const ENERGY_RIGHT: usize = 22;
    pub const NUMERICAL: usize = 23;
    pub const BLUE_KEY: usize = 24; // +1 gold, +2 red; +3 = "off" versions
    pub const LIVES: usize = 37;
    pub const SHIPS: usize = 38;
    pub const RETICLE_CROSS: usize = 46; // 46..47
    pub const RETICLE_PRIMARY: usize = 48; // 48..50
    pub const RETICLE_SECONDARY: usize = 51; // 51..55
    pub const HOMING_ON: usize = 56;
    pub const HOMING_OFF: usize = 57;
    pub const KEY_ICON_BLUE: usize = 68; // 68..70
}

/// Descent's `Primary/Secondary_weapon_to_weapon_info`.
const PRIMARY_WEAPON_INFO: [usize; 5] = [0, 11, 12, 13, 14];
const SECONDARY_WEAPON_INFO: [usize; 5] = [8, 15, 16, 17, 18];
const PRIMARY_NAMES: [&str; 5] = ["Laser", "Vulcan", "Spreadfire", "Plasma", "Fusion"];
const SECONDARY_NAMES_SHORT: [&str; 5] = ["Concussion", "Homing", "ProxBomb", "Smart", "Mega"];
const SECONDARY_NAMES_BOX: [&str; 5] = ["Concsn\nMissile", "Homing\nMissile", "Proxim.\nBomb", "Smart\nMissile", "Mega\nMissile"];

/// The weapon-box windows in the cockpit, one row per line from y = 151 (Descent's
/// `weapon_windows_lowres`): inclusive x spans `[primary l, r, secondary l, r]`.
/// They are transparent in the cockpit (DXX-Rebirth's `cockpit_decode_alpha`) and
/// filled black under the weapon pictures.
const WEAPON_WINDOW_TOP: i32 = 151;
const WEAPON_WINDOWS: [[u16; 4]; 43] = [
    [71, 114, 208, 255], [69, 116, 206, 257], [68, 117, 205, 258], [66, 118, 204, 259], [66, 119, 203, 260],
    [66, 119, 203, 260], [65, 119, 203, 260], [65, 119, 203, 260], [65, 119, 203, 260], [65, 119, 203, 261],
    [65, 119, 203, 261], [65, 119, 203, 261], [65, 119, 203, 261], [65, 119, 203, 261], [65, 119, 203, 261],
    [64, 119, 203, 261], [64, 119, 203, 261], [64, 119, 203, 261], [64, 119, 203, 262], [64, 119, 203, 262],
    [64, 119, 203, 262], [64, 119, 203, 262], [64, 119, 203, 262], [64, 119, 203, 262], [63, 119, 203, 262],
    [63, 118, 203, 262], [63, 118, 204, 263], [63, 118, 204, 263], [63, 118, 204, 263], [63, 118, 204, 263],
    [63, 118, 204, 263], [63, 118, 204, 263], [63, 118, 204, 263], [63, 118, 204, 263], [63, 118, 204, 263],
    [63, 118, 204, 263], [63, 118, 204, 263], [63, 117, 204, 263], [63, 117, 205, 263], [64, 116, 206, 262],
    [65, 115, 207, 261], [66, 113, 208, 260], [68, 111, 211, 255],
];

/// A sprite at a fixed screen position.
#[derive(Debug, Clone, Default)]
struct Placed {
    s: Sprite,
    x: i32,
    y: i32,
}

impl Placed {
    fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.x + i32::from(self.s.w), self.y + i32::from(self.s.h))
    }
    fn draw(&self, fb: &mut Fb16, clip: Rect) -> usize {
        self.s.draw(fb, self.x, self.y, clip, None)
    }
}

#[derive(Debug, Clone, Copy)]
struct Colors {
    green: u16,     // BM_XRGB(0,31,0)
    dim_green: u16, // BM_XRGB(0,20,0)
    msg_green: u16, // BM_XRGB(0,28,0)
    ammo_red: u16,  // BM_XRGB(20,0,0)
    shield_num: u16, // BM_XRGB(14,14,23)
    energy_num: u16, // BM_XRGB(25,18,6)
    black: u16,
    /// Score-added fade levels: BM_XRGB(0, i, 0) for i in 0..32.
    fade_green: [u16; 32],
}

#[derive(Debug)]
pub enum HudError {
    Format(ascent_formats::Error),
    Missing(&'static str),
}

impl From<ascent_formats::Error> for HudError {
    fn from(e: ascent_formats::Error) -> Self {
        HudError::Format(e)
    }
}

impl core::fmt::Display for HudError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HudError::Format(e) => write!(f, "{e}"),
            HudError::Missing(w) => write!(f, "missing {w}"),
        }
    }
}

/// Everything the HUD draws, converted once for one screen size and pixel format.
pub struct HudAssets {
    pub width: usize,
    pub height: usize,
    pub format: PixelFormat,
    /// `font3-1.fnt` (Descent's `GAME_FONT`).
    pub font: GlyphSet,
    fx: i32,
    fy: i32,
    colors: Colors,
    cockpit: Placed,
    cockpit_indexed: (Vec<u8>, u16, u16),
    shields: Vec<Placed>, // 20: rings 100%..0%, then invulnerable frames
    energy: [Placed; 2],
    numerical: Placed,
    ship: Placed,
    keys: Vec<Placed>, // 6: on blue/gold/red, off blue/gold/red
    homing: [Placed; 2],
    primary_pics: Vec<Placed>,
    secondary_pics: Vec<Placed>,
    lives: Sprite,
    key_icons: Vec<Sprite>,
    reticle: Vec<Sprite>, // gauges 46..55 relative to RETICLE_CROSS
}

/// Nearest palette entry to a 6-bit colour, Descent's `gr_find_closest_color`.
fn closest(pal: &Palette, r: u8, g: u8, b: u8) -> u8 {
    let mut best = (u32::MAX, 0u8);
    for (i, c) in pal.rgb6.iter().enumerate() {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2) as u32;
        let dist = d(c[0], r) + d(c[1], g) + d(c[2], b);
        if dist < best.0 {
            best = (dist, i as u8);
        }
    }
    best.1
}

/// The gauge tables the HUD is built from (game bitmap indices, PIG index + 1, 0 =
/// absent): the registered HAM's, or the shareware `bitmaps.tbl`'s, which lists the
/// same gauges in the same order (`tbl::shareware_hud`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HudTables {
    pub gauges: Vec<u16>,
    pub cockpit_bitmaps: Vec<u16>,
    pub weapon_pictures: Vec<u16>,
}

impl HudTables {
    pub fn registered(ham: &Ham) -> Self {
        Self { gauges: ham.gauges.clone(), cockpit_bitmaps: ham.cockpit_bitmaps.clone(), weapon_pictures: ham.weapon_pictures.clone() }
    }

    /// From the shareware HOG's `bitmaps.bin` (the encoded `bitmaps.tbl`).
    pub fn shareware(bitmaps_bin: &[u8], pig: &Pig) -> Self {
        let t = tbl::shareware_hud(bitmaps_bin, pig);
        Self { gauges: t.gauges, cockpit_bitmaps: t.cockpit_bitmaps, weapon_pictures: t.weapon_pictures }
    }
}

impl HudAssets {
    /// Builds the HUD for a `width x height` screen in `format` from the registered
    /// data (gauge tables from the HAM, bitmaps from the PIG, the font from the HOG).
    pub fn load(hog: &Hog, pig: &Pig, ham: &Ham, palette: &Palette, width: usize, height: usize, format: PixelFormat) -> Result<Self, HudError> {
        Self::load_tables(hog, pig, &HudTables::registered(ham), palette, width, height, format)
    }

    /// The same from the shareware data (`bitmaps_bin` = the HOG's `bitmaps.bin`). The
    /// shareware set has no key icons for the full-screen HUD (Descent skips them too)
    /// and no pictures for the registered-only weapons.
    pub fn load_shareware(hog: &Hog, pig: &Pig, bitmaps_bin: &[u8], palette: &Palette, width: usize, height: usize, format: PixelFormat) -> Result<Self, HudError> {
        Self::load_tables(hog, pig, &HudTables::shareware(bitmaps_bin, pig), palette, width, height, format)
    }

    pub fn load_tables(hog: &Hog, pig: &Pig, tables: &HudTables, palette: &Palette, width: usize, height: usize, format: PixelFormat) -> Result<Self, HudError> {
        if tables.gauges.len() <= gauge::HOMING_OFF {
            return Err(HudError::Missing("gauge table"));
        }
        // Colours in the framebuffer's format; 8-bit indexed: the palette index itself.
        let lut: [u16; 256] = core::array::from_fn(|i| if format.is_indexed() { i as u16 } else { format.pack(palette.rgb8(i as u8)) });
        let key = |p: u8| (p != ascent_formats::palette::TRANSPARENT).then(|| lut[usize::from(p)]);
        let bitmap = |game: u16| -> Result<(Vec<u8>, usize, usize), HudError> {
            let i = usize::from(game.checked_sub(1).ok_or(HudError::Missing("gauge bitmap"))?);
            let h = pig.bitmaps.get(i).ok_or(HudError::Missing("gauge bitmap"))?;
            Ok((pig.bitmap_pixels(i)?, usize::from(h.width), usize::from(h.height)))
        };
        let place = |game: u16, lx: i32, ly: i32| -> Result<Placed, HudError> {
            let (px, w, h) = bitmap(game)?;
            let (s, x, y) = Sprite::placed(&px, w, h, lx, ly, width, height, &key);
            Ok(Placed { s, x, y })
        };
        let g = |i: usize| tables.gauges[i];
        let fx = (width / 320).max(1);
        let fy = (height / 200).max(1);
        let ar = fx.min(fy);
        let icon = |game: u16| -> Result<Sprite, HudError> {
            let (px, w, h) = bitmap(game)?;
            Ok(Sprite::scaled(&px, w, h, ar, ar, &key))
        };

        let font = Font::parse(hog.get("font3-1.fnt").ok_or(HudError::Missing("font3-1.fnt"))?)?;
        let font = if format.is_indexed() { GlyphSet::new_indexed(&font, fx, fy, palette) } else { GlyphSet::new(&font, fx, fy, format) };
        let c = |r: u8, gg: u8, b: u8| lut[usize::from(closest(palette, r * 2, gg * 2, b * 2))];
        let colors = Colors {
            green: c(0, 31, 0),
            dim_green: c(0, 20, 0),
            msg_green: c(0, 28, 0),
            ammo_red: c(20, 0, 0),
            shield_num: c(14, 14, 23),
            energy_num: c(25, 18, 6),
            black: lut[usize::from(closest(palette, 0, 0, 0))],
            fade_green: core::array::from_fn(|i| c(0, i as u8, 0)),
        };

        let cockpit_game = *tables.cockpit_bitmaps.first().filter(|&&g| g != 0).ok_or(HudError::Missing("cockpit bitmap"))?;
        let (cpx, cw, ch) = bitmap(cockpit_game)?;
        let cockpit = {
            let mut px = cpx.clone();
            if (cw, ch) == (320, 200) {
                for (i, w) in WEAPON_WINDOWS.iter().enumerate() {
                    let row = (WEAPON_WINDOW_TOP as usize + i) * cw;
                    px[row + usize::from(w[0])..=row + usize::from(w[1])].fill(ascent_formats::palette::TRANSPARENT);
                    px[row + usize::from(w[2])..=row + usize::from(w[3])].fill(ascent_formats::palette::TRANSPARENT);
                }
            }
            let (s, x, y) = Sprite::placed(&px, cw, ch, 0, 0, width, height, &key);
            Placed { s, x, y }
        };
        let shields = (0..20).map(|i| place(g(gauge::SHIELDS + i), 146, 155)).collect::<Result<Vec<_>, _>>()?;
        let keys = [(45, 152), (44, 162), (43, 172), (45, 152), (44, 162), (43, 172)]
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| place(g(gauge::BLUE_KEY + i), x, y))
            .collect::<Result<Vec<_>, _>>()?;
        // A weapon without a picture in this PIG (shareware: plasma, fusion, mega) draws
        // an empty box.
        let pic = |wi: usize, x: i32| match tables.weapon_pictures.get(wi).copied().filter(|&g| g != 0) {
            Some(game) => place(game, x, 154),
            None => Ok(Placed::default()),
        };
        let key_icons = match tables.gauges.get(gauge::KEY_ICON_BLUE..gauge::KEY_ICON_BLUE + 3) {
            Some(k) if k.iter().all(|&g| g != 0) => k.iter().map(|&g| icon(g)).collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        Ok(Self {
            width,
            height,
            format,
            font,
            fx: fx as i32,
            fy: fy as i32,
            colors,
            cockpit,
            cockpit_indexed: (cpx, cw as u16, ch as u16),
            shields,
            energy: [place(g(gauge::ENERGY_LEFT), 70, 131)?, place(g(gauge::ENERGY_RIGHT), 190, 131)?],
            numerical: place(g(gauge::NUMERICAL), 154, 130)?,
            ship: place(g(gauge::SHIPS), 146 + 5, 155 + 5)?,
            keys,
            homing: [place(g(gauge::HOMING_ON), 7, 171)?, place(g(gauge::HOMING_OFF), 7, 171)?],
            primary_pics: PRIMARY_WEAPON_INFO.iter().map(|&w| pic(w, 64)).collect::<Result<Vec<_>, _>>()?,
            secondary_pics: SECONDARY_WEAPON_INFO.iter().map(|&w| pic(w, 234)).collect::<Result<Vec<_>, _>>()?,
            lives: icon(g(gauge::LIVES))?,
            key_icons,
            reticle: (gauge::RETICLE_CROSS..=gauge::RETICLE_SECONDARY + 4).map(|i| icon(g(i))).collect::<Result<Vec<_>, _>>()?,
        })
    }

    /// The cockpit bitmap as stored (palette indices, 255 = transparent window), e.g.
    /// for drawing it as keyed textured quads instead: (pixels, width, height).
    pub fn cockpit_indexed(&self) -> (&[u8], u16, u16) {
        (&self.cockpit_indexed.0, self.cockpit_indexed.1, self.cockpit_indexed.2)
    }

    /// For each of the screen's first `rows` rows, the x range `[x0, x1)` seen through the
    /// cockpit window (everything else on the row is covered by the cockpit frame), so a
    /// software renderer can skip pixels the cockpit will paint over. `(0, 0)`: covered.
    /// Assumes the cockpit bitmap spans the whole screen, as Descent's `cockpit.bbm` does.
    pub fn cockpit_window_rows(&self, rows: usize) -> Vec<(u16, u16)> {
        let (px, sw, sh) = self.cockpit_indexed();
        let (sw, sh) = (usize::from(sw), usize::from(sh));
        let (w, h) = (self.width, self.height);
        (0..rows)
            .map(|y| {
                let sy = (y * sh / h.max(1)).min(sh.saturating_sub(1));
                let row = &px[sy * sw..(sy + 1) * sw];
                match (row.iter().position(|&c| c == 255), row.iter().rposition(|&c| c == 255)) {
                    (Some(a), Some(b)) => ((a * w / sw) as u16, ((b + 1) * w).div_ceil(sw).min(w) as u16),
                    _ => (0, 0),
                }
            })
            .collect()
    }

    /// Like [`Self::cockpit_window_rows`] but every visible run of each row (the cockpit's
    /// struts cross the window): `(start, runs)` where row `y`'s runs are
    /// `runs[start[y]..start[y + 1]]`, each `[x0, x1)` in screen pixels.
    pub fn cockpit_window_spans(&self, rows: usize) -> (Vec<u32>, Vec<(u16, u16)>) {
        let (px, sw, sh) = self.cockpit_indexed();
        let (sw, sh) = (usize::from(sw), usize::from(sh));
        let (w, h) = (self.width, self.height);
        let mut start = Vec::with_capacity(rows + 1);
        let mut runs = Vec::new();
        for y in 0..rows {
            start.push(runs.len() as u32);
            let sy = (y * sh / h.max(1)).min(sh.saturating_sub(1));
            let row = &px[sy * sw..(sy + 1) * sw];
            let mut x = 0;
            while x < sw {
                if row[x] != 255 {
                    x += 1;
                    continue;
                }
                let a = x;
                while x < sw && row[x] == 255 {
                    x += 1;
                }
                runs.push(((a * w / sw) as u16, (x * w).div_ceil(sw).min(w) as u16));
            }
        }
        start.push(runs.len() as u32);
        (start, runs)
    }

    /// The cockpit at screen resolution for the first `rows` rows (`width` pixels each):
    /// palette indices, 255 where its window shows the 3D view. Exactly the pixels the
    /// scaled cockpit sprite paints (same 320x200 mapping), so a software renderer can
    /// write the view around it without touching it ([`transparent_runs`]).
    pub fn cockpit_layer(&self, rows: usize) -> Vec<u8> {
        let (px, sw, sh) = self.cockpit_indexed();
        let (sw, sh) = (usize::from(sw), usize::from(sh));
        let (w, h) = (self.width, self.height);
        let mut out = vec![255u8; rows * w];
        if sw == 0 || sh == 0 {
            return out;
        }
        for y in 0..rows.min(h) {
            let sy = (y * 200 / h).min(sh - 1);
            for x in 0..w {
                out[y * w + x] = px[sy * sw + (x * 320 / w).min(sw - 1)];
            }
        }
        out
    }

    /// Opaque pixels of the scaled cockpit (the software cockpit's full-redraw cost).
    pub fn cockpit_pixels(&self) -> usize {
        self.cockpit.s.opaque_pixels()
    }

    /// Opaque cockpit pixels in screen rows `0..row`: what the cached renderer writes
    /// every frame when the rows from `row` down are preserved.
    pub fn cockpit_pixels_above(&self, row: usize) -> usize {
        self.cockpit.s.opaque_pixels_above(row as i32 - self.cockpit.y)
    }

    /// A 16-bit value no HUD pixel can have (none of the sprites', glyphs' or text
    /// colours, nor any of `extra`), searched upwards from `from`: a "nothing drawn here"
    /// marker for a buffer the HUD is composed into (e.g. for keyed textures).
    pub fn spare_color(&self, extra: &[u16], from: u16) -> u16 {
        let mut used = vec![0u32; 65536 / 32];
        let mut mark = |c: u16| used[usize::from(c) / 32] |= 1 << (c % 32);
        let c = &self.colors;
        for &v in [c.green, c.dim_green, c.msg_green, c.ammo_red, c.shield_num, c.energy_num, c.black].iter().chain(&c.fade_green).chain(extra) {
            mark(v);
        }
        let placed = [&self.cockpit, &self.energy[0], &self.energy[1], &self.numerical, &self.ship].into_iter()
            .chain(&self.shields).chain(&self.keys).chain(&self.homing).chain(&self.primary_pics).chain(&self.secondary_pics);
        let sprites = placed.map(|p| &p.s).chain(core::iter::once(&self.lives)).chain(&self.key_icons).chain(&self.reticle)
            .chain(self.font.glyphs.iter().flatten());
        for s in sprites {
            for &v in &s.px {
                mark(v);
            }
        }
        (0..=u16::MAX).map(|k| from.wrapping_add(k)).find(|&v| used[usize::from(v) / 32] & (1 << (v % 32)) == 0).unwrap_or(from)
    }

    fn sx(&self, x: i32) -> i32 {
        up(x, self.width, 320)
    }
    fn sy(&self, y: i32) -> i32 {
        up(y, self.height, 200)
    }
    /// Descent's `LINE_SPACING` for `GAME_FONT`.
    fn line(&self) -> i32 {
        i32::from(self.font.height) + self.fy
    }
    /// The 3D view's height in this mode (the reticle is centred in it).
    pub fn view_height(&self, mode: CockpitMode) -> usize {
        match mode {
            CockpitMode::FullScreen => self.height,
            CockpitMode::Cockpit => self.height * 2 / 3,
        }
    }
}

/// The runs of 255 (transparent) in each `w`-pixel row of `layer`: `(start, runs)` where
/// row `y`'s runs are `runs[start[y]..start[y + 1]]`, each `[x0, x1)`.
pub fn transparent_runs(layer: &[u8], w: usize) -> (Vec<u32>, Vec<(u16, u16)>) {
    let mut start = Vec::new();
    let mut runs = Vec::new();
    for row in layer.chunks_exact(w.max(1)) {
        start.push(runs.len() as u32);
        let mut x = 0;
        while x < row.len() {
            if row[x] != 255 {
                x += 1;
                continue;
            }
            let a = x;
            while x < row.len() && row[x] == 255 {
                x += 1;
            }
            runs.push((a as u16, x as u16));
        }
    }
    start.push(runs.len() as u32);
    (start, runs)
}

// ---------------------------------------------------------------------------------
// Drawing

/// Cockpit gauges that can be cached per back buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Energy,
    Numerical,
    Shield,
    Keys,
    Homing,
    PrimaryBox,
    SecondaryBox,
}

const ITEMS: [Item; 7] = [Item::Energy, Item::Numerical, Item::Shield, Item::Keys, Item::Homing, Item::PrimaryBox, Item::SecondaryBox];

impl Item {
    /// What the gauge shows; a change means it needs redrawing.
    fn key(self, v: &HudView) -> u64 {
        let t = |a: i32, b: i32| (a as u32 as u64) << 32 | b as u32 as u64;
        match self {
            Item::Energy => v.energy.clamp(0, 100) as u64,
            Item::Numerical => t(v.shields.max(0), v.energy),
            Item::Shield if v.invulnerable => 1 << 40 | u64::from(invuln_frame(v)),
            Item::Shield => (v.shields.clamp(0, 100) / 10) as u64,
            Item::Keys => u64::from(v.keys),
            Item::Homing => u64::from(homing_blink(v)),
            Item::PrimaryBox => {
                let ammo = if v.primary == 1 { u64::from(v.vulcan_ammo) } else { 0 };
                u64::from(v.primary) | u64::from(v.laser_level) << 8 | u64::from(v.quad_lasers) << 16 | ammo << 24
            }
            Item::SecondaryBox => u64::from(v.secondary) | u64::from(v.secondary_ammo[usize::from(v.secondary.min(4))]) << 8,
        }
    }

    /// Screen area the gauge covers (cockpit restored there before redrawing).
    fn rect(self, a: &HudAssets) -> Rect {
        let r = |x0: i32, y0: i32, x1: i32, y1: i32| Rect::new(a.sx(x0), a.sy(y0), a.sx(x1), a.sy(y1));
        match self {
            Item::Energy => {
                let (l, rt) = (a.energy[0].rect(), a.energy[1].rect());
                Rect::new(l.x0, l.y0.min(rt.y0), rt.x1, l.y1.max(rt.y1))
            }
            Item::Numerical => a.numerical.rect(),
            Item::Shield => a.shields[0].rect(),
            Item::Keys => r(43, 152, 56, 179),
            Item::Homing => a.homing[0].rect(),
            Item::PrimaryBox => r(63, 151, 122, 195),
            Item::SecondaryBox => r(202, 151, 265, 195),
        }
    }
}

fn invuln_frame(v: &HudView) -> u8 {
    ((v.time_ms / 100) % 10) as u8
}

/// Descent blinks on `GameTime & 0x4000` (fix seconds): 0.25 s on, 0.25 s off.
fn blink(v: &HudView) -> bool {
    (u64::from(v.time_ms) * 65536 / 1000) & 0x4000 != 0
}

fn homing_blink(v: &HudView) -> bool {
    v.homing_lock && blink(v)
}

impl HudView {
    /// The view with `time_ms` replaced by the only things the HUD draws from it (the
    /// homing warning's blink, the invulnerability frame): two views with equal keys draw
    /// the same pixels, so a cached copy of the HUD stays valid while the key is unchanged.
    pub fn draw_key(&self) -> HudView {
        let phase = u32::from(homing_blink(self)) | if self.invulnerable { (u32::from(invuln_frame(self)) + 1) << 1 } else { 0 };
        HudView { time_ms: phase, ..*self }
    }
}

/// Pixel counts of the last frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HudStats {
    pub pixels: usize,
    /// Cached cockpit gauges redrawn this frame.
    pub items_redrawn: usize,
}

/// Per-back-buffer state: what the cached part of the cockpit shows in that buffer.
#[derive(Debug, Clone, Copy)]
struct BufState {
    valid: bool,
    keys: [u64; ITEMS.len()],
}

/// The HUD with dirty tracking over a flip chain (see the module docs).
pub struct HudRenderer {
    bufs: Vec<BufState>,
    cur: usize,
    preserved_from_row: Option<usize>,
    /// Draw the cockpit bitmap in software (default). Set to false when the 3D pass
    /// already draws it (e.g. `HudAssets::cockpit_indexed` as keyed quads): only the
    /// gauges and text are then drawn here, every frame.
    pub software_cockpit: bool,
    /// The 3D pass writes only the cockpit window's transparent pixels (a software
    /// renderer masked by [`HudAssets::cockpit_layer`]): the cockpit frame then survives
    /// in each buffer and is only restored under the text and reticle overlays.
    pub view_masked: bool,
    /// A buffer only the HUD draws into (composed for textures): every area the HUD
    /// redraws is first filled with this colour, which stands for "transparent" (a fresh
    /// buffer all of it). Use with `view_masked` and `preserved_from_row = Some(0)`.
    pub clear: Option<u16>,
    pub stats: HudStats,
}

impl HudRenderer {
    /// `buffers`: surfaces in the flip chain (2 for front + back). `preserved_from_row`:
    /// rows from here down are not touched by the 3D pass between frames (only used in
    /// cockpit mode); `None` redraws everything every frame.
    pub fn new(buffers: usize, preserved_from_row: Option<usize>) -> Self {
        let st = BufState { valid: false, keys: [0; ITEMS.len()] };
        Self { bufs: vec![st; buffers.max(1)], cur: 0, preserved_from_row, software_cockpit: true, view_masked: false, clear: None, stats: HudStats::default() }
    }

    /// Forget what the buffers hold (after menus, mode switches, lost surfaces).
    pub fn invalidate(&mut self) {
        self.bufs.iter_mut().for_each(|b| b.valid = false);
    }

    pub fn draw(&mut self, fb: &mut Fb16, a: &HudAssets, v: &HudView) {
        let n = self.bufs.len();
        self.cur = (self.cur + 1) % n;
        let mut st = HudStats::default();
        match v.mode {
            CockpitMode::FullScreen => {
                self.invalidate();
                st.pixels += draw_fullscreen(fb, a, v);
            }
            CockpitMode::Cockpit => {
                let sw = self.software_cockpit;
                let keep = match self.preserved_from_row {
                    Some(r) if sw => r as i32,
                    _ => fb.height as i32,
                };
                let buf = &mut self.bufs[self.cur];
                let fresh = !buf.valid;
                // Cockpit: all of it into a fresh buffer, else only the rows the 3D pass
                // drew over.
                let clear = self.clear;
                let restore = |fb: &mut Fb16, r: Rect| clear.map_or(0, |c| fill_rect(fb, r, c)) + a.cockpit.draw(fb, r);
                if sw && fresh {
                    st.pixels += restore(fb, Rect::ALL);
                } else if sw && self.view_masked {
                    // Only where the overlays drew over the frame (two frames ago, in this
                    // buffer): the message / score band and the reticle.
                    for r in overlay_rects(fb, a, v) {
                        st.pixels += restore(fb, r);
                    }
                } else if sw {
                    st.pixels += a.cockpit.draw(fb, Rect::new(0, 0, fb.width as i32, keep));
                }
                for (i, item) in ITEMS.iter().enumerate() {
                    let key = item.key(v);
                    let r = item.rect(a);
                    if fresh || buf.keys[i] != key {
                        if sw && !fresh && *item != Item::PrimaryBox && *item != Item::SecondaryBox {
                            st.pixels += restore(fb, r);
                        }
                        st.pixels += draw_item(fb, a, v, *item, sw, Rect::ALL);
                        st.items_redrawn += 1;
                        buf.keys[i] = key;
                    } else if r.y0 < keep {
                        // Unchanged but straddling the 3D view (energy bars, numerical
                        // display): only the rows the 3D pass overwrote; the rest still
                        // shows the same value.
                        st.pixels += draw_item(fb, a, v, *item, sw, Rect::new(0, 0, fb.width as i32, keep));
                    }
                }
                buf.valid = true;
                st.pixels += draw_overlays(fb, a, v);
            }
        }
        self.stats = st;
    }
}

/// Draws the whole HUD for `v` (no caching). Returns the pixels written.
pub fn draw_hud(fb: &mut Fb16, a: &HudAssets, v: &HudView) -> usize {
    match v.mode {
        CockpitMode::FullScreen => draw_fullscreen(fb, a, v),
        CockpitMode::Cockpit => {
            let mut n = a.cockpit.draw(fb, Rect::ALL);
            for item in ITEMS {
                n += draw_item(fb, a, v, item, true, Rect::ALL);
            }
            n + draw_overlays(fb, a, v)
        }
    }
}

/// Areas [`draw_overlays`] may draw into: the top band (messages, score, score added,
/// lives) and a box around the reticle.
fn overlay_rects(fb: &Fb16, a: &HudAssets, v: &HudView) -> [Rect; 2] {
    let w = fb.width as i32;
    let ar = a.fx.min(a.fy);
    let (cx, cy) = (w / 2, (a.view_height(v.mode) / 2) as i32);
    [Rect::new(0, 0, w, a.fy + 4 * a.line()), Rect::new(cx - 24 * ar, cy - 16 * ar, cx + 24 * ar, cy + 24 * ar)]
}

fn reticle(fb: &mut Fb16, a: &HudAssets, v: &HudView) -> usize {
    if v.hide_reticle {
        return 0;
    }
    let (cx, cy) = ((fb.width / 2) as i32, (a.view_height(v.mode) / 2) as i32);
    let mut primary = usize::from(v.primary_ready);
    if primary == 1 && v.primary == 0 && v.quad_lasers {
        primary += 1;
    }
    let has_ammo = v.secondary_ammo.get(usize::from(v.secondary)).is_some_and(|&n| n > 0);
    let mut secondary = usize::from(v.secondary_ready && has_ammo);
    if v.secondary == 2 {
        secondary += 3; // proximity bombs drop from the back (gun 7)
    } else if secondary == 1 && v.missile_gun & 1 == 0 {
        secondary += 1;
    }
    let cross = usize::from(primary > 0 || secondary > 0);
    // Low-res "big" offsets from Descent's reticle table, at the HUD icon scale.
    let ar = a.fx.min(a.fy);
    let mut n = 0;
    for (idx, (ox, oy)) in [(cross, (-4, -2)), (2 + primary, (-15, 6)), (5 + secondary, (-12, 1))] {
        if let Some(s) = a.reticle.get(idx) {
            n += s.draw(fb, cx + ox * ar, cy + oy * ar, Rect::ALL, None);
        }
    }
    n
}

/// Score, score added, lives, messages, reticle: over the 3D view in both modes.
fn draw_overlays(fb: &mut Fb16, a: &HudAssets, v: &HudView) -> usize {
    let (w, line) = (fb.width as i32, a.line());
    let c = &a.colors;
    let mut n = 0;
    // Messages, centred from the top.
    let mut y = a.fy;
    for m in v.messages.iter().filter(|m| !m.is_empty()) {
        let tw = a.font.text_width(m.bytes());
        n += a.font.draw(fb, (w - tw) / 2, y, m.bytes(), c.msg_green);
        y += line;
    }
    // The reactor countdown (`render_countdown_gauge`): centred, under the messages.
    if let Some(secs) = v.countdown {
        let s = text!("T-{} s", secs);
        let tw = a.font.text_width(s.bytes());
        n += a.font.draw(fb, (w - tw) / 2, a.fy + 3 * line, s.bytes(), c.green);
    }
    let toolong = v.messages.iter().any(|m| m.bytes().len() > 38);
    if !toolong {
        let s = text!("Score: {:5}", v.score);
        let tw = a.font.text_width(s.bytes());
        n += a.font.draw(fb, w - tw - a.fx, a.fy, s.bytes(), c.green);
        if v.score_added_fade > 0 && v.score_added != 0 {
            let s = text!("{:5}", v.score_added);
            let tw = a.font.text_width(s.bytes());
            let right = if v.mode == CockpitMode::FullScreen { 1 } else { 12 };
            let col = c.fade_green[usize::from(v.score_added_fade.min(31))];
            n += a.font.draw(fb, w - tw - right * a.fx, line + a.fy, s.bytes(), col);
        }
        // Spare ships.
        if v.lives > 1 {
            let x = if v.mode == CockpitMode::Cockpit { a.sx(7) } else { 2 * a.fx };
            n += a.lives.draw(fb, x, a.fy, Rect::ALL, None);
            let s = text!(" x {}", v.lives - 1);
            n += a.font.draw(fb, x + i32::from(a.lives.w), a.fy, s.bytes(), c.dim_green);
        }
    }
    n + reticle(fb, a, v)
}

fn draw_fullscreen(fb: &mut Fb16, a: &HudAssets, v: &HudView) -> usize {
    let (w, h, line) = (fb.width as i32, fb.height as i32, a.line());
    let c = &a.colors;
    let f = &a.font;
    let mut n = 0;
    // Bottom left: energy, shield above it, cloak/invulnerable above that.
    let mut y = h - line;
    n += f.draw(fb, a.fx, y, text!("Energy: {}", v.energy.max(0)).bytes(), c.green);
    y -= line;
    n += f.draw(fb, a.fx, y, text!("Shield: {}", v.shields.max(0)).bytes(), c.green);
    y -= line;
    if v.cloaked {
        n += f.draw(fb, a.fx, y, b"Cloaked", c.green);
    }
    if v.invulnerable {
        n += f.draw(fb, a.fx, y - line, b"Invulnerable", c.green);
    }
    // Bottom right: primary weapon, then secondary weapon + ammo.
    let pi = usize::from(v.primary.min(4));
    let prim = match pi {
        0 if v.quad_lasers => text!("Quad Laser {}", v.laser_level + 1),
        0 => text!("Laser {}", v.laser_level + 1),
        1 => text!("Vulcan: {}", v.vulcan_ammo),
        _ => HudText::new(PRIMARY_NAMES[pi]),
    };
    let right = w - a.fx;
    n += f.draw(fb, right - f.text_width(prim.bytes()), h - 2 * line, prim.bytes(), c.green);
    let si = usize::from(v.secondary.min(4));
    let sec = text!("{} {}", SECONDARY_NAMES_SHORT[si], v.secondary_ammo[si]);
    n += f.draw(fb, right - f.text_width(sec.bytes()), h - line, sec.bytes(), c.green);
    // Homing lock: blinking "LOCK", bottom centre.
    if homing_blink(v) {
        let tw = f.text_width(b"LOCK");
        n += f.draw(fb, (w - tw) / 2, h - line, b"LOCK", c.green);
    }
    // Keys under the lives icon.
    if v.keys != 0 {
        let ar = a.fx.min(a.fy);
        let ky = i32::from(a.lives.h) + 2 * ar + a.fy;
        let mut x = 2 * a.fx;
        for (i, icon) in a.key_icons.iter().enumerate() {
            if v.keys & (1 << i) != 0 {
                n += icon.draw(fb, x, ky, Rect::ALL, None);
            }
            x += i32::from(icon.w) + 3 * ar;
        }
    }
    n + draw_overlays(fb, a, v)
}

/// Draws one cockpit gauge, clipped to `clip` (the cached renderer redraws only the rows
/// of an unchanged gauge that the 3D pass overwrote).
fn draw_item(fb: &mut Fb16, a: &HudAssets, v: &HudView, item: Item, cockpit_overlay: bool, clip: Rect) -> usize {
    let c = &a.colors;
    let f = &a.font;
    let all = clip;
    match item {
        Item::Energy => {
            let mut n = a.energy[0].draw(fb, all) + a.energy[1].draw(fb, all);
            let e = v.energy.clamp(0, 100);
            if e < 100 {
                // Descent's draw_energy_bar (320x200 units): black out the drained part
                // of each slanted bar, row by row.
                let not_e = 63 - e * 63 / 100;
                for y in 0..8 {
                    let x1 = 6 - y;
                    let x2 = (x1 + not_e).min(64 - y / 3);
                    if x2 > x1 {
                        let r = Rect::new(a.sx(70 + x1), a.sy(131 + y), a.sx(70 + x2 + 1), a.sy(132 + y));
                        n += fill_rect(fb, r.intersect(all), c.black);
                    }
                    let x2 = 58 + y;
                    let x1 = (x2 - not_e).max(y / 3);
                    if x2 > x1 {
                        let r = Rect::new(a.sx(190 + x1), a.sy(131 + y), a.sx(190 + x2 + 1), a.sy(132 + y));
                        n += fill_rect(fb, r.intersect(all), c.black);
                    }
                }
            }
            n
        }
        Item::Numerical => {
            let mut n = a.numerical.draw(fb, all);
            let xb = (a.width as f32 / 1.951) as i32;
            let width_str = |v: i32| -> &'static [u8] {
                match v {
                    200.. => b"200",
                    100..=199 => b"100",
                    10..=99 => b"00",
                    _ => b"0",
                }
            };
            let sh = v.shields.max(0);
            let s = text!("{}", sh);
            n += f.draw_clipped(fb, xb - f.text_width(width_str(sh)) / 2, (a.height as f32 / 1.365) as i32, s.bytes(), c.shield_num, all);
            let en = v.energy.max(0);
            let s = text!("{}", en);
            n += f.draw_clipped(fb, xb - f.text_width(width_str(en)) / 2, (a.height as f32 / 1.5) as i32, s.bytes(), c.energy_num, all);
            n
        }
        Item::Shield => {
            let mut n = a.ship.draw(fb, all);
            let i = if v.invulnerable {
                10 + usize::from(invuln_frame(v))
            } else {
                let s = v.shields.clamp(0, 100);
                9 - if s >= 100 { 9 } else { (s / 10) as usize }
            };
            n += a.shields[i].draw(fb, all);
            n
        }
        Item::Keys => (0..3).map(|i| a.keys[if v.keys & (1 << i) != 0 { i } else { i + 3 }].draw(fb, all)).sum(),
        Item::Homing => a.homing[usize::from(!homing_blink(v))].draw(fb, all),
        Item::PrimaryBox | Item::SecondaryBox => {
            let primary = item == Item::PrimaryBox;
            let r = item.rect(a).intersect(all);
            let mut n = 0;
            let k = if primary { 0 } else { 2 };
            for (i, w) in WEAPON_WINDOWS.iter().enumerate() {
                let y = WEAPON_WINDOW_TOP + i as i32;
                let span = Rect::new(a.sx(i32::from(w[k])), a.sy(y), a.sx(i32::from(w[k + 1]) + 1), a.sy(y + 1));
                n += fill_rect(fb, span.intersect(all), c.black);
            }
            let line = a.line();
            let (pics, wi, tx, ty) = if primary {
                (&a.primary_pics, usize::from(v.primary.min(4)), 87, 157)
            } else {
                (&a.secondary_pics, usize::from(v.secondary.min(4)), 207, 157)
            };
            n += pics[wi].draw(fb, all);
            let (tx, ty) = (a.sx(tx), a.sy(ty));
            let name = if primary { PRIMARY_NAMES[wi] } else { SECONDARY_NAMES_BOX[wi] };
            // Text is clipped to the box so a long name ("Spreadfire") cannot leave
            // stale pixels on the cockpit when the cached renderer redraws the box.
            for (k, l) in name.split('\n').enumerate() {
                n += f.draw_clipped(fb, tx, ty + k as i32 * line, l.as_bytes(), c.dim_green, r);
            }
            if primary && wi == 0 {
                n += f.draw_clipped(fb, tx, ty + line, text!("LVL: {}", v.laser_level + 1).bytes(), c.dim_green, r);
                if v.quad_lasers {
                    n += f.draw_clipped(fb, tx, ty + 2 * line, b"QUAD", c.dim_green, r);
                }
            }
            // Ammo: vulcan rounds, missile count.
            let ammo = if primary {
                (wi == 1).then_some((u32::from(v.vulcan_ammo), a.sx(93)))
            } else {
                Some((u32::from(v.secondary_ammo[wi]), a.sx(213)))
            };
            if let Some((count, ax)) = ammo {
                n += f.draw_clipped(fb, ax, a.sy(171), text!("{:03}", count).bytes(), c.ammo_red, r);
            }
            // The cockpit frame over the box edges, clipping what overflows the window
            // (DXX-Rebirth's draw_wbu_overlay).
            if cockpit_overlay {
                n += a.cockpit.draw(fb, r);
            }
            n
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_formats() {
        assert_eq!(PixelFormat::from_masks(0x7C00, 0x03E0, 0x001F), Some(PixelFormat::RGB555));
        assert_eq!(PixelFormat::from_masks(0xF800, 0x07E0, 0x001F), Some(PixelFormat::RGB565));
        assert_eq!(PixelFormat::from_masks(0, 0x07E0, 0x001F), None);
        assert_eq!(PixelFormat::RGB555.pack([255, 0, 255]), 0x7C1F);
        assert_eq!(PixelFormat::RGB565.pack([0, 255, 0]), 0x07E0);
        for f in [PixelFormat::RGB555, PixelFormat::RGB565] {
            assert_eq!(f.unpack(f.pack([255, 255, 255])), [255, 255, 255]);
            assert_eq!(f.unpack(f.pack([0, 0, 0])), [0, 0, 0]);
        }
    }

    #[test]
    fn tracked_tiles() {
        let mut px = vec![0u16; 640 * 480];
        let mut boxes = [EMPTY_BOX; 20];
        let mut fb = Fb16::new(&mut px, 640, 480, 640, PixelFormat::RGB565);
        fb.fill(0, 4, 1);
        fb.track_tiles(7, &mut boxes);
        fb.fill(130 * 640 + 120, 20, 1); // row 130, x 120..140: tiles (0, 1) and (1, 1)
        fb.fill(131 * 640 + 125, 2, 1);
        fb.copy(479 * 640 + 639, &[2]);
        drop(fb);
        assert_eq!(boxes[5], [120, 130, 128, 132]);
        assert_eq!(boxes[6], [128, 130, 140, 131]);
        assert_eq!(boxes[19], [639, 479, 640, 480]);
        assert_eq!(boxes.iter().filter(|b| **b != EMPTY_BOX).count(), 3);
    }

    #[test]
    fn draw_key_keeps_only_what_time_changes() {
        let v = |t: u32| HudView { time_ms: t, ..Default::default() };
        // Nothing blinks or animates: any two times draw the same.
        assert_eq!(v(0).draw_key(), v(12_345).draw_key());
        // The homing warning blinks every 0.25 s; the invulnerable ring animates at 10 fps.
        let homing = |t: u32| HudView { homing_lock: true, ..v(t) };
        assert_ne!(homing(0).draw_key(), homing(250).draw_key());
        assert_eq!(homing(0).draw_key(), homing(100).draw_key());
        let invuln = |t: u32| HudView { invulnerable: true, ..v(t) };
        assert_ne!(invuln(0).draw_key(), invuln(100).draw_key());
        assert_eq!(invuln(0).draw_key(), invuln(1000).draw_key());
    }

    #[test]
    fn placed_sprites_tile_the_scaled_screen() {
        // Two 160x100 halves of a 320x200 image placed side by side / stacked cover a
        // 640x480 screen exactly once.
        let src = vec![1u8; 160 * 100];
        let mut cover = vec![0u8; 640 * 480];
        for (lx, ly) in [(0, 0), (160, 0), (0, 100), (160, 100)] {
            let (s, x, y) = Sprite::placed(&src, 160, 100, lx, ly, 640, 480, &|_| Some(0));
            for ry in 0..usize::from(s.h) {
                for sp in &s.spans[s.rows[ry] as usize..s.rows[ry + 1] as usize] {
                    for xx in 0..usize::from(sp.len) {
                        cover[(y as usize + ry) * 640 + x as usize + usize::from(sp.x) + xx] += 1;
                    }
                }
            }
        }
        assert!(cover.iter().all(|&c| c == 1));
    }

    #[test]
    fn sprite_spans_skip_transparent_and_clip() {
        // 4x2: row 0 = [T, 1, 2, T], row 1 = [3, T, T, 4]
        let src = [255u8, 1, 2, 255, 3, 255, 255, 4];
        let s = Sprite::scaled(&src, 4, 2, 1, 1, &|p| (p != 255).then_some(u16::from(p) * 100));
        assert_eq!(s.spans.len(), 3);
        let mut px = vec![0u16; 5 * 3];
        let mut fb = Fb16::new(&mut px, 4, 3, 5, PixelFormat::RGB555);
        // Partly off the left edge: only columns >= 0 written.
        let n = s.draw(&mut fb, -1, 1, Rect::ALL, None);
        assert_eq!(n, 3);
        assert_eq!(&fb.pixels()[5..10], &[100, 200, 0, 0, 0]);
        assert_eq!(&fb.pixels()[10..15], &[0, 0, 400, 0, 0]);
    }

    #[test]
    fn hud_text_truncates_and_formats() {
        let t = text!("Score: {:5}", 42);
        assert_eq!(t.bytes(), b"Score:    42");
        let long = HudText::new(core::str::from_utf8(&[b'a'; 60]).unwrap());
        assert_eq!(long.bytes().len(), 47);
    }
}
