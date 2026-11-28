//! The screens around the levels: the main menu, the difficulty menu, the options and key
//! menus, the end-of-level score box, "Game Over" and the Esc menu. Each is a modal loop in the style of
//! `play::briefing`: pump the window, poll the keys, draw a frame, present. The box
//! drawing itself is `ascent_render::screens`; this file only knows Windows.
//!
//! Automated runs (`/secs`) never wait for a key: each screen draws one frame, saves it
//! as a BMP for the test log and returns its default choice.

use crate::audio::Audio;
use crate::config::{self, Action, Config, Controls};
use crate::fly::{self, Data};
use crate::scores::{self, GameStats, Scores, NAME_LEN, SAYING_LEN};
use crate::gfx_d3d::*;
use crate::win32::*;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ascent_audio::SongId;
use ascent_formats::fnt::Font;
use ascent_formats::pcx;
use ascent_render::hud::{Fb16, PixelFormat};
use ascent_render::screens::{Fonts, Line, Menu, DIFFICULTY_NAMES};
use core::ptr::null_mut;

/// What every screen needs from the game loop.
pub(crate) struct Ctx<'a> {
    pub be: &'a mut D3dBackend,
    pub data: &'a Data,
    /// The back buffer's pixel format (8-bit: `PixelFormat::INDEXED8`).
    pub fmt: PixelFormat,
    pub audio: Option<&'a Audio>,
    pub freq: i64,
    pub automated: bool,
    /// Where screenshots go.
    pub dir: &'a [u8],
    /// The game palette (8-bit RGB), shown while a level is up; a screen with its own
    /// backdrop palette puts it back before returning.
    pub game_pal: &'a [[u8; 3]; 256],
}

/// The four menu fonts from the HOG.
struct MenuFonts {
    title: Font,
    normal: Font,
    selected: Font,
    dim: Font,
}

impl MenuFonts {
    fn load(data: &Data) -> Option<Self> {
        let f = |n: &str| data.hog.get(n).and_then(|d| Font::parse(d).ok());
        // Descent's newmenu: titles in the big blue MEDIUM3 font, subtitles in the small one.
        Some(Self { title: f("font2-3.fnt")?, normal: f("font2-1.fnt")?, selected: f("font2-2.fnt")?, dim: f("font3-1.fnt")? })
    }

    fn fonts(&self) -> Fonts<'_> {
        Fonts { title: &self.title, normal: &self.normal, selected: &self.selected, dim: &self.dim }
    }
}

/// A key press the screens react to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Up,
    Down,
    Enter,
    Esc,
    /// Y and N, for the yes/no boxes.
    Yes,
    No,
    Left,
    Right,
    /// Once a frame, for screens that watch the keyboard themselves.
    Frame,
}

const KEYS: [(i32, Press); 8] = [(0x26, Press::Up), (0x28, Press::Down), (0x0D, Press::Enter), (0x20, Press::Enter), (0x59, Press::Yes), (0x4E, Press::No), (0x25, Press::Left), (0x27, Press::Right)];

/// Edge detection over `GetAsyncKeyState`: a key held when the screen opened (the Enter
/// that chose the previous menu item) does not count until it is released and pressed
/// again.
struct Keys {
    prev: [bool; KEYS.len()],
}

impl Keys {
    fn new() -> Self {
        Self { prev: core::array::from_fn(|i| fly::key(KEYS[i].0)) }
    }

    fn pressed(&mut self, out: &mut Vec<Press>) {
        for (i, (vk, p)) in KEYS.iter().enumerate() {
            let down = fly::key(*vk);
            if down && !self.prev[i] {
                out.push(*p);
            }
            self.prev[i] = down;
        }
    }
}

