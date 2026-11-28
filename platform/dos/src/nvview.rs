//! The game's view on the NV1 (`game::View` for `ASCENT.EXE /PLAY`): every frame the mine
//! from `g.camera()` with `g.wall_view()` (doors in their current frame, switched-off
//! walls hidden), the objects from `g.objects()` (robots, powerups, weapon bolts, the
//! reactor: the shared renderer's model and sprite polygons in the same painter's order,
//! fanned into QTM quads like the walls), the HUD and the counters, then the flip.
//!
//! The HUD is composed in system memory with the shared `ascent_render::hud` code only
//! when its draw key changes, into a 640x480 frame where a colour no HUD pixel uses
//! (`HudAssets::spare_color`) means "nothing". The frame is cut into 32x32 tiles; a tile
//! with HUD pixels keeps a 32x32 A1R5G5B5 texel block (spare = alpha 0), and every frame
//! each such block is streamed as a screen-aligned QTM quad through the alpha object
//! after the scene, so the chip leaves the scene where the HUD has nothing. Full-screen
//! HUD: about 15 tiles = 30 KB of texels per frame on the chip's PCI path (the other way,
//! PDFB writes, would need the scene's pixels back for the tiles' empty parts).
//!
//! Cockpit mode (Descent's default look, F3 toggles): the cockpit art is the HUD compose
//! in `CockpitMode::Cockpit`; everything outside the 3D window (the lower third and the
//! margins) is copied once into BOTH buffers through PDFB when the level starts, after a
//! menu or a mode change, and the scene is clipped to the window's bounding box with the
//! chip's user clip (ABS_UCLIP, the QTM objects carry CTX_USER_CLIP), so the art is never
//! overdrawn. Gauge tiles outside the window go through PDFB too, only when they change
//! and into both buffers. The window is not a rectangle (Descent's cockpit frame slants
//! into its lower corners), so the art pixels inside the bounding box, the "struts", are
//! written through PDFB into the back buffer after every frame's scene (a fixed list of
//! dwords, about a third of the window's box; they would cost twice as texels). Tiles
//! inside the window with HUD items (the reticle, messages) are the alpha-quad tiles.
//!
//! The menus draw into buffer 0 through `Screen::present`; a frame here draws into
//! whichever buffer is not shown (PFB_START says) and flips, and tells the Screen its
//! copy is stale so the next menu is copied again.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use ascent_formats::hog::Hog;
use ascent_formats::pig::Pig;
use ascent_render::hud::{draw_hud, CockpitMode, Fb16, HudAssets, HudView, PixelFormat, TileBox, EMPTY_BOX};
use ascent_render::{ClipMode, RenderList, Renderer, Scene, TexKey, Viewport};

use crate::game::{Data, LevelUp, View};
use crate::input::Devices;
use crate::nvrender::*;
use crate::screen::Screen;
use crate::sound::Audio;
use crate::{clock, nv1, ticks};
use ascent_engine::Game;

/// The screen's size (the Screen's mode; the framebuffer pitch is 640 in every mode).
static SCREEN_W: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(640);
static SCREEN_H: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(480);
fn sw() -> u32 {
    SCREEN_W.load(core::sync::atomic::Ordering::Relaxed)
}
fn sh() -> u32 {
    SCREEN_H.load(core::sync::atomic::Ordering::Relaxed)
}
/// HUD tile: 32 x 32 texels (`SubdivideIn` 5/5), 512 dwords.
const TILE: usize = 32;
const TILE_LOG2: u32 = 5;
fn cols() -> usize {
    sw() as usize / TILE
}
fn rows() -> usize {
    sh() as usize / TILE
}

/// The HUD as texel tiles (see the module docs).
struct HudLayer {
    assets: Option<HudAssets>,
    spare: u16,
    cur: Vec<u16>,
    boxes: Vec<TileBox>,
    last_box: Vec<TileBox>,
    blocks: Vec<Option<Vec<u32>>>,
    last_key: Option<HudView>,
    composes: u32,
    /// Tiles with pixels drawn as alpha quads every frame after the last compose.
    tiles: u32,
    compose_us: u64,
    /// Cockpit mode: the 3D window's rows and x range (its bounding box), the clip.
    mode: CockpitMode,
    view_h: u32,
    win: (u32, u32),
    /// Tiles outside the window whose pixels changed: written through PDFB into both
    /// buffers at the next frame.
    pdfb_queue: Vec<usize>,
    /// Everything outside the window must be copied again (level start, a menu, F3).
    stale: bool,
    /// PDFB tile writes and whole-art copies, and their microseconds.
    pdfb_tiles: u32,
    pdfb_copies: u32,
    pdfb_us: u64,
    /// `restore_outside` calls and their microseconds; its dwords, and the compose
    /// count and mode they were taken at.
    restores: u32,
    restore_us: u64,
    outside_cache: Vec<u32>,
    outside_at: Option<(u32, bool)>,
    /// The cockpit frame's pixels inside the window's bounding box, as (VRAM offset,
    /// dword), written into the back buffer after each frame's scene.
    struts: Vec<(u32, u32)>,
    strut_us: u64,
    /// One bit per screen pixel of the cockpit view's rows: an art pixel (so a tile whose
    /// only pixels are art needs no alpha block).
    art: Vec<u32>,
    /// The chip copies the art (`blit_probe` passed): the outside rectangles and the strut
    /// runs live in buffer 0's off-screen rows and are blitted into the back buffer each
    /// frame, instead of some 290 KB of PCI writes (24 ms of Carc's P200 frame, test 31).
    blit: bool,
    /// Outside rectangle (x0, y0, x1, y1) -> its copy's top-left (gx, gy) in the gap.
    gap_rects: Vec<(u32, u32, u32, u32, u32, u32)>,
    /// Strut runs (x, y, w, ax, ay): w pixels at (x, y) copied from (ax, ay) in the gap.
    runs: Vec<(u16, u16, u16, u16, u16)>,
    /// Struts left to PDFB (runs too short to be worth a blit, or past the gap's room).
    short: Vec<(u32, u32)>,
    /// The strut atlas is in the gap (written once: nothing else writes there).
    atlas_done: bool,
    blits: u64,
    blit_us: u64,
}

