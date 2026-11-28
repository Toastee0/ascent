//! The reactor (Descent 1 `cntrlcen.c` `do_controlcen_frame`, `fuelcen.c`
//! `controlcen_proc`, track E): once hit, or once it has seen the player nearby, it
//! shoots at him from the gun facing him best. When its shields run out the mine's
//! self-destruct countdown starts: the ship is rocked harder and harder, the seconds
//! are spoken, a siren sounds in the reactor room, and when time runs out the screen
//! whites out over four seconds and the player dies in the blast (a life lost, no
//! end-of-level bonus, the level over).

use ascent_render::math::Vec3;

use crate::api::Event;
use crate::game::{Game, NDL};
use crate::object::{object_flags, ObjId};
use crate::weapons::{to_world, vclip};

/// `CONTROLCEN_WEAPON_NUM`: what the reactor fires.
const REACTOR_WEAPON: u8 = 6;
/// `BASE_CONTROL_CENTER_EXPLOSION_TIME`: the countdown at insane; five seconds more
/// per easier level (50 s as a trainee).
const BASE_COUNTDOWN: f32 = 30.0;

pub mod sound {
    pub const WARNING_SIREN: i16 = 32;
    pub const MINE_BLEW_UP: i16 = 33;
    /// "0 seconds" .. "9 seconds".
    pub const COUNTDOWN_0_SECS: i16 = 100;
    pub const COUNTDOWN_13_SECS: i16 = 113;
    /// Played one second into the countdown ("self-destruct sequence activated").
    pub const COUNTDOWN_29_SECS: i16 = 114;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reactor {
    /// The level's reactor (none on boss levels: the boss's death starts the
    /// countdown, and the level's reactor object is turned into a ghost).
    pub id: Option<ObjId>,
    /// `Control_center_been_hit` / `_player_been_seen`: it fires once either is set.
    pub been_hit: bool,
    pub player_seen: bool,
    pub next_fire: f32,
    /// Seconds into the countdown (`None`: the reactor stands).
    pub countdown: Option<f32>,
    /// The countdown's length at this difficulty.
    pub total: f32,
    /// Where it stood (the siren and the countdown explosions).
    pub seg: u16,
    pub pos: Vec3,
    /// The countdown ran out: the player died in the blast.
    pub mine_blew: bool,
}

impl Reactor {
    pub fn new(id: Option<ObjId>) -> Self {
        Reactor { id, been_hit: false, player_seen: false, next_fire: 0.0, countdown: None, total: 0.0, seg: 0, pos: Vec3::ZERO, mine_blew: false }
    }

    /// `Fuelcen_seconds_left` for the HUD ("T-n s"), or -1 when nothing is shown.
    pub fn seconds_left(&self) -> i32 {
        match self.countdown {
            Some(t) => {
                let left = self.total as i32 - t as i32;
                if (0..127).contains(&left) {
                    left
                } else {
                    -1
                }
            }
            None => -1,
        }
    }
}

impl Game {
    /// `do_controlcen_destroyed_stuff`: the countdown starts. `id`: the reactor that
    /// blew up; `None` for a boss's death (the siren sounds where the level's ghosted
    /// reactor stood, recorded by `boss_init`).
    pub(crate) fn start_countdown(&mut self, id: Option<ObjId>) {
        if let Some(o) = id.and_then(|id| self.objects.get(id)) {
            self.reactor.seg = o.segment;
            self.reactor.pos = o.pos;
        }
        if self.reactor.countdown.is_some() {
            return;
        }
        self.reactor.total = BASE_COUNTDOWN + f32::from(NDL - 1 - self.difficulty.min(NDL - 1)) * 5.0;
        self.reactor.countdown = Some(0.0);
    }

    pub(crate) fn reactor_frame(&mut self) {
        match self.reactor.countdown {
            None => self.reactor_fire(),
            Some(t) => self.countdown_frame(t),
        }
    }

