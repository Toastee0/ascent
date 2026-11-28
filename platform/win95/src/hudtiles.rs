//! The HUD and the screen flash as textured quads in the Direct3D pass (hardware 3D,
//! 16-bit), so a normal frame never locks the back buffer.
//!
//! Locking the back buffer to draw the HUD in software makes the CPU wait until the card
//! has finished the whole scene (DDLOCK_WAIT), so the next frame's simulation and
//! visibility never overlap the GPU's drawing; on a real Voodoo, NV1 or Verite the HUD's
//! writes then also cross PCI one by one. Instead:
//! - The HUD (gauges, cockpit, messages, FPS and debug text) is composed with the same
//!   `ascent_render::hud` code into a system-memory screen of the back buffer's format,
//!   where a colour no HUD pixel has (`HudAssets::spare_color`) stands for "nothing",
//!   and only when what it shows changes (`HudView::draw_key` + the text lines).
//!   Full-screen mode clears what the last compose drew and draws the HUD again; the
//!   cockpit is kept and only redrawn where it changes (`HudRenderer::clear`).
//! - The screen is cut into `TILE` x `TILE` tiles. Tiles with HUD pixels get a texture
//!   (the spare colour becomes the texture's colour key, or alpha 0 where the device
//!   blends 1-bit alpha). The drawing records the box it wrote in each tile
//!   (`Fb16::track_tiles`); only those boxes are cleared and compared with what the
//!   textures hold, and only tiles whose pixels changed are uploaded, each into a texture
//!   the card is not drawing from. Memory bandwidth is what this costs on a P166, so it
//!   never walks the whole screen. Every frame the textured tiles are drawn as
//!   screen-aligned quads after the 3D scene, one texel per pixel (point sampled), each
//!   only over the box of its HUD pixels: transparent texels still cost the card fill.
//!   In cockpit mode the rows below the 3D view are neither cleared nor drawn by the 3D
//!   pass (`clear_rows`), so the cockpit there is drawn into each flip buffer once after
//!   a change and then left alone; every frame only redraws the tiles above it.
//! - The flash (`Game::palette_add`) is a `FLASH` x `FLASH` keyed texture with the
//!   4x4 ordered-dither screen door of `fly::flash_mesh` in the flash colour, rebuilt
//!   when the colour or density changes, drawn over the 3D view (the cockpit's window,
//!   in cockpit mode) under the HUD tiles, one quad per `FLASH`-pixel square with
//!   texture coordinates in 0..1: the NV1 HAL garbles one quad repeating the texture
//!   across the screen (seen in the emulator). It looks the same on every
//!   card: the NV1 can't light vertices in colour, and its HAL draws keyed textures
//!   with an unlit quad class, which suits HUD art.
//!
//! Video memory: the tiles are allocated as the HUD needs them, before the level's
//! textures each frame; when a Load fails (video memory full) the level texture pool
//! gives up its least recently used textures (`TexCache::release_lru`) and stops
//! growing. If even that fails the caller goes back to drawing in the locked back buffer.

use crate::dx::*;
use crate::fly::{self, LevelState, TexCache, BAYER4};
use crate::gfx_d3d::*;
use alloc::vec;
use alloc::vec::Vec;
use ascent_render::hud::{draw_hud, CockpitMode, Fb16, HudAssets, HudRenderer, HudView, PixelFormat, TileBox, EMPTY_BOX};

/// Tile size: a power of two that every card here takes (Voodoo Graphics up to 256).
pub(crate) const TILE: usize = 128;
/// The flash texture's size (a multiple of the 4x4 dither pattern).
const FLASH: usize = 128;

/// One line of `fly::draw_text` text composed with the HUD (FPS counter, debug line).
pub(crate) struct TextLine<'a> {
    pub x: u32,
    pub y: u32,
    pub text: &'a [u8],
}

