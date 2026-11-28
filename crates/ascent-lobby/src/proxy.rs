//! The Ascent Proxy: one per site, on a modern PC next to the classic machines.
//!
//! Configless: it knows the lobby's name and waits on the LAN; the game does the choosing
//! through its control messages (`ascent_net::proxyctl`: list, host, join, cancel).
//!
//! Sockets:
//! - **LAN** (31595): the games' side. Every game machine (each source address) gets its
//!   own **seat**, up to [`MAX_SEATS`]: its own role (idle, hosting, joining, connected),
//!   game id, hub registration and peer path, so several machines behind one proxy can
//!   each host or join a different game at once.
//! - **WAN**, one per seat (seat 0 on 31596, the port to forward on a strict NAT; the
//!   others on any free port): the internet side, used both for the hub and for that
//!   seat's peer proxy, so the NAT mapping the hub sees is the one the peer punches toward.
//!
//! A seat has a **peer** per other member of its game (up to 7), each its own pair with
//! its own token (from the hub's PEER) and path: direct after a punch, RELAY through the
//! hub when no direct path opened within the punch timeout, or local (LAN client to LAN
//! client) when the other member is another seat of this proxy. Between proxies each
//! pair's path carries the game datagram verbatim. Between the proxy and a game of the
//! N-player kind (its DISCOVER says so) datagrams carry a slot: GAME_TO from the game
//! (to one slot, or every peer), GAME_FROM to it (from slot, epoch), and ROSTER tells it
//! which slots are up. A game of before gets the datagrams verbatim, and what it sends
//! goes to every peer (two-player games). The proxy never parses a game payload beyond
//! its kind (a BYE passing through ends that peer): the games run an `ascent_net::Link`
//! per pair end to end.
//!
//! The command line can still give seat 0 a fixed role (`--host`, `--join`, `--peer`);
//! the first game machine heard takes that seat.
//!
//! Each socket has a reader thread feeding one channel; the main loop owns all state
//! and wakes on the first packet, so forwarding adds no polling delay.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ascent_net::netplay::{self, ProxyHere};
use ascent_net::proxyctl::{self, result, status, Ctl, CtlResult, HostReq, JoinReq, ListedGame};

use crate::game::{self, SLOT_UNKNOWN};
use crate::{deny, GameInfo, Msg};

/// Heartbeat (HOST again) and joiner KEEPALIVE period.
const HEARTBEAT: Duration = Duration::from_secs(5);
/// How often HOST or JOIN is resent until the hub answers.
const RETRY: Duration = Duration::from_secs(1);
const PUNCH_EVERY: Duration = Duration::from_millis(200);
/// With a path open and no game traffic, something every this often keeps NATs open.
const KEEPALIVE: Duration = Duration::from_secs(2);
/// A peer silent this long is gone.
const PEER_QUIET: Duration = Duration::from_secs(30);
/// A hub silent this long gets its name looked up again (its WAN address may have moved).
const HUB_QUIET: Duration = Duration::from_secs(15);
/// Seats a proxy serves at once; one more game machine gets CTL_RESULT busy.
pub const MAX_SEATS: usize = 8;
/// Players in one game (Descent's 8; the engine's `MAX_PLAYERS`).
pub const MAX_PLAYERS: usize = 8;
/// A game machine silent this long gives up its seat (it DISCOVERs every 500 ms in the
/// menus and every 3 s in a match).
pub const SEAT_QUIET: Duration = Duration::from_secs(30);
/// An idle seat asks the hub for the list this often, to know it is there.
const HUB_PING: Duration = Duration::from_secs(2);
/// No hub answer for this long: an idle seat reports status 4, a request fails.
const HUB_DOWN: Duration = Duration::from_secs(5);
/// A LIST_REQ waits this long for the hub before LIST_REPLY says it is unreachable.
const LIST_WAIT: Duration = Duration::from_secs(2);
/// A join the host hasn't taken in this long fails ("game gone").
const JOIN_WAIT: Duration = Duration::from_secs(15);
/// A request repeated within this long of its failure gets the same answer, not a retry
/// (the game resends every second until it sees an answer).
const FAIL_MEMORY: Duration = Duration::from_secs(3);
/// CONSOLE_SAY is resent this often until the game echoes it, at most `SAY_TRIES` times.
const SAY_EVERY: Duration = Duration::from_millis(300);
const SAY_TRIES: u8 = 3;
const LOG_KEEP: usize = 500;
/// A peer whose game said BYE is dropped this long after.
const BYE_LINGER: Duration = Duration::from_millis(500);

#[derive(Clone, Debug)]
pub enum Role {
    /// Configless: the game says what to do.
    Idle,
    /// Open a game on the hub.
    Host { name: String, level: i8, mode: u8, slots: u8, password: String },
    /// Join a game listed on the hub.
    Join { game_id: u32, password: String },
    /// No hub: punch straight at a known proxy (LAN tests). `host` decides the slot.
    Peer { addr: SocketAddr, host: bool, name: String },
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Seat 0's role from the command line; `Idle` for the configless proxy.
    pub role: Role,
    /// `host:port`; looked up at start and again whenever the hub goes quiet.
    pub hub: String,
    pub lan_bind: SocketAddr,
    /// Seat 0's WAN socket; the other seats bind the same address with port 0.
    pub wan_bind: SocketAddr,
    /// Always go through the hub's relay.
    pub relay_only: bool,
    /// Test switch: behave as behind a NAT that lets nothing direct through (send no
    /// punches, drop direct packets), to exercise the relay fallback.
    pub no_direct: bool,
    pub punch_timeout: Duration,
    /// The pilot name for a command-line join.
    pub player: String,
    /// Log to stderr (the log is always kept for [`Proxy::log`]).
    pub log: bool,
    /// Also append the log to this file.
    pub log_file: Option<std::path::PathBuf>,
}

impl Config {
    pub fn new(role: Role) -> Config {
        Config {
            role,
            hub: crate::DEFAULT_HUB.into(),
            lan_bind: SocketAddr::from(([0, 0, 0, 0], ascent_net::PORT)),
            wan_bind: SocketAddr::from(([0, 0, 0, 0], crate::WAN_PORT)),
            relay_only: false,
            no_direct: false,
            punch_timeout: Duration::from_secs(3),
            player: "player".into(),
            log: true,
            log_file: None,
        }
    }
}

/// How a seat's peer is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    None,
    Direct(SocketAddr),
    Relay,
    /// The other side is seat n of this proxy: LAN client to LAN client.
    Local(usize),
}

/// One seat, for the console, the tray and tests.
#[derive(Clone, Debug)]
pub struct SeatStatus {
    pub index: usize,
    /// The game machine in it (`None`: a command-line seat no game has taken yet).
    pub client: Option<SocketAddr>,
    /// PROXY_HERE status (`proxyctl::status`).
    pub status: u8,
    pub slot: u8,
    pub players: u8,
    pub name: String,
    pub game_id: Option<u32>,
    /// The lowest up slot's path (see `peers` for all of them).
    pub path: Path,
    /// Every other member reached: (its slot, the path to it).
    pub peers: Vec<(u8, Path)>,
    /// The game's size.
    pub slots: u8,
    pub wan: SocketAddr,
    /// Game datagrams moved each way, and ones dropped for lack of a peer.
    pub to_peer: u64,
    pub to_game: u64,
    pub dropped: u64,
}

impl SeatStatus {
    pub fn state_name(&self) -> &'static str {
        state_name(self.status)
    }
}

pub fn state_name(s: u8) -> &'static str {
    match s {
        status::IDLE => "idle",
        status::HOSTING => "hosting",
        status::CONNECTED => "connected",
        status::JOINING => "joining",
        status::HUB_UNREACHABLE => "hub unreachable",
        _ => "?",
    }
}

