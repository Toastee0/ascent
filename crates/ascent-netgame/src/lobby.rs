//! The Multiplayer menu's logic without the drawing (docs/MULTIPLAYER.md, "The
//! Multiplayer menu"), shared by Win95's `lobby.rs` and DOS's `netmenu.rs`: the command
//! line, a request to the proxy and its answer, the refusals in plain words, the Games
//! list's rows, and the scripted steps of automated runs (`/mphost:`, `/mpjoin:`).

use crate::game::NetGame;
use crate::seat::{Opener, Seat, ASK_MS};
use crate::{flush, ip, ms, parse_ipv4};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ascent_net::proxyctl::{result, status, Ctl, CtlResult, HostReq, JoinReq, ListedGame};
use ascent_net::PORT;

/// No answer to the broadcast (or the saved address) within this: ask for the address.
pub const FIND_MS: u32 = 2000;
/// A typed address gets a little longer.
pub const FIND_TYPED_MS: u32 = 3000;
pub const RETRY_MS: u32 = 1000;
pub const LIST_MS: u32 = 3000;
/// Names and passwords typed on the period machine.
pub const NAME_MAX: usize = 24;
pub const PASSWORD_MAX: usize = 16;
/// Characters of a game's name in the list (the box is 320 pixels wide at 320x240).
pub const LIST_COLS: usize = 15;
/// Players in a hosted game: the default, and the most (Descent's 8).
pub const DEFAULT_SLOTS: u8 = 4;
pub const MAX_SLOTS: u8 = ascent_engine::net::MAX_PLAYERS as u8;

/// What the command line says about multiplayer.
#[derive(Clone, Default, Debug)]
pub struct NetOpts {
    /// `/net`
    pub wanted: bool,
    /// `/proxy:A.B.C.D[:PORT]`
    pub proxy: Option<([u8; 4], u16)>,
    /// `/direct:A.B.C.D[:PORT]`: the other game itself, no proxy (two players; `/slot:0`
    /// on one machine, 1 on the other).
    pub direct: Option<([u8; 4], u16)>,
    pub slot: Option<u8>,
    pub name: Option<String>,
    pub bind: Option<u16>,
    /// `/mphost:NAME[,PASSWORD]`
    pub host: Option<(String, String)>,
    /// `/mpjoin:ID|NAME[,PASSWORD]`
    pub join: Option<(String, String)>,
    /// `/mpslots:N`: players in a hosted game (2-8, default 4).
    pub slots: Option<u8>,
}

/// `A.B.C.D` or `A.B.C.D:PORT`.
pub fn parse_addr(s: &str) -> Option<([u8; 4], u16)> {
    let (a, p) = match s.trim().split_once(':') {
        Some((a, p)) => (a, p.parse().ok().filter(|&p: &u16| p > 0)?),
        None => (s.trim(), PORT),
    };
    Some((parse_ipv4(a)?, p))
}

/// `NAME[,PASSWORD]`, `_` as a space.
fn name_pw(v: &str) -> (String, String) {
    let (n, p) = v.split_once(',').unwrap_or((v, ""));
    (n.replace('_', " "), String::from(p))
}

impl NetOpts {
    /// The command line's words (`/net`, `-proxy:...`; any case).
    pub fn parse<'a>(words: impl Iterator<Item = &'a str>) -> NetOpts {
        let mut o = NetOpts::default();
        for t in words.filter(|t| !t.is_empty()).map(|t| t.trim_start_matches(['/', '-'])) {
            let low = t.to_ascii_lowercase();
            if low == "net" {
                o.wanted = true;
            } else if let Some(v) = low.strip_prefix("proxy:") {
                o.proxy = parse_addr(v);
            } else if let Some(v) = low.strip_prefix("direct:") {
                o.direct = parse_addr(v);
                o.wanted |= o.direct.is_some();
            } else if let Some(v) = low.strip_prefix("slot:") {
                o.slot = v.parse().ok().filter(|&s: &u8| s < MAX_SLOTS);
            } else if let Some(v) = low.strip_prefix("mpslots:") {
                o.slots = v.parse().ok().map(|s: u8| s.clamp(2, MAX_SLOTS));
            } else if let Some(v) = low.strip_prefix("bind:") {
                o.bind = v.parse().ok();
            } else if low.starts_with("name:") && t.len() > 5 {
                o.name = Some(String::from(&t[5..]));
            } else if low.starts_with("mphost:") && t.len() > 7 {
                o.host = Some(name_pw(&t[7..]));
            } else if low.starts_with("mpjoin:") && t.len() > 7 {
                o.join = Some(name_pw(&t[7..]));
            }
        }
        o
    }

    /// The pilot's name: `/name:`, else `default` (the computer's name), cut to fit.
    pub fn pilot(&self, default: &str) -> String {
        let n = self.name.as_deref().unwrap_or(default);
        String::from(ascent_net::proxyctl::clip(n, NAME_MAX))
    }

    /// The seat for these options: `/direct:` (slot from `/slot:`, else 1) or the proxy's.
    pub fn open_seat(&self, open: Opener) -> Result<Seat, String> {
        match self.direct {
            Some(p) => Seat::direct(open, self.bind, p, self.slot.unwrap_or(1)),
            None => Seat::open(open, self.bind),
        }
    }
}

