//! Multiplayer (Descent 1 multi.c, Anarchy): the ship states and events machines
//! exchange, and the game side of a match.
//!
//! Authority as in Descent 1: every machine decides about its own ship. Its shots
//! fly on every machine (`NetEvent::Fire` spawns real weapon objects there), but
//! whether a shot hits a ship is decided only by that ship's own machine, which
//! reports the damage (`Damage`) and its death (`Death`). Remote ships are objects of
//! kind `PLAYER` (id = player number), not moved by physics: each tick they are
//! extrapolated from their last `ShipState` by velocity and pulled towards it.
//!
//! The platform calls `mp_start` once after `Game::new`, then per frame: `step`,
//! `mp_local_state` (sent unreliably, ~20 Hz), `mp_take_events` (sent reliably, in
//! order), and for what arrives `mp_remote_state` / `mp_apply`. Without `mp_start`
//! nothing here runs and single player is unchanged.
//!
//! Wire formats are little-endian and fixed; `decode` checks lengths and ranges and
//! returns `None` on anything malformed (never panics).

use alloc::string::String;
use alloc::vec::Vec;

use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Mat3, Vec3};

use crate::api::{keys, Event};
use crate::game::{powerup, Game};
use crate::object::{object_flags, Movement, ObjId, Object, Render};
use crate::physics::pf;
use crate::text;

/// Most players in a game (Descent's `MAX_NUM_NET_PLAYERS`).
pub const MAX_PLAYERS: usize = 8;

/// Seconds of invulnerability after a respawn: none. Descent 1's
/// `init_player_stats_new_ship` (GAMESEQ.C) clears `PLAYER_FLAGS_INVULNERABLE` and
/// `invulnerable_time` for every new ship, network games included; the start choice
/// (`RESPAWN_MIN_DIST`) is what keeps a new ship away from the others.
pub const RESPAWN_INVULNERABLE: f32 = 0.0;

/// A respawn start closer than this to another ship is rolled again (GAMESEQ.C:
/// `closest_dist < i2f(10*20)`, at most `MAX_NUM_NET_PLAYERS*2` tries). Descent
/// measures the distance through the mine (`find_connected_distance`); straight-line
/// distance here, which only errs toward rolling again.
pub const RESPAWN_MIN_DIST: f32 = 200.0;

/// A remote ship further than this from where its state says is moved there at
/// once instead of being pulled (a teleport, a respawn, a long loss burst).
pub const SNAP_DISTANCE: f32 = 40.0;

/// How fast a remote ship is pulled onto its extrapolated state: the fraction of
/// the error removed per second (about a 1/8 s time constant).
const PULL_RATE: f32 = 8.0;

/// Longest extrapolation from one state (seconds): past that the ship waits.
const MAX_EXTRAPOLATE: f32 = 1.0;

/// `ShipState::flags`.
pub mod ship_flags {
    /// Thrusting forward (the engine glow, for later).
    pub const THRUSTING: u16 = 1;
    pub const CLOAKED: u16 = 2;
    pub const INVULNERABLE: u16 = 4;
    /// Dying: the ship tumbles before it explodes; no longer hittable.
    pub const DEAD: u16 = 8;
    /// Blown up: not drawn until the respawn.
    pub const EXPLODED: u16 = 16;
    /// Primary / secondary trigger held.
    pub const FIRING: u16 = 32;
    pub const FIRING_SECONDARY: u16 = 64;
}

/// `NetEvent::Fire::weapon`: bits 0-4 are the Descent weapon id, bits 5-7 the damage
/// multiplier the shooter's machine gave the shot (quad lasers, fusion charge), which
/// the victim's machine needs to compute the damage.
pub mod fire_weapon {
    pub const ID_MASK: u8 = 0x1f;
    /// Multiplier code (`weapon >> 5`) for a multiplier.
    pub fn code(multiplier: f32) -> u8 {
        if multiplier < 0.9 {
            1 // quad lasers, 3/4
        } else if multiplier < 1.25 {
            0
        } else {
            // Fusion: 1.5 .. 4 in halves -> 2 .. 7.
            let k = ((multiplier - 1.5) * 2.0 + 0.5) as i32 + 2;
            k.clamp(2, 7) as u8
        }
    }
    /// The multiplier for a code.
    pub fn multiplier(code: u8) -> f32 {
        match code & 7 {
            0 => 1.0,
            1 => 0.75,
            k => 1.5 + f32::from(k - 2) * 0.5,
        }
    }
}

/// One ship's flight state, sent unreliably about 20 times a second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShipState {
    pub segment: u16,
    pub pos: [f32; 3],
    /// Rows r, u, f.
    pub orient: [[f32; 3]; 3],
    /// World units per second.
    pub vel: [f32; 3],
    /// Revolutions per second about r, u, f (`PhysInfo::rotvel`).
    pub rotvel: [f32; 3],
    /// `ship_flags::*`
    pub flags: u16,
    /// Selected primary (low nibble) and secondary (high nibble).
    pub weapon: u8,
    /// Shields, 0..=255 (the integer part, as the HUD shows them).
    pub shields: u8,
    /// The sender's game time in milliseconds (orders states; wraps).
    pub time_ms: u32,
}

/// Encoded size of a `ShipState`.
pub const SHIP_STATE_LEN: usize = 52;

/// Coordinates beyond this are garbage (Descent's fixed point ends at 32768).
const MAX_COORD: f32 = 65536.0;

