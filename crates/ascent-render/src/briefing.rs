//! Descent 1 briefings drawn in software into a 16-bit framebuffer, or an 8-bit indexed
//! one the way Descent drew them (no_std + alloc).
//!
//! The data side is `ascent_formats::txb` (decode, screen tables, `$` script pages). Here:
//! - [`layout`]: a page's items placed in Descent's 320x200 units the way `titles.c` does
//!   (no word wrap: the text carries its own newlines; `\t` jumps to the `$T` tab stop;
//!   lines are [`txb::LINE_HEIGHT`] apart; text that runs past the bottom of the screen's
//!   text window continues on a new page).
//! - [`Briefing`]: the pages of one or more levels in order, typed out at
//!   [`txb::TYPE_DELAY_MS`] per character. `press()` (Enter/Space) finishes the page being
//!   typed, or moves to the next one; `skip()` (Esc) ends the briefing.
//! - [`Briefing::draw`]: the screen's PCX scaled to the framebuffer, the `$B` picture,
//!   the typed text in `font3-1` at the HUD's integer scale, and the flashing cursor.
//! - 8-bit ([`PixelFormat::INDEXED8`]): each screen shows in its PCX's own palette
//!   ([`Briefing::palette`], for the caller to put on the screen); the picture and the
//!   text colours take that palette's nearest entries (`titles.c`: `gr_remap_bitmap_good`,
//!   `gr_find_closest_color_current`).
//!
//! `$R` (spinning robot) and `$N`/`$O` (animated bitmaps) are recorded on the page
//! ([`LaidPage::robot`], [`LaidPage::animation`]) for the caller to draw; not drawn here.

use alloc::string::String;
use alloc::vec::Vec;

use ascent_formats::fnt::Font;
use ascent_formats::pcx::Image;
use ascent_formats::txb::{self, BriefingScreen, Item};

use crate::hud::{Fb16, GlyphSet, PixelFormat};

/// One typed character, in 320x200 units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Laid {
    pub x: i16,
    pub y: i16,
    pub ch: u8,
    /// Index into [`txb::BRIEFING_COLORS`].
    pub color: u8,
}

/// A page ready to type: characters in typing order, plus its pictures.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaidPage {
    /// Index of the screen (in the table passed to [`Briefing::new`]) this page is on.
    pub screen: usize,
    pub chars: Vec<Laid>,
    /// `$B`: a still picture (`.bbm` base name).
    pub picture: Option<String>,
    /// `$R`: robot model number to spin.
    pub robot: Option<u8>,
    /// `$N` / `$O`: animated bitmap base name, looped or not.
    pub animation: Option<(String, bool)>,
    /// The flashing cursor is on at the end of the page.
    pub flash: bool,
    /// Where the cursor sits after the last character.
    pub end: (i16, i16),
}

/// Typing state that carries over from page to page within a screen.
#[derive(Debug, Clone, Copy)]
struct Pen {
    color: u8,
    tab: u16,
    flash: bool,
}

/// Lays out one parsed page on `sc`; returns one page, or more when the text overflows
/// the screen's text window.
fn layout_page(items: &[Item], sc: &BriefingScreen, screen: usize, font: &Font, pen: &mut Pen) -> Vec<LaidPage> {
    let (ulx, uly) = (sc.text_x as i32, sc.text_y as i32);
    let bottom = uly + i32::from(sc.text_h);
    let mut out = Vec::new();
    let mut page = LaidPage { screen, ..Default::default() };
    let (mut x, mut y) = (ulx, uly);
    for item in items {
        match item {
            Item::Color(c) => pen.color = c.saturating_sub(1).min(6),
            Item::Tab(t) => pen.tab = *t,
            Item::Flash => pen.flash = !pen.flash,
            Item::Robot(r) => page.robot = Some(*r),
            Item::Picture(p) => page.picture = Some(p.clone()),
            Item::Animation { name, looped } => page.animation = Some((name.clone(), *looped)),
            Item::Text(t) => {
                for &c in t.as_bytes() {
                    match c {
                        b'\n' => {
                            x = ulx;
                            y += i32::from(txb::LINE_HEIGHT);
                            if y > bottom {
                                page.flash = pen.flash;
                                page.end = (x as i16, y as i16);
                                let next = LaidPage { screen, ..Default::default() };
                                out.push(core::mem::replace(&mut page, next));
                                y = uly;
                            }
                        }
                        b'\t' => {
                            if x - ulx < i32::from(pen.tab) {
                                x = ulx + i32::from(pen.tab);
                            }
                        }
                        b'\r' => {}
                        _ => {
                            page.chars.push(Laid { x: x as i16, y: y as i16, ch: c, color: pen.color });
                            x += i32::from(font.advance(c, 0));
                        }
                    }
                }
            }
        }
    }
    page.flash = pen.flash;
    page.end = (x as i16, y as i16);
    out.push(page);
    out
}