/// Runs a screen until `step` answers. `draw` paints the whole frame. `shot`: the BMP
/// an automated run saves before returning `default`.
fn modal<R>(cx: &mut Ctx, shot: &str, default: R, mut step: impl FnMut(Press) -> Option<R>, mut draw: impl FnMut(&mut Fb16, u32)) -> R {
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let mut keys = Keys::new();
    let mut presses: Vec<Press> = Vec::with_capacity(8);
    let (w, h) = (cx.be.width as usize, cx.be.height as usize);
    let t0 = fly::qpc();
    let mut shot_done = false;
    // Frames are drawn into system memory and reach video memory only when they change
    // (twice: both buffers of the flip chain). On Win95 a surface lock holds the Win16
    // lock, which the MIDI driver's 16-bit code needs: drawing the whole menu into the
    // locked back buffer every frame made the music skip beats (Carc's NV1, test 11).
    let bpp = cx.be.bpp;
    let bytes = if bpp == 8 { 1 } else { 2 };
    let (mut frame, mut shown) = (vec![0u8; w * h * bytes], vec![0u8; w * h * bytes]);
    let mut pending = 2u32;
    let mut lost = cx.be.stats.surfaces_lost;
    loop {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            if fly::QUIT {
                // Esc (the window sets QUIT): the screen decides what it means.
                fly::QUIT = false;
                presses.push(Press::Esc);
            }
            if !fly::ACTIVE {
                Sleep(50);
                continue;
            }
        }
        keys.pressed(&mut presses);
        presses.push(Press::Frame);
        for p in presses.drain(..) {
            if let Some(r) = step(p) {
                return r;
            }
        }
        if bpp == 16 || bpp == 8 {
            let fmt = if bpp == 8 { PixelFormat::INDEXED8 } else { cx.fmt };
            let mut fb = unsafe { Fb16::from_raw(frame.as_mut_ptr(), w, h, w * bytes, fmt) };
            draw(&mut fb, ((fly::qpc() - t0) * 1000 / cx.freq) as u32);
            if frame != shown {
                core::mem::swap(&mut frame, &mut shown);
                pending = 2;
            }
        }
        if cx.be.stats.surfaces_lost != lost {
            // Restored surfaces hold garbage.
            lost = cx.be.stats.surfaces_lost;
            pending = 2;
        }
        if pending > 0 && cx.be.begin_frame() {
            cx.be.end_scene();
            if let Some((p, pitch, _)) = cx.be.lock_back() {
                for y in 0..h {
                    let row = &shown[y * w * bytes..(y + 1) * w * bytes];
                    unsafe { core::ptr::copy_nonoverlapping(row.as_ptr(), p.add(y * pitch), row.len()) };
                }
                cx.be.unlock_back(p);
            }
            if cx.automated && !shot_done {
                shot_done = true;
                fly::save_shot(cx.be, cx.dir, shot);
            }
            cx.be.present();
            pending -= 1;
        } else if pending > 0 {
            unsafe { Sleep(20) };
        }
        if cx.automated && shot_done {
            return default;
        }
        // Menus need no more than ~50 frames a second.
        unsafe { Sleep(15) };
    }
}

/// Lets go of Enter/Space before the game gets the keyboard (Space fires missiles).
pub(crate) fn release_keys(freq: i64) {
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let until = fly::qpc() + freq;
    while (fly::key(0x0D) || fly::key(0x20)) && fly::qpc() < until {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            Sleep(10);
        }
    }
}

fn menu(cx: &mut Ctx, fonts: &MenuFonts) -> Menu {
    if cx.be.bpp == 8 {
        // The screen may be mid-flash (the mine's white-out, a hit): the box is drawn in
        // the game palette, so show that.
        cx.be.set_screen_palette(cx.game_pal);
    }
    Menu::new(&fonts.fonts(), cx.be.width as usize, cx.be.height as usize, if cx.be.bpp == 8 { PixelFormat::INDEXED8 } else { cx.fmt }, cx.game_pal)
}

/// Up/Down over `n` options, wrapping like Descent's menus.
fn moved(sel: usize, n: usize, p: Press) -> usize {
    match p {
        Press::Up => (sel + n - 1) % n,
        Press::Down => (sel + 1) % n,
        _ => sel,
    }
}

// ------------------------------------------------------------------ main menu

pub(crate) enum MainChoice {
    /// Difficulty 0 (Trainee) .. 4 (Insane).
    NewGame { difficulty: u8 },
    /// The Multiplayer menu (lobby.rs): the game loop runs it, since a game may start.
    Multiplayer,
    Options,
    Scores,
    Quit,
}

#[derive(Clone, Copy)]
enum MainPage {
    Main(usize),
    Difficulty(usize),
}

/// The main menu over `menu.pcx`, with the title song. Esc on the difficulty page
/// goes back; on the main page it does nothing (Quit is an item, as in Descent).
/// Options opens `options_menu` and comes back here.
/// `sel`: the item selected at first (1: back from Multiplayer).
pub(crate) fn main_menu_at(cx: &mut Ctx, difficulty: u8, cfg: &mut Config, mut sel: usize) -> MainChoice {
    if cx.automated {
        // The test log gets the options and score pages too (OPTIONS.BMP, KEYS.BMP, SCORES.BMP).
        options_menu_from(cx, cfg, OptPage::Main(2), "OPTIONS.BMP");
        options_menu_from(cx, cfg, OptPage::Keys(0, 0), "KEYS.BMP");
        scores_view(cx, &scores::load(), None);
    }
    loop {
        match main_menu_page(cx, difficulty, sel) {
            MainChoice::Options => {
                options_menu(cx, cfg);
                sel = 2;
            }
            MainChoice::Scores => {
                scores_view(cx, &scores::load(), None);
                sel = 3;
            }
            r => return r,
        }
    }
}

