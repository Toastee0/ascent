//! The Multiplayer menu on DOS: the shared menu (`ascent_netgame::menu`, the same
//! pages and steps as the Win95 build's) drawn with the DOS screens (`menus.rs`: Descent's
//! menu fonts into the NV1's frame, keys from the IRQ1 table), and the scripted steps of
//! automated runs (`/PLAY /NET /SECS:N`, `/MPHOST:`, `/MPJOIN:`, `/DIRECT:`).
//!
//! The first time it opens, the network comes up (`inet`: the packet driver, then the
//! address by hand or by DHCP); "Starting the network..." shows meanwhile. Without a
//! packet driver or an address it says so in plain words and goes back.

use crate::cfg::{self, Config};
use crate::dosnet;
use crate::menus::{self, Ctx, MenuFonts, Press};
use crate::vk;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ascent_netgame::game::NetGame;
use ascent_netgame::lobby::{NetOpts, Page, ScriptUi};
use ascent_netgame::menu::{MenuUi, NetKey};
use ascent_netgame::seat::Seat;
use ascent_netgame::typing::Typing;
use ascent_netgame::{ip, log};
use ascent_render::screens::Line;

/// The multiplayer options of the DOS command line (upper-cased by DOS: names and
/// passwords arrive in capitals; the hub compares passwords without case).
pub fn parse() -> NetOpts {
    NetOpts::parse(crate::dos::cmdline().split_whitespace())
}

/// The pilot's name: `/NAME:`, else "dos".
pub fn pilot(o: &NetOpts) -> String {
    o.pilot("dos")
}