/// All pages of the screens of `levels`, in order (Descent shows level 0, the story,
/// then level 1 at the start of a new game).
pub fn layout(table: &'static [BriefingScreen], levels: &[i8], text: &str, font: &Font) -> Vec<LaidPage> {
    let mut pages = Vec::new();
    for &lv in levels {
        for (i, sc) in table.iter().enumerate().filter(|(_, sc)| sc.level == lv) {
            let Some(st) = txb::screen_text(text, sc.message) else { continue };
            let mut pen = Pen { color: 0, tab: 0, flash: false };
            for items in txb::parse_pages(st) {
                pages.extend(layout_page(&items, sc, i, font, &mut pen).into_iter().filter(|p| !p.chars.is_empty() || p.picture.is_some() || p.robot.is_some()));
            }
        }
    }
    pages
}

// ---------------------------------------------------------------------------------
// Drawing

/// An 8-bit image scaled (nearest) and converted to the framebuffer format once.
#[derive(Debug, Clone, Default)]
pub struct Backdrop {
    pub w: usize,
    pub h: usize,
    px: Vec<u16>,
}

impl Backdrop {
    /// `img` scaled to exactly `w` x `h` (8-bit indexed: its own palette indices).
    pub fn new(img: &Image, w: usize, h: usize, format: PixelFormat) -> Self {
        let lut: [u16; 256] = core::array::from_fn(|i| if format.is_indexed() { i as u16 } else { format.pack(img.palette[i]) });
        Self::with_lut(img, w, h, &lut)
    }

    /// `img` scaled to `w` x `h`, each index `i` drawn as `lut[i]`.
    fn with_lut(img: &Image, w: usize, h: usize, lut: &[u16; 256]) -> Self {
        let (sw, sh) = (usize::from(img.width), usize::from(img.height));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let row = &img.pixels[(y * sh / h) * sw..];
            px.extend((0..w).map(|x| lut[usize::from(row[x * sw / w])]));
        }
        Self { w, h, px }
    }

    pub(crate) fn blit(&self, fb: &mut Fb16, x0: usize, y0: usize) {
        let stride = fb.stride;
        let (fw, fh) = (fb.width, fb.height);
        for y in 0..self.h.min(fh.saturating_sub(y0)) {
            let n = self.w.min(fw.saturating_sub(x0));
            fb.copy((y0 + y) * stride + x0, &self.px[y * self.w..y * self.w + n]);
        }
    }
}

/// Nearest entry of `pal` (8-bit RGB) to `c`.
fn closest(pal: &[[u8; 3]; 256], c: [u8; 3]) -> u8 {
    let d = |p: &[u8; 3]| (0..3).map(|k| (i32::from(p[k]) - i32::from(c[k])).pow(2)).sum::<i32>();
    (0..256).min_by_key(|&i| d(&pal[i])).unwrap_or(0) as u8
}

/// A 6-bit Descent colour as 8-bit RGB.
fn rgb8((r, g, b): (u8, u8, u8)) -> [u8; 3] {
    [r, g, b].map(|v| (v << 2) | (v >> 4))
}

/// `ceil(v * screen / base)`, Descent's 320x200 to screen mapping (as the HUD).
fn up(v: i32, screen: usize, base: i32) -> i32 {
    (v * screen as i32 + base - 1).div_euclid(base)
}

/// A briefing in progress.
pub struct Briefing {
    pub pages: Vec<LaidPage>,
    table: &'static [BriefingScreen],
    page: usize,
    /// Characters of the current page shown so far.
    shown: usize,
    /// Time on this page, ms.
    t_ms: u32,
    done: bool,
    glyphs: GlyphSet,
    colors: [u16; 7],
    w: usize,
    h: usize,
    /// The current screen's background and its name, converted on screen change.
    backdrop: (String, Backdrop),
    picture: (String, Backdrop),
    format: PixelFormat,
    /// 8-bit: the current backdrop's palette, which the screen shows.
    palette: [[u8; 3]; 256],
}