impl HudLayer {
    fn new(assets: Option<HudAssets>, cockpit: bool, pal: &ascent_formats::palette::Palette) -> HudLayer {
        let spare = assets.as_ref().map_or(0x0001, |a| a.spare_color(&[], 0x0001));
        let n = cols() * rows();
        // The window's bounding box over the cockpit view's rows.
        let (view_h, win) = match &assets {
            Some(a) => {
                let vh = a.view_height(CockpitMode::Cockpit);
                let rows = a.cockpit_window_rows(vh);
                let (mut x0, mut x1) = (u32::from(u16::MAX), 0u32);
                for &(a, b) in &rows {
                    if b > a {
                        x0 = x0.min(u32::from(a));
                        x1 = x1.max(u32::from(b));
                    }
                }
                if x0 >= x1 {
                    (vh as u32, (0, sw()))
                } else {
                    (vh as u32, (x0, x1.min(sw())))
                }
            }
            None => (sh(), (0, sw())),
        };
        // The art inside the box: from the cockpit bitmap (320x200, 255 = window) scaled
        // to the screen as the HUD places it; at 2x each art pixel comes as an aligned pair.
        let (mut struts, mut art) = (Vec::new(), alloc::vec![0u32; (sw() * sh() / 32) as usize]);
        if let Some(a) = &assets {
            let (px, cw, ch) = a.cockpit_indexed();
            let (cw, ch) = (usize::from(cw), usize::from(ch));
            let is_art = |x: u32, y: u32| {
                let (sx, sy) = ((x as usize * cw / sw() as usize).min(cw - 1), (y as usize * ch / sh() as usize).min(ch - 1));
                let c = px[sy * cw + sx];
                (c != 255).then_some(c)
            };
            for y in 0..view_h {
                for x in 0..sw() {
                    if is_art(x, y).is_some() {
                        let i = (y * sw() + x) as usize;
                        art[i / 32] |= 1 << (i % 32);
                    }
                }
                let mut x = win.0 & !1;
                while x + 1 < win.1 {
                    if let (Some(c0), Some(c1)) = (is_art(x, y), is_art(x + 1, y)) {
                        let d = u32::from(pal.rgb555(c1)) << 16 | u32::from(pal.rgb555(c0));
                        struts.push((y * FB_WIDTH * 2 + x * 2, d));
                    }
                    x += 2;
                }
            }
        }
        println!("  view: cockpit window rows 0..{}, x {}..{} ({}); {} strut dwords ({} KB) per frame through PDFB; mode {}", view_h, win.0, win.1,
            if chip_clip() { "the chip's user clip, /UCLIP" } else { "clipped in software: the art is copied back over the scene's overflow each frame; /UCLIP uses the chip's user clip" },
            struts.len(), struts.len() * 4 / 1024, if cockpit { "cockpit" } else { "full screen" });
        HudLayer {
            assets,
            spare,
            cur: alloc::vec![spare; sw() as usize * sh() as usize],
            boxes: alloc::vec![EMPTY_BOX; n],
            last_box: alloc::vec![EMPTY_BOX; n],
            blocks: (0..n).map(|_| None).collect(),
            last_key: None,
            composes: 0,
            tiles: 0,
            compose_us: 0,
            mode: if cockpit { CockpitMode::Cockpit } else { CockpitMode::FullScreen },
            view_h,
            win,
            pdfb_queue: Vec::new(),
            stale: true,
            pdfb_tiles: 0,
            pdfb_copies: 0,
            pdfb_us: 0,
            restores: 0,
            restore_us: 0,
            outside_cache: Vec::new(),
            outside_at: None,
            struts,
            strut_us: 0,
            art,
            blit: false,
            gap_rects: Vec::new(),
            runs: Vec::new(),
            short: Vec::new(),
            atlas_done: false,
            blits: 0,
            blit_us: 0,
        }
    }

    /// Lays the outside rectangles and the strut atlas out in the gap (buffer 0's rows
    /// `GAP_ROW0..`), for the blit path. False (blit stays off) if they don't fit.
    fn plan_gap(&mut self) -> bool {
        self.gap_rects.clear();
        self.runs.clear();
        self.short.clear();
        self.atlas_done = false;
        let limit = GAP_ROW_END - 2; // the probe's test row and one spare
        let mut row = GAP_ROW0;
        let (mut gx, mut band) = (0u32, 0u32);
        for (x0, y0, x1, y1) in self.outside_rects() {
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let (w, h) = (x1 - x0, y1 - y0);
            if gx + w > FB_WIDTH {
                row += band;
                gx = 0;
                band = 0;
            }
            if row + h > limit {
                println!("  blit: the art outside the window needs rows past {}: not blitting", limit);
                return false;
            }
            self.gap_rects.push((x0, y0, x1, y1, gx, row));
            gx += w;
            band = band.max(h);
        }
        row += band;
        // The struts as runs of consecutive dwords on a row.
        let (mut ax, mut ay) = (0u32, row);
        let mut i = 0;
        let s = &self.struts;
        let mut runs = Vec::new();
        let mut short = Vec::new();
        while i < s.len() {
            let mut j = i + 1;
            while j < s.len() && s[j].0 == s[j - 1].0 + 4 && s[j].0 / (FB_WIDTH * 2) == s[i].0 / (FB_WIDTH * 2) {
                j += 1;
            }
            let (off, n) = (s[i].0, (j - i) as u32);
            let (x, y, w) = (off % (FB_WIDTH * 2) / 2, off / (FB_WIDTH * 2), n * 2);
            // Three FIFO writes per blit (six across buffer 1's split) against n PDFB
            // writes: runs of 4 dwords or fewer stay on PDFB.
            if n <= 4 {
                short.extend_from_slice(&s[i..j]);
            } else {
                if ax + w > FB_WIDTH {
                    ax = 0;
                    ay += 1;
                }
                if ay >= limit {
                    short.extend_from_slice(&s[i..j]);
                } else {
                    runs.push((x as u16, y as u16, w as u16, ax as u16, ay as u16));
                    ax += w;
                }
            }
            i = j;
        }
        self.runs = runs;
        self.short = short;
        println!("  blit: gap layout: {} outside rectangle(s) at rows {}..{}, {} strut runs in rows {}..{}, {} short strut dwords left to PDFB",
            self.gap_rects.len(), GAP_ROW0, row, self.runs.len(), row, ay + 1, self.short.len());
        true
    }

    /// Composed pixels of rows `y0..y1`, columns `x0..x1` (even) of the screen into the
    /// gap copies of the outside rectangles they fall in.
    fn gap_write(&self, nv: &nv1::Nv1, x0: u32, y0: u32, x1: u32, y1: u32) {
        let w = sw() as usize;
        for &(rx0, ry0, rx1, ry1, gx, gy) in &self.gap_rects {
            let (cx0, cy0, cx1, cy1) = (x0.max(rx0) & !1, y0.max(ry0), x1.min(rx1), y1.min(ry1));
            if cx0 >= cx1 || cy0 >= cy1 {
                continue;
            }
            for y in cy0..cy1 {
                let row = y as usize * w;
                let dst = nv1::PDFB + (gy + y - ry0) * FB_WIDTH * 2 + (gx + cx0 - rx0) * 2;
                for (k, x) in (cx0..cx1).step_by(2).enumerate() {
                    nv.wr(dst + k as u32 * 4, self.dword(row + x as usize));
                }
            }
        }
    }

    /// The whole outside art into the gap, and the strut atlas once.
    fn gap_fill(&mut self, nv: &nv1::Nv1) {
        for i in 0..self.gap_rects.len() {
            let (x0, y0, x1, y1, _, _) = self.gap_rects[i];
            self.gap_write(nv, x0, y0, x1, y1);
        }
        if !self.atlas_done {
            // The runs' dwords, in the order the struts list has them.
            let mut k = 0usize;
            for &(x, y, w, ax, ay) in &self.runs {
                let off = u32::from(y) * FB_WIDTH * 2 + u32::from(x) * 2;
                while self.struts[k].0 != off {
                    k += 1;
                }
                for n in 0..u32::from(w) / 2 {
                    nv.wr(nv1::PDFB + u32::from(ay) * FB_WIDTH * 2 + u32::from(ax) * 2 + n * 4, self.struts[k + n as usize].1);
                }
            }
            self.atlas_done = true;
        }
    }

    /// The blit path's frame: the outside rectangles and the strut runs into `back`
    /// through the FIFO (after the scene and the HUD, before the idle wait).
    fn blit_art(&mut self, d: &mut Draw, back: u32) {
        let t0 = clock::cheap_us();
        for &(x0, y0, x1, y1, gx, gy) in &self.gap_rects {
            d.blit_to(back, gx, gy, x0, y0, x1 - x0, y1 - y0);
            self.blits += 1;
        }
        for &(x, y, w, ax, ay) in &self.runs {
            d.blit_to(back, u32::from(ax), u32::from(ay), u32::from(x), u32::from(y), u32::from(w), 1);
            self.blits += 1;
        }
        self.blit_us += clock::cheap_us().wrapping_sub(t0);
    }

    /// The blit path's leftovers through PDFB, once the chip is idle.
    fn draw_short(&mut self, nv: &nv1::Nv1, back: u32) {
        let t0 = clock::cheap_us();
        let base = nv1::PDFB + back * 0x10_0000;
        for &(off, d) in &self.short {
            nv.wr(base + off, d);
        }
        self.strut_us += clock::cheap_us().wrapping_sub(t0);
    }

    fn is_art(&self, x: usize, y: usize) -> bool {
        let i = y * sw() as usize + x;
        self.art.get(i / 32).is_some_and(|w| w & (1 << (i % 32)) != 0)
    }

