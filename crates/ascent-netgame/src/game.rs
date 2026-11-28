//! A match in progress (docs/MULTIPLAYER.md, "The match"): the seat at the proxy and one
//! `ascent_net::netplay::Netplay` link per other pilot.
//!
//! Once the proxy's status is connected (2): `mp_start(slot, slots)` on each level, then
//! every frame [`NetGame::pump`] sends the local ship's state at 20 Hz and the engine's
//! events (reliably) to each pilot, in `GAME_TO` with its slot; what comes back in
//! `GAME_FROM` goes to the engine with the sender's slot. A link starts when the proxy's
//! `ROSTER` says that pilot's path is up (or its first packet arrives), and starts afresh
//! when the slot's epoch changes (a new pilot in it). A proxy of before (no `ROSTER`), or
//! `/direct:`, gets the two-player game verbatim.
//!
//! Chat: `;` opens a "Say:" line on the HUD, Enter sends it (the engine's
//! `NetEvent::Chat`), Esc drops it. Lines from either side, and what the proxy's console
//! says for us (`CONSOLE_SAY`), stay on the HUD for 7 s, and each one shown goes back to
//! the proxy (`CHAT_ECHO`) for its console. The links' numbers (round trip, loss,
//! resends) go to the log every 5 s, with a summary at the end.

use crate::seat::Seat;
use crate::{flush, ip, ms};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use ascent_engine::game::Game;
use ascent_net::netplay::{game_to, Netplay};
use ascent_net::proxyctl::{status, Ctl, SAY_MAX};

/// The engine's multiplayer API (`ascent_engine::net`) in bytes: everything the
/// platform needs from the engine goes through here.
mod mp {
    use alloc::string::String;
    use alloc::vec::Vec;
    use ascent_engine::game::Game;
    use ascent_engine::net::{NetEvent, ShipState, SHIP_STATE_LEN};

    /// Takes the level just loaded into an `players`-player game, this machine flying
    /// `local`.
    pub fn start(g: &mut Game, local: u8, players: u8) {
        g.mp_start(local, players);
    }

    /// The local ship's state, encoded.
    pub fn local_state(g: &Game) -> Vec<u8> {
        let mut v = Vec::with_capacity(SHIP_STATE_LEN);
        g.mp_local_state().encode(&mut v);
        v
    }

    /// The other ship's newest state. False if it doesn't decode.
    pub fn remote_state(g: &mut Game, player: u8, bytes: &[u8]) -> bool {
        ShipState::decode(bytes).map(|s| g.mp_remote_state(player, &s)).is_some()
    }

    /// The engine's events since the last call, encoded.
    pub fn take_events(g: &mut Game) -> Vec<Vec<u8>> {
        g.mp_take_events()
            .iter()
            .map(|e| {
                let mut v = Vec::with_capacity(32);
                e.encode(&mut v);
                v
            })
            .collect()
    }

    /// One event from the other game. False if it doesn't decode.
    pub fn apply(g: &mut Game, from: u8, bytes: &[u8]) -> bool {
        NetEvent::decode(bytes).map(|e| g.mp_apply(from, &e)).is_some()
    }

    /// The text, if the event is a chat line (shown by the platform, not the engine).
    pub fn chat_text(bytes: &[u8]) -> Option<String> {
        match NetEvent::decode(bytes)? {
            NetEvent::Chat { text } => Some(text),
            _ => None,
        }
    }

    /// Sends a chat line.
    pub fn chat(g: &mut Game, text: &str) {
        g.mp_chat(text);
    }

    /// How far behind the other ship's states arrive (one way): it is drawn that much
    /// further along.
    pub fn set_lag(g: &mut Game, player: u8, secs: f32) {
        g.mp_set_lag(player, secs);
    }

    /// Our row of the kill list as an event, for a pilot who arrives mid-game.
    pub fn score_row(g: &Game) -> Option<Vec<u8>> {
        let &(kills, deaths) = g.mp_scores().get(usize::from(g.mp_local()))?;
        let mut v = Vec::with_capacity(8);
        NetEvent::Score { player: g.mp_local(), kills, deaths }.encode(&mut v);
        Some(v)
    }

    /// Kills per player (the Anarchy score).
    pub fn scores(g: &Game) -> Vec<i32> {
        g.mp_scores().iter().map(|s| i32::from(s.0)).collect()
    }
}

