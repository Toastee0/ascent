//! Walls, doors and triggers (Descent 1 wall.c / switch.c behaviour).
//!
//! Every wall side keeps its run-time state (type, flags, door state). Doors open when
//! the player bumps them (`hit`) or a trigger toggles them, animate through their wall
//! clip's frames, become passable past the middle frame, wait `DOOR_WAIT_TIME` and
//! close again (unless something is in the doorway). Both sides of a door (and a linked
//! door) move together. The renderer sees the current frames through `WallView`; the
//! physics sees passability through `fly`.

use alloc::vec::Vec;

use ascent_formats::gamedata::{trigger_flags, wall_type, GameData};
use ascent_formats::level::Level;
use ascent_render::geom::MineGeom;
use ascent_render::render::{SideView, WallView};
use ascent_render::TexKey;

use crate::tables::{wclip_flags, GameTables};

/// `wall.flags`
pub mod wall_flags {
    pub const BLASTED: u8 = 1;
    pub const DOOR_OPENED: u8 = 2;
    pub const DOOR_LOCKED: u8 = 8;
    pub const DOOR_AUTO: u8 = 16;
    pub const ILLUSION_OFF: u8 = 32;
}

/// `wall.state`
pub mod door_state {
    pub const CLOSED: u8 = 0;
    pub const OPENING: u8 = 1;
    pub const WAITING: u8 = 2;
    pub const CLOSING: u8 = 3;
}

/// Seconds an automatic door stays open.
pub const DOOR_WAIT_TIME: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallState {
    pub seg: u16,
    pub side: u8,
    /// `wall_type::*`
    pub kind: u8,
    /// `wall_flags::*`
    pub flags: u8,
    /// `door_state::*`
    pub state: u8,
    /// Key needed (`api::keys::*`), 0 = none.
    pub keys: u8,
    pub clip: i8,
    pub trigger: i8,
    pub linked: i16,
    /// The wall on the other side of this side, if any.
    pub back: Option<u16>,
    pub hps: f32,
    /// The level's (tmap, tmap2) for this side.
    pub tmap: u16,
    pub tmap2: u16,
}

#[derive(Debug, Clone, Copy)]
struct ActiveDoor {
    /// Front walls (1 or 2 with a linked door).
    parts: [u16; 2],
    n: u8,
    time: f32,
}

#[derive(Debug, Clone)]
pub struct TriggerState {
    pub flags: u16,
    pub value: f32,
    pub links: Vec<(u16, u8)>,
    pub disabled: bool,
}

/// What hitting a wall did (`wall_hit_process`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallHit {
    NotSpecial,
    Blastable,
    /// A door that's opening (or now starts to).
    Door,
    /// Locked, or a key is missing.
    NoKey,
}

/// What the game must do after a trigger fired.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TriggerAction {
    Exit { secret: bool },
    ShieldDamage(f32),
    EnergyDrain(f32),
    Matcen { segment: u16 },
}

pub struct Walls {
    pub walls: Vec<WallState>,
    /// `seg * 6 + side` -> wall index, or -1.
    pub side_wall: Vec<i16>,
    /// `seg * 6 + side`: an object can pass this side.
    pub fly: Vec<bool>,
    pub triggers: Vec<TriggerState>,
    /// Doors opened when the reactor is destroyed.
    pub reactor_links: Vec<(u16, u8)>,
    pub view: WallView,
    active: Vec<ActiveDoor>,
    /// The side changed since the renderer last looked (bumped on every change).
    pub generation: u32,
}

/// Sound and position requests from wall updates: (sound, seg, side).
pub type SoundOut<'a> = &'a mut dyn FnMut(i16, u16, u8);