impl ShipState {
    /// Appends the 52-byte encoding: segment, pos, forward and up rows as i16
    /// (1/32767), velocity, rotational velocity as i16 (1/4096 rev/s), flags, weapon,
    /// shields, time.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.segment.to_le_bytes());
        put_f32s(out, &self.pos);
        put_unit(out, self.orient[2]);
        put_unit(out, self.orient[1]);
        put_f32s(out, &self.vel);
        for v in self.rotvel {
            out.extend_from_slice(&((v * 4096.0).clamp(-32767.0, 32767.0) as i16).to_le_bytes());
        }
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.push(self.weapon);
        out.push(self.shields);
        out.extend_from_slice(&self.time_ms.to_le_bytes());
    }

    /// Reads a state from the start of `b` (`None`: short or malformed).
    pub fn decode(b: &[u8]) -> Option<ShipState> {
        let mut r = Reader { b, at: 0 };
        let segment = r.u16()?;
        let pos = r.coords()?;
        let f = r.unit()?;
        let u = r.unit()?;
        let vel = r.coords()?;
        let mut rotvel = [0.0; 3];
        for v in &mut rotvel {
            *v = f32::from(r.i16()?) / 4096.0;
        }
        let flags = r.u16()?;
        let weapon = r.u8()?;
        let shields = r.u8()?;
        let time_ms = r.u32()?;
        // Rebuild the right row; the up row is made square to forward.
        let m = Mat3::look_along(v3(f), v3(u));
        Some(ShipState { segment, pos, orient: [a3(m.r), a3(m.u), a3(m.f)], vel, rotvel, flags, weapon, shields, time_ms })
    }
}

/// Something that happened on one machine that the others must know, sent reliably
/// and in order.
#[derive(Debug, Clone, PartialEq)]
pub enum NetEvent {
    /// `multi_send_fire`: one shot (one bolt of a volley). `weapon`: see
    /// [`fire_weapon`]; `pos` the gun, `dir` the flight direction, `shot_id` the
    /// shooter's running count.
    Fire { weapon: u8, pos: [f32; 3], dir: [f32; 3], segment: u16, shot_id: u16 },
    /// Player `target` took `amount` shield points from a shot of player `from`
    /// (`weapon` its id, 255 for a splash).
    Damage { target: u8, from: u8, amount: f32, weapon: u8 },
    /// `multi_send_player_explode`: `player` died; `killer` == `player` for a suicide
    /// (own weapon, lava, walls).
    Death { player: u8, killer: u8 },
    /// `player` reappeared at start position `start`.
    Respawn { player: u8, start: u8 },
    /// A powerup appeared (dropped by a dying ship, `picked` false) or was taken
    /// (`picked` true) at `pos`.
    Powerup { kind: u8, segment: u16, pos: [f32; 3], picked: bool },
    /// `multi_send_message`.
    Chat { text: String },
    /// The sender's own kill-list row (authoritative for that row).
    Score { player: u8, kills: i16, deaths: i16 },
}

/// Longest chat text, in bytes.
pub const CHAT_LEN: usize = 200;

mod tag {
    pub const FIRE: u8 = 1;
    pub const DAMAGE: u8 = 2;
    pub const DEATH: u8 = 3;
    pub const RESPAWN: u8 = 4;
    pub const POWERUP: u8 = 5;
    pub const CHAT: u8 = 6;
    pub const SCORE: u8 = 7;
}

impl NetEvent {
    /// Appends the encoding: a tag byte and the fields (Fire 24 bytes, the longest
    /// fixed one; Chat 2 + text).
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            NetEvent::Fire { weapon, pos, dir, segment, shot_id } => {
                out.push(tag::FIRE);
                out.push(*weapon);
                put_f32s(out, pos);
                put_unit(out, *dir);
                out.extend_from_slice(&segment.to_le_bytes());
                out.extend_from_slice(&shot_id.to_le_bytes());
            }
            NetEvent::Damage { target, from, amount, weapon } => {
                out.extend_from_slice(&[tag::DAMAGE, *target, *from]);
                out.extend_from_slice(&amount.to_le_bytes());
                out.push(*weapon);
            }
            NetEvent::Death { player, killer } => out.extend_from_slice(&[tag::DEATH, *player, *killer]),
            NetEvent::Respawn { player, start } => out.extend_from_slice(&[tag::RESPAWN, *player, *start]),
            NetEvent::Powerup { kind, segment, pos, picked } => {
                out.extend_from_slice(&[tag::POWERUP, *kind]);
                out.extend_from_slice(&segment.to_le_bytes());
                put_f32s(out, pos);
                out.push(u8::from(*picked));
            }
            NetEvent::Chat { text } => {
                // Cut at a character boundary at most CHAT_LEN bytes in.
                let mut n = text.len().min(CHAT_LEN);
                while !text.is_char_boundary(n) {
                    n -= 1;
                }
                out.extend_from_slice(&[tag::CHAT, n as u8]);
                out.extend_from_slice(&text.as_bytes()[..n]);
            }
            NetEvent::Score { player, kills, deaths } => {
                out.extend_from_slice(&[tag::SCORE, *player]);
                out.extend_from_slice(&kills.to_le_bytes());
                out.extend_from_slice(&deaths.to_le_bytes());
            }
        }
    }

    /// Reads an event from the start of `b` (`None`: unknown tag, short or malformed).
    pub fn decode(b: &[u8]) -> Option<NetEvent> {
        let mut r = Reader { b, at: 0 };
        Some(match r.u8()? {
            tag::FIRE => {
                let weapon = r.u8()?;
                let pos = r.coords()?;
                let dir = r.unit()?;
                if v3(dir).len_sq() < 0.25 {
                    return None;
                }
                NetEvent::Fire { weapon, pos, dir, segment: r.u16()?, shot_id: r.u16()? }
            }
            tag::DAMAGE => {
                let (target, from) = (r.player()?, r.player()?);
                let amount = r.f32()?;
                if !(0.0..=10_000.0).contains(&amount) {
                    return None;
                }
                NetEvent::Damage { target, from, amount, weapon: r.u8()? }
            }
            tag::DEATH => NetEvent::Death { player: r.player()?, killer: r.player()? },
            tag::RESPAWN => NetEvent::Respawn { player: r.player()?, start: r.u8()? },
            tag::POWERUP => {
                let kind = r.u8()?;
                let segment = r.u16()?;
                let pos = r.coords()?;
                let picked = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                NetEvent::Powerup { kind, segment, pos, picked }
            }
            tag::CHAT => {
                let n = usize::from(r.u8()?);
                let t = r.bytes(n)?;
                NetEvent::Chat { text: String::from(core::str::from_utf8(t).ok()?) }
            }
            tag::SCORE => NetEvent::Score { player: r.player()?, kills: r.i16()?, deaths: r.i16()? },
            _ => return None,
        })
    }
}

