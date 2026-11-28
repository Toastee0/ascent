//! The screens around the levels, ported from the Win95 build's `screens.rs` and its
//! briefing loop (`play::briefing_text`): the hardware screen, the main menu and the
//! difficulty page, Options (resolution, invert pitch, the mouse and its buttons, the key
//! pages, plus the DOS joystick calibration), high scores with name entry, the end-of-level
//! score box, Game Over, the Esc menu, the `farmerjoe` warp prompt, the briefings and the
//! ending. The drawing is `ascent_render::screens` / `briefing` (the same as Win95) into
//! `screen::Screen`'s 640x480 frame; keys are VK codes read from the IRQ1 table
//! (`vk::key`). Differences from Win95: "Quit to DOS". The Multiplayer item opens `netmenu.rs`.
//!
//! Automated runs (`/SECS:`) never wait: each screen draws one frame, saves it as a BMP
//! next to the EXE and returns its default answer, as on Win95.

use crate::cfg::{self, Action, Config, Controls};
use crate::game::Data;
use crate::screen::Screen;
use crate::scores::{self, GameStats, Scores, NAME_LEN, SAYING_LEN};
use crate::sound::Audio;
use crate::{ticks, vk};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use ascent_audio::SongId;
use ascent_formats::fnt::Font;
use ascent_formats::pcx;
use ascent_render::hud::{Fb16, PixelFormat};
use ascent_render::screens::{Fonts, Line, Menu, DIFFICULTY_NAMES};

pub struct Ctx<'a> {
    pub scr: &'a mut Screen,
    pub data: &'a Data,
    pub audio: Option<&'a mut Audio>,
    pub automated: bool,
    pub game_pal: &'a [[u8; 3]; 256],
}

impl Ctx<'_> {
    fn music(&mut self, id: SongId, keep: bool) {
        if let Some(a) = self.audio.as_deref_mut() {
            if keep {
                a.music_song_keep(id);
            } else {
                a.music_song(id);
            }
        }
    }
}

pub(crate) struct MenuFonts {
    title: Font,
    normal: Font,
    selected: Font,
    dim: Font,
}

impl MenuFonts {
    pub(crate) fn load(data: &Data) -> Option<Self> {
        let f = |n: &str| data.hog.get(n).and_then(|d| Font::parse(&d).ok());
        Some(Self { title: f("font2-3.fnt")?, normal: f("font2-1.fnt")?, selected: f("font2-2.fnt")?, dim: f("font3-1.fnt")? })
    }

    fn fonts(&self) -> Fonts<'_> {
        Fonts { title: &self.title, normal: &self.normal, selected: &self.selected, dim: &self.dim }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Press {
    Up,
    Down,
    Enter,
    Esc,
    Yes,
    No,
    Left,
    Right,
    Frame,
}

const KEYS: [(u8, Press); 9] = [
    (vk::VK_UP, Press::Up),
    (vk::VK_DOWN, Press::Down),
    (vk::VK_RETURN, Press::Enter),
    (vk::VK_SPACE, Press::Enter),
    (b'Y', Press::Yes),
    (b'N', Press::No),
    (vk::VK_LEFT, Press::Left),
    (vk::VK_RIGHT, Press::Right),
    (vk::VK_ESCAPE, Press::Esc),
];

struct Keys {
    prev: [bool; KEYS.len()],
}

impl Keys {
    fn new() -> Self {
        Self { prev: core::array::from_fn(|i| vk::key(KEYS[i].0)) }
    }

