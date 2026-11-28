//! `ASCENT.EXE /PLAY [N] [/DIFF:N] [/SECS:N] [/SCREENS] [/NOBRIEF] [/NOVIDEO] [/DATA:DIR]`:
//! the whole game around the 3D view, after the Win95 build's `play::run`.
//! - Hardware screen, main menu, difficulty, briefing, the level, the score box, the next
//!   level (secret exits as Descent's table), the ending, Game Over, high scores, the Esc
//!   menu with Options. `menus.rs` draws them.
//! - The engine runs in full: robots and their AI, weapons, powerups, doors, triggers,
//!   matcens, the reactor and its countdown. It ticks at 30 Hz (Descent simulated once a
//!   frame on a P166). Every `Event` is mapped onto `sound::Audio` as the Win95 build maps
//!   it onto its own: one-shots, looping sources, the level's humming walls at half
//!   volume, and the level song.
//! - The per-tick profile is logged as Win95 logs it (AI, vision, anim, paths, robot
//!   physics, other physics, weapons, relink), in us from the TSC.
//!
//! The 3D view and the HUD come from a [`View`]. The renderer's hook is `fly.rs` (the
//! NV1). Until that is hooked in, [`StatusView`] draws a text page of the game state twice
//! a second, which is enough to play the logic and take screenshots.
//! `hud_view` builds the HUD data exactly as Win95's `play::hud_view` does.
//!
//! Automated runs (`/SECS:N`) fly an autopilot through three checks and print `RESULT`:
//! a keyless door (it must block until it is open, open on contact, play its sound, and
//! let the ship through), a key door (it must stay shut for 4 s of ramming without the
//! key, then open and pass once the keys are given), and the combat route (hunt the
//! nearest robot and shoot it).

use crate::cfg;
use crate::dosfile::HogDir;
use crate::input::{self, Devices, Typed};
use crate::menus::{self, Ctx, MainChoice, PauseChoice};
use crate::scores::GameStats;
use crate::screen::Screen;
use crate::sound::{self, Audio};
use crate::{ticks, vk};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use ascent_audio::{Listener, SoundEvent, DEFAULT_MAX_DISTANCE};
use ascent_engine::api::{keys, loop_key, Event};
use ascent_engine::game::{Game, LevelData};
use ascent_engine::mathx::atan2;
use ascent_engine::nav::{route, Pilot};
use ascent_engine::object::ObjId;
use ascent_engine::tables::GameTables;
use ascent_engine::walls::{door_state, wall_flags};
use ascent_engine::{Cheat, Input};
use ascent_formats::gamedata::{obj_type, wall_type, GameData};
use ascent_formats::ham::Ham;
use ascent_formats::level::Level;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_render::hud::{CockpitMode, HudTables, HudText, HudView, KEY_BLUE, KEY_GOLD, KEY_RED};
use ascent_render::math::vec3;
use ascent_render::objects::ObjectTables;
use ascent_render::screens::{Fonts, Line, Menu, ScoreLines};
use ascent_render::ModelSet;

// ------------------------------------------------------------------ data

/// The game data, as much as stays resident: the HOG's directory (entries read on
/// demand), the palette, the level list and the simulation tables. The PIG is read once
/// for the tables and dropped (its sounds are `sound.rs`'s, its bitmaps the renderer's).
pub struct Data {
    pub dir: String,
    pub hog: HogDir,
    pub pal: Palette,
    pub levels: Vec<String>,
    pub tables: GameTables,
    /// Effect clips that hum: (changing wall texture, sound).
    pub eclip_sounds: Vec<(u16, i16)>,
    /// For the renderer's view (nvview.rs): the polygon models, the HAM's `tmap -> game
    /// bitmap` table (wall textures from the PIG) and the HUD's gauge tables.
    pub models: ModelSet,
    pub tmaps: Vec<u16>,
    pub hud_tables: HudTables,
}

/// `levelNN.rdl` first by number, then `levelsN.sdl` (secret).
pub fn level_sort_key(name: &str) -> (u8, u32) {
    let n = name.to_ascii_lowercase();
    let num = |s: &str| s.split('.').next().unwrap_or("").parse::<u32>().unwrap_or(999);
    if let Some(r) = n.strip_prefix("levels") {
        (1, num(r))
    } else if let Some(r) = n.strip_prefix("level") {
        (0, num(r))
    } else {
        (2, 0)
    }
}

impl Data {
    pub fn load(dir: &str) -> Result<Data, String> {
        let hog = HogDir::open(&format!("{}DESCENT.HOG", dir))?;
        let pal = Palette::parse(&hog.get("palette.256").ok_or_else(|| String::from("palette.256 missing"))?).map_err(|e| format!("palette.256: {}", e))?;
        let mut levels: Vec<String> = hog.names().filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".rdl") || n.ends_with(".sdl")
        }).map(String::from).collect();
        levels.sort_by_key(|n| level_sort_key(n));
        if levels.is_empty() {
            return Err(String::from("no levels in DESCENT.HOG"));
        }
        let pig_path = format!("{}DESCENT.PIG", dir);
        let pig_bytes = crate::dosfile::read_file(&pig_path).map_err(|e| format!("{}: DOS error {}", pig_path, e))?;
        let pig = Pig::parse(&pig_bytes).map_err(|e| format!("DESCENT.PIG: {}", e))?;
        if pig.is_shareware() {
            return Err(String::from("the shareware DESCENT.PIG: the DOS build needs the registered data"));
        }
        let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).map_err(|e| format!("HAM: {}", e))?;
        let models = ModelSet::from_ham(&ham);
        let obj_tables = ObjectTables::from_ham(&ham);
        let tables = GameTables::registered(&pig_bytes[pig.ham_range.clone()], &ham, &pig, &models, &obj_tables);
        let eclip_sounds = eclip_sounds(&ham);
        let tmaps = ham.textures.clone();
        let hud_tables = HudTables::registered(&ham);
        Ok(Data { dir: String::from(dir), hog, pal, levels, tables, eclip_sounds, models, tmaps, hud_tables })
    }

    fn normal_levels(&self) -> usize {
        self.levels.iter().filter(|n| level_sort_key(n).0 == 0).count()
    }
}

/// Effect clips that hum: (changing wall texture, sound), from the HAM.
pub fn eclip_sounds(ham: &Ham) -> Vec<(u16, i16)> {
    ham.eclips.iter().filter(|e| e.changing_wall_texture >= 0 && e.sound >= 0).map(|e| (e.changing_wall_texture as u16, e.sound as i16)).collect()
}

/// Descent's `set_sound_sources`: the sides whose overlay is a humming effect clip.
pub fn hums_of(level: &Level, eclip_sounds: &[(u16, i16)]) -> Vec<(u16, u8, i16)> {
    let mut hums = Vec::new();
    for (s, seg) in level.segments.iter().enumerate() {
        for (d, side) in seg.sides.iter().enumerate() {
            let t2 = side.tmap2 & 0x3fff;
            if t2 != 0 {
                if let Some(&(_, snd)) = eclip_sounds.iter().find(|e| e.0 == t2) {
                    hums.push((s as u16, d as u8, snd));
                }
            }
        }
    }
    hums
}

/// Secret level k is reached from level `SECRET_FROM[k]` (1-based), as Win95.
const SECRET_FROM: [usize; 3] = [10, 21, 24];