/// A menu over a full-screen PCX (`menu.pcx` for the title, `scores.pcx` for the
/// table, as `nm_draw_background`); 8-bit: the screen shows its palette until `end_backdrop`.
fn menu_with_backdrop(cx: &mut Ctx, fonts: &MenuFonts, name: &str) -> Menu {
    let mut m = menu(cx, fonts);
    match cx.data.hog.get(name).map(pcx::parse) {
        Some(Ok(img)) => {
            m.set_backdrop(&img, &fonts.fonts());
            if cx.be.bpp == 8 {
                cx.be.set_screen_palette(m.palette());
            }
        }
        _ => log!("  menu: {} missing", name),
    }
    m
}

fn end_backdrop(cx: &mut Ctx) {
    if cx.be.bpp == 8 {
        cx.be.set_screen_palette(cx.game_pal);
    }
}

fn main_menu_page(cx: &mut Ctx, difficulty: u8, sel: usize) -> MainChoice {
    let Some(fonts) = MenuFonts::load(cx.data) else {
        log!("  menu: fonts missing");
        return MainChoice::NewGame { difficulty };
    };
    let m = menu_with_backdrop(cx, &fonts, "menu.pcx");
    if let Some(a) = cx.audio {
        a.music_song_keep(SongId::Title);
    }
    let page = core::cell::Cell::new(MainPage::Main(sel));
    let names: Vec<String> = DIFFICULTY_NAMES.iter().map(|s| String::from(*s)).collect();
    let r = modal(
        cx,
        "MENU.BMP",
        MainChoice::NewGame { difficulty },
        |p| {
            match (page.get(), p) {
                (MainPage::Main(s), Press::Enter) => match s {
                    0 => page.set(MainPage::Difficulty(usize::from(difficulty.min(4)))),
                    1 => return Some(MainChoice::Multiplayer),
                    2 => return Some(MainChoice::Options),
                    3 => return Some(MainChoice::Scores),
                    _ => return Some(MainChoice::Quit),
                },
                (MainPage::Main(s), _) => page.set(MainPage::Main(moved(s, 5, p))),
                (MainPage::Difficulty(s), Press::Enter) => return Some(MainChoice::NewGame { difficulty: s as u8 }),
                (MainPage::Difficulty(_), Press::Esc) => page.set(MainPage::Main(0)),
                (MainPage::Difficulty(s), _) => page.set(MainPage::Difficulty(moved(s, 5, p))),
            }
            None
        },
        |fb, _| match page.get() {
            MainPage::Main(s) => m.draw(fb, b"", &[Line::Option(b"New Game"), Line::Option(b"Multiplayer"), Line::Option(b"Options"), Line::Option(b"High Scores"), Line::Option(b"Quit")], s, true),
            MainPage::Difficulty(s) => {
                let lines: Vec<Line> = names.iter().map(|n| Line::Option(n.as_bytes())).collect();
                m.draw(fb, b"Difficulty Level", &lines, s, true)
            }
        },
    );
    end_backdrop(cx);
    release_keys(cx.freq);
    r
}

// ------------------------------------------------------------------ high scores

/// "123,456".
fn group_digits(n: i32) -> String {
    let d = format!("{}", n.abs());
    let mut s = String::with_capacity(d.len() + 4);
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            s.push(',');
        }
        s.push(c);
    }
    if n < 0 { format!("-{}", s) } else { s }
}

/// Descent's high-score page over the menu backdrop; `highlight`: the row just added.
/// Enter or Esc returns.
pub(crate) fn scores_view(cx: &mut Ctx, s: &Scores, highlight: Option<usize>) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu_with_backdrop(cx, &fonts, "scores.pcx");
    let rows: Vec<[String; 5]> = s
        .entries
        .iter()
        .map(|e| {
            if e.score == 0 && e.name.is_empty() {
                [String::new(), String::new(), String::new(), String::new(), String::new()]
            } else {
                [e.name.clone(), group_digits(e.score), String::from(DIFFICULTY_NAMES[usize::from(e.diff_level.min(4))]), e.levels_text(), e.time_text()]
            }
        })
        .collect();
    let saying = if s.entries[0].name.is_empty() { String::new() } else { format!("\"{}\"  - {}", s.saying, s.entries[0].name) };
    modal(cx, "SCORES.BMP", (), |p| matches!(p, Press::Enter | Press::Esc).then_some(()), |fb, _| {
        let r: Vec<[&[u8]; 5]> = rows.iter().map(|r| [r[0].as_bytes(), r[1].as_bytes(), r[2].as_bytes(), r[3].as_bytes(), r[4].as_bytes()]).collect();
        m.draw_scores(fb, b"High Scores", saying.as_bytes(), [b"Name", b"Score", b"Skill", b"Levels", b"Time"], &r, highlight.unwrap_or(usize::MAX), b"Press Enter to continue");
    });
    end_backdrop(cx);
    release_keys(cx.freq);
}

/// A one-line text box: letters, digits and spaces up to `max`, Backspace, Enter done
/// (Esc: done too). Automated runs answer `default`.
fn text_entry(cx: &mut Ctx, title: &[u8], prompt: &[u8], max: usize, default: &str, shot: &str) -> String {
    let typeable: Vec<u8> = (b'0'..=b'9').chain(b'A'..=b'Z').chain([0x20, 0x08]).collect();
    text_input(cx, title, prompt, max, default, shot, &typeable, false).unwrap_or_else(|| String::from(default))
}