    fn pressed(&mut self, out: &mut Vec<Press>) {
        for (i, (k, p)) in KEYS.iter().enumerate() {
            let down = vk::key(*k);
            if down && !self.prev[i] {
                out.push(*p);
            }
            self.prev[i] = down;
        }
    }
}

/// Screenshot path for automated runs: next to the EXE.
fn shot_path(name: &str) -> String {
    format!("{}{}", crate::dos::exe_dir(), name)
}

/// Runs a screen until `step` answers; `draw` paints the frame, which goes to VRAM only
/// when it changed. Paced at ~50 frames a second.
pub(crate) fn modal<R>(cx: &mut Ctx, shot: &str, default: R, mut step: impl FnMut(Press) -> Option<R>, mut draw: impl FnMut(&mut Fb16, u32)) -> R {
    let mut keys = Keys::new();
    let mut presses: Vec<Press> = Vec::with_capacity(8);
    let t0 = ticks::now_us();
    loop {
        let tf = ticks::now_us();
        keys.pressed(&mut presses);
        presses.push(Press::Frame);
        for p in presses.drain(..) {
            if let Some(r) = step(p) {
                return r;
            }
        }
        {
            let mut fb = cx.scr.fb();
            draw(&mut fb, ((ticks::now_us() - t0) / 1000) as u32);
        }
        cx.scr.present(false);
        if let Some(a) = cx.audio.as_deref() {
            a.update();
        }
        if cx.automated {
            let ok = cx.scr.save_bmp(&shot_path(shot));
            println!("  screen {}: {}", shot, if ok { "saved" } else { "NOT saved" });
            return default;
        }
        while ticks::now_us() - tf < 20_000 {}
    }
}

/// Lets go of Enter/Space before the game gets the keyboard (Space fires missiles).
pub fn release_keys() {
    let until = ticks::now_us() + 1_000_000;
    while (vk::key(vk::VK_RETURN) || vk::key(vk::VK_SPACE)) && ticks::now_us() < until {}
}

pub(crate) fn menu(cx: &mut Ctx, fonts: &MenuFonts) -> Menu {
    Menu::new(&fonts.fonts(), cx.scr.w, cx.scr.h, Screen::format(), cx.game_pal)
}

pub(crate) fn moved(sel: usize, n: usize, p: Press) -> usize {
    match p {
        Press::Up => (sel + n - 1) % n,
        Press::Down => (sel + 1) % n,
        _ => sel,
    }
}

// ------------------------------------------------------------------ main menu

pub enum MainChoice {
    NewGame { difficulty: u8 },
    /// The Multiplayer menu (`netmenu.rs`).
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

/// The main menu over `menu.pcx` with the title song; Options and High Scores come back
/// here. Automated runs also save the Options, key and score pages.
pub fn main_menu(cx: &mut Ctx, difficulty: u8, cfg: &mut Config) -> MainChoice {
    if cx.automated {
        options_menu_from(cx, cfg, OptPage::Main(2), "OPTIONS.BMP");
        options_menu_from(cx, cfg, OptPage::Keys(0, 0), "KEYS.BMP");
        scores_view(cx, &scores::load(), None);
    }
    let mut sel = 0;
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

fn menu_with_backdrop(cx: &mut Ctx, fonts: &MenuFonts, name: &str) -> Menu {
    let mut m = menu(cx, fonts);
    match cx.data.hog.get(name).map(|d| pcx::parse(&d)) {
        Some(Ok(img)) => m.set_backdrop(&img, &fonts.fonts()),
        _ => println!("  menu: {} missing", name),
    }
    m
}

fn main_menu_page(cx: &mut Ctx, difficulty: u8, sel: usize) -> MainChoice {
    let Some(fonts) = MenuFonts::load(cx.data) else {
        println!("  menu: fonts missing");
        return MainChoice::NewGame { difficulty };
    };
    let m = menu_with_backdrop(cx, &fonts, "menu.pcx");
    cx.music(SongId::Title, true);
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
                (MainPage::Main(_), Press::Esc) => {}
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
    release_keys();
    r
}

// ------------------------------------------------------------------ high scores

fn group_digits(n: i32) -> String {
    let d = format!("{}", n.unsigned_abs());
    let mut s = String::with_capacity(d.len() + 4);
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            s.push(',');
        }
        s.push(c);
    }
    if n < 0 { format!("-{}", s) } else { s }
}

pub fn scores_view(cx: &mut Ctx, s: &Scores, highlight: Option<usize>) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu_with_backdrop(cx, &fonts, "scores.pcx");
    let rows: Vec<[String; 5]> = s
        .entries
        .iter()
        .map(|e| {
            if e.score == 0 && e.name.is_empty() {
                Default::default()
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
    release_keys();
}

fn text_entry(cx: &mut Ctx, title: &[u8], prompt: &[u8], max: usize, default: &str, shot: &str) -> String {
    let typeable: Vec<u8> = (b'0'..=b'9').chain(b'A'..=b'Z').chain([0x20, 0x08]).collect();
    text_input(cx, title, prompt, max, default, shot, &typeable, false).unwrap_or_else(|| String::from(default))
}

/// `farmerjoe`'s warp prompt: up to 9 digits; Esc cancels.
pub fn warp_prompt(cx: &mut Ctx) -> Option<String> {
    let typeable: Vec<u8> = (b'0'..=b'9').chain([0x08]).collect();
    let t = text_input(cx, b"", b"Warp to which level?", 9, "", "WARP.BMP", &typeable, true);
    release_keys();
    t
}

#[allow(clippy::too_many_arguments)]
fn text_input(cx: &mut Ctx, title: &[u8], prompt: &[u8], max: usize, default: &str, shot: &str, typeable: &[u8], esc_cancels: bool) -> Option<String> {
    let Some(fonts) = MenuFonts::load(cx.data) else { return Some(String::from(default)) };
    let m = menu(cx, &fonts);
    let text = core::cell::RefCell::new(String::new());
    let held = core::cell::RefCell::new(core::array::from_fn::<bool, 256, _>(|k| vk::key(k as u8)));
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
                    for &k in typeable {
                        let down = vk::key(k);
                        let fresh = down && !held[usize::from(k)];
                        held[usize::from(k)] = down;
                        if fresh {
                            let mut t = text.borrow_mut();
                            if k == 0x08 {
                                t.pop();
                            } else if t.len() < max {
                                t.push(k as char);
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

/// `scores_maybe_add_player`, as Win95: a placing game asks for a name (and the saying in
/// first place), goes into DESCENT.HI and is shown highlighted. Automated runs write nothing.
pub fn scores_maybe_add(cx: &mut Ctx, stats: &GameStats, score: i32, difficulty: u8, abort: bool) {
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
                println!("  high score: {} placed {} with {} (not written: automated run)", name, scores::placement(pos), score);
            } else {
                let ok = scores::save(&s);
                println!("  high score: {} placed {} with {}; {} {}", name, scores::placement(pos), score, scores::FILE_NAME, if ok { "written" } else { "NOT written" });
            }
            scores_view(cx, &s, Some(pos));
        }
    }
}

// ------------------------------------------------------------------ in-game boxes

pub fn score_screen(cx: &mut Ctx, title: &str, subtitle: &str, rows: &[String]) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu(cx, &fonts);
    cx.music(SongId::EndLevel, false);
    let mut lines: Vec<Line> = Vec::with_capacity(rows.len() + 2);
    lines.push(Line::Dim(subtitle.as_bytes()));
    lines.push(Line::Gap);
    lines.extend(rows.iter().map(|r| Line::Text(r.as_bytes())));
    modal(cx, "SCORE.BMP", (), |p| matches!(p, Press::Enter | Press::Esc).then_some(()), |fb, _| m.draw(fb, title.as_bytes(), &lines, usize::MAX, true));
    release_keys();
}

/// The startup hardware screen (what was found and chosen); any key.
pub fn hardware_info(cx: &mut Ctx, lines: &[String]) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu(cx, &fonts);
    let mut ls: Vec<Line> = Vec::with_capacity(lines.len() + 2);
    ls.extend(lines.iter().map(|l| if l.is_empty() { Line::Gap } else { Line::Dim(l.as_bytes()) }));
    ls.push(Line::Gap);
    ls.push(Line::Centred(b"Press any key"));
    let mut prev: [bool; 256] = core::array::from_fn(|k| (8..0xFF).contains(&k) && vk::key(k as u8));
    modal(
        cx,
        "HARDWARE.BMP",
        (),
        |p| {
            let mut hit = matches!(p, Press::Enter | Press::Esc);
            if p == Press::Frame {
                for k in 8..0xFF {
                    let down = vk::key(k as u8);
                    hit |= down && !prev[k];
                    prev[k] = down;
                }
            }
            hit.then_some(())
        },
        |fb, _| m.draw(fb, b"Hardware", &ls, usize::MAX, true),
    );
    release_keys();
}

pub fn game_over(cx: &mut Ctx) {
    let Some(fonts) = MenuFonts::load(cx.data) else { return };
    let m = menu(cx, &fonts);
    if let Some(a) = cx.audio.as_deref_mut() {
        a.stop_music();
    }
    modal(cx, "GAMEOVER.BMP", (), |p| matches!(p, Press::Enter | Press::Esc).then_some(()), |fb, _| m.draw(fb, b"Game Over", &[Line::Gap, Line::Option(b"Ok")], 0, true));
    release_keys();
}

pub enum PauseChoice {
    Resume,
    Options,
    Abort,
    Quit,
}

#[derive(Clone, Copy)]
enum PausePage {
    Menu(usize),
    Confirm(bool, usize),
}

/// The Esc menu: Resume / Options / Abort Game / Quit to DOS.
pub fn pause_menu(cx: &mut Ctx, cfg: &mut Config) -> PauseChoice {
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
            PausePage::Menu(s) => m.draw(fb, b"", &[Line::Option(b"Resume Game"), Line::Option(b"Options"), Line::Option(b"Abort Game"), Line::Option(b"Quit to DOS")], s, true),
            PausePage::Confirm(q, s) => {
                let q: &[u8] = if q { b"Quit to DOS?" } else { b"Abort the game?" };
                m.draw(fb, b"", &[Line::Centred(q), Line::Gap, Line::Option(b"Yes"), Line::Option(b"No")], s, true)
            }
        },
    );
    release_keys();
    r
}