/// A refusal in plain words, in lines short enough for 320x240.
pub fn refusal(r: &CtlResult) -> Vec<String> {
    let l: &[&str] = match r.code {
        result::WRONG_PASSWORD => &["Wrong password"],
        result::GONE_OR_FULL => &["That game is gone"],
        result::HUB_UNREACHABLE => &["Lobby unreachable"],
        result::RATE_LIMITED => &["Too many wrong passwords -", "wait a minute"],
        result::BUSY => &["Your proxy is busy", "with another machine"],
        _ => &[],
    };
    if l.is_empty() {
        let m: String = r.msg.chars().take(32).collect();
        return vec![if m.is_empty() { format!("Refused ({})", r.code) } else { m }];
    }
    l.iter().map(|s| String::from(*s)).collect()
}

pub fn level_text(l: i8) -> String {
    if l < 0 { format!("S{}", -i32::from(l)) } else { format!("L{}", l) }
}

/// One row of the Games screen.
pub fn game_row(g: &ListedGame) -> String {
    let name: String = g.name.chars().take(LIST_COLS).collect();
    format!("{}  {}/{}  {}{}", name, g.players, g.slots, level_text(g.level), if g.locked { " *" } else { "" })
}

/// The status line of the waiting pages: "2 of 4 players".
pub fn players_line(players: u8, slots: u8) -> String {
    format!("{} of {} players", players, slots)
}

/// The proxy's answer to a HOST_REQ or JOIN_REQ.
pub enum Wait {
    /// Connected as this slot.
    Play(u8),
    /// Refused, in plain words.
    Refused(Vec<String>),
}

/// A HOST_REQ or JOIN_REQ in flight.
pub struct Req {
    /// The proxy has taken it (an OK result, or its status): no more resends.
    accepted: bool,
    /// Its status has been `busy_status` (hosting, joining): a fall back to idle after
    /// that means the game went away. (An idle `PROXY_HERE` can still arrive just after
    /// the OK result.)
    seen_busy: bool,
    last_send: u32,
}

impl Req {
    pub fn new() -> Req {
        Req { accepted: false, seen_busy: false, last_send: ms() }
    }
}

impl Default for Req {
    fn default() -> Self {
        Req::new()
    }
}

/// After a request: `Some` once the proxy connects us or refuses; `resend` sends the
/// request again every second until the proxy has taken it.
pub fn request_step(seat: &mut Seat, now: u32, busy_status: u8, q: &mut Req, resend: &dyn Fn(&Seat)) -> Option<Wait> {
    seat.poll(now, ASK_MS, |_, _| {});
    if let Some(r) = seat.result.take() {
        if r.code != result::OK {
            return Some(Wait::Refused(refusal(&r)));
        }
        q.accepted = true;
    }
    match seat.status() {
        Some(status::CONNECTED) => return Some(Wait::Play(seat.here.as_ref().map_or(255, |h| h.slot))),
        Some(s) if s == busy_status => {
            q.accepted = true;
            q.seen_busy = true;
        }
        Some(status::IDLE) if q.seen_busy => return Some(Wait::Refused(vec![String::from("That game is gone")])),
        _ => {}
    }
    if !q.accepted && now.wrapping_sub(q.last_send) >= RETRY_MS {
        q.last_send = now;
        resend(seat);
    }
    None
}