/// What the proxy is doing.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub seats: Vec<SeatStatus>,
    pub hub: Option<SocketAddr>,
    /// Set when the proxy gave up (a command-line join denied); the binary exits with it.
    pub failed: Option<String>,
}

impl Status {
    pub fn seat(&self, i: usize) -> Option<&SeatStatus> {
        self.seats.iter().find(|s| s.index == i)
    }

    /// The whole proxy in a word or two, for the tray: the busiest seat's state.
    pub fn summary(&self) -> &'static str {
        let rank = |s: u8| [0, 2, 4, 3, 1][usize::from(s.min(4))];
        self.seats.iter().map(|s| s.status).max_by_key(|&s| rank(s)).map_or("idle", state_name)
    }
}

/// Typed at the proxy's console.
#[derive(Clone, Debug)]
pub enum Command {
    /// A chat line: to every connected game (or every game, if none is connected).
    Say(String),
}

/// The proxy's log: stderr, an optional file, and the last lines for the console.
pub struct Log {
    lines: Mutex<VecDeque<String>>,
    total: AtomicU64,
    echo: bool,
    file: Option<Mutex<std::fs::File>>,
    t0: Instant,
}

impl Log {
    fn new(echo: bool, file: Option<&std::path::Path>) -> Log {
        let file = file.and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok()).map(Mutex::new);
        Log { lines: Mutex::new(VecDeque::new()), total: AtomicU64::new(0), echo, file, t0: Instant::now() }
    }

    pub fn say(&self, s: std::fmt::Arguments) {
        let t = self.t0.elapsed();
        let line = format!("[{:4}.{:03}] {s}", t.as_secs(), t.subsec_millis());
        if self.echo {
            eprintln!("{line}");
        }
        if let Some(f) = &self.file {
            let _ = writeln!(f.lock().unwrap(), "{line}");
        }
        let mut l = self.lines.lock().unwrap();
        if l.len() == LOG_KEEP {
            l.pop_front();
        }
        l.push_back(line);
        self.total.fetch_add(1, Ordering::Relaxed);
    }

    /// Lines logged so far (changes whenever a line is added).
    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// The last `n` lines, oldest first.
    pub fn recent(&self, n: usize) -> Vec<String> {
        let l = self.lines.lock().unwrap();
        l.iter().skip(l.len().saturating_sub(n)).cloned().collect()
    }
}

/// One other member of the seat's game: its own token (the pair's), path and timers.
struct Peer {
    token: u32,
    /// Its player slot in the game.
    slot: u8,
    /// Changes whenever a new pilot takes `slot` (GAME_FROM and ROSTER tell the game,
    /// which then starts a fresh link for it).
    epoch: u8,
    /// Addresses to punch: the public one the hub saw, then the LAN one.
    candidates: Vec<SocketAddr>,
    path: Path,
    started: Instant,
    last_punch: Option<Instant>,
    heard: Instant,
    /// Last datagram sent to the peer; `None` sends a keepalive at once, which is how
    /// a side that moves to the relay tells the other one to follow.
    sent: Option<Instant>,
    /// Its game said BYE (seen passing through): the peer is dropped [`BYE_LINGER`]
    /// later, once the game's repeats are through.
    bye: Option<Instant>,
}

/// A host or join request from the game, to recognise its repeats.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Req {
    Host(HostReq),
    Join(JoinReq),
}

struct Seat {
    client: Option<SocketAddr>,
    client_heard: Instant,
    role: Role,
    /// The role came from the game (not the command line): failures and timeouts send it
    /// back to idle instead of ending the proxy.
    controlled: bool,
    player: String,
    game_id: Option<u32>,
    slot: u8,
    /// The game's size (players), from HOST or PEER; 2 until known.
    slots: u8,
    name: String,
    /// One per other member reached so far (up to 7).
    peers: Vec<Peer>,
    /// The game speaks GAME_TO / GAME_FROM (its DISCOVER said so, or it sent GAME_TO):
    /// what it gets is wrapped with the sender's slot, and it gets ROSTER.
    slotted: bool,
    /// The join's token (the pair with the host), for KEEPALIVE.
    join_token: Option<u32>,
    /// A joiner's path to the host has been up (it plays from then on).
    started: bool,
    epoch_next: u8,
    /// The last ROSTER the game was sent.
    roster_sent: Option<Vec<(u8, u8)>>,
    /// Last message from the hub on this seat's socket, last one to it.
    hub_heard: Option<Instant>,
    hub_sent: Option<Instant>,
    /// Since when this seat has wanted to hear the hub (idle with a game, or joining).
    ping_since: Option<Instant>,
    req: Option<Req>,
    req_at: Instant,
    /// The answer to the current request, once there is one (resent on a repeat).
    result: Option<CtlResult>,
    last_fail: Option<(Req, CtlResult, Instant)>,
    list_pending: Option<Instant>,
    /// A console line on its way to the game: text, last sent, tries.
    say: Option<(String, Option<Instant>, u8)>,
    to_peer: u64,
    to_game: u64,
    dropped: u64,
}

impl Seat {
    fn new(now: Instant, role: Role, controlled: bool, player: String) -> Seat {
        let slots = match &role {
            Role::Host { slots, .. } => *slots,
            _ => 2,
        };
        let (name, slot) = match &role {
            Role::Host { name, .. } => (name.clone(), 0),
            Role::Peer { host, name, .. } => (name.clone(), if *host { 0 } else { 1 }),
            Role::Idle | Role::Join { .. } => (String::new(), SLOT_UNKNOWN),
        };
        Seat {
            client: None,
            client_heard: now,
            role,
            controlled,
            player,
            game_id: None,
            slot,
            slots,
            name,
            peers: Vec::new(),
            slotted: false,
            join_token: None,
            started: false,
            epoch_next: 0,
            roster_sent: None,
            hub_heard: None,
            hub_sent: None,
            ping_since: None,
            req: None,
            req_at: now,
            result: None,
            last_fail: None,
            list_pending: None,
            say: None,
            to_peer: 0,
            to_game: 0,
            dropped: 0,
        }
    }

    /// The path of the lowest slot that is up (else of the first peer): one word for the
    /// tray and the tests of two-player games.
    fn path(&self) -> Path {
        let up = self.peers.iter().filter(|p| p.path != Path::None).min_by_key(|p| p.slot);
        up.or(self.peers.first()).map_or(Path::None, |p| p.path)
    }

    fn up(&self) -> impl Iterator<Item = &Peer> {
        self.peers.iter().filter(|p| p.path != Path::None)
    }

    fn joiner(&self) -> bool {
        matches!(self.role, Role::Join { .. } | Role::Peer { host: false, .. })
    }

    fn host_up(&self) -> bool {
        self.up().any(|p| p.slot == 0)
    }

    /// Game traffic flows: some peer is up (for a joiner: once its path to the host has
    /// been up, so it doesn't start on a member alone).
    fn connected(&self) -> bool {
        self.up().next().is_some() && (!self.joiner() || self.started || self.host_up())
    }

    /// The hub has nothing to do for a two-player game whose path is direct or local.
    /// Bigger games keep their heartbeat and keepalives all along: the hub keeps the
    /// slots (a free one can be taken, a quiet member's freed).
    fn hub_free(&self) -> bool {
        self.slots <= 2 && !self.peers.is_empty() && self.peers.iter().all(|p| matches!(p.path, Path::Direct(_) | Path::Local(_)))
    }

    /// The peers that are up, (slot, epoch), by slot.
    fn roster(&self) -> Vec<(u8, u8)> {
        let mut r: Vec<(u8, u8)> = self.up().map(|p| (p.slot, p.epoch)).collect();
        r.sort_unstable();
        r
    }