fn put_f32s(out: &mut Vec<u8>, v: &[f32; 3]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// A unit vector as three i16 (1/32767).
fn put_unit(out: &mut Vec<u8>, v: [f32; 3]) {
    for x in v {
        let x = if x.is_nan() { 0.0 } else { x };
        out.extend_from_slice(&((x * 32767.0).clamp(-32767.0, 32767.0) as i16).to_le_bytes());
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        let s = self.bytes(2)?;
        Some(u16::from_le_bytes([s[0], s[1]]))
    }
    fn i16(&mut self) -> Option<i16> {
        Some(self.u16()? as i16)
    }
    fn u32(&mut self) -> Option<u32> {
        let s = self.bytes(4)?;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn f32(&mut self) -> Option<f32> {
        let v = f32::from_bits(self.u32()?);
        v.is_finite().then_some(v)
    }
    /// A player number below `MAX_PLAYERS`.
    fn player(&mut self) -> Option<u8> {
        self.u8().filter(|&p| usize::from(p) < MAX_PLAYERS)
    }
    /// Three finite floats within the mine's range.
    fn coords(&mut self) -> Option<[f32; 3]> {
        let mut v = [0.0; 3];
        for x in &mut v {
            *x = self.f32()?;
            if !(-MAX_COORD..=MAX_COORD).contains(x) {
                return None;
            }
        }
        Some(v)
    }
    /// A unit vector (three i16), renormalised; `None` when it is near zero.
    fn unit(&mut self) -> Option<[f32; 3]> {
        let mut v = [0.0; 3];
        for x in &mut v {
            *x = f32::from(self.i16()?) / 32767.0;
        }
        let n = v3(v);
        if n.len_sq() < 0.25 {
            return None;
        }
        Some(a3(n.normalized()))
    }
}

fn v3(a: [f32; 3]) -> Vec3 {
    vec3(a[0], a[1], a[2])
}

fn a3(v: Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

// ---------------------------------------------------------------------- the match

/// A remote player as this machine sees it.
#[derive(Debug, Clone, Copy)]
pub struct Remote {
    /// Its ship object and the object's signature.
    pub obj: Option<(ObjId, u32)>,
    /// The newest state, and the local game time it arrived.
    pub state: Option<ShipState>,
    pub recv_time: f32,
    /// Smallest (arrival - send) time seen, ms: states that took longer than the
    /// quickest are extrapolated by the difference (jitter, not the base latency).
    best_offset: Option<i32>,
    /// That difference for the newest state, seconds.
    late: f32,
    /// One-way delay the platform measured to this player (`mp_set_lag`), seconds:
    /// added to the extrapolation.
    lag: f32,
    /// Dying / blown up (from its states and events).
    pub dead: bool,
    pub exploded: bool,
    /// Tick and weapon of its last shot: the volley's other bolts are silent.
    fire_tick: u64,
    fire_weapon: u8,
    /// Its drops so far (`Powerup` events), seeds the drops' velocities.
    eggs: u32,
}

impl Default for Remote {
    fn default() -> Self {
        Remote { obj: None, state: None, recv_time: 0.0, best_offset: None, late: 0.0, lag: 0.0, dead: false, exploded: false, fire_tick: u64::MAX, fire_weapon: 0, eggs: 0 }
    }
}

/// The match: who we are, the kill list, the remote ships, what to send.
#[derive(Debug, Clone)]
pub struct Multi {
    pub local: u8,
    pub players: u8,
    /// Per player: kills, deaths (`net_kills_total`, `net_killed_total`).
    pub scores: Vec<(i16, i16)>,
    /// Per player (the local entry is unused).
    pub remotes: Vec<Remote>,
    out: Vec<NetEvent>,
    shot_id: u16,
    /// Who dealt the local ship its killing blow (player number); `None`: nobody
    /// (lava, walls, its own weapon): a suicide.
    killer: Option<u8>,
    death_sent: bool,
    /// Our own drops so far (the same count the others keep for us).
    eggs: u32,
}

impl Multi {
    fn push(&mut self, e: NetEvent) {
        self.out.push(e);
    }
}

/// `Player n` (no names yet).
fn who(local: u8, p: u8) -> PlayerName {
    PlayerName(if p == local { None } else { Some(p) })
}

struct PlayerName(Option<u8>);

impl core::fmt::Display for PlayerName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            None => write!(f, "You"),
            Some(p) => write!(f, "Player {}", p + 1),
        }
    }
}