// ------------------------------------------------------------------ options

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

fn action_label(a: Option<Action>) -> String {
    match a {
        None => String::from("none"),
        Some(a) => a.name().replace('_', " "),
    }
}

fn keys_label(c: &Controls, a: Action) -> String {
    let names: Vec<String> = c.keys_of(a).iter().filter_map(|&k| vk::key_name(k)).collect();
    if names.is_empty() { String::from("none") } else { names.join(", ") }
}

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
    Keys(usize, usize),
    Bind(usize, usize),
    /// Joystick calibration step 0 centre, 1 upper left, 2 lower right.
    Joy(usize),
}

/// The DOS build's modes (`screen::MODES`): 640x480, the traced 640x400, and 320x240
/// (derived, unverified on a real NV1).
const RES_MODES: [(u32, u32); 3] = crate::screen::MODES;

/// The Win95 Options menu plus "Calibrate joystick" (Descent's three steps). Written back
/// to ASCENT.CFG when anything changed.
pub fn options_menu(cx: &mut Ctx, cfg: &mut Config) -> bool {
    options_menu_from(cx, cfg, OptPage::Main(0), "OPTIONS.BMP")
}

fn options_menu_from(cx: &mut Ctx, cfg: &mut Config, start: OptPage, shot: &str) -> bool {
    let Some(fonts) = MenuFonts::load(cx.data) else { return false };
    let m = menu(cx, &fonts);
    let before = cfg.clone();
    let cfg = core::cell::RefCell::new(cfg);
    let page = core::cell::Cell::new(start);
    let held = core::cell::RefCell::new([false; 256]);
    let bindable: Vec<u8> = (1..=255u8).filter(|&k| vk::key_name(k).is_some()).collect();
    const MAIN_ROWS: usize = 11;
    let joy_raw = core::cell::RefCell::new([(0u32, 0u32); 3]);
    let joy_msg = core::cell::RefCell::new(String::new());
    let turn = |v: Option<Action>, dir: i32| -> Option<Action> {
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
                            let n = RES_MODES.len() as i32;
                            let i = RES_MODES.iter().position(|&m| m == (c.width, c.height)).map_or(if dir > 0 { -1 } else { 0 }, |i| i as i32);
                            (c.width, c.height) = RES_MODES[(i + dir).rem_euclid(n) as usize];
                        }
                        1 => c.invert_pitch = !c.invert_pitch,
                        2 => k.mouse = !k.mouse,
                        3 => k.mouse_sensitivity = (i32::from(k.mouse_sensitivity) + dir - 1).rem_euclid(16) as u8 + 1,
                        4..=6 => k.mouse_buttons[s - 4] = turn(k.mouse_buttons[s - 4], dir),
                        7 | 8 if p == Press::Enter => page.set(OptPage::Keys(s - 7, 0)),
                        9 if p == Press::Enter => {
                            joy_msg.borrow_mut().clear();
                            page.set(OptPage::Joy(0));
                        }
                        10 if p == Press::Enter => return Some(()),
                        _ => {}
                    }
                }
                (OptPage::Main(s), _) => page.set(OptPage::Main(moved(s, MAIN_ROWS, p))),
                (OptPage::Keys(_, _), Press::Esc) => page.set(OptPage::Main(7)),
                (OptPage::Keys(g, s), Press::Enter) => {
                    if s == KEY_GROUPS[g].1.len() {
                        page.set(OptPage::Main(7 + g));
                    } else {
                        *held.borrow_mut() = core::array::from_fn(|k| vk::key(k as u8));
                        page.set(OptPage::Bind(g, s));
                    }
                }
                (OptPage::Keys(g, s), _) => page.set(OptPage::Keys(g, moved(s, KEY_GROUPS[g].1.len() + 1, p))),
                (OptPage::Bind(g, s), Press::Esc) => page.set(OptPage::Keys(g, s)),
                (OptPage::Bind(g, s), Press::Frame) => {
                    let a = KEY_GROUPS[g].1[s];
                    let i = Action::ALL.iter().position(|&x| x == a).unwrap_or(0);
                    let mut held = held.borrow_mut();
                    for &k in &bindable {
                        let down = vk::key(k);
                        let fresh = down && !held[usize::from(k)];
                        held[usize::from(k)] = down;
                        if fresh {
                            let keys = &mut cfg.borrow_mut().controls.keys[i];
                            *keys = if k == 0x08 { [0, 0] } else { [k, if keys[0] == k { keys[1] } else { keys[0] }] };
                            page.set(OptPage::Keys(g, s));
                            break;
                        }
                    }
                }
                (OptPage::Bind(_, _), _) => {}
                (OptPage::Joy(_), Press::Esc) => page.set(OptPage::Main(9)),
                (OptPage::Joy(step), Press::Enter) => {
                    let r = crate::joy::read_raw();
                    match (r.axes[0], r.axes[1]) {
                        (Some(x), Some(y)) => {
                            joy_raw.borrow_mut()[step] = (x, y);
                            if step < 2 {
                                page.set(OptPage::Joy(step + 1));
                            } else {
                                let j = *joy_raw.borrow();
                                let cal = crate::joy::Cal { cx: j[0].0, cy: j[0].1, left: j[1].0, top: j[1].1, right: j[2].0, bottom: j[2].1 };
                                match crate::joy::Cal::parse(&cal.text()) {
                                    Some(c) => {
                                        cfg.borrow_mut().joy_cal = Some(c);
                                        page.set(OptPage::Main(9));
                                    }
                                    None => {
                                        *joy_msg.borrow_mut() = String::from("Those positions do not make a range: again");
                                        page.set(OptPage::Joy(0));
                                    }
                                }
                            }
                        }
                        _ => *joy_msg.borrow_mut() = String::from("No joystick on the game port"),
                    }
                }
                (OptPage::Joy(_), _) => {}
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
                        row("Calibrate joystick", if c.joy_cal.is_some() { "done" } else { "not yet" }, 20),
                        String::from("Done"),
                    ];
                    let mut lines: Vec<Line> = rows.iter().map(|r| Line::Option(r.as_bytes())).collect();
                    lines.push(Line::Gap);
                    lines.push(Line::Dim(b"Resolution: applied at the next start (640x400, 320x240 untested on a real NV1)"));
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
                OptPage::Joy(step) => {
                    let what: &[u8] = [b"Centre the stick, press Enter" as &[u8], b"Move it to the upper left, press Enter", b"Move it to the lower right, press Enter"][step];
                    let msg = joy_msg.borrow();
                    m.draw(fb, b"Calibrate Joystick", &[Line::Centred(what), Line::Gap, Line::Dim(msg.as_bytes()), Line::Dim(b"Esc: back")], usize::MAX, true)
                }
            }
        },
    );
    release_keys();
    let cfg = cfg.into_inner();
    let changed = *cfg != before;
    if changed {
        let saved = cfg::save(cfg);
        println!("  options changed: ASCENT.CFG {}", if saved { "written" } else { "NOT written" });
    }
    changed
}