    /// The struts into the back buffer `back` (after the scene, before the flip).
    fn draw_struts(&mut self, nv: &nv1::Nv1, back: u32) {
        if !self.cockpit() || self.struts.is_empty() {
            return;
        }
        let t0 = clock::cheap_us();
        let base = nv1::PDFB + back * 0x10_0000;
        for &(off, d) in &self.struts {
            nv.wr(base + off, d);
        }
        self.strut_us += clock::cheap_us().wrapping_sub(t0);
    }

    fn cockpit(&self) -> bool {
        self.mode == CockpitMode::Cockpit && self.assets.is_some()
    }

    /// The clip rectangle the scene and the alpha tiles draw in (exclusive max).
    fn clip(&self) -> (u32, u32, u32, u32) {
        if self.cockpit() {
            (self.win.0, 0, self.win.1, self.view_h)
        } else {
            (0, 0, sw(), sh())
        }
    }

    /// Whether tile `t` lies (partly) inside the clip rectangle: drawn as an alpha quad.
    fn in_window(&self, t: usize) -> bool {
        let (x0, y0, x1, y1) = self.clip();
        let (tx, ty) = (((t % cols()) * TILE) as u32, ((t / cols()) * TILE) as u32);
        tx < x1 && tx + TILE as u32 > x0 && ty < y1 && ty + TILE as u32 > y0
    }

    fn toggle(&mut self) {
        if self.assets.is_none() {
            return;
        }
        self.mode = match self.mode {
            CockpitMode::Cockpit => CockpitMode::FullScreen,
            CockpitMode::FullScreen => CockpitMode::Cockpit,
        };
        self.last_key = None;
        self.stale = true;
        for b in self.blocks.iter_mut() {
            *b = None;
        }
        self.last_box.fill(EMPTY_BOX);
        self.cur.fill(self.spare);
    }

    /// One dword (two X1R5G5B5 pixels) of the composed frame for PDFB.
    fn dword(&self, i: usize) -> u32 {
        let c = |p: u16| if p == self.spare { 0u32 } else { u32::from(p) };
        c(self.cur[i + 1]) << 16 | c(self.cur[i])
    }

    /// Rows `y0..y1`, columns `x0..x1` (even) of the composed frame into both buffers,
    /// or into buffer `only`.
    fn pdfb_rect(&self, nv: &nv1::Nv1, x0: u32, y0: u32, x1: u32, y1: u32, only: Option<u32>) {
        let w = sw() as usize;
        for y in y0..y1 {
            let row = y as usize * w;
            let off = y * FB_WIDTH * 2 + x0 * 2;
            for (k, x) in (x0..x1).step_by(2).enumerate() {
                let d = self.dword(row + x as usize);
                match only {
                    Some(b) => nv.wr(nv1::PDFB + b * 0x10_0000 + off + k as u32 * 4, d),
                    None => {
                        nv.wr(nv1::PDFB + off + k as u32 * 4, d);
                        nv.wr(nv1::PDFB + 0x10_0000 + off + k as u32 * 4, d);
                    }
                }
            }
        }
    }

    /// Everything outside the window (the rows below it and the margins beside it) from
    /// the composed frame into `only`, or into both buffers.
    fn outside(&self, nv: &nv1::Nv1, only: Option<u32>) {
        let (x0, _, x1, y1) = self.clip();
        self.pdfb_rect(nv, 0, y1, sw(), sh(), only);
        if x0 > 0 {
            self.pdfb_rect(nv, 0, 0, x0 & !1, y1, only);
        }
        if x1 < sw() {
            self.pdfb_rect(nv, x1 & !1, 0, sw(), y1, only);
        }
    }

    /// The rectangles outside the window: the rows below it, the margins beside it.
    fn outside_rects(&self) -> [(u32, u32, u32, u32); 3] {
        let (x0, _, x1, y1) = self.clip();
        [(0, y1, sw(), sh()), (0, 0, x0 & !1, y1), ((x1 & !1).min(sw()), 0, sw(), y1)]
    }

    /// Cockpit mode without the chip's clip (`chip_clip` off): the scene and the alpha
    /// tiles ran over the window's edge into the art, so the art goes back over the back
    /// buffer `back` once the chip is idle, before the struts and the flip. About 200 KB
    /// through PDFB a frame at 640x480 (some 17 ms at Carc's 12 MB/s). The dwords are
    /// kept from one HUD compose to the next, so a frame only pays for the writes.
    fn restore_outside(&mut self, nv: &nv1::Nv1, back: u32) {
        if !self.cockpit() {
            return;
        }
        let t0 = clock::cheap_us();
        let rects = self.outside_rects();
        let stamp = (self.composes, self.mode == CockpitMode::Cockpit);
        if self.outside_at != Some(stamp) {
            let mut c = core::mem::take(&mut self.outside_cache);
            c.clear();
            let w = sw() as usize;
            for &(x0, y0, x1, y1) in &rects {
                for y in y0..y1 {
                    let row = y as usize * w;
                    for x in (x0..x1).step_by(2) {
                        c.push(self.dword(row + x as usize));
                    }
                }
            }
            self.outside_cache = c;
            self.outside_at = Some(stamp);
        }
        let base = nv1::PDFB + back * 0x10_0000;
        let mut i = 0usize;
        for &(x0, y0, x1, y1) in &rects {
            if x1 <= x0 {
                continue;
            }
            let n = ((x1 - x0 + 1) / 2) as usize;
            for y in y0..y1 {
                let mut off = base + y * FB_WIDTH * 2 + x0 * 2;
                for &d in &self.outside_cache[i..i + n] {
                    nv.wr(off, d);
                    off += 4;
                }
                i += n;
            }
        }
        self.restores += 1;
        self.restore_us += clock::cheap_us().wrapping_sub(t0);
    }

    /// Cockpit mode: everything outside the window (the rows below it and the margins
    /// beside it) from the composed frame into both buffers.
    fn static_copy(&mut self, nv: &nv1::Nv1) {
        let t0 = clock::cheap_us();
        if self.blit {
            // Once into the gap; every frame's blits put it into the back buffer.
            self.gap_fill(nv);
            self.stale = false;
            self.pdfb_copies += 1;
            self.pdfb_us += clock::cheap_us().wrapping_sub(t0);
            return;
        }
        self.outside(nv, None);
        self.stale = false;
        self.pdfb_copies += 1;
        self.pdfb_us += clock::cheap_us().wrapping_sub(t0);
    }

    /// The queued gauge tiles (outside the window) into both buffers.
    fn flush_pdfb(&mut self, nv: &nv1::Nv1) {
        if self.pdfb_queue.is_empty() {
            return;
        }
        let t0 = clock::cheap_us();
        let q = core::mem::take(&mut self.pdfb_queue);
        for &t in &q {
            let (tx, ty) = (((t % cols()) * TILE) as u32, ((t / cols()) * TILE) as u32);
            if self.blit {
                self.gap_write(nv, tx, ty, tx + TILE as u32, ty + TILE as u32);
            } else {
                self.pdfb_rect(nv, tx, ty, tx + TILE as u32, ty + TILE as u32, None);
            }
            self.pdfb_tiles += 1;
        }
        self.pdfb_us += clock::cheap_us().wrapping_sub(t0);
    }

