//! Shareware texture table: `bitmaps.bin` in the shareware HOG is an encoded copy of
//! Descent's `bitmaps.tbl` text. The registered game ships the compiled HAM tables
//! instead (`ham.rs`). Only what is needed to number wall textures is read here.
//!
//! Encoding: every byte except CR/LF is `rotate_left(byte ^ 0xE9, 2)`-decoded.
//!
//! Texture numbering (tmap numbers used by levels), in file order:
//! - `$TEXTURES`: every bitmap line is one texture. A leading `@` marks bitmaps that
//!   only exist in the registered game; they still take a number.
//! - `$ECLIP` (wall effect clips, not `obj_eclip=1`): the clip's first frame is one
//!   texture, followed by its `dest_bm=` (destroyed look) unless that bitmap already
//!   has a texture. `@` clips also count.
//! - `$WCLIP` (door animations): every frame of the `.abm` is a texture. An `@`
//!   (registered-only) clip is missing from the shareware PIG and takes one number.
//!
//! This reproduces the shareware `level0N.sdl` textures exactly (see the tests in
//! `tools/host-viewer`, which compare against the registered levels).
//!
//! Objects (`parse_objects`): `$ROBOT file.pof ... textures ... simple_model=x.pof
//! textures` (robot ids in file order; a registered-only `@$ROBOT` still takes an id but
//! has no model in shareware), `$OBJECT file.pof type=controlcen|exit textures
//! dead_pof=...`, `$POWERUP` / `$POWERUP_UNUSED` (powerup ids in order; `vclip_num=`,
//! `size=`, default 3.0), and `$VCLIP clip_num=N` / `$ECLIP clip_num=N obj_eclip=1`
//! followed by a line naming the `.abm`. A model texture is a bitmap name or `%N`, the
//! first frame of object effect clip N.

use alloc::string::String;
use alloc::vec::Vec;

use crate::pig::Pig;

pub fn decode_bitmaps_bin(data: &[u8]) -> Vec<u8> {
    data.iter().map(|&b| if b == b'\n' || b == b'\r' { b } else { (b ^ 0xE9).rotate_left(2) }).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TblTexture {
    /// A plain bitmap (`name` without extension).
    Bitmap(String),
    /// One frame of an animation (`name#frame` in the PIG).
    Frame(String, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Other,
    Textures,
}

#[derive(Debug, Clone)]
enum Pending {
    Eclip { obj: bool, dest: Option<String>, time: f32, sound: i16, clip_num: i16, dest_vclip: i16, dest_size: f32, crit_clip: i16 },
    Wclip { registered_only: bool },
}

fn stem(file: &str) -> (String, bool) {
    let (s, ext) = file.split_once('.').unwrap_or((file, ""));
    (String::from(s), ext.eq_ignore_ascii_case("abm"))
}

fn param<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|t| t.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

/// Parse decoded `bitmaps.tbl` text into the tmap list. `frames(name)` returns how
/// many frames an `.abm` animation has (from the PIG).
pub fn parse_textures(text: &[u8], frames: impl FnMut(&str) -> u8) -> Vec<TblTexture> {
    parse(text, frames).0
}

/// A wall effect clip from the table: the tmap it animates, the `.abm` name, its
/// total play time in seconds (`time=`), the looping sound its walls make
/// (`sound_num=`, -1 = silent), and what a shot does to it: the tmap of its destroyed
/// look (`dest_bm=`), the explosion (`dest_vclip=`, `dest_size=`), and the clip it
/// switches to once the reactor is destroyed (`crit_clip=`).
#[derive(Debug, Clone, PartialEq)]
pub struct TblEclip {
    pub clip_num: i16,
    pub tmap: usize,
    pub name: String,
    pub time: f32,
    pub sound: i16,
    pub dest_tmap: Option<usize>,
    pub dest_vclip: i16,
    pub dest_size: f32,
    pub crit_clip: i16,
}

/// A texture's `TmapInfo` from the table (`bm_init_use_tbl`): the `lighting=`,
/// `damage=` and `volatile` tokens after a bitmap name. Like `bmread.c` they apply to
/// the last texture added so far (`TmapInfo[texture_count-1]`), so on an `$ECLIP`
/// line with a new `dest_bm=` they land on the destroyed look.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TblTmapInfo {
    /// Light the texture casts, 0..1 (`lighting=`).
    pub lighting: f32,
    /// Shield damage per second while scraping it (`damage=`; lava 10).
    pub damage: f32,
    /// `TMI_VOLATILE` (`volatile`): shots hitting it explode harder (lava).
    pub flags: u8,
}

/// `TmapInfo.flags`; Descent 1 has only `TMI_VOLATILE` (water and the rest are D2's).
pub const TMI_VOLATILE: u8 = 1;

/// Per tmap (same numbering as `parse_textures`), its `TmapInfo` values.
pub fn parse_tmap_info(text: &[u8], frames: impl FnMut(&str) -> u8) -> Vec<TblTmapInfo> {
    parse_all(text, frames).2
}

/// Shareware `TmapInfo` (the registered `Ham::tmap_info` lighting / damage / flags),
/// indexed by tmap.
pub fn shareware_tmap_info(bitmaps_bin: &[u8], pig: &Pig) -> Vec<TblTmapInfo> {
    let text = decode_bitmaps_bin(bitmaps_bin);
    let frames_of = |name: &str| pig.bitmaps.iter().filter(|b| b.frame.is_some() && b.name().eq_ignore_ascii_case(name)).count().min(255) as u8;
    parse_tmap_info(&text, frames_of)
}

fn parse(text: &[u8], frames: impl FnMut(&str) -> u8) -> (Vec<TblTexture>, Vec<TblEclip>) {
    let (out, eclips, _) = parse_all(text, frames);
    (out, eclips)
}

fn parse_all(text: &[u8], mut frames: impl FnMut(&str) -> u8) -> (Vec<TblTexture>, Vec<TblEclip>, Vec<TblTmapInfo>) {
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut out = Vec::new();
    let mut eclips = Vec::new();
    let mut info: Vec<TblTmapInfo> = Vec::new();
    let mut section = Section::Other;
    let mut pending: Option<Pending> = None;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let registered_only = line.starts_with('@');
        let body = line.trim_start_matches('@').trim();
        if body.is_empty() || body.starts_with('!') {
            continue;
        }
        if body.starts_with('$') {
            let word = body.split_whitespace().next().unwrap_or("");
            pending = None;
            match word {
                "$TEXTURES" => section = Section::Textures,
                "$ECLIP" => {
                    section = Section::Other;
                    pending = Some(Pending::Eclip {
                        obj: param(body, "obj_eclip").is_some_and(|v| v != "0"),
                        dest: param(body, "dest_bm").map(|d| stem(d).0),
                        time: param(body, "time").and_then(|t| t.parse().ok()).unwrap_or(0.0),
                        sound: param(body, "sound_num").and_then(|t| t.parse().ok()).unwrap_or(-1),
                        clip_num: param(body, "clip_num").and_then(|t| t.parse().ok()).unwrap_or(-1),
                        dest_vclip: param(body, "dest_vclip").and_then(|t| t.parse().ok()).unwrap_or(-1),
                        dest_size: param(body, "dest_size").and_then(|t| t.parse().ok()).unwrap_or(0.0),
                        crit_clip: param(body, "crit_clip").and_then(|t| t.parse().ok()).unwrap_or(-1),
                    });
                }
                "$WCLIP" => {
                    section = Section::Other;
                    pending = Some(Pending::Wclip { registered_only });
                }
                _ => section = Section::Other,
            }
            continue;
        }
        let file = body.split_whitespace().next().unwrap_or("");
        let (name, abm) = stem(file);
        match pending.take() {
            Some(Pending::Eclip { obj, dest, time, sound, clip_num, dest_vclip, dest_size, crit_clip }) => {
                if !obj {
                    let tmap = out.len();
                    out.push(if abm { TblTexture::Frame(name.clone(), 0) } else { TblTexture::Bitmap(name.clone()) });
                    // The destroyed look reuses an existing texture of that bitmap.
                    let dest_tmap = dest.map(|d| {
                        let d = TblTexture::Bitmap(d);
                        out.iter().position(|t| *t == d).unwrap_or_else(|| {
                            out.push(d);
                            out.len() - 1
                        })
                    });
                    if abm {
                        eclips.push(TblEclip { clip_num, tmap, name, time, sound, dest_tmap, dest_vclip, dest_size, crit_clip });
                    }
                }
            }
            Some(Pending::Wclip { registered_only }) => {
                // A registered-only clip's animation is absent from the shareware PIG; the
                // game loads one placeholder frame for it.
                let n = if registered_only { 1 } else { frames(&name).max(1) };
                for f in 0..n {
                    out.push(TblTexture::Frame(name.clone(), f));
                }
            }
            None if section == Section::Textures => {
                out.push(if abm { TblTexture::Frame(name, 0) } else { TblTexture::Bitmap(name) });
            }
            None => {}
        }
        // `lighting` / `damage` / `volatile`: TmapInfo[texture_count-1].
        info.resize(out.len(), TblTmapInfo::default());
        if let Some(last) = info.last_mut() {
            for t in body.split_whitespace() {
                match t.split_once('=') {
                    Some(("lighting", v)) => last.lighting = v.parse().unwrap_or(last.lighting),
                    Some(("damage", v)) => last.damage = v.parse().unwrap_or(last.damage),
                    None if t == "volatile" => last.flags |= TMI_VOLATILE,
                    _ => {}
                }
            }
        }
    }
    info.resize(out.len(), TblTmapInfo::default());
    (out, eclips, info)
}