impl Walls {
    pub fn new(level: &Level, gd: &GameData, mine: &MineGeom) -> Self {
        let nseg = mine.segs.len();
        let mut side_wall = alloc::vec![-1i16; nseg * 6];
        let mut walls = Vec::with_capacity(gd.walls.len());
        for (i, w) in gd.walls.iter().enumerate() {
            let (seg, side) = (w.segment.max(0) as usize, w.side.clamp(0, 5) as usize);
            let (tmap, tmap2) = level.segments.get(seg).map_or((0, 0), |s| (s.sides[side].tmap, s.sides[side].tmap2));
            let keys = match w.keys {
                2 => crate::api::keys::BLUE,
                4 => crate::api::keys::RED,
                8 => crate::api::keys::GOLD,
                _ => 0,
            };
            walls.push(WallState {
                seg: seg as u16,
                side: side as u8,
                kind: w.kind,
                flags: w.flags & !64, // never "exploding" at load
                state: door_state::CLOSED,
                keys,
                clip: w.clip_num,
                trigger: w.trigger,
                linked: w.linked_wall.clamp(-1, i16::MAX as i32) as i16,
                back: None,
                hps: ascent_render::math::fix_to_f32(w.hps),
                tmap,
                tmap2,
            });
            let _ = i;
        }
        // The level's side -> wall numbers are authoritative (the wall's own seg/side too).
        for (s, seg) in level.segments.iter().enumerate().take(nseg) {
            for side in 0..6 {
                if let Some(w) = seg.sides[side].wall {
                    if usize::from(w) < walls.len() {
                        side_wall[s * 6 + side] = i16::from(w);
                    }
                }
            }
        }
        for i in 0..walls.len() {
            let (seg, side) = (usize::from(walls[i].seg), usize::from(walls[i].side));
            if let Some((cs, cside)) = connect_side(mine, seg, side) {
                let b = side_wall[cs * 6 + cside];
                walls[i].back = (b >= 0).then_some(b as u16);
            }
        }
        let triggers = gd
            .triggers
            .iter()
            .map(|t| TriggerState {
                flags: t.flags,
                value: ascent_render::math::fix_to_f32(t.value),
                links: t.links.iter().filter(|l| l.0 >= 0 && (l.0 as usize) < nseg && (0..6).contains(&l.1)).map(|&(s, d)| (s as u16, d as u8)).collect(),
                disabled: false,
            })
            .collect();
        let reactor_links = gd.reactor_links.iter().filter(|l| l.0 >= 0 && (l.0 as usize) < nseg && (0..6).contains(&l.1)).map(|&(s, d)| (s as u16, d as u8)).collect();
        let mut w = Walls {
            walls,
            side_wall,
            fly: alloc::vec![false; nseg * 6],
            triggers,
            reactor_links,
            view: WallView::new(nseg),
            active: Vec::with_capacity(64),
            generation: 0,
        };
        for s in 0..nseg {
            for side in 0..6 {
                w.update_fly(mine, s, side);
            }
        }
        w
    }

    pub fn wall_at(&self, seg: usize, side: usize) -> Option<usize> {
        let w = *self.side_wall.get(seg * 6 + side)?;
        (w >= 0).then_some(w as usize)
    }

    /// Descent's `WALL_IS_DOORWAY(..) & WID_FLY_FLAG`.
    fn update_fly(&mut self, mine: &MineGeom, seg: usize, side: usize) {
        let s = &mine.segs[seg].sides[side];
        let fly = s.child.is_some()
            && match self.wall_at(seg, side).map(|w| &self.walls[w]) {
                None => true,
                Some(w) => match w.kind {
                    wall_type::OPEN | wall_type::ILLUSION => true,
                    wall_type::BLASTABLE => w.flags & wall_flags::BLASTED != 0,
                    _ => w.flags & wall_flags::DOOR_OPENED != 0,
                },
            };
        self.fly[seg * 6 + side] = fly;
    }

    /// Every texture the view can switch a side to (door frames), to pre-build.
    pub fn frame_textures(&self, tables: &GameTables, out: &mut Vec<TexKey>) {
        for w in &self.walls {
            if let Some(a) = tables.wall_anim(w.clip) {
                for f in 0..a.frames.len() {
                    out.push(frame_key(w, a.flags, a.frames[f]));
                }
            }
        }
    }

    fn set_frame(&mut self, tables: &GameTables, wi: usize, frame: usize) {
        let w = self.walls[wi];
        let Some(a) = tables.wall_anim(w.clip) else { return };
        let Some(&tm) = a.frames.get(frame.min(a.frames.len().saturating_sub(1))) else { return };
        for x in [Some(wi as u16), w.back].into_iter().flatten() {
            let ws = self.walls[usize::from(x)];
            let key = frame_key(&ws, a.flags, tm);
            let mut v = self.view.get(usize::from(ws.seg), usize::from(ws.side));
            if v.tex != Some(key) {
                v.tex = Some(key);
                self.view.set(usize::from(ws.seg), usize::from(ws.side), v);
                self.generation = self.generation.wrapping_add(1);
            }
        }
    }