pub(crate) struct HudTiles {
    w: usize,
    h: usize,
    cols: usize,
    format: PixelFormat,
    /// The composed screen, and what the tile textures hold (to find changed tiles).
    cur: Vec<u16>,
    shown: Vec<u16>,
    /// Per tile, the box the last compose wrote (cleared before the next full-screen one).
    last_box: Vec<TileBox>,
    boxes: Vec<TileBox>,
    /// The cockpit, kept in `cur` between composes.
    cockpit: HudRenderer,
    last_mode: Option<CockpitMode>,
    /// "No HUD pixel here" in `cur` / `shown`.
    spare: u16,
    /// Back buffer pixel -> texel (opaque).
    lut: Vec<u16>,
    /// The transparent texel: colour key, or alpha 0.
    key: u16,
    /// Transparency by 1-bit alpha blending (else the colour key).
    alpha: bool,
    /// Per tile: its texture while it shows HUD pixels.
    tiles: Vec<Option<TexId>>,
    /// Per tile, the box of its HUD pixels (screen coordinates).
    content: Vec<TileBox>,
    /// Frames that still draw the tiles below the kept row (one per flip buffer).
    below_frames: u8,
    /// Tile textures not in use (tiles are interchangeable), with the frame they were
    /// last drawn in: a changed tile is loaded into a texture the card is not still
    /// drawing from (a Load into a busy texture waits for the card).
    free: Vec<(TexId, u32)>,
    /// What was composed last (`HudView::draw_key`, the text lines).
    last_view: Option<HudView>,
    last_text: Vec<u8>,
    /// The flash texture and the (texel, density) it holds.
    flash_tex: Option<TexId>,
    flash_shown: Option<(u16, i32)>,
    flash_on: bool,
    /// Every tile is uploaded again at the next update (lost surfaces).
    stale: bool,
    /// A texture could not be created or loaded: draw the HUD the old way.
    pub failed: bool,
    pub textures: usize,
    pub composes: u32,
    pub uploads: u32,
    pub released: u32,
    /// Tiles drawn in the last frame.
    pub drawn: usize,
    /// QueryPerformanceCounter ticks spent composing, comparing and converting, and in
    /// the texture Loads.
    pub compose_ticks: i64,
    pub upload_ticks: i64,
    pub load_ticks: i64,
    /// Pixels the HUD left transparent below the cockpit's view (should stay 0: those
    /// rows are not cleared in cockpit mode).
    pub holes_below: usize,
}

impl HudTiles {
    /// `None` when the device can't take the tiles (no RGB texture format, no
    /// transparency, no spare colour).
    pub(crate) fn new(be: &D3dBackend, assets: &HudAssets, alpha: bool, key: bool, text_colours: &[u16]) -> Option<HudTiles> {
        let tf = be.tex_format.filter(|f| !f.pal8() && f.pf.bit_count == 16)?;
        if !alpha && !key {
            return None;
        }
        let (w, h) = (be.width as usize, be.height as usize);
        let pf = tf.pf;
        let kv = pack(&pf, 0, 0, 0, 0) as u16;
        let rgb_mask = (pf.r_mask | pf.g_mask | pf.b_mask) as u16;
        let format = assets.format;
        let lut: Vec<u16> = (0..=u16::MAX)
            .map(|p| {
                let [r, g, b] = format.unpack(p);
                let mut v = pack(&pf, r, g, b, 0xFF) as u16;
                if !alpha && v & rgb_mask == kv & rgb_mask {
                    // Not the colour key: one blue step off (as `TexCache` does for level
                    // textures). With alpha the key is alpha 0, and black stays black.
                    v ^= pf.b_mask as u16 & (pf.b_mask as u16).wrapping_neg();
                }
                v
            })
            .collect();
        // Somewhere in the dim purples: unlikely to be drawn, cheap to search from.
        let spare = assets.spare_color(text_colours, format.pack([8, 0, 8]));
        let (cols, rows) = (w.div_ceil(TILE), h.div_ceil(TILE));
        Some(HudTiles {
            w,
            h,
            cols,
            format,
            cur: vec![spare; w * h],
            shown: vec![spare; w * h],
            last_box: vec![EMPTY_BOX; cols * rows],
            boxes: vec![EMPTY_BOX; cols * rows],
            cockpit: {
                let mut r = HudRenderer::new(1, Some(0));
                r.view_masked = true;
                r.clear = Some(spare);
                r
            },
            last_mode: None,
            spare,
            lut,
            key: kv,
            alpha,
            tiles: vec![None; cols * rows],
            content: vec![EMPTY_BOX; cols * rows],
            below_frames: 0,
            free: Vec::new(),
            last_view: None,
            last_text: Vec::new(),
            flash_tex: None,
            flash_shown: None,
            flash_on: false,
            stale: true,
            failed: false,
            textures: 0,
            composes: 0,
            uploads: 0,
            released: 0,
            drawn: 0,
            compose_ticks: 0,
            upload_ticks: 0,
            load_ticks: 0,
            holes_below: 0,
        })
    }

    /// Video memory the tile and flash textures take (16-bit texels).
    pub(crate) fn vram_bytes(&self) -> usize {
        self.textures * TILE * TILE * 2 + usize::from(self.flash_tex.is_some()) * FLASH * FLASH * 2
    }