    /// `do_controlcen_frame`.
    fn reactor_fire(&mut self) {
        let Some(id) = self.reactor.id else { return };
        let Some(o) = self.objects.get(id).copied() else { return };
        if o.flags & object_flags::EXPLODING != 0 {
            return;
        }
        let player = *self.player_object();
        let mut r = self.reactor;
        if !(r.been_hit || r.player_seen) {
            // Every so often: has the player come into view within 200 units?
            if self.ticks % 8 == 0 {
                let d = player.pos - o.pos;
                if d.len() < 200.0 {
                    let mut pos = o.pos;
                    r.player_seen = self.player_visible_from(id, &mut pos, 0.0, d.normalized()) != 0;
                    r.next_fire = 0.0;
                }
            }
            self.reactor = r;
            return;
        }
        let dead_a_while = self.death.is_some_and(|d| self.time > d.time_of_death + 2.0);
        if r.next_fire < 0.0 && !dead_a_while {
            let target = if self.player.cloak > 0.0 { self.believed_player_pos(id) } else { player.pos };
            // calc_best_gun: the gun pointing most towards the player.
            let guns = self.tables.reactor_guns;
            let mut best = (o.pos, (target - o.pos).normalized());
            let mut best_dot = -2.0f32;
            for g in 0..usize::from(guns.n).min(4) {
                let gp = o.pos + to_world(&o.orient, guns.points[g]);
                let v = (target - gp).normalized();
                let dot = v.dot(to_world(&o.orient, guns.dirs[g]));
                if dot > best_dot {
                    best_dot = dot;
                    best = (gp, v);
                }
            }
            let (gp, dir) = best;
            if (target - gp).len() > 300.0 {
                r.been_hit = false;
                r.player_seen = false;
                self.reactor = r;
                return;
            }
            self.fire_weapon_easy(id, REACTOR_WEAPON, gp, dir, true);
            // A quarter of the time a second shot, off to the side, for a moving player.
            if self.rand() < 32767 / 4 {
                let off = (dir + self.random_vector() * 0.25).normalized();
                self.fire_weapon_easy(id, REACTOR_WEAPON, gp, off, true);
            }
            r.next_fire = f32::from(NDL - self.difficulty.min(NDL - 1)) * 0.25;
        } else {
            r.next_fire -= self.tick;
        }
        self.reactor = r;
    }

    /// `controlcen_proc`: one tick of the self-destruct countdown (`old`: seconds in).
    fn countdown_frame(&mut self, old: f32) {
        let total = self.reactor.total;
        // Rock the ship, harder as the end nears.
        let fc = (total as i32 - old as i32).min(16);
        let k = 3.0 / 16.0 + (16 - fc) as f32 / 32.0;
        let rx = (self.rand() - 16384) as f32 / 65536.0 * k;
        let rz = (self.rand() - 16384) as f32 / 65536.0 * k;
        if let Some(p) = self.objects.get_mut(self.player_id) {
            p.phys.rotvel.x += rx;
            p.phys.rotvel.z += rz;
        }
        let t = old + self.tick;
        self.reactor.countdown = Some(t);
        let left = total as i32 - t as i32;
        let voice = total - 12.75;
        if old < voice && t >= voice {
            self.push_event(Event::Sound { id: sound::COUNTDOWN_13_SECS, pos: None, volume: 1.0 });
        }
        if old as i32 != t as i32 {
            if (0..10).contains(&left) {
                self.push_event(Event::Sound { id: sound::COUNTDOWN_0_SECS + left as i16, pos: None, volume: 1.0 });
            }
            if left == total as i32 - 1 {
                self.push_event(Event::Sound { id: sound::COUNTDOWN_29_SECS, pos: None, volume: 1.0 });
            }
        }
        if t < total {
            // Every 0.65 s after the first five: the siren, and Descent's explosion at the
            // reactor room's centre (its size is `size * 10` as a fix: a 0.002-unit
            // puff, faithfully all but invisible).
            let (size, osize) = ((t / 0.65) as i32, (old / 0.65) as i32);
            if size != osize && t > 5.0 {
                let seg = usize::from(self.reactor.seg);
                if let Some(s) = self.mine.segs.get(seg) {
                    let c = s.center;
                    self.create_explosion(seg, c, (size * 10) as f32 / 65536.0, vclip::SMALL_EXPLOSION);
                    self.push_event(Event::Sound { id: sound::WARNING_SIREN, pos: Some(c), volume: 1.0 });
                }
            }
        } else {
            if old < total {
                self.push_event(Event::Sound { id: sound::MINE_BLEW_UP, pos: None, volume: 1.0 });
            }
            // Four seconds to total whiteness, then the player dies in the blast.
            let flash = ((t - total) * 16.0) as i32;
            self.palette_add = [flash; 3];
            if flash > 64 {
                self.mine_blew();
            }
        }
    }

    /// `DoPlayerDead` once the mine has blown: a life lost, nothing carried out (so no
    /// bonus), and the level is over (game over with no lives left).
    fn mine_blew(&mut self) {
        self.reactor.mine_blew = true;
        self.reactor.countdown = None;
        self.palette_add = [0; 3];
        self.player.lives -= 1;
        self.player.hostages_on_board = 0;
        self.player.energy = 0.0;
        self.player.shields = 0.0;
        self.push_event(Event::MineBlewUp);
        if self.player.lives <= 0 {
            self.player.dead = true;
            self.push_event(Event::GameOver);
        } else if !self.exited {
            self.exited = true;
            let bonus = self.level_bonus();
            self.push_event(Event::LevelEnd { secret: false, bonus });
        }
    }
}