    /// The peer a WAN datagram from `from` belongs to: the one whose direct path it is,
    /// else (before the path opened) one with it among its candidates.
    fn peer_from(&self, from: SocketAddr) -> Option<usize> {
        self.peers.iter().position(|p| p.path == Path::Direct(from)).or_else(|| {
            self.peers.iter().position(|p| matches!(p.path, Path::None | Path::Relay) && p.candidates.contains(&from))
        })
    }

    fn hub_down(&self, now: Instant) -> bool {
        self.ping_since.is_some_and(|s| {
            let last = self.hub_heard.filter(|h| *h > s).unwrap_or(s);
            now.duration_since(last) >= HUB_DOWN
        })
    }

    fn status(&self, now: Instant) -> u8 {
        let connected = self.connected();
        match &self.role {
            Role::Idle if self.hub_down(now) => status::HUB_UNREACHABLE,
            Role::Idle => status::IDLE,
            _ if connected => status::CONNECTED,
            Role::Host { .. } if self.game_id.is_some() => status::HOSTING,
            Role::Host { .. } => status::IDLE,
            Role::Join { .. } => status::JOINING,
            Role::Peer { host: true, .. } => status::HOSTING,
            Role::Peer { .. } => status::JOINING,
        }
    }

    fn players(&self) -> u8 {
        match (&self.role, self.connected()) {
            (_, true) => 1 + self.up().count() as u8,
            (Role::Idle, _) => 0,
            _ => 1,
        }
    }

    fn proxy_here(&self, now: Instant) -> Vec<u8> {
        let session = crate::clip(&self.name, crate::NAME_MAX).to_string();
        ProxyHere { status: self.status(now), slot: self.slot, players: self.players(), session }.packet()
    }

    /// Whether the seat wants the hub's ear (for pings and DNS lookups).
    fn wants_hub(&self) -> bool {
        match &self.role {
            Role::Peer { .. } => false,
            Role::Idle => self.client.is_some() || self.list_pending.is_some(),
            _ => !self.hub_free(),
        }
    }
}

enum Ev {
    Lan(SocketAddr, Vec<u8>),
    Wan(usize, SocketAddr, Vec<u8>),
    Cmd(Command),
}

pub struct Proxy {
    cfg: Config,
    lan: UdpSocket,
    wans: Vec<Option<UdpSocket>>,
    seats: Vec<Option<Seat>>,
    hub: Option<SocketAddr>,
    /// Last message from the hub on any socket (for looking its name up again).
    hub_heard: Option<Instant>,
    resolving: Option<Receiver<Option<SocketAddr>>>,
    last_resolve: Option<Instant>,
    /// This machine's address toward the internet: the IP half of every seat's LAN endpoint.
    lan_ip: Ipv4Addr,
    /// Session tokens that ended here: a late PEER for one is ignored.
    dead: VecDeque<u32>,
    tx: Sender<Ev>,
    rx: Option<Receiver<Ev>>,
    readers: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    failed: Option<String>,
    shared: Arc<Mutex<Status>>,
    log: Arc<Log>,
}

/// Looks up `host:port`, IPv4 only.
pub fn resolve(hub: &str) -> io::Result<SocketAddr> {
    hub.to_socket_addrs()?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no IPv4 address for {hub}")))
}

/// This machine's address on the interface that routes to `to` (a connected UDP socket
/// picks it; nothing is sent).
fn local_ip_toward(to: SocketAddr) -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect(to).ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

/// This machine's IPv4 addresses a LAN game can reach: the one toward the internet
/// first, then the rest the host name resolves to (no loopback, no link-local).
pub fn lan_ips() -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = local_ip_toward(SocketAddr::from(([1, 1, 1, 1], 53))).into_iter().collect();
    let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "localhost".into());
    if let Ok(addrs) = (host.as_str(), 0).to_socket_addrs() {
        for a in addrs {
            if let SocketAddr::V4(a) = a {
                let ip = *a.ip();
                if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() && !v.contains(&ip) {
                    v.push(ip);
                }
            }
        }
    }
    v
}

fn bye_packets() -> Vec<Vec<u8>> {
    let mut l = ascent_net::Link::new();
    (0..3).map(|_| l.build(0, ascent_net::kind::BYE, &[])).collect()
}

fn deny_result(reason: u8) -> u8 {
    match reason {
        deny::BAD_PASSWORD => result::WRONG_PASSWORD,
        deny::RATE_LIMITED => result::RATE_LIMITED,
        _ => result::GONE_OR_FULL,
    }
}

impl Proxy {
    pub fn new(cfg: Config) -> io::Result<Proxy> {
        let lan = UdpSocket::bind(cfg.lan_bind)?;
        lan.set_broadcast(true)?;
        let wan0 = UdpSocket::bind(cfg.wan_bind)?;
        // A command-line host or join can't do anything without the hub: fail now. The
        // configless proxy looks it up in the background and keeps trying.
        let hub = match &cfg.role {
            Role::Peer { .. } => None,
            Role::Idle => cfg.hub.parse().ok(),
            _ => Some(resolve(&cfg.hub)?),
        };
        let toward = match &cfg.role {
            Role::Peer { addr, .. } => *addr,
            _ => hub.unwrap_or(SocketAddr::from(([1, 1, 1, 1], 53))),
        };
        let lan_ip = match cfg.wan_bind {
            SocketAddr::V4(a) if !a.ip().is_unspecified() => *a.ip(),
            _ => local_ip_toward(toward).unwrap_or(Ipv4Addr::LOCALHOST),
        };
        let (tx, rx) = mpsc::channel();
        let now = Instant::now();
        let log = Arc::new(Log::new(cfg.log, cfg.log_file.as_deref()));
        let mut p = Proxy {
            lan,
            wans: (0..MAX_SEATS).map(|_| None).collect(),
            seats: (0..MAX_SEATS).map(|_| None).collect(),
            hub,
            hub_heard: None,
            resolving: None,
            last_resolve: None,
            lan_ip,
            dead: VecDeque::new(),
            tx,
            rx: Some(rx),
            readers: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            failed: None,
            shared: Arc::new(Mutex::new(Status::default())),
            log,
            cfg,
        };
        p.start_reader(p.lan.try_clone()?, None)?;
        p.start_reader(wan0.try_clone()?, Some(0))?;
        p.wans[0] = Some(wan0);
        if !matches!(p.cfg.role, Role::Idle) {
            p.seats[0] = Some(Seat::new(now, p.cfg.role.clone(), false, p.cfg.player.clone()));
            if let Role::Peer { addr, .. } = p.cfg.role {
                p.start_peer(0, now, 0, if matches!(p.cfg.role, Role::Peer { host: true, .. }) { 1 } else { 0 }, vec![addr]);
            }
        }
        p.publish(now);
        Ok(p)
    }

    pub fn lan_addr(&self) -> SocketAddr {
        self.lan.local_addr().expect("bound")
    }

    /// Seat 0's WAN socket.
    pub fn wan_addr(&self) -> SocketAddr {
        self.wans[0].as_ref().expect("bound").local_addr().expect("bound")
    }

    pub fn status(&self) -> Arc<Mutex<Status>> {
        self.shared.clone()
    }

    pub fn log(&self) -> Arc<Log> {
        self.log.clone()
    }

    /// Sends lines from the console into the running proxy.
    pub fn commands(&self) -> Sender<Command> {
        let (tx, rx) = mpsc::channel::<Command>();
        let ev = self.tx.clone();
        std::thread::spawn(move || {
            for c in rx {
                if ev.send(Ev::Cmd(c)).is_err() {
                    break;
                }
            }
        });
        tx
    }

    /// Setting it stops [`Proxy::run`].
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    fn say(&self, s: std::fmt::Arguments) {
        self.log.say(s);
    }