    /// Recomposes the HUD when its draw key changed and rebuilds the texel blocks of
    /// the tiles that had or have pixels.
    fn update(&mut self, view: &HudView) {
        let Some(assets) = &self.assets else { return };
        let key = view.draw_key();
        if self.last_key == Some(key) {
            return;
        }
        self.last_key = Some(key);
        let t0 = clock::cheap_us();
        let w = sw() as usize;
        for b in &self.last_box {
            if *b != EMPTY_BOX {
                for y in usize::from(b[1])..usize::from(b[3]).min(sh() as usize) {
                    self.cur[y * w + usize::from(b[0])..y * w + usize::from(b[2]).min(w)].fill(self.spare);
                }
            }
        }
        self.boxes.fill(EMPTY_BOX);
        {
            let mut fb = Fb16::new(&mut self.cur, w, sh() as usize, w, PixelFormat::RGB555);
            fb.track_tiles(TILE_LOG2, &mut self.boxes);
            draw_hud(&mut fb, assets, view);
        }
        self.tiles = 0;
        let cockpit = self.cockpit();
        for t in 0..self.boxes.len() {
            let (a, b) = (self.last_box[t], self.boxes[t]);
            self.last_box[t] = b;
            if cockpit && !self.in_window(t) {
                // Outside the window: the art and its gauges, through PDFB when changed.
                if a != EMPTY_BOX || b != EMPTY_BOX {
                    self.pdfb_queue.push(t);
                }
                self.blocks[t] = None;
                continue;
            }
            if b == EMPTY_BOX {
                if a != EMPTY_BOX {
                    self.blocks[t] = None;
                }
                continue;
            }
            let (tx, ty) = ((t % cols()) * TILE, (t / cols()) * TILE);
            if cockpit {
                // Only the struts here? They go through PDFB; no alpha block.
                let spare = self.spare;
                let items = (0..TILE).any(|y| (0..TILE).any(|x| self.cur[(ty + y) * w + tx + x] != spare && !self.is_art(tx + x, ty + y)));
                if !items {
                    self.blocks[t] = None;
                    continue;
                }
            }
            self.tiles += 1;
            let spare = self.spare;
            let conv = |p: u16| if p == spare { 0u32 } else { 0x8000 | u32::from(p) };
            let block = self.blocks[t].get_or_insert_with(|| Vec::with_capacity(TILE * TILE / 2));
            block.clear();
            for y in 0..TILE {
                let row = &self.cur[(ty + y) * w + tx..(ty + y) * w + tx + TILE];
                for x in (0..TILE).step_by(2) {
                    block.push(conv(row[x + 1]) << 16 | conv(row[x]));
                }
            }
        }
        self.composes += 1;
        self.compose_us += clock::cheap_us().wrapping_sub(t0);
    }

    /// Every tile with pixels as one quad through the alpha object.
    fn draw(&self, d: &mut Draw) {
        for (t, b) in self.blocks.iter().enumerate() {
            if let Some(b) = b {
                let (x, y) = (((t % cols()) * TILE) as u32, ((t / cols()) * TILE) as u32);
                d.block_quad(x, y, TILE as u32, TILE as u32, TILE_LOG2, TILE_LOG2, b, true);
            }
        }
    }
}

pub struct NvView {
    tex: Textures,
    renderer: Renderer,
    list: RenderList,
    cache: Cache,
    buf: Vec<u32>,
    free: u32,
    bound: bool,
    vp: Viewport,
    density: Density,
    swim: f32,
    light_step: f32,
    hud: HudLayer,
    /// The Screen's blit count at the last frame: a change means a menu drew over the
    /// buffers (the cockpit art must be copied again).
    last_blits: u32,
    /// The clip rectangle the chip holds (exclusive max).
    clip_set: (u32, u32, u32, u32),
    frames: u32,
    level_frames: u32,
    recent: [u64; 8],
    shown: (u32, u32, u32),
    t_prev: u64,
    sum_frame_us: u64,
    sum_patches: u64,
    sum_dwords: u64,
    sum_obj_faces: u64,
    vblank_missed: u32,
    idle_missed: u32,
}

impl NvView {
    pub fn new(data: &Data, _pal: &[[u8; 3]; 256], scr: &mut Screen) -> NvView {
        SCREEN_W.store(scr.w as u32, core::sync::atomic::Ordering::Relaxed);
        SCREEN_H.store(scr.h as u32, core::sync::atomic::Ordering::Relaxed);
        let opts = crate::fly_opts();
        let tex = match PigFile::open(&format!("{}DESCENT.PIG", data.dir)) {
            Ok(p) => Textures::new(p, data.tmaps.clone(), &data.pal),
            Err(e) => {
                println!("  view: {} (no textures: walls draw nothing)", e);
                Textures::new(PigFile::empty(), Vec::new(), &data.pal)
            }
        };
        // The HUD's gauges come from the PIG (read once here, 4.9 MB for a moment) and its
        // font from the HOG; `HudAssets` wants a `Hog`, so a one-entry HOG is made for it.
        let hud_assets = (|| -> Result<HudAssets, String> {
            let pig_bytes = crate::dosfile::read_file(&format!("{}DESCENT.PIG", data.dir)).map_err(|e| format!("DESCENT.PIG: DOS error {}", e))?;
            let pig = Pig::parse(&pig_bytes).map_err(|e| format!("DESCENT.PIG: {}", e))?;
            let font = data.hog.get("font3-1.fnt").ok_or_else(|| String::from("font3-1.fnt missing"))?;
            let mut hog_bytes = Vec::with_capacity(font.len() + 20);
            hog_bytes.extend_from_slice(b"DHF");
            let mut name = [0u8; 13];
            name[..12].copy_from_slice(b"font3-1.fnt\0");
            hog_bytes.extend_from_slice(&name);
            hog_bytes.extend_from_slice(&(font.len() as i32).to_le_bytes());
            hog_bytes.extend_from_slice(&font);
            let hog = Hog::parse(&hog_bytes).map_err(|e| format!("font HOG: {}", e))?;
            HudAssets::load_tables(&hog, &pig, &data.hud_tables, &data.pal, sw() as usize, sh() as usize, PixelFormat::RGB555).map_err(|e| format!("HUD assets: {:?}", e))
        })();
        let hud_assets = match hud_assets {
            Ok(a) => Some(a),
            Err(e) => {
                println!("  view: {} (no HUD)", e);
                None
            }
        };
        let vp = {
            let mut v = Viewport::descent(sw(), sh());
            v.near = 0.25;
            v
        };
        let mut renderer = Renderer::new();
        renderer.clip = ClipMode::NearOnly;
        // Cockpit by default, as the Win95 build's look; /NOCOCKPIT starts full screen (F3 toggles).
        let cockpit = !crate::cmdline_has("/NOCOCKPIT");
        println!("  view: NV1 QTM renderer; HUD {}; density {:.2}, swim {:.1} px, light step {}; display {}",
            if hud_assets.is_some() { "as 32x32 texel tiles" } else { "off" }, opts.density, opts.swim, opts.light_step, if scr.nv.is_some() { "NV1" } else { "none" });
        NvView {
            tex,
            renderer,
            list: RenderList::default(),
            cache: Cache::new(0),
            buf: Vec::with_capacity(2048),
            free: 0,
            bound: false,
            vp,
            density: Density::new(opts.density),
            swim: opts.swim,
            light_step: opts.light_step as f32 / 32.0,
            hud: HudLayer::new(hud_assets, cockpit, &data.pal),
            last_blits: u32::MAX,
            clip_set: (u32::MAX, 0, 0, 0),
            frames: 0,
            level_frames: 0,
            recent: [0; 8],
            shown: (0, 0, 0),
            t_prev: 0,
            sum_frame_us: 0,
            sum_patches: 0,
            sum_dwords: 0,
            sum_obj_faces: 0,
            vblank_missed: 0,
            idle_missed: 0,
        }
    }

    /// The objects into RAMHT and bound, once the Screen has the mode up.
    fn bind(&mut self, nv: &nv1::Nv1) {
        if self.bound {
            return;
        }
        let objects = object_table();
        nv1::write_ramht(nv, &objects);
        let tz = clear_buffers(nv);
        println!("  view: buffers cleared in {} us ({} KB/s)", tz, if tz > 0 { 1200 * 1000 * 1000 / tz } else { 0 });
        let (mut free, bound) = bind_objects(nv);
        // The probe leaves the working candidate bound on SUB_BLIT.
        if blit_probe(nv, &mut free).is_some() {
            self.hud.blit = self.hud.plan_gap();
        }
        self.free = free;
        self.bound = true;
        let u = nv.uclip_regs();
        println!("  view: objects bound (drained {}), {} switch(es), {} trap(s); {}; ABS_UCLIP reads back x {:#x}..{:#x} y {:#x}..{:#x}", bound, nv.ctxsw.get(), nv.traps.get(),
            if chip_clip() { "QTM contexts with the user clip bit (/UCLIP)" } else { "plain QTM contexts" }, u[0], u[1], u[2], u[3]);
        println!("  canvas: CANVAS_MAX {:#x} ({}); patches crossing the screen edge are split and clamped in software", nv.rd(nv1::PGRAPH_CANVAS_MAX), if canvas_clip() { "/CANVAS: the screen" } else { "the whole coordinate space, as NVRM; /CANVAS makes it the screen" });
    }