/// Velocity of a dropped powerup, the same on every machine: a hash of where it was
/// dropped, its kind and the dropper's drop count stands in for `rand()`.
fn egg_velocity(pos: [f32; 3], kind: u8, n: u32) -> Vec3 {
    let mut h: u32 = 0x811c_9dc5;
    for b in pos.iter().flat_map(|x| x.to_bits().to_le_bytes()).chain([kind]).chain(n.to_le_bytes()) {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    let mut c = |shift: u32| {
        h = h.rotate_left(shift) ^ h.wrapping_mul(0x9e37_79b9);
        (h >> 17) as f32 / 32768.0 - 0.5
    };
    // object_create_egg: (old speed + 32) * (rand - 1/2) per axis; the dead ship has
    // stopped, so 32.
    vec3(c(5), c(11), c(19)) * 32.0
}

impl Game {
    /// Starts a multiplayer match (Anarchy) on the loaded level: this machine is
    /// player `local` of `players`. Like `multi_prep_level` for a non-cooperative
    /// game: robots and the reactor are removed, matcens are switched off, hostages
    /// and keys become shield boosts, extra lives invulnerability; every ship holds
    /// all keys. The local ship moves to start position `local`.
    pub fn mp_start(&mut self, local: u8, players: u8) {
        let players = players.clamp(1, MAX_PLAYERS as u8);
        let local = local.min(players - 1);
        for k in 0..self.objects.live.len() {
            let id = self.objects.live[k];
            let Some(o) = self.objects.get(id).copied() else { continue };
            match o.kind {
                obj_type::ROBOT | obj_type::CNTRLCEN => self.objects.remove(id),
                obj_type::HOSTAGE => self.convert_powerup(id, powerup::SHIELD_BOOST),
                obj_type::POWERUP => match o.id {
                    powerup::KEY_BLUE | powerup::KEY_RED | powerup::KEY_GOLD => self.convert_powerup(id, powerup::SHIELD_BOOST),
                    powerup::EXTRA_LIFE => self.convert_powerup(id, powerup::INVULNERABILITY),
                    _ => {}
                },
                _ => {}
            }
        }
        self.reactor.id = None;
        self.robots.enabled = false;
        for m in &mut self.matcens.list {
            m.lives = 0;
            m.enabled = false;
        }
        self.mp = Some(Multi {
            local,
            players,
            scores: alloc::vec![(0, 0); usize::from(players)],
            remotes: alloc::vec![Remote::default(); usize::from(players)],
            out: Vec::with_capacity(64),
            shot_id: 0,
            killer: None,
            death_sent: false,
            eggs: 0,
        });
        let start = self.mp_start_pos(local);
        self.start = start;
        self.player.keys = keys::BLUE | keys::RED | keys::GOLD;
        let pid = self.player_id;
        if let Some(p) = self.objects.get_mut(pid) {
            p.id = local;
            p.pos = start.0;
            p.orient = start.1;
            p.segment = start.2;
            p.phys.velocity = Vec3::ZERO;
            p.phys.rotvel = Vec3::ZERO;
        }
        self.objects.relink(&self.mine, &self.tables);
    }

    /// A multiplayer game is running (`Game_mode & GM_MULTI`).
    pub fn mp_active(&self) -> bool {
        self.mp.is_some()
    }

    /// This machine's player number (0 in single player).
    pub fn mp_local(&self) -> u8 {
        self.mp.as_ref().map_or(0, |m| m.local)
    }

    /// The kill list: per player, (kills, deaths). Empty in single player.
    pub fn mp_scores(&self) -> &[(i16, i16)] {
        self.mp.as_ref().map_or(&[], |m| &m.scores[..])
    }

    /// The local ship's state to send.
    pub fn mp_local_state(&self) -> ShipState {
        let p = self.player_object();
        let pl = &self.player;
        let mut flags = 0;
        if p.phys.thrust.dot(p.orient.f) > 0.0 {
            flags |= ship_flags::THRUSTING;
        }
        if pl.cloak > 0.0 {
            flags |= ship_flags::CLOAKED;
        }
        if pl.invulnerable > 0.0 {
            flags |= ship_flags::INVULNERABLE;
        }
        if pl.dead {
            flags |= ship_flags::DEAD;
        }
        if self.player_exploded() {
            flags |= ship_flags::EXPLODED;
        }
        if self.input.fire_primary {
            flags |= ship_flags::FIRING;
        }
        if self.input.fire_secondary {
            flags |= ship_flags::FIRING_SECONDARY;
        }
        ShipState {
            segment: p.segment,
            pos: a3(p.pos),
            orient: [a3(p.orient.r), a3(p.orient.u), a3(p.orient.f)],
            vel: a3(p.phys.velocity),
            rotvel: a3(p.phys.rotvel),
            flags,
            weapon: (pl.primary & 15) | (pl.secondary << 4),
            shields: pl.shields.clamp(0.0, 255.0) as u8,
            time_ms: (self.time * 1000.0) as u32,
        }
    }

    /// The events this machine produced since the last call (its shots, damage it
    /// took from other players, its death, respawn, drops and pickups, kill-list row).
    pub fn mp_take_events(&mut self) -> Vec<NetEvent> {
        match &mut self.mp {
            Some(m) => core::mem::replace(&mut m.out, Vec::with_capacity(64)),
            None => Vec::new(),
        }
    }

    /// The one-way delay to player `player` (half the round trip the net layer
    /// measures), seconds: its ship is drawn that much further along. Default 0: only
    /// the jitter above the quickest state is made up.
    pub fn mp_set_lag(&mut self, player: u8, secs: f32) {
        if let Some(r) = self.mp.as_mut().and_then(|m| m.remotes.get_mut(usize::from(player))) {
            r.lag = if secs.is_finite() { secs.clamp(0.0, 0.5) } else { 0.0 };
        }
    }

    /// Sends a chat message (`multi_send_message`).
    pub fn mp_chat(&mut self, text: &str) {
        if let Some(m) = &mut self.mp {
            m.push(NetEvent::Chat { text: String::from(text) });
        }
    }

    /// A state of player `player`'s ship arrived: creates its ship on the first one,
    /// otherwise retargets it (older states than the newest are ignored).
    pub fn mp_remote_state(&mut self, player: u8, s: &ShipState) {
        let now = self.time;
        let Some(m) = &mut self.mp else { return };
        let i = usize::from(player);
        if player == m.local || i >= m.remotes.len() {
            return;
        }
        let r = &mut m.remotes[i];
        if let Some(old) = r.state {
            let d = s.time_ms.wrapping_sub(old.time_ms) as i32;
            // Out of order: drop it. A big jump back is the other side restarting.
            if d <= 0 && d > -5000 {
                return;
            }
        }
        let offset = ((now * 1000.0) as u32).wrapping_sub(s.time_ms) as i32;
        let best = match r.best_offset {
            // Creep up 1 ms per state so a clock drift doesn't pin it.
            Some(b) if offset.wrapping_sub(b) >= 0 => b.wrapping_add(1).min(offset),
            _ => offset,
        };
        r.best_offset = Some(best);
        r.late = (offset.wrapping_sub(best) as f32 / 1000.0).clamp(0.0, 0.5);
        r.state = Some(*s);
        r.recv_time = now;
        let first = r.obj.is_none();
        let dead = s.flags & ship_flags::DEAD != 0;
        let exploded = s.flags & ship_flags::EXPLODED != 0;
        let (was_dead, was_exploded) = (r.dead, r.exploded);
        r.dead = dead || exploded;
        r.exploded = exploded;
        if first {
            self.mp_spawn_remote(player);
        }
        if exploded && !was_exploded {
            self.mp_remote_blow_up(player);
        }
        if !dead && !exploded && (was_dead || was_exploded) {
            // Back from the dead without a Respawn event yet: show it.
            self.mp_remote_alive(player, true);
        }
    }

    /// Applies an event from player `from`.
    pub fn mp_apply(&mut self, from: u8, e: &NetEvent) {
        let Some(m) = &self.mp else { return };
        let local = m.local;
        if from == local || usize::from(from) >= m.remotes.len() {
            return;
        }
        match e {
            NetEvent::Fire { weapon, pos, dir, segment, .. } => self.mp_remote_fire(from, *weapon, v3(*pos), v3(*dir), *segment),
            NetEvent::Damage { target, amount, .. } => {
                // Only for display: the target's machine has applied it.
                if let Some(id) = self.mp_remote_obj(*target) {
                    if let Some(o) = self.objects.get_mut(id) {
                        o.shields -= *amount;
                    }
                }
            }
            NetEvent::Death { player, killer } => {
                if *player == local {
                    return;
                }
                if let Some(r) = self.mp.as_mut().and_then(|m| m.remotes.get_mut(usize::from(*player))) {
                    r.dead = true;
                }
                if let Some(id) = self.mp_remote_obj(*player) {
                    if let Some(o) = self.objects.get_mut(id) {
                        o.kind = obj_type::GHOST;
                    }
                }
                self.mp_count_kill(*player, *killer);
            }
            NetEvent::Respawn { player, start } => {
                if *player == local {
                    return;
                }
                let (pos, orient, seg) = self.mp_start_pos(*start);
                if let Some(r) = self.mp.as_mut().and_then(|m| m.remotes.get_mut(usize::from(*player))) {
                    // Its next state will be from the new life.
                    r.state = Some(ShipState {
                        segment: seg,
                        pos: a3(pos),
                        orient: [a3(orient.r), a3(orient.u), a3(orient.f)],
                        vel: [0.0; 3],
                        rotvel: [0.0; 3],
                        flags: ship_flags::INVULNERABLE,
                        weapon: 0,
                        shields: 100,
                        time_ms: r.state.map_or(0, |s| s.time_ms),
                    });
                    r.recv_time = self.time;
                    r.late = 0.0;
                }
                if self.mp_remote_obj(*player).is_none() {
                    self.mp_spawn_remote(*player);
                }
                self.mp_remote_alive(*player, false);
                if let Some(id) = self.mp_remote_obj(*player) {
                    if let Some(o) = self.objects.get_mut(id) {
                        o.pos = pos;
                        o.orient = orient;
                        o.segment = seg;
                    }
                }
                let size = self.player_object().size;
                self.create_explosion(usize::from(seg), pos, size, crate::weapons::death::VCLIP_PLAYER_APPEARANCE);
            }
            NetEvent::Powerup { kind, segment, pos, picked } => {
                if *picked {
                    self.mp_remove_powerup(*kind, v3(*pos));
                } else {
                    let n = self.mp.as_mut().and_then(|m| m.remotes.get_mut(usize::from(from))).map_or(0, |r| {
                        r.eggs += 1;
                        r.eggs - 1
                    });
                    self.mp_spawn_egg(*kind, *segment, *pos, n);
                }
            }
            NetEvent::Chat { text } => {
                let t = text!("{}: {}", who(local, from), text);
                self.message(t);
            }
            NetEvent::Score { player, kills, deaths } => {
                if let Some(m) = &mut self.mp {
                    if *player != m.local {
                        if let Some(s) = m.scores.get_mut(usize::from(*player)) {
                            *s = (*kills, *deaths);
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------ internals

    /// Start position for player `n`: the level's n-th player start (Descent's
    /// `Player_init[n]`, the `PLAYER` objects in file order, then the `COOP` ones).
    pub(crate) fn mp_start_pos(&self, n: u8) -> (Vec3, Mat3, u16) {
        if self.starts.is_empty() {
            return self.start;
        }
        self.starts[usize::from(n) % self.starts.len()]
    }

    fn convert_powerup(&mut self, id: ObjId, kind: u8) {
        let Some(p) = self.tables.powerups.get(usize::from(kind)).copied() else { return };
        let Ok(vclip) = u16::try_from(p.vclip) else { return };
        if let Some(o) = self.objects.get_mut(id) {
            o.kind = obj_type::POWERUP;
            o.id = kind;
            o.size = p.size;
            o.render = Render::Vclip { vclip, time: 0.0 };
        }
    }

    /// What this machine knows of player `player` (`None` for the local player and
    /// in single player).
    pub fn mp_remote(&self, player: u8) -> Option<&Remote> {
        let m = self.mp.as_ref()?;
        m.remotes.get(usize::from(player)).filter(|_| player != m.local)
    }

    /// Player `player`'s ship object, while it exists.
    pub fn mp_remote_obj(&self, player: u8) -> Option<ObjId> {
        let (id, sig) = self.mp.as_ref()?.remotes.get(usize::from(player))?.obj?;
        self.objects.get(id).filter(|o| o.signature == sig).map(|_| id)
    }

    /// A homing weapon may lock onto ship `id`: alive and not cloaked.
    pub(crate) fn mp_ship_trackable(&self, id: ObjId) -> bool {
        if id == self.player_id {
            return !self.player.dead && self.player.cloak <= 0.0;
        }
        self.mp_ship_state(id).is_some_and(|(r, s)| !r.dead && s.flags & ship_flags::CLOAKED == 0)
    }

    /// Ship `id` (remote) is invulnerable, as its last state says.
    pub(crate) fn mp_ship_invulnerable(&self, id: ObjId) -> bool {
        self.mp_ship_state(id).is_some_and(|(_, s)| s.flags & ship_flags::INVULNERABLE != 0)
    }

    fn mp_ship_state(&self, id: ObjId) -> Option<(&Remote, ShipState)> {
        let p = self.mp_player_of(Some(id))?;
        let r = self.mp.as_ref()?.remotes.get(usize::from(p))?;
        Some((r, r.state?))
    }

    /// The player number of a ship object (local or remote).
    pub(crate) fn mp_player_of(&self, id: Option<ObjId>) -> Option<u8> {
        let m = self.mp.as_ref()?;
        let id = id?;
        if id == self.player_id {
            return Some(m.local);
        }
        let sig = self.objects.get(id)?.signature;
        m.remotes.iter().position(|r| r.obj == Some((id, sig))).map(|p| p as u8)
    }

    fn mp_spawn_remote(&mut self, player: u8) {
        let Some(m) = &self.mp else { return };
        let Some(r) = m.remotes.get(usize::from(player)).copied() else { return };
        let (pos, orient, seg) = match r.state {
            Some(s) => (v3(s.pos), mat(&s.orient), s.segment),
            None => self.mp_start_pos(player),
        };
        let seg = self.mine.find_segment(pos, Some(usize::from(seg))).unwrap_or(usize::from(seg).min(self.mine.segs.len().saturating_sub(1))) as u16;
        let me = self.player_object();
        let mut o = Object::new(obj_type::PLAYER, player, seg, pos, orient, me.size);
        o.movement = Movement::None;
        o.phys = me.phys;
        o.phys.flags = pf::TURNROLL;
        o.phys.velocity = r.state.map_or(Vec3::ZERO, |s| v3(s.vel));
        o.phys.thrust = Vec3::ZERO;
        o.phys.rotthrust = Vec3::ZERO;
        o.render = self.tables.objects.player_model.map_or(Render::None, |model| Render::Model { model, tmap_override: None });
        if r.dead {
            o.kind = obj_type::GHOST;
        }
        if r.exploded || r.state.is_some_and(|s| s.flags & ship_flags::CLOAKED != 0) {
            o.render = Render::None;
        }
        let Some(id) = self.spawn(o) else { return };
        *self.weapons.aux_mut(id) = Default::default();
        let sig = self.objects.get(id).map_or(0, |o| o.signature);
        if let Some(r) = self.mp.as_mut().and_then(|m| m.remotes.get_mut(usize::from(player))) {
            r.obj = Some((id, sig));
        }
    }

    /// A remote ship blew up (`multi_do_player_explode`): the explosion where it is,
    /// and it stops being drawn.
    fn mp_remote_blow_up(&mut self, player: u8) {
        let Some(id) = self.mp_remote_obj(player) else { return };
        let Some(o) = self.objects.get(id).copied() else { return };
        let vclip = if self.tables.ship_expl_vclip > -1 { self.tables.ship_expl_vclip } else { crate::weapons::vclip::SMALL_EXPLOSION };
        self.push_event(Event::Sound { id: crate::weapons::snd::BADASS_EXPLOSION, pos: Some(o.pos), volume: 1.0 });
        self.create_explosion(usize::from(o.segment), o.pos, o.size * crate::weapons::EXPLOSION_SCALE, vclip);
        if let Some(ob) = self.objects.get_mut(id) {
            ob.kind = obj_type::GHOST;
            ob.render = Render::None;
        }
    }

    /// A remote ship is alive again: hittable and drawn; `snap` moves it onto its
    /// state at once.
    fn mp_remote_alive(&mut self, player: u8, snap: bool) {
        let model = self.tables.objects.player_model;
        let Some(m) = &mut self.mp else { return };
        let Some(r) = m.remotes.get_mut(usize::from(player)) else { return };
        r.dead = false;
        r.exploded = false;
        let st = r.state;
        let Some(id) = self.mp_remote_obj(player) else { return };
        if let Some(o) = self.objects.get_mut(id) {
            o.kind = obj_type::PLAYER;
            o.flags &= !(object_flags::EXPLODING | object_flags::SHOULD_BE_DEAD);
            o.render = model.map_or(Render::None, |model| Render::Model { model, tmap_override: None });
            if let (true, Some(s)) = (snap, st) {
                o.pos = v3(s.pos);
                o.orient = mat(&s.orient);
                o.segment = s.segment;
            }
        }
        if let Some(s) = st.filter(|_| snap) {
            let seg = self.mine.find_segment(v3(s.pos), Some(usize::from(s.segment)));
            if let (Some(seg), Some(o)) = (seg, self.objects.get_mut(id)) {
                o.segment = seg as u16;
            }
        }
    }

    /// `multi_do_fire`: a remote player's shot, as a real weapon here (it can hit the
    /// local ship). The other bolts of a volley (same weapon, same tick) are silent.
    fn mp_remote_fire(&mut self, from: u8, weapon: u8, pos: Vec3, dir: Vec3, segment: u16) {
        let id = weapon & fire_weapon::ID_MASK;
        if self.tables.weapon(id).is_none() {
            return;
        }
        if self.mp_remote_obj(from).is_none() {
            self.mp_spawn_remote(from);
        }
        let Some(parent) = self.mp_remote_obj(from) else { return };
        let ticks = self.ticks;
        let Some(r) = self.mp.as_mut().and_then(|m| m.remotes.get_mut(usize::from(from))) else { return };
        let silent = r.fire_tick == ticks && r.fire_weapon == id;
        r.fire_tick = ticks;
        r.fire_weapon = id;
        let hint = usize::from(segment).min(self.mine.segs.len().saturating_sub(1));
        let Some(seg) = self.mine.find_segment(pos, Some(hint)) else { return };
        // The shooter's ship is where the shot left it (its velocity counts for
        // proximity bombs).
        let Some(shot) = self.fire_weapon(parent, id, pos, seg, dir, !silent) else { return };
        self.weapons.aux_mut(shot).multiplier = fire_weapon::multiplier(weapon >> 5);
        if silent {
            if let Some(o) = self.objects.get_mut(shot) {
                o.flags |= object_flags::SILENT;
            }
        }
        if self.tables.weapon(id).is_some_and(|w| w.homing) {
            let goal = self.find_homing_object(shot);
            let a = self.weapons.aux_mut(shot);
            a.track = goal.map(|g| g.0);
            a.track_sig = goal.map_or(0, |g| g.1);
        }
    }

    /// The local player fired a shot (`player_fire_gun`): tell the others.
    pub(crate) fn mp_fired(&mut self, shot: ObjId, pos: Vec3, seg: u16, dir: Vec3) {
        let Some(o) = self.objects.get(shot).copied() else { return };
        let mult = self.weapons.aux(shot).multiplier;
        let Some(m) = &mut self.mp else { return };
        m.shot_id = m.shot_id.wrapping_add(1);
        let weapon = (o.id & fire_weapon::ID_MASK) | fire_weapon::code(mult) << 5;
        let e = NetEvent::Fire { weapon, pos: a3(pos), dir: a3(dir.normalized()), segment: seg, shot_id: m.shot_id };
        m.push(e);
    }

    /// `apply_damage_to_player` with its source: `source` is the shooter's object.
    /// Damage from another player's shot is reported to the others (`Damage`), and a
    /// killing blow names the killer.
    pub(crate) fn damage_player_from(&mut self, amount: f32, source: Option<ObjId>, weapon: u8) {
        let from = self.mp_player_of(source);
        let (was_dead, before) = (self.player.dead, self.player.shields);
        self.damage_player(amount);
        let Some(m) = &mut self.mp else { return };
        let Some(from) = from else { return };
        if from != m.local && self.player.shields < before {
            m.push(NetEvent::Damage { target: m.local, from, amount: before - self.player.shields, weapon });
        }
        if !was_dead && self.player.dead {
            m.killer = Some(from);
        }
    }

    /// `multi_compute_kill`: a kill for the killer, a death for the killed; a suicide
    /// costs a kill. Our own row changed: send it.
    fn mp_count_kill(&mut self, killed: u8, killer: u8) {
        let Some(m) = &mut self.mp else { return };
        let local = m.local;
        let n = m.scores.len();
        if usize::from(killed) >= n || usize::from(killer) >= n {
            return;
        }
        m.scores[usize::from(killed)].1 += 1;
        if killer == killed {
            m.scores[usize::from(killed)].0 -= 1;
        } else {
            m.scores[usize::from(killer)].0 += 1;
        }
        if killed == local || killer == local {
            let (kills, deaths) = m.scores[usize::from(local)];
            m.push(NetEvent::Score { player: local, kills, deaths });
        }
        let t = if killer == killed {
            text!("{} committed suicide!", who(local, killed))
        } else if killer == local {
            text!("You killed {}!", who(local, killed))
        } else {
            text!("{} killed {}!", who(local, killer), who(local, killed))
        };
        self.message(t);
    }

    /// Per tick (from `tick`, before the collisions): the local death is announced
    /// once, and remote ships move.
    pub(crate) fn mp_tick(&mut self) {
        let dead = self.player.dead;
        let Some(m) = &mut self.mp else { return };
        if dead && !m.death_sent {
            m.death_sent = true;
            let (local, killer) = (m.local, m.killer.unwrap_or(m.local));
            m.push(NetEvent::Death { player: local, killer });
            self.mp_count_kill(local, killer);
        }
        let n = self.mp.as_ref().map_or(0, |m| m.remotes.len());
        for p in 0..n as u8 {
            self.mp_move_remote(p);
        }
        self.mp_ship_contact();
    }

    /// Extrapolates player `p`'s ship from its newest state by its velocity and
    /// rotation, and pulls the drawn ship towards that (snapping when far off).
    fn mp_move_remote(&mut self, p: u8) {
        let Some(id) = self.mp_remote_obj(p) else { return };
        let Some(r) = self.mp.as_ref().and_then(|m| m.remotes.get(usize::from(p)).copied()) else { return };
        let Some(s) = r.state else { return };
        let Some(o) = self.objects.get(id).copied() else { return };
        let dt = self.tick;
        let age = (self.time - r.recv_time + r.late + r.lag).clamp(0.0, MAX_EXTRAPOLATE);
        let vel = v3(s.vel);
        let rv = v3(s.rotvel) * (age * crate::mathx::TAU);
        let target_orient = crate::mathx::rotate_local(&mat(&s.orient), rv.x, rv.y, rv.z);
        let target = v3(s.pos) + vel * age;
        // Moving on with the state's velocity, then pulled onto the extrapolation.
        let moved = o.pos + vel * dt;
        let err = target - moved;
        let (pos, seg) = if err.len_sq() > SNAP_DISTANCE * SNAP_DISTANCE || usize::from(o.segment) >= self.mine.segs.len() {
            let hint = usize::from(s.segment).min(self.mine.segs.len().saturating_sub(1));
            match self.mine.find_segment(target, Some(hint)) {
                Some(seg) => (target, seg),
                None => (v3(s.pos), hint),
            }
        } else {
            let k = (PULL_RATE * dt).min(1.0);
            let want = moved + err * k;
            // Through the mine like a point: never into a wall.
            let hit = self.sweep(usize::from(o.segment), o.pos, want, 0.0);
            (hit.pos, usize::from(hit.seg))
        };
        let k = (PULL_RATE * 1.5 * dt).min(1.0);
        let f = o.orient.f + (target_orient.f - o.orient.f) * k;
        let u = o.orient.u + (target_orient.u - o.orient.u) * k;
        let cloaked = s.flags & ship_flags::CLOAKED != 0;
        let model = self.tables.objects.player_model;
        if let Some(ob) = self.objects.get_mut(id) {
            ob.pos = pos;
            ob.segment = seg as u16;
            ob.orient = if f.len_sq() > 1e-6 { Mat3::look_along(f, u) } else { target_orient };
            ob.phys.velocity = vel;
            ob.phys.rotvel = v3(s.rotvel);
            if !r.exploded {
                ob.render = if cloaked { Render::None } else { model.map_or(Render::None, |model| Render::Model { model, tmap_override: None }) };
            }
            if !r.dead && ob.kind == obj_type::GHOST {
                ob.kind = obj_type::PLAYER;
            }
            if r.dead && ob.kind == obj_type::PLAYER {
                ob.kind = obj_type::GHOST;
            }
        }
    }

    /// `collide_player_and_player`: the local ship touching a remote one is pushed
    /// out and bounced (the remote ship is moved by its own machine).
    fn mp_ship_contact(&mut self) {
        if self.player.dead {
            return;
        }
        let Some(me) = self.objects.get(self.player_id).copied() else { return };
        let n = self.mp.as_ref().map_or(0, |m| m.remotes.len());
        for p in 0..n as u8 {
            let Some(id) = self.mp_remote_obj(p) else { continue };
            let Some(o) = self.objects.get(id).copied() else { continue };
            if o.kind != obj_type::PLAYER {
                continue;
            }
            let d = me.pos - o.pos;
            let dist = d.len();
            let overlap = me.size + o.size - dist;
            if overlap <= 0.0 {
                continue;
            }
            let nrm = if dist > 1e-4 { d * (1.0 / dist) } else { me.orient.f };
            let hit = self.sweep(usize::from(me.segment), me.pos, me.pos + nrm * overlap, me.size);
            let closing = (me.phys.velocity - o.phys.velocity).dot(nrm);
            if let Some(pl) = self.objects.get_mut(self.player_id) {
                pl.pos = hit.pos;
                pl.segment = hit.seg;
                if closing < 0.0 {
                    // Equal masses: the normal part of the relative velocity swaps.
                    pl.phys.velocity = pl.phys.velocity - nrm * closing;
                }
            }
            return;
        }
    }

    /// `drop_player_eggs` in a network game: the powerup appears with a velocity
    /// every machine computes the same way, and the others are told.
    pub(crate) fn mp_drop_egg(&mut self, at: &Object, kind: u8, count: u8) {
        for _ in 0..count {
            let Some(m) = &mut self.mp else { return };
            let n = m.eggs;
            m.eggs += 1;
            let pos = a3(at.pos);
            m.push(NetEvent::Powerup { kind, segment: at.segment, pos, picked: false });
            self.mp_spawn_egg(kind, at.segment, pos, n);
        }
    }

    fn mp_spawn_egg(&mut self, kind: u8, segment: u16, pos: [f32; 3], n: u32) {
        let Some(p) = self.tables.powerups.get(usize::from(kind)).copied() else { return };
        let Ok(vc) = u16::try_from(p.vclip) else { return };
        let hint = usize::from(segment).min(self.mine.segs.len().saturating_sub(1));
        let Some(seg) = self.mine.find_segment(v3(pos), Some(hint)) else { return };
        let mut o = Object::new(obj_type::POWERUP, kind, seg as u16, v3(pos), Mat3::IDENTITY, p.size);
        o.render = Render::Vclip { vclip: vc, time: 0.0 };
        o.movement = Movement::Physics;
        o.phys.velocity = egg_velocity(pos, kind, n);
        o.phys.drag = 512.0 / 65536.0;
        o.phys.mass = 1.0;
        o.phys.flags = pf::BOUNCE;
        o.control = ascent_formats::gamedata::control_type::POWERUP;
        if let Some(id) = self.spawn(o) {
            *self.weapons.aux_mut(id) = Default::default();
        }
    }

    /// The local player picked up a powerup: the others remove theirs.
    pub(crate) fn mp_picked(&mut self, o: &Object) {
        if let Some(m) = &mut self.mp {
            m.push(NetEvent::Powerup { kind: o.id, segment: o.segment, pos: a3(o.pos), picked: true });
        }
    }

    /// Another player took a powerup: the nearest one of that kind near where it was
    /// taken goes (drops drift a little differently on each machine).
    fn mp_remove_powerup(&mut self, kind: u8, pos: Vec3) {
        const NEAR: f32 = 40.0;
        let mut best: Option<(ObjId, f32)> = None;
        for (id, o) in self.objects.iter() {
            if o.kind != obj_type::POWERUP || o.id != kind || o.is_dead() {
                continue;
            }
            let d = (o.pos - pos).len_sq();
            if d < NEAR * NEAR && best.map_or(true, |b| d < b.1) {
                best = Some((id, d));
            }
        }
        if let Some((id, _)) = best {
            self.kill(id);
        }
    }

    /// `DoPlayerDead` in a network game: a new ship at a random start position, rolled
    /// again while another ship is within `RESPAWN_MIN_DIST` (at most 16 tries; Descent
    /// 1's `init_player_object`/`multi` start choice), all keys; no lives are lost.
    pub(crate) fn mp_respawn(&mut self) {
        let Some(m) = &self.mp else { return };
        let local = m.local;
        let remotes = m.remotes.len() as u8;
        let count = self.starts.len().clamp(1, 255) as u32;
        let mut start = local;
        for _ in 0..MAX_PLAYERS * 2 {
            start = (self.rand() as u32 % count) as u8;
            let (pos, _, _) = self.mp_start_pos(start);
            let mut near = f32::MAX;
            for p in 0..remotes {
                if let Some(o) = self.mp_remote_obj(p).and_then(|id| self.objects.get(id)).filter(|o| o.kind == obj_type::PLAYER) {
                    near = near.min((o.pos - pos).len());
                }
            }
            if near >= RESPAWN_MIN_DIST {
                break;
            }
        }
        self.start = self.mp_start_pos(start);
        self.respawn();
        if RESPAWN_INVULNERABLE > 0.0 {
            self.player.invulnerable = RESPAWN_INVULNERABLE;
        }
        self.player.keys = keys::BLUE | keys::RED | keys::GOLD;
        if let Some(m) = &mut self.mp {
            m.killer = None;
            m.death_sent = false;
            m.push(NetEvent::Respawn { player: m.local, start });
        }
    }
}

fn mat(o: &[[f32; 3]; 3]) -> Mat3 {
    Mat3::look_along(v3(o[2]), v3(o[1]))
}