/// What a multiplayer text box takes (`net_text`, and the in-game chat line): shared
/// with the DOS build.
pub(crate) use ascent_netgame::typing::Typing;

/// A multiplayer text box: `prompt`, the line being typed (starting as `initial`), then
/// the `hint` lines (dim). `poll` runs once a frame (the proxy's keepalive) and may end
/// the box with `Err(r)`. Enter answers `Ok(Some(text))`, Esc `Ok(None)`. Automated
/// runs save `shot` and answer `Ok(Some(initial))`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn net_text<R>(cx: &mut Ctx, title: &str, prompt: &str, hint: &[String], initial: &str, max: usize, typing: Typing, shot: &str, mut poll: impl FnMut() -> Option<R>) -> Result<Option<String>, R> {
    let Some(fonts) = MenuFonts::load(cx.data) else { return Ok(None) };
    let m = menu(cx, &fonts);
    let keys = typing.keys();
    let text = core::cell::RefCell::new(String::from(initial));
    let held = core::cell::RefCell::new(core::array::from_fn::<bool, 256, _>(|k| fly::key(k as i32)));
    let r = modal(
        cx,
        shot,
        Ok(Some(String::from(initial))),
        |p| {
            match p {
                Press::Esc => return Some(Ok(None)),
                Press::Enter => return Some(Ok(Some(text.borrow().clone()))),
                Press::Frame => {
                    if let Some(r) = poll() {
                        return Some(Err(r));
                    }
                    let mut held = held.borrow_mut();
                    let shift = fly::key(0x10);
                    for &vk in &keys {
                        let down = fly::key(i32::from(vk));
                        let fresh = down && !held[usize::from(vk)];
                        held[usize::from(vk)] = down;
                        if fresh {
                            let mut t = text.borrow_mut();
                            if vk == 0x08 {
                                t.pop();
                            } else if t.len() < max {
                                t.push(Typing::char_of(vk, shift));
                            }
                        }
                    }
                }
                _ => {}
            }
            None
        },
        |fb, ms| {
            let cursor = if ms / 250 % 2 == 0 { "_" } else { " " };
            let line = format!("{}{}", text.borrow(), cursor);
            let mut ls: Vec<Line> = Vec::with_capacity(hint.len() + 4);
            ls.push(Line::Centred(prompt.as_bytes()));
            ls.push(Line::Gap);
            ls.push(Line::Text(line.as_bytes()));
            if !hint.is_empty() {
                ls.push(Line::Gap);
                ls.extend(hint.iter().map(|h| Line::Dim(h.as_bytes())));
            }
            m.draw(fb, title.as_bytes(), &ls, usize::MAX, true)
        },
    );
    release_keys(cx.freq);
    r
}

/// `farmerjoe`'s `newmenu_do(NULL, TXT_WARP_TO_LEVEL, 1, &m)`: an input line of up to
/// 9 digits; Esc cancels (`None`).
pub(crate) fn warp_prompt(cx: &mut Ctx) -> Option<String> {
    let typeable: Vec<u8> = (b'0'..=b'9').chain([0x08]).collect();
    let t = text_input(cx, b"", b"Warp to which level?", 9, "", "WARP.BMP", &typeable, true);
    release_keys(cx.freq);
    t
}

/// A one-line input box: keys from `typeable` (VK codes; 0x08 deletes), Enter
/// answers; Esc answers too, or cancels (`None`) with `esc_cancels`.
fn text_input(cx: &mut Ctx, title: &[u8], prompt: &[u8], max: usize, default: &str, shot: &str, typeable: &[u8], esc_cancels: bool) -> Option<String> {
    let Some(fonts) = MenuFonts::load(cx.data) else { return Some(String::from(default)) };
    let m = menu(cx, &fonts);
    let text = core::cell::RefCell::new(String::new());
    let held = core::cell::RefCell::new(core::array::from_fn::<bool, 256, _>(|k| fly::key(k as i32)));
    modal(
        cx,
        shot,
        Some(String::from(default)),
        |p| {
            match p {
                Press::Esc if esc_cancels => return Some(None),
                Press::Enter | Press::Esc => return Some(Some(text.borrow().clone())),
                Press::Frame => {
                    let mut held = held.borrow_mut();
                    for &vk in typeable {
                        let down = fly::key(i32::from(vk));
                        let fresh = down && !held[usize::from(vk)];
                        held[usize::from(vk)] = down;
                        if fresh {
                            let mut t = text.borrow_mut();
                            if vk == 0x08 {
                                t.pop();
                            } else if t.len() < max {
                                t.push(vk as char);
                            }
                        }
                    }
                }
                _ => {}
            }
            None
        },
        |fb, ms| {
            let cursor = if ms / 250 % 2 == 0 { "_" } else { " " };
            let line = format!("{}{}", text.borrow(), cursor);
            m.draw(fb, title, &[Line::Centred(prompt), Line::Gap, Line::Text(line.as_bytes())], usize::MAX, true)
        },
    )
}