fn next_level(data: &Data, cur: usize, secret: bool) -> Option<usize> {
    let n = data.normal_levels();
    let nsecret = data.levels.len() - n;
    if cur >= n {
        let from = SECRET_FROM.get(cur - n).copied()?;
        return (from < n).then_some(from);
    }
    if secret {
        if let Some(k) = SECRET_FROM.iter().position(|&f| f == cur + 1).filter(|&k| k < nsecret) {
            return Some(n + k);
        }
    }
    (cur + 1 < n).then_some(cur + 1)
}

fn level_title(data: &Data, index: usize) -> String {
    let n = data.normal_levels();
    if index >= n { format!("Secret Level {}", index - n + 1) } else { format!("Level {}", index + 1) }
}

fn song_level(data: &Data, index: usize) -> i32 {
    let name = data.levels[index].to_ascii_lowercase();
    let num = |s: &str| s.split('.').next().unwrap_or("").parse::<i32>().ok();
    if let Some(n) = name.strip_prefix("levels").and_then(num) {
        -n
    } else {
        name.strip_prefix("level").and_then(num).unwrap_or(index as i32 + 1)
    }
}

/// A level: the game, its name (from the level file) and its humming sides.
pub struct LevelUp {
    pub index: usize,
    pub name: String,
    pub game: Game,
    pub hums: Vec<(u16, u8, i16)>,
}

fn load_level(data: &Data, index: usize) -> Result<LevelUp, String> {
    let name = &data.levels[index];
    let bytes = data.hog.get(name).ok_or_else(|| format!("{} not in the HOG", name))?;
    let level = Level::parse(&bytes).map_err(|e| format!("{}: {}", name, e))?;
    let gd = GameData::parse(&bytes, level.gamedata_range.clone()).map_err(|e| format!("{}: game data: {}", name, e))?;
    let mut g = Game::new(&data.tables, &LevelData { level: &level, game: &gd });
    g.prof.clock = Some(ticks::tsc);
    let hums = hums_of(&level, &data.eclip_sounds);
    Ok(LevelUp { index, name: level_name(&level, name), game: g, hums })
}

fn level_name(_l: &Level, file: &str) -> String {
    String::from(file.split('.').next().unwrap_or(file))
}

/// The engine's HUD state as `ascent_render::hud::HudView`, exactly as Win95's
/// `play::hud_view`: what the renderer's HUD pass draws each frame.
pub fn hud_view(g: &Game, mode: CockpitMode, time_ms: u32) -> HudView {
    let h = g.hud();
    let k = |from: u8, to: u8| if h.keys & from != 0 { to } else { 0 };
    let owned = h.primaries_owned & (1 << h.primary) != 0;
    let mut v = HudView {
        mode,
        shields: h.shields,
        energy: h.energy,
        score: h.score,
        lives: h.lives.clamp(0, 255) as u8,
        keys: k(keys::BLUE, KEY_BLUE) | k(keys::GOLD, KEY_GOLD) | k(keys::RED, KEY_RED),
        primary: h.primary,
        laser_level: h.laser_level,
        quad_lasers: h.quad_lasers,
        vulcan_ammo: ((h.vulcan_ammo.clamp(0, 5000) as u32 * 0xcc163) >> 16).min(65535) as u16,
        secondary: h.secondary,
        secondary_ammo: h.secondary_ammo,
        primary_ready: owned && if h.primary == 1 { h.vulcan_ammo > 0 } else { h.energy > 0 },
        secondary_ready: h.secondary_ammo.get(usize::from(h.secondary)).is_some_and(|&n| n > 0),
        missile_gun: h.missile_gun,
        cloaked: h.cloaked,
        invulnerable: h.invulnerable,
        time_ms,
        hide_reticle: h.dead,
        homing_lock: h.homing_lock,
        countdown: (h.countdown >= 0).then(|| h.countdown.min(32767) as i16),
        ..Default::default()
    };
    v.messages[0] = HudText::new(h.message.as_str());
    v
}

// ------------------------------------------------------------------ the view hook

/// The 3D view and HUD. `fly.rs` implements this for the NV1 (see the module docs);
/// `StatusView` is the stand-in.
pub trait View {
    /// A level is up: build its textures, including `g.wall_textures()` (every door and
    /// wall-clip frame `g.wall_view()` may ask for).
    fn level(&mut self, data: &Data, l: &LevelUp, scr: &mut Screen);
    /// One frame: the mine from `g.camera()` with `g.wall_view()`, the objects from
    /// `g.objects()`, the HUD from `hud`, then show it.
    fn frame(&mut self, data: &Data, l: &LevelUp, hud: &HudView, scr: &mut Screen);
    /// The HUD layout the view shows (`hud_view` is built for it).
    fn cockpit_mode(&self) -> CockpitMode {
        CockpitMode::FullScreen
    }
    /// F3: cockpit <-> full-screen HUD.
    fn toggle_cockpit(&mut self) {}
    /// The exit sequence after the player flew through the exit, before the score box;
    /// returns the stages it reached (7 = flythrough .. done, 0 = none shown).
    fn exit_sequence(&mut self, _data: &Data, _l: &mut LevelUp, _audio: Option<&mut Audio>, _dev: &mut Devices, _scr: &mut Screen, _automated: bool) -> u32 {
        0
    }
    /// Tab: the automap, modal (the game pauses) until Tab again.
    fn automap(&mut self, _data: &Data, _l: &LevelUp, _title: &str, _scr: &mut Screen, _dev: &mut Devices, _cfg: &cfg::Config, _automated: bool) {}
}

/// Twice a second, a text page of the game state (no 3D): Descent's menu fonts.
pub struct StatusView {
    fonts: Option<(ascent_formats::fnt::Font, ascent_formats::fnt::Font, ascent_formats::fnt::Font, ascent_formats::fnt::Font)>,
    menu: Option<Menu>,
    last_us: u64,
    pub frames: u32,
}

impl StatusView {
    pub fn new(data: &Data, pal: &[[u8; 3]; 256], w: usize, h: usize) -> StatusView {
        let f = |n: &str| data.hog.get(n).and_then(|d| ascent_formats::fnt::Font::parse(&d).ok());
        let fonts = (|| Some((f("font2-3.fnt")?, f("font2-1.fnt")?, f("font2-2.fnt")?, f("font3-1.fnt")?)))();
        let menu = fonts.as_ref().map(|(t, n, s, d)| Menu::new(&Fonts { title: t, normal: n, selected: s, dim: d }, w, h, Screen::format(), pal));
        StatusView { fonts, menu, last_us: 0, frames: 0 }
    }
}

impl View for StatusView {
    fn level(&mut self, _data: &Data, _l: &LevelUp, _scr: &mut Screen) {
        self.last_us = 0;
    }