/// How often to ask the proxy during a game (the proxy learns our address from what it
/// last heard and only then can reach us).
const ASK_IN_GAME_MS: u32 = 3000;
/// Players in a game at most (the engine's `MAX_PLAYERS`, Descent's 8).
const MAX_PLAYERS: usize = ascent_engine::net::MAX_PLAYERS;
/// Connected but the proxy has named nobody for this long: a proxy of before, which
/// passes the other player's packets verbatim; talk to it that way.
const LEGACY_MS: u32 = 1500;
/// How long a chat line stays on the HUD.
const CHAT_MS: u32 = 7000;
/// A HUD message line holds this much before the score is pushed off (`hud::draw_overlays`).
const HUD_COLS: usize = 38;
/// Descent's `SOUND_HUD_MESSAGE` (sounds.h), played for each chat line.
pub const SOUND_HUD_MESSAGE: u16 = 117;
/// VK_OEM_1: `;` on a US keyboard opens the chat line.
const VK_SAY: u8 = 0xBA;

/// A chat line on the HUD: who said what, and when it arrived.
struct ChatLine {
    from: String,
    text: String,
    at: u32,
}

/// `s` cut into HUD lines of at most `HUD_COLS` bytes, at spaces where it can.
fn wrap(s: &str, out: &mut Vec<String>) {
    let mut rest = s.trim();
    while !rest.is_empty() {
        if rest.len() <= HUD_COLS {
            out.push(String::from(rest));
            break;
        }
        let mut cut = HUD_COLS;
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let at = rest[..cut].rfind(' ').filter(|&i| i > HUD_COLS / 2).unwrap_or(cut);
        out.push(String::from(&rest[..at]));
        rest = rest[at..].trim_start();
    }
}

/// One other pilot: our link to its game, and what we know of it.
struct Peer {
    np: Netplay,
    /// The proxy's epoch for this pilot (a new one: a new pilot in the slot). `None`: a
    /// proxy or test peer of before, talking to us verbatim (two players only).
    epoch: Option<u8>,
    /// Smoothed round trip (ms) and the sample count it has seen, for `mp_set_lag`.
    srtt: f32,
    rtt_seen: u32,
}

impl Peer {
    fn raw(&self) -> bool {
        self.epoch.is_none()
    }

    /// Left, or silent: a mark after its name on the HUD.
    fn gone(&self, now: u32) -> Option<&'static str> {
        if self.np.peer_left() {
            Some("left")
        } else if self.np.peer_lost(now) || !self.np.heard() {
            Some("no signal")
        } else {
            None
        }
    }
}

/// A match in progress: the seat at the proxy and a link to every other game.
pub struct NetGame {
    seat: Seat,
    /// Per slot: the link to that pilot's game, once the proxy says it is up (`ROSTER`)
    /// or its first packet arrives. Slots nobody is in stay `None`.
    peers: Vec<Option<Peer>>,
    pilot: String,
    pub slot: u8,
    /// The game's size (players), for the engine.
    pub slots: u8,
    pub session: String,
    /// The level the game was set up with (negative: secret), when the lobby said.
    pub level: Option<i8>,
    proxy_status: u8,
    started: u32,
    /// The other games' states and events, this match.
    states_applied: u32,
    states_bad: u32,
    events_applied: u32,
    events_bad: u32,
    /// What the HUD shows: the kill list.
    hud: String,
    chat: Vec<ChatLine>,
    /// The chat line being typed (`;` opened it).
    pub typing: Option<String>,
    /// A chat line arrived or went out since `take_beep`.
    beep: bool,
    pub chats_in: u32,
    pub chats_out: u32,
    /// Summaries of links that ended (a slot's pilot replaced), for the end of the match.
    ended: Vec<String>,
}

impl NetGame {
    /// The proxy has connected `seat` to the game as `slot` of `slots` (0: not known).
    pub fn new(seat: Seat, slot: u8, slots: u8, pilot: &str, level: Option<i8>) -> NetGame {
        let session = seat.here.as_ref().map_or(String::new(), |h| h.session.clone());
        let slot = if usize::from(slot) < MAX_PLAYERS {
            slot
        } else {
            log!("Net: the proxy didn't say which player we are ({slot}); playing as player 1 (use /slot:N)");
            0
        };
        let slots = if slots == 0 { MAX_PLAYERS as u8 } else { slots.clamp(2, MAX_PLAYERS as u8).max(slot + 1) };
        log!("Net: connected through {}: session \"{}\", we are player {} of {} as \"{}\"", seat.at.map_or(String::from("?"), |a| format!("{}:{}", ip(a.0), a.1)), session, slot + 1, slots, pilot);
        flush();
        NetGame {
            seat,
            peers: (0..MAX_PLAYERS).map(|_| None).collect(),
            pilot: String::from(pilot),
            slot,
            slots,
            session,
            level,
            proxy_status: status::CONNECTED,
            started: ms(),
            states_applied: 0,
            states_bad: 0,
            events_applied: 0,
            events_bad: 0,
            hud: String::new(),
            chat: Vec::new(),
            typing: None,
            beep: false,
            chats_in: 0,
            chats_out: 0,
            ended: Vec::new(),
        }
    }