/// `scores_maybe_add_player`: a game that made the table asks for a name (and, in first
/// place, the saying), goes into DESCENT.HI and is shown highlighted; one that did not
/// just shows the table, unless the game was aborted. Automated runs show the pages but
/// write nothing.
pub(crate) fn scores_maybe_add(cx: &mut Ctx, stats: &GameStats, score: i32, difficulty: u8, abort: bool) {
    let mut s = scores::load();
    match s.position(score) {
        None => {
            if !abort {
                scores_view(cx, &s, None);
            }
        }
        Some(pos) => {
            let prompt = format!("You placed {}!  Your name:", scores::placement(pos));
            let name = text_entry(cx, b"High Score", prompt.as_bytes(), NAME_LEN, "PILOT", "HINAME.BMP");
            let name = name.trim();
            let name = if name.is_empty() { "PILOT" } else { name };
            if pos == 0 {
                let say = text_entry(cx, b"High Score", b"Your cool saying:", SAYING_LEN, "", "HISAY.BMP");
                let say = say.trim();
                s.saying = String::from(if say.is_empty() { "No Comment" } else { say });
            }
            s.insert(pos, stats.entry(name, score, difficulty));
            if cx.automated {
                log!("  high score: {} placed {} with {} (not written: automated run)", name, scores::placement(pos), score);
            } else {
                let ok = scores::save(&s);
                log!("  high score: {} placed {} with {}; {} {}", name, scores::placement(pos), score, scores::FILE_NAME, if ok { "written" } else { "NOT written" });
            }
            scores_view(cx, &s, Some(pos));
        }
    }
}

// ------------------------------------------------------------------ in-game boxes

/// The end-of-level score box (`DoEndLevelScoreGlitz`): `title` ("Level 3 Complete"),
/// `subtitle` ("Nirvana destroyed"), the bonus rows. Waits for a key, with the
/// end-of-level song.
pub(crate) fn score_screen(cx: &mut Ctx, title: &str, subtitle: &str, rows: &[String]) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu(cx, &fonts);
    if let Some(a) = cx.audio {
        a.music_song(SongId::EndLevel);
    }
    let mut lines: Vec<Line> = Vec::with_capacity(rows.len() + 2);
    lines.push(Line::Dim(subtitle.as_bytes()));
    lines.push(Line::Gap);
    lines.extend(rows.iter().map(|r| Line::Text(r.as_bytes())));
    modal(cx, "SCORE.BMP", (), |p| matches!(p, Press::Enter | Press::Esc).then_some(()), |fb, _| m.draw(fb, title.as_bytes(), &lines, usize::MAX, true));
    release_keys(cx.freq);
}

/// The startup hardware screen: what the game found and chose (display driver, 3D
/// device, mode, audio), so a stream or a photo shows which renderer ran. Any key.
pub(crate) fn hardware_info(cx: &mut Ctx, lines: &[String]) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu(cx, &fonts);
    let mut ls: Vec<Line> = Vec::with_capacity(lines.len() + 2);
    ls.extend(lines.iter().map(|l| if l.is_empty() { Line::Gap } else { Line::Dim(l.as_bytes()) }));
    ls.push(Line::Gap);
    ls.push(Line::Centred(b"Press any key"));
    // Any key: every virtual key, edge-detected (one held at start must be let go first).
    let mut prev: [bool; 256] = core::array::from_fn(|vk| (8..0xFF).contains(&vk) && fly::key(vk as i32));
    modal(
        cx,
        "HARDWARE.BMP",
        (),
        |p| {
            let mut hit = matches!(p, Press::Enter | Press::Esc);
            if p == Press::Frame {
                for vk in 8..0xFF {
                    let down = fly::key(vk as i32);
                    hit |= down && !prev[vk];
                    prev[vk] = down;
                }
            }
            hit.then_some(())
        },
        |fb, _| m.draw(fb, b"Hardware", &ls, usize::MAX, true),
    );
    release_keys(cx.freq);
}

/// A key on a multiplayer page (`net_page`); Up and Down move the selection there.
pub(crate) use ascent_netgame::menu::NetKey;

/// One multiplayer screen as it is drawn: `lines` (centred), the `items` to choose from
/// (`sel` highlighted), then `notes` (dim).
pub(crate) use ascent_netgame::lobby::Page as NetPage;