    fn set_flag(&mut self, mine: &MineGeom, wi: usize, flag: u8, on: bool) {
        let back = self.walls[wi].back;
        for x in [Some(wi as u16), back].into_iter().flatten() {
            let w = &mut self.walls[usize::from(x)];
            if on {
                w.flags |= flag;
            } else {
                w.flags &= !flag;
            }
            let (s, d) = (usize::from(w.seg), usize::from(w.side));
            self.update_fly(mine, s, d);
        }
    }

    fn set_state(&mut self, wi: usize, state: u8) {
        self.walls[wi].state = state;
        if let Some(b) = self.walls[wi].back {
            self.walls[usize::from(b)].state = state;
        }
    }

    /// `wall_open_door`. Returns true if a door started opening.
    pub fn open_door(&mut self, tables: &GameTables, wi: usize, sound: SoundOut) -> bool {
        let w = self.walls[wi];
        if w.kind != wall_type::DOOR || w.state == door_state::OPENING || w.state == door_state::WAITING {
            return false;
        }
        let mut time = 0.0;
        if w.state == door_state::CLOSING {
            // Reverse a closing door from where it is.
            if let Some(k) = self.active.iter().position(|d| usize::from(d.parts[0]) == wi) {
                let play = tables.wall_anim(w.clip).map_or(1.0, |a| a.play_time);
                time = (play - self.active[k].time).max(0.0);
                self.active.swap_remove(k);
            }
        }
        let mut d = ActiveDoor { parts: [wi as u16, 0], n: 1, time };
        self.set_state(wi, door_state::OPENING);
        if w.linked >= 0 && (w.linked as usize) < self.walls.len() {
            d.parts[1] = w.linked as u16;
            d.n = 2;
            self.set_state(w.linked as usize, door_state::OPENING);
        }
        if self.active.len() < self.active.capacity() {
            self.active.push(d);
        }
        if let Some(a) = tables.wall_anim(w.clip) {
            if a.open_sound >= 0 {
                sound(a.open_sound, w.seg, w.side);
            }
        }
        true
    }

    /// `wall_hit_process` for the player: doors open when bumped, locked doors and
    /// missing keys say so (`message`: show a message, i.e. the player flies forward).
    pub fn hit(&mut self, tables: &GameTables, seg: usize, side: usize, player_keys: u8, sound: SoundOut) -> WallHit {
        let Some(wi) = self.wall_at(seg, side) else { return WallHit::NotSpecial };
        let w = self.walls[wi];
        if w.kind == wall_type::BLASTABLE {
            return WallHit::Blastable;
        }
        if w.keys != 0 && player_keys & w.keys == 0 {
            return WallHit::NoKey;
        }
        if w.kind == wall_type::DOOR {
            if w.flags & wall_flags::DOOR_LOCKED != 0 {
                return WallHit::NoKey;
            }
            if w.state != door_state::OPENING {
                self.open_door(tables, wi, sound);
            }
            return WallHit::Door;
        }
        WallHit::NotSpecial
    }

    /// `wall_toggle`: what a trigger or the reactor does to a linked side.
    pub fn toggle(&mut self, tables: &GameTables, mine: &MineGeom, seg: usize, side: usize, sound: SoundOut) {
        let Some(wi) = self.wall_at(seg, side) else { return };
        let w = self.walls[wi];
        if w.kind == wall_type::BLASTABLE {
            self.blast(tables, mine, wi);
        } else if w.kind == wall_type::DOOR && w.state == door_state::CLOSED {
            self.open_door(tables, wi, sound);
        }
    }

    /// `wall_damage`: a weapon took `damage` hit points off blastable wall `wi` (both
    /// sides). Shows the damage frames and blasts the wall below 100 / frames. Returns
    /// true when it blew up.
    pub fn damage(&mut self, tables: &GameTables, mine: &MineGeom, wi: usize, damage: f32) -> bool {
        const WALL_HPS: f32 = 100.0;
        let w = self.walls[wi];
        if w.kind != wall_type::BLASTABLE || w.flags & wall_flags::BLASTED != 0 {
            return false;
        }
        let hps = w.hps - damage;
        self.walls[wi].hps = hps;
        if let Some(b) = w.back {
            self.walls[usize::from(b)].hps = hps;
        }
        let n = tables.wall_anim(w.clip).map_or(1, |a| a.frames.len().max(1));
        if hps < WALL_HPS / n as f32 {
            self.blast(tables, mine, wi);
            return true;
        }
        let mut frame = 0;
        for i in 0..n {
            if hps < WALL_HPS * (n - i) as f32 / n as f32 {
                frame = i;
            }
        }
        self.set_frame(tables, wi, frame);
        false
    }