    fn level_summary(&self) {
        if self.level_frames == 0 {
            return;
        }
        let f = u64::from(self.level_frames);
        println!("  view: {} frames, {} ms average, {} patches and {} texel KB per frame, {} object faces per frame; cache {} hits {} misses; HUD {} composes ({} us each), {} alpha tiles per frame, {} PDFB tile writes and {} art copies ({} ms in all), struts {} ms in all, art restored over the overflow {} times ({} ms in all); {}; {} vblank, {} idle timeouts",
            self.level_frames, self.sum_frame_us / f / 1000, self.sum_patches / f, self.sum_dwords / f * 4 / 1024, self.sum_obj_faces / f,
            self.cache.hits, self.cache.misses, self.hud.composes, self.hud.compose_us / u64::from(self.hud.composes.max(1)), self.hud.tiles, self.hud.pdfb_tiles, self.hud.pdfb_copies, self.hud.pdfb_us / 1000, self.hud.strut_us / 1000, self.hud.restores, self.hud.restore_us / 1000,
            if self.hud.blit { format!("art by chip blit: {} blits sent in {} ms in all", self.hud.blits, self.hud.blit_us / 1000) } else { String::from("art through PDFB (no blit)") },
            self.vblank_missed, self.idle_missed);
    }
}

impl View for NvView {
    fn cockpit_mode(&self) -> CockpitMode {
        if self.hud.cockpit() { CockpitMode::Cockpit } else { CockpitMode::FullScreen }
    }

    fn toggle_cockpit(&mut self) {
        self.hud.toggle();
        println!("  view: F3: {}", if self.hud.cockpit() { "cockpit" } else { "full-screen HUD" });
    }

    fn exit_sequence(&mut self, data: &Data, l: &mut LevelUp, audio: Option<&mut Audio>, dev: &mut Devices, scr: &mut Screen, automated: bool) -> u32 {
        NvView::exit_sequence(self, data, l, audio, dev, scr, automated)
    }

    fn automap(&mut self, data: &Data, l: &LevelUp, title: &str, scr: &mut Screen, dev: &mut Devices, cfg: &crate::cfg::Config, automated: bool) {
        NvView::automap(self, data, l, title, scr, dev, cfg, automated)
    }

    fn level(&mut self, _data: &Data, l: &LevelUp, _scr: &mut Screen) {
        self.level_summary();
        let g = &l.game;
        let t0 = clock::cheap_us();
        self.tex.clear();
        self.cache = Cache::new(0);
        let mut keys: Vec<TexKey> = g.mine.segs.iter().flat_map(|s| s.sides.iter().filter(|d| d.draw).map(|d| d.tex)).collect();
        keys.extend(g.wall_textures());
        keys.sort();
        keys.dedup();
        let (built, missing) = self.tex.prebuild(&keys);
        // The cache takes what the heap has left, less 4 MB for the game's own allocations
        // (the engine, textures built on demand, the level change's screens and the next
        // level loading while this cache is still held), at most 4 MB. A 2 MB reserve ran
        // the 16 MB VM out of memory at the first level change.
        let free_kb = crate::heap_stats().1 / 1024;
        let budget = free_kb.saturating_sub(4096).min(4096);
        self.cache = Cache::new(budget * 1024);
        self.level_frames = 0;
        self.sum_frame_us = 0;
        self.sum_patches = 0;
        self.sum_dwords = 0;
        self.sum_obj_faces = 0;
        self.hud.last_key = None;
        self.hud.stale = true;
        println!("  view: level {}: {} wall and door-frame keys, {} built now, {} missing ({} textures in all, {} ms); resample cache {} KB", l.name, keys.len(), built, missing, self.tex.len(), (clock::cheap_us() - t0) / 1000, budget);
    }

