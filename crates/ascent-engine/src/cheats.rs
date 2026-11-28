//! Descent 1's typed cheats: the `game()` key loop (game.c, `FINAL_CHEATS`) and John's
//! codes in ai.c (`john_cheat_func_1..4`).
//!
//! Every key the player presses goes past each code's own index: a key equal to the
//! code's next letter advances it, any other key (a different letter, a digit, Shift,
//! an arrow, the fire key...) sends it back to 0, and the key that broke the run is
//! not tried again as a first letter. So "ggabbagabbahey" does not count, exactly as
//! in the original. `gabbagabbahey` works at any time; everything else only once cheats
//! are on, and turning them on zeroes the score (no points are scored after that).
//!
//! | code | effect | source |
//! |---|---|---|
//! | `gabbagabbahey` | cheats on, score 0 | game.c `cheat_enable_keys` |
//! | `scourge` | laser 4, quad, vulcan, spreadfire; concussion, homing, proximity full; energy 200 | `cheat_wowie` |
//! | `bigred` | every weapon, all ammo full; energy 200, laser 4, quad | `new_cheats` (xor 0xaa) |
//! | `mitzi` | all three keys | `cheat_allkeys` |
//! | `racerx` | invulnerability on/off (1030 s) | `cheat_invuln` |
//! | `guile` | cloak on/off (30 s) | `cheat_cloak` |
//! | `twilight` | shields 200 | `cheat_shield` |
//! | `farmerjoe` | "Warp to which level?" | `cheat_warp` (the platform asks) |
//! | `astral` | ghosty mode: fly through walls and closed doors | `cheat_astral` |
//! | `buggin` | turbo mode: the game runs at double speed | `new_cheats` |
//! | `bruin` | extra life (up to 50) | `new_cheats` |
//! | `flash` | energy powerups along the way to the exit | `new_cheats`, `create_special_path` |
//! | `ahimsa` | robot firing on/off (this level) | `new_cheats` |
//! | `poboys` | the reactor's countdown starts | ai.c `john_cheats_1` |
//! | `porgys` | rapid fire + mega-wowie-zowie | ai.c `john_cheats_2` |
//! | `lunacy` | insane robot movement, rookie firing | ai.c `john_cheats_3` |
//! | `pletch` + 3 digits | robots take texture nnn where hit (999: off) | ai.c `john_cheat_func_4` |

use alloc::vec::Vec;

use ascent_formats::gamedata::{control_type, obj_type};
use ascent_render::math::Mat3;

use crate::api::keys;
use crate::game::{powerup, Game, MAX_ENERGY, MAX_LASER_LEVEL, MAX_SHIELDS, NDL, SECONDARY_AMMO_MAX, VULCAN_AMMO_MAX};
use crate::object::{Movement, Object, ObjId, Render};
use crate::text;

/// A completed cheat code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cheat {
    Enable,
    Wowie,
    Wowie2,
    AllKeys,
    Invulnerable,
    Cloak,
    Shields,
    /// The platform asks for a level number (`TXT_WARP_TO_LEVEL`) and starts it.
    Warp,
    Astral,
    Turbo,
    ExtraLife,
    ExitPath,
    RobotFiring,
    KillReactor,
    RapidFire,
    Lunacy,
    /// `pletch` and three digits: the texture number.
    Paint(u16),
}

/// The cheats in force for the rest of the game (Descent's globals cleared by
/// `game_disable_cheats` when a game starts): carried from level to level with the
/// player's state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheatFlags {
    /// `Cheats_enabled`.
    pub enabled: bool,
    /// `Game_turbo_mode`.
    pub turbo: bool,
    /// `Laser_rapid_fire == 0xBADA55`.
    pub rapid_fire: bool,
    /// `Physics_cheat_flag == 0xBADA55`.
    pub ghost: bool,
    /// `Lunacy`.
    pub lunacy: bool,
    /// `Ugly_robot_cheat == 0xBADA55`: the texture `Ugly_robot_texture`.
    pub paint: Option<u16>,
}

/// One code: its letters, whether it needs cheats on, and whether its index goes back
/// to 0 once it is complete (`cheat_enable_index` and `cheat_turbomode_index` are not:
/// the next key is compared past the code's end and always resets it).
struct Code {
    letters: &'static [u8],
    cheat: Cheat,
    reset_when_done: bool,
}

const fn code(letters: &'static [u8], cheat: Cheat) -> Code {
    Code { letters, cheat, reset_when_done: true }
}