    /// Destroys a blastable wall: last clip frame, passable (track D calls this when
    /// its hit points run out).
    pub fn blast(&mut self, tables: &GameTables, mine: &MineGeom, wi: usize) {
        if self.walls[wi].flags & wall_flags::BLASTED != 0 {
            return;
        }
        self.set_flag(mine, wi, wall_flags::BLASTED, true);
        if let Some(n) = tables.wall_anim(self.walls[wi].clip).map(|a| a.frames.len()) {
            self.set_frame(tables, wi, n.saturating_sub(1));
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Illusory walls switched off (not drawn) or back on.
    pub fn set_illusion(&mut self, mine: &MineGeom, seg: usize, side: usize, off: bool) {
        let Some(wi) = self.wall_at(seg, side) else { return };
        if self.walls[wi].kind != wall_type::ILLUSION {
            return;
        }
        self.set_flag(mine, wi, wall_flags::ILLUSION_OFF, off);
        let back = self.walls[wi].back;
        for x in [Some(wi as u16), back].into_iter().flatten() {
            let w = self.walls[usize::from(x)];
            let mut v = self.view.get(usize::from(w.seg), usize::from(w.side));
            v.hidden = off;
            self.view.set(usize::from(w.seg), usize::from(w.side), v);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Advances the active doors by `dt`. `obstructed(wall)` says whether something
    /// sits in a doorway (a closing door then waits).
    pub fn update(&mut self, tables: &GameTables, mine: &MineGeom, dt: f32, obstructed: &mut dyn FnMut(&WallState) -> bool, sound: SoundOut) {
        let mut i = 0;
        while i < self.active.len() {
            let d = self.active[i];
            let front = usize::from(d.parts[0]);
            let state = self.walls[front].state;
            let remove = match state {
                door_state::OPENING => self.door_opening(tables, mine, i, dt),
                door_state::WAITING => {
                    self.active[i].time += dt;
                    if self.active[i].time > DOOR_WAIT_TIME {
                        for p in 0..usize::from(d.n) {
                            self.set_state(usize::from(d.parts[p]), door_state::CLOSING);
                        }
                        self.active[i].time = 0.0;
                    }
                    false
                }
                door_state::CLOSING => {
                    let w = self.walls[front];
                    if w.flags & wall_flags::DOOR_AUTO != 0 && obstructed(&w) {
                        false
                    } else {
                        self.door_closing(tables, mine, i, dt, sound)
                    }
                }
                _ => true,
            };
            if remove {
                self.active.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn door_opening(&mut self, tables: &GameTables, mine: &MineGeom, i: usize, dt: f32) -> bool {
        self.active[i].time += dt;
        let d = self.active[i];
        let mut remove = false;
        for p in 0..usize::from(d.n) {
            let wi = usize::from(d.parts[p]);
            let Some(a) = tables.wall_anim(self.walls[wi].clip) else {
                // No animation: open at once.
                self.set_flag(mine, wi, wall_flags::DOOR_OPENED, true);
                self.set_state(wi, door_state::WAITING);
                continue;
            };
            let n = a.frames.len();
            let one = a.play_time / n as f32;
            let f = (d.time / one) as usize;
            if f < n {
                self.set_frame(tables, wi, f);
            }
            if f > n / 2 && self.walls[wi].flags & wall_flags::DOOR_OPENED == 0 {
                self.set_flag(mine, wi, wall_flags::DOOR_OPENED, true);
            }
            if f + 1 >= n {
                self.set_frame(tables, wi, n - 1);
                if self.walls[wi].flags & wall_flags::DOOR_AUTO == 0 {
                    remove = true; // stays open for good
                } else {
                    self.set_state(wi, door_state::WAITING);
                }
            }
        }
        remove
    }

    fn door_closing(&mut self, tables: &GameTables, mine: &MineGeom, i: usize, dt: f32, sound: SoundOut) -> bool {
        let d = self.active[i];
        if d.time == 0.0 {
            let w = self.walls[usize::from(d.parts[0])];
            if let Some(a) = tables.wall_anim(w.clip) {
                if a.close_sound >= 0 {
                    sound(a.close_sound, w.seg, w.side);
                }
            }
        }
        self.active[i].time += dt;
        let time = self.active[i].time;
        let mut done = false;
        for p in 0..usize::from(d.n) {
            let wi = usize::from(d.parts[p]);
            let Some(a) = tables.wall_anim(self.walls[wi].clip) else {
                done = true;
                continue;
            };
            let n = a.frames.len() as i32;
            let one = a.play_time / n as f32;
            let f = n - (time / one) as i32 - 1;
            if f < n / 2 && self.walls[wi].flags & wall_flags::DOOR_OPENED != 0 {
                self.set_flag(mine, wi, wall_flags::DOOR_OPENED, false);
            }
            if f > 0 {
                self.set_frame(tables, wi, f as usize);
            } else {
                done = true;
            }
        }
        if done {
            for p in 0..usize::from(d.n) {
                let wi = usize::from(d.parts[p]);
                self.set_state(wi, door_state::CLOSED);
                self.set_flag(mine, wi, wall_flags::DOOR_OPENED, false);
                self.set_frame(tables, wi, 0);
            }
        }
        done
    }

    /// `check_trigger`: the player passed side (seg, side). Returns what the game must
    /// do (exit, damage, matcen) through `act`; doors and illusions are handled here.
    pub fn check_trigger(&mut self, tables: &GameTables, mine: &MineGeom, seg: usize, side: usize, sound: SoundOut, act: &mut dyn FnMut(TriggerAction)) {
        let Some(wi) = self.wall_at(seg, side) else { return };
        let Ok(ti) = usize::try_from(self.walls[wi].trigger) else { return };
        let Some(t) = self.triggers.get(ti) else { return };
        if t.disabled {
            return;
        }
        let flags = t.flags;
        let value = t.value;
        if flags & trigger_flags::ONE_SHOT != 0 {
            self.triggers[ti].disabled = true;
        }
        if flags & trigger_flags::EXIT != 0 {
            act(TriggerAction::Exit { secret: false });
        }
        if flags & trigger_flags::SECRET_EXIT != 0 {
            act(TriggerAction::Exit { secret: true });
        }
        if flags & trigger_flags::SHIELD_DAMAGE != 0 {
            act(TriggerAction::ShieldDamage(value));
        }
        if flags & trigger_flags::ENERGY_DRAIN != 0 {
            act(TriggerAction::EnergyDrain(value));
        }
        for k in 0..self.triggers[ti].links.len() {
            let (s, d) = self.triggers[ti].links[k];
            let (s, d) = (usize::from(s), usize::from(d));
            if flags & trigger_flags::CONTROL_DOORS != 0 {
                self.toggle(tables, mine, s, d, sound);
            }
            if flags & trigger_flags::ILLUSION_OFF != 0 {
                self.set_illusion(mine, s, d, true);
            }
            if flags & trigger_flags::ILLUSION_ON != 0 {
                self.set_illusion(mine, s, d, false);
            }
            if flags & trigger_flags::MATCEN != 0 {
                act(TriggerAction::Matcen { segment: s as u16 });
            }
        }
    }

    /// Opens the doors linked to the reactor (track E calls this when it blows up).
    pub fn open_reactor_doors(&mut self, tables: &GameTables, mine: &MineGeom, sound: SoundOut) {
        for k in 0..self.reactor_links.len() {
            let (s, d) = self.reactor_links[k];
            self.toggle(tables, mine, usize::from(s), usize::from(d), sound);
        }
    }

    pub fn side_view(&self, seg: usize, side: usize) -> SideView {
        self.view.get(seg, side)
    }
}

/// The texture of a wall side showing wall clip frame `tmap` (tmap1 clips replace the
/// base texture, others the overlay, dropping its rotation like `wall_set_tmap_num`).
pub fn frame_key(w: &WallState, clip_flags: u16, tmap: u16) -> TexKey {
    if clip_flags & wclip_flags::TMAP1 != 0 {
        TexKey::new(tmap, w.tmap2)
    } else {
        TexKey::new(w.tmap, tmap)
    }
}

/// The side of the neighbour through (seg, side) that leads back to `seg`.
pub fn connect_side(mine: &MineGeom, seg: usize, side: usize) -> Option<(usize, usize)> {
    let c = usize::from(mine.segs.get(seg)?.sides[side].child?);
    (0..6).find(|&cs| mine.segs[c].sides[cs].child.map(usize::from) == Some(seg)).map(|cs| (c, cs))
}