    fn frame(&mut self, data: &Data, l: &LevelUp, hud: &HudView, scr: &mut Screen) {
        self.frames += 1;
        self.level_frames += 1;
        scr.invalidate(); // buffer 0 is about to hold a 3D frame, not the Screen's copy
        let Some(nv) = scr.nv.as_ref() else { return };
        self.bind(nv);
        let t0 = ticks::now_us();
        // The clip rectangle and, in cockpit mode, the art outside it (again after a menu
        // drew over the buffers, or a mode change). The FIFO is drained here (the last
        // frame ended with wait_idle), as the state write needs.
        let clip = self.hud.clip();
        if chip_clip() && clip != self.clip_set {
            nv.set_uclip(clip.0, clip.1, clip.2, clip.3);
            self.clip_set = clip;
        }
        if self.hud.cockpit() && (self.hud.stale || scr.blits != self.last_blits) {
            if self.hud.last_key.is_none() {
                // Nothing composed yet (the first frame of a level or mode): compose now so
                // the art is there to copy; the frame's own update then finds the key equal.
                self.hud.update(hud);
            }
            self.hud.static_copy(nv);
        }
        self.last_blits = scr.blits;
        let vp = if self.hud.cockpit() { Viewport::descent(sw(), self.hud.view_h) } else { Viewport::descent(sw(), sh()) };
        let vp = Viewport { near: 0.25, ..vp };
        self.vp = vp;
        let g = &l.game;
        let (cam, seg) = g.camera();
        {
            let tex = &mut self.tex;
            let scene = Scene { objects: g.objects(), models: &data.models };
            self.renderer.render_dynamic(&g.mine, &cam, &self.vp, seg, |k| tex.see_through(k), Some(scene), Some(g.wall_view()), &mut self.list);
        }
        let t1 = ticks::now_us();
        // Draw into the buffer not shown.
        let back = if nv.rd(nv1::PFB_START) >= 0x10_0000 { 0 } else { 1 };
        let mut draw = Draw {
            nv,
            free: self.free,
            back,
            vp: self.vp,
            density: self.density,
            swim: self.swim,
            light_step: self.light_step,
            buf: core::mem::take(&mut self.buf),
            st: FrameStats::default(),
            cache: core::mem::replace(&mut self.cache, Cache::new(0)),
        };
        draw.cache.frame = self.frames;
        let (hits0, misses0) = (draw.cache.hits, draw.cache.misses);
        let (built0, build_us0) = (self.tex.built, self.tex.build_us);
        {
            let list = &self.list;
            let tex = &mut self.tex;
            for f in &list.faces {
                draw.st.faces += 1;
                if draw.st.faces % 32 == 0 {
                    crate::sound::nv_poll();
                }
                let Some(ti) = tex.get(f.tex) else {
                    draw.st.skipped += 1;
                    continue;
                };
                let alpha = tex.list[ti].transparent;
                draw.face(tex, list.face_verts(f), ti, alpha);
            }
        }
        let t2 = ticks::now_us();
        draw.st.settle();
        self.hud.update(hud);
        self.hud.flush_pdfb(nv);
        self.hud.draw(&mut draw);
        {
            // In cockpit mode the window's top-left corner is under the frame's strut
            // (and the lives display): Carc's test-31 screen had the counters behind
            // both. Right of the strut's top end there.
            let cx = clip.0 + if self.hud.cockpit() { 160 } else { 8 };
            let mut b = [0u8; 8];
            let n = digits(self.shown.0, &mut b, true);
            draw.counter(cx, 8, &b[..n]);
            let n = digits(self.shown.1, &mut b, false);
            draw.counter(cx, 8 + LINE_ADV, &b[..n]);
            let n = digits(self.shown.2, &mut b, false);
            draw.counter(cx, 8 + 2 * LINE_ADV, &b[..n]);
        }
        let t3 = ticks::now_us();
        let blit = self.hud.blit && self.hud.cockpit() && !chip_clip();
        if blit {
            self.hud.blit_art(&mut draw, back);
        }
        if !wait_idle(nv) {
            self.idle_missed += 1;
        }
        // The scene as VRAM holds it (on the PDFB path before the art goes back over its
        // overflow). Printed after the flip: a log write to a real disk can cost 100 ms
        // and must not count as flip time.
        let checked = if self.level_frames % 32 == 1 { Some(census(nv, back, clip.0, clip.1, clip.2, clip.3)) } else { None };
        if blit {
            self.hud.draw_short(nv, back);
        } else {
            if !chip_clip() {
                self.hud.restore_outside(nv, back);
            }
            self.hud.draw_struts(nv, back);
        }
        if !nv.wait_vblank(2_000_000) {
            self.vblank_missed += 1;
        }
        nv.wr(nv1::PFB_START, if back == 1 { 0x10_0000 } else { 0 });
        let t4 = ticks::now_us();
        self.free = draw.free;
        self.buf = core::mem::take(&mut draw.buf);
        self.cache = core::mem::replace(&mut draw.cache, Cache::new(0));
        let st = draw.st;
        let dt = if self.t_prev > 0 { t4 - self.t_prev } else { t4 - t0 };
        self.t_prev = t4;
        self.recent[(self.frames % 8) as usize] = dt;
        let window: u64 = self.recent.iter().sum();
        let fps10 = if window > 0 { (self.recent.iter().filter(|&&t| t > 0).count() as u64 * 10_000_000 / window) as u32 } else { 0 };
        self.shown = (fps10, st.patches, st.texel_dwords / 256);
        self.sum_frame_us += dt;
        self.sum_patches += u64::from(st.patches);
        self.sum_dwords += u64::from(st.texel_dwords);
        self.sum_obj_faces += u64::from(self.list.stats.object_faces);
        // Textures built during this frame (robots, powerups, door frames first seen): the
        // part of "draw" that is neither setup, resample nor stream.
        let (built, build_ms) = (self.tex.built - built0, self.tex.build_us.saturating_sub(build_us0) / 1000);
        if let Some((lit, n)) = checked {
            println!("  check v{}: {} of {} sampled pixels of the view are lit (read back from VRAM){}", self.level_frames, lit, n, if lit * 8 < n { ": THE PICTURE IS NOT REACHING MEMORY" } else { "" });
        }
        if self.level_frames % 32 == 1 || nv.stuck.get() || build_ms >= 50 {
            println!("  v{:<5} {:4} ms (render {:3} draw {:3} = geo {:3} setup {:3} resample {:3} stream {:3} insert {:2}{}; hud+counters {:2}; flip {:3}) faces {:3} ({} object) patches {:4} dwords {:6} splits {:3} culled {:3}{}{} cache {}/{} ({} KB, {} blocks) hud tiles {} sw {} tr {} seg {}",
                self.level_frames, dt / 1000, (t1 - t0) / 1000, (t2 - t1) / 1000, st.us_geo / 1000, st.us_setup / 1000, st.us_resample / 1000, st.us_stream / 1000, st.us_insert / 1000,
                if built > 0 { format!(" tex built {} in {} ms", built, build_ms) } else { String::new() },
                (t3 - t2) / 1000, (t4 - t3) / 1000,
                st.faces, self.list.stats.object_faces, st.patches, st.texel_dwords, st.splits, st.culled,
                if st.clamped > 0 { format!(" clamped {}", st.clamped) } else { String::new() },
                format!("{} edge {}", if st.skipped > 0 { format!(" notex {}", st.skipped) } else { String::new() }, st.edge),
                self.cache.hits - hits0, self.cache.misses - misses0, self.cache.bytes / 1024, self.cache.len(), self.hud.tiles,
                nv.ctxsw.get(), nv.traps.get(), seg);
        }
    }
}


// ------------------------------------------------------------------ the exit sequence

/// `TexKey::external` numbers of the level's terrain and satellite bitmaps.
const TERRAIN_TEX: u16 = 0;
const SATELLITE_TEX: u16 = 1;
/// Descent's letterbox from the look-back on: 140 of 200 lines.
const LETTERBOX: (u32, u32) = (140, 200);