/// Runs a multiplayer screen: `poll` runs once a frame with `None` (talk to the proxy,
/// refresh the page) and with each key, and answers `Some` to leave. Automated runs draw
/// one frame (after one `poll`), save `shot` and answer `None`.
pub(crate) fn net_page<R>(cx: &mut Ctx, shot: &str, page: &mut NetPage, mut poll: impl FnMut(&mut NetPage, Option<NetKey>) -> Option<R>) -> Option<R> {
    let Some(fonts) = MenuFonts::load(cx.data) else { return None };
    let m = menu(cx, &fonts);
    let page = core::cell::RefCell::new(page);
    let r = modal(
        cx,
        shot,
        None,
        |p| {
            let mut pg = page.borrow_mut();
            let key = match p {
                Press::Up | Press::Down => {
                    if !pg.items.is_empty() {
                        pg.sel = moved(pg.sel.min(pg.items.len() - 1), pg.items.len(), p);
                    }
                    return None;
                }
                Press::Enter => Some(NetKey::Enter),
                Press::Esc => Some(NetKey::Esc),
                Press::Left => Some(NetKey::Left),
                Press::Right => Some(NetKey::Right),
                Press::Frame => None,
                Press::Yes | Press::No => return None,
            };
            let r = poll(&mut pg, key);
            if !pg.items.is_empty() {
                pg.sel = pg.sel.min(pg.items.len() - 1);
            }
            r.map(Some)
        },
        |fb, _| {
            let pg = page.borrow();
            let mut ls: Vec<Line> = Vec::with_capacity(pg.lines.len() + pg.items.len() + pg.notes.len() + 2);
            ls.extend(pg.lines.iter().map(|l| if l.is_empty() { Line::Gap } else { Line::Centred(l.as_bytes()) }));
            if !pg.lines.is_empty() && !pg.items.is_empty() {
                ls.push(Line::Gap);
            }
            ls.extend(pg.items.iter().map(|l| Line::Option(l.as_bytes())));
            if !pg.notes.is_empty() {
                ls.push(Line::Gap);
                ls.extend(pg.notes.iter().map(|l| Line::Dim(l.as_bytes())));
            }
            m.draw(fb, pg.title.as_bytes(), &ls, pg.sel, true)
        },
    );
    release_keys(cx.freq);
    r
}

/// "Game Over" with an Ok item.
pub(crate) fn game_over(cx: &mut Ctx) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu(cx, &fonts);
    if let Some(a) = cx.audio {
        a.stop_music();
    }
    modal(cx, "GAMEOVER.BMP", (), |p| matches!(p, Press::Enter | Press::Esc).then_some(()), |fb, _| m.draw(fb, b"Game Over", &[Line::Gap, Line::Option(b"Ok")], 0, true));
    release_keys(cx.freq);
}

pub(crate) enum PauseChoice {
    Resume,
    Options,
    /// Back to the main menu.
    Abort,
    /// Leave the program.
    Quit,
}

#[derive(Clone, Copy)]
enum PausePage {
    Menu(usize),
    /// "Are you sure?" for Abort (false) or Quit (true), with the selected answer.
    Confirm(bool, usize),
}

/// The Esc menu: Resume / Options / Abort Game / Quit, each of the last two confirmed.
pub(crate) fn pause_menu(cx: &mut Ctx, cfg: &mut Config) -> PauseChoice {
    let mut sel = 0;
    loop {
        match pause_menu_page(cx, sel) {
            PauseChoice::Options => {
                options_menu(cx, cfg);
                sel = 1;
            }
            r => return r,
        }
    }
}

fn pause_menu_page(cx: &mut Ctx, sel: usize) -> PauseChoice {
    let Some(fonts) = MenuFonts::load(cx.data) else { return PauseChoice::Resume };
    let m = menu(cx, &fonts);
    let page = core::cell::Cell::new(PausePage::Menu(sel));
    let r = modal(
        cx,
        "PAUSE.BMP",
        PauseChoice::Resume,
        |p| {
            match (page.get(), p) {
                (PausePage::Menu(_), Press::Esc) => return Some(PauseChoice::Resume),
                (PausePage::Menu(0), Press::Enter) => return Some(PauseChoice::Resume),
                (PausePage::Menu(1), Press::Enter) => return Some(PauseChoice::Options),
                (PausePage::Menu(s), Press::Enter) => page.set(PausePage::Confirm(s == 3, 1)),
                (PausePage::Menu(s), _) => page.set(PausePage::Menu(moved(s, 4, p))),
                (PausePage::Confirm(q, _), Press::Yes) | (PausePage::Confirm(q, 0), Press::Enter) => {
                    return Some(if q { PauseChoice::Quit } else { PauseChoice::Abort });
                }
                (PausePage::Confirm(_, _), Press::Esc | Press::No | Press::Enter) => page.set(PausePage::Menu(0)),
                (PausePage::Confirm(q, s), _) => page.set(PausePage::Confirm(q, moved(s, 2, p))),
            }
            None
        },
        |fb, _| match page.get() {
            PausePage::Menu(s) => m.draw(fb, b"", &[Line::Option(b"Resume Game"), Line::Option(b"Options"), Line::Option(b"Abort Game"), Line::Option(b"Quit to Windows")], s, true),
            PausePage::Confirm(q, s) => {
                let q: &[u8] = if q { b"Quit to Windows?" } else { b"Abort the game?" };
                m.draw(fb, b"", &[Line::Centred(q), Line::Gap, Line::Option(b"Yes"), Line::Option(b"No")], s, true)
            }
        },
    );
    release_keys(cx.freq);
    r
}