impl Briefing {
    /// `font`: `font3-1.fnt`; `w` x `h`: the framebuffer size; the font is drawn at
    /// the integer scale `min(w / 320, h / 200)` like the HUD.
    pub fn new(table: &'static [BriefingScreen], levels: &[i8], text: &str, font: &Font, w: usize, h: usize, format: PixelFormat) -> Self {
        let k = (w / 320).min(h / 200).max(1);
        // 8-bit: set from each backdrop's palette in `set_backdrop`.
        let colors = txb::BRIEFING_COLORS.map(|c| if format.is_indexed() { 0 } else { format.pack(rgb8(c)) });
        Self {
            pages: layout(table, levels, text, font),
            table,
            page: 0,
            shown: 0,
            t_ms: 0,
            done: false,
            glyphs: GlyphSet::new(font, k, k, format),
            colors,
            w,
            h,
            backdrop: (String::new(), Backdrop::default()),
            picture: (String::new(), Backdrop::default()),
            format,
            palette: [[0; 3]; 256],
        }
    }

    /// 8-bit: the palette the current backdrop is drawn in (the screen must show it).
    pub fn palette(&self) -> &[[u8; 3]; 256] {
        &self.palette
    }

    pub fn is_done(&self) -> bool {
        self.done || self.page >= self.pages.len()
    }

    /// The current page (`None` when finished).
    pub fn current(&self) -> Option<&LaidPage> {
        (!self.is_done()).then(|| &self.pages[self.page])
    }