    fn start_reader(&mut self, sock: UdpSocket, wan: Option<usize>) -> io::Result<()> {
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let (tx, stop) = (self.tx.clone(), self.stop.clone());
        self.readers.push(std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while !stop.load(Ordering::Relaxed) {
                if let Ok((n, from)) = sock.recv_from(&mut buf) {
                    let p = buf[..n].to_vec();
                    let ev = match wan {
                        None => Ev::Lan(from, p),
                        Some(i) => Ev::Wan(i, from, p),
                    };
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
                // Errors: timeouts, and Windows' ICMP "port unreachable" from a peer
                // that isn't up yet. Neither matters.
            }
        }));
        Ok(())
    }

    /// Seat `i`'s WAN socket, bound on first use.
    fn ensure_wan(&mut self, i: usize) -> io::Result<()> {
        if self.wans[i].is_none() {
            let mut a = self.cfg.wan_bind;
            a.set_port(0);
            let s = UdpSocket::bind(a)?;
            self.start_reader(s.try_clone()?, Some(i))?;
            self.wans[i] = Some(s);
        }
        Ok(())
    }

    fn wan(&self, i: usize) -> &UdpSocket {
        self.wans[i].as_ref().expect("seat socket")
    }

    fn lan_ep(&self, i: usize) -> SocketAddrV4 {
        SocketAddrV4::new(self.lan_ip, self.wan(i).local_addr().map_or(0, |a| a.port()))
    }

    fn seat(&mut self, i: usize) -> &mut Seat {
        self.seats[i].as_mut().expect("seat")
    }

    fn who(&self, i: usize) -> String {
        match self.seats[i].as_ref().and_then(|s| s.client) {
            Some(c) => format!("seat {i} ({c})"),
            None => format!("seat {i}"),
        }
    }

    /// Runs until the stop flag is set or the proxy gives up (`Status::failed`).
    pub fn run(&mut self) -> io::Result<()> {
        let rx = self.rx.take().expect("run once");
        self.say(format_args!("LAN {} (game side), WAN {} (hub and peer), own LAN endpoint {}", self.lan_addr(), self.wan_addr(), self.lan_ep(0)));
        match self.hub {
            Some(h) => self.say(format_args!("hub {} = {h}", self.cfg.hub)),
            None if !matches!(self.cfg.role, Role::Peer { .. }) => self.say(format_args!("hub {} (looking it up)", self.cfg.hub)),
            None => {}
        }
        while !self.stop.load(Ordering::Relaxed) && self.failed.is_none() {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(ev) => {
                    let now = Instant::now();
                    match ev {
                        Ev::Lan(from, p) => self.on_lan(now, from, &p),
                        Ev::Wan(i, from, p) => self.on_wan(i, now, from, &p),
                        Ev::Cmd(c) => self.on_command(now, c),
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let now = Instant::now();
            self.tick(now);
            self.publish(now);
        }
        self.farewell();
        self.stop.store(true, Ordering::Relaxed);
        for r in self.readers.drain(..) {
            let _ = r.join();
        }
        self.publish(Instant::now());
        Ok(())
    }

    /// Runs on its own thread; the handle reads the status and stops it.
    pub fn spawn(mut self) -> ProxyHandle {
        let (lan, wan, status, stop, log, commands) = (self.lan_addr(), self.wan_addr(), self.status(), self.stop_flag(), self.log(), self.commands());
        let thread = std::thread::spawn(move || {
            let _ = self.run();
        });
        ProxyHandle { lan, wan, status, stop, log, commands, thread: Some(thread) }
    }

    fn publish(&self, now: Instant) {
        let seats = (0..MAX_SEATS)
            .filter_map(|i| {
                let s = self.seats[i].as_ref()?;
                Some(SeatStatus {
                    index: i,
                    client: s.client,
                    status: s.status(now),
                    slot: s.slot,
                    players: s.players(),
                    name: s.name.clone(),
                    game_id: s.game_id,
                    path: s.path(),
                    peers: s.peers.iter().map(|p| (p.slot, p.path)).collect(),
                    slots: s.slots,
                    wan: self.wans[i].as_ref().and_then(|w| w.local_addr().ok()).unwrap_or(self.cfg.wan_bind),
                    to_peer: s.to_peer,
                    to_game: s.to_game,
                    dropped: s.dropped,
                })
            })
            .collect();
        *self.shared.lock().unwrap() = Status { seats, hub: self.hub, failed: self.failed.clone() };
    }

    /// Goodbyes on the way out: BYE to every peer game, idle to every own game.
    fn farewell(&mut self) {
        let now = Instant::now();
        for i in 0..MAX_SEATS {
            if self.seats[i].as_ref().is_some_and(Seat::connected) {
                self.say(format_args!("{}: leaving the session (BYE to the other games)", self.who(i)));
                for b in bye_packets() {
                    self.forward(i, now, &b, ascent_net::kind::ALL_SLOTS);
                }
            }
            if self.seats[i].is_some() {
                self.leave_hub(i);
            }
        }
        for i in 0..MAX_SEATS {
            if let Some(c) = self.seats[i].as_ref().and_then(|s| s.client) {
                let s = self.seat(i);
                s.peers.clear();
                s.role = Role::Idle;
                let p = s.proxy_here(now);
                let _ = self.lan.send_to(&p, c);
            }
        }
    }

    fn to_hub(&self, i: usize, m: &Msg) {
        if let Some(h) = self.hub {
            let _ = self.wan(i).send_to(&m.encode(), h);
        }
    }

    fn to_client(&self, i: usize, p: &[u8]) {
        if let Some(c) = self.seats[i].as_ref().and_then(|s| s.client) {
            let _ = self.lan.send_to(p, c);
        }
    }

    fn send_result(&mut self, i: usize, code: u8, game_id: u32, msg: &str) -> CtlResult {
        let r = CtlResult { code, game_id, msg: msg.into() };
        self.to_client(i, &Ctl::Result(r.clone()).packet());
        r
    }

    /// A peer for seat `i`: the member in `slot`, reached through the pair `token`. A
    /// different pilot already in that slot (it left, someone else took it) is replaced.
    fn start_peer(&mut self, i: usize, now: Instant, token: u32, slot: u8, mut candidates: Vec<SocketAddr>) {
        candidates.dedup();
        let relay = self.cfg.relay_only && self.hub.is_some();
        let s = self.seat(i);
        let epoch = s.epoch_next;
        s.epoch_next = s.epoch_next.wrapping_add(1);
        let old: Vec<u32> = s.peers.iter().filter(|p| p.slot == slot && p.token != token).map(|p| p.token).collect();
        s.peers.retain(|p| p.slot != slot);
        s.peers.push(Peer {
            token,
            slot,
            epoch,
            candidates,
            path: if relay { Path::Relay } else { Path::None },
            started: now,
            last_punch: None,
            heard: now,
            sent: None,
            bye: None,
        });
        for t in old {
            self.bury(t);
        }
        // Both ends of this pair on this proxy: no punching, the LAN carries it.
        if token != 0 {
            let other = (0..MAX_SEATS).find(|&j| j != i && self.seats[j].as_ref().is_some_and(|s| s.peers.iter().any(|p| p.token == token)));
            if let Some(j) = other {
                self.say(format_args!("{} and {} are in the same game: routing between them on the LAN", self.who(i), self.who(j)));
                for (a, b) in [(i, j), (j, i)] {
                    if let Some(p) = self.seat(a).peers.iter_mut().find(|p| p.token == token) {
                        p.path = Path::Local(b);
                    }
                }
            }
        }
    }

    /// A pair's token that ended here: a late PEER for it is ignored.
    fn bury(&mut self, token: u32) {
        if token != 0 && !self.dead.contains(&token) {
            self.dead.push_back(token);
            if self.dead.len() > 256 {
                self.dead.pop_front();
            }
        }
    }

    /// Tells the hub this seat leaves its game (a member's slot is free again, a host's
    /// game closes).
    fn leave_hub(&mut self, i: usize) {
        let s = self.seat(i);
        if let (Some(game_id), Role::Host { .. } | Role::Join { .. }) = (s.game_id, &s.role) {
            self.to_hub(i, &Msg::Leave { game_id });
        }
    }

    /// Ends seat `i`'s session (if any) and forgets its request.
    fn end_session(&mut self, i: usize) {
        self.leave_hub(i);
        let s = self.seat(i);
        let tokens: Vec<u32> = s.peers.drain(..).map(|p| p.token).collect();
        s.game_id = None;
        s.req = None;
        s.result = None;
        s.hub_sent = None;
        s.join_token = None;
        s.started = false;
        s.roster_sent = None;
        for t in tokens {
            self.bury(t);
        }
    }

    /// Back to idle (the game's CANCEL, a failure, a session that ended).
    fn go_idle(&mut self, i: usize, now: Instant, why: &str) {
        self.say(format_args!("{}: {why}; idle", self.who(i)));
        self.end_session(i);
        let s = self.seat(i);
        s.role = Role::Idle;
        s.controlled = true;
        s.slot = SLOT_UNKNOWN;
        s.slots = 2;
        s.name.clear();
        // A fresh grace period before "hub unreachable" (a direct session left the hub
        // quiet on purpose).
        s.ping_since = Some(now);
    }

    /// A request failed: tell the game, remember the answer for its repeats, go idle.
    fn fail(&mut self, i: usize, now: Instant, code: u8, msg: &str) {
        let game_id = self.seats[i].as_ref().and_then(|s| s.game_id.or(match s.role {
            Role::Join { game_id, .. } => Some(game_id),
            _ => None,
        }));
        let req = self.seat(i).req.clone();
        let r = self.send_result(i, code, game_id.unwrap_or(0), msg);
        self.go_idle(i, now, msg);
        if code == result::HUB_UNREACHABLE {
            // It just failed for want of the hub: say so at once.
            self.seat(i).ping_since = now.checked_sub(HUB_DOWN);
        }
        if let Some(q) = req {
            self.seat(i).last_fail = Some((q, r, now));
        }
    }

    /// The seat for a LAN packet from `from`, taking a free one if needed.
    fn seat_for(&mut self, now: Instant, from: SocketAddr) -> Option<usize> {
        if let Some(i) = (0..MAX_SEATS).find(|&i| self.seats[i].as_ref().is_some_and(|s| s.client == Some(from))) {
            return Some(i);
        }
        // A command-line seat waiting for its game, else a free seat.
        let i = (0..MAX_SEATS)
            .find(|&i| self.seats[i].as_ref().is_some_and(|s| s.client.is_none()))
            .or_else(|| (0..MAX_SEATS).find(|&i| self.seats[i].is_none()))?;
        if let Err(e) = self.ensure_wan(i) {
            self.say(format_args!("seat {i}: no WAN socket: {e}"));
            return None;
        }
        if self.seats[i].is_none() {
            self.seats[i] = Some(Seat::new(now, Role::Idle, true, String::new()));
        }
        self.seat(i).client = Some(from);
        self.say(format_args!("seat {i}: game at {from}"));
        Some(i)
    }

    fn on_lan(&mut self, now: Instant, from: SocketAddr, p: &[u8]) {
        if !game::is_game(p) {
            return;
        }
        let Some(i) = self.seat_for(now, from) else {
            if p[2] >= ascent_net::kind::PROXY_FIRST {
                let r = CtlResult { code: result::BUSY, game_id: 0, msg: format!("this proxy is full ({MAX_SEATS} machines)") };
                let _ = self.lan.send_to(&Ctl::Result(r).packet(), from);
            }
            return;
        };
        self.seat(i).client_heard = now;
        if let Some((to, d)) = netplay::parse_game_to(p) {
            self.seat(i).slotted = true;
            self.forward(i, now, d, to);
        } else if p[2] >= ascent_net::kind::PROXY_FIRST {
            self.on_ctl(i, now, p);
        } else {
            // A game of before: its datagrams go to every peer.
            self.forward(i, now, p, ascent_net::kind::ALL_SLOTS);
        }
    }

    /// One game datagram from seat `i`'s game to the peer in slot `to` (or every peer).
    fn forward(&mut self, i: usize, now: Instant, p: &[u8], to: u8) {
        let ks: Vec<usize> = {
            let s = self.seat(i);
            (0..s.peers.len()).filter(|&k| to == ascent_net::kind::ALL_SLOTS || s.peers[k].slot == to).collect()
        };
        if ks.is_empty() {
            self.seat(i).dropped += 1;
        }
        for k in ks {
            self.send_peer(i, k, now, p);
        }
    }

    /// One game datagram to seat `i`'s peer `k`, on its path.
    fn send_peer(&mut self, i: usize, k: usize, now: Instant, p: &[u8]) {
        let (my_slot, peer) = {
            let s = self.seat(i);
            (s.slot, &s.peers[k])
        };
        let (token, path) = (peer.token, peer.path);
        match path {
            Path::Direct(a) => {
                let _ = self.wan(i).send_to(p, a);
            }
            Path::Relay => self.to_hub(i, &Msg::Relay { token, data: p.to_vec() }),
            Path::Local(j) => {
                let Some(o) = self.seats[j].as_mut().filter(|o| o.client.is_some()) else {
                    self.seat(i).dropped += 1;
                    return;
                };
                let Some(op) = o.peers.iter_mut().find(|q| q.token == token) else {
                    self.seat(i).dropped += 1;
                    return;
                };
                op.heard = now;
                let epoch = op.epoch;
                self.deliver(j, my_slot, epoch, p);
            }
            Path::None => {
                self.seat(i).dropped += 1;
                return;
            }
        }
        let s = self.seat(i);
        s.peers[k].sent = Some(now);
        s.to_peer += 1;
    }

    /// A game datagram from the member in `slot` to seat `i`'s game: wrapped in GAME_FROM
    /// for a slotted game, as it is for one of before.
    fn deliver(&mut self, i: usize, slot: u8, epoch: u8, p: &[u8]) {
        let s = self.seat(i);
        s.to_game += 1;
        if p.get(2) == Some(&ascent_net::kind::BYE) {
            if let Some(q) = s.peers.iter_mut().find(|q| q.slot == slot && q.epoch == epoch && q.bye.is_none()) {
                q.bye = Some(Instant::now());
            }
        }
        if s.slotted {
            let w = netplay::game_from(slot, epoch, p);
            self.to_client(i, &w);
        } else {
            self.to_client(i, p);
        }
    }

    /// ROSTER to a slotted game: when it changed, or `always` (answering DISCOVER).
    fn send_roster(&mut self, i: usize, always: bool) {
        let s = self.seat(i);
        if !s.slotted || s.client.is_none() || (s.peers.is_empty() && s.roster_sent.is_none()) {
            return;
        }
        let r = s.roster();
        if always || s.roster_sent.as_ref() != Some(&r) {
            s.roster_sent = Some(r.clone());
            self.to_client(i, &Ctl::Roster(r).packet());
        }
    }

    fn on_ctl(&mut self, i: usize, now: Instant, p: &[u8]) {
        let Some(c) = Ctl::parse(p) else { return };
        match c {
            Ctl::Discover => {
                if netplay::discover_flags(p) & netplay::discover::SLOTTED != 0 {
                    self.seat(i).slotted = true;
                }
                let r = self.seat(i).proxy_here(now);
                self.to_client(i, &r);
                self.send_roster(i, true);
            }
            Ctl::ListReq => {
                let s = self.seat(i);
                if s.list_pending.is_none() {
                    s.list_pending = Some(now);
                }
                if self.hub.is_none() {
                    self.seat(i).list_pending = None;
                    self.to_client(i, &Ctl::ListReply { hub_ok: false, games: Vec::new() }.packet());
                } else {
                    self.to_hub(i, &Msg::List { offset: 0 });
                }
            }
            Ctl::HostReq(h) => self.host_req(i, now, h),
            Ctl::JoinReq(j) => self.join_req(i, now, j),
            Ctl::Cancel => {
                if !matches!(self.seat(i).role, Role::Idle) {
                    if self.seat(i).connected() {
                        for b in bye_packets() {
                            self.forward(i, now, &b, ascent_net::kind::ALL_SLOTS);
                        }
                    }
                    self.go_idle(i, now, "cancelled by the game");
                }
                let r = self.seat(i).proxy_here(now);
                self.to_client(i, &r);
            }
            Ctl::ChatEcho { from, text } => {
                self.say(format_args!("{}: chat <{from}> {text}", self.who(i)));
                let s = self.seat(i);
                if s.say.as_ref().is_some_and(|(t, _, _)| *t == text) {
                    s.say = None;
                }
            }
            // Our own kinds coming back (a broadcast heard by ourselves): nothing to do.
            Ctl::ProxyHere(_) | Ctl::ListReply { .. } | Ctl::Result(_) | Ctl::ConsoleSay(_) | Ctl::Roster(_) => {}
        }
    }

    fn repeat_of_failure(&mut self, i: usize, now: Instant, q: &Req) -> bool {
        let s = self.seat(i);
        let hit = s.last_fail.as_ref().filter(|(r, _, t)| r == q && now.duration_since(*t) < FAIL_MEMORY).map(|(_, r, _)| r.clone());
        match hit {
            Some(r) => {
                self.to_client(i, &Ctl::Result(r).packet());
                true
            }
            None => false,
        }
    }

    fn host_req(&mut self, i: usize, now: Instant, h: HostReq) {
        let q = Req::Host(h.clone());
        if self.repeat_of_failure(i, now, &q) {
            return;
        }
        let s = self.seat(i);
        if matches!(s.role, Role::Host { .. }) && s.req.as_ref() == Some(&q) {
            if let Some(r) = s.result.clone() {
                self.to_client(i, &Ctl::Result(r).packet());
            }
            return;
        }
        if !matches!(s.role, Role::Idle) {
            self.go_idle(i, now, "a new request from the game");
        }
        let s = self.seat(i);
        s.role = Role::Host { name: h.name.clone(), level: h.level, mode: h.mode, slots: h.slots.clamp(2, 8), password: h.password.clone() };
        s.controlled = true;
        s.req = Some(q);
        s.req_at = now;
        s.slot = 0;
        s.name = h.name.clone();
        s.ping_since = None;
        self.say(format_args!("{}: hosting \"{}\"{} on the hub", self.who(i), h.name, if h.password.is_empty() { "" } else { " (password)" }));
    }

    fn join_req(&mut self, i: usize, now: Instant, j: JoinReq) {
        let q = Req::Join(j.clone());
        if self.repeat_of_failure(i, now, &q) {
            return;
        }
        let s = self.seat(i);
        if matches!(s.role, Role::Join { game_id, .. } if game_id == j.game_id) {
            if let Some(r) = s.result.clone() {
                self.to_client(i, &Ctl::Result(r).packet());
            }
            return;
        }
        if !matches!(s.role, Role::Idle) {
            self.go_idle(i, now, "a new request from the game");
        }
        let s = self.seat(i);
        s.role = Role::Join { game_id: j.game_id, password: j.password.clone() };
        s.controlled = true;
        if !j.pilot.is_empty() {
            s.player = j.pilot.clone();
        }
        s.req = Some(q);
        s.req_at = now;
        s.slot = SLOT_UNKNOWN;
        s.name.clear();
        s.ping_since = Some(now);
        self.say(format_args!("{}: joining game {} as {}", self.who(i), j.game_id, j.pilot));
    }

    fn on_command(&mut self, now: Instant, c: Command) {
        match c {
            Command::Say(text) => {
                let text = proxyctl::clip(text.trim(), proxyctl::SAY_MAX).to_string();
                if text.is_empty() {
                    return;
                }
                let with_client: Vec<usize> = (0..MAX_SEATS).filter(|&i| self.seats[i].as_ref().is_some_and(|s| s.client.is_some())).collect();
                let connected: Vec<usize> = with_client.iter().copied().filter(|&i| self.seats[i].as_ref().unwrap().connected()).collect();
                let to = if connected.is_empty() { with_client } else { connected };
                if to.is_empty() {
                    self.say(format_args!("no game is talking to this proxy: \"{text}\" not sent"));
                }
                for i in to {
                    self.seat(i).say = Some((text.clone(), None, 0));
                }
                let _ = now;
            }
        }
    }

    fn on_wan(&mut self, i: usize, now: Instant, from: SocketAddr, p: &[u8]) {
        if self.seats[i].is_none() {
            return;
        }
        let from_hub = Some(from) == self.hub;
        if game::is_game(p) {
            if self.cfg.no_direct {
                return;
            }
            // Game traffic only from a path punching opened (or, before that, from a
            // candidate: the peer's first packets can beat its punch ack).
            let s = self.seat(i);
            let Some(k) = s.peer_from(from) else { return };
            let peer = &mut s.peers[k];
            peer.heard = now;
            let (slot, epoch) = (peer.slot, peer.epoch);
            self.deliver(i, slot, epoch, p);
            return;
        }
        let Some(m) = Msg::decode(p) else { return };
        if from_hub {
            self.hub_heard = Some(now);
            self.seat(i).hub_heard = Some(now);
        }
        match m {
            Msg::Punch { token, ack } => {
                if self.cfg.no_direct || self.cfg.relay_only {
                    return;
                }
                let wan = self.wan(i).try_clone().ok();
                let s = self.seat(i);
                let Some(peer) = s.peers.iter_mut().find(|p| p.token == token) else { return };
                let slot = peer.slot;
                if matches!(peer.path, Path::Local(_)) {
                    return;
                }
                peer.heard = now;
                if !ack {
                    if let Some(w) = wan {
                        let _ = w.send_to(&Msg::Punch { token, ack: true }.encode(), from);
                    }
                    peer.sent = Some(now);
                }
                // Direct beats relay whenever it opens, even late.
                if !matches!(peer.path, Path::Direct(_)) {
                    peer.path = Path::Direct(from);
                    self.say(format_args!("{}: direct path to slot {slot} at {from}", self.who(i)));
                }
            }
            _ if !from_hub => {}
            Msg::ListReply { offset: 0, games, .. } => {
                if self.seat(i).list_pending.take().is_some() {
                    let games = games.into_iter().map(|g: GameInfo| ListedGame { id: g.id, players: g.players, slots: g.slots, mode: g.mode, level: g.level, locked: g.locked, name: g.name }).collect();
                    self.to_client(i, &Ctl::ListReply { hub_ok: true, games }.packet());
                }
            }
            Msg::Hosted { game_id } => {
                let who = self.who(i);
                let s = self.seat(i);
                if !matches!(s.role, Role::Host { .. }) {
                    return;
                }
                if s.game_id != Some(game_id) {
                    s.game_id = Some(game_id);
                    let name = s.name.clone();
                    self.say(format_args!("{who}: hosting game {game_id} \"{name}\""));
                }
                let s = self.seat(i);
                if s.controlled && s.result.is_none() {
                    let r = self.send_result(i, result::OK, game_id, &format!("hosting game {game_id}"));
                    self.seat(i).result = Some(r);
                }
            }
            Msg::Ask { game_id, token, player } => {
                let s = self.seat(i);
                if matches!(s.role, Role::Host { .. }) && s.game_id == Some(game_id) {
                    // Phase 0: everyone with the password is welcome.
                    self.say(format_args!("{}: {player} asks to join: accepted", self.who(i)));
                    self.to_hub(i, &Msg::Accept { game_id, token, accept: true });
                }
            }
            Msg::Peer { game_id, token, slot, peer_slot, slots, name, public, lan } => {
                let s = self.seat(i);
                let mine = match s.role {
                    Role::Host { .. } => s.game_id == Some(game_id),
                    Role::Join { game_id: g, .. } => g == game_id,
                    _ => false,
                };
                let bad_slot = peer_slot == slot || usize::from(peer_slot) >= MAX_PLAYERS || usize::from(slot) >= MAX_PLAYERS;
                if !mine || bad_slot || s.peers.iter().any(|p| p.token == token) || self.dead.contains(&token) {
                    return;
                }
                self.say(format_args!("{}: game {game_id}: slot {peer_slot} at public {public}, LAN {lan}; we are slot {slot} of {slots}", self.who(i)));
                let s = self.seat(i);
                s.game_id = Some(game_id);
                s.slot = slot;
                s.slots = slots.clamp(2, MAX_PLAYERS as u8);
                s.name = name;
                s.ping_since = None;
                if peer_slot == 0 && matches!(s.role, Role::Join { .. }) {
                    s.join_token = Some(token);
                }
                let joining = matches!(s.role, Role::Join { .. }) && s.controlled && s.result.is_none();
                self.start_peer(i, now, token, peer_slot, vec![SocketAddr::V4(public), SocketAddr::V4(lan)]);
                if self.seat(i).peers.iter().any(|p| p.token == token && p.path == Path::Relay) {
                    self.say(format_args!("{}: relaying to slot {peer_slot} through the hub (--relay)", self.who(i)));
                }
                if joining {
                    let r = self.send_result(i, result::OK, game_id, "accepted, connecting");
                    self.seat(i).result = Some(r);
                }
            }
            Msg::JoinDenied { game_id, reason } => {
                let s = self.seat(i);
                if !matches!(s.role, Role::Join { game_id: g, .. } if g == game_id) || !s.peers.is_empty() {
                    return;
                }
                let why = format!("join {game_id}: {}", deny::name(reason));
                if s.controlled {
                    self.fail(i, now, deny_result(reason), deny::name(reason));
                } else {
                    self.say(format_args!("{why}"));
                    self.failed = Some(why);
                }
            }
            Msg::Relay { token, data } => {
                let who = self.who(i);
                let s = self.seat(i);
                let Some(peer) = s.peers.iter_mut().find(|p| p.token == token) else { return };
                peer.heard = now;
                let (slot, epoch) = (peer.slot, peer.epoch);
                if peer.path == Path::None {
                    // The other side gave up punching first: follow it.
                    peer.path = Path::Relay;
                    self.say(format_args!("{who}: slot {slot} is relaying through the hub; relaying too"));
                }
                if ascent_net::netplay::is_game_datagram(&data) {
                    self.deliver(i, slot, epoch, &data);
                }
            }
            Msg::ListReply { .. } | Msg::List { .. } | Msg::Host { .. } | Msg::Join { .. } | Msg::Accept { .. } | Msg::Keepalive { .. } | Msg::Leave { .. } => {}
        }
    }

    fn tick(&mut self, now: Instant) {
        self.tick_hub_address(now);
        for i in 0..MAX_SEATS {
            if self.seats[i].is_some() {
                self.tick_seat(i, now);
            }
        }
    }

    /// Looks the hub's name up in the background: at the start when it isn't known, and
    /// again whenever it goes quiet while some seat needs it.
    fn tick_hub_address(&mut self, now: Instant) {
        if let Some(rx) = &self.resolving {
            match rx.try_recv() {
                Ok(a) => {
                    self.resolving = None;
                    match a {
                        Some(a) if Some(a) != self.hub => {
                            self.say(format_args!("hub {} = {a}", self.cfg.hub));
                            self.hub = Some(a);
                        }
                        Some(_) => {}
                        None => self.say(format_args!("can't look up the hub {}", self.cfg.hub)),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => self.resolving = None,
            }
        }
        if matches!(self.cfg.role, Role::Peer { .. }) {
            return;
        }
        let wanted = self.seats.iter().flatten().any(Seat::wants_hub);
        let since = |t: Option<Instant>| t.map_or(Duration::MAX, |t| now.duration_since(t));
        let due = match self.hub {
            None => since(self.last_resolve) >= HUB_DOWN,
            // Silence is expected while direct (we stopped talking to it).
            Some(_) => wanted && since(self.hub_heard) > HUB_QUIET && since(self.last_resolve) > HUB_QUIET,
        };
        if due {
            self.last_resolve = Some(now);
            let (tx, rx) = mpsc::channel();
            let name = self.cfg.hub.clone();
            std::thread::spawn(move || {
                let _ = tx.send(resolve(&name).ok());
            });
            self.resolving = Some(rx);
        }
    }

    fn tick_seat(&mut self, i: usize, now: Instant) {
        // The game machine gone quiet gives up its seat.
        let s = self.seat(i);
        if s.client.is_some() && now.duration_since(s.client_heard) > SEAT_QUIET {
            let who = self.who(i);
            self.say(format_args!("{who}: the game went quiet for {} s", SEAT_QUIET.as_secs()));
            if self.seat(i).controlled {
                if self.seat(i).connected() {
                    for b in bye_packets() {
                        self.forward(i, now, &b, ascent_net::kind::ALL_SLOTS);
                    }
                }
                self.end_session(i);
                self.seats[i] = None;
            } else {
                self.seat(i).client = None;
            }
            return;
        }

        // The game's pending answers.
        let s = self.seat(i);
        if s.list_pending.is_some_and(|t| now.duration_since(t) >= LIST_WAIT) {
            s.list_pending = None;
            self.to_client(i, &Ctl::ListReply { hub_ok: false, games: Vec::new() }.packet());
        }
        let s = self.seat(i);
        if let Some((text, last, tries)) = s.say.as_mut() {
            if last.map_or(true, |l| now.duration_since(l) >= SAY_EVERY) {
                if *tries >= SAY_TRIES {
                    let t = text.clone();
                    s.say = None;
                    self.say(format_args!("{}: the game didn't echo \"{t}\"", self.who(i)));
                } else {
                    *tries += 1;
                    *last = Some(now);
                    let p = Ctl::ConsoleSay(text.clone()).packet();
                    self.to_client(i, &p);
                }
            }
        }

        // Requests that went nowhere.
        let s = self.seat(i);
        if s.controlled && s.peers.is_empty() {
            let waited = now.duration_since(s.req_at);
            let hub_silent = s.hub_heard.map_or(true, |h| h < s.req_at);
            match s.role {
                Role::Host { .. } if s.game_id.is_none() && waited >= HUB_DOWN => {
                    return self.fail(i, now, result::HUB_UNREACHABLE, "the lobby didn't answer");
                }
                Role::Join { .. } if hub_silent && waited >= HUB_DOWN => {
                    return self.fail(i, now, result::HUB_UNREACHABLE, "the lobby didn't answer");
                }
                Role::Join { .. } if waited >= JOIN_WAIT => {
                    return self.fail(i, now, result::GONE_OR_FULL, "the host didn't answer");
                }
                _ => {}
            }
        }

        // The hub: register, heartbeat, retry, and pings while idle or joining. Once a
        // two-player game's peers hear each other directly (or locally) the hub has
        // nothing more to do for it (Toastee, 2026-11-02: "we don't talk to the hub again
        // until we need another lobby connection"): no heartbeat, no keepalive. A full
        // game then drops off the hub's list when it expires. Relayed games keep both,
        // the hub carries their traffic; so do games of more than two, whose slots the
        // hub keeps (a free one can be taken, a quiet member's is freed).
        let lan_ep = self.lan_ep(i);
        let s = self.seat(i);
        let due = |every: Duration| s.hub_sent.map_or(true, |t| now.duration_since(t) >= every);
        let msg = if s.hub_free() {
            None
        } else {
            match &s.role {
                Role::Host { name, level, mode, slots, password } => {
                    let every = if s.game_id.is_some() { HEARTBEAT } else { RETRY };
                    due(every).then(|| Msg::Host { name: name.clone(), level: *level, mode: *mode, slots: *slots, password: password.clone(), lan: lan_ep })
                }
                Role::Join { game_id, password } => match s.join_token {
                    None => due(RETRY).then(|| Msg::Join { game_id: *game_id, password: password.clone(), player: s.player.clone(), lan: lan_ep }),
                    Some(token) => due(HEARTBEAT).then_some(Msg::Keepalive { token }),
                },
                Role::Idle if s.client.is_some() => due(HUB_PING).then_some(Msg::List { offset: 0 }),
                _ => None,
            }
        };
        if matches!(s.role, Role::Idle) {
            s.ping_since = if s.client.is_some() { Some(s.ping_since.unwrap_or(now)) } else { None };
        }
        if let Some(m) = msg {
            s.hub_sent = Some(now);
            self.to_hub(i, &m);
        }

        // Every peer: punch, fall back to the relay, keep the path open, notice it's gone.
        let (no_direct, punch_timeout, has_hub) = (self.cfg.no_direct, self.cfg.punch_timeout, self.hub.is_some());
        let hub = self.hub;
        let wan = self.wan(i).try_clone().ok();
        let mut fell_back = Vec::new();
        let s = self.seat(i);
        for peer in s.peers.iter_mut() {
            match peer.path {
                Path::None => {
                    let timeout = now.duration_since(peer.started) >= punch_timeout;
                    if timeout && has_hub {
                        peer.path = Path::Relay;
                        fell_back.push(peer.slot);
                    } else if !no_direct && peer.last_punch.map_or(true, |t| now.duration_since(t) >= PUNCH_EVERY) {
                        if let Some(w) = &wan {
                            for a in &peer.candidates {
                                let _ = w.send_to(&Msg::Punch { token: peer.token, ack: false }.encode(), a);
                            }
                        }
                        peer.last_punch = Some(now);
                    }
                }
                Path::Local(_) => {}
                _ if peer.sent.map_or(true, |t| now.duration_since(t) >= KEEPALIVE) => {
                    let m = match peer.path {
                        Path::Direct(a) => Some((Msg::Punch { token: peer.token, ack: true }, a)),
                        Path::Relay => hub.map(|h| (Msg::Relay { token: peer.token, data: Vec::new() }, h)),
                        _ => None,
                    };
                    if let (Some((m, a)), Some(w)) = (m, &wan) {
                        let _ = w.send_to(&m.encode(), a);
                    }
                    peer.sent = Some(now);
                }
                _ => {}
            }
        }
        for slot in fell_back {
            self.say(format_args!("{}: no direct path to slot {slot} after {:?}: relaying through the hub", self.who(i), punch_timeout));
        }
        // A local partner is alive as long as its seat still points back here; a peer
        // silent for PEER_QUIET is gone.
        let mut gone = Vec::new();
        for k in 0..self.seat(i).peers.len() {
            let p = &self.seats[i].as_ref().unwrap().peers[k];
            let (slot, token, path) = (p.slot, p.token, p.path);
            if let Path::Local(j) = path {
                let back = self.seats[j].as_ref().is_some_and(|o| o.peers.iter().any(|q| q.token == token && q.path == Path::Local(i)));
                if back {
                    self.seat(i).peers[k].heard = now;
                } else {
                    self.say(format_args!("{}: slot {slot} (seat {j}) left the game", self.who(i)));
                    gone.push(token);
                }
                continue;
            }
            if p.bye.is_some_and(|t| now.duration_since(t) >= BYE_LINGER) {
                self.say(format_args!("{}: slot {slot} said BYE: gone", self.who(i)));
                gone.push(token);
                continue;
            }
            if path != Path::None && now.duration_since(p.heard) > PEER_QUIET {
                self.say(format_args!("{}: slot {slot} quiet for {}s: gone", self.who(i), PEER_QUIET.as_secs()));
                gone.push(token);
            }
        }
        if !gone.is_empty() {
            let s = self.seat(i);
            let before = s.peers.len();
            s.peers.retain(|p| !gone.contains(&p.token));
            let none_left = before > 0 && s.peers.is_empty();
            for t in gone {
                self.bury(t);
            }
            if none_left {
                self.session_over(i, now);
                self.send_roster(i, false);
                return;
            }
        }
        let s = self.seat(i);
        if !s.started && s.host_up() {
            s.started = true;
        }
        self.send_roster(i, false);
    }

    /// Every other member is gone.
    fn session_over(&mut self, i: usize, now: Instant) {
        let s = self.seat(i);
        if matches!(s.role, Role::Host { .. }) && s.game_id.is_some() {
            // The game is still ours: back to waiting for pilots (the heartbeat brings it
            // back onto the hub's list if it dropped off).
            s.hub_sent = None;
            s.started = false;
            self.say(format_args!("{}: every pilot left; hosting again", self.who(i)));
            return;
        }
        if s.controlled {
            self.go_idle(i, now, "session over");
            return;
        }
        match s.role {
            // Without a hub there's nobody to introduce us again: go back to punching.
            Role::Peer { host, .. } => {
                let token = 0;
                let c = match &self.cfg.role {
                    Role::Peer { addr, .. } => vec![*addr],
                    _ => Vec::new(),
                };
                self.start_peer(i, now, token, if host { 1 } else { 0 }, c);
            }
            Role::Join { .. } => {
                s.game_id = None;
                s.hub_sent = None;
                s.join_token = None;
                s.started = false;
            }
            _ => {}
        }
    }
}

pub struct ProxyHandle {
    pub lan: SocketAddr,
    /// Seat 0's WAN socket.
    pub wan: SocketAddr,
    status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
    pub log: Arc<Log>,
    pub commands: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl ProxyHandle {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Seat `i`'s status, or an empty one.
    pub fn seat(&self, i: usize) -> SeatStatus {
        self.status().seat(i).cloned().unwrap_or(SeatStatus {
            index: i,
            client: None,
            status: status::IDLE,
            slot: SLOT_UNKNOWN,
            players: 0,
            name: String::new(),
            game_id: None,
            path: Path::None,
            peers: Vec::new(),
            slots: 2,
            wan: self.wan,
            to_peer: 0,
            to_game: 0,
            dropped: 0,
        })
    }

    /// The seat of the game machine at `client`.
    pub fn seat_of(&self, client: SocketAddr) -> Option<SeatStatus> {
        self.status().seats.into_iter().find(|s| s.client == Some(client))
    }

    pub fn stopper(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    /// Stops the proxy (goodbyes sent) and waits for it.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().map_or(true, |t| t.is_finished())
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Asks the hub for every open game (`--list`). Gives up after `timeout` without an answer.
pub fn list(hub: &str, bind: SocketAddr, timeout: Duration) -> io::Result<Vec<GameInfo>> {
    let hub = resolve(hub)?;
    let sock = UdpSocket::bind(bind)?;
    sock.set_read_timeout(Some(Duration::from_millis(300)))?;
    let mut games: Vec<GameInfo> = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 2048];
    loop {
        let offset = games.len() as u16;
        sock.send_to(&Msg::List { offset }.encode(), hub)?;
        let reply = loop {
            if Instant::now() > deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the hub did not answer"));
            }
            match sock.recv_from(&mut buf) {
                Ok((n, from)) if from == hub => {
                    if let Some(Msg::ListReply { total, offset: o, games: g }) = Msg::decode(&buf[..n]) {
                        if o == offset {
                            break (total, g);
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => break (u16::MAX, Vec::new()),
            }
        };
        match reply {
            (u16::MAX, _) => continue,
            (total, g) => {
                let empty = g.is_empty();
                games.extend(g);
                if empty || games.len() >= usize::from(total) {
                    return Ok(games);
                }
            }
        }
    }
}