// ------------------------------------------------------------------ options

/// The key pages: flight controls, then weapons.
const KEY_GROUPS: [(&str, &[Action]); 2] = [
    (
        "Flight Keys",
        &[
            Action::Forward,
            Action::Reverse,
            Action::SlideLeft,
            Action::SlideRight,
            Action::SlideUp,
            Action::SlideDown,
            Action::PitchUp,
            Action::PitchDown,
            Action::TurnLeft,
            Action::TurnRight,
            Action::BankLeft,
            Action::BankRight,
            Action::Fast,
        ],
    ),
    ("Weapon Keys", &[Action::FirePrimary, Action::FireSecondary, Action::Flare, Action::Bomb]),
];

/// "fire primary" for the menus.
fn action_label(a: Option<Action>) -> String {
    match a {
        None => String::from("none"),
        Some(a) => a.name().replace('_', " "),
    }
}

/// "W, NUM8" (or "none").
fn keys_label(c: &Controls, a: Action) -> String {
    let names: Vec<String> = c.keys_of(a).iter().filter_map(|&k| config::key_name(k)).collect();
    if names.is_empty() { String::from("none") } else { names.join(", ") }
}

/// `label` padded to `width` columns, then `value`: a two-column menu row.
fn row(label: &str, value: &str, width: usize) -> String {
    let mut s = String::with_capacity(width + value.len() + 2);
    s.push_str(label);
    while s.len() < width {
        s.push(' ');
    }
    s.push_str(value);
    s
}

#[derive(Clone, Copy)]
enum OptPage {
    Main(usize),
    /// A key group page and its selected row.
    Keys(usize, usize),
    /// Waiting for a key for `KEY_GROUPS[g].1[i]`.
    Bind(usize, usize),
}

/// The resolutions the Options menu offers, the same list `play` tries (the backend drops
/// the ones a card refuses, the NV1 HAL the two small ones, and falls through to the next).
const RES_MODES: [(u32, u32); 4] = [(640, 480), (640, 400), (320, 240), (320, 200)];

/// The options menu (Descent's "Options" / "Customize keyboard"): the resolution (saved
/// to the config, used from the next start: the mode is set once at startup), invert
/// pitch, the mouse and its buttons, and the key bindings, each row changed with Enter or
/// Left/Right; on a key page Enter waits for the new key (Backspace unbinds, Esc keeps the
/// old one). The config is written back to ASCENT.CFG when anything changed. Returns
/// whether it did.
pub(crate) fn options_menu(cx: &mut Ctx, cfg: &mut Config) -> bool {
    options_menu_from(cx, cfg, OptPage::Main(0), "OPTIONS.BMP")
}

