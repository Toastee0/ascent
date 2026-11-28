//! The Multiplayer menu (docs/MULTIPLAYER.md, "The Multiplayer menu"), shared by the
//! Win95 build (`lobby.rs`) and the DOS build (`netmenu.rs`), which draw it: the proxy
//! is configless, so the game finds it, shows the lobby's games and hosts or joins one.
//!
//! - Finding: "Finding your Ascent Proxy..." sends `DISCOVER` by broadcast and to the
//!   saved address (`proxy=`). Nothing within 2 s: a text box asks for the proxy's
//!   address (it prints it when it starts). Whichever address answers is saved.
//! - Games: the lobby's list (`LIST_REQ` every 3 s, every 1 s until the first reply),
//!   "Host a game" and "Back".
//! - Host: name, password, level, players (2-8, default 4) -> `HOST_REQ` -> "1 of 4
//!   players / waiting for a pilot..." -> the game as soon as the first pilot is in.
//! - Join: a password for a locked game -> `JOIN_REQ` -> "Joining..." -> the game.
//! - `/direct:`: no proxy; "Waiting for A.B.C.D" until the other game's packets arrive.
//!
//! The proxy answers each request with `CTL_RESULT` or a new status in `PROXY_HERE`;
//! requests go again every 1 s until one does. Once its status is connected (2) the menu
//! hands back a [`NetGame`].

use crate::game::NetGame;
use crate::lobby::{game_row, host_rows, parse_addr, players_line, request_step, NetOpts, Page, Req, Wait, DEFAULT_SLOTS, FIND_MS, FIND_TYPED_MS, LIST_MS, MAX_SLOTS, PASSWORD_MAX, RETRY_MS};
use crate::seat::{Seat, ASK_MS};
use crate::typing::Typing;
use crate::{flush, ip, ms};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ascent_net::proxyctl::{result, status, Ctl, HostReq, JoinReq, ListedGame, LIST_NAME_MAX};
use ascent_net::PORT;

/// A key on a multiplayer page; Up and Down move the selection in the platform's page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetKey {
    Enter,
    Left,
    Right,
    Esc,
}

/// What the menu needs from the platform's screens.
pub trait MenuUi {
    /// Runs a page: `poll` runs once a frame with `None` (talk to the proxy, refresh the
    /// page) and with each key, and answers `Some` to leave. Automated runs draw one frame
    /// (after one `poll`), save `shot` and answer `None`.
    fn page<R>(&mut self, shot: &str, page: &mut Page, poll: impl FnMut(&mut Page, Option<NetKey>) -> Option<R>) -> Option<R>;
    /// A text box: `prompt`, the line being typed (starting as `initial`), the `hint`
    /// lines. `poll` runs once a frame and may end the box with `Err(r)`. Enter answers
    /// `Ok(Some(text))`, Esc `Ok(None)`.
    #[allow(clippy::too_many_arguments)]
    fn text<R>(&mut self, title: &str, prompt: &str, hint: &[String], initial: &str, max: usize, typing: Typing, shot: &str, poll: impl FnMut() -> Option<R>) -> Result<Option<String>, R>;
    /// The proxy that answered (a new address): remember it for next time.
    fn proxy_found(&mut self, a: [u8; 4]);
}

/// The screens' state between pages.
struct Lobby<'a> {
    o: &'a NetOpts,
    seat: Seat,
    pilot: String,
    /// Normal levels in the mission (the host's Left/Right range).
    levels: usize,
    /// A refusal or error shown on the Games screen until the next key.
    msg: Vec<String>,
    /// This run has asked the proxy for something (a stale session at the proxy is not ours).
    asked: bool,
    /// The first `PROXY_HERE` has been looked at (`cancel_stale`).
    checked: bool,
    /// ASCENT.CFG's `proxy=`, and the one found this time.
    saved: Option<[u8; 4]>,
}

/// What the Games screen chose.
enum GamesOut {
    Join(ListedGame),
    Host,
    Back,
    Play(u8),
}

enum HostOut {
    Name,
    Password,
    Go,
    Back,
    Play(u8),
}

