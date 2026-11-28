//! Descent's automap (Tab, `automap.c`): the visited mine as a wireframe orbited around
//! the ship, over `map.pcx`. A modal loop in the style of `screens::modal`: pump the
//! window, read the flight controls, turn the map, draw, present. The game is paused
//! while it is up (single player). Tab or Esc closes it; as in Descent a Tab held for
//! more than a quarter second closes the map when it is released, a tap leaves it
//! open until the next Tab. `-` / `=` show fewer / more segments around the ship, the
//! fire key resets the view.
//!
//! The drawing is `ascent_render::automap`; this file only knows Windows and `Game`.
//!
//! Automated runs draw one frame, save it as `AUTOMAP.BMP` and return.

use crate::fly;
use crate::screens::Ctx;
use crate::win32::*;
use alloc::vec::Vec;
use ascent_engine::tables::wclip_flags;
use ascent_engine::{Game, Input};
use ascent_formats::fnt::Font;
use ascent_formats::gamedata::obj_type;
use ascent_formats::pcx;
use ascent_render::automap::{self as am, AutoWall, AutomapEdges, AutomapView, Colors, Layout, Marker, Page, PageText, Scratch, Ship};
use ascent_render::hud::{Fb16, PixelFormat};
use core::ptr::null_mut;

const VK_TAB: i32 = 0x09;
const VK_MINUS: i32 = 0xBD;
const VK_EQUAL: i32 = 0xBB;
/// Descent's `LEAVE_TIME` (0x4000 fix seconds): a Tab held longer than this closes the
/// map when released.
const LEAVE_TIME_MS: i64 = 250;

/// Descent's `POW_KEY_BLUE/RED/GOLD` powerup ids.
const POW_KEY_BLUE: u8 = 4;
const POW_KEY_RED: u8 = 5;
const POW_KEY_GOLD: u8 = 6;

/// Shows the automap for `g` until Tab or Esc. `title` is the level line ("Level 3:
/// Nirvana"); `input` reads the flight controls (`player_input`): the rotation turns
/// the map, sideways/up thrust slides it, forward thrust zooms, fire resets.
pub(crate) fn show(cx: &mut Ctx, g: &Game, title: &str, input: &mut dyn FnMut() -> Input) {
    let (w, h) = (cx.be.width as usize, cx.be.height as usize);
    let fmt = if cx.be.bpp == 8 { PixelFormat::INDEXED8 } else { cx.fmt };
    if cx.be.bpp == 8 {
        // The screen may be mid-flash: the page is drawn in the game palette.
        cx.be.set_screen_palette(cx.game_pal);
    }
    let player = *g.player_object();

    // The edge list, once: the visited segments, their walls and doors.
    let wall = |seg: usize, side: usize| {
        g.walls.wall_at(seg, side).map(|wi| {
            let w = &g.walls.walls[wi];
            let hidden = usize::try_from(w.clip).ok().and_then(|c| g.tables.wall_anims.get(c)).and_then(|a| a.as_ref()).is_some_and(|a| a.flags & wclip_flags::HIDDEN != 0);
            AutoWall { kind: w.kind, keys: w.keys, hidden }
        })
    };
    let visited = |s: usize| g.visited(s);
    let t0 = fly::qpc();
    let mut edges = AutomapEdges::build(&g.mine, &g.matcens.special, usize::from(g.start.2), usize::from(player.segment), &visited, &wall);
    let nvisited = (0..g.mine.segs.len()).filter(|&s| g.visited(s)).count();
    log!("  automap: {} edges from {} of {} segments, depth {}, built in {} ms", edges.edges.len(), nvisited, g.mine.segs.len(), edges.max_depth, (fly::qpc() - t0) * 1000 / cx.freq.max(1));

    let colors = Colors::new(fmt, cx.game_pal);
    let layout = Layout::new(w, h);
    let map_img = cx.data.hog.get("map.pcx").and_then(|d| pcx::parse(d).ok());
    let page = Page::new(map_img.as_ref(), w, h, fmt);
    let font = |n: &str| cx.data.hog.get(n).and_then(|d| Font::parse(d).ok());
    let (big, small) = (font("font1-1.fnt"), font("font3-1.fnt"));
    let text = small.as_ref().map(|s| PageText::new(big.as_ref(), s, w, h, fmt, cx.game_pal));
    let mut scratch = Scratch::new(&g.mine, &edges);

    // Hostages, and the keys lying in segments the player has seen.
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

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let entry = fly::qpc();
    let mut last = entry;
    // Tab is normally still down from the press that opened the map.
    let mut tab_prev = fly::key(VK_TAB);
    let mut held_since_entry = tab_prev;
    let (mut minus_prev, mut equal_prev) = (fly::key(VK_MINUS), fly::key(VK_EQUAL));
    let mut shot_done = false;
    loop {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
            if fly::QUIT {
                fly::QUIT = false;
                break;
            }
            if !fly::ACTIVE {
                Sleep(50);
                last = fly::qpc();
                continue;
            }
        }
        let now = fly::qpc();
        let dt = ((now - last) as f32 / cx.freq.max(1) as f32).min(0.1);
        last = now;

        let tab = fly::key(VK_TAB);
        if tab && !tab_prev {
            break;
        }
        if held_since_entry && !tab {
            held_since_entry = false;
            if (now - entry) * 1000 / cx.freq.max(1) > LEAVE_TIME_MS {
                break;
            }
        }
        tab_prev = tab;
        let minus = fly::key(VK_MINUS);
        if minus && !minus_prev && edges.limit > 1 {
            edges.set_limit(edges.limit - 1);
        }
        minus_prev = minus;
        let equal = fly::key(VK_EQUAL);
        if equal && !equal_prev && edges.limit < edges.max_depth {
            edges.set_limit(edges.limit + 1);
        }
        equal_prev = equal;

        let inp = input();
        if inp.fire_primary {
            view.reset(player.pos);
        }
        view.control(player.pos, &player.orient, inp.rotate, inp.thrust, dt);

        if cx.be.begin_frame() {
            cx.be.end_scene();
            if let Some((p, pitch, bpp)) = cx.be.lock_back() {
                if bpp == 16 || bpp == 8 {
                    let fmt = if bpp == 8 { PixelFormat::INDEXED8 } else { cx.fmt };
                    let mut fb = unsafe { Fb16::from_raw(p, w, h, pitch, fmt) };
                    page.clear(&mut fb);
                    am::draw(&mut fb, layout.map, &g.mine, &edges, &view.camera(&player.orient), &colors, &mut scratch, &ship, &markers);
                    if let Some(t) = &text {
                        t.draw(&mut fb, &layout, &colors, title.as_bytes(), &time);
                    }
                }
                cx.be.unlock_back(p);
            }
            if cx.automated && !shot_done {
                shot_done = true;
                fly::save_shot(cx.be, cx.dir, "AUTOMAP.BMP");
            }
            cx.be.present();
        } else {
            unsafe { Sleep(20) };
        }
        if cx.automated && shot_done {
            break;
        }
        unsafe { Sleep(15) };
    }
}