/// Shareware equivalent of `Ham::textures`: tmap -> game bitmap index (PIG index + 1,
/// 0 = not in this PIG, e.g. registered-only textures).
pub fn shareware_textures(bitmaps_bin: &[u8], pig: &Pig) -> Vec<u16> {
    let text = decode_bitmaps_bin(bitmaps_bin);
    let frames = |name: &str| {
        pig.bitmaps.iter().filter(|b| b.frame.is_some() && b.name().eq_ignore_ascii_case(name)).count().min(255) as u8
    };
    parse_textures(&text, frames)
        .iter()
        .map(|t| {
            let i = match t {
                TblTexture::Bitmap(n) => pig.find_bitmap(n, None),
                TblTexture::Frame(n, f) => pig.find_bitmap(n, Some(*f)),
            };
            i.map_or(0, |i| (i + 1) as u16)
        })
        .collect()
}

/// Shareware wall animations, like the registered `Ham::eclips`: (tmap, game bitmap of
/// every frame, seconds per frame). Clips whose frames aren't in this PIG are skipped.
pub fn shareware_animations(bitmaps_bin: &[u8], pig: &Pig) -> Vec<(u16, Vec<u16>, f32)> {
    let text = decode_bitmaps_bin(bitmaps_bin);
    let frames_of = |name: &str| {
        pig.bitmaps.iter().filter(|b| b.frame.is_some() && b.name().eq_ignore_ascii_case(name)).count().min(255) as u8
    };
    let (_, eclips) = parse(&text, frames_of);
    eclips
        .iter()
        .filter_map(|e| {
            let n = frames_of(&e.name);
            let frames: Vec<u16> = (0..n).filter_map(|f| pig.find_bitmap(&e.name, Some(f)).map(|i| (i + 1) as u16)).collect();
            (!frames.is_empty() && e.time > 0.0 && u16::try_from(e.tmap).is_ok())
                .then(|| (e.tmap as u16, frames.clone(), e.time / frames.len() as f32))
        })
        .collect()
}

/// Shareware wall sounds, like the registered `Ham::eclips`' `sound`: (tmap, Descent
/// sound number) for every effect clip with a `sound_num=`.
pub fn shareware_eclip_sounds(bitmaps_bin: &[u8]) -> Vec<(u16, i16)> {
    shareware_eclips(bitmaps_bin).iter().filter(|e| e.sound >= 0).filter_map(|e| u16::try_from(e.tmap).ok().map(|t| (t, e.sound))).collect()
}

/// The shareware wall effect clips (the registered `Ham::eclips`).
pub fn shareware_eclips(bitmaps_bin: &[u8]) -> Vec<TblEclip> {
    let text = decode_bitmaps_bin(bitmaps_bin);
    parse(&text, |_| 1).1
}