/// In the order the key loop tries them: `john_cheat_func_1`, the enable code,
/// `john_cheat_func_2`, the `FINAL_CHEATS` block, `john_cheat_func_3`
/// (`john_cheat_func_4`, `pletch`, is separate: it takes digits).
const CODES: [Code; 16] = [
    code(b"poboys", Cheat::KillReactor),
    Code { letters: b"gabbagabbahey", cheat: Cheat::Enable, reset_when_done: false },
    code(b"porgys", Cheat::RapidFire),
    code(b"scourge", Cheat::Wowie),
    code(b"bigred", Cheat::Wowie2),
    code(b"mitzi", Cheat::AllKeys),
    code(b"racerx", Cheat::Invulnerable),
    code(b"guile", Cheat::Cloak),
    code(b"twilight", Cheat::Shields),
    code(b"farmerjoe", Cheat::Warp),
    code(b"astral", Cheat::Astral),
    Code { letters: b"buggin", cheat: Cheat::Turbo, reset_when_done: false },
    code(b"bruin", Cheat::ExtraLife),
    code(b"flash", Cheat::ExitPath),
    code(b"ahimsa", Cheat::RobotFiring),
    code(b"lunacy", Cheat::Lunacy),
];
const ENABLE: usize = 1;

/// The typed-key watchers: one index per code.
#[derive(Debug, Clone, Default)]
pub struct CheatKeys {
    index: [u8; CODES.len()],
    /// `john_cheats_index_4` and `Ugly_robot_texture` as it is typed.
    pletch: u8,
    paint: u16,
}

impl CheatKeys {
    /// One key press: `key` is a lowercase or uppercase letter or a digit, anything
    /// else (0) for any other key or a key with Shift/Ctrl/Alt held (Descent's
    /// `KEY_SHIFTED` etc. never match a code). `enabled`: cheats are on. `endlevel`:
    /// the exit sequence runs (the key loop stops before `john_cheat_func_4`).
    /// Completed codes go to `out`, in the original's order.
    pub fn key(&mut self, key: u8, enabled: bool, endlevel: bool, out: &mut Vec<Cheat>) {
        let key = key.to_ascii_lowercase();
        let mut enabled = enabled;
        for (i, c) in CODES.iter().enumerate() {
            if i != ENABLE && !enabled {
                continue;
            }
            let ix = usize::from(self.index[i]);
            if c.letters.get(ix) == Some(&key) {
                self.index[i] += 1;
                if usize::from(self.index[i]) == c.letters.len() {
                    if c.reset_when_done {
                        self.index[i] = 0;
                    }
                    if i == ENABLE {
                        enabled = true;
                    }
                    out.push(c.cheat);
                }
            } else {
                self.index[i] = 0;
            }
        }
        if endlevel || !enabled {
            return;
        }
        // `john_cheat_func_4`: P L E T C H, then three digits.
        const PLETCH: &[u8] = b"pletch";
        match self.pletch {
            0 => {
                if key == b'p' {
                    self.pletch = 1;
                }
            }
            1..=5 => {
                if key == PLETCH[usize::from(self.pletch)] {
                    self.pletch += 1;
                } else {
                    self.pletch = 0;
                }
            }
            6..=8 => {
                if self.pletch == 6 {
                    self.paint = 0;
                }
                if key.is_ascii_digit() {
                    self.pletch += 1;
                    self.paint = self.paint * 10 + u16::from(key - b'0');
                    if self.pletch == 9 {
                        out.push(Cheat::Paint(self.paint));
                        self.pletch = 0;
                    }
                } else {
                    self.pletch = 0;
                }
            }
            _ => self.pletch = 0,
        }
    }
}

/// `SOUND_CHEATER` (the shareware has no sound 200: DXX-Rebirth plays
/// `SOUND_BAD_SELECTION` there).
fn cheater_sound(g: &Game) -> i16 {
    if g.tables.shareware { 156 } else { 200 }
}

const ON_OFF: [&str; 2] = ["Off", "On"];

/// `INVULNERABLE_TIME_MAX` past `GameTime + i2f(1000)`.
const CHEAT_INVULNERABLE_TIME: f32 = 1000.0 + crate::game::INVULNERABLE_TIME;
/// Laser bit flags of `PlayerState::primaries`: the shareware's laser, vulcan, spreadfire.
const SHAREWARE_PRIMARIES: u8 = 0b00111;