    /// A level has just been loaded into `g`: make it a network game.
    pub fn begin(&mut self, g: &mut Game) {
        mp::start(g, self.slot, self.slots);
        log!("Net: level started as player {} of {} (session \"{}\")", self.slot + 1, self.slots, self.session);
    }

    /// The link to slot `s`, made (or made again for a new pilot) as needed. `epoch`
    /// `None`: a game of before talking to us verbatim.
    fn peer(&mut self, g: &Game, now: u32, s: u8, epoch: Option<u8>) -> Option<&mut Peer> {
        let i = usize::from(s);
        if s == self.slot || i >= MAX_PLAYERS {
            return None;
        }
        let fresh = match &self.peers[i] {
            None => true,
            Some(p) => epoch.is_some() && p.epoch != epoch,
        };
        if fresh {
            if let Some(mut old) = self.peers[i].take() {
                log!("Net: slot {}: a new pilot ({} left)", s, old.np.peer());
                for l in old.np.summary(now) {
                    self.ended.push(format!("slot {s}: {}", l.trim_start()));
                }
            } else {
                log!("Net: slot {}: a pilot is here{}", s, if epoch.is_none() { " (verbatim, a proxy of before)" } else { "" });
            }
            let mut np = Netplay::new(&self.pilot, now);
            // Our row of the kill list, so a pilot arriving mid-game knows it.
            if let Some(e) = mp::score_row(g) {
                np.send_event(&e);
            }
            self.peers[i] = Some(Peer { np, epoch, srtt: 0.0, rtt_seen: 0 });
            flush();
        }
        self.peers[i].as_mut()
    }

    /// The pilots we have a link to: (slot, link).
    fn links(&self) -> impl Iterator<Item = (u8, &Peer)> {
        self.peers.iter().enumerate().filter_map(|(i, p)| p.as_ref().map(|p| (i as u8, p)))
    }

    /// Once a frame, after the simulation step: the other games' packets into the
    /// engine, the engine's events and (at 20 Hz) the local ship out to every game.
    pub fn pump(&mut self, g: &mut Game) {
        let now = ms();
        let mut inbox: Vec<(Option<(u8, u8)>, Vec<u8>)> = Vec::new();
        self.seat.poll(now, ASK_IN_GAME_MS, |from, p| inbox.push((from, p.to_vec())));
        // The proxy's list of pilots that are up: a link to each (a new epoch: anew).
        if let Some(r) = self.seat.roster.take() {
            for (s, e) in r {
                self.peer(g, now, s, Some(e));
            }
        }
        // A proxy of before says nothing of slots: after a moment with no word of anyone,
        // the other player of a two-player game, verbatim.
        if self.seat.rosters == 0 && self.links().next().is_none() && (now.wrapping_sub(self.started) >= LEGACY_MS || self.seat.direct.is_some()) && self.slot < 2 {
            self.peer(g, now, 1 - self.slot, None);
        }
        let mut heard_chat: Vec<(u8, String)> = Vec::new();
        for (from, p) in inbox {
            let (s, epoch) = match from {
                Some((s, e)) => (s, Some(e)),
                // Verbatim: the other player of a two-player game.
                None => (1 - self.slot.min(1), None),
            };
            let Some(peer) = self.peer(g, now, s, epoch) else { continue };
            let Some(inc) = peer.np.on_packet(now, &p) else { continue };
            if let Some(st) = inc.state {
                if mp::remote_state(g, s, &st) {
                    self.states_applied += 1;
                } else {
                    self.states_bad += 1;
                }
            }
            for e in inc.events {
                if let Some(t) = mp::chat_text(&e) {
                    heard_chat.push((s, t));
                    self.events_applied += 1;
                } else if mp::apply(g, s, &e) {
                    self.events_applied += 1;
                } else {
                    self.events_bad += 1;
                }
            }
        }
        if let Some(h) = self.seat.here.as_ref().filter(|h| h.status != self.proxy_status) {
            log!("Net: the proxy's status is now {} ({}), {} players", h.status, if h.status == status::CONNECTED { "connected" } else { "nobody else is here" }, h.players);
            self.proxy_status = h.status;
        }
        for (s, t) in heard_chat {
            let from = self.peers[usize::from(s)].as_ref().map_or(String::from("?"), |p| String::from(p.np.peer()));
            self.chats_in += 1;
            self.show(now, from, t);
        }
        for t in core::mem::take(&mut self.seat.says) {
            log!("Net: the proxy's console says \"{t}\"");
            self.say(g, &t);
        }
        // Lag per pilot: half its link's round trip, smoothed (1/8 per sample); it
        // includes up to 50 ms of the ack waiting for the next packet, so it errs long.
        for (i, p) in self.peers.iter_mut().enumerate() {
            let Some(p) = p else { continue };
            let st = p.np.link.stats;
            if st.rtt_n != p.rtt_seen {
                p.srtt = if p.rtt_seen == 0 { st.rtt_last as f32 } else { p.srtt + (st.rtt_last as f32 - p.srtt) / 8.0 };
                p.rtt_seen = st.rtt_n;
                mp::set_lag(g, i as u8, p.srtt / 2000.0);
            }
        }
        // Out: the engine's events to every game (reliably), the ship at 20 Hz.
        let events = mp::take_events(g);
        let state = mp::local_state(g);
        let mut lines: Vec<String> = Vec::new();
        for (i, p) in self.peers.iter_mut().enumerate() {
            let Some(p) = p else { continue };
            for e in &events {
                p.np.send_event(e);
            }
            if let Some(pk) = p.np.tick(now, &state) {
                if p.raw() {
                    self.seat.send_raw(&pk);
                } else {
                    self.seat.send_raw(&game_to(i as u8, &pk));
                }
            }
            for l in p.np.take_log() {
                lines.push(format!("slot {}: {}", i, l.trim_start()));
            }
        }
        if !lines.is_empty() {
            for l in lines {
                log!("Net: {}", l);
            }
            flush();
        }
        self.hud = self.kill_list(g, now);
        let keep = self.chat.len().saturating_sub(8);
        self.chat.drain(..keep);
    }