impl NvView {
    /// Descent's exit sequence (the Win95 build's endlevel.rs on the NV1): the tunnel
    /// flythrough and the look-back inside the mine, then the surface (terrain from the
    /// height map as quads, the satellite and the stars as sprites, the exit and the ship
    /// as models, the mine exploding behind) until the engine says done. Letterboxed from
    /// the look-back on with the chip's user clip over black buffers. Esc skips.
    /// Returns the number of stages reached (7 = flythrough .. done).
    pub fn exit_sequence(&mut self, data: &Data, l: &mut LevelUp, mut audio: Option<&mut Audio>, dev: &mut Devices, scr: &mut Screen, automated: bool) -> u32 {
        use ascent_audio::{Listener, SongId, SoundEvent, DEFAULT_MAX_DISTANCE};
        use ascent_engine::api::Event;
        use ascent_engine::endlevel::{EndStage, OutsideAssets};
        use ascent_formats::level::Level;
        use ascent_formats::{bbm, endlevel};
        use ascent_render::model::Interpreter;
        use ascent_render::terrain::{self, Terrain};

        let Some(name) = data.levels.get(l.index).cloned() else { return 0 };
        let first = data.levels.iter().find(|n| n.to_ascii_lowercase().starts_with("level01.")).cloned().unwrap_or_default();
        // The end-level text of this level (`.end`, else `.txb`), else the first level's, as
        // a HOG of just those entries for `endlevel::load`.
        let mut blob: Vec<u8> = b"DHF".to_vec();
        for n in [name.as_str(), first.as_str()] {
            let Some(dot) = n.rfind('.') else { continue };
            for ext in ["end", "txb"] {
                let en = format!("{}{}", &n[..dot + 1], ext);
                if let Some(d) = data.hog.get(&en) {
                    let mut nm = [0u8; 13];
                    let b = en.as_bytes();
                    nm[..b.len().min(12)].copy_from_slice(&b[..b.len().min(12)]);
                    blob.extend_from_slice(&nm);
                    blob.extend_from_slice(&(d.len() as i32).to_le_bytes());
                    blob.extend_from_slice(&d);
                }
            }
        }
        let Some(end) = Hog::parse(&blob).ok().and_then(|h| endlevel::load(&h, &name, &first)) else {
            println!("  exit sequence: no end-level data for {}", name);
            return 0;
        };
        let Some(exit) = data.hog.get(&name).and_then(|b| Level::parse(&b).ok()).and_then(|lv| endlevel::find_exit(&lv)) else {
            println!("  exit sequence: {} has no exit side", name);
            return 0;
        };
        let Some(hm) = data.hog.get(&end.height_map).and_then(|d| bbm::parse(&d).ok()) else {
            println!("  exit sequence: height map {} missing", end.height_map);
            return 0;
        };
        let Some(ter) = Terrain::new(&hm.pixels, usize::from(hm.width), usize::from(hm.height)) else { return 0 };
        let g = &mut l.game;
        let Some(mut el) = g.start_endlevel(&end, exit) else {
            println!("  exit sequence: not from here (the way on is not the exit tunnel)");
            return 0;
        };
        let t0 = ticks::now_us();
        println!("  exit sequence: tunnel of {} segments to segment {} side {}; terrain {} {}x{}, satellite {} size {}",
            el.tunnel_length, el.exit_seg, el.exit_side, end.terrain_bitmap, ter.w, ter.h, end.satellite_bitmap, end.satellite_size);
        // Textures: the IFF bitmaps under external keys; the models' and the explosions' are
        // built on first sight like everything else.
        let iff = |n: &str| data.hog.get(n).and_then(|d| bbm::parse(&d).ok().and_then(|img| terrain::iff_texture(&img, bbm::transparent_color(&d), &data.pal)));
        let terrain_key = TexKey::external(TERRAIN_TEX);
        let sat_key = TexKey::external(SATELLITE_TEX);
        let has_sat = match iff(&end.satellite_bitmap) {
            Some(t) => {
                self.tex.insert(sat_key, t.pixels);
                true
            }
            None => false,
        };
        match iff(&end.terrain_bitmap) {
            Some(t) => {
                self.tex.insert(terrain_key, t.pixels);
            }
            None => println!("  exit sequence: terrain bitmap {} missing (flat terrain)", end.terrain_bitmap),
        }
        let white = data.pal.closest_15bpp(0x7fff);
        let star_key = TexKey::flat(white);
        if let Some(a) = audio.as_deref_mut() {
            let ok = a.music_song(SongId::EndLevel);
            if !ok {
                a.stop_music();
            }
            println!("  exit sequence: end-of-level song {}", if ok { "started" } else { "not in this data (music stopped, as Descent)" });
        }
        let Some(nv) = scr.nv.as_ref() else {
            // Headless: run the simulation through so the game goes on.
            let mut stages = 1u32;
            let mut last = el.stage();
            while g.endlevel_tick(&mut el, 1.0 / 30.0) != EndStage::Done && el.time < 60.0 {
                if el.stage() != last {
                    last = el.stage();
                    stages += 1;
                }
            }
            return stages + 1;
        };
        self.bind(nv);

        let full = Viewport { near: 0.25, ..Viewport::descent(sw(), sh()) };
        let lb_h = sh() * LETTERBOX.0 / LETTERBOX.1;
        let stars = terrain::starfield(1);
        let assets = OutsideAssets { terrain: &ter, terrain_tex: terrain_key, satellite_tex: has_sat.then_some(sat_key), stars: &stars, star_tex: star_key, star_size: (sw() / 320).max(1) as f32 };
        let mut interp = Interpreter::new();
        let mut mine_list = RenderList::default();
        // Black buffers for the bands; the clip follows the letterbox.
        clear_buffers(nv);
        let mut clip_h = u32::MAX;
        let mut last = el.stage();
        let mut stages = 1u32;
        let mut frames = 0u32;
        let (mut sum_patches, mut sum_dwords, mut sum_us) = (0u64, 0u64, 0u64);
        let mut stage_frames = [0u32; 7];
        let mut tick = ticks::now_us();
        let mut esc_prev = true;
        println!("  [0.00] exit sequence: {}", last.name());
        loop {
            let now = ticks::now_us();
            let dt = ((now - tick) as f32 / 1e6).min(0.1);
            tick = now;
            let stage = g.endlevel_tick(&mut el, dt);
            for e in g.drain_events() {
                if let (Event::Sound { id, pos, volume }, Some(a)) = (e, audio.as_deref()) {
                    if id >= 0 {
                        a.play_event(&SoundEvent { sound: id as u16, pos: pos.map(|p| [p.x, p.y, p.z]), volume, max_distance: DEFAULT_MAX_DISTANCE, looped: false });
                    }
                }
            }
            if stage != last {
                println!("  [{:.2}] exit sequence: {} (after {} frames)", el.time, stage.name(), frames);
                last = stage;
                stages += 1;
            }
            if stage == EndStage::Done {
                break;
            }
            dev.poll();
            let esc = dev.vk(crate::vk::VK_ESCAPE);
            if esc && !esc_prev && !automated {
                println!("  [{:.2}] exit sequence skipped (Esc)", el.time);
                break;
            }
            esc_prev = esc;
            let (cam, seg) = el.camera(&g.mine);
            if let Some(a) = audio.as_deref() {
                a.set_listener(Listener { pos: [cam.pos.x, cam.pos.y, cam.pos.z], right: [cam.orient.r.x, cam.orient.r.y, cam.orient.r.z] });
                a.update();
            }
            // ---- the view
            let letterbox = stage >= EndStage::Lookback;
            let vh = if letterbox { lb_h } else { sh() };
            let y0 = (sh() - vh) / 2;
            if vh != clip_h {
                // The clip (the FIFO is drained between frames) and, back from a taller
                // view, the bands black again in both buffers.
                if clip_h != u32::MAX && vh < clip_h {
                    clear_buffers(nv);
                }
                if chip_clip() {
                    nv.set_uclip(0, y0, sw(), y0 + vh);
                }
                clip_h = vh;
            }
            let vp = Viewport { height: vh as f32, cy: vh as f32 * 0.5, ..full };
            if el.inside() {
                let tex = &mut self.tex;
                let scene = Scene { objects: g.objects(), models: &data.models };
                self.renderer.render_dynamic(&g.mine, &cam, &vp, seg, |k| tex.see_through(k), Some(scene), Some(g.wall_view()), &mut self.list);
            } else {
                let sc = el.outside_scene(g, &assets);
                let lights = if el.lights_out() { 0.0 } else { 1.0 };
                let tex = &mut self.tex;
                let renderer = &mut self.renderer;
                let exit_seg = el.exit_seg;
                let gr: &Game = g;
                terrain::render_outside(&sc, &data.models, &mut interp, &cam, &vp, &mut self.list, &mut |out: &mut RenderList| {
                    let scene = Scene { objects: gr.objects(), models: &data.models };
                    renderer.render_dynamic(&gr.mine, &cam, &vp, exit_seg, |k| tex.see_through(k), Some(scene), Some(gr.wall_view()), &mut mine_list);
                    terrain::append_list(out, &mine_list, lights);
                });
            }
            // Into the letterbox window: the vertices move down by y0 and the drawer's
            // centre with them (it reconstructs view space from them).
            for v in self.list.verts.iter_mut() {
                v.y += y0 as f32;
            }
            let dvp = Viewport { height: sh() as f32, cy: vp.cy + y0 as f32, ..vp };
            let back = if nv.rd(nv1::PFB_START) >= 0x10_0000 { 0 } else { 1 };
            let mut draw = Draw {
                nv,
                free: self.free,
                back,
                vp: dvp,
                density: self.density,
                swim: self.swim,
                light_step: self.light_step,
                buf: core::mem::take(&mut self.buf),
                st: FrameStats::default(),
                cache: core::mem::replace(&mut self.cache, Cache::new(0)),
            };
            self.frames += 1;
            draw.cache.frame = self.frames;
            {
                let list = &self.list;
                let tex = &mut self.tex;
                for f in &list.faces {
                    draw.st.faces += 1;
                    if draw.st.faces % 32 == 0 {
                        crate::sound::nv_poll();
                    }
                    let Some(ti) = tex.get(f.tex) else {
                        draw.st.skipped += 1;
                        continue;
                    };
                    let alpha = tex.list[ti].transparent;
                    draw.face(tex, list.face_verts(f), ti, alpha);
                }
            }
            if !chip_clip() && y0 > 0 {
                // The letterbox without the chip's clip: black bands over the overflow,
                // through the buffer's RECT object (the counters' class, proven on the chip).
                draw.rect_color(0);
                draw.rect(0, 0, sw(), y0);
                draw.rect(0, y0 + vh, sw(), sh() - (y0 + vh));
            }
            if !wait_idle(nv) {
                self.idle_missed += 1;
            }
            if !nv.wait_vblank(2_000_000) {
                self.vblank_missed += 1;
            }
            nv.wr(nv1::PFB_START, if back == 1 { 0x10_0000 } else { 0 });
            self.free = draw.free;
            self.buf = core::mem::take(&mut draw.buf);
            self.cache = core::mem::replace(&mut draw.cache, Cache::new(0));
            frames += 1;
            stage_frames[stage as usize] += 1;
            sum_patches += u64::from(draw.st.patches);
            sum_dwords += u64::from(draw.st.texel_dwords);
            sum_us += ticks::now_us() - now;
            if frames % 16 == 1 {
                println!("  [{:.2}] exit {} frame {}: {} faces, {} patches, {} dwords, {} ms; camera {:.1},{:.1},{:.1} seg {}{}",
                    el.time, stage.name(), frames, draw.st.faces, draw.st.patches, draw.st.texel_dwords, (ticks::now_us() - now) / 1000, cam.pos.x, cam.pos.y, cam.pos.z, seg,
                    if draw.st.skipped > 0 { format!(" notex {}", draw.st.skipped) } else { String::new() });
            }
            if nv.stuck.get() {
                break;
            }
        }
        // Back to the game's state: the clip and the cockpit art are set again by frame().
        self.clip_set = (u32::MAX, 0, 0, 0);
        self.hud.stale = true;
        self.hud.last_key = None;
        let secs = (ticks::now_us() - t0) as f32 / 1e6;
        println!("  exit sequence: {} stages, {} frames in {:.1} s; per frame {} ms, {} patches, {} texel KB; per stage frames {:?}",
            stages, frames, secs, sum_us / u64::from(frames.max(1)) / 1000, sum_patches / u64::from(frames.max(1)), sum_dwords / u64::from(frames.max(1)) * 4 / 1024, stage_frames);
        stages
    }

