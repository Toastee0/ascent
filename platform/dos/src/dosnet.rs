//! Multiplayer on DOS: what the shared netplay code (`crates/ascent-netgame`, the same
//! as the Win95 build's) gets from this platform: the clock (`ticks`), the log (the
//! console and NV1LOG.TXT, committed line by line) and the socket (`inet::Udp` on the
//! packet driver). Also `/NETTEST`, the two-machine link test of docs/MULTIPLAYER.md.

use crate::inet::{self, IpOpts, Udp};
use crate::ticks;
use alloc::boxed::Box;
use alloc::string::String;
use ascent_netgame::{Host, Socket};

pub fn ms() -> u32 {
    (ticks::now_us() / 1000) as u32
}

fn log(s: &str) {
    println!("{}", s);
}

fn flush() {}

/// The shared code's clock and log. Before any `Seat`.
pub fn install_host() {
    ascent_netgame::set_host(Host { ms, log, flush });
}

/// The address settings for this run (command line over ASCENT.CFG), set once by the
/// game before the menus and read by `open_udp`.
struct OptsCell(core::cell::UnsafeCell<Option<IpOpts>>);
unsafe impl Sync for OptsCell {}
static OPTS: OptsCell = OptsCell(core::cell::UnsafeCell::new(None));

pub fn set_ip_opts(o: IpOpts) {
    unsafe { *OPTS.0.get() = Some(o) };
}

fn ip_opts() -> IpOpts {
    unsafe { *OPTS.0.get() }.unwrap_or_else(IpOpts::from_cmdline)
}

/// The shared `Seat`'s socket: UDP on `port` (0: any free one) on the packet driver.
pub fn open_udp(port: u16) -> Result<(Box<dyn Socket>, bool), String> {
    let u = Udp::open(&ip_opts(), port)?;
    Ok((Box::new(NetUdp(u)), true))
}

/// `inet::Udp` as the shared code's socket.
struct NetUdp(Udp);

impl Socket for NetUdp {
    fn send_to(&self, addr: [u8; 4], port: u16, p: &[u8]) {
        self.0.send_to(addr, port, p)
    }

    fn recv_any(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
        self.0.recv_any(buf)
    }
}

/// The subnet's broadcast address, once the stack is up (DISCOVER goes there too).
pub fn subnet_broadcast() -> Option<[u8; 4]> {
    inet::current().and_then(|s| s.subnet_broadcast())
}

/// `/NETTEST /PEER:A.B.C.D [/PORT:31595] [/BIND:N] [/SECS:30] [/NAME:X]`: the
/// `ascent_net::session` test against another machine (the PC side is `cargo run -p
/// ascent-net --example netpeer -- --peer A.B.C.D`), as Win95's `ASCENT95 /nettest`.
pub fn run_nettest() -> u8 {
    ticks::calibrate();
    install_host();
    let (mut peer, mut port, mut bind, mut secs, mut name) = (None, ascent_net::PORT, None, 30u32, String::from("dos"));
    for t in crate::dos::cmdline().split_whitespace() {
        if let Some(v) = t.strip_prefix("/PEER:") {
            peer = crate::pktdrv::parse_ip(v);
        } else if let Some(v) = t.strip_prefix("/PORT:") {
            port = v.parse().unwrap_or(port);
        } else if let Some(v) = t.strip_prefix("/BIND:") {
            bind = v.parse().ok();
        } else if let Some(v) = t.strip_prefix("/SECS:") {
            secs = v.parse().unwrap_or(secs);
        } else if let Some(v) = t.strip_prefix("/NAME:") {
            name = String::from(v);
        }
    }
    println!("Ascent DOS /NETTEST");
    let Some(peer) = peer else {
        println!("nettest: needs /PEER:A.B.C.D");
        println!("RESULT: 0/1 checks passed");
        return 2;
    };
    let cfg = crate::cfg::load().0;
    let o = IpOpts::load(&cfg);
    let udp = match Udp::open(&o, bind.unwrap_or(port)) {
        Ok(u) => u,
        Err(e) => {
            println!("nettest: {e}");
            println!("RESULT: 0/1 checks passed");
            inet::shutdown();
            return 2;
        }
    };
    println!("peer {}:{} (from port {})", inet::ip_text(peer), port, udp.port);
    let mut session = ascent_net::session::Session::new(&name, secs, ms());
    let mut buf = [0u8; 2048];
    while !session.finished() {
        let now = ms();
        for p in session.tick(now) {
            udp.send_to(peer, port, &p);
        }
        while let Some((n, from, _)) = udp.recv_any(&mut buf) {
            if from == peer {
                session.on_packet(ms(), &buf[..n]);
            }
        }
        for l in session.take_log() {
            println!("{}", l);
        }
        ticks::delay_us(2000);
    }
    let (pass, lines) = session.summary(ms());
    for l in lines {
        println!("{}", l);
    }
    if let Some(s) = inet::current() {
        println!("{}", s.driver_line());
    }
    println!("RESULT: {}/1 checks passed", u8::from(pass));
    drop(udp);
    inet::shutdown();
    if pass { 0 } else { 1 }
}

// ------------------------------------------------------------------ the game loop's hooks

use crate::menus::Ctx;
use ascent_engine::game::Game;
use ascent_netgame::game::NetGame;
use ascent_netgame::lobby::NetOpts;
use ascent_netgame::seat::Seat;
use ascent_render::hud::{HudText, HudView};