// ------------------------------------------------------------------ briefings

/// Descent's briefing before a level (`levels`: [0, 1] at a new game: the story, then
/// level 1), or the ending (`txb_name` endreg.txb). Enter/Space types the page out or
/// turns it, Esc skips the rest. Automated runs save BRIEF1/2.BMP (END1/2.BMP).
pub fn briefing_text(cx: &mut Ctx, levels: &[i8], txb_name: &str, song: SongId) {
    use ascent_formats::{bbm, txb};
    use ascent_render::briefing::Briefing;
    let fmt: PixelFormat = Screen::format();
    let shareware = !cx.data.hog.has("endreg.txb");
    let table = if shareware { txb::SHAREWARE_SCREENS } else { txb::REGISTERED_SCREENS };
    let (Some(text), Some(font)) = (cx.data.hog.get(txb_name), cx.data.hog.get("font3-1.fnt").and_then(|f| Font::parse(&f).ok())) else {
        println!("  briefing: no {} or font3-1.fnt", txb_name);
        return;
    };
    let prefix = if txb_name == "briefing.txb" { "BRIEF" } else { "END" };
    let text = txb::decode_string(&text);
    let mut b = Briefing::new(table, levels, &text, &font, cx.scr.w, cx.scr.h, fmt);
    if b.pages.is_empty() {
        return;
    }
    println!("  briefing: levels {:?}, {} pages", levels, b.pages.len());
    cx.music(song, false);
    let t0 = ticks::now_us();
    let mut last = t0;
    let mut held = true;
    let mut picture = String::new();
    let mut shots = 0u32;
    while !b.is_done() {
        let tf = ticks::now_us();
        if vk::key(vk::VK_ESCAPE) {
            break;
        }
        let now = ticks::now_us();
        b.update(((now - last) / 1000) as u32);
        last = now;
        let down = vk::key(vk::VK_RETURN) || vk::key(vk::VK_SPACE);
        if down && !held {
            b.press();
        }
        held = down;
        if cx.automated {
            b.press();
        }
        if b.is_done() {
            break;
        }
        if let Some(name) = b.backdrop_name() {
            if !b.has_backdrop() {
                match cx.data.hog.get(name).map(|d| pcx::parse(&d)) {
                    Some(Ok(img)) => b.set_backdrop(name, &img, fmt),
                    _ => println!("  briefing: {} missing", name),
                }
            }
        }
        if let Some(p) = b.current().and_then(|p| p.picture.as_ref()).filter(|p| **p != picture).cloned() {
            if let Some(Ok(img)) = cx.data.hog.get(&format!("{p}.bbm")).map(|d| bbm::parse(&d)) {
                b.set_picture(&p, &img, fmt);
            }
            picture = p;
        }
        {
            let mut fb = cx.scr.fb();
            b.draw(&mut fb, ((now - t0) / 1000) as u32);
        }
        cx.scr.present(false);
        if let Some(a) = cx.audio.as_deref() {
            a.update();
        }
        if cx.automated && shots < 2 {
            shots += 1;
            let name = format!("{}{}.BMP", prefix, shots);
            let ok = cx.scr.save_bmp(&shot_path(&name));
            println!("  screen {}: {}", name, if ok { "saved" } else { "NOT saved" });
        }
        if cx.automated {
            b.press();
            if shots >= 2 {
                b.skip();
            }
        }
        while ticks::now_us() - tf < 20_000 {}
    }
    release_keys();
}
