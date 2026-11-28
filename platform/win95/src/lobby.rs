//! The Multiplayer menu (docs/MULTIPLAYER.md, "The Multiplayer menu"): the proxy is
//! configless, so the game finds it, shows the lobby's games and hosts or joins one.
//!
//! - Finding: "Finding your Ascent Proxy..." sends `DISCOVER` by broadcast and to the
//!   address in ASCENT.CFG (`proxy=`). Nothing within 2 s: a text box asks for the
//!   proxy's address (it prints it when it starts). Whichever address answers is saved.
//! - Games: the lobby's list (`LIST_REQ` every 3 s, every 1 s until the first reply),
//!   "Host a game" and "Back".
//! - Host: name, password, level, players (2-8, default 4) -> `HOST_REQ` -> "1 of 4
//!   players / waiting for a pilot..." -> the game as soon as the first pilot is in
//!   (the others join it as they come).
//! - Join: a password for a locked game -> `JOIN_REQ` -> "Joining..." -> the game.
//!
//! The proxy answers each request with `CTL_RESULT` or a new status in `PROXY_HERE`;
//! requests go again every 1 s until one does. Once its status is connected (2) the menu
//! hands back a [`NetGame`] and the game loop plays it; afterwards it comes back to the
//! Games screen on the same socket ([`Seat`]).
//!
//! Automated runs (`/play /net /secs:N`) never wait on a screen: `/mphost:NAME[,PASSWORD]`
//! and `/mpjoin:ID|NAME[,PASSWORD]` script the same steps (`_` in a name is a space),
//! saving the menus as MP*.BMP with `/screens`; with neither they only wait for the
//! proxy to connect them (a proxy or test peer set up on its own command line).

use crate::config::{self, Config};
use crate::netplay::{computer_name, ip, NetGame, Seat};
use crate::screens::{self, Ctx, NetKey, NetPage, Typing};
use crate::win32::*;
use alloc::string::String;
use alloc::vec;
pub use ascent_netgame::lobby::NetOpts;
use ascent_netgame::lobby::{Page, ScriptUi};
use ascent_netgame::menu::MenuUi;

fn args(cmdline: &[u8]) -> impl Iterator<Item = &str> {
    core::str::from_utf8(crate::fly::args_of(cmdline)).unwrap_or("").split([' ', '\t'])
}

/// The command line's multiplayer options (`ascent_netgame::lobby::NetOpts`).
pub fn parse(cmdline: &[u8]) -> NetOpts {
    NetOpts::parse(args(cmdline))
}

/// The pilot's name: `/name:`, else the computer's.
fn pilot(o: &NetOpts) -> String {
    o.pilot(&computer_name())
}

/// The Win95 screens under the shared menu (`ascent_netgame::menu`).
struct Ui<'a, 'b> {
    cx: &'a mut Ctx<'b>,
    cfg: &'a mut Config,
}

impl MenuUi for Ui<'_, '_> {
    fn page<R>(&mut self, shot: &str, page: &mut NetPage, poll: impl FnMut(&mut NetPage, Option<NetKey>) -> Option<R>) -> Option<R> {
        screens::net_page(self.cx, shot, page, poll)
    }

    fn text<R>(&mut self, title: &str, prompt: &str, hint: &[String], initial: &str, max: usize, typing: Typing, shot: &str, poll: impl FnMut() -> Option<R>) -> Result<Option<String>, R> {
        screens::net_text(self.cx, title, prompt, hint, initial, max, typing, shot, poll)
    }

    fn proxy_found(&mut self, a: [u8; 4]) {
        self.cfg.proxy = Some(a);
        let ok = config::save(self.cfg);
        log!("Net: proxy={} {} ASCENT.CFG", ip(a), if ok { "saved in" } else { "NOT saved in" });
    }
}

/// The Multiplayer menu, from finding the proxy to a game (`Some`) or Back (`None`).
/// `seat`: the socket of the game that just ended (back to the Games screen).
pub fn run(cx: &mut Ctx, cfg: &mut Config, o: &NetOpts, levels: usize, seat: Option<Seat>) -> Option<NetGame> {
    let seat = match seat {
        Some(s) => s,
        None => match {
            crate::netplay::install_host();
            o.open_seat(&crate::netplay::open_udp)
        } {
            Ok(s) => s,
            Err(e) => {
                log!("Net: {e}");
                let mut page = NetPage { title: String::from("Multiplayer"), lines: vec![String::from("No network:"), e.chars().take(34).collect()], notes: vec![String::from("Multiplayer needs TCP/IP"), String::from("(Control Panel, Network)."), String::from("Esc: back")], ..NetPage::default() };
                screens::net_page(cx, "MPNONET.BMP", &mut page, |_, k| k.map(|_| ()));
                return None;
            }
        },
    };
    let saved = cfg.proxy;
    let pilot = pilot(o);
    ascent_netgame::menu::run(&mut Ui { cx, cfg }, saved, o, &pilot, levels, seat)
}

/// The scripted steps' pages, saved with `/screens`; Sleep(20) between polls.
struct Script<'a, 'b> {
    cx: Option<&'a mut Ctx<'b>>,
}

impl ScriptUi for Script<'_, '_> {
    fn shot(&mut self, name: &str, page: &Page) {
        if let Some(cx) = self.cx.as_deref_mut() {
            let mut page = page.clone();
            screens::net_page(cx, name, &mut page, |_, _| None::<()>);
        }
    }

    fn idle(&mut self) -> bool {
        unsafe { Sleep(20) };
        unsafe { crate::fly::QUIT }
    }
}

/// Automated (`/secs`): the same steps without waiting on any screen, `timeout_s` in all
/// (`ascent_netgame::lobby::scripted`). With `/screens` (`shots`) each step's page is saved
/// once (MP*.BMP).
pub fn scripted(cx: Option<&mut Ctx>, cfg: &Config, o: &NetOpts, timeout_s: u32) -> Option<NetGame> {
    crate::netplay::install_host();
    let pilot = pilot(o);
    let seat = match o.open_seat(&crate::netplay::open_udp) {
        Ok(s) => s,
        Err(e) => {
            log!("Net: {e}");
            crate::rt::flush_log();
            return None;
        }
    };
    ascent_netgame::lobby::scripted(&mut Script { cx }, seat, cfg.proxy, o, &pilot, timeout_s)
}