/// Shareware animations for after the reactor is destroyed (`crit_clip=`): (tmap of the
/// clip that switches, game bitmap of every frame of the clip it switches to, seconds per
/// frame), like `shareware_animations`.
pub fn shareware_crit_animations(bitmaps_bin: &[u8], pig: &Pig) -> Vec<(u16, Vec<u16>, f32)> {
    let text = decode_bitmaps_bin(bitmaps_bin);
    let frames_of = |name: &str| {
        pig.bitmaps.iter().filter(|b| b.frame.is_some() && b.name().eq_ignore_ascii_case(name)).count().min(255) as u8
    };
    let (_, eclips) = parse(&text, frames_of);
    eclips
        .iter()
        .filter(|e| e.crit_clip >= 0)
        .filter_map(|e| {
            let crit = eclips.iter().find(|c| c.clip_num == e.crit_clip)?;
            let n = frames_of(&crit.name);
            let frames: Vec<u16> = (0..n).filter_map(|f| pig.find_bitmap(&crit.name, Some(f)).map(|i| (i + 1) as u16)).collect();
            (!frames.is_empty() && crit.time > 0.0 && u16::try_from(e.tmap).is_ok()).then(|| (e.tmap as u16, frames.clone(), crit.time / frames.len() as f32))
        })
        .collect()
}

/// A model texture in bitmaps.tbl.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TblBitmap {
    /// A bitmap name (no extension).
    Bitmap(String),
    /// `%N`: object effect clip N (animated; its first frame is the static look).
    ObjEclip(u32),
}

/// A polygon model with its texture list, plus lower-detail variants.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TblModel {
    /// `(pof file, textures)`: the full model first, then each `simple_model=`.
    pub variants: Vec<(String, Vec<TblBitmap>)>,
}

/// The object tables of a (shareware) bitmaps.tbl.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TblObjects {
    /// By robot id; `None` for registered-only robots.
    pub robots: Vec<Option<TblModel>>,
    pub reactor: Option<TblModel>,
    /// The reactor's `dead_pof=` (destroyed look) with the textures after it.
    pub reactor_dead: Option<TblModel>,
    pub exit: Option<TblModel>,
    /// `$PLAYER_SHIP model=pship1.pof textures... simple_model=...`: the ship, for the
    /// exit sequence and the death explosion.
    pub player_ship: Option<TblModel>,
    /// By powerup id: (vclip number, size in world units; 0 for unused slots).
    pub powerups: Vec<(i32, f32)>,
    /// `$VCLIP` number -> `.abm` name (shareware clips only).
    pub vclips: Vec<(u32, String)>,
    /// Object `$ECLIP` number -> `.abm` name (shareware clips only).
    pub obj_eclips: Vec<(u32, String)>,
}

impl TblObjects {
    pub fn vclip(&self, n: u32) -> Option<&str> {
        self.vclips.iter().find(|v| v.0 == n).map(|v| v.1.as_str())
    }
    pub fn obj_eclip(&self, n: u32) -> Option<&str> {
        self.obj_eclips.iter().find(|v| v.0 == n).map(|v| v.1.as_str())
    }
}

/// `file.pof textures... simple_model=f.pof textures...` (tokens after the keyword).
/// `dead_pof=` (the destroyed reactor/exit) ends the list.
fn parse_model<'a>(mut tokens: impl Iterator<Item = &'a str>) -> Option<TblModel> {
    let pof = tokens.next()?;
    let mut m = TblModel { variants: alloc::vec![(String::from(pof), Vec::new())] };
    for t in tokens {
        if let Some((k, v)) = t.split_once('=') {
            match k {
                "simple_model" => m.variants.push((String::from(v), Vec::new())),
                "dead_pof" => break,
                _ => {}
            }
        } else if let Some(n) = t.strip_prefix('%') {
            if let Ok(n) = n.parse() {
                m.variants.last_mut()?.1.push(TblBitmap::ObjEclip(n));
            }
        } else {
            m.variants.last_mut()?.1.push(TblBitmap::Bitmap(stem(t).0));
        }
    }
    Some(m)
}

/// Parse the object tables from decoded bitmaps.tbl text. Registered-only (`@`)
/// entries are treated as absent, as the shareware game does.
pub fn parse_objects(text: &[u8]) -> TblObjects {
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut out = TblObjects::default();
    // A $VCLIP / object $ECLIP waiting for its .abm line: (is eclip, number, @).
    let mut pending: Option<(bool, u32, bool)> = None;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let registered_only = line.starts_with('@');
        let body = line.trim_start_matches('@').trim();
        if body.is_empty() {
            continue;
        }
        let mut tokens = body.split_whitespace();
        let first = tokens.next().unwrap_or("");
        if !first.starts_with('$') {
            if let Some((eclip, n, reg)) = pending.take() {
                if !(reg || registered_only) {
                    let name = stem(first).0;
                    if eclip { out.obj_eclips.push((n, name)) } else { out.vclips.push((n, name)) }
                }
            }
            continue;
        }
        pending = None;
        let num = |key: &str| param(body, key).and_then(|v| v.parse::<f32>().ok());
        match first {
            "$ROBOT" => out.robots.push(if registered_only { None } else { parse_model(tokens) }),
            "$OBJECT" if !registered_only => match param(body, "type") {
                Some("controlcen") => {
                    out.reactor = parse_model(tokens);
                    // `dead_pof=file textures...`: the destroyed reactor and its textures.
                    let mut after = body.split_whitespace().skip_while(|t| !t.starts_with("dead_pof="));
                    out.reactor_dead = after.next().and_then(|t| t.split_once('=')).map(|(_, dead)| {
                        let mut m = TblModel { variants: alloc::vec![(String::from(dead), Vec::new())] };
                        for t in after.filter(|t| !t.contains('=')) {
                            m.variants[0].1.push(match t.strip_prefix('%') {
                                Some(n) => TblBitmap::ObjEclip(n.parse().unwrap_or(0)),
                                None => TblBitmap::Bitmap(stem(t).0),
                            });
                        }
                        m
                    });
                }
                Some("exit") => out.exit = parse_model(tokens),
                _ => {}
            },
            "$PLAYER_SHIP" if !registered_only => {
                // `multi_textures` ends the list: the other players' colours follow.
                let mut after = body.split_whitespace().take_while(|&t| t != "multi_textures").skip_while(|t| !t.starts_with("model="));
                if let Some(pof) = after.next().and_then(|t| t.strip_prefix("model=")) {
                    out.player_ship = parse_model(core::iter::once(pof).chain(after));
                }
            }
            "$POWERUP" | "$POWERUP_UNUSED" => {
                let vclip = num("vclip_num").unwrap_or(0.0) as i32;
                let size = if first == "$POWERUP" { num("size").unwrap_or(3.0) } else { 0.0 };
                out.powerups.push((vclip, size));
            }
            "$VCLIP" => pending = num("clip_num").map(|n| (false, n as u32, registered_only)),
            "$ECLIP" if param(body, "obj_eclip").is_some_and(|v| v != "0") => {
                pending = num("clip_num").map(|n| (true, n as u32, registered_only))
            }
            _ => {}
        }
    }
    out
}