fn options_menu_from(cx: &mut Ctx, cfg: &mut Config, start: OptPage, shot: &str) -> bool {
    let Some(fonts) = MenuFonts::load(cx.data) else { return false };
    let m = menu(cx, &fonts);
    let before = cfg.clone();
    let cfg = core::cell::RefCell::new(cfg);
    let page = core::cell::Cell::new(start);
    // Keys held when the bind page opened do not count (the Enter that opened it).
    let held = core::cell::RefCell::new([false; 256]);
    let bindable: Vec<u8> = (1..=255u8).filter(|&k| config::key_name(k).is_some()).collect();
    const MAIN_ROWS: usize = 10;
    let running = (cx.be.width, cx.be.height);
    let turn = |v: Option<Action>, dir: i32| -> Option<Action> {
        // None, then every action, round and round.
        let n = Action::ALL.len() as i32 + 1;
        let i = v.map_or(0, |a| Action::ALL.iter().position(|&x| x == a).unwrap_or(0) as i32 + 1);
        let j = (i + dir).rem_euclid(n);
        if j == 0 { None } else { Some(Action::ALL[(j - 1) as usize]) }
    };
    modal(
        cx,
        shot,
        (),
        |p| {
            let dir = match p {
                Press::Left => -1,
                Press::Right | Press::Enter => 1,
                _ => 0,
            };
            match (page.get(), p) {
                (OptPage::Main(_), Press::Esc) => return Some(()),
                (OptPage::Main(s), Press::Enter | Press::Left | Press::Right) => {
                    let mut c = cfg.borrow_mut();
                    let k = &mut c.controls;
                    match s {
                        0 => {
                            // A resolution not in the list (/res: or a hand-edited config)
                            // steps to the first entry.
                            let n = RES_MODES.len() as i32;
                            let i = RES_MODES.iter().position(|&m| m == (c.width, c.height)).map_or(if dir > 0 { -1 } else { 0 }, |i| i as i32);
                            (c.width, c.height) = RES_MODES[(i + dir).rem_euclid(n) as usize];
                        }
                        1 => c.invert_pitch = !c.invert_pitch,
                        2 => k.mouse = !k.mouse,
                        3 => k.mouse_sensitivity = (i32::from(k.mouse_sensitivity) + dir - 1).rem_euclid(16) as u8 + 1,
                        4..=6 => k.mouse_buttons[s - 4] = turn(k.mouse_buttons[s - 4], dir),
                        7 | 8 if p == Press::Enter => page.set(OptPage::Keys(s - 7, 0)),
                        9 if p == Press::Enter => return Some(()),
                        _ => {}
                    }
                }
                (OptPage::Main(s), _) => page.set(OptPage::Main(moved(s, MAIN_ROWS, p))),
                (OptPage::Keys(_, _), Press::Esc) => page.set(OptPage::Main(7)),
                (OptPage::Keys(g, s), Press::Enter) => {
                    if s == KEY_GROUPS[g].1.len() {
                        page.set(OptPage::Main(7 + g));
                    } else {
                        *held.borrow_mut() = core::array::from_fn(|k| fly::key(k as i32));
                        page.set(OptPage::Bind(g, s));
                    }
                }
                (OptPage::Keys(g, s), _) => page.set(OptPage::Keys(g, moved(s, KEY_GROUPS[g].1.len() + 1, p))),
                (OptPage::Bind(g, s), Press::Esc) => page.set(OptPage::Keys(g, s)),
                (OptPage::Bind(g, s), Press::Frame) => {
                    let a = KEY_GROUPS[g].1[s];
                    let i = Action::ALL.iter().position(|&x| x == a).unwrap_or(0);
                    let mut held = held.borrow_mut();
                    for &vk in &bindable {
                        let down = fly::key(i32::from(vk));
                        let fresh = down && !held[usize::from(vk)];
                        held[usize::from(vk)] = down;
                        if fresh {
                            let keys = &mut cfg.borrow_mut().controls.keys[i];
                            *keys = if vk == 0x08 { [0, 0] } else { [vk, if keys[0] == vk { keys[1] } else { keys[0] }] };
                            page.set(OptPage::Keys(g, s));
                            break;
                        }
                    }
                }
                (OptPage::Bind(_, _), _) => {}
            }
            None
        },
        |fb, _| {
            let c = cfg.borrow();
            match page.get() {
                OptPage::Main(s) => {
                    let k = &c.controls;
                    let on = |b: bool| if b { "On" } else { "Off" };
                    let rows = [
                        row("Resolution", &format!("{}x{}", c.width, c.height), 20),
                        row("Invert pitch", on(c.invert_pitch), 20),
                        row("Mouse", on(k.mouse), 20),
                        row("Mouse sensitivity", &format!("{}", k.mouse_sensitivity), 20),
                        row("Left button", &action_label(k.mouse_buttons[0]), 20),
                        row("Right button", &action_label(k.mouse_buttons[1]), 20),
                        row("Middle button", &action_label(k.mouse_buttons[2]), 20),
                        String::from("Flight keys..."),
                        String::from("Weapon keys..."),
                        String::from("Done"),
                    ];
                    let mut lines: Vec<Line> = rows.iter().map(|r| Line::Option(r.as_bytes())).collect();
                    if (c.width, c.height) != running {
                        lines.push(Line::Gap);
                        lines.push(Line::Dim(b"Resolution: restart Ascent to apply"));
                    }
                    m.draw(fb, b"Options", &lines, s, true)
                }
                OptPage::Keys(g, s) => {
                    let (title, acts) = KEY_GROUPS[g];
                    let mut rows: Vec<String> = acts.iter().map(|&a| row(&action_label(Some(a)), &keys_label(&c.controls, a), 16)).collect();
                    rows.push(String::from("Done"));
                    let mut lines: Vec<Line> = rows.iter().map(|r| Line::Option(r.as_bytes())).collect();
                    lines.push(Line::Gap);
                    lines.push(Line::Dim(b"Enter: change   Esc: back"));
                    m.draw(fb, title.as_bytes(), &lines, s, true)
                }
                OptPage::Bind(g, s) => {
                    let a = KEY_GROUPS[g].1[s];
                    let what = format!("Press a key for {}", action_label(Some(a)));
                    let now = format!("now {}", keys_label(&c.controls, a));
                    m.draw(fb, b"", &[Line::Centred(what.as_bytes()), Line::Dim(now.as_bytes()), Line::Gap, Line::Dim(b"Backspace: none   Esc: keep")], usize::MAX, true)
                }
            }
        },
    );
    release_keys(cx.freq);
    let cfg = cfg.into_inner();
    let changed = *cfg != before;
    if changed {
        let saved = config::save(cfg);
        log!("  options changed: ASCENT.CFG {}", if saved { "written" } else { "NOT written" });
    }
    changed
}