    /// Video-memory textures are gone (lost surfaces): upload everything again.
    pub(crate) fn invalidate(&mut self) {
        self.stale = true;
        self.below_frames = 2;
        self.flash_shown = None;
    }

    /// Recomposes the HUD if `view` or `texts` changed and uploads the tiles that
    /// changed. Returns whether anything was composed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update(&mut self, be: &mut D3dBackend, assets: &HudAssets, view: &HudView, texts: &[TextLine], white: u32, black: u32, scale: u32,
        cache: &mut TexCache, lvl: &mut LevelState, frame: u32) -> bool {
        let key = view.draw_key();
        let same_text = {
            let mut n = 0;
            let mut same = true;
            for t in texts {
                for &b in t.text.iter().chain(&[0u8]) {
                    same &= self.last_text.get(n) == Some(&b);
                    n += 1;
                }
            }
            same && n == self.last_text.len()
        };
        if !self.stale && same_text && self.last_view.as_ref() == Some(&key) {
            return false;
        }
        self.last_view = Some(key);
        self.last_text.clear();
        for t in texts {
            self.last_text.extend_from_slice(t.text);
            self.last_text.push(0);
        }
        let t0 = fly::qpc();
        // A new mode, or a stale screen: start from nothing, look at every tile.
        let all = core::mem::replace(&mut self.stale, false) || self.last_mode != Some(view.mode);
        if self.last_mode != Some(view.mode) {
            self.cur.fill(self.spare);
            self.cockpit.invalidate();
            self.last_box.fill(EMPTY_BOX);
            self.last_mode = Some(view.mode);
        }
        let full = view.mode == CockpitMode::FullScreen;
        if full {
            // Clear what the last compose drew.
            for t in 0..self.boxes.len() {
                let b = self.last_box[t];
                for y in usize::from(b[1])..usize::from(b[3]).min(self.h) {
                    self.cur[y * self.w + usize::from(b[0])..y * self.w + usize::from(b[2])].fill(self.spare);
                }
            }
        } else if texts.iter().any(|t| !t.text.is_empty() && t.y > 14 * scale) {
            // The cockpit renderer restores the score band, where the frame counter's line
            // is, every time; /debug's line is elsewhere: redraw it all.
            self.cockpit.invalidate();
        }
        // Draw, noting the box written in each tile.
        self.boxes.fill(EMPTY_BOX);
        {
            let mut fb = Fb16::new(&mut self.cur, self.w, self.h, self.w, self.format);
            fb.track_tiles(TILE.trailing_zeros(), &mut self.boxes);
            if full {
                draw_hud(&mut fb, assets, view);
            } else {
                self.cockpit.draw(&mut fb, assets, view);
            }
        }
        for t in texts.iter().filter(|t| !t.text.is_empty()) {
            unsafe { fly::draw_text(self.cur.as_mut_ptr() as *mut u8, self.w * 2, 16, self.w as u32, self.h as u32, t.x, t.y, scale, t.text, white, black) };
            // The text's box (with its shadow), clipped to the screen.
            let (x0, y0) = (t.x as usize, t.y as usize);
            let (x1, y1) = (((t.x + (t.text.len() as u32 * 6 + 1) * scale) as usize).min(self.w), ((t.y + 8 * scale) as usize).min(self.h));
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            for ty in y0 / TILE..=(y1 - 1) / TILE {
                for tx in x0 / TILE..=(x1 - 1) / TILE {
                    let b = &mut self.boxes[ty * self.cols + tx];
                    let (bx0, by0) = (tx * TILE, ty * TILE);
                    let r = [x0.max(bx0), y0.max(by0), x1.min(bx0 + TILE), y1.min(by0 + TILE)].map(|v| v as u16);
                    *b = [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])];
                }
            }
        }
        self.composes += 1;
        if !full && all {
            let below = (assets.view_height(view.mode) + 1) * self.w;
            self.holes_below = self.cur[below.min(self.cur.len())..].iter().filter(|&&p| p == self.spare).count();
        }
        let t1 = fly::qpc();
        self.compose_ticks += t1 - t0;
        // Where something was cleared or drawn: upload the tiles that changed, give the
        // texture back when a tile is empty now.
        for t in 0..self.boxes.len() {
            let (x0, y0, x1, y1) = self.rect(t);
            let (a, b) = (self.last_box[t], self.boxes[t]);
            let r = if all { [x0, y0, x1, y1] } else { [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])].map(usize::from) };
            if full {
                self.last_box[t] = b;
            }
            if r[0] >= r[2] || r[1] >= r[3] {
                continue;
            }
            let w = self.w;
            let rows = || (r[1]..r[3]).map(|y| y * w + r[0]..y * w + r[2]);
            if !all && rows().all(|k| self.cur[k.clone()] == self.shown[k]) {
                continue;
            }
            for k in rows() {
                self.shown[k.clone()].copy_from_slice(&self.cur[k]);
            }
            let old = self.tiles[t].take();
            // Full-screen: everything outside the new box is clear. The cockpit keeps its
            // tiles (it always has pixels in them).
            let empty = if all {
                (y0..y1).all(|y| self.cur[y * w + x0..y * w + x1].iter().all(|&p| p == self.spare))
            } else {
                full && b == EMPTY_BOX
            };
            if empty {
                if let Some(id) = old {
                    self.free.push((id, frame));
                }
                continue;
            }
            // A texture the card is done with (not drawn in this frame or the last), else
            // a new one; the old one is free from the next frame on.
            let id = match self.free.iter().position(|f| f.1.wrapping_add(2) <= frame) {
                Some(i) => self.free.swap_remove(i).0,
                None => match self.new_texture(be) {
                    Some(id) => id,
                    None => {
                        self.failed = true;
                        return true;
                    }
                },
            };
            if let Some(o) = old {
                self.free.push((o, frame));
            }
            self.tiles[t] = Some(id);
            if !self.upload(be, id, t, cache, lvl, frame) {
                self.failed = true;
                return true;
            }
        }
        self.upload_ticks += fly::qpc() - t1;
        true
    }

    /// Tile `t`'s screen rectangle (x0, y0, x1, y1).
    fn rect(&self, t: usize) -> (usize, usize, usize, usize) {
        let (x0, y0) = (t % self.cols * TILE, t / self.cols * TILE);
        (x0, y0, (x0 + TILE).min(self.w), (y0 + TILE).min(self.h))
    }

    fn new_texture(&mut self, be: &mut D3dBackend) -> Option<TexId> {
        let id = be.create_texture_quiet(TILE as u32, TILE as u32).ok()?;
        if !self.alpha {
            be.set_texture_color_key(id, Some(u32::from(self.key)));
        }
        self.textures += 1;
        Some(id)
    }

    /// Fills texture `id` with tile `t` from `cur` (texels off the screen transparent) and
    /// notes the box of its HUD pixels; on a failed Load (video memory full) frees level
    /// textures and tries again.
    fn upload(&mut self, be: &mut D3dBackend, id: TexId, t: usize, cache: &mut TexCache, lvl: &mut LevelState, frame: u32) -> bool {
        let (x0, y0, x1, y1) = self.rect(t);
        for _ in 0..16 {
            let (cur, lut, spare, key, w) = (&self.cur, &self.lut, self.spare, self.key, self.w);
            let mut bx = EMPTY_BOX;
            let tl = fly::qpc();
            let r = be.fill_texture16(id, |y, row| {
                let sy = y0 + y;
                if sy >= y1 {
                    row.fill(key);
                    return;
                }
                let src = &cur[sy * w + x0..sy * w + x1];
                let (mut a, mut e) = (usize::MAX, 0);
                for (x, (d, &p)) in row.iter_mut().zip(src).enumerate() {
                    *d = if p == spare {
                        key
                    } else {
                        a = a.min(x);
                        e = x + 1;
                        lut[usize::from(p)]
                    };
                }
                row[src.len()..].fill(key);
                if e > 0 {
                    bx = [bx[0].min((x0 + a) as u16), bx[1].min(sy as u16), bx[2].max((x0 + e) as u16), sy as u16 + 1];
                }
            });
            self.load_ticks += fly::qpc() - tl;
            match r {
                Ok(()) => {
                    self.uploads += 1;
                    self.content[t] = bx;
                    self.below_frames = 2;
                    return true;
                }
                Err(_) if cache.release_lru(be, lvl, frame) => self.released += 1,
                Err(hr) => {
                    log!("  HUD tiles: texture Load failed {} with no level texture left to free", Hr(hr));
                    return false;
                }
            }
        }
        false
    }

    /// The flash texture for `add` (`Game::palette_add`): rebuilt when its colour or
    /// density changes. Same colour and density as `fly::flash_mesh`.
    pub(crate) fn update_flash(&mut self, be: &mut D3dBackend, add: [i32; 3], cache: &mut TexCache, lvl: &mut LevelState, frame: u32) {
        let top = add.iter().copied().max().unwrap_or(0);
        self.flash_on = top > 0;
        if !self.flash_on {
            return;
        }
        let n = (top * 8 + 15) / 30;
        let ch = |a: i32| (a.max(0) * 255 / top) as u8;
        // Through the back buffer's format first, so the colour is exactly the old one's.
        let c = self.lut[usize::from(self.format.pack([ch(add[0]), ch(add[1]), ch(add[2])]))];
        if self.flash_shown == Some((c, n)) {
            return;
        }
        let id = match self.flash_tex {
            Some(id) => id,
            None => match be.create_texture_quiet(FLASH as u32, FLASH as u32) {
                Ok(id) => {
                    if !self.alpha {
                        be.set_texture_color_key(id, Some(u32::from(self.key)));
                    }
                    self.flash_tex = Some(id);
                    id
                }
                Err(_) => {
                    self.flash_on = false;
                    return;
                }
            },
        };
        let key = self.key;
        for _ in 0..8 {
            let r = be.fill_texture16(id, |y, row| {
                let b = &BAYER4[y & 3];
                for (x, d) in row.iter_mut().enumerate() {
                    *d = if i32::from(b[x & 3]) < n { c } else { key };
                }
            });
            match r {
                Ok(()) => {
                    self.flash_shown = Some((c, n));
                    self.uploads += 1;
                    return;
                }
                Err(_) if cache.release_lru(be, lvl, frame) => self.released += 1,
                Err(_) => break,
            }
        }
        self.flash_on = false;
    }

    /// Draws the flash over the 3D view (`view_h` rows), then the HUD tiles. Call
    /// inside the scene, after the level.
    /// `keep`: rows from here down are kept in each flip buffer (cockpit mode).
    pub(crate) fn draw(&mut self, be: &mut D3dBackend, view_h: u32, keep: Option<u32>) {
        if self.alpha {
            be.set_alpha_blend(true);
        } else {
            be.set_color_key(true);
        }
        let (w, h) = (self.w as f32, self.h as f32);
        if let Some(id) = self.flash_tex.filter(|_| self.flash_on) {
            // Texel (x, y) mod FLASH on pixel (x, y): the dither stays put on the screen.
            let (vh, f) = ((view_h as f32).min(h), FLASH as f32);
            for y0 in (0..vh as usize).step_by(FLASH).map(|y| y as f32) {
                for x0 in (0..self.w).step_by(FLASH).map(|x| x as f32) {
                    quad(be, id, [x0, y0, (x0 + f).min(w), (y0 + f).min(vh)], [x0, y0], f, w, h);
                }
            }
        }
        self.drawn = 0;
        let bottom = match keep {
            Some(k) if self.below_frames == 0 => k as u16,
            _ => u16::MAX,
        };
        self.below_frames = self.below_frames.saturating_sub(1);
        for t in 0..self.tiles.len() {
            let (Some(id), b) = (self.tiles[t], self.content[t]) else { continue };
            let y1 = b[3].min(bottom);
            if b[0] < b[2] && b[1] < y1 {
                let (x0, y0, _, _) = self.rect(t);
                quad(be, id, [b[0], b[1], b[2], y1].map(f32::from), [x0 as f32, y0 as f32], TILE as f32, w, h);
                self.drawn += 1;
            }
        }
        // Back to opaque for whatever draws next (the level's faces set it per face).
        if self.alpha {
            be.set_alpha_blend(false);
        } else {
            be.set_color_key(false);
        }
    }
}

/// Screen rectangle `[x0, y0, x1, y1]` textured one texel per pixel, texel (0, 0) on
/// pixel `origin` (repeating every `size` pixels). Direct3D says a pixel is sampled at
/// its integer coordinates, the Voodoo samples at +0.5 (seen: a half-texel offset put
/// every texel one pixel up and left there): a quarter texel in lands inside the right
/// texel either way. Kept inside the `w` x `h` screen as `fly::draw_list` keeps its
/// vertices (DONOTCLIP).
fn quad(be: &mut D3dBackend, id: TexId, [x0, y0, x1, y1]: [f32; 4], [ox, oy]: [f32; 2], size: f32, w: f32, h: f32) {
    let v = |x: f32, y: f32| {
        let (sx, sy) = (x.min(w - 0.001), y.min(h - 0.001));
        D3DTLVERTEX { sx, sy, sz: 0.0, rhw: 1.0, color: 0xFFFF_FFFF, specular: 0, tu: (sx - ox + 0.25) / size, tv: (sy - oy + 0.25) / size }
    };
    let (a, b, c, d) = (v(x0, y0), v(x1, y0), v(x0, y1), v(x1, y1));
    be.push_tl(Some(id), &[a, b, c, b, d, c]);
}