/// `$SOUND <num> [<alt>] <file>.raw` lines of decoded `bitmaps.tbl` text, in file order:
/// `(Descent sound number, file stem, registered_only)`. A leading `@` marks a sound the
/// shareware PIG does not have. The shareware table has no `<alt>` number; a
/// registered-style line with one is accepted too (the alt number is skipped).
pub fn parse_sounds(text: &[u8]) -> Vec<(u16, String, bool)> {
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let registered_only = line.starts_with('@');
        let body = line.trim_start_matches('@').trim();
        let mut words = body.split_whitespace();
        if words.next() != Some("$SOUND") {
            continue;
        }
        let Some(num) = words.next().and_then(|n| n.parse::<u16>().ok()) else { continue };
        let Some(file) = words.find(|w| w.parse::<i32>().is_err()) else { continue };
        out.push((num, stem(file).0, registered_only));
    }
    out
}

/// The HUD tables of a bitmaps.tbl as names: `$COCKPIT` bitmaps, `$GAUGES` entries
/// (`(name, is_abm)` in `Gauges[]` order; an `.abm` takes one slot per frame) and the
/// `picture=` of every `$WEAPON` / `$WEAPON_UNUSED` line by weapon id (`@` lines keep
/// their id, like robots).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TblHudNames {
    pub cockpit: Vec<String>,
    pub gauges: Vec<(String, bool)>,
    pub weapon_pictures: Vec<Option<String>>,
}

pub fn parse_hud(text: &[u8]) -> TblHudNames {
    #[derive(PartialEq)]
    enum S {
        Other,
        Cockpit,
        Gauges,
    }
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut out = TblHudNames::default();
    let mut section = S::Other;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let body = line.trim_start_matches('@').trim();
        if body.is_empty() || body.starts_with('!') {
            continue;
        }
        let first = body.split_whitespace().next().unwrap_or("");
        if first.starts_with('$') {
            section = match first {
                "$COCKPIT" => S::Cockpit,
                "$GAUGES" => S::Gauges,
                _ => S::Other,
            };
            if first == "$WEAPON" || first == "$WEAPON_UNUSED" {
                out.weapon_pictures.push(param(body, "picture").map(|p| stem(p).0));
            }
            continue;
        }
        let (name, abm) = stem(first);
        match section {
            S::Cockpit => out.cockpit.push(name),
            S::Gauges => out.gauges.push((name, abm)),
            S::Other => {}
        }
    }
    out
}

/// Shareware equivalents of `Ham::gauges`, `Ham::cockpit_bitmaps` and
/// `Ham::weapon_pictures`: game bitmap indices (PIG index + 1; 0 = not in this PIG, e.g.
/// the registered-only weapon pictures).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TblHud {
    pub gauges: Vec<u16>,
    pub cockpit_bitmaps: Vec<u16>,
    pub weapon_pictures: Vec<u16>,
}

pub fn shareware_hud(bitmaps_bin: &[u8], pig: &Pig) -> TblHud {
    let names = parse_hud(&decode_bitmaps_bin(bitmaps_bin));
    let game = |n: &str, f: Option<u8>| pig.find_bitmap(n, f).map_or(0, |i| (i + 1) as u16);
    let mut gauges = Vec::new();
    for (name, abm) in &names.gauges {
        if *abm {
            let n = pig.bitmaps.iter().filter(|b| b.frame.is_some() && b.name().eq_ignore_ascii_case(name)).count();
            // An animation missing from this PIG still takes one slot (as for `$WCLIP`).
            for f in 0..n.clamp(1, 255) {
                gauges.push(game(name, Some(f as u8)));
            }
        } else {
            gauges.push(game(name, None));
        }
    }
    TblHud {
        gauges,
        cockpit_bitmaps: names.cockpit.iter().map(|n| game(n, None)).collect(),
        weapon_pictures: names.weapon_pictures.iter().map(|p| p.as_deref().map_or(0, |n| game(n, None))).collect(),
    }
}

/// A `$WEAPON` line as numbers (`bm_read_weapon`'s defaults where a key is absent).
/// Vectors with five entries are per difficulty level.
#[derive(Debug, Clone, PartialEq)]
pub struct TblWeapon {
    /// `weapon_pof=` (then `simple_model=` variants) with the textures listed between them.
    pub model: Option<TblModel>,
    pub pof_inner: Option<String>,
    /// `laser_bmp=` / `blob_bmp=` / `none_bmp=` bitmap name (no extension).
    pub bitmap: Option<String>,
    /// -1 none, 0 laser, 1 blob, 2 polygon model, 3 vclip.
    pub render_type: i8,
    pub weapon_vclip: i8,
    pub persistent: bool,
    pub flash_vclip: i16,
    pub flash_sound: i16,
    pub flash_size: f32,
    pub robot_hit_vclip: i16,
    pub robot_hit_sound: i16,
    pub wall_hit_vclip: i16,
    pub wall_hit_sound: i16,
    pub impact_size: f32,
    pub blob_size: f32,
    pub strength: [f32; 5],
    pub speed: [f32; 5],
    pub mass: f32,
    pub drag: f32,
    pub thrust: f32,
    pub matter: bool,
    pub bounce: bool,
    pub homing: bool,
    pub lw_ratio: f32,
    pub light: f32,
    pub lifetime: f32,
    pub damage_radius: f32,
    pub energy_usage: f32,
    pub ammo_usage: u8,
    pub fire_wait: f32,
    pub fire_count: u8,
    pub destroyable: bool,
    pub picture: Option<String>,
}