    /// The HUD's kill list: every pilot we have a link to (by slot), then us. One other
    /// pilot: `carc 3  YOU 1` as before; more: short names, `~` after one that left or
    /// went silent, cut to the HUD's width.
    fn kill_list(&self, g: &Game, now: u32) -> String {
        let scores = mp::scores(g);
        let score = |p: u8| scores.get(usize::from(p)).copied();
        let others: Vec<(u8, &Peer)> = self.links().collect();
        let mut s = String::new();
        match (others.as_slice(), score(self.slot)) {
            ([], _) => {
                let _ = core::fmt::Write::write_fmt(&mut s, format_args!("waiting for pilots ({} of {})", 1, self.slots));
            }
            ([(o, p)], m) => {
                let gone = p.gone(now).map_or(String::new(), |g| format!(" ({g})"));
                let _ = match (score(*o), m) {
                    (Some(o), Some(m)) => core::fmt::Write::write_fmt(&mut s, format_args!("{}{} {}  YOU {}", p.np.peer(), gone, o, m)),
                    _ => core::fmt::Write::write_fmt(&mut s, format_args!("{}{} {} MS", p.np.peer(), gone, p.np.link.stats.rtt_last)),
                };
            }
            (many, m) => {
                for width in [8usize, 6, 4, 3, 2] {
                    s.clear();
                    for (o, p) in many {
                        let name: String = p.np.peer().chars().take(width).collect();
                        let _ = core::fmt::Write::write_fmt(&mut s, format_args!("{}{} {}  ", name, if p.gone(now).is_some() { "~" } else { "" }, score(*o).unwrap_or(0)));
                    }
                    let _ = core::fmt::Write::write_fmt(&mut s, format_args!("YOU {}", m.unwrap_or(0)));
                    if s.len() <= HUD_COLS {
                        break;
                    }
                }
            }
        }
        s
    }

    /// Our chat line: to every game, on our HUD.
    fn say(&mut self, g: &mut Game, text: &str) {
        let text = ascent_net::proxyctl::clip(text.trim(), SAY_MAX);
        if text.is_empty() {
            return;
        }
        mp::chat(g, text);
        self.chats_out += 1;
        let me = self.pilot.clone();
        self.show(ms(), me, String::from(text));
    }