    fn frame(&mut self, data: &Data, l: &LevelUp, hud: &HudView, scr: &mut Screen) {
        let now = ticks::now_us();
        if now.saturating_sub(self.last_us) < 500_000 {
            return;
        }
        self.last_us = now;
        self.frames += 1;
        let Some(m) = &self.menu else { return };
        let g = &l.game;
        let p = g.player_object();
        let robots = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).count();
        let lines = [
            format!("Shields {}  Energy {}  Score {}  Lives {}", hud.shields, hud.energy, hud.score, hud.lives),
            format!("Keys {}{}{}  Primary {}  Secondary {} x{}", if hud.keys & KEY_BLUE != 0 { "B" } else { "-" }, if hud.keys & KEY_GOLD != 0 { "Y" } else { "-" }, if hud.keys & KEY_RED != 0 { "R" } else { "-" },
                hud.primary + 1, hud.secondary + 1, hud.secondary_ammo[usize::from(hud.secondary.min(4))]),
            format!("Robots {} ({} awake)  Objects {}", robots, g.robots.stats.awake, g.objects.count()),
            format!("Segment {}  Position {:.0},{:.0},{:.0}", p.segment, p.pos.x, p.pos.y, p.pos.z),
            match hud.countdown {
                Some(c) => format!("Reactor countdown {}", c),
                None => format!("Time {:.0} s", g.time),
            },
            String::from_utf8_lossy(hud.messages[0].bytes()).into_owned(),
            String::from("(no 3D view yet: the NV1 renderer hooks in here)"),
        ];
        let ls: Vec<Line> = lines.iter().map(|s| if s.is_empty() { Line::Gap } else { Line::Text(s.as_bytes()) }).collect();
        let title = format!("{}: {}", level_title(data, l.index), l.name);
        let mut fb = scr.fb();
        m.draw(&mut fb, title.as_bytes(), &ls, usize::MAX, true);
        drop(fb);
        scr.present(false);
        let _ = &self.fonts;
    }
}

// ------------------------------------------------------------------ events -> sound

/// The engine's events of one step onto the audio, exactly as Win95's `play::run` does.
/// Returns what the game loop needs to act on.
#[derive(Default)]
pub struct Outcome {
    pub level_end: Option<(bool, ascent_engine::api::Bonus)>,
    pub game_over: bool,
    pub mine_blew: bool,
    pub kills: u32,
    pub sounds: u32,
    pub doors_opened: u32,
    /// A sound event in the same step as a `DoorOpening` (the door's own sound).
    pub door_sounds: u32,
    pub messages: u32,
}

pub fn handle_events(g: &mut Game, audio: Option<&Audio>, secs: f32, buf: &mut Vec<Event>) -> Outcome {
    let mut o = Outcome::default();
    buf.clear();
    buf.extend(g.drain_events());
    let mut step_sounds = 0u32;
    let mut step_doors = 0u32;
    for &e in buf.iter() {
        match e {
            Event::Sound { id, pos, volume } => {
                if id >= 0 {
                    o.sounds += 1;
                    step_sounds += 1;
                    if let Some(a) = audio {
                        a.play_event(&SoundEvent { sound: id as u16, pos: pos.map(|p| [p.x, p.y, p.z]), volume, max_distance: DEFAULT_MAX_DISTANCE, looped: false });
                    }
                }
            }
            Event::Loop { key, id, pos, volume, max_distance } => {
                if let (Some(a), true) = (audio, id >= 0) {
                    a.loop_start(key, &SoundEvent { sound: id as u16, pos: Some([pos.x, pos.y, pos.z]), volume, max_distance, looped: true });
                }
            }
            Event::LoopStop { key } => {
                if let Some(a) = audio {
                    a.loop_stop(key);
                }
            }
            Event::Message(m) => {
                o.messages += 1;
                println!("  [{:.1}s] HUD: {}", secs, m.as_str());
            }
            Event::LevelEnd { secret, bonus } => o.level_end = Some((secret, bonus)),
            Event::MineBlewUp => {
                println!("  [{:.1}s] the mine blew up: the player died in the blast", secs);
                g.message(ascent_engine::text!("You died in the mine!"));
                o.mine_blew = true;
            }
            Event::Death => println!("  [{:.1}s] player died", secs),
            Event::DoorOpening { segment, side } => {
                o.doors_opened += 1;
                step_doors += 1;
                println!("  [{:.1}s] door opening at segment {} side {}", secs, segment, side);
            }
            Event::Pickup { id } => println!("  [{:.1}s] picked up powerup {}", secs, id),
            Event::RobotKilled { robot, score } => {
                println!("  [{:.1}s] killed robot type {} (+{})", secs, robot, score);
                o.kills += 1;
            }
            Event::Respawn { lives } => println!("  [{:.1}s] respawned, {} lives left", secs, lives),
            Event::GameOver => {
                println!("  [{:.1}s] game over", secs);
                o.game_over = true;
            }
            Event::ReactorDestroyed => println!("  [{:.1}s] reactor destroyed", secs),
            _ => {}
        }
    }
    if step_doors > 0 && step_sounds > 0 {
        o.door_sounds += step_doors;
    }
    o
}

/// The level's humming walls as looping sources (`set_sound_sources`), and its song.
pub fn level_audio(a: &mut Audio, data: &Data, l: &LevelUp) {
    start_level_audio(a, song_level(data, l.index), &l.game, &l.hums);
}

/// `level_audio` for a caller without `Data` (`fly.rs`): song number `song` (1.. or
/// negative for secret levels), the humming sides `hums` (`hums_of`).
pub fn start_level_audio(a: &mut Audio, song: i32, g: &Game, hums: &[(u16, u8, i16)]) {
    println!("  music: level song {} {}", song, if a.music(song) { "started" } else { "not available" });
    a.loops_stop_all();
    let mut started = 0;
    for &(seg, side, snd) in hums {
        if snd < 0 {
            continue;
        }
        let p = g.mine.side_center(usize::from(seg), usize::from(side));
        let ev = SoundEvent { sound: snd as u16, pos: Some([p.x, p.y, p.z]), volume: 0.5, max_distance: DEFAULT_MAX_DISTANCE, looped: true };
        started += usize::from(a.loop_start(loop_key::side(seg, side), &ev));
    }
    if !hums.is_empty() {
        println!("  sound sources: {} of {} humming sides registered", started, hums.len());
    }
}

/// The per-tick profile line (`Game::prof`, TSC cycles -> us per tick), as Win95 logs it.
pub fn log_profile(g: &Game, extra: &[u64; ascent_engine::game::prof::N], extra_ticks: u64) {
    use core::fmt::Write as _;
    let mut line = String::new();
    for (k, name) in ascent_engine::game::prof::NAMES.iter().enumerate() {
        let _ = write!(line, "{}{} {}", if k > 0 { ", " } else { "" }, name, ticks::tsc_us(g.prof.acc[k] + extra[k]) / (g.ticks + extra_ticks).max(1));
    }
    println!("Tick profile (us per tick over {} ticks, TSC at {} MHz): {}", g.ticks + extra_ticks, ticks::mhz(), line);
    let r = g.robots.stats;
    let w = g.weapons.stats;
    println!("Robots: {} awake at most, {} at the end, {} robot shots, {} paths; player: {} shots, {} robot hits, {} kills, shields {:.0}", r.awake_max, r.awake, r.shots, g.robots.paths.created, w.shots, w.robot_hits, w.kills, g.player.shields);
}

/// The listener follows the camera; `update` re-places the voices. Once a frame.
pub fn listener(a: &Audio, g: &Game) {
    let (cam, _) = g.camera();
    a.set_listener(Listener { pos: [cam.pos.x, cam.pos.y, cam.pos.z], right: [cam.orient.r.x, cam.orient.r.y, cam.orient.r.z] });
    a.update();
}

