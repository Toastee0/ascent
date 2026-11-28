//! Descent's menu boxes (`newmenu.c`): the main menu, the difficulty menu, the
//! end-of-level score box, "Game over" and the Esc menu. Pure drawing into an
//! [`Fb16`]; the platform runs the loop, reads the keys and presents the frames.
//!
//! Layout follows Descent at 320x200, scaled by the HUD's integer factor: a box just
//! wide enough for its longest line, centred, the title in the big blue font
//! (`font2-3`), lines and options in the medium fonts (`font2-1`, the selected option in
//! `font2-2`), subtitles in the small one (`font3-1`).

use alloc::vec::Vec;

use ascent_formats::fnt::Font;
use ascent_formats::pcx::Image;

use crate::briefing::Backdrop;
use crate::hud::{Fb16, GlyphSet, PixelFormat};

/// The fonts a menu draws with (Descent's `gamefont.c` set).
pub struct Fonts<'a> {
    /// `font2-3.fnt`: titles (Descent's big blue menu font).
    pub title: &'a Font,
    /// `font2-1.fnt`: text and unselected options.
    pub normal: &'a Font,
    /// `font2-2.fnt`: the selected option.
    pub selected: &'a Font,
    /// `font3-1.fnt`: small text (subtitles).
    pub dim: &'a Font,
}