    /// Descent's automap (Tab; the Win95 automap.rs): the visited segments' edges drawn
    /// in software into the Screen's frame and copied through PDFB when it changes,
    /// with Descent's controls (turn/thrust move the map camera, fire resets it, -/= the
    /// depth). Tab again (or a long press released) returns to the game.
    pub fn automap(&mut self, data: &Data, l: &LevelUp, title: &str, scr: &mut Screen, dev: &mut Devices, cfg: &crate::cfg::Config, automated: bool) {
        use ascent_engine::tables::wclip_flags;
        use ascent_formats::fnt::Font;
        use ascent_formats::gamedata::obj_type;
        use ascent_formats::pcx;
        use ascent_render::automap::{self as am, AutoWall, AutomapEdges, AutomapView, Colors, Layout, Marker, Page, PageText, Scratch, Ship};

        const POW_KEY_BLUE: u8 = 4;
        const POW_KEY_RED: u8 = 5;
        const POW_KEY_GOLD: u8 = 6;
        const LEAVE_TIME_US: u64 = 250_000;
        let g = &l.game;
        let (w, h) = (sw() as usize, sh() as usize);
        let fmt = PixelFormat::RGB555;
        let player = *g.player_object();
        let wall = |seg: usize, side: usize| {
            g.walls.wall_at(seg, side).map(|wi| {
                let wl = &g.walls.walls[wi];
                let hidden = usize::try_from(wl.clip).ok().and_then(|c| g.tables.wall_anims.get(c)).and_then(|a| a.as_ref()).is_some_and(|a| a.flags & wclip_flags::HIDDEN != 0);
                AutoWall { kind: wl.kind, keys: wl.keys, hidden }
            })
        };
        let visited = |s: usize| g.visited(s);
        let t0 = ticks::now_us();
        let mut edges = AutomapEdges::build(&g.mine, &g.matcens.special, usize::from(g.start.2), usize::from(player.segment), &visited, &wall);
        let nvisited = (0..g.mine.segs.len()).filter(|&s| g.visited(s)).count();
        let game_pal: [[u8; 3]; 256] = core::array::from_fn(|i| data.pal.rgb8(i as u8));
        let colors = Colors::new(fmt, &game_pal);
        let layout = Layout::new(w, h);
        let map_img = data.hog.get("map.pcx").and_then(|d| pcx::parse(&d).ok());
        let page = Page::new(map_img.as_ref(), w, h, fmt);
        let font = |n: &str| data.hog.get(n).and_then(|d| Font::parse(&d).ok());
        let (big, small) = (font("font1-1.fnt"), font("font3-1.fnt"));
        let text = small.as_ref().map(|s| PageText::new(big.as_ref(), s, w, h, fmt, &game_pal));
        let mut scratch = Scratch::new(&g.mine, &edges);
        let mut markers: Vec<Marker> = Vec::new();
        for (_, o) in g.objects.iter() {
            match o.kind {
                obj_type::HOSTAGE => markers.push(Marker { pos: o.pos, radius: o.size, color: am::color::HOSTAGE }),
                obj_type::POWERUP if g.visited(usize::from(o.segment)) => {
                    let color = match o.id {
                        POW_KEY_BLUE => am::color::KEY_BLUE,
                        POW_KEY_RED => am::color::KEY_RED,
                        POW_KEY_GOLD => am::color::KEY_GOLD,
                        _ => continue,
                    };
                    markers.push(Marker { pos: o.pos, radius: o.size * 4.0, color });
                }
                _ => {}
            }
        }
        let ship = Ship { pos: player.pos, orient: player.orient, size: player.size };
        let mut view = AutomapView::new(player.pos);
        let mut time_buf = [0u8; 5];
        let time: Vec<u8> = am::format_time(g.time, &mut time_buf).to_vec();
        println!("  automap: {} edges from {} of {} segments, depth {}, built in {} ms", edges.edges.len(), nvisited, g.mine.segs.len(), edges.max_depth, (ticks::now_us() - t0) / 1000);
        let entry = ticks::now_us();
        let mut last = entry;
        let mut tab_prev = dev.vk(crate::vk::VK_TAB);
        let mut held_since_entry = tab_prev;
        let (mut minus_prev, mut equal_prev) = (dev.vk(0xBD), dev.vk(0xBB));
        let mut frames = 0u32;
        let mut draw_us = 0u64;
        loop {
            dev.poll();
            let now = ticks::now_us();
            let dt = ((now - last) as f32 / 1e6).min(0.1);
            last = now;
            let tab = dev.vk(crate::vk::VK_TAB);
            if tab && !tab_prev {
                break;
            }
            if held_since_entry && !tab {
                held_since_entry = false;
                if now - entry > LEAVE_TIME_US {
                    break;
                }
            }
            tab_prev = tab;
            let minus = dev.vk(0xBD);
            if minus && !minus_prev && edges.limit > 1 {
                edges.set_limit(edges.limit - 1);
            }
            minus_prev = minus;
            let equal = dev.vk(0xBB);
            if equal && !equal_prev && edges.limit < edges.max_depth {
                edges.set_limit(edges.limit + 1);
            }
            equal_prev = equal;
            let inp = crate::input::player_input(dev, &cfg.controls, cfg.invert_pitch, dt);
            if inp.fire_primary {
                view.reset(player.pos);
            }
            view.control(player.pos, &player.orient, inp.rotate, inp.thrust, dt);
            let td = ticks::now_us();
            {
                let mut fb = scr.fb();
                page.clear(&mut fb);
                am::draw(&mut fb, layout.map, &g.mine, &edges, &view.camera(&player.orient), &colors, &mut scratch, &ship, &markers);
                if let Some(t) = &text {
                    t.draw(&mut fb, &layout, &colors, title.as_bytes(), &time);
                }
            }
            scr.present(true);
            draw_us += ticks::now_us() - td;
            frames += 1;
            // Automated runs: a few frames on screen (the recorder sees it), then back.
            if automated && now - entry > 2_000_000 {
                break;
            }
            if dev.vk(crate::vk::VK_ESCAPE) {
                break;
            }
        }
        println!("  automap: {} frames, {} ms each (draw + PDFB copy)", frames, draw_us / u64::from(frames.max(1)) / 1000);
        // The map went into buffer 0: the cockpit art and the clip are set again by frame().
        self.hud.stale = true;
        self.hud.last_key = None;
    }
}

impl Drop for NvView {
    fn drop(&mut self) {
        self.level_summary();
        println!("  view: {} frames in all; {} textures built ({} missing) in {} ms", self.frames, self.tex.built, self.tex.missing, self.tex.build_us / 1000);
    }
}

/// `make_view` for `game::run_with`.
pub fn make(data: &Data, pal: &[[u8; 3]; 256], scr: &mut Screen) -> Box<dyn View> {
    Box::new(NvView::new(data, pal, scr))
}