    /// The background picture the current page needs (load it, then [`Self::set_backdrop`]).
    pub fn backdrop_name(&self) -> Option<&'static str> {
        self.current().map(|p| self.table[p.screen].picture)
    }

    /// Supplies the current screen's PCX. A no-op when that name is already loaded.
    pub fn set_backdrop(&mut self, name: &str, img: &Image, format: PixelFormat) {
        if self.backdrop.0 != name {
            self.backdrop = (String::from(name), Backdrop::new(img, self.w, self.h, format));
            if format.is_indexed() {
                self.palette = img.palette;
                self.colors = txb::BRIEFING_COLORS.map(|c| u16::from(closest(&img.palette, rgb8(c))));
                self.picture = (String::new(), Backdrop::default());
            }
        }
    }

    /// Whether the backdrop for the current page is loaded.
    pub fn has_backdrop(&self) -> bool {
        self.backdrop_name().is_some_and(|n| n == self.backdrop.0)
    }

    /// Supplies the `$B` picture of the current page (drawn at Descent's (220, 55), at
    /// the font's integer scale).
    pub fn set_picture(&mut self, name: &str, img: &Image, format: PixelFormat) {
        if self.picture.0 != name {
            let k = (self.w / 320).min(self.h / 200).max(1);
            let (w, h) = (usize::from(img.width) * k, usize::from(img.height) * k);
            let b = if format.is_indexed() {
                // Remapped into the backdrop's palette.
                let lut: [u16; 256] = core::array::from_fn(|i| u16::from(closest(&self.palette, img.palette[i])));
                Backdrop::with_lut(img, w, h, &lut)
            } else {
                Backdrop::new(img, w, h, format)
            };
            self.picture = (String::from(name), b);
        }
    }

    /// Advances the typing clock.
    pub fn update(&mut self, dt_ms: u32) {
        if self.is_done() {
            return;
        }
        self.t_ms = self.t_ms.saturating_add(dt_ms);
        let n = self.pages[self.page].chars.len();
        self.shown = ((self.t_ms / txb::TYPE_DELAY_MS) as usize).min(n);
    }

    /// Enter / Space: finish typing this page, or go to the next.
    pub fn press(&mut self) {
        if self.is_done() {
            return;
        }
        let n = self.pages[self.page].chars.len();
        if self.shown < n {
            self.shown = n;
            self.t_ms = n as u32 * txb::TYPE_DELAY_MS;
        } else {
            self.page += 1;
            self.shown = 0;
            self.t_ms = 0;
        }
    }

    /// Esc: end the briefing.
    pub fn skip(&mut self) {
        self.done = true;
    }

    /// Draws the current page: backdrop (black if not loaded), picture, typed text and
    /// the flashing cursor (`time_ms` drives its blink). Returns false when finished.
    pub fn draw(&self, fb: &mut Fb16, time_ms: u32) -> bool {
        let Some(page) = self.current() else { return false };
        if self.has_backdrop() {
            self.backdrop.1.blit(fb, 0, 0);
        } else {
            let black = if self.format.is_indexed() { u16::from(closest(&self.palette, [0, 0, 0])) } else { 0 };
            for y in 0..fb.height {
                fb.fill(y * fb.stride, fb.width, black);
            }
        }
        if page.picture.as_deref().is_some_and(|p| p == self.picture.0) {
            let (x, y) = (up(220, self.w, 320), up(55, self.h, 200));
            self.picture.1.blit(fb, x as usize, y as usize);
        }
        for c in &page.chars[..self.shown] {
            let (x, y) = (up(i32::from(c.x), self.w, 320), up(i32::from(c.y), self.h, 200));
            self.glyphs.draw(fb, x, y, &[c.ch], self.colors[usize::from(c.color)]);
        }
        // The cursor: after the last typed character, blinking every 0.25 s while the
        // page types and when `$F` left it on.
        let typing = self.shown < page.chars.len();
        if (typing || page.flash) && (time_ms / 250) % 2 == 0 {
            let (cx, cy) = match page.chars.get(self.shown) {
                Some(next) if typing => (next.x, next.y),
                _ => page.end,
            };
            let col = page.chars.get(self.shown.saturating_sub(1)).map_or(0, |c| c.color);
            let (x, y) = (up(i32::from(cx), self.w, 320), up(i32::from(cy), self.h, 200));
            self.glyphs.draw(fb, x, y, b"_", self.colors[usize::from(col)]);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascent_formats::txb::SHAREWARE_SCREENS;

    fn font() -> Font {
        // A tiny fixed-width mono font: chars ' '..'z', every glyph 4 px wide, 5 high.
        let glyph = ascent_formats::fnt::Glyph { width: 4, pixels: alloc::vec![1; 4 * 5] };
        Font {
            width: 4,
            height: 5,
            flags: 0,
            baseline: 5,
            min_char: b' ',
            max_char: b'z',
            glyphs: alloc::vec![glyph; usize::from(b'z' - b' ') + 1],
            kerning: Vec::new(),
            palette: None,
        }
    }

    #[test]
    fn tabs_lines_and_overflow() {
        let f = font();
        // Screen 1 (brief01.pcx): text window at (13, 140), 290 x 59: 8 lines fit.
        let mut text = String::from("$S1\n$C2\n$T 30\nAB\tC\n");
        for _ in 0..10 {
            text.push_str("x\n");
        }
        let pages = layout(SHAREWARE_SCREENS, &[0], &text, &f);
        let p0 = &pages[0];
        assert_eq!(p0.chars[0], Laid { x: 13, y: 140, ch: b'A', color: 1 });
        assert_eq!(p0.chars[1].x, 17);
        assert_eq!(p0.chars[2], Laid { x: 43, y: 140, ch: b'C', color: 1 }, "tab to 13 + 30");
        assert_eq!(p0.chars[3].y, 148);
        // 140 + 8k > 199 from the 8th newline: AB/C + 7 x lines on page one, the rest next.
        assert!(pages.len() >= 2, "{} pages", pages.len());
        assert!(pages.iter().all(|p| p.chars.iter().all(|c| c.y as i32 <= 140 + 59)));
        assert_eq!(pages.iter().map(|p| p.chars.len()).sum::<usize>(), 3 + 10);
    }

    #[test]
    fn typing_and_keys() {
        let f = font();
        let text = "$S1\nHello\n$P\nNext\n$S2\nScreen two\n";
        let mut b = Briefing::new(SHAREWARE_SCREENS, &[0], text, &f, 640, 480, PixelFormat::RGB555);
        assert_eq!(b.pages.len(), 3);
        assert_eq!(b.backdrop_name(), Some("brief01.pcx"));
        b.update(3 * txb::TYPE_DELAY_MS);
        assert_eq!(b.shown, 3);
        b.press(); // finish the page
        assert_eq!(b.shown, 5);
        b.press(); // next page
        assert_eq!((b.page, b.shown), (1, 0));
        b.press();
        b.press();
        assert_eq!(b.backdrop_name(), Some("brief02.pcx"));
        b.skip();
        assert!(b.is_done());
        let mut px = alloc::vec![0u16; 640 * 480];
        assert!(!b.draw(&mut Fb16::new(&mut px, 640, 480, 640, PixelFormat::RGB555), 0));
    }
}