impl Default for TblWeapon {
    fn default() -> Self {
        TblWeapon {
            model: None,
            pof_inner: None,
            bitmap: None,
            render_type: -1,
            weapon_vclip: -1,
            persistent: false,
            flash_vclip: -1,
            flash_sound: 10,
            flash_size: 0.0,
            robot_hit_vclip: -1,
            robot_hit_sound: -1,
            wall_hit_vclip: -1,
            wall_hit_sound: -1,
            impact_size: 0.0,
            blob_size: 0x1000 as f32 / 65536.0,
            strength: [1.0; 5],
            speed: [10.0; 5],
            mass: 1.0,
            drag: 0.0,
            thrust: 0.0,
            matter: false,
            bounce: false,
            homing: false,
            lw_ratio: 10.0,
            light: 0.0,
            lifetime: 12.0,
            damage_radius: 0.0,
            energy_usage: 0.0,
            ammo_usage: 0,
            fire_wait: 0.25,
            fire_count: 1,
            destroyable: true,
            picture: None,
        }
    }
}

/// Five numbers after `key=`: the first glued to the key, the rest as separate tokens.
fn five<'a>(mut tokens: impl Iterator<Item = &'a str>, first: &str) -> [f32; 5] {
    let v0: f32 = first.parse().unwrap_or(0.0);
    let mut v = [v0; 5];
    for x in v.iter_mut().skip(1) {
        *x = tokens.next().and_then(|t| t.parse().ok()).unwrap_or(v0);
    }
    v
}

/// `$WEAPON` lines of decoded bitmaps.tbl text by weapon id. `$WEAPON_UNUSED` and
/// registered-only (`@`) lines keep their id but are `None`, as in the shareware game.
pub fn parse_weapons(text: &[u8]) -> Vec<Option<TblWeapon>> {
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let registered_only = line.starts_with('@');
        let body = line.trim_start_matches('@').trim();
        let mut tokens = body.split_whitespace();
        match tokens.next() {
            Some("$WEAPON") if !registered_only => {}
            Some("$WEAPON") | Some("$WEAPON_UNUSED") => {
                out.push(None);
                continue;
            }
            _ => continue,
        }
        let mut w = TblWeapon::default();
        let mut variants: Vec<(String, Vec<TblBitmap>)> = Vec::new();
        let mut loose: Vec<TblBitmap> = Vec::new();
        while let Some(t) = tokens.next() {
            let Some((k, v)) = t.split_once('=') else {
                let tex = match t.strip_prefix('%') {
                    Some(n) => TblBitmap::ObjEclip(n.parse().unwrap_or(0)),
                    None => TblBitmap::Bitmap(stem(t).0),
                };
                match variants.last_mut() {
                    Some(m) => m.1.push(tex),
                    None => loose.push(tex),
                }
                continue;
            };
            let f = || v.parse::<f32>().unwrap_or(0.0);
            let i = || v.parse::<i32>().unwrap_or(0);
            match k {
                "laser_bmp" => {
                    w.bitmap = Some(stem(v).0);
                    w.render_type = 0;
                }
                "blob_bmp" => {
                    w.bitmap = Some(stem(v).0);
                    w.render_type = 1;
                }
                "none_bmp" => {
                    w.bitmap = Some(stem(v).0);
                    w.render_type = -1;
                }
                "weapon_vclip" => {
                    w.render_type = 3;
                    w.weapon_vclip = i() as i8;
                }
                "weapon_pof" => {
                    w.render_type = 2;
                    variants.push((String::from(v), core::mem::take(&mut loose)));
                }
                "simple_model" => variants.push((String::from(v), Vec::new())),
                "weapon_pof_inner" => w.pof_inner = Some(String::from(v)),
                "strength" => w.strength = five(&mut tokens, v),
                "speed" => w.speed = five(&mut tokens, v),
                "mass" => w.mass = f(),
                "drag" => w.drag = f(),
                "thrust" => w.thrust = f(),
                "matter" => w.matter = i() != 0,
                "bounce" => w.bounce = i() != 0,
                "flash_vclip" => w.flash_vclip = i() as i16,
                "flash_sound" => w.flash_sound = i() as i16,
                "flash_size" => w.flash_size = f(),
                "blob_size" => w.blob_size = f(),
                "robot_hit_vclip" => w.robot_hit_vclip = i() as i16,
                "robot_hit_sound" => w.robot_hit_sound = i() as i16,
                "wall_hit_vclip" => w.wall_hit_vclip = i() as i16,
                "wall_hit_sound" => w.wall_hit_sound = i() as i16,
                "impact_size" => w.impact_size = f(),
                "lw_ratio" => w.lw_ratio = f(),
                "lightcast" => w.light = f(),
                "persistent" => w.persistent = i() != 0,
                "energy_usage" => w.energy_usage = f(),
                "ammo_usage" => w.ammo_usage = f() as u8,
                "fire_wait" => w.fire_wait = f(),
                "fire_count" => w.fire_count = i().clamp(1, 255) as u8,
                "damage_radius" => w.damage_radius = f(),
                "lifetime" => w.lifetime = f(),
                "destroyable" => w.destroyable = i() != 0,
                "picture" => w.picture = Some(stem(v).0),
                "homing" => w.homing = i() != 0,
                _ => {}
            }
        }
        if !variants.is_empty() {
            w.model = Some(TblModel { variants });
        }
        out.push(Some(w));
    }
    out
}