// ------------------------------------------------------------------ autopilot (tests)

fn nearest_robot(g: &mut Game, range: f32) -> Option<(ObjId, f32)> {
    let p = *g.player_object();
    let mut best: Option<(ObjId, f32)> = None;
    let ids: Vec<ObjId> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT && o.flags & ascent_engine::object::object_flags::EXPLODING == 0 && !o.is_dead()).map(|(i, _)| i).collect();
    for id in ids {
        let Some(o) = g.objects.get(id).copied() else { continue };
        let d = (o.pos - p.pos).len();
        if d < range && best.map_or(true, |b| d < b.1) && g.visible(usize::from(p.segment), p.pos, o.pos) {
            best = Some((id, d));
        }
    }
    best
}

fn aim_input(g: &Game, target: ObjId) -> Input {
    let p = g.player_object();
    let Some(t) = g.objects.get(target) else { return Input::default() };
    let to = t.pos - p.pos;
    let local = vec3(p.orient.r.dot(to), p.orient.u.dot(to), p.orient.f.dot(to));
    let yaw = atan2(local.x, local.z);
    let pitch = -atan2(local.y, local.z);
    let rv = p.phys.rotvel;
    let steer = |err: f32, rate: f32| (err * 3.0 - rate * 8.0).clamp(-1.0, 1.0);
    let v = p.phys.velocity;
    let brake = vec3(-p.orient.r.dot(v), -p.orient.u.dot(v), -p.orient.f.dot(v)) * 0.2;
    let aligned = to.normalized().dot(p.orient.f) > 0.995;
    Input {
        thrust: vec3(brake.x.clamp(-1.0, 1.0), brake.y.clamp(-1.0, 1.0), brake.z.clamp(-1.0, 1.0)),
        rotate: vec3(steer(pitch, rv.x * 2.0), steer(yaw, rv.y), 0.0),
        fire_primary: aligned,
        ..Default::default()
    }
}

fn robot_route(g: &Game) -> Option<Pilot> {
    let start = usize::from(g.player_object().segment);
    let keys = g.player.keys;
    let path = route(g, start, keys, |s, _| g.objects_in_segment(s).iter().any(|&id| g.objects.get(id).is_some_and(|o| o.kind == obj_type::ROBOT)))?;
    let n = path.len();
    let mut pilot = Pilot::along(g, &path[..n.saturating_sub(1)], 0.0);
    pilot.points.push(g.mine.segs[usize::from(path[n - 1].0)].center);
    pilot.throttle = 0.6;
    Some(pilot)
}

/// A door test: the route to the nearest door of the kind asked (keyless, or needing a
/// key), and the segment beyond it.
struct DoorTest {
    pilot: Pilot,
    wall: usize,
    side: (usize, usize),
    beyond: usize,
    opened_at: Option<f32>,
    passed_at: Option<f32>,
    /// Frames the player was beyond the door while it was still closed.
    leaks: u32,
    arrived_at: Option<f32>,
    keys_given_at: Option<f32>,
    /// The key door's state when the keys were given (must still be closed).
    closed_without_key: bool,
}

fn door_test(g: &Game, locked: bool) -> Option<DoorTest> {
    let start = usize::from(g.player_object().segment);
    let all = keys::BLUE | keys::RED | keys::GOLD;
    let is_door = |s: usize, d: usize| {
        g.walls.wall_at(s, d).is_some_and(|w| {
            let w = &g.walls.walls[w];
            w.kind == wall_type::DOOR && w.flags & wall_flags::DOOR_LOCKED == 0 && w.state == door_state::CLOSED && if locked { w.keys & all != 0 } else { w.keys == 0 }
        })
    };
    let path = route(g, start, if locked { all } else { g.player.keys }, is_door)?;
    let &(s, d) = path.last()?;
    let wall = g.walls.wall_at(usize::from(s), usize::from(d))?;
    let beyond = usize::from(g.mine.segs[usize::from(s)].sides[usize::from(d)].child?);
    println!("  {} door test: wall {} (keys {:#x}) at segment {} side {}, {} sides away, leads to segment {}", if locked { "key" } else { "keyless" }, wall, g.walls.walls[wall].keys, s, d, path.len(), beyond);
    Some(DoorTest { pilot: Pilot::along(g, &path, 15.0), wall, side: (usize::from(s), usize::from(d)), beyond, opened_at: None, passed_at: None, leaks: 0, arrived_at: None, keys_given_at: None, closed_without_key: false })
}

// ------------------------------------------------------------------ run

struct Opts {
    level: usize,
    level_given: bool,
    secs: Option<u32>,
    difficulty: Option<u8>,
    menu: Option<bool>,
    screens: bool,
    brief: Option<bool>,
    headless: bool,
    /// `/EXIT:N`: N s into the first level the autopilot gets the keys, blows the reactor
    /// and flies out of the exit (level progression: score box, next level).
    exit_at: Option<f32>,
}

fn parse_opts() -> Opts {
    let mut o = Opts { level: 1, level_given: false, secs: None, difficulty: None, menu: None, screens: false, brief: None, headless: false, exit_at: None };
    for t in crate::dos::cmdline().split_whitespace() {
        if let Ok(n) = t.parse::<usize>() {
            o.level = n.max(1);
            o.level_given = true;
        } else if let Some(n) = t.strip_prefix("/LEVEL:") {
            o.level = n.parse::<usize>().unwrap_or(1).max(1);
            o.level_given = true;
        } else if let Some(n) = t.strip_prefix("/SECS:") {
            o.secs = Some(n.parse::<u32>().unwrap_or(60).clamp(1, 3600));
        } else if let Some(n) = t.strip_prefix("/DIFF:") {
            o.difficulty = n.parse::<u8>().ok().filter(|d| (1..=5).contains(d)).map(|d| d - 1);
        } else if t == "/MENU" {
            o.menu = Some(true);
        } else if t == "/NOMENU" {
            o.menu = Some(false);
        } else if t == "/SCREENS" {
            o.screens = true;
        } else if t == "/BRIEF" {
            o.brief = Some(true);
        } else if t == "/NOBRIEF" {
            o.brief = Some(false);
        } else if let Some(n) = t.strip_prefix("/EXIT:") {
            o.exit_at = n.parse::<f32>().ok();
        } else if t == "/NOVIDEO" {
            o.headless = true;
        }
    }
    o
}

/// `/PLAY` with the stand-in view.
pub fn run(last_bus: u8, pic_master: u8, pic_slave: u8) -> u8 {
    run_with(last_bus, pic_master, pic_slave, |data, pal, scr| alloc::boxed::Box::new(StatusView::new(data, pal, scr.w, scr.h)))
}