impl Game {
    /// A key the player pressed during play (see `CheatKeys::key`): runs every code
    /// it completes. Returns the last completed cheat, if any (the platform answers
    /// `Cheat::Warp` with its level prompt and `warp_to_level`).
    pub fn cheat_key(&mut self, key: u8) -> Option<Cheat> {
        let mut done: Vec<Cheat> = Vec::new();
        let (enabled, endlevel) = (self.player.cheats.enabled, self.exited);
        self.cheat_keys.key(key, enabled, endlevel, &mut done);
        let last = done.last().copied();
        for c in done {
            self.do_cheat(c);
        }
        last
    }

    /// The effect of one completed code, as the key loop does it.
    pub fn do_cheat(&mut self, c: Cheat) {
        let snd = cheater_sound(self);
        let sound = |g: &mut Game| g.push_event(crate::api::Event::Sound { id: snd, pos: None, volume: 1.0 });
        match c {
            Cheat::Enable => {
                self.message(text!("Cheats Enabled!!"));
                sound(self);
                self.player.cheats.enabled = true;
                self.player.score = 0;
            }
            Cheat::Wowie => {
                self.message(text!("Wowie Zowie Weapons!!"));
                sound(self);
                let p = &mut self.player;
                // `0xff ^ (HAS_PLASMA_FLAG | HAS_FUSION_FLAG)`, smart and mega likewise;
                // `Primary_ammo_max` is the vulcan's alone.
                p.primaries |= SHAREWARE_PRIMARIES;
                p.vulcan_ammo = VULCAN_AMMO_MAX;
                p.secondary_ammo[..3].copy_from_slice(&SECONDARY_AMMO_MAX[..3]);
                p.energy = MAX_ENERGY;
                p.laser_level = MAX_LASER_LEVEL;
                p.quad_lasers = true;
            }
            Cheat::Wowie2 => {
                self.message(text!("SUPER Wowie Zowie Weapons!!"));
                sound(self);
                // Every weapon (0xff). The shareware has no plasma, fusion, smart or
                // mega data, so there it gets what `do_megawow_powerup`'s SHAREWARE
                // build gives.
                let sw = self.tables.shareware;
                let p = &mut self.player;
                p.primaries = if sw { p.primaries | SHAREWARE_PRIMARIES } else { 0x1f };
                p.vulcan_ammo = VULCAN_AMMO_MAX;
                let n = if sw { 3 } else { 5 };
                p.secondary_ammo[..n].copy_from_slice(&SECONDARY_AMMO_MAX[..n]);
                p.energy = MAX_ENERGY;
                p.laser_level = MAX_LASER_LEVEL;
                p.quad_lasers = true;
            }
            Cheat::AllKeys => {
                self.message(text!("All Keys!"));
                sound(self);
                self.player.keys |= keys::BLUE | keys::RED | keys::GOLD;
            }
            Cheat::Invulnerable => {
                // `flags ^= PLAYER_FLAGS_INVULNERABLE`; `invulnerable_time = GameTime + i2f(1000)`.
                self.player.invulnerable = if self.player.invulnerable > 0.0 { 0.0 } else { CHEAT_INVULNERABLE_TIME };
                let on = self.player.invulnerable > 0.0;
                self.message(text!("Invulnerability {}!", ON_OFF[usize::from(on)]));
                sound(self);
            }
            Cheat::Cloak => {
                // `cloak_time = GameTime`: the usual 30 seconds from now.
                self.player.cloak = if self.player.cloak > 0.0 { 0.0 } else { crate::game::CLOAK_TIME };
                let on = self.player.cloak > 0.0;
                self.message(text!("Cloak {}!", ON_OFF[usize::from(on)]));
                sound(self);
                if on {
                    self.ai_do_cloak_stuff();
                }
            }
            Cheat::Shields => {
                self.message(text!("Shields Recharged!"));
                sound(self);
                self.player.shields = MAX_SHIELDS;
            }
            Cheat::Warp => sound(self),
            Cheat::Astral => {
                sound(self);
                self.player.cheats.ghost = !self.player.cheats.ghost;
                let on = self.player.cheats.ghost;
                self.message(text!("Ghosty mode {}!", ON_OFF[usize::from(on)]));
            }
            Cheat::Turbo => {
                self.player.cheats.turbo = !self.player.cheats.turbo;
                let on = self.player.cheats.turbo;
                self.message(text!("Turbo mode {}!", ON_OFF[usize::from(on)]));
                sound(self);
            }
            Cheat::ExtraLife => {
                if self.player.lives < 50 {
                    self.player.lives += 1;
                    self.message(text!("Extra life!"));
                    sound(self);
                }
            }
            Cheat::ExitPath => {
                if self.create_special_path() {
                    self.message(text!("Exit path illuminated!"));
                    sound(self);
                }
            }
            Cheat::RobotFiring => {
                // `Robot_firing_enabled`; the exit sequence keeps the robots quiet.
                if !self.exited {
                    self.robots.firing = !self.robots.firing;
                }
                let on = self.robots.firing;
                self.message(text!("Robot firing {}!", ON_OFF[usize::from(on)]));
                sound(self);
            }
            Cheat::KillReactor => {
                // `do_controlcen_destroyed_stuff(NULL)`: the reactor's doors open and
                // the countdown starts; the reactor itself still stands (the siren
                // and the countdown's explosions come from its room).
                if self.reactor.countdown.is_none() && !self.exited {
                    let id = self.reactor.id;
                    self.start_countdown(id);
                    self.reactor_destroyed();
                    self.push_event(crate::api::Event::ReactorDestroyed);
                }
                sound(self);
            }
            Cheat::RapidFire => {
                self.player.cheats.rapid_fire = true;
                self.do_megawow_powerup(200);
                sound(self);
            }
            Cheat::Lunacy => {
                self.player.cheats.lunacy = !self.player.cheats.lunacy;
                self.sync_lunacy();
                if self.player.cheats.lunacy {
                    self.message(text!("Robots move fast, fire seldom"));
                    sound(self);
                } else {
                    self.message(text!("Robots are normal"));
                }
            }
            Cheat::Paint(t) => {
                if t == 999 {
                    self.player.cheats.paint = None;
                    self.message(text!("Robot painting OFF"));
                } else {
                    self.player.cheats.paint = Some(t);
                    self.message(text!("Robot painting with texture {}", t));
                }
            }
        }
    }