/// Multiplayer in `game::run_with`, as Win95's `play::run` drives `netplay`: the menu's
/// Multiplayer item or `/NET` / `/DIRECT:` (straight to the Games screen, or the scripted
/// steps in automated runs), the match pumped once a frame, chat on `;`, the kill list
/// and chat lines on the HUD, and back to the Games screen when it ends.
pub struct Mp {
    pub opts: NetOpts,
    pub net: Option<NetGame>,
    /// The Games screen is due (with the seat of the game that just ended).
    lobby: Option<Option<Seat>>,
    /// A network game was played this run, and the most it applied (for RESULT).
    pub played: bool,
    pub best: (u32, u32, usize),
    chat_held: [bool; 256],
}

impl Mp {
    pub fn new() -> Mp {
        Mp { opts: crate::netmenu::parse(), net: None, lobby: None, played: false, best: (0, 0, 0), chat_held: [true; 256] }
    }

    /// `/NET` or `/DIRECT:` on the command line.
    pub fn wanted(&self) -> bool {
        self.opts.wanted
    }

    /// In a network game.
    pub fn on(&self) -> bool {
        self.net.is_some()
    }

    /// The Games screen next (the main menu's Multiplayer, or `/NET`).
    pub fn open_lobby(&mut self) {
        self.lobby = Some(None);
    }

    /// Automated `/NET`: the scripted steps; true if a game is on.
    pub fn scripted(&mut self, cx: Option<&mut Ctx>, cfg: &crate::cfg::Config, secs: u32) -> bool {
        self.net = crate::netmenu::scripted(cx, cfg, &self.opts, secs);
        self.played |= self.net.is_some();
        self.net.is_some()
    }

    /// The Games screen if it is due. `Some(Some(level index))`: a network game on that
    /// level; `Some(None)`: back to the main menu; `None`: nothing was due.
    pub fn lobby_due(&mut self, cx: &mut Ctx, cfg: &mut crate::cfg::Config, normal_levels: usize, nlev: usize) -> Option<Option<usize>> {
        let seat = self.lobby.take()?;
        self.net = crate::netmenu::run(cx, cfg, &self.opts, normal_levels, seat);
        let n = self.net.as_ref()?;
        self.played = true;
        let lv = n.level.map_or(0, |l| if l > 0 { (l as usize - 1).min(normal_levels - 1) } else { (normal_levels + (-i32::from(l)) as usize - 1).min(nlev - 1) });
        println!("Multiplayer: a network game on level {} as player {}", lv + 1, n.slot + 1);
        chat_reset(&mut self.chat_held);
        Some(Some(lv))
    }

    /// A level is up: make it a network game.
    pub fn begin(&mut self, g: &mut Game) {
        if let Some(n) = self.net.as_mut() {
            n.begin(g);
        }
    }

    /// Esc while typing a chat line drops the line (true: the Esc menu stays shut).
    pub fn esc(&mut self) -> bool {
        self.net.as_mut().is_some_and(|n| n.cancel_typing())
    }

    /// The chat line is open (the ship flies on with no input).
    pub fn typing(&self) -> bool {
        self.net.as_ref().is_some_and(|n| n.typing.is_some())
    }

    /// This frame's keys to the chat line (`;` opens it). True in a network game: the
    /// typed keys are not cheats there.
    pub fn keys(&mut self, g: &mut Game) -> bool {
        let Some(n) = self.net.as_mut() else { return false };
        let shift = vk::key(vk::VK_SHIFT);
        let mut keys: alloc::vec::Vec<(u8, bool)> = alloc::vec::Vec::new();
        // Edge-detected over every key the chat line takes, plus `;` and Enter.
        for k in ascent_netgame::typing::Typing::Chat.keys().into_iter().chain([0x0D]) {
            let down = vk::key(k);
            if down && !self.chat_held[usize::from(k)] {
                keys.push((k, shift));
            }
            self.chat_held[usize::from(k)] = down;
        }
        n.chat_keys(g, &keys);
        true
    }

    /// After the step: the other games in, ours out. True: a chat line came or went (the
    /// HUD message sound).
    pub fn pump(&mut self, g: &mut Game) -> bool {
        let Some(n) = self.net.as_mut() else { return false };
        n.pump(g);
        let a = n.applied();
        self.best = (self.best.0.max(a.0), self.best.1.max(a.1), self.best.2.max(a.2));
        n.take_beep()
    }

    /// The HUD's message lines: the engine's message, the kill list, the chat.
    pub fn hud(&self, g: &Game, v: &mut HudView) {
        if let Some(n) = &self.net {
            let lines = n.hud_lines(g.hud().message.as_str());
            v.messages = Default::default();
            for (m, l) in v.messages.iter_mut().zip(&lines) {
                *m = HudText::new(l);
            }
        }
    }

    /// Leaving a network game (Abort, or the end of the run): BYE to the others, CANCEL
    /// to the proxy, the summary to the log. `lobby`: back to the Games screen.
    pub fn finish(&mut self, g: Option<&Game>, lobby: bool) -> bool {
        let Some(n) = self.net.take() else { return false };
        let a = n.applied();
        self.best = (self.best.0.max(a.0), self.best.1.max(a.1), self.best.2.max(a.2));
        let seat = n.finish(g);
        if lobby {
            self.lobby = Some(Some(seat));
        }
        true
    }

    /// The end of the run: the network's numbers, the packet driver released.
    pub fn shutdown(&mut self, g: Option<&Game>) {
        self.finish(g, false);
        inet::shutdown();
    }
}

impl Default for Mp {
    fn default() -> Self {
        Mp::new()
    }
}

/// Every key counts as held until it has been seen up (no stray `;` from the menus).
fn chat_reset(held: &mut [bool; 256]) {
    *held = [true; 256];
}

/// Descent's `SOUND_HUD_MESSAGE`, played for each chat line.
pub const SOUND_HUD_MESSAGE: u16 = ascent_netgame::game::SOUND_HUD_MESSAGE;

use crate::vk;