/// A `$ROBOT` line's game parameters plus its `$ROBOT_AI` row (`bm_read_robot` and
/// `bm_read_robot_ai` defaults where absent). `field_of_view` is in degrees here.
#[derive(Debug, Clone, PartialEq)]
pub struct TblRobot {
    pub name: String,
    /// The `.pof` file of the full model (gun points and joints come from it).
    pub pof: String,
    pub score_value: i32,
    pub mass: f32,
    pub drag: f32,
    pub exp1_vclip: i16,
    pub exp1_sound: i16,
    pub exp2_vclip: i16,
    pub exp2_sound: i16,
    pub lighting: f32,
    pub weapon_type: i16,
    pub strength: f32,
    pub contains_id: u8,
    pub contains_count: u8,
    pub contains_prob: u8,
    /// `contains_type=1` means robots, else powerups.
    pub contains_robots: bool,
    pub cloak_type: u8,
    pub attack_type: u8,
    pub boss: u8,
    pub see_sound: u8,
    pub attack_sound: u8,
    pub claw_sound: u8,
    pub field_of_view: [f32; 5],
    pub firing_wait: [f32; 5],
    pub rapidfire_count: [u8; 5],
    pub turn_time: [f32; 5],
    pub fire_power: [f32; 5],
    pub shield: [f32; 5],
    pub max_speed: [f32; 5],
    pub circle_distance: [f32; 5],
    pub evade_speed: [u8; 5],
}

/// `$ROBOT` / `$ROBOT_AI` lines by robot id; registered-only (`@`) robots are `None`.
pub fn parse_robots(text: &[u8]) -> Vec<Option<TblRobot>> {
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut out: Vec<Option<TblRobot>> = Vec::new();
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let registered_only = line.starts_with('@');
        let body = line.trim_start_matches('@').trim();
        let mut tokens = body.split_whitespace();
        match tokens.next() {
            Some("$ROBOT") => {}
            Some("$ROBOT_AI") => {
                let n: usize = tokens.next().and_then(|t| t.parse().ok()).unwrap_or(usize::MAX);
                let Some(Some(r)) = out.get_mut(n) else { continue };
                let mut nums = tokens.map(|t| t.parse::<f32>().unwrap_or(0.0));
                let mut take5 = || {
                    let mut v = [0.0f32; 5];
                    for x in v.iter_mut() {
                        *x = nums.next().unwrap_or(0.0);
                    }
                    v
                };
                r.field_of_view = take5();
                r.firing_wait = take5();
                r.rapidfire_count = take5().map(|v| v as u8);
                r.turn_time = take5();
                r.fire_power = take5();
                r.shield = take5();
                r.max_speed = take5();
                r.circle_distance = take5();
                r.evade_speed = take5().map(|v| v as u8);
                continue;
            }
            _ => continue,
        }
        if registered_only {
            out.push(None);
            continue;
        }
        let pof = String::from(tokens.next().unwrap_or(""));
        let mut r = TblRobot {
            name: String::new(),
            pof,
            score_value: 1000,
            mass: 4.0,
            drag: 0.5,
            exp1_vclip: -1,
            exp1_sound: -1,
            exp2_vclip: -1,
            exp2_sound: -1,
            lighting: 0.5,
            weapon_type: 0,
            strength: 10.0,
            contains_id: 0,
            contains_count: 0,
            contains_prob: 0,
            contains_robots: false,
            cloak_type: 0,
            attack_type: 0,
            boss: 0,
            see_sound: 170,
            attack_sound: 171,
            claw_sound: 190,
            field_of_view: [0.0; 5],
            firing_wait: [1.0; 5],
            rapidfire_count: [1; 5],
            turn_time: [1.0; 5],
            fire_power: [1.0; 5],
            shield: [1.0; 5],
            max_speed: [10.0; 5],
            circle_distance: [10.0; 5],
            evade_speed: [0; 5],
        };
        for t in tokens {
            let Some((k, v)) = t.split_once('=') else { continue };
            let f = || v.parse::<f32>().unwrap_or(0.0);
            let i = || v.parse::<i32>().unwrap_or(0);
            match k {
                "name" => r.name = String::from(v.trim_matches('"')),
                "score_value" => r.score_value = i(),
                "mass" => r.mass = f(),
                "drag" => r.drag = f(),
                "exp1_vclip" => r.exp1_vclip = i() as i16,
                "exp1_sound" => r.exp1_sound = i() as i16,
                "exp2_vclip" => r.exp2_vclip = i() as i16,
                "exp2_sound" => r.exp2_sound = i() as i16,
                "lighting" => r.lighting = f(),
                "weapon_type" => r.weapon_type = i() as i16,
                "strength" => r.strength = i() as f32,
                "contains_id" => r.contains_id = i() as u8,
                "contains_count" => r.contains_count = i() as u8,
                "contains_prob" => r.contains_prob = i() as u8,
                "contains_type" => r.contains_robots = i() != 0,
                "cloak_type" => r.cloak_type = i() as u8,
                "attack_type" => r.attack_type = i() as u8,
                "boss" => r.boss = i() as u8,
                "see_sound" => r.see_sound = i() as u8,
                "attack_sound" => r.attack_sound = i() as u8,
                "claw_sound" => r.claw_sound = i() as u8,
                _ => {}
            }
        }
        out.push(Some(r));
    }
    out
}