    /// `do_megawow_powerup(quantity)` (`powerup_basic(30, 0, 30, 1, ...)`: its one
    /// point is never scored, cheats being on).
    fn do_megawow_powerup(&mut self, quantity: u8) {
        self.palette_flash(30, 0, 30);
        self.message(text!("MEGA-WOWIE-ZOWIE!"));
        self.add_score(1);
        let sw = self.tables.shareware;
        let p = &mut self.player;
        p.primaries = if sw { p.primaries | SHAREWARE_PRIMARIES } else { 0x1f };
        p.vulcan_ammo = 200;
        for a in &mut p.secondary_ammo[..3] {
            *a = quantity;
        }
        if !sw {
            for a in &mut p.secondary_ammo[3..] {
                *a = quantity / 5;
            }
        }
        p.energy = 200.0;
        p.shields = 200.0;
        p.quad_lasers = true;
        p.laser_level = MAX_LASER_LEVEL;
    }

    /// `do_lunacy_on` / `do_lunacy_off`, following `CheatFlags::lunacy` (called on the
    /// cheat and every tick, so a new level picks it up once its difficulty is set):
    /// difficulty insane, with the robots' insane firing wait and rapid fire swapped
    /// for their rookie ones.
    pub(crate) fn sync_lunacy(&mut self) {
        let want = self.player.cheats.lunacy;
        if want == self.lunacy.is_some() {
            return;
        }
        let top = usize::from(NDL - 1);
        if want {
            let mut copy = Vec::with_capacity(self.tables.robots.len());
            for r in self.tables.robots.iter_mut() {
                match r {
                    Some(r) => {
                        copy.push((r.firing_wait[top], r.rapidfire_count[top]));
                        r.firing_wait[top] = r.firing_wait[1];
                        r.rapidfire_count[top] = r.rapidfire_count[1];
                    }
                    None => copy.push((0.0, 0)),
                }
            }
            self.lunacy = Some((self.difficulty, copy));
            self.difficulty = NDL - 1;
        } else if let Some((diff, copy)) = self.lunacy.take() {
            for (r, &(w, n)) in self.tables.robots.iter_mut().zip(&copy) {
                if let Some(r) = r {
                    r.firing_wait[top] = w;
                    r.rapidfire_count[top] = n;
                }
            }
            self.difficulty = diff;
        }
    }