/// One multiplayer page (`Page`): `lines` centred, the `items` (`sel` highlighted), then
/// `notes` dim. Up/Down move the selection; `poll` runs every frame and on each key.
pub fn net_page<R>(cx: &mut Ctx, shot: &str, page: &mut Page, mut poll: impl FnMut(&mut Page, Option<NetKey>) -> Option<R>) -> Option<R> {
    let fonts = MenuFonts::load(cx.data)?;
    let m = menus::menu(cx, &fonts);
    let page = core::cell::RefCell::new(page);
    let r = menus::modal(
        cx,
        shot,
        None,
        |p| {
            let mut pg = page.borrow_mut();
            let key = match p {
                Press::Up | Press::Down => {
                    if !pg.items.is_empty() {
                        pg.sel = menus::moved(pg.sel.min(pg.items.len() - 1), pg.items.len(), p);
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
    menus::release_keys();
    r
}

/// A text box: `prompt`, the line being typed, the `hint` lines. Letters type lower case
/// (Shift for capitals), as on Win95.
#[allow(clippy::too_many_arguments)]
pub fn net_text<R>(cx: &mut Ctx, title: &str, prompt: &str, hint: &[String], initial: &str, max: usize, typing: Typing, shot: &str, mut poll: impl FnMut() -> Option<R>) -> Result<Option<String>, R> {
    let Some(fonts) = MenuFonts::load(cx.data) else { return Ok(None) };
    let m = menus::menu(cx, &fonts);
    let keys = typing.keys();
    let text = core::cell::RefCell::new(String::from(initial));
    let held = core::cell::RefCell::new(core::array::from_fn::<bool, 256, _>(|k| vk::key(k as u8)));
    let r = menus::modal(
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
                    let shift = vk::key(vk::VK_SHIFT);
                    for &k in &keys {
                        let down = vk::key(k);
                        let fresh = down && !held[usize::from(k)];
                        held[usize::from(k)] = down;
                        if fresh {
                            let mut t = text.borrow_mut();
                            if k == 0x08 {
                                t.pop();
                            } else if t.len() < max {
                                t.push(Typing::char_of(k, shift));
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
    menus::release_keys();
    r
}

/// The DOS screens under the shared menu.
struct Ui<'a, 'b> {
    cx: &'a mut Ctx<'b>,
    cfg: &'a mut Config,
}

impl MenuUi for Ui<'_, '_> {
    fn page<R>(&mut self, shot: &str, page: &mut Page, poll: impl FnMut(&mut Page, Option<NetKey>) -> Option<R>) -> Option<R> {
        net_page(self.cx, shot, page, poll)
    }

    fn text<R>(&mut self, title: &str, prompt: &str, hint: &[String], initial: &str, max: usize, typing: Typing, shot: &str, poll: impl FnMut() -> Option<R>) -> Result<Option<String>, R> {
        net_text(self.cx, title, prompt, hint, initial, max, typing, shot, poll)
    }

    fn proxy_found(&mut self, a: [u8; 4]) {
        self.cfg.proxy = Some(ip(a));
        let ok = cfg::save(self.cfg);
        log!("Net: proxy={} {} ASCENT.CFG", ip(a), if ok { "saved in" } else { "NOT saved in" });
    }
}

fn saved_proxy(cfg: &Config) -> Option<[u8; 4]> {
    cfg.proxy.as_deref().and_then(ascent_netgame::parse_ipv4)
}

/// The seat for `o` on the packet driver (the network comes up the first time: the
/// driver, then the address), DISCOVER to the subnet's broadcast address too.
pub fn open_seat(cfg: &Config, o: &NetOpts) -> Result<Seat, String> {
    dosnet::install_host();
    dosnet::set_ip_opts(crate::inet::IpOpts::load(cfg));
    let mut seat = o.open_seat(&dosnet::open_udp)?;
    seat.broadcast_to.extend(dosnet::subnet_broadcast());
    Ok(seat)
}

/// "Starting the network..." for a frame, while the driver and DHCP come up.
fn starting(cx: &mut Ctx) {
    let mut page = Page { title: String::from("Multiplayer"), lines: vec![String::from("Starting the network..."), String::from("(packet driver, address)")], ..Page::default() };
    let mut n = 0;
    net_page(cx, "MPSTART.BMP", &mut page, |_, _| {
        n += 1;
        (n > 1).then_some(())
    });
}

/// The Multiplayer menu, from finding the proxy (or the `/DIRECT:` peer) to a game
/// (`Some`) or Back (`None`). `seat`: the socket of the game that just ended.
pub fn run(cx: &mut Ctx, cfg: &mut Config, o: &NetOpts, levels: usize, seat: Option<Seat>) -> Option<NetGame> {
    let seat = match seat {
        Some(s) => s,
        None => {
            if crate::inet::current().is_none() {
                starting(cx);
            }
            match open_seat(cfg, o) {
                Ok(s) => s,
                Err(e) => {
                    log!("Net: {e}");
                    let mut lines = vec![String::from("No network:")];
                    let mut rest = e.as_str();
                    while !rest.is_empty() && lines.len() < 4 {
                        let cut = rest.char_indices().nth(40).map_or(rest.len(), |(i, _)| i);
                        let at = if cut < rest.len() { rest[..cut].rfind(' ').unwrap_or(cut) } else { cut };
                        lines.push(String::from(rest[..at].trim()));
                        rest = rest[at..].trim_start();
                    }
                    let mut page = Page { title: String::from("Multiplayer"), lines, notes: vec![String::from("Load the network card's packet driver"), String::from("before ASCENT (see README.TXT)."), String::from("Esc: back")], ..Page::default() };
                    net_page(cx, "MPNONET.BMP", &mut page, |_, k| k.map(|_| ()));
                    return None;
                }
            }
        }
    };
    let saved = saved_proxy(cfg);
    let pilot = pilot(o);
    ascent_netgame::menu::run(&mut Ui { cx, cfg }, saved, o, &pilot, levels, seat)
}

/// The scripted steps' pages, saved as MP*.BMP with `/SCREENS`; 20 ms between polls.
struct Script<'a, 'b> {
    cx: Option<&'a mut Ctx<'b>>,
}

impl ScriptUi for Script<'_, '_> {
    fn shot(&mut self, name: &str, page: &Page) {
        if let Some(cx) = self.cx.as_deref_mut() {
            let mut page = page.clone();
            net_page(cx, name, &mut page, |_, _| None::<()>);
        }
    }

    fn idle(&mut self) -> bool {
        crate::ticks::delay_us(20_000);
        false
    }
}

/// Automated (`/SECS:N`): the menu's steps without waiting on any screen
/// (`ascent_netgame::lobby::scripted`), `timeout_s` in all.
pub fn scripted(cx: Option<&mut Ctx>, cfg: &Config, o: &NetOpts, timeout_s: u32) -> Option<NetGame> {
    let pilot = pilot(o);
    let seat = match open_seat(cfg, o) {
        Ok(s) => s,
        Err(e) => {
            log!("Net: {e}");
            return None;
        }
    };
    ascent_netgame::lobby::scripted(&mut Script { cx }, seat, saved_proxy(cfg), o, &pilot, timeout_s)
}