/// The "Host a game" form's rows.
pub fn host_rows(name: &str, password: &str, level: i8, slots: u8) -> Vec<String> {
    vec![
        format!("Name: {}", name.chars().take(18).collect::<String>()),
        format!("Password: {}", if password.is_empty() { "none" } else { password }),
        format!("Level: < {} >", level),
        format!("Players: < {} >", slots),
        String::from("Host this game"),
        String::from("Back"),
    ]
}

/// A page of the multiplayer menus, as the platform draws it.
#[derive(Clone, Default, Debug)]
pub struct Page {
    pub title: String,
    /// Text lines above the items.
    pub lines: Vec<String>,
    /// Selectable items (none: a message page).
    pub items: Vec<String>,
    /// Dim lines at the bottom.
    pub notes: Vec<String>,
    pub sel: usize,
}

/// What the scripted steps need from the platform.
pub trait ScriptUi {
    /// Saves the page `name` (MPFIND.BMP...), with `/screens`; a no-op otherwise.
    fn shot(&mut self, name: &str, page: &Page);
    /// Between polls (about 20 ms). True: the run was asked to stop.
    fn idle(&mut self) -> bool;
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| String::from(*s)).collect()
}

/// Automated (`/secs`): the menus' steps without waiting on any screen, `timeout_s` in
/// all. `saved_proxy`: ASCENT.CFG's `proxy=`. Each step's page goes to `ui.shot`.
pub fn scripted(ui: &mut dyn ScriptUi, mut seat: Seat, saved_proxy: Option<[u8; 4]>, o: &NetOpts, pilot: &str, timeout_s: u32) -> Option<NetGame> {
    let t0 = ms();
    seat.tries.extend(o.proxy.or(saved_proxy.map(|a| (a, PORT))));
    // `/proxy:` on the command line: that one only.
    seat.broadcast &= o.proxy.is_none();
    log!("Net: automated as \"{}\", {}", pilot, match o.direct {
        Some(d) => format!("direct to {}:{}", ip(d.0), d.1),
        None => format!("proxy {}", seat.tries.first().map_or(String::from("by broadcast"), |a| format!("{}:{}{}", ip(a.0), a.1, if seat.broadcast { " (and broadcast)" } else { "" }))),
    });
    let timed_out = |ui: &mut dyn ScriptUi| ms().wrapping_sub(t0) >= timeout_s * 1000 || ui.idle();
    let page = |title: &str, lines: Vec<String>, items: Vec<String>, notes: &[&str], sel: usize| Page { title: String::from(title), lines, items, notes: strs(notes), sel };
    if o.direct.is_none() {
        ui.shot("MPFIND.BMP", &page("Multiplayer", strs(&["Finding your", "Ascent Proxy..."]), Vec::new(), &["Esc: back"], 0));
    }
    while seat.at.is_none() {
        if timed_out(ui) {
            log!("Net: no Ascent Proxy answered in {} s", timeout_s);
            flush();
            return None;
        }
        seat.poll(ms(), ASK_MS, |_, _| {});
    }
    let stale = o.host.is_some() || o.join.is_some();
    // Wait for the first PROXY_HERE: a session this run didn't start is cancelled.
    while stale && seat.here.is_none() && !timed_out(ui) {
        seat.poll(ms(), ASK_MS, |_, _| {});
    }
    if stale && matches!(seat.status(), Some(s) if s != status::IDLE && s != status::HUB_UNREACHABLE) {
        log!("Net: the proxy still had a session for this address (status {:?}): CANCEL", seat.status());
        seat.cancel();
        seat.here = None;
    }
    let mut level: Option<i8> = None;
    let mut slots: u8 = if o.direct.is_some() { 2 } else { 0 };
    let mut req: Option<(Ctl, u8)> = None;
    if let Some(d) = o.direct {
        let slot = seat.here.as_ref().map_or(1, |h| h.slot);
        ui.shot("MPDIRECT.BMP", &page("Direct game", vec![format!("Waiting for {}", ip(d.0)), format!("port {} (we are slot {})", d.1, slot), String::from("No proxy, no lobby.")], Vec::new(), &["Esc: back"], 0));
    } else if let Some((name, pw)) = &o.host {
        let lv = 1;
        level = Some(lv);
        slots = o.slots.unwrap_or(DEFAULT_SLOTS);
        ui.shot("MPHOST.BMP", &page("Host a game", Vec::new(), host_rows(name, pw, lv, slots), &["Left/Right: level, players"], 4));
        log!("Net: hosting \"{}\" ({} players, {})", name, slots, if pw.is_empty() { "open" } else { "password" });
        req = Some((Ctl::HostReq(HostReq { slots, mode: 0, level: lv, name: name.clone(), password: pw.clone() }), status::HOSTING));
        ui.shot("MPWAIT.BMP", &page("Hosting", vec![name.chars().take(22).collect(), players_line(1, slots), String::from("waiting for a pilot...")], Vec::new(), &["Esc cancels"], 0));
    } else if let Some((want, pw)) = &o.join {
        // The list until the game is in it.
        let mut last = None::<u32>;
        let game = loop {
            if timed_out(ui) {
                log!("Net: game \"{}\" not in the lobby's list", want);
                flush();
                return None;
            }
            let now = ms();
            if last.map_or(true, |t| now.wrapping_sub(t) >= RETRY_MS) {
                last = Some(now);
                seat.send(&Ctl::ListReq);
            }
            seat.poll(now, ASK_MS, |_, _| {});
            let found = seat.list.as_ref().and_then(|l| l.1.iter().find(|g| want.parse::<u32>().is_ok_and(|id| id == g.id) || g.name.eq_ignore_ascii_case(want)).cloned());
            if let Some(g) = found {
                break g;
            }
        };
        if let Some((_, games)) = &seat.list {
            let mut items: Vec<String> = games.iter().map(game_row).collect();
            items.push(String::from("Host a game"));
            items.push(String::from("Back"));
            let notes: &[&str] = if games.iter().any(|g| g.locked) { &["* needs a password"] } else { &[] };
            ui.shot("MPGAMES.BMP", &page("Games", Vec::new(), items, notes, 0));
        }
        level = Some(game.level);
        slots = game.slots;
        log!("Net: joining game {} \"{}\" ({} of {} players)", game.id, game.name, game.players, game.slots);
        req = Some((Ctl::JoinReq(JoinReq { game_id: game.id, pilot: String::from(pilot), password: pw.clone() }), status::JOINING));
        ui.shot("MPJOIN.BMP", &page("Join", vec![format!("Joining {}...", game.name.chars().take(18).collect::<String>()), players_line(game.players, game.slots)], Vec::new(), &["Esc cancels"], 0));
    }
    let mut q = Req::new();
    if let Some((r, _)) = &req {
        seat.result = None;
        seat.send(r);
    }
    loop {
        if timed_out(ui) {
            log!("Net: no game ({} after {} s)", if req.is_some() { "nobody came" } else if o.direct.is_some() { "the other game never answered" } else { "the proxy never connected us" }, timeout_s);
            flush();
            seat.cancel();
            return None;
        }
        let w = match &req {
            Some((r, busy)) => request_step(&mut seat, ms(), *busy, &mut q, &|s| s.send(r)),
            None => {
                seat.poll(ms(), ASK_MS, |_, _| {});
                (seat.status() == Some(status::CONNECTED)).then(|| Wait::Play(seat.here.as_ref().map_or(255, |h| h.slot)))
            }
        };
        match w {
            Some(Wait::Play(slot)) => return Some(NetGame::new(seat, o.slot.unwrap_or(slot), slots, pilot, level)),
            Some(Wait::Refused(m)) => {
                log!("Net: refused: {}", m.join(" "));
                flush();
                return None;
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options() {
        let o = NetOpts::parse("/PLAY /DIRECT:10.0.2.2:31600 /SLOT:0 /NAME:CARC /bind:31597".split(' '));
        assert!(o.wanted);
        assert_eq!(o.direct, Some(([10, 0, 2, 2], 31600)));
        assert_eq!(o.slot, Some(0));
        assert_eq!(o.name.as_deref(), Some("CARC"));
        assert_eq!(o.bind, Some(31597));
        let o = NetOpts::parse("-net -proxy:192.168.1.9 -mphost:lan_party,taco -mpslots:9".split(' '));
        assert!(o.wanted && o.direct.is_none());
        assert_eq!(o.proxy, Some(([192, 168, 1, 9], PORT)));
        assert_eq!(o.host, Some((String::from("lan party"), String::from("taco"))));
        assert_eq!(o.slots, Some(MAX_SLOTS));
        assert_eq!(o.pilot("phobos"), "phobos");
        assert!(parse_addr("1.2.3.4:0").is_none());
    }
}