    /// The pass-through table for a ghost player (`Physics_cheat_flag`: every side
    /// with a segment behind it is open), built the first time it is needed.
    pub(crate) fn ghost_fly(&mut self) -> bool {
        if !self.player.cheats.ghost {
            return false;
        }
        if self.ghost_fly.is_empty() {
            self.ghost_fly = self.mine.segs.iter().flat_map(|s| s.sides.iter().map(|d| d.child.is_some())).collect();
        }
        true
    }

    /// `Ugly_robot_cheat` in `collide_robot_and_weapon`: a robot a weapon touches
    /// takes the painting texture (`Ugly_robot_texture % NumTextures`).
    pub(crate) fn paint_robot(&mut self, id: ObjId) {
        let Some(t) = self.player.cheats.paint else { return };
        let n = self.tables.tmap_eclip.len().max(1);
        if let Some(o) = self.objects.get_mut(id) {
            if let Render::Model { model, .. } = o.render {
                o.render = Render::Model { model, tmap_override: Some((usize::from(t) % n) as u16) };
            }
        }
    }

    /// The fire wait of a player weapon (`Laser_rapid_fire`: a 25th of a second).
    pub(crate) fn player_fire_wait(&self, fire_wait: f32) -> f32 {
        if self.player.cheats.rapid_fire { 1.0 / 25.0 } else { fire_wait }
    }

    /// `create_special_path` / `mark_player_path_to_segment`: once a level, an energy
    /// powerup at the centre of every segment on the way from the player to the exit
    /// segment, each gone after 100 seconds or so. The way is `create_path_points`'
    /// breadth-first search (at most 100 segments deep) through open sides and, the
    /// player being "the mighty console object" (`ai_door_is_openable`), every door,
    /// locked or keyed.
    fn create_special_path(&mut self) -> bool {
        let Some((exit_seg, _)) = self.exit else { return false };
        if self.exit_path_made {
            return false;
        }
        self.exit_path_made = true;
        let n = self.mine.segs.len();
        let start = usize::from(self.player_object().segment);
        let goal = usize::from(exit_seg);
        let mut prev: Vec<u16> = alloc::vec![u16::MAX; n];
        let mut depth: Vec<u8> = alloc::vec![0; n];
        let mut queue: Vec<usize> = Vec::with_capacity(n);
        prev[start] = start as u16;
        queue.push(start);
        let mut head = 0;
        while head < queue.len() && prev[goal] == u16::MAX {
            let s = queue[head];
            head += 1;
            if depth[s] >= 100 {
                continue;
            }
            for side in 0..6 {
                let Some(c) = self.mine.segs[s].sides[side].child else { continue };
                let c = usize::from(c);
                let door = self.walls.wall_at(s, side).is_some_and(|w| self.walls.walls[w].kind == ascent_formats::gamedata::wall_type::DOOR);
                if prev[c] != u16::MAX || !(self.walls.fly[s * 6 + side] || door) {
                    continue;
                }
                prev[c] = s as u16;
                depth[c] = depth[s] + 1;
                queue.push(c);
            }
        }
        if prev[goal] == u16::MAX {
            return false;
        }
        let mut path: Vec<u16> = Vec::new();
        let mut cur = goal;
        while cur != start {
            path.push(cur as u16);
            cur = usize::from(prev[cur]);
        }
        path.reverse();
        let Some(info) = self.tables.powerups.get(usize::from(powerup::ENERGY)).copied() else { return true };
        let Ok(vclip) = u16::try_from(info.vclip) else { return true };
        for seg in path {
            let pos = self.mine.segs[usize::from(seg)].center;
            let mut o = Object::new(obj_type::POWERUP, powerup::ENERGY, seg, pos, Mat3::IDENTITY, info.size);
            o.render = Render::Vclip { vclip, time: 0.0 };
            o.movement = Movement::None;
            o.control = control_type::POWERUP;
            // `F1_0*100 + rand() * 4`.
            o.lifetime = 100.0 + self.rand() as f32 * 4.0 / 65536.0;
            match self.spawn(o) {
                Some(id) => *self.weapons.aux_mut(id) = Default::default(),
                None => return true,
            }
        }
        true
    }

    /// `farmerjoe`'s answer: `StartNewLevel(n)` happens only for 1 ..= `last_level`
    /// (`atoi` of the typed text; 0, negatives and garbage do nothing).
    pub fn warp_level(text: &str, last_level: usize) -> Option<usize> {
        let digits: &str = {
            let t = text.trim_start();
            let end = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
            &t[..end]
        };
        let n: usize = digits.parse().ok()?;
        (n != 0 && n <= last_level).then_some(n)
    }
}