/// The `$PLAYER_SHIP` line: its `model=` file (gun points come from the POF) and
/// `expl_vclip_num=`.
pub fn parse_player_ship(text: &[u8]) -> Option<(String, i32)> {
    let text = core::str::from_utf8(text).unwrap_or("");
    text.lines().find_map(|raw| {
        let body = raw.split(';').next().unwrap_or("").trim().trim_start_matches('@').trim();
        if body.split_whitespace().next() != Some("$PLAYER_SHIP") {
            return None;
        }
        let model = String::from(param(body, "model")?);
        let expl = param(body, "expl_vclip_num").and_then(|v| v.parse().ok()).unwrap_or(-1);
        Some((model, expl))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_weapons_and_robots() {
        let text = "$WEAPON picture=gauge06.bbm weapon_pof=laser1-1.pof weapon_pof_inner=laser1-2.pof lw_ratio=9.8 simple_model=laser11s.pof \
            mass=0.5 strength=10 10 10 10 10 flash_vclip=11 speed=120 120 120 120 120 lighted=0 energy_usage=0.5 fire_wait=0.25 fire_count=1 lifetime=10.0\n\
            $WEAPON_UNUSED blob_bmp=blob04.bbm\n@$WEAPON picture=gauge09.bbm weapon_vclip=54\n\
            $WEAPON picture=gauge11.bbm weapon_pof=cmissile.pof lw_ratio=10.0 strength=30 30 30 30 30 speed=90 90 90 90 90 matter=0 rbot044.bbm glow04.bbm \
            lightcast=4.0 lifetime=10.0 damage_radius=30.0 destroyable=0 fire_count=1 ammo_usage=1.0 homing=1\n\
            $WEAPON picture=gauge08.bbm blob_bmp=sprdblob.bbm blob_size=0.5 strength=6 6 6 6 6 speed=130 130 130 130 130\n\
            $ROBOT robot09.pof name=\"mech\" score_value=500 mass=4.0 drag=0.033 exp1_vclip=2 exp1_sound=21 exp2_vclip=0 exp2_sound=20 lighting=0.6 \
            weapon_type=22 strength=100 rbot010.bbm contains_id=10 contains_count=3 contains_prob=16 simple_model=robot09s.pof rbot010.bbm see_sound=172\n\
            @$ROBOT robot22.pof name=\"test1\" strength=10\n\
            $ROBOT robot17.pof name=\"green\" contains_id=1 attack_type=1 contains_id=2 contains_type=1 claw_sound=190\n\
            $ROBOT_AI 0 40 70 135 135 179 7.0 5.0 3.0 1.0 0.6 1 1 2 3 4 0.8 0.7 0.6 0.5 0.4 1.0 1.0 1.0 1.0 1.0 1.0 1.0 1.0 1.0 1.0 10.0 15.0 20.0 25.0 30.0 30.0 30.0 30.0 30.0 30.0 0 0 1 1 3\n\
            @$ROBOT_AI 1 70 80 90 90 179 2.5 2.0 1.5 1.0 0.3 1 1 2 3 4 0.6 0.5 0.4 0.3 0.2 1.0 1.0 1.0 1.0 1.0 1.0 1.0 2.0 3.0 5.0 15.0 20.0 25.0 30.0 35.0 20.0 20.0 20.0 20.0 20.0 1 3 4 5 5\n\
            $PLAYER_SHIP mass=4.0 drag=0.033 model=pship1.pof glow04.bbm expl_vclip_num=58 simple_model=pship1s.pof\n";
        let w = parse_weapons(text.as_bytes());
        assert_eq!(w.len(), 5);
        let l = w[0].as_ref().unwrap();
        assert_eq!(l.render_type, 2);
        assert_eq!(l.model.as_ref().unwrap().variants, [("laser1-1.pof".into(), alloc::vec![]), ("laser11s.pof".into(), alloc::vec![])]);
        assert_eq!(l.pof_inner.as_deref(), Some("laser1-2.pof"));
        assert_eq!((l.strength, l.speed[4], l.energy_usage, l.fire_wait, l.lifetime), ([10.0; 5], 120.0, 0.5, 0.25, 10.0));
        assert!((l.lw_ratio - 9.8).abs() < 1e-5 && l.destroyable && !l.homing);
        assert!(w[1].is_none() && w[2].is_none());
        let c = w[3].as_ref().unwrap();
        assert_eq!(c.model.as_ref().unwrap().variants, [("cmissile.pof".into(), alloc::vec![TblBitmap::Bitmap("rbot044".into()), TblBitmap::Bitmap("glow04".into())])]);
        assert!((c.damage_radius - 30.0).abs() < 1e-5 && !c.destroyable && c.homing && c.ammo_usage == 1);
        let s = w[4].as_ref().unwrap();
        assert_eq!((s.render_type, s.bitmap.as_deref(), s.blob_size), (1, Some("sprdblob"), 0.5));
        let r = parse_robots(text.as_bytes());
        assert_eq!(r.len(), 3);
        let m = r[0].as_ref().unwrap();
        assert_eq!((m.name.as_str(), m.pof.as_str(), m.score_value, m.weapon_type, m.strength, m.exp2_sound), ("mech", "robot09.pof", 500, 22, 100.0, 20));
        assert_eq!((m.contains_id, m.contains_count, m.contains_prob, m.contains_robots, m.see_sound), (10, 3, 16, false, 172));
        assert_eq!(m.field_of_view, [40.0, 70.0, 135.0, 135.0, 179.0]);
        assert_eq!(m.firing_wait, [7.0, 5.0, 3.0, 1.0, 0.6]);
        assert_eq!(m.rapidfire_count, [1, 1, 2, 3, 4]);
        assert_eq!(m.turn_time, [0.8, 0.7, 0.6, 0.5, 0.4]);
        assert_eq!(m.max_speed, [10.0, 15.0, 20.0, 25.0, 30.0]);
        assert_eq!(m.circle_distance, [30.0; 5]);
        assert_eq!(m.evade_speed, [0, 0, 1, 1, 3]);
        assert!(r[1].is_none());
        let g = r[2].as_ref().unwrap();
        assert_eq!((g.contains_id, g.contains_robots, g.attack_type, g.firing_wait[0]), (2, true, 1, 1.0));
        assert_eq!(parse_player_ship(text.as_bytes()), Some(("pship1.pof".into(), 58)));
    }

    #[test]
    fn player_ship_model_and_textures() {
        // The shareware bitmaps.tbl line, as decoded.
        let text = "$PLAYER_SHIP mass=4.0 drag=0.033 max_thrust=7.8 wiggle=0.5 max_rotthrust=0.14 model=pship1.pof glow04.bbm ship1-1.bbm ship1-2.bbm dying_pof=pship1b.pof expl_vclip_num=58 simple_model=pship1s.pof glow04.bbm ship1-1.bbm multi_textures ship2-4.bbm ship2-5.bbm\n";
        let m = parse_objects(text.as_bytes()).player_ship.unwrap();
        assert_eq!(m.variants.len(), 2);
        assert_eq!(m.variants[0].0, "pship1.pof");
        assert_eq!(m.variants[0].1, [TblBitmap::Bitmap("glow04".into()), TblBitmap::Bitmap("ship1-1".into()), TblBitmap::Bitmap("ship1-2".into())]);
        assert_eq!(m.variants[1].0, "pship1s.pof");
        assert_eq!(m.variants[1].1.len(), 2);
    }

    #[test]
    fn parses_hud_tables() {
        let text = "$COCKPIT
cockpit.bbm
rearview.bbm
$GAUGES abm_flag=1
gauge01.abm
gauge05.bbm abm_flag=1
targ03.abm
\n            $WEAPON picture=gauge06.bbm weapon_pof=l.pof
$WEAPON mass=1
$WEAPON_UNUSED blob_bmp=b.bbm
@$WEAPON picture=gauge09.bbm
$TEXTURES
rock.bbm
";
        let h = parse_hud(text.as_bytes());
        assert_eq!(h.cockpit, ["cockpit", "rearview"]);
        assert_eq!(h.gauges, [("gauge01".into(), true), ("gauge05".into(), false), ("targ03".into(), true)]);
        assert_eq!(h.weapon_pictures, [Some("gauge06".into()), None, None, Some("gauge09".into())]);
    }

    #[test]
    fn parses_object_tables() {
        let text = "$ROBOT r9.pof name=\"mech\" a.bbm %31 c.bbm lighting=0.6 simple_model=r9s.pof a.bbm\n\
            @$ROBOT r22.pof x.bbm\n$OBJECT reactor.pof type=controlcen %50 rmap03.bbm dead_pof=r2.pof z.bbm\n\
            $POWERUP name=\"Life\" vclip_num=36 size=2.5\n$POWERUP name=\"Energy\" vclip_num=18\n\
            $POWERUP_UNUSED name=\"R_Pill\" vclip_num=27\n$VCLIP clip_num=33 time=1.5\nhostage.abm\n\
            @$VCLIP clip_num=40 time=1\n@fusion.abm\n$ECLIP clip_num=31 obj_eclip=1\neye01.abm lighting=2.0\n";
        let o = parse_objects(text.as_bytes());
        let b = |s: &str| TblBitmap::Bitmap(s.into());
        let r0 = o.robots[0].as_ref().unwrap();
        assert_eq!(r0.variants[0], ("r9.pof".into(), alloc::vec![b("a"), TblBitmap::ObjEclip(31), b("c")]));
        assert_eq!(r0.variants[1], ("r9s.pof".into(), alloc::vec![b("a")]));
        assert_eq!(o.robots[1], None);
        assert_eq!(o.reactor.as_ref().unwrap().variants, [("reactor.pof".into(), alloc::vec![TblBitmap::ObjEclip(50), b("rmap03")])]);
        assert_eq!(o.reactor_dead.as_ref().unwrap().variants, [("r2.pof".into(), alloc::vec![b("z")])]);
        assert_eq!(o.powerups, [(36, 2.5), (18, 3.0), (27, 0.0)]);
        assert_eq!((o.vclip(33), o.vclip(40), o.obj_eclip(31)), (Some("hostage"), None, Some("eye01")));
    }

    #[test]
    fn decodes_and_numbers() {
        let text = b"$ROBOT x.pof\n$TEXTURES\nrock001.bbm\n@rock002.bbm lighting=0.5\n!METALS_FLAG\nmetl01.bbm ; comment\n\
            $EFFECTS\n$ECLIP clip_num=0 abm_flag=1\narw01.abm\n@$ECLIP clip_num=5 dest_bm=blown06.bbm\n@mntr04.abm\n\
            $ECLIP clip_num=6 dest_bm=blown06.bbm sound_num=20\nmntr05.abm\n\
            $ECLIP clip_num=31 obj_eclip=1\nexp.abm\n$WALL_ANIMS\n@$WCLIP clip_num=0\n@wall01.abm\n$WCLIP clip_num=1\ndoor01.abm superx=254\n";
        let enc: Vec<u8> = text.iter().map(|&b| if b == b'\n' { b } else { b.rotate_right(2) ^ 0xE9 }).collect();
        let dec = decode_bitmaps_bin(&enc);
        assert_eq!(&dec[..], &text[..]);
        assert_eq!(shareware_eclip_sounds(&enc), [(6, 20)], "mntr05 hums with sound 20");
        let ec = shareware_eclips(&enc);
        let m5 = ec.iter().find(|e| e.clip_num == 6).expect("clip 6");
        assert_eq!((m5.tmap, m5.dest_tmap, m5.sound, m5.name.as_str()), (6, Some(5), 20, "mntr05"), "mntr05 blows out into blown06 (tmap 5)");
        let m4 = ec.iter().find(|e| e.clip_num == 5).expect("clip 5");
        assert_eq!((m4.tmap, m4.dest_tmap, m4.sound), (4, Some(5), -1));
        assert_eq!(ec.iter().find(|e| e.clip_num == 0).unwrap().dest_tmap, None);
        let t = parse_textures(&dec, |n| if n == "door01" { 3 } else { 9 });
        let o = parse_objects(&dec);
        assert!(o.robots.len() == 1 && o.robots[0].as_ref().unwrap().variants[0].0 == "x.pof");
        assert_eq!(o.obj_eclip(31), Some("exp"));
        let b = |s: &str| TblTexture::Bitmap(s.into());
        let f = |s: &str, i| TblTexture::Frame(s.into(), i);
        assert_eq!(
            t,
            [
                b("rock001"),
                b("rock002"),
                b("metl01"),
                f("arw01", 0),
                f("mntr04", 0),
                b("blown06"),
                f("mntr05", 0),
                f("wall01", 0),
                f("door01", 0),
                f("door01", 1),
                f("door01", 2)
            ]
        );
    }

    #[test]
    fn parses_tmap_damage_and_volatile() {
        // Shareware's lava (misc11, eclip 10), a plain texture carrying the tokens, and
        // an object clip whose `lighting=` lands on the last texture, as in bmread.c.
        let text = "$TEXTURES
rock001.bbm
lava01.bbm lighting=0.5 damage=2.5 volatile
            $ECLIP clip_num=10 time=0.75 abm_flag=1
misc11.abm lighting=0.8 damage=10 volatile
            $ECLIP clip_num=34 time=0.01 abm_flag=1 obj_eclip=1 vlighting=-1
flare.abm lighting=1.0
            $TEXTURES
rock002.bbm
";
        let i = parse_tmap_info(text.as_bytes(), |_| 4);
        assert_eq!(i.len(), 4);
        assert_eq!(i[0], TblTmapInfo::default());
        assert_eq!(i[1], TblTmapInfo { lighting: 0.5, damage: 2.5, flags: TMI_VOLATILE });
        assert_eq!(i[2], TblTmapInfo { lighting: 1.0, damage: 10.0, flags: TMI_VOLATILE });
        assert_eq!(i[3], TblTmapInfo::default());
    }
}