/// One row of a menu box.
#[derive(Debug, Clone, Copy)]
pub enum Line<'a> {
    /// Plain text, left-aligned in the box.
    Text(&'a [u8]),
    /// Dim text (a subtitle), left-aligned.
    Dim(&'a [u8]),
    /// A selectable option, left-aligned; the selected one is drawn highlighted.
    Option(&'a [u8]),
    /// Centred text.
    Centred(&'a [u8]),
    /// Half a line of space.
    Gap,
}

/// A menu renderer for one screen size, pixel format and palette.
pub struct Menu {
    w: usize,
    h: usize,
    /// Integer scale from 320x200.
    k: usize,
    format: PixelFormat,
    title: GlyphSet,
    normal: GlyphSet,
    selected: GlyphSet,
    dim: GlyphSet,
    backdrop: Option<Backdrop>,
    /// 8-bit: the palette the screen shows (the backdrop's, else the game's).
    palette: [[u8; 3]; 256],
    bg: u16,
    border: u16,
    black: u16,
    text: u16,
    /// The high-score page: column headers, and the rows fading down the table.
    gold: u16,
    rows: [u16; 10],
}

/// Nearest entry of `pal` (8-bit RGB) to `c`.
fn closest(pal: &[[u8; 3]; 256], c: [u8; 3]) -> u8 {
    let d = |p: &[u8; 3]| (0..3).map(|k| (i32::from(p[k]) - i32::from(c[k])).pow(2)).sum::<i32>();
    (0..256).min_by_key(|&i| d(&pal[i])).unwrap_or(0) as u8
}

/// `ceil(v * screen / base)`, Descent's 320x200 to screen mapping (as the HUD).
fn up(v: i32, screen: usize, base: i32) -> i32 {
    (v * screen as i32 + base - 1).div_euclid(base)
}

impl Menu {
    /// A menu for a `w` x `h` framebuffer in `format`; `pal` is the palette the screen
    /// shows (8-bit: the game palette, or the backdrop's once `set_backdrop` ran).
    pub fn new(fonts: &Fonts, w: usize, h: usize, format: PixelFormat, pal: &[[u8; 3]; 256]) -> Self {
        let k = (w / 320).min(h / 200).max(1);
        let mut m = Self {
            w,
            h,
            k,
            format,
            title: GlyphSet::new(fonts.title, k, k, format),
            normal: GlyphSet::new(fonts.normal, k, k, format),
            selected: GlyphSet::new(fonts.selected, k, k, format),
            dim: GlyphSet::new(fonts.dim, k, k, format),
            backdrop: None,
            palette: *pal,
            bg: 0,
            border: 0,
            black: 0,
            text: 0,
            gold: 0,
            rows: [0; 10],
        };
        m.build_colors(fonts);
        m
    }

    fn build_colors(&mut self, fonts: &Fonts) {
        let c = |m: &Self, rgb: [u8; 3]| if m.format.is_indexed() { u16::from(closest(&m.palette, rgb)) } else { m.format.pack(rgb) };
        self.bg = c(self, [20, 20, 28]);
        self.border = c(self, [96, 96, 112]);
        self.black = c(self, [0, 0, 0]);
        self.text = c(self, [180, 180, 180]);
        // scores.c: headers in (31,26,5), rows in grey 28 faded by two a row.
        self.gold = c(self, [248, 208, 40]);
        for i in 0..10 {
            let g = (28 - 2 * i as u8) * 8;
            self.rows[i] = c(self, [g, g, g]);
        }
        if self.format.is_indexed() {
            // Colour fonts carry their own palette: map it into the screen's.
            let pal = self.palette;
            let g = |f: &Font| GlyphSet::new_indexed_rgb(f, self.k, self.k, &pal);
            self.title = g(fonts.title);
            self.normal = g(fonts.normal);
            self.selected = g(fonts.selected);
            self.dim = g(fonts.dim);
        }
    }

    /// A full-screen PCX behind the box (`menu.pcx`). 8-bit: the menu adopts its
    /// palette, which the caller must show (`palette()`), and rebuilds its fonts in it.
    pub fn set_backdrop(&mut self, img: &Image, fonts: &Fonts) {
        self.backdrop = Some(Backdrop::new(img, self.w, self.h, self.format));
        if self.format.is_indexed() {
            self.palette = img.palette;
            self.build_colors(fonts);
        }
    }

    /// 8-bit: the palette the screen must show for this menu.
    pub fn palette(&self) -> &[[u8; 3]; 256] {
        &self.palette
    }

    /// Line heights: the medium font's, and half of it for a gap.
    fn line_h(&self) -> i32 {
        i32::from(self.normal.height) + 2 * self.k as i32
    }

    /// Draws the box with `title` (empty: none) and `lines`, option number `selected`
    /// (counting options only) highlighted. `backdrop`: draw the backdrop (else the
    /// screen is cleared to black first only where `clear` is set).
    pub fn draw(&self, fb: &mut Fb16, title: &[u8], lines: &[Line], selected: usize, clear: bool) {
        match &self.backdrop {
            Some(b) => b.blit(fb, 0, 0),
            None if clear => {
                for y in 0..fb.height {
                    fb.fill(y * fb.stride, fb.width, self.black);
                }
            }
            None => {}
        }
        let k = self.k as i32;
        let lh = self.line_h();
        // Box size from the content.
        let mut width = if title.is_empty() { 0 } else { self.title.text_width(title) };
        let mut height = if title.is_empty() { 0 } else { i32::from(self.title.height) + lh / 2 };
        for l in lines {
            let (w, h) = match l {
                Line::Text(s) | Line::Centred(s) | Line::Option(s) => (self.normal.text_width(s).max(self.selected.text_width(s)), lh),
                Line::Dim(s) => (self.dim.text_width(s), lh),
                Line::Gap => (0, lh / 2),
            };
            width = width.max(w);
            height += h;
        }
        let pad = up(8, self.w, 320);
        let (bw, bh) = (width + 2 * pad, height + 2 * pad);
        let (x0, y0) = ((self.w as i32 - bw) / 2, (self.h as i32 - bh) / 2);
        for y in y0.max(0)..(y0 + bh).min(self.h as i32) {
            let edge = y < y0 + k || y >= y0 + bh - k;
            let (xa, xb) = (x0.max(0), (x0 + bw).min(self.w as i32));
            if xb <= xa {
                continue;
            }
            let row = y as usize * fb.stride;
            if edge {
                fb.fill(row + xa as usize, (xb - xa) as usize, self.border);
            } else {
                fb.fill(row + xa as usize, (xb - xa) as usize, self.bg);
                // The vertical border.
                for x in [x0, x0 + bw - k] {
                    let (a, b) = (x.max(0), (x + k).min(self.w as i32));
                    if b > a {
                        fb.fill(row + a as usize, (b - a) as usize, self.border);
                    }
                }
            }
        }
        let mut y = y0 + pad;
        if !title.is_empty() {
            let tx = x0 + (bw - self.title.text_width(title)) / 2;
            self.title.draw(fb, tx, y, title, self.text);
            y += i32::from(self.title.height) + lh / 2;
        }
        let mut opt = 0usize;
        for l in lines {
            match l {
                Line::Text(s) => {
                    self.normal.draw(fb, x0 + pad, y, s, self.text);
                    y += lh;
                }
                Line::Dim(s) => {
                    self.dim.draw(fb, x0 + pad, y, s, self.text);
                    y += lh;
                }
                Line::Centred(s) => {
                    let tx = x0 + (bw - self.normal.text_width(s)) / 2;
                    self.normal.draw(fb, tx, y, s, self.text);
                    y += lh;
                }
                Line::Option(s) => {
                    let g = if opt == selected { &self.selected } else { &self.normal };
                    g.draw(fb, x0 + pad, y, s, self.text);
                    opt += 1;
                    y += lh;
                }
                Line::Gap => y += lh / 2,
            }
        }
    }

    /// Descent's high-score page (`scores_view`): the title, the leader's saying, column
    /// headers and up to ten rows of `[name, score, skill, levels, time]` at the
    /// original's column positions, fading down the table; row `highlight` (the one just
    /// added) is drawn in the header colour. `foot`: a line near the bottom.
    pub fn draw_scores(&self, fb: &mut Fb16, title: &[u8], saying: &[u8], headers: [&[u8]; 5], rows: &[[&[u8]; 5]], highlight: usize, foot: &[u8]) {
        match &self.backdrop {
            Some(b) => b.blit(fb, 0, 0),
            None => {
                for y in 0..fb.height {
                    fb.fill(y * fb.stride, fb.width, self.black);
                }
            }
        }
        let sx = |v: i32| up(v, self.w, 320);
        let sy = |v: i32| up(v, self.h, 200);
        // Column lefts at 320 wide (scores.c's x + 33 + XX), and the right edge of the
        // right-aligned ones.
        const LEFT: [i32; 5] = [71, 122, 167, 210, 253];
        const RIGHT: [Option<i32>; 5] = [None, Some(163), None, Some(248), Some(300)];
        let tw = self.title.text_width(title);
        self.title.draw(fb, (self.w as i32 - tw) / 2, sy(13), title, self.text);
        let sw = self.dim.text_width(saying);
        self.dim.draw(fb, (self.w as i32 - sw) / 2, sy(31), saying, self.text);
        for (i, h) in headers.iter().enumerate() {
            self.dim.draw(fb, sx(LEFT[i]), sy(50), h, self.gold);
        }
        let lh = sy(11);
        for (r, row) in rows.iter().enumerate().take(10) {
            let y = sy(62) + r as i32 * lh;
            let color = if r == highlight { self.gold } else { self.rows[r] };
            for (i, s) in row.iter().enumerate() {
                let x = match RIGHT[i] {
                    Some(e) => sx(e) - self.dim.text_width(s),
                    None => sx(LEFT[i]),
                };
                self.dim.draw(fb, x, y, s, color);
            }
        }
        if !foot.is_empty() {
            let fw = self.dim.text_width(foot);
            self.dim.draw(fb, (self.w as i32 - fw) / 2, sy(180), foot, self.text);
        }
    }

    /// The number of `Line::Option`s in `lines`.
    pub fn options(lines: &[Line]) -> usize {
        lines.iter().filter(|l| matches!(l, Line::Option(_))).count()
    }
}

/// Descent's five difficulty names (`TXT_DIFFICULTY_1..5`).
pub const DIFFICULTY_NAMES: [&str; 5] = ["Trainee", "Rookie", "Hotshot", "Ace", "Insane"];

/// The end-of-level score lines (`DoEndLevelScoreGlitz`): the text of each row.
pub struct ScoreLines {
    pub rows: Vec<alloc::string::String>,
}

impl ScoreLines {
    /// `full_rescue`, `ship`: 0 when not awarded (the row is left out, as Descent does).
    pub fn new(shield: i32, energy: i32, hostage: i32, skill: i32, full_rescue: i32, ship: i32, total: i32, score: i32) -> Self {
        use alloc::format;
        let mut rows = alloc::vec![
            format!("Shield Bonus: {shield}"),
            format!("Energy Bonus: {energy}"),
            format!("Hostage Bonus: {hostage}"),
            format!("Skill Bonus: {skill}"),
        ];
        if full_rescue > 0 {
            rows.push(format!("Full Rescue Bonus: {full_rescue}"));
        }
        if ship > 0 {
            rows.push(format!("Ship Bonus: {ship}"));
        }
        rows.push(format!("Total Bonus: {total}"));
        rows.push(format!("Total Score: {score}"));
        Self { rows }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> Font {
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
    fn box_is_centred_and_bordered() {
        let f = font();
        let fonts = Fonts { title: &f, normal: &f, selected: &f, dim: &f };
        let mut pal = [[0u8; 3]; 256];
        pal[1] = [255, 255, 255];
        pal[2] = [20, 20, 28];
        pal[3] = [96, 96, 112];
        let m = Menu::new(&fonts, 320, 200, PixelFormat::INDEXED8, &pal);
        let mut px = alloc::vec![9u8; 320 * 200];
        let mut fb = Fb16::new8(&mut px, 320, 200, 320);
        m.draw(&mut fb, b"TITLE", &[Line::Option(b"New Game"), Line::Option(b"Quit")], 1, true);
        // Cleared to black (index 0) outside the box, the box has the border colour at
        // its top edge and the background inside.
        assert_eq!(px[0], 0);
        let mid = 320 * 100 + 160;
        assert!(px[mid] == 2 || px[mid] == 1, "inside the box: {}", px[mid]);
        let top = (0..200).find(|&y| px[y * 320 + 160] == 3).expect("a border row");
        let bottom = (0..200).rev().find(|&y| px[y * 320 + 160] == 3).expect("a border row");
        assert!((top + bottom) / 2 >= 98 && (top + bottom) / 2 <= 101, "centred: {top}..{bottom}");
        assert_eq!(Menu::options(&[Line::Text(b"x"), Line::Option(b"a"), Line::Gap, Line::Option(b"b")]), 2);
    }

    #[test]
    fn score_rows() {
        let s = ScoreLines::new(100, 50, 0, 0, 0, 0, 150, 1250);
        assert_eq!(s.rows.len(), 6);
        assert_eq!(s.rows[5], "Total Score: 1250");
        let s = ScoreLines::new(0, 0, 500, 0, 1000, 30000, 31500, 99);
        assert_eq!(s.rows.len(), 8);
        assert_eq!(s.rows[4], "Full Rescue Bonus: 1000");
        assert_eq!(s.rows[5], "Ship Bonus: 30000");
    }
}