/// The game with the view `make_view` builds once the data, the palette and the screen
/// (the NV1, in its 640x480x15 mode) are up: the renderer's entry point.
pub fn run_with(last_bus: u8, pic_master: u8, pic_slave: u8, make_view: impl FnOnce(&Data, &[[u8; 3]; 256], &mut Screen) -> alloc::boxed::Box<dyn View>) -> u8 {
    let opts = parse_opts();
    let automated = opts.secs.is_some();
    let mut checks = crate::systest::Checks::new();
    let mhz = ticks::calibrate();
    println!("Ascent DOS /PLAY: the game (ascent-engine; TSC {} MHz)", mhz);
    let (mut cfg, notes) = cfg::load();
    for n in &notes {
        println!("  {}", n);
    }
    let free0 = crate::heap_free();
    let t = ticks::now_us();
    let data = match Data::load(&crate::data_dir()) {
        Ok(d) => d,
        Err(e) => {
            println!("  game data: {}", e);
            checks.check("game data", false, &e);
            return checks.finish();
        }
    };
    let free1 = crate::heap_free();
    println!("  data: {} levels, tables built in {} ms; {} KB of heap kept (HOG directory, palette, tables)", data.levels.len(), (ticks::now_us() - t) / 1000, (free0 - free1) / 1024);
    let mut audio = sound::open_logged(&data.dir, &cfg, pic_master, pic_slave);
    let free2 = crate::heap_free();
    // ASCENT.CFG's resolution (Options > Resolution), or 320x240 with `/320` on the
    // command line (PLAY320.BAT: a quarter of the texels and copies per frame).
    let (want_w, want_h) = if crate::fly_opts().lines == 240 { (320, 240) } else { (cfg.width, cfg.height) };
    let mut scr = Screen::open(last_bus, opts.headless, want_w, want_h);
    // The NV1's own audio engine for the sound effects when no Sound Blaster answered:
    // it needs the chip up and the mode set (the codec's clock is in the RAMDAC).
    if let (Some(a), Some(nv)) = (audio.as_mut(), scr.nv.as_ref()) {
        a.attach_nv1(nv.base);
    }
    if (want_w, want_h) != (scr.w as u32, scr.h as u32) {
        println!("  resolution {}x{} is not a DOS mode: playing {}x{}", want_w, want_h, scr.w, scr.h);
    }
    let free3 = crate::heap_free();
    println!("  memory: audio {} KB, screen {} KB; {} KB of heap free", (free1 - free2) / 1024, (free2 - free3) / 1024, free3 / 1024);
    let kb = crate::kbd::Keyboard::open(pic_master, false);
    let mouse = if cfg.controls.mouse && !automated { crate::mouse::Mouse::open() } else { None };
    let joy = if cfg.joystick { crate::joy::Joy::open(cfg.joy_cal) } else { None };
    let mut dev = Devices { kb, mouse, joy };
    crate::dosfile::com1("ASCENT-INPUT-READY");
    let keytest = crate::cmdline_has("/KEYTEST");
    let cfg_at_start = cfg.clone();
    let (mut menu_games, mut aborted, mut quit_chosen) = (0u32, false, false);
    let game_pal: [[u8; 3]; 256] = core::array::from_fn(|i| data.pal.rgb8(i as u8));
    let mut view = make_view(&data, &game_pal, &mut scr);
    let screens_on = !automated || opts.screens;
    let mut in_menu = screens_on && opts.menu.unwrap_or(!opts.level_given && !automated);
    let mut difficulty = opts.difficulty.unwrap_or(1);
    macro_rules! cx {
        () => {
            Ctx { scr: &mut scr, data: &data, audio: audio.as_mut(), automated, game_pal: &game_pal }
        };
    }
    if screens_on {
        let mut lines = alloc::vec![format!("CPU: Pentium, TSC {} MHz", mhz), format!("Display: {}", if scr.nv.is_some() { format!("NV1, {}x{}x15 (PDFB)", scr.w, scr.h) } else { String::from("none (headless)") })];
        match audio.as_ref() {
            Some(a) => {
                lines.push(format!("Sound: {}", a.backend));
                lines.push(format!("Music: {}", a.music_dev));
            }
            None => lines.push(String::from("Sound: none")),
        }
        lines.push(format!("Input: keyboard (IRQ1){}{}", if dev.mouse.is_some() { ", mouse" } else { "" }, if dev.joy.is_some() { ", joystick" } else { "" }));
        menus::hardware_info(&mut cx!(), &lines);
    }
    // Multiplayer (dosnet.rs, netmenu.rs): the main menu's Multiplayer item, or /NET or
    // /DIRECT: on the command line (straight to the Games screen; automated runs script it).
    let mut mp = crate::dosnet::Mp::new();
    if mp.wanted() {
        in_menu = false;
        if automated {
            let ok = mp.scripted(screens_on.then_some(&mut cx!()), &cfg, opts.secs.unwrap_or(60));
            checks.check("net connect", ok, "");
        } else {
            mp.open_lobby();
        }
    }
    let nlev = data.levels.len();
    let mut want_level = (opts.level - 1).min(nlev - 1);
    let mut lvl: Option<LevelUp> = None;
    let mut briefed = false;
    let mut stats = GameStats::default();
    let mut ev_buf: Vec<Event> = Vec::with_capacity(256);
    let mut typed = Typed::new(&dev);
    let mut typed_keys: Vec<u8> = Vec::with_capacity(16);
    let mut esc_prev = dev.vk(vk::VK_ESCAPE);
    let mut f3_prev = false;
    let (mut f11_prev, mut f12_prev, mut shots) = (false, false, 0u32);
    let mut f3_auto = false;
    let mut tab_prev = false;
    let mut map_auto = false;
    let mut exit_stages = 0u32;
    let (mut sim_us, mut sim_max, mut sim_ticks, mut frames) = (0u64, 0u64, 0u64, 0u32);
    let (mut sounds, mut kills, mut door_sounds) = (0u32, 0u32, 0u32);
    let mut tests: Vec<DoorTest> = Vec::new();
    let mut phase = 0u32; // automated: 0 keyless door, 1 key door, 2 hunt
    let mut target: Option<ObjId> = None;
    let mut hunt: Option<Pilot> = None;
    let mut game_t0: Option<u64> = None;
    let mut play_t0 = ticks::now_us();
    let mut tick = ticks::now_us();
    let mut quit = false;
    let mut robots_at_start = 0usize;
    let mut exit_pilot: Option<Pilot> = None;
    let mut exit_asked = false;
    let mut levels_loaded = 0u32;
    let mut level_ends = 0u32;
    let mut first_level = usize::MAX;
    let (mut shots_before, mut hits_before) = (0u32, 0u32);
    // The per-tick profile over every level played.
    let mut prof_acc = [0u64; ascent_engine::game::prof::N];
    let mut prof_ticks = 0u64;
    while !quit {
        if let Some(r) = mp.lobby_due(&mut cx!(), &mut cfg, data.normal_levels(), nlev) {
            // The Games screen: a network game (no briefing), or Back to the main menu.
            match r {
                Some(lv) => {
                    in_menu = false;
                    lvl = None;
                    want_level = lv;
                    briefed = true;
                    game_t0 = None;
                    stats = GameStats::default();
                }
                None => in_menu = true,
            }
            if let Some(a) = audio.as_mut() {
                a.stop_music();
            }
            tick = ticks::now_us();
            continue;
        }
        if mp.wanted() && automated && !mp.on() {
            break; // no network game (no driver, no proxy, nobody came): nothing to play
        }
        if in_menu {
            match menus::main_menu(&mut cx!(), difficulty, &mut cfg) {
                MainChoice::NewGame { difficulty: d } => {
                    difficulty = d;
                    println!("Main menu: new game, difficulty {}", d + 1);
                    menu_games += 1;
                    in_menu = false;
                    lvl = None;
                    want_level = if opts.level_given { (opts.level - 1).min(nlev - 1) } else { 0 };
                    briefed = false;
                    stats = GameStats::default();
                }
                MainChoice::Multiplayer => {
                    println!("Main menu: multiplayer");
                    mp.open_lobby();
                    in_menu = false;
                }
                MainChoice::Quit => {
                    println!("Main menu: quit");
                    quit_chosen = true;
                    break;
                }
                _ => {}
            }
            if automated {
                in_menu = false;
            }
            tick = ticks::now_us();
            continue;
        }
        if lvl.as_ref().map_or(true, |l| l.index != want_level) {
            if opts.brief.unwrap_or(cfg.briefings && !automated) && !mp.on() {
                let lv = want_level as i8 + 1;
                let levels: &[i8] = if !briefed && want_level == 0 { &[0, 1] } else { core::slice::from_ref(&lv) };
                menus::briefing_text(&mut cx!(), levels, "briefing.txb", ascent_audio::SongId::Briefing);
                briefed = true;
            }
            if let Some(l) = lvl.as_ref() {
                shots_before += l.game.weapons.stats.shots;
                hits_before += l.game.weapons.stats.robot_hits;
                for (a, b) in prof_acc.iter_mut().zip(l.game.prof.acc) {
                    *a += b;
                }
                prof_ticks += l.game.ticks;
            }
            let prev = lvl.take().map(|l| l.game.player);
            let free = crate::heap_free();
            let tl = ticks::now_us();
            match load_level(&data, want_level) {
                Ok(mut l) => {
                    if let Some(p) = &prev {
                        l.game.carry_over(p);
                    }
                    l.game.difficulty = difficulty;
                    l.game.set_tick_hz(30);
                    let lnum = song_level(&data, want_level) as i8;
                    if stats.starting_level == 0 {
                        stats.starting_level = lnum;
                    }
                    stats.ending_level = lnum;
                    robots_at_start = l.game.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).count();
                    stats.robots += robots_at_start as u32;
                    stats.hostages += u32::from(l.game.hostages_level);
                    println!("  level {} ({}) ready in {} ms: {} objects ({} robots), {} walls, {} triggers, {} door frame textures; {} KB of heap",
                        want_level + 1, l.name, (ticks::now_us() - tl) / 1000, l.game.objects.count(), robots_at_start, l.game.walls.walls.len(), l.game.walls.triggers.len(), l.game.wall_textures().len(), free.saturating_sub(crate::heap_free()) / 1024);
                    if let Some(a) = audio.as_mut() {
                        level_audio(a, &data, &l);
                    }
                    view.level(&data, &l, &mut scr);
                    mp.begin(&mut l.game);
                    levels_loaded += 1;
                    if first_level == usize::MAX {
                        first_level = want_level;
                    }
                    if automated && tests.is_empty() {
                        match door_test(&l.game, false) {
                            Some(t) => tests.push(t),
                            None => println!("  keyless door test: no door reachable"),
                        }
                    }
                    lvl = Some(l);
                }
                Err(e) => {
                    println!("  level {} failed to load: {}", want_level + 1, e);
                    checks.check("level load", false, &e);
                    break;
                }
            }
            dev.flush();
            tick = ticks::now_us();
            play_t0 = tick;
            game_t0.get_or_insert(tick);
            continue;
        }
        let Some(l) = lvl.as_mut() else { break };
        let now = ticks::now_us();
        let dt = ((now - tick) as f32 / 1e6).min(0.1);
        tick = now;
        let secs_in = (now - play_t0) as f32 / 1e6;
        dev.poll();
        // Esc: the pause menu (Descent's); automated runs have no Esc.
        let esc = dev.vk(vk::VK_ESCAPE);
        // Esc on the chat line drops the line, not the game.
        let chat_esc = esc && !esc_prev && mp.esc();
        if esc && !esc_prev && screens_on && !automated && !chat_esc {
            match menus::pause_menu(&mut cx!(), &mut cfg) {
                PauseChoice::Resume | PauseChoice::Options => {}
                PauseChoice::Abort if mp.on() => {
                    // Leaving a network game: back to the Games screen, on the same socket.
                    println!("  network game left from the Esc menu");
                    mp.finish(Some(&l.game), true);
                    lvl = None;
                    if let Some(a) = audio.as_mut() {
                        a.stop_music();
                        a.loops_stop_all();
                    }
                }
                PauseChoice::Abort => {
                    println!("  game aborted from the Esc menu");
                    aborted = true;
                    let mut st = stats.clone();
                    st.seconds += l.game.time;
                    let score = l.game.player.score;
                    menus::scores_maybe_add(&mut cx!(), &st, score, difficulty, true);
                    lvl = None;
                    in_menu = true;
                    if let Some(a) = audio.as_mut() {
                        a.stop_music();
                        a.loops_stop_all();
                    }
                }
                PauseChoice::Quit => quit = true,
            }
            esc_prev = true;
            dev.flush();
            tick = ticks::now_us();
            continue;
        }
        esc_prev = esc;
        // F12: a screenshot of the frame the chip is showing (SHOTn.BMP, read back from
        // VRAM); F11: the whole of VRAM and the registers (VRAM.BIN, REGS.TXT), then quit.
        let f12 = dev.hit(crate::shots::VK_F12);
        if f12 && !f12_prev {
            if let Some(nv) = scr.nv.as_ref() {
                crate::shots::screenshot(nv, scr.w as u32, scr.h as u32, &mut shots);
            }
        }
        f12_prev = f12;
        let f11 = dev.hit(crate::shots::VK_F11);
        if f11 && !f11_prev {
            if let Some(nv) = scr.nv.as_ref() {
                crate::shots::dump(nv, "F11 in the game");
                println!("  dump: quitting as asked (F11)");
                quit = true;
            }
        }
        f11_prev = f11;
        // F3: cockpit <-> full-screen HUD (automated runs with /SCREENS toggle once at 8 s).
        let f3 = dev.hit(vk::VK_F1 + 2);
        let auto_f3 = automated && opts.screens && !f3_auto && secs_in >= 8.0;
        if (f3 && !f3_prev) || auto_f3 {
            f3_auto |= auto_f3;
            view.toggle_cockpit();
        }
        f3_prev = f3;
        // Tab: the automap, the game paused (automated /SCREENS runs show it at 5 s).
        let tab = dev.hit(vk::VK_TAB);
        let auto_map = automated && opts.screens && !map_auto && secs_in >= 5.0;
        if (tab && !tab_prev) || auto_map {
            map_auto |= auto_map;
            let title = format!("{}: {}", level_title(&data, l.index), l.name);
            view.automap(&data, &*l, &title, &mut scr, &mut dev, &cfg, automated);
            tab_prev = dev.vk(vk::VK_TAB);
            dev.flush();
            tick = ticks::now_us();
            continue;
        }
        tab_prev = tab;
        // Typed cheats (farmerjoe warps).
        typed_keys.clear();
        typed.take(&dev, &mut typed_keys);
        if mp.keys(&mut l.game) {
            typed_keys.clear(); // no cheats in a network game: the keys are the chat line's
        }
        let g = &mut l.game;
        if typed_keys.iter().fold(false, |w, &k| g.cheat_key(k) == Some(Cheat::Warp) || w) && screens_on {
            if let Some(n) = menus::warp_prompt(&mut cx!()).and_then(|t| Game::warp_level(&t, data.normal_levels())) {
                want_level = n - 1;
                if let Some(l) = lvl.as_mut() {
                    l.index = usize::MAX; // reload even the same level
                }
            }
            dev.flush();
            tick = ticks::now_us();
            continue;
        }
        if let (Some(s), Some(g0)) = (opts.secs, game_t0) {
            if now - g0 >= u64::from(s) * 1_000_000 {
                break;
            }
        }

        // ---- input: the player, or the test autopilot
        if let (Some(at), true) = (opts.exit_at, automated && l.index == first_level) {
            // The exit opens with the reactor's death (its trigger list): the route is
            // tried every half second until the door is open, as Win95's /exit does.
            if secs_in >= at && exit_pilot.is_none() && l.game.ticks % 15 == 0 {
                let g = &mut l.game;
                if !exit_asked {
                    exit_asked = true;
                    g.player.keys = keys::BLUE | keys::RED | keys::GOLD;
                    if let Some(id) = g.reactor.id {
                        g.damage_reactor(id, 1e6);
                        println!("  [{:.1}s] /exit: the reactor is destroyed ({:.0} s countdown)", secs_in, g.reactor.total);
                    }
                }
                let lv = data.hog.get(&data.levels[l.index]).and_then(|b| Level::parse(&b).ok());
                exit_pilot = lv.and_then(|lv| ascent_formats::endlevel::find_exit(&lv)).and_then(|(es, side)| {
                    let start = usize::from(g.player_object().segment);
                    let path = route(g, start, keys::BLUE | keys::RED | keys::GOLD, |s, d| s == usize::from(es) && d == usize::from(side))?;
                    let mut p = Pilot::along(g, &path, 40.0);
                    p.throttle = 0.8;
                    Some(p)
                });
                if let Some(p) = &exit_pilot {
                    println!("  [{:.1}s] /exit: flying to the exit ({} points)", secs_in, p.points.len());
                }
            }
        }
        let input = if let Some(p) = exit_pilot.as_mut().filter(|_| automated && l.index == first_level) {
            p.input(&l.game)
        } else if automated {
            let g = &l.game;
            match (phase, tests.last_mut()) {
                (0 | 1, Some(t)) => {
                    let mut i = t.pilot.input(g);
                    if phase == 1 && t.arrived_at.is_none() && (g.player_object().pos - g.mine.side_center(t.side.0, t.side.1)).len() < 25.0 {
                        t.arrived_at = Some(secs_in);
                        println!("  [{:.1}s] at the key door: ramming it without the key", secs_in);
                    }
                    if phase == 1 && t.arrived_at.is_some() && t.pilot.done() {
                        i.thrust = vec3(0.0, 0.0, 1.0);
                    }
                    i
                }
                _ => {
                    if hunt.is_none() {
                        hunt = robot_route(g);
                        if let Some(p) = &hunt {
                            println!("  [{:.1}s] combat route: {} waypoints to the nearest robot", secs_in, p.points.len());
                        }
                    }
                    match target {
                        Some(id) => aim_input(g, id),
                        None => hunt.as_mut().map_or(Input::default(), |p| p.input(g)),
                    }
                }
            }
        } else if mp.typing() {
            Input::default() // typing a chat line: the ship flies on as it was
        } else {
            input::player_input(&mut dev, &cfg.controls, cfg.invert_pitch, dt)
        };
        if automated && phase == 2 && target.map_or(true, |id| l.game.objects.get(id).map_or(true, |o| o.flags & ascent_engine::object::object_flags::EXPLODING != 0)) {
            target = None;
            if l.game.ticks % 5 == 0 {
                if let Some((id, d)) = nearest_robot(&mut l.game, 90.0) {
                    println!("  [{:.1}s] robot {:?} in sight at {:.1} units", secs_in, id, d);
                    target = Some(id);
                }
            }
        }

        // ---- simulate (timed: the P166 budget)
        let g = &mut l.game;
        let ticks_before = g.ticks;
        let s0 = ticks::rdtsc();
        g.step(&input, dt);
        let us = ticks::tsc_us(ticks::rdtsc().wrapping_sub(s0));
        if g.ticks > ticks_before {
            sim_us += us;
            sim_ticks += g.ticks - ticks_before;
            sim_max = sim_max.max(us);
        }
        let o = handle_events(g, audio.as_ref(), secs_in, &mut ev_buf);
        // The other games' ships and events in, ours out (dosnet.rs).
        if mp.pump(g) {
            if let Some(a) = audio.as_ref() {
                a.play_event(&SoundEvent { sound: crate::dosnet::SOUND_HUD_MESSAGE, pos: None, volume: 1.0, max_distance: DEFAULT_MAX_DISTANCE, looped: false });
            }
        }
        sounds += o.sounds;
        kills += o.kills;
        door_sounds += o.door_sounds;
        stats.kills += o.kills;

        // ---- automated door checks
        if automated && l.index == first_level {
            if let Some(t) = tests.last_mut() {
                let w = &g.walls.walls[t.wall];
                let seg = usize::from(g.player_object().segment);
                if seg == t.beyond && w.state == door_state::CLOSED && t.opened_at.is_none() {
                    t.leaks += 1;
                }
                if t.opened_at.is_none() && w.state != door_state::CLOSED {
                    t.opened_at = Some(secs_in);
                    println!("  [{:.1}s] the test door (wall {}) is opening (state {})", secs_in, t.wall, w.state);
                }
                if t.passed_at.is_none() && seg == t.beyond {
                    t.passed_at = Some(secs_in);
                    println!("  [{:.1}s] through the door into segment {}", secs_in, t.beyond);
                }
                if phase == 1 && t.keys_given_at.is_none() && t.arrived_at.is_some_and(|a| secs_in - a > 4.0) {
                    t.closed_without_key = w.state == door_state::CLOSED && t.passed_at.is_none();
                    t.keys_given_at = Some(secs_in);
                    g.player.keys = keys::BLUE | keys::RED | keys::GOLD;
                    println!("  [{:.1}s] key door after 4 s of ramming: {}; keys given", secs_in, if t.closed_without_key { "still closed" } else { "OPEN (wrong)" });
                }
                let done = t.passed_at.is_some_and(|p| secs_in - p > 1.0);
                let stuck = secs_in > 60.0 * (phase as f32 + 1.0);
                if (done || stuck) && phase < 2 {
                    phase += 1;
                    if phase == 1 {
                        match door_test(g, true) {
                            Some(t) => tests.push(t),
                            None => {
                                println!("  key door test: no key door reachable");
                                phase = 2;
                            }
                        }
                    }
                }
            }
            if phase == 2 && tests.is_empty() {
                phase = 2;
            }
        }

        // ---- level end, game over (as Win95)
        if o.game_over && screens_on {
            menus::game_over(&mut cx!());
            let mut st = stats.clone();
            st.seconds += l.game.time;
            let score = l.game.player.score;
            menus::scores_maybe_add(&mut cx!(), &st, score, difficulty, false);
            lvl = None;
            in_menu = !automated;
            if automated {
                break;
            }
            continue;
        }
        if let Some((secret, bonus)) = o.level_end {
            level_ends += 1;
            // The exit sequence (the tunnel, the surface, the mine blowing up), then the score.
            let stages = view.exit_sequence(&data, l, audio.as_mut(), &mut dev, &mut scr, automated);
            exit_stages = exit_stages.max(stages);
            let g = &mut l.game;
            let last = next_level(&data, want_level, secret).is_none();
            let ship = if last && !g.player.dead { g.player.lives.max(0) * 10000 } else { 0 };
            g.player.score += ship;
            stats.seconds += g.time;
            stats.hostages_rescued += u32::from(g.player.hostages_on_board);
            let h = g.hud();
            println!("  [{:.1}s] level end ({}): bonus {} + ship {}; score {}", secs_in, if secret { "secret exit" } else { "exit" }, bonus.total, ship, h.score);
            let rows = ScoreLines::new(bonus.shield, bonus.energy, bonus.hostage, bonus.skill, bonus.full_rescue, ship, bonus.total + ship, h.score).rows;
            let title = format!("{} Complete", level_title(&data, want_level));
            let sub = if o.mine_blew { String::from("You died in the mine") } else { format!("{} destroyed", l.name) };
            if screens_on {
                menus::score_screen(&mut cx!(), &title, &sub, &rows);
            }
            match next_level(&data, want_level, secret) {
                Some(n) => want_level = n,
                None => {
                    println!("  the mission is complete: the ending");
                    let score = lvl.as_ref().map_or(0, |l| l.game.player.score);
                    if screens_on {
                        let (lv, txb) = if data.hog.has("endreg.txb") { (ascent_formats::txb::ENDING_REGISTERED, "endreg.txb") } else { (ascent_formats::txb::ENDING_SHAREWARE, "ending.txb") };
                        menus::briefing_text(&mut cx!(), &[lv], txb, ascent_audio::SongId::EndGame);
                        menus::scores_maybe_add(&mut cx!(), &stats, score, difficulty, false);
                    }
                    lvl = None;
                    in_menu = !automated;
                    if automated {
                        break;
                    }
                }
            }
            tick = ticks::now_us();
            continue;
        }

        // ---- sound, view
        if let Some(a) = audio.as_ref() {
            listener(a, &l.game);
        }
        let mut hud = hud_view(&l.game, view.cockpit_mode(), (secs_in * 1000.0) as u32);
        mp.hud(&l.game, &mut hud); // the kill list and the chat lines in a network game
        view.frame(&data, l, &hud, &mut scr);
        frames += 1;
        if frames % 300 == 1 {
            let g = &l.game;
            println!("  [{:.1}s] frame {}: sim {} us/tick avg over {} ticks (max {}), {} robots awake, shields {}, seg {}", secs_in, frames, sim_us / sim_ticks.max(1), sim_ticks, sim_max, g.robots.stats.awake, g.player.shields as i32, g.player_object().segment);
        }
        // An automated run pace: ~60 frames a second of game time (the sim ticks at 30).
        if automated {
            while ticks::now_us() - now < 16_000 {}
        }
    }

    mp.shutdown(lvl.as_ref().map(|l| &l.game));
    if automated && mp.played {
        let (states, events, pilots) = mp.best;
        checks.check("net: the other game's ship and events applied", states > 0, &format!("{} states and {} events applied, {} pilots", states, events, pilots));
    }

    // ---- results
    if let Some(l) = lvl.as_ref() {
        let g = &l.game;
        let mut s = String::new();
        g.describe(&mut s);
        println!("Final: {}; level time {:.1} s, {} ticks", s, g.time, g.ticks);
        let w = g.weapons.stats;
        let robots = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).count();
        println!("Combat: {} shots, {} robot hits, {} wall hits, {} kills; {} robots left", w.shots, w.robot_hits, w.wall_hits, w.kills, robots);
        let r = g.robots.stats;
        println!("Robots: {} awake at most, {} at the end; {} robot shots fired, {} claw hits, {} paths; player shields {:.1}", r.awake_max, r.awake, r.shots, r.claws, g.robots.paths.created, g.player.shields);
        log_profile(g, &prof_acc, prof_ticks);
        println!("Sim: {} us per 1/30 s tick on average, {} us worst, over {} ticks ({} frames)", sim_us / sim_ticks.max(1), sim_max, sim_ticks, frames);
        if let Some(a) = audio.as_ref() {
            println!("  audio: {}", a.stats_line());
        }
        if automated && !mp.played {
            checks.check("level with robots", robots_at_start > 0, &format!("{} robots at the start, {} awake at most", robots_at_start, r.awake_max));
            match tests.first() {
                Some(t) => checks.check("keyless door blocks until open, opens on contact, lets the ship through", t.leaks == 0 && t.opened_at.is_some() && t.passed_at.is_some_and(|p| t.opened_at.is_some_and(|o| p > o)),
                    &format!("opened {:?} s, passed {:?} s, {} frames beyond it while closed", t.opened_at, t.passed_at, t.leaks)),
                None => checks.check("keyless door test", false, "no door"),
            }
            checks.check("door sound with the door", door_sounds > 0, &format!("{} door openings with a sound in the same tick", door_sounds));
            if let Some(t) = tests.get(1) {
                checks.check("key door stays shut without the key", t.closed_without_key && t.leaks == 0, &format!("arrived {:?} s, keys given {:?} s", t.arrived_at, t.keys_given_at));
                checks.check("key door opens with the key", t.opened_at.is_some_and(|o| t.keys_given_at.is_some_and(|k| o >= k)) && t.passed_at.is_some(), &format!("opened {:?} s, passed {:?} s", t.opened_at, t.passed_at));
            } else {
                checks.check("key door test", false, "no key door reachable");
            }
            if opts.exit_at.is_some() {
                checks.check("exit -> score box -> next level", level_ends >= 1 && levels_loaded >= 2, &format!("{} level ends, {} levels loaded, now level {}", level_ends, levels_loaded, l.index + 1));
                checks.check("exit sequence: flythrough, lookback, outside .. done", exit_stages >= 4, &format!("{} of 7 stages reached", exit_stages));
            }
            checks.check("combat: robot hit", w.robot_hits + hits_before > 0, &format!("{} shots, {} hits, {} kills (all levels)", w.shots + shots_before, w.robot_hits + hits_before, kills));
            checks.check("sounds from the engine's events", sounds > 20, &format!("{} sound events", sounds));
            let per_tick = sim_us / sim_ticks.max(1);
            checks.check("simulation keeps up on the P166 (avg < 10 ms of the 33 ms tick)", per_tick < 10_000, &format!("{} us per tick", per_tick));
        }
    }
    if keytest {
        checks.check("keys: hardware screen, main menu, difficulty, a new game", menu_games >= 1, &format!("{} new game(s) started from the menu", menu_games));
        checks.check("keys: Options changed and saved (invert pitch)", cfg.invert_pitch != cfg_at_start.invert_pitch && cfg::load().0.invert_pitch == cfg.invert_pitch, "");
        checks.check("keys: Esc menu -> Abort Game -> Yes", aborted, "");
        checks.check("keys: main menu Quit", quit_chosen, "");
    }
    dev.kb.close();
    if let Some(a) = audio.take() {
        a.shutdown();
    }
    scr.close();
    if automated || keytest { checks.finish() } else { 0 }
}