    /// A chat line onto the HUD, the log and the proxy's console.
    fn show(&mut self, now: u32, from: String, text: String) {
        log!("Net: chat {}: {}", from, text);
        self.seat.send(&Ctl::ChatEcho { from: from.clone(), text: text.clone() });
        self.chat.push(ChatLine { from, text, at: now });
        self.beep = true;
    }

    /// The chat line's keys (`fly::take_keys`): `;` opens it; then letters type, Backspace
    /// deletes and Enter sends. Esc (the window's QUIT) is the game loop's: `cancel_typing`.
    pub fn chat_keys(&mut self, g: &mut Game, keys: &[(u8, bool)]) {
        let chars = crate::typing::Typing::Chat.keys();
        for &(vk, shift) in keys {
            match self.typing.as_mut() {
                None => {
                    if vk == VK_SAY && !shift {
                        self.typing = Some(String::new());
                    }
                }
                Some(t) => match vk {
                    0x0D => {
                        let t = self.typing.take().unwrap_or_default();
                        self.say(g, &t);
                    }
                    0x08 => {
                        t.pop();
                    }
                    _ if chars.contains(&vk) && t.len() < SAY_MAX => t.push(crate::typing::Typing::char_of(vk, shift)),
                    _ => {}
                },
            }
        }
    }

    /// Esc while typing: the line is dropped (and the Esc menu stays shut).
    pub fn cancel_typing(&mut self) -> bool {
        self.typing.take().is_some()
    }

    /// A chat line came or went since the last call (for the message beep).
    pub fn take_beep(&mut self) -> bool {
        core::mem::take(&mut self.beep)
    }

    /// The HUD's three message lines in a network game: the engine's message, the score
    /// line, the chat lines of the last 7 s and the line being typed, newest at the bottom;
    /// the oldest drop off the top.
    pub fn hud_lines(&self, engine_msg: &str) -> Vec<String> {
        let now = ms();
        let mut v = Vec::with_capacity(8);
        if !engine_msg.is_empty() {
            v.push(String::from(engine_msg));
        }
        v.push(self.hud.clone());
        for c in self.chat.iter().filter(|c| now.wrapping_sub(c.at) < CHAT_MS) {
            wrap(&format!("{}: {}", c.from, c.text), &mut v);
        }
        if let Some(t) = &self.typing {
            // The end of what is typed, if it is long.
            let line = format!("Say: {}_", t);
            let mut cut = line.len().saturating_sub(HUD_COLS);
            while !line.is_char_boundary(cut) {
                cut += 1;
            }
            v.push(String::from(&line[cut..]));
        }
        let drop = v.len().saturating_sub(3);
        v.drain(..drop);
        v
    }

    /// The HUD line: the kill list.
    pub fn hud_line(&self) -> &str {
        &self.hud
    }

    /// States and events from the other games applied to the engine so far, and the
    /// pilots we have a link to (for automated checks).
    pub fn applied(&self) -> (u32, u32, usize) {
        (self.states_applied, self.events_applied, self.links().count())
    }

    /// The seat (the proxy's last word, for the menus and the log).
    pub fn seat(&self) -> &Seat {
        &self.seat
    }

    /// Leaving: BYE to every other game, CANCEL to the proxy, the summary to the log.
    /// The seat comes back for the Games screen.
    pub fn finish(mut self, g: Option<&Game>) -> Seat {
        let now = ms();
        for (i, p) in self.peers.iter_mut().enumerate() {
            let Some(p) = p else { continue };
            for b in p.np.bye(now) {
                if p.raw() {
                    self.seat.send_raw(&b);
                } else {
                    self.seat.send_raw(&game_to(i as u8, &b));
                }
            }
        }
        self.seat.cancel();
        let s = match g.map(mp::scores).filter(|s| !s.is_empty()) {
            Some(sc) => format!("; scores {:?} (we are player {})", sc, self.slot + 1),
            None => String::new(),
        };
        for l in core::mem::take(&mut self.ended) {
            log!("Net: {l}");
        }
        for (i, p) in self.peers.iter_mut().enumerate() {
            let Some(p) = p else { continue };
            for l in p.np.summary(now) {
                log!("Net: slot {i}: {l}");
            }
        }
        log!("Net: engine: {} states and {} events from the other games applied, {} states and {} events refused{}; chat {} lines out, {} in", self.states_applied, self.events_applied, self.states_bad, self.events_bad, s, self.chats_out, self.chats_in);
        flush();
        // The proxy's view from before the game is stale now (it said connected).
        self.seat.result = None;
        self.seat.here = None;
        self.seat.roster = None;
        self.seat.list = None;
        self.seat
    }
}