/// The Multiplayer menu, from finding the proxy to a game (`Some`) or Back (`None`), on
/// `seat` (a new one, or the one of the game that just ended: back to the Games screen).
/// `saved_proxy`: ASCENT.CFG's `proxy=`; `levels`: normal levels in the mission.
pub fn run<U: MenuUi>(ui: &mut U, saved_proxy: Option<[u8; 4]>, o: &NetOpts, pilot: &str, levels: usize, seat: Seat) -> Option<NetGame> {
    let mut l = Lobby { o, seat, pilot: String::from(pilot), levels: levels.max(1), msg: Vec::new(), asked: false, checked: false, saved: saved_proxy };
    match l.menus(ui) {
        Some((slot, level, slots)) => Some(NetGame::new(l.seat, o.slot.unwrap_or(slot), slots, &l.pilot, level)),
        None => {
            l.seat.cancel();
            log!("Net: left the Multiplayer menu");
            flush();
            None
        }
    }
}

/// Connected: this machine's slot, the level the game was set up with, and the game's
/// size (0: not known).
type Start = (u8, Option<i8>, u8);

impl Lobby<'_> {
    fn menus<U: MenuUi>(&mut self, ui: &mut U) -> Option<Start> {
        if self.seat.direct.is_some() {
            return self.direct_wait(ui);
        }
        if self.seat.at.is_none() && !self.find(ui) {
            return None;
        }
        loop {
            match self.games(ui) {
                GamesOut::Back => return None,
                GamesOut::Play(slot) => return Some((slot, None, 0)),
                GamesOut::Host => {
                    if let Some(g) = self.host(ui) {
                        return Some(g);
                    }
                }
                GamesOut::Join(g) => {
                    if let Some(g) = self.join(ui, &g) {
                        return Some(g);
                    }
                }
            }
        }
    }

    /// `/direct:`: no proxy, no lobby; wait until the other game's packets arrive.
    fn direct_wait<U: MenuUi>(&mut self, ui: &mut U) -> Option<Start> {
        let (a, p) = self.seat.direct?;
        let slot = self.seat.here.as_ref().map_or(1, |h| h.slot);
        // 10/8, 172.16/12, 192.168/16: the other PC on this LAN, nothing to forward.
        let lan = crate::is_private(a);
        let note = if lan { ["The other PC on this LAN:", "start it the same way."] } else { ["UDP 31595 must reach both", "machines from outside."] };
        let mut page = Page { title: String::from("Direct game"), lines: vec![format!("Waiting for {}", ip(a)), format!("port {} (we are slot {})", p, slot), String::from("No proxy, no lobby.")], notes: vec![String::from(note[0]), String::from(note[1]), String::from("Esc: back")], ..Page::default() };
        let seat = &mut self.seat;
        let ok = ui.page("MPDIRECT.BMP", &mut page, |_, k| {
            if k == Some(NetKey::Esc) {
                return Some(false);
            }
            seat.poll(ms(), ASK_MS, |_, _| {});
            (seat.status() == Some(status::CONNECTED)).then_some(true)
        });
        (ok == Some(true)).then_some((slot, None, 2))
    }

    /// A stale session this run didn't start (a restarted game on the same port finds
    /// its old seat still hosting): cancel it before anything else.
    fn cancel_stale(&mut self) {
        let Some(s) = self.seat.status().filter(|_| !self.checked) else { return };
        self.checked = true;
        if !self.asked && s != status::IDLE && s != status::HUB_UNREACHABLE {
            log!("Net: the proxy still had a session for this address (status {s}): CANCEL");
            self.seat.cancel();
            self.seat.here = None;
        }
    }

    /// "Finding your Ascent Proxy...", then the address box until one answers. False:
    /// Esc (back to the main menu).
    fn find<U: MenuUi>(&mut self, ui: &mut U) -> bool {
        self.seat.tries.clear();
        self.seat.tries.extend(self.o.proxy.or(self.saved.map(|a| (a, PORT))));
        if self.o.proxy.is_some() {
            // `/proxy:` on the command line: that one only.
            self.seat.broadcast = false;
        }
        let mut typed: Option<([u8; 4], u16)> = None;
        let mut hint: Vec<String> = Vec::new();
        loop {
            let t0 = ms();
            let wait = if typed.is_some() { FIND_TYPED_MS } else { FIND_MS };
            let mut page = Page { title: String::from("Multiplayer"), ..Page::default() };
            page.lines = match typed {
                Some((a, _)) => vec![String::from("Looking for the proxy"), format!("at {}...", ip(a))],
                None => vec![String::from("Finding your"), String::from("Ascent Proxy...")],
            };
            page.notes = vec![String::from("Esc: back")];
            let seat = &mut self.seat;
            // Some(true): found; Some(false): Esc; None: no answer in time.
            let found = ui.page("MPFIND.BMP", &mut page, |_, k| {
                if k == Some(NetKey::Esc) {
                    return Some(Some(false));
                }
                let now = ms();
                seat.poll(now, ASK_MS, |_, _| {});
                if seat.at.is_some() {
                    return Some(Some(true));
                }
                (now.wrapping_sub(t0) >= wait).then_some(None)
            });
            match found {
                Some(Some(true)) => break,
                Some(Some(false)) => return false,
                Some(None) => {}
                // Automated (not used there, but never wait).
                None => return false,
            }
            if let Some((a, _)) = typed {
                hint = vec![format!("No answer from {}", ip(a))];
            }
            // Not found: ask for the address.
            let mut h = hint.clone();
            h.push(String::from("The proxy prints its address"));
            h.push(String::from("when it starts."));
            h.push(String::from("Esc: back"));
            let initial = typed.or(self.o.proxy).map(|a| a.0).or(self.saved).map_or(String::new(), ip);
            let seat = &mut self.seat;
            let r = ui.text("Multiplayer", "Ascent Proxy address", &h, &initial, 21, Typing::Address, "MPADDR.BMP", || {
                seat.poll(ms(), ASK_MS, |_, _| {});
                seat.at.map(|_| ())
            });
            match r {
                Err(()) => break,
                Ok(None) => return false,
                Ok(Some(t)) => match parse_addr(&t) {
                    Some(a) => {
                        log!("Net: proxy address typed: {}:{}", ip(a.0), a.1);
                        typed = Some(a);
                        self.seat.broadcast = true;
                        self.seat.tries.clear();
                        self.seat.tries.push(a);
                        hint.clear();
                    }
                    None => hint = vec![format!("\"{}\" is not an address", t.chars().take(16).collect::<String>())],
                },
            }
        }
        if let Some((a, _)) = self.seat.at {
            if self.saved != Some(a) {
                self.saved = Some(a);
                ui.proxy_found(a);
            }
        }
        flush();
        true
    }

    /// The Games screen.
    fn games<U: MenuUi>(&mut self, ui: &mut U) -> GamesOut {
        let mut page = Page { title: String::from("Games"), ..Page::default() };
        let mut ids: Vec<u32> = Vec::new();
        let mut shown = u32::MAX;
        let mut last_req: Option<u32> = None;
        let mut asked_at_lists = u32::MAX;
        let msg = core::mem::take(&mut self.msg);
        let mut msg = Some(msg).filter(|m| !m.is_empty());
        let mut first = true;
        {
            let r = ui.page("MPGAMES.BMP", &mut page, |pg, k| {
                let now = ms();
                self.seat.poll(now, ASK_MS, |_, _| {});
                self.cancel_stale();
                if self.seat.status() == Some(status::CONNECTED) {
                    return Some(GamesOut::Play(self.seat.here.as_ref().map_or(255, |h| h.slot)));
                }
                // The list: every 1 s until the reply, then every 3 s.
                let answered = self.seat.lists != asked_at_lists;
                if last_req.map_or(true, |t| now.wrapping_sub(t) >= if answered { LIST_MS } else { RETRY_MS }) {
                    last_req = Some(now);
                    asked_at_lists = self.seat.lists;
                    self.seat.send(&Ctl::ListReq);
                }
                if k.is_some() {
                    msg = None;
                }
                match k {
                    Some(NetKey::Esc) => return Some(GamesOut::Back),
                    Some(NetKey::Enter) => {
                        let n = ids.len();
                        return Some(if pg.sel < n {
                            let id = ids[pg.sel];
                            match self.seat.list.as_ref().and_then(|l| l.1.iter().find(|g| g.id == id)) {
                                Some(g) => GamesOut::Join(g.clone()),
                                None => return None,
                            }
                        } else if pg.sel == n {
                            GamesOut::Host
                        } else {
                            GamesOut::Back
                        });
                    }
                    _ => {}
                }
                // The page, when something changed.
                if shown != self.seat.lists || first {
                    first = false;
                    shown = self.seat.lists;
                    let keep = ids.get(pg.sel).copied();
                    let on_host = pg.sel >= ids.len() && !ids.is_empty() || (ids.is_empty() && pg.sel > 0);
                    let games: &[ListedGame] = self.seat.list.as_ref().map_or(&[], |l| &l.1);
                    ids = games.iter().map(|g| g.id).collect();
                    pg.items = games.iter().map(game_row).collect();
                    pg.items.push(String::from("Host a game"));
                    pg.items.push(String::from("Back"));
                    pg.sel = match keep.and_then(|id| ids.iter().position(|&i| i == id)) {
                        Some(i) => i,
                        None if on_host => ids.len() + (pg.sel.saturating_sub(ids.len())).min(1),
                        None => 0,
                    };
                    pg.notes.clear();
                    if games.iter().any(|g| g.locked) {
                        pg.notes.push(String::from("* needs a password"));
                    }
                }
                pg.lines.clear();
                if let Some(m) = &msg {
                    pg.lines.extend(m.iter().cloned());
                    pg.lines.push(String::new());
                }
                let hub_down = self.seat.status() == Some(status::HUB_UNREACHABLE) || self.seat.list.as_ref().is_some_and(|l| !l.0);
                let busy = self.seat.here.is_none() && self.seat.result.as_ref().is_some_and(|r| r.code == result::BUSY);
                if busy {
                    pg.lines.push(String::from("Your proxy is busy"));
                    pg.lines.push(String::from("with another machine"));
                } else if hub_down {
                    pg.lines.push(String::from("Lobby unreachable"));
                } else if self.seat.heard.is_some_and(|h| now.wrapping_sub(h) > 5000) {
                    pg.lines.push(String::from("Your proxy isn't answering"));
                } else {
                    match &self.seat.list {
                        None => pg.lines.push(String::from("Asking the lobby...")),
                        Some((_, g)) if g.is_empty() => pg.lines.push(String::from("No games yet - host one!")),
                        Some(_) => {}
                    }
                }
                None
            });
            match r {
                Some(r) => return r,
                // Automated: the screenshot only.
                None => return GamesOut::Back,
            }
        }
    }

    /// The host form, then "waiting for a pilot...". `None`: back to the Games screen.
    fn host<U: MenuUi>(&mut self, ui: &mut U) -> Option<Start> {
        let mut name = self.pilot.clone();
        let mut password = String::new();
        let mut level: i8 = 1;
        let mut slots: u8 = self.o.slots.unwrap_or(DEFAULT_SLOTS);
        let mut sel = 4;
        loop {
            let mut page = Page { title: String::from("Host a game"), sel, ..Page::default() };
            page.notes = vec![String::from("Left/Right: level, players")];
            let levels = self.levels.min(127) as i8;
            let seat = &mut self.seat;
            let out = ui.page("MPHOST.BMP", &mut page, |pg, k| {
                seat.poll(ms(), ASK_MS, |_, _| {});
                match (pg.sel, k) {
                    (_, Some(NetKey::Esc)) | (5, Some(NetKey::Enter)) => return Some(HostOut::Back),
                    (0, Some(NetKey::Enter)) => return Some(HostOut::Name),
                    (1, Some(NetKey::Enter)) => return Some(HostOut::Password),
                    (4, Some(NetKey::Enter)) => return Some(HostOut::Go),
                    (2, Some(NetKey::Left)) => level = if level <= 1 { levels } else { level - 1 },
                    (2, Some(NetKey::Right) | Some(NetKey::Enter)) => level = if level >= levels { 1 } else { level + 1 },
                    (3, Some(NetKey::Left)) => slots = if slots <= 2 { MAX_SLOTS } else { slots - 1 },
                    (3, Some(NetKey::Right) | Some(NetKey::Enter)) => slots = if slots >= MAX_SLOTS { 2 } else { slots + 1 },
                    _ => {}
                }
                if seat.status() == Some(status::CONNECTED) {
                    return Some(HostOut::Play(seat.here.as_ref().map_or(255, |h| h.slot)));
                }
                pg.items = host_rows(&name, &password, level, slots);
                None
            });
            sel = page.sel;
            let seat = &mut self.seat;
            let keep = || -> Option<()> {
                seat.poll(ms(), ASK_MS, |_, _| {});
                None
            };
            match out {
                None | Some(HostOut::Back) => return None,
                Some(HostOut::Play(slot)) => return Some((slot, None, 0)),
                Some(HostOut::Name) => {
                    if let Ok(Some(t)) = ui.text("Host a game", "Game name", &[], &name, LIST_NAME_MAX, Typing::Words, "MPNAME.BMP", keep) {
                        if !t.trim().is_empty() {
                            name = String::from(t.trim());
                        }
                    }
                }
                Some(HostOut::Password) => {
                    let hint = vec![String::from("Empty: anyone may join")];
                    if let Ok(Some(t)) = ui.text("Host a game", "Password", &hint, &password, PASSWORD_MAX, Typing::Words, "MPPASS.BMP", keep) {
                        password = String::from(t.trim());
                    }
                }
                Some(HostOut::Go) => return self.hosting(ui, &name, &password, level, slots),
            }
        }
    }

    /// HOST_REQ until the proxy takes it, then wait for a pilot. Esc cancels.
    fn hosting<U: MenuUi>(&mut self, ui: &mut U, name: &str, password: &str, level: i8, slots: u8) -> Option<Start> {
        let req = Ctl::HostReq(HostReq { slots, mode: 0, level, name: String::from(name), password: String::from(password) });
        log!("Net: hosting \"{}\" (level {}, {} players, {})", name, level, slots, if password.is_empty() { "open" } else { "password" });
        self.asked = true;
        self.seat.result = None;
        self.seat.send(&req);
        let mut q = Req::new();
        let short: String = name.chars().take(22).collect();
        let mut page = Page { title: String::from("Hosting"), lines: vec![short, players_line(1, slots), String::from("waiting for a pilot...")], notes: vec![String::from("Esc cancels")], ..Page::default() };
        let seat = &mut self.seat;
        let r = ui.page("MPWAIT.BMP", &mut page, |pg, k| {
            if k == Some(NetKey::Esc) {
                return Some(None);
            }
            let r = request_step(seat, ms(), status::HOSTING, &mut q, &|s| s.send(&req));
            if r.is_none() {
                pg.notes = vec![String::from(if seat.status() == Some(status::HUB_UNREACHABLE) { "Lobby unreachable" } else { "Esc cancels" })];
            }
            r.map(Some)
        });
        match r.flatten() {
            Some(Wait::Play(slot)) => Some((slot, Some(level), slots)),
            Some(Wait::Refused(m)) => {
                self.msg = m;
                None
            }
            None => {
                log!("Net: hosting cancelled");
                self.seat.cancel();
                None
            }
        }
    }

    /// The password for a locked game, JOIN_REQ, "Joining...". `None`: back to the Games
    /// screen.
    fn join<U: MenuUi>(&mut self, ui: &mut U, g: &ListedGame) -> Option<Start> {
        let mut password = String::new();
        if g.locked {
            let seat = &mut self.seat;
            let prompt = format!("Password for {}", g.name.chars().take(14).collect::<String>());
            match ui.text("Join", &prompt, &[], "", PASSWORD_MAX, Typing::Words, "MPJPASS.BMP", || -> Option<()> {
                seat.poll(ms(), ASK_MS, |_, _| {});
                None
            }) {
                Ok(Some(p)) => password = p,
                _ => return None,
            }
        }
        let req = Ctl::JoinReq(JoinReq { game_id: g.id, pilot: self.pilot.clone(), password });
        log!("Net: joining game {} \"{}\"", g.id, g.name);
        self.asked = true;
        self.seat.result = None;
        self.seat.send(&req);
        let mut q = Req::new();
        let mut page = Page { title: String::from("Join"), lines: vec![format!("Joining {}...", g.name.chars().take(18).collect::<String>()), players_line(g.players, g.slots)], notes: vec![String::from("Esc cancels")], ..Page::default() };
        let seat = &mut self.seat;
        let r = ui.page("MPJOIN.BMP", &mut page, |_, k| {
            if k == Some(NetKey::Esc) {
                return Some(None);
            }
            request_step(seat, ms(), status::JOINING, &mut q, &|s| s.send(&req)).map(Some)
        });
        match r.flatten() {
            Some(Wait::Play(slot)) => Some((slot, Some(g.level), g.slots)),
            Some(Wait::Refused(m)) => {
                self.msg = m;
                None
            }
            None => {
                log!("Net: join cancelled");
                self.seat.cancel();
                None
            }
        }
    }
}

