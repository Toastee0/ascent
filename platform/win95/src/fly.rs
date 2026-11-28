//! `ASCENT95.EXE /fly [level]`: fullscreen Descent level flythrough through Direct3D (DX5).
//!
//! Loads `DESCENT.HOG` / `DESCENT.PIG` from the EXE's folder (registered or shareware),
//! starts at the level's player start, and free-flies with Descent-style controls. The
//! level is drawn by `ascent-render` (portal visibility, exact clipping, painter's
//! order) as gouraud-lit, perspective-textured D3DTLVERTEX triangles. Textures live in
//! a fixed pool of 64x64 16-bit D3D textures with LRU eviction (the NV1 has 2 MB).
//!
//! Options (after /fly): `N` or `/level:N`  start level (1-based, in HOG order sorted by number)
//!                       `/secs:N`          automated: fly a scripted path for N s, then exit
//!                                          (30 s + N watchdog, RESULT.TXT, FLYSTART/FLYEND.BMP)
//!                       `/cycle:S`         automated: next level every S seconds
//!                       `/dev:hal|rgb|mmx|ramp`, `/res:WxH`, `/bpp:32`, `/z`, `/linear`
//!                       `/texcap:N`        at most N resident textures (default 256)
//!                       `/autopilot`       scripted path without a time limit (Esc quits)
//!
//! Per frame nothing is allocated: the renderer, render list, texture residency table,
//! vertex staging and the fps text all reuse their buffers.

use crate::dx::*;
use crate::gfx_d3d::*;
use crate::win32::*;
use crate::{exe_dir, path_in};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use ascent_formats::gamedata::GameData;
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::palette::{Palette, TRANSPARENT};
use ascent_formats::pig::Pig;
use ascent_render::geom::MineGeom;
use ascent_render::model::ModelSet;
use ascent_render::objects::{level_objects, shareware_objects, ObjectList, ObjectTables};
use ascent_render::math::{vec3, Mat3, Vec3};
use ascent_render::texture::{Texture8, TextureBuilder, TEX_SIZE};
use ascent_render::{Camera, FaceKind, RenderList, Renderer, Scene, ScreenVertex, TexKey, Viewport};
use core::ffi::c_void;
use core::fmt::Write;
use core::ptr::{null, null_mut};

// ------------------------------------------------------------------ window / input state

pub(crate) static mut QUIT: bool = false;
pub(crate) static mut ACTIVE: bool = true;
pub(crate) static mut LEVEL_STEP: i32 = 0;
pub(crate) static mut SHOT_REQ: bool = false;
/// F3 presses since the game loop last looked (cockpit on/off, `/play`).
pub(crate) static mut HUD_TOGGLE: u32 = 0;
/// Every key press, auto-repeats too (Descent's `key_inkey` buffer, for the typed
/// cheats): a letter or top-row digit as its VK code, 0 for any other key or one held
/// with Shift, Ctrl or Alt (`KEY_SHIFTED`...), with the `qpc` time. A ring; `TYPED_N`
/// counts presses ever made.
const TYPED_LEN: usize = 32;
static mut TYPED: [(u8, i64); TYPED_LEN] = [(0, 0); TYPED_LEN];
static mut TYPED_N: usize = 0;
static mut TYPED_READ: usize = 0;
/// Every key press with Shift held or not, auto-repeats too, for the multiplayer chat
/// line (`take_keys`). A ring like `TYPED`.
const KEYS_LEN: usize = 64;
static mut KEYS: [(u8, bool); KEYS_LEN] = [(0, false); KEYS_LEN];
static mut KEYS_N: usize = 0;
static mut KEYS_READ: usize = 0;
pub(crate) static mut EMERGENCY_DD: *mut IDirectDraw2 = null_mut();
pub(crate) static mut EMERGENCY_HWND: HWND = null_mut();

const VK_PRIOR: usize = 0x21;
const VK_NEXT: usize = 0x22;
const VK_F3: usize = 0x72;
const VK_F12: usize = 0x7B;

pub(crate) unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            // PgUp/PgDn only as the real keys (extended bit 24), not keypad 9/3 with NumLock off.
            let ext = (l >> 24) & 1 != 0;
            let first = (l >> 30) & 1 == 0; // not auto-repeat
            let plain = msg == WM_KEYDOWN && !(key(0x10) || key(0x11) || key(0x12));
            let c = if plain && matches!(w, 0x30..=0x39 | 0x41..=0x5A) { w as u8 } else { 0 };
            TYPED[TYPED_N % TYPED_LEN] = (c, qpc());
            TYPED_N = TYPED_N.wrapping_add(1);
            if msg == WM_KEYDOWN && w < 0x100 {
                KEYS[KEYS_N % KEYS_LEN] = (w as u8, key(0x10));
                KEYS_N = KEYS_N.wrapping_add(1);
            }
            match w {
                VK_ESCAPE => QUIT = true,
                VK_PRIOR if ext && first => LEVEL_STEP -= 1,
                VK_NEXT if ext && first => LEVEL_STEP += 1,
                VK_F3 if first => HUD_TOGGLE = HUD_TOGGLE.wrapping_add(1),
                VK_F12 if first => SHOT_REQ = true,
                _ => {}
            }
            0
        }
        WM_ACTIVATEAPP => {
            ACTIVE = w != 0;
            0
        }
        WM_SETCURSOR => {
            SetCursor(null_mut());
            1
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = core::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DESTROY => {
            QUIT = true;
            0
        }
        _ => DefWindowProcA(hwnd, msg, w, l),
    }
}

pub(crate) fn emergency_restore() {
    unsafe {
        let dd = EMERGENCY_DD;
        if !dd.is_null() {
            com!(dd, RestoreDisplayMode());
            com!(dd, SetCooperativeLevel(EMERGENCY_HWND, DDSCL_NORMAL));
            crate::rt::log_str("panic cleanup: RestoreDisplayMode + SetCooperativeLevel(NORMAL) called");
        }
    }
}

/// The key presses (see `TYPED`) made after `since` (`qpc` time) and not taken
/// before, oldest first, into `out` (cleared). Presses made while a menu was up are
/// older than the game loop's frame start, so they are dropped.
pub(crate) fn take_typed(since: i64, out: &mut Vec<u8>) {
    out.clear();
    unsafe {
        let n = TYPED_N;
        let from = TYPED_READ.max(n.saturating_sub(TYPED_LEN));
        for i in from..n {
            let (c, t) = TYPED[i % TYPED_LEN];
            if t >= since {
                out.push(c);
            }
        }
        TYPED_READ = n;
    }
}

/// The key presses (`(vk, shift)`) since the last call, oldest first, into `out`
/// (cleared).
pub(crate) fn take_keys(out: &mut Vec<(u8, bool)>) {
    out.clear();
    unsafe {
        let n = KEYS_N;
        for i in KEYS_READ.max(n.saturating_sub(KEYS_LEN))..n {
            out.push(KEYS[i % KEYS_LEN]);
        }
        KEYS_READ = n;
    }
}

pub(crate) fn key(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

/// The mouse as a flight control: the cursor (hidden) is parked at the screen centre and
/// its movement each frame is the delta, as Descent's `mouse_get_delta`. Buttons come from
/// `GetAsyncKeyState` like the keys (VK_LBUTTON 1, VK_RBUTTON 2, VK_MBUTTON 4).
pub(crate) struct Mouse {
    cx: i32,
    cy: i32,
    last: i64,
    /// Counts moved since the previous `poll`.
    pub dx: i32,
    pub dy: i32,
}

impl Mouse {
    pub fn new() -> Mouse {
        let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2) };
        unsafe { SetCursorPos(cx, cy) };
        Mouse { cx, cy, last: qpc(), dx: 0, dy: 0 }
    }

    /// Reads and re-centres. A gap since the last poll (a menu was up, the window was
    /// inactive) throws that frame's movement away rather than jerking the ship.
    pub fn poll(&mut self, freq: i64) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut p);
            SetCursorPos(self.cx, self.cy);
        }
        let now = qpc();
        let stale = now - self.last > freq / 4;
        self.last = now;
        self.dx = if stale { 0 } else { p.x - self.cx };
        self.dy = if stale { 0 } else { p.y - self.cy };
    }

    /// Button `n` (0 left, 1 right, 2 middle) is down.
    pub fn button(n: usize) -> bool {
        key([1, 2, 4][n.min(2)])
    }
}

// ------------------------------------------------------------------ options

struct Opts {
    level: usize,
    secs: Option<u32>,
    cycle: Option<u32>,
    autopilot: bool,
    force: Option<DevKind>,
    res: Option<(u32, u32)>,
    bpps: Vec<u32>,
    want_z: bool,
    bilinear: bool,
    texcap: usize,
    nokey: bool,
    key: bool,
    alpha: bool,
    shotevery: u32,
    still: bool,
    bgdebug: bool,
    dumpframe: u32,
    startat: f32,
    mergefaces: bool,
    /// `/data:PATH`: game data folder (with trailing backslash).
    data: Option<Vec<u8>>,
    /// `/cam:seg,px,py,pz,rx,ry,rz,ux,uy,uz,fx,fy,fz`: start at a logged camera.
    cam: Option<(usize, [f32; 12])>,
    /// `/nearonly`: draw whole quads (clip at the near plane only).
    nearonly: bool,
    /// `/perface`: one DrawPrimitive per face (default batches same-texture faces).
    perface: bool,
    /// `/noobjects`: don't draw robots, powerups etc.
    noobjects: bool,
}

/// The command line after argv[0].
pub fn args_of(cmdline: &[u8]) -> &[u8] {
    if cmdline.first() == Some(&b'"') {
        match cmdline[1..].iter().position(|&c| c == b'"') {
            Some(i) => &cmdline[i + 2..],
            None => &[],
        }
    } else {
        match cmdline.iter().position(|&c| c == b' ' || c == b'\t') {
            Some(i) => &cmdline[i..],
            None => &[],
        }
    }
}

fn parse_opts(cmdline: &[u8]) -> Opts {
    let mut o = Opts {
        level: 1,
        secs: None,
        cycle: None,
        autopilot: false,
        force: None,
        res: None,
        bpps: vec![16, 32],
        want_z: false,
        bilinear: false,
        texcap: 256,
        nokey: false,
        key: false,
        alpha: false,
        shotevery: 0,
        still: false,
        bgdebug: false,
        dumpframe: u32::MAX,
        startat: 0.0,
        mergefaces: false,
        data: None,
        cam: None,
        nearonly: false,
        perface: false,
        noobjects: false,
    };
    let s = core::str::from_utf8(args_of(cmdline)).unwrap_or("");
    for t in s.split(|c| c == ' ' || c == '\t').filter(|t| !t.is_empty()) {
        let t = t.to_ascii_lowercase();
        let bare = !(t.starts_with('/') || t.starts_with('-'));
        let t = t.trim_start_matches(|c| c == '/' || c == '-');
        if bare {
            if let Ok(n) = t.parse::<usize>() {
                o.level = n.max(1);
            }
        } else if let Some(n) = t.strip_prefix("level:") {
            o.level = n.parse::<usize>().unwrap_or(1).max(1);
        } else if let Some(n) = t.strip_prefix("secs:") {
            o.secs = Some(n.parse::<u32>().unwrap_or(10).clamp(1, 3600));
        } else if let Some(n) = t.strip_prefix("cycle:") {
            o.cycle = Some(n.parse::<u32>().unwrap_or(5).max(1));
        } else if let Some(n) = t.strip_prefix("texcap:") {
            o.texcap = n.parse::<usize>().unwrap_or(256).clamp(1, 4096);
        } else if let Some(d) = t.strip_prefix("dev:") {
            o.force = match d {
                "hal" => Some(DevKind::Hal),
                "rgb" => Some(DevKind::Rgb),
                "mmx" => Some(DevKind::Mmx),
                "ramp" => Some(DevKind::Ramp),
                _ => None,
            };
        } else if let Some(r) = t.strip_prefix("res:") {
            let mut it = r.split('x');
            if let (Some(Ok(w)), Some(Ok(h))) = (it.next().map(|x| x.parse::<u32>()), it.next().map(|x| x.parse::<u32>())) {
                o.res = Some((w, h));
            }
        } else if t == "bpp:32" {
            o.bpps = vec![32];
        } else if t == "z" {
            o.want_z = true;
        } else if t == "linear" {
            o.bilinear = true;
        } else if t == "alpha" {
            o.alpha = true;
        } else if let Some(n) = t.strip_prefix("shotevery:") {
            o.shotevery = n.parse::<u32>().unwrap_or(0);
        } else if let Some(n) = t.strip_prefix("dumpframe:") {
            o.dumpframe = n.parse::<u32>().unwrap_or(u32::MAX);
        } else if let Some(n) = t.strip_prefix("startat:") {
            o.startat = n.parse::<f32>().unwrap_or(0.0);
        } else if let Some(c) = t.strip_prefix("cam:") {
            let mut it = c.split(',');
            let seg = it.next().and_then(|x| x.trim().parse::<usize>().ok());
            let v: Vec<f32> = it.filter_map(|x| x.trim().parse::<f32>().ok()).collect();
            if let (Some(seg), Ok(a)) = (seg, <[f32; 12]>::try_from(v.as_slice())) {
                o.cam = Some((seg, a));
            }
        } else if let Some(p) = t.strip_prefix("data:") {
            let mut v = p.as_bytes().to_vec();
            if !v.ends_with(b"\\") && !v.ends_with(b"/") {
                v.push(b'\\');
            }
            o.data = Some(v);
        } else if t == "nearonly" {
            o.nearonly = true;
        } else if t == "mergefaces" {
            o.mergefaces = true; // default now; kept for old command lines
        } else if t == "noobjects" {
            o.noobjects = true;
        } else if t == "perface" {
            o.perface = true;
        } else if let Some(k) = t.strip_prefix("subdiv:") {
            // SAFETY: set once before rendering starts.
            unsafe { SUBDIV_PX = k.parse::<f32>().unwrap_or(8.0).max(0.0) };
        } else if t == "bgdebug" {
            o.bgdebug = true;
        } else if t == "still" {
            o.still = true;
        } else if t == "key" {
            o.key = true;
        } else if t == "nokey" {
            o.nokey = true;
        } else if t == "autopilot" {
            o.autopilot = true;
        }
    }
    o
}

// ------------------------------------------------------------------ game data

/// Maps a whole file read-only. The view stays mapped for the life of the process, so
/// pages are read from disk on demand (no copy of the 7 MB HOG / 5 MB PIG in the heap).
pub(crate) fn map_file(path: &[u8]) -> Result<&'static [u8], u32> {
    unsafe {
        let h = CreateFileA(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, null_mut(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }
        let size = GetFileSize(h, null_mut());
        if size == 0 || size == u32::MAX {
            CloseHandle(h);
            return Err(0);
        }
        let m = CreateFileMappingA(h, null_mut(), PAGE_READONLY, 0, 0, null());
        if m.is_null() {
            let e = GetLastError();
            CloseHandle(h);
            return Err(e);
        }
        let p = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
        let e = GetLastError();
        // The view keeps the mapping and file alive.
        CloseHandle(m);
        CloseHandle(h);
        if p.is_null() {
            return Err(e);
        }
        Ok(core::slice::from_raw_parts(p as *const u8, size as usize))
    }
}

pub(crate) struct Data {
    pub(crate) hog: Hog<'static>,
    pub(crate) pig: Pig<'static>,
    /// The memory-mapped files themselves (the HAM block, sounds, the audio backend).
    pub(crate) hog_bytes: &'static [u8],
    pub(crate) pig_bytes: &'static [u8],
    pub(crate) pal: Palette,
    pub(crate) tmaps: Vec<u16>,
    pub(crate) levels: Vec<String>,
    pub(crate) shareware: bool,
    /// Animated wall textures: (tmap, game bitmap per frame, seconds per frame).
    pub(crate) anims: Vec<(u16, Vec<u16>, f32)>,
    /// Wall textures that hum: (tmap, Descent sound number), from the effect clips'
    /// `sound_num` (fans, lava, the reactor's monitors).
    pub(crate) eclip_sounds: Vec<(u16, i16)>,
    /// What animated wall textures show once the reactor is destroyed (`crit_clip`):
    /// like `anims`, (tmap, frames of the clip it switches to, seconds per frame).
    pub(crate) crit_anims: Vec<(u16, Vec<u16>, f32)>,
    /// The tmap effect clip 53 animates: the super boss's gate effect, which runs only
    /// while it is gating robots in (`stop_effect` / `restart_effect`).
    pub(crate) boss_gate_tex: Option<u16>,
    /// Robots, reactor, powerups, hostages: placement tables and polygon models.
    pub(crate) obj_tables: ObjectTables,
    pub(crate) models: ModelSet,
}

pub(crate) fn level_sort_key(name: &str) -> (u32, u32, String) {
    let n = name.to_ascii_lowercase();
    let stem = n.split('.').next().unwrap_or("");
    if let Some(r) = stem.strip_prefix("levels") {
        if let Ok(v) = r.parse::<u32>() {
            return (1, v, n.clone());
        }
    }
    if let Some(r) = stem.strip_prefix("level") {
        if let Ok(v) = r.parse::<u32>() {
            return (0, v, n.clone());
        }
    }
    (2, 0, n)
}

/// Which Descent a DESCENT.HOG or DESCENT.PIG comes from, by its contents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DataKind {
    Shareware,
    /// The 1.0 CD: registered levels, tables still in bitmaps.bin, PIG without a HAM.
    Registered10,
    /// 1.4/1.5 (patched CDs, GOG, Steam): the tables in the PIG's HAM.
    Registered,
}

impl DataKind {
    fn describe(self) -> &'static str {
        match self {
            DataKind::Shareware => "from the SHAREWARE",
            DataKind::Registered10 => "from the full game, version 1.0 (an unpatched CD)",
            DataKind::Registered => "from the full game, version 1.4 or 1.5",
        }
    }

    /// Shareware levels are .sdl; 1.0 still has bitmaps.bin, 1.4 on carry the HAM instead.
    fn of_hog(hog: &Hog) -> DataKind {
        let has = |ext: &str| hog.entries().iter().any(|e| e.name().to_ascii_lowercase().ends_with(ext));
        if has(".sdl") && !has(".rdl") {
            DataKind::Shareware
        } else if hog.get("bitmaps.bin").is_some() {
            DataKind::Registered10
        } else {
            DataKind::Registered
        }
    }

    /// With a HAM: 1.4/1.5. Without, by size: the shareware PIG has 1152 bitmaps, the
    /// 1.0 CD's 1607.
    fn of_pig(pig: &Pig) -> DataKind {
        if !pig.is_shareware() {
            DataKind::Registered
        } else if pig.bitmaps.len() < 1400 {
            DataKind::Shareware
        } else {
            DataKind::Registered10
        }
    }
}

pub(crate) fn load_data(dir: &[u8]) -> Result<&'static Data, String> {
    let hog_bytes = map_file(&path_in(dir, "DESCENT.HOG")).map_err(|e| alloc::format!("DESCENT.HOG: cannot open (error {})", e))?;
    let pig_bytes = map_file(&path_in(dir, "DESCENT.PIG")).map_err(|e| alloc::format!("DESCENT.PIG: cannot open (error {})", e))?;
    log!("DESCENT.HOG {} bytes, DESCENT.PIG {} bytes (memory-mapped)", hog_bytes.len(), pig_bytes.len());
    let hog = Hog::parse(hog_bytes).map_err(|e| alloc::format!("DESCENT.HOG: {}", e))?;
    let pig = Pig::parse(pig_bytes).map_err(|e| alloc::format!("DESCENT.PIG: {}", e))?;
    // A pair copied by hand can be mixed (Carc dropped his CD's files into SHAREWARE\):
    // say so plainly instead of failing on a missing table or drawing wrong textures.
    let (hk, pk) = (DataKind::of_hog(&hog), DataKind::of_pig(&pig));
    let in_sw = dir.to_ascii_uppercase().ends_with(b"SHAREWARE\\");
    log!("  DESCENT.HOG is {}, DESCENT.PIG is {}{}", hk.describe(), pk.describe(),
        if in_sw && hk != DataKind::Shareware && hk == pk { " (found in SHAREWARE\\: fine, using it)" } else { "" });
    if hk != pk {
        return Err(alloc::format!(
            "DESCENT.HOG is {}, but DESCENT.PIG is {}.\n\nThe two files must come from the same copy of Descent: copy BOTH from your Descent folder (or CD) into the folder with ASCENT95.EXE.{}",
            hk.describe(), pk.describe(),
            if in_sw { "\n\n(These are in the SHAREWARE folder. To get the shareware back, unzip the test zip again.)" } else { "" }));
    }
    let pal = Palette::parse(hog.get("palette.256").ok_or_else(|| String::from("palette.256 missing from DESCENT.HOG"))?)
        .map_err(|e| alloc::format!("palette.256: {}", e))?;
    let shareware = pig.is_shareware();
    let mut boss_gate_tex = None;
    let eclip_sounds: Vec<(u16, i16)>;
    let crit_anims: Vec<(u16, Vec<u16>, f32)>;
    let (tmaps, anims, obj_tables, models): (Vec<u16>, Vec<(u16, Vec<u16>, f32)>, ObjectTables, ModelSet) = if shareware {
        let bin = hog.get("bitmaps.bin").ok_or_else(|| String::from("bitmaps.bin missing from shareware DESCENT.HOG"))?;
        let (t, m) = shareware_objects(bin, &hog, &pig);
        eclip_sounds = ascent_formats::tbl::shareware_eclip_sounds(bin);
        crit_anims = ascent_formats::tbl::shareware_crit_animations(bin, &pig);
        (ascent_formats::tbl::shareware_textures(bin, &pig), ascent_formats::tbl::shareware_animations(bin, &pig), t, m)
    } else {
        let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).map_err(|e| alloc::format!("HAM: {}", e))?;
        let anims = ham
            .eclips
            .iter()
            .filter(|e| e.changing_wall_texture >= 0 && !e.vc.frames.is_empty() && e.vc.frame_time > 0)
            .map(|e| (e.changing_wall_texture as u16, e.vc.frames.clone(), e.vc.frame_time as f32 / 65536.0))
            .collect();
        let (t, m) = (ObjectTables::from_ham(&ham), ModelSet::from_ham(&ham));
        boss_gate_tex = ham.eclips.get(usize::from(ascent_engine::robots::boss::BOSS_ECLIP_NUM)).filter(|e| e.changing_wall_texture >= 0).map(|e| e.changing_wall_texture as u16);
        eclip_sounds = ham
            .eclips
            .iter()
            .filter(|e| e.changing_wall_texture >= 0 && e.sound >= 0)
            .map(|e| (e.changing_wall_texture as u16, e.sound as i16))
            .collect();
        crit_anims = ham
            .eclips
            .iter()
            .filter(|e| e.changing_wall_texture >= 0 && e.crit_clip >= 0)
            .filter_map(|e| {
                let c = ham.eclips.get(e.crit_clip as usize)?;
                (!c.vc.frames.is_empty() && c.vc.frame_time > 0).then(|| (e.changing_wall_texture as u16, c.vc.frames.clone(), c.vc.frame_time as f32 / 65536.0))
            })
            .collect();
        (ham.textures, anims, t, m)
    };
    let mut levels: Vec<String> = hog
        .entries()
        .iter()
        .map(|e| String::from(e.name()))
        .filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".rdl") || n.ends_with(".sdl")
        })
        .collect();
    levels.sort_by_key(|n| level_sort_key(n));
    if levels.is_empty() {
        return Err(String::from("no levels (.rdl/.sdl) in DESCENT.HOG"));
    }
    log!("{} data: {} HOG entries, {} PIG bitmaps, {} tmaps, {} levels: {}", if shareware { "Shareware" } else { "Registered" },
        hog.entries().len(), pig.bitmaps.len(), tmaps.len(), levels.len(), levels.join(" "));
    log!("  {} animated wall textures ({} hum, {} change when the reactor dies); {} polygon models, {} robot types", anims.len(), eclip_sounds.len(), crit_anims.len(), models.models.len(), obj_tables.robot_models.len());
    Ok(Box::leak(Box::new(Data { hog, pig, hog_bytes, pig_bytes, pal, tmaps, levels, shareware, anims, eclip_sounds, crit_anims, boss_gate_tex, obj_tables, models })))
}

// ------------------------------------------------------------------ level state

pub(crate) const NONE: u16 = u16::MAX;

pub(crate) struct LevelState {
    pub(crate) index: usize,
    pub(crate) name: String,
    pub(crate) mine: MineGeom,
    /// Sorted unique texture keys of drawn sides; `tex8`, `slot_of` are parallel to it.
    pub(crate) keys: Vec<TexKey>,
    pub(crate) tex8: Vec<Option<Texture8>>,
    pub(crate) slot_of: Vec<u16>,
    pub(crate) start: Camera,
    pub(crate) start_seg: usize,
    /// Texture actually drawn for each key (`tex8` index): the key itself, or the current
    /// frame of its animation.
    pub(crate) draw_idx: Vec<usize>,
    /// Animated keys: (key index, `tex8` index of every frame, seconds per frame).
    /// (texture slot, frame slots, seconds per frame, the tmap).
    pub(crate) animated: Vec<(usize, Vec<usize>, f32, u16)>,
    /// Sides whose overlay texture hums (`set_sound_sources`): (segment, side, sound).
    pub(crate) hums: Vec<(u16, u8, i16)>,
    pub(crate) objects: ObjectList,
    /// Object textures (model bitmaps, sprites, flat colours), built on first use:
    /// key -> `tex8` index.
    pub(crate) obj_tex: alloc::collections::BTreeMap<TexKey, usize>,
}

impl LevelState {
    /// `tex8` index to draw a face with this key (walls: current animation frame;
    /// objects: built and appended the first time the key is seen).
    pub(crate) fn resolve(&mut self, data: &Data, k: TexKey) -> Option<usize> {
        if let Some(i) = self.key_index(k) {
            return Some(self.draw_idx[i]);
        }
        if let Some(&j) = self.obj_tex.get(&k) {
            return Some(j);
        }
        let t = TextureBuilder::new(&data.pig, &data.tmaps).build(k).ok();
        let j = self.tex8.len();
        self.tex8.push(t);
        self.slot_of.push(NONE);
        self.obj_tex.insert(k, j);
        Some(j)
    }
}

impl LevelState {
    pub(crate) fn key_index(&self, k: TexKey) -> Option<usize> {
        self.keys.binary_search(&k).ok()
    }
    pub(crate) fn see_through(&self, k: TexKey) -> bool {
        self.key_index(k).and_then(|i| self.tex8[i].as_ref()).is_some_and(|t| t.transparent)
    }
}

pub(crate) fn load_level(data: &'static Data, index: usize) -> Result<LevelState, String> {
    let name = data.levels[index].clone();
    let bytes = data.hog.get(&name).ok_or_else(|| alloc::format!("{} not in HOG", name))?;
    let level = Level::parse(bytes).map_err(|e| alloc::format!("{}: {}", name, e))?;
    let gd = match GameData::parse(bytes, level.gamedata_range.clone()) {
        Ok(g) => Some(g),
        Err(e) => {
            log!("  {}: game data: {} (walls and player start unknown)", name, e);
            None
        }
    };
    let mine = MineGeom::new(&level, gd.as_ref().map(|g| &g.walls[..]));
    let mut keys: Vec<TexKey> = mine.segs.iter().flat_map(|s| s.sides.iter().filter(|d| d.draw).map(|d| d.tex)).collect();
    keys.sort();
    keys.dedup();
    let builder = TextureBuilder::new(&data.pig, &data.tmaps);
    let tex8: Vec<Option<Texture8>> = keys.iter().map(|&k| builder.build(k).ok()).collect();
    let missing = tex8.iter().filter(|t| t.is_none()).count();
    let transparent = tex8.iter().filter(|t| t.as_ref().is_some_and(|t| t.transparent)).count();
    let (start, start_seg) = match gd.as_ref().and_then(|g| g.player) {
        Some(p) => (Camera { pos: Vec3::from_fix(p.pos), orient: Mat3::from_fix(p.orient) }, usize::try_from(p.segment).unwrap_or(0)),
        None => (
            Camera { pos: mine.segs[0].center, orient: Mat3::look_along(mine.side_center(0, 4) - mine.segs[0].center, vec3(0.0, 1.0, 0.0)) },
            0,
        ),
    };
    let start_seg = mine.find_segment(start.pos, Some(start_seg)).unwrap_or(start_seg.min(mine.segs.len().saturating_sub(1)));
    log!("Level {} ({}): {} segments, {} vertices, {} walls; {} unique textures ({} see-through, {} unresolved); start segment {}",
        index + 1, name, mine.segs.len(), mine.verts.len(), gd.as_ref().map_or(0, |g| g.walls.len()), keys.len(), transparent, missing, start_seg);
    // Animated walls: pre-build every frame once (appended to tex8), so animating is just
    // switching which texture a face draws with: no per-frame uploads (slow on the NV1 HAL).
    let mut tex8 = tex8;
    let anim_of = |tmap: u16| data.anims.iter().position(|a| a.0 == tmap);
    let mut animated = Vec::new();
    for (i, k) in keys.iter().enumerate() {
        // If both base and overlay animate (rare), the overlay drives the clip.
        let Some(a) = k.overlay().and_then(anim_of).or_else(|| anim_of(k.base())) else { continue };
        let (tmap, frames, ft) = &data.anims[a];
        let mut idx = Vec::with_capacity(frames.len());
        for &game in frames {
            if let Ok(t) = builder.build_with(*k, |m| (m == *tmap).then_some(game)) {
                idx.push(tex8.len());
                tex8.push(Some(t));
            }
        }
        if !idx.is_empty() {
            animated.push((i, idx, *ft, *tmap));
        }
    }
    let frame_textures: usize = animated.iter().map(|a| a.1.len()).sum();
    // Descent's `set_sound_sources`: every side whose overlay is a humming effect clip.
    let mut hums = Vec::new();
    for (s, seg) in level.segments.iter().enumerate() {
        for (d, side) in seg.sides.iter().enumerate() {
            let tmap2 = side.tmap2 & 0x3fff;
            if tmap2 != 0 {
                if let Some(&(_, snd)) = data.eclip_sounds.iter().find(|e| e.0 == tmap2) {
                    hums.push((s as u16, d as u8, snd));
                }
            }
        }
    }
    log!("  {} of the level's textures animate ({} frame textures); {} humming sides", animated.len(), frame_textures, hums.len());
    let slot_of = vec![NONE; tex8.len()];
    let draw_idx = (0..keys.len()).collect();
    let objects = match gd.as_ref() {
        Some(g) => {
            let (o, skipped) = level_objects(g, &data.obj_tables, &data.models, &data.pig, &mine);
            log!("  {} objects ({} unresolved)", o.len(), skipped.unresolved);
            ObjectList::new(&mine, o)
        }
        None => ObjectList::default(),
    };
    Ok(LevelState { index, name, mine, keys, tex8, slot_of, start, start_seg, draw_idx, animated, hums, objects, obj_tex: Default::default() })
}

/// Steps the level's animated wall textures (Descent's effect clips) to time `secs`.
/// Steps the animated textures to `secs`; `hold`: a tmap kept on its first frame (a
/// stopped effect clip).
/// The reactor is destroyed (`do_special_effects` with `Control_center_destroyed`):
/// every animated wall texture with a `crit_clip` shows that clip from now on. The
/// frames are built here, once; the level reload resets them.
pub(crate) fn switch_to_crit(lvl: &mut LevelState, data: &Data) -> usize {
    let builder = TextureBuilder::new(&data.pig, &data.tmaps);
    let mut switched = 0;
    for a in 0..lvl.animated.len() {
        let (i, tmap) = (lvl.animated[a].0, lvl.animated[a].3);
        let Some((_, frames, ft)) = data.crit_anims.iter().find(|c| c.0 == tmap) else { continue };
        let k = lvl.keys[i];
        let mut idx = Vec::with_capacity(frames.len());
        for &game in frames {
            if let Ok(t) = builder.build_with(k, |m| (m == tmap).then_some(game)) {
                idx.push(lvl.tex8.len());
                lvl.tex8.push(Some(t));
                lvl.slot_of.push(NONE);
            }
        }
        if !idx.is_empty() {
            lvl.animated[a].1 = idx;
            lvl.animated[a].2 = *ft;
            switched += 1;
        }
    }
    switched
}

pub(crate) fn animate(lvl: &mut LevelState, secs: f64, hold: Option<u16>) {
    for (i, frames, ft, tmap) in lvl.animated.iter() {
        let f = if hold == Some(*tmap) { 0 } else { (secs / f64::from(*ft)) as u64 % frames.len() as u64 };
        lvl.draw_idx[*i] = frames[f as usize];
    }
}

// ------------------------------------------------------------------ texture pool (LRU)

pub(crate) struct Slot {
    pub(crate) id: TexId,
    pub(crate) owner: u16,
    pub(crate) used: u32,
    /// The surface currently carries the source colour key.
    pub(crate) keyed: bool,
}

pub(crate) struct TexCache {
    pub(crate) slots: Vec<Slot>,
    pub(crate) cap: usize,
    /// No more slots can be created (cap reached or video memory full).
    pub(crate) full: bool,
    pub(crate) lut: [u16; 256],
    pub(crate) key: u16,
    pub(crate) use_key: bool,
    pub(crate) uploads: u32,
    pub(crate) evictions: u32,
    pub(crate) untextured: u32,
}

impl TexCache {
    pub(crate) fn new(be: &D3dBackend, pal: &Palette, cap: usize, use_key: bool) -> TexCache {
        let pf = be.tex_format.map(|f| f.pf).unwrap_or_default();
        // Key: black with the alpha bit clear. Opaque texels equal to it in RGB are nudged
        // one blue step. Black rather than magenta so that a HAL that advertises colour keying
        // but ignores it (seen on the NV1 HAL in our emulator) shows holes as dark, not pink.
        let key = pack(&pf, 0, 0, 0, 0) as u16;
        let rgb_mask = (pf.r_mask | pf.g_mask | pf.b_mask) as u16;
        let mut lut = [0u16; 256];
        for i in 0..256 {
            let [r, g, b] = pal.rgb8(i as u8);
            let mut v = pack(&pf, r, g, b, 0xFF) as u16;
            if v & rgb_mask == key & rgb_mask {
                v ^= pf.b_mask as u16 & (pf.b_mask as u16).wrapping_neg(); // flip the lowest blue bit
            }
            lut[i] = v;
        }
        lut[TRANSPARENT as usize] = key;
        // 8-bit palettized textures (DirectX's MMX rasterizer): Descent's indices go up as
        // they are, with the game palette attached; the transparent index is the key.
        let key = if be.tex_format.is_some_and(|f| f.pal8()) { TRANSPARENT as u16 } else { key };
        TexCache { slots: Vec::with_capacity(cap.min(1024)), cap, full: false, lut, key, use_key, uploads: 0, evictions: 0, untextured: 0 }
    }

    /// Creates the texture palette when the device only takes 8-bit palettized textures.
    pub(crate) fn init_palette(be: &mut D3dBackend, pal: &Palette) {
        if be.tex_format.is_some_and(|f| f.pal8()) {
            let rgb: [[u8; 3]; 256] = core::array::from_fn(|i| pal.rgb8(i as u8));
            be.set_texture_palette(&rgb);
            log!("  textures: 8-bit palettized with the game palette (index {} transparent)", TRANSPARENT);
        }
    }

    pub(crate) fn fill(&mut self, be: &mut D3dBackend, slot: usize, t: &Texture8) -> Result<(), HRESULT> {
        // Only textures with holes carry the colour key: NVIDIA's NV1 HAL draws any keyed
        // texture with an unlit quad class (no beta lighting), so keying opaque walls
        // would make them full bright. Slots are reused, so set or clear it each time.
        if self.use_key && self.slots[slot].keyed != t.transparent {
            let key = t.transparent.then_some(self.key as u32);
            be.set_texture_color_key(self.slots[slot].id, key);
            self.slots[slot].keyed = t.transparent;
        }
        let lut = &self.lut;
        let r = if be.tex_format.is_some_and(|f| f.pal8()) {
            be.fill_texture8(self.slots[slot].id, |y, row| {
                row.copy_from_slice(&t.pixels[y * TEX_SIZE..(y + 1) * TEX_SIZE]);
            })
        } else {
            be.fill_texture16(self.slots[slot].id, |y, row| {
                let src = &t.pixels[y * TEX_SIZE..(y + 1) * TEX_SIZE];
                for (d, &c) in row.iter_mut().zip(src) {
                    *d = lut[c as usize];
                }
            })
        };
        if r.is_ok() {
            self.uploads += 1;
        }
        r
    }

    /// Forgets every resident texture (new level).
    pub(crate) fn reset(&mut self) {
        for s in self.slots.iter_mut() {
            s.owner = NONE;
            s.used = 0;
        }
    }

    /// Makes level texture `idx` resident and returns its D3D texture. Never evicts a
    /// texture used in frame `frame` (the GPU may still be drawing with it).
    pub(crate) fn ensure(&mut self, be: &mut D3dBackend, lvl: &mut LevelState, idx: usize, frame: u32) -> Option<TexId> {
        let s = lvl.slot_of[idx];
        if s != NONE {
            let sl = &mut self.slots[s as usize];
            sl.used = frame;
            return Some(sl.id);
        }
        let t = lvl.tex8[idx].as_ref()?;
        // a free slot, a new one, or the least recently used one
        let mut slot = self.slots.iter().position(|s| s.owner == NONE);
        if slot.is_none() && !self.full && self.slots.len() < self.cap {
            match be.create_texture_quiet(TEX_SIZE as u32, TEX_SIZE as u32) {
                Ok(id) => {
                    self.slots.push(Slot { id, owner: NONE, used: 0, keyed: false });
                    let n = self.slots.len() - 1;
                    if let Err(hr) = self.fill(be, n, t) {
                        // ALLOCONLOAD: video memory is full now.
                        log!("  texture pool: slot {} Load failed {}; capping the pool at {} textures", n, Hr(hr), n);
                        be.destroy_texture(id);
                        self.slots.pop();
                        self.full = true;
                    } else {
                        self.slots[n].owner = idx as u16;
                        self.slots[n].used = frame;
                        lvl.slot_of[idx] = n as u16;
                        return Some(id);
                    }
                }
                Err(hr) => {
                    log!("  texture pool: CreateSurface failed {} at {} textures; pool capped", Hr(hr), self.slots.len());
                    self.full = true;
                }
            }
        }
        if slot.is_none() {
            let mut best: Option<(usize, u32)> = None;
            for (i, s) in self.slots.iter().enumerate() {
                if s.used != frame && best.map_or(true, |b| s.used < b.1) {
                    best = Some((i, s.used));
                }
            }
            let (i, _) = best?;
            let old = self.slots[i].owner;
            if old != NONE && (old as usize) < lvl.slot_of.len() {
                lvl.slot_of[old as usize] = NONE;
            }
            self.slots[i].owner = NONE;
            self.evictions += 1;
            slot = Some(i);
        }
        let i = slot?;
        if self.fill(be, i, t).is_err() {
            return None;
        }
        self.slots[i].owner = idx as u16;
        self.slots[i].used = frame;
        lvl.slot_of[idx] = i as u16;
        Some(self.slots[i].id)
    }

    /// Refills every resident texture (after lost surfaces).
    pub(crate) fn refill_all(&mut self, be: &mut D3dBackend, lvl: &LevelState) {
        for i in 0..self.slots.len() {
            let o = self.slots[i].owner;
            if o != NONE {
                if let Some(t) = lvl.tex8.get(o as usize).and_then(|t| t.as_ref()) {
                    let _ = self.fill(be, i, t);
                }
            }
        }
    }

    /// Gives the video memory of the least recently used texture back (for the HUD's
    /// tiles when a Load fails): the slot is destroyed and the pool stops growing. Never
    /// one used in this frame or the one before (the GPU may still be drawing with it).
    pub(crate) fn release_lru(&mut self, be: &mut D3dBackend, lvl: &mut LevelState, frame: u32) -> bool {
        // A free slot first, else the oldest.
        let best = self.slots.iter().enumerate()
            .filter(|(_, s)| s.owner == NONE || (s.used != frame && s.used.wrapping_add(1) != frame))
            .min_by_key(|(_, s)| (s.owner != NONE, s.used));
        let Some((i, _)) = best else { return false };
        let old = self.slots[i].owner;
        if old != NONE && (old as usize) < lvl.slot_of.len() {
            lvl.slot_of[old as usize] = NONE;
        }
        be.destroy_texture(self.slots[i].id);
        self.slots.swap_remove(i);
        if let Some(moved) = self.slots.get(i).map(|s| s.owner).filter(|&o| o != NONE && (o as usize) < lvl.slot_of.len()) {
            lvl.slot_of[moved as usize] = i as u16;
        }
        self.full = true;
        self.evictions += 1;
        true
    }

    pub(crate) fn resident(&self) -> usize {
        self.slots.iter().filter(|s| s.owner != NONE).count()
    }
}

// ------------------------------------------------------------------ math helpers

fn x87_sincos(x: f32) -> (f32, f32) {
    let mut s = x as f64;
    let mut c = x as f64;
    unsafe {
        core::arch::asm!("fld qword ptr [{p}]", "fsin", "fstp qword ptr [{p}]", p = in(reg) &mut s as *mut f64);
        core::arch::asm!("fld qword ptr [{p}]", "fcos", "fstp qword ptr [{p}]", p = in(reg) &mut c as *mut f64);
    }
    (s as f32, c as f32)
}

/// Rotates the frame: pitch (nose down for a > 0), yaw (right), bank (right wing down).
fn rotate(m: &Mat3, pitch: f32, yaw: f32, bank: f32) -> Mat3 {
    let (mut r, mut u, mut f) = (m.r, m.u, m.f);
    if pitch != 0.0 {
        let (s, c) = x87_sincos(pitch);
        let nf = f * c - u * s;
        u = u * c + f * s;
        f = nf;
    }
    if yaw != 0.0 {
        let (s, c) = x87_sincos(yaw);
        let nf = f * c + r * s;
        r = r * c - f * s;
        f = nf;
    }
    if bank != 0.0 {
        let (s, c) = x87_sincos(bank);
        let nr = r * c - u * s;
        u = u * c + r * s;
        r = nr;
    }
    let _ = r;
    Mat3::look_along(f, u)
}

fn passable(mine: &MineGeom, seg: usize, side: usize) -> Option<usize> {
    let s = &mine.segs[seg].sides[side];
    if s.draw {
        None
    } else {
        s.child.map(usize::from)
    }
}

/// Distance of `p` inside a side's plane(s) (positive = inside the segment).
fn side_dist(mine: &MineGeom, seg: usize, side: usize, p: Vec3) -> f32 {
    let s = &mine.segs[seg].sides[side];
    let pts = mine.side_points(seg, side);
    let tris = s.split.triangles();
    let d0 = s.normals[0].dot(p - pts[tris[0][0]]);
    let d1 = s.normals[1].dot(p - pts[tris[1][0]]);
    if d0 < d1 { d0 } else { d1 }
}

/// Segment holding `p` if it is `seg` or a neighbour through an open side.
fn seg_of(mine: &MineGeom, seg: usize, p: Vec3) -> Option<usize> {
    if mine.contains(seg, p, 1e-3) {
        return Some(seg);
    }
    (0..6).filter_map(|side| passable(mine, seg, side)).find(|&c| mine.contains(c, p, 1e-3))
}

const SHIP_RADIUS: f32 = 1.5;

fn clear_of_walls(mine: &MineGeom, seg: usize, p: Vec3) -> bool {
    (0..6).all(|side| passable(mine, seg, side).is_some() || side_dist(mine, seg, side, p) >= SHIP_RADIUS)
}

/// Moves with collision: the ship stays in the mine, SHIP_RADIUS away from walls, and
/// slides along them (each world axis tried on its own when the full step is blocked).
fn try_move(mine: &MineGeom, seg: &mut usize, pos: &mut Vec3, delta: Vec3) {
    let len = delta.len();
    let steps = ((len / 2.0) as usize + 1).min(64);
    let d = delta.scale(1.0 / steps as f32);
    for _ in 0..steps {
        let mut moved = false;
        for cand in [d, vec3(d.x, 0.0, 0.0), vec3(0.0, d.y, 0.0), vec3(0.0, 0.0, d.z)] {
            if cand.len_sq() == 0.0 {
                continue;
            }
            let np = *pos + cand;
            if let Some(ns) = seg_of(mine, *seg, np) {
                if clear_of_walls(mine, ns, np) || !clear_of_walls(mine, *seg, *pos) {
                    *pos = np;
                    *seg = ns;
                    moved = true;
                    break;
                }
            }
        }
        if !moved {
            break;
        }
    }
}

// ------------------------------------------------------------------ scripted flight

struct Autopilot {
    pts: Vec<Vec3>,
    /// Cumulative distance at each point.
    dist: Vec<f32>,
    at: f32,
    end_seg: usize,
}

/// A depth-first tour of the segments reachable through open sides, starting with the
/// children most in line with `heading` and backtracking at dead ends. Each step goes
/// segment centre -> shared side centre -> next centre, straight lines that stay inside
/// the (convex) segments.
fn build_path(mine: &MineGeom, seg: usize, pos: Vec3, heading: Vec3, max_len: f32) -> Autopilot {
    let mut visited = vec![false; mine.segs.len()];
    let mut pts = vec![pos];
    let mut dist = vec![0.0f32];
    let mut total = 0.0f32;
    let push = |p: Vec3, pts: &mut Vec<Vec3>, dist: &mut Vec<f32>, total: &mut f32| {
        let step = (p - *pts.last().unwrap()).len();
        if step > 1e-3 {
            *total += step;
            pts.push(p);
            dist.push(*total);
        }
    };
    // stack of (segment, direction we were heading when we entered it)
    let mut stack: Vec<(usize, Vec3)> = vec![(seg, heading)];
    visited[seg] = true;
    let mut cur = seg;
    while total < max_len && pts.len() < 8000 {
        let Some(&(top, dir)) = stack.last() else { break };
        let here = mine.segs[top].center;
        let mut best: Option<(f32, usize, usize)> = None;
        for side in 0..6 {
            let Some(c) = passable(mine, top, side) else { continue };
            if visited[c] {
                continue;
            }
            let score = (mine.side_center(top, side) - here).normalized().dot(dir);
            if best.map_or(true, |b| score > b.0) {
                best = Some((score, side, c));
            }
        }
        match best {
            Some((_, side, c)) => {
                let sc = mine.side_center(top, side);
                push(sc, &mut pts, &mut dist, &mut total);
                push(mine.segs[c].center, &mut pts, &mut dist, &mut total);
                visited[c] = true;
                stack.push((c, (mine.segs[c].center - sc).normalized()));
                cur = c;
            }
            None => {
                // dead end: back to the parent through the side we came in by
                stack.pop();
                let Some(&(parent, _)) = stack.last() else { break };
                if let Some(side) = (0..6).find(|&sd| passable(mine, top, sd) == Some(parent)) {
                    push(mine.side_center(top, side), &mut pts, &mut dist, &mut total);
                }
                push(mine.segs[parent].center, &mut pts, &mut dist, &mut total);
                cur = parent;
            }
        }
    }
    Autopilot { pts, dist, at: 0.0, end_seg: cur }
}

impl Autopilot {
    fn total(&self) -> f32 {
        *self.dist.last().unwrap_or(&0.0)
    }
    fn point(&self, d: f32) -> Vec3 {
        if self.pts.len() < 2 {
            return self.pts[0];
        }
        let d = d.max(0.0).min(self.total());
        let i = match self.dist.binary_search_by(|x| x.partial_cmp(&d).unwrap_or(core::cmp::Ordering::Less)) {
            Ok(i) => i.min(self.pts.len() - 2),
            Err(i) => i.saturating_sub(1).min(self.pts.len() - 2),
        };
        let span = self.dist[i + 1] - self.dist[i];
        let t = if span > 1e-6 { (d - self.dist[i]) / span } else { 0.0 };
        self.pts[i].lerp(self.pts[i + 1], t)
    }
}

const AUTO_SPEED: f32 = 14.0;

// ------------------------------------------------------------------ joystick (winmm, run-time linked)

#[repr(C)]
#[derive(Default)]
pub(crate) struct JOYINFOEX {
    size: u32,
    flags: u32,
    x: u32,
    y: u32,
    z: u32,
    r: u32,
    u: u32,
    v: u32,
    buttons: u32,
    button_number: u32,
    pov: u32,
    reserved1: u32,
    reserved2: u32,
}
const _: () = assert!(core::mem::size_of::<JOYINFOEX>() == 52);
type FnJoyGetPosEx = unsafe extern "system" fn(u32, *mut JOYINFOEX) -> u32;
type FnJoyGetNumDevs = unsafe extern "system" fn() -> u32;

pub(crate) struct Joy {
    pub(crate) get: FnJoyGetPosEx,
    pub(crate) id: u32,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct JoyState {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) buttons: u32,
}

pub(crate) fn joy_open() -> Option<Joy> {
    unsafe {
        let h = LoadLibraryA(b"WINMM.DLL\0".as_ptr());
        if h.is_null() {
            log!("Joystick: WINMM.DLL not loadable");
            return None;
        }
        let g = GetProcAddress(h, b"joyGetPosEx\0".as_ptr());
        let n = GetProcAddress(h, b"joyGetNumDevs\0".as_ptr());
        if g.is_null() {
            log!("Joystick: joyGetPosEx not exported");
            return None;
        }
        let get: FnJoyGetPosEx = core::mem::transmute::<*const c_void, FnJoyGetPosEx>(g);
        let devs = if n.is_null() { 0 } else { core::mem::transmute::<*const c_void, FnJoyGetNumDevs>(n)() };
        for id in 0..2u32 {
            let mut ji = JOYINFOEX { size: 52, flags: 0xFF, ..Default::default() };
            let r = get(id, &mut ji);
            if r == 0 {
                log!("Joystick: JOYSTICKID{} present (joyGetNumDevs={}), x={} y={} buttons={:#x}", id + 1, devs, ji.x, ji.y, ji.buttons);
                return Some(Joy { get, id });
            }
        }
        log!("Joystick: none connected (joyGetNumDevs={})", devs);
        None
    }
}

pub(crate) fn joy_read(j: &Joy) -> Option<JoyState> {
    let mut ji = JOYINFOEX { size: 52, flags: 0xFF | 0x400, ..Default::default() }; // RETURNALL | RETURNCENTERED
    if unsafe { (j.get)(j.id, &mut ji) } != 0 {
        return None;
    }
    let ax = |v: u32| -> f32 {
        let f = (v as f32 - 32767.5) / 32767.5;
        let dz = 0.25;
        if f > dz {
            (f - dz) / (1.0 - dz)
        } else if f < -dz {
            (f + dz) / (1.0 - dz)
        } else {
            0.0
        }
    };
    Some(JoyState { x: ax(ji.x), y: ax(ji.y), buttons: ji.buttons })
}

// ------------------------------------------------------------------ overlay text (5x7 font)

fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        b'3' => [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        b'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'/' => [0, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0],
        _ => [0; 7],
    }
}

/// Fixed-size text buffer (no allocation).
pub(crate) struct TextBuf {
    pub(crate) b: [u8; 64],
    pub(crate) n: usize,
}

impl TextBuf {
    pub(crate) const fn new() -> Self {
        TextBuf { b: [0; 64], n: 0 }
    }
    pub(crate) fn clear(&mut self) {
        self.n = 0;
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.b[..self.n]
    }
}

impl Write for TextBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &c in s.as_bytes() {
            if self.n < self.b.len() {
                self.b[self.n] = c.to_ascii_uppercase();
                self.n += 1;
            }
        }
        Ok(())
    }
}

/// Draws text into a locked surface (16 or 32 bpp) with a 1-pixel dark shadow.
pub(crate) unsafe fn draw_text(p: *mut u8, pitch: usize, bpp: u32, w: u32, h: u32, x0: u32, y0: u32, scale: u32, text: &[u8], fg: u32, bg: u32) {
    let bytes = (bpp / 8) as usize;
    if bytes != 1 && bytes != 2 && bytes != 4 {
        return;
    }
    let put = |x: u32, y: u32, c: u32| {
        if x < w && y < h {
            let q = p.add(y as usize * pitch + x as usize * bytes);
            match bytes {
                1 => *q = c as u8,
                2 => *(q as *mut u16) = c as u16,
                _ => *(q as *mut u32) = c,
            }
        }
    };
    for pass in 0..2 {
        let (off, col) = if pass == 0 { (scale, bg) } else { (0, fg) };
        for (i, &ch) in text.iter().enumerate() {
            let g = glyph(ch);
            let gx = x0 + i as u32 * 6 * scale + off;
            for (row, bits) in g.iter().enumerate() {
                for colx in 0..5u32 {
                    if bits & (0x10 >> colx) != 0 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                put(gx + colx * scale + sx, y0 + off + row as u32 * scale + sy, col);
                            }
                        }
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------ drawing

/// Twice the signed screen area of a triangle.
fn area2(a: &D3DTLVERTEX, b: &D3DTLVERTEX, c: &D3DTLVERTEX) -> f32 {
    (b.sx - a.sx) * (c.sy - a.sy) - (b.sy - a.sy) * (c.sx - a.sx)
}

/// Triangles smaller than this (twice the area, in pixels) are dropped. The clipper's
/// fans contain zero-area slivers (repeated vertices), which cover no pixels anyway.
const MIN_AREA2: f32 = 0.01;

/// `/subdiv:PX`: triangles are cut until no edge's texture drifts more than PX pixels
/// from where perspective puts it (0 = off). The real NV1 maps textures without
/// perspective correction (Carc's test 06: walls swim; the emulator doesn't show it), so
/// small enough pieces are the only cure. Negative = automatic: 8 on the NV1 (on Carc's
/// card 2 px, test 07, fixed the walls but cost a third of the frame rate, ~0.12 ms per
/// extra triangle), 0 on devices that do perspective (`/play` decides; `/fly` uses 8).
pub(crate) static mut SUBDIV_PX: f32 = -1.0;
/// At most this many halvings per triangle (2^N pieces).
/// Six: a corridor wall from beside the ship to the far end needs about four halvings
/// along its length alone (Carc's hallway).
const SUBDIV_DEPTH: u32 = 6;

/// How far, in pixels, an affine mapper puts the texture at the middle of edge a-b
/// away from the perspective-correct spot (edge length as max(|dx|, |dy|): no sqrt, and
/// at most 1.4x short).
fn affine_err(a: &D3DTLVERTEX, b: &D3DTLVERTEX) -> f32 {
    let len = (b.sx - a.sx).abs().max((b.sy - a.sy).abs());
    len * (a.rhw - b.rhw).abs() / (2.0 * (a.rhw + b.rhw).max(1e-12))
}

/// The perspective-correct middle of edge a-b: everything D3D interpolates linearly on
/// screen is averaged, and u, v go through rhw.
fn mid(a: &D3DTLVERTEX, b: &D3DTLVERTEX) -> D3DTLVERTEX {
    let rhw = (a.rhw + b.rhw) * 0.5;
    let ch = |s: u32| ((((a.color >> s) & 0xFF) + ((b.color >> s) & 0xFF) + 1) / 2) << s;
    D3DTLVERTEX {
        sx: (a.sx + b.sx) * 0.5,
        sy: (a.sy + b.sy) * 0.5,
        sz: (a.sz + b.sz) * 0.5,
        rhw,
        color: ch(24) | ch(16) | ch(8) | ch(0),
        specular: 0,
        tu: (a.tu * a.rhw + b.tu * b.rhw) * 0.5 / rhw,
        tv: (a.tv * a.rhw + b.tv * b.rhw) * 0.5 / rhw,
    }
}

/// Appends triangle a-b-c to `out`, halved across its worst edge while that edge's
/// affine error exceeds `px`.
fn push_split(out: &mut Vec<D3DTLVERTEX>, a: D3DTLVERTEX, b: D3DTLVERTEX, c: D3DTLVERTEX, px: f32, depth: u32) {
    let e = [affine_err(&a, &b), affine_err(&b, &c), affine_err(&c, &a)];
    let worst = if e[0] >= e[1] && e[0] >= e[2] { 0 } else if e[1] >= e[2] { 1 } else { 2 };
    if px <= 0.0 || depth == 0 || e[worst] <= px {
        out.extend_from_slice(&[a, b, c]);
        return;
    }
    // Rotate so the worst edge is p-q, then cut it at m: p-m-r and m-q-r.
    let (p, q, r) = match worst {
        0 => (a, b, c),
        1 => (b, c, a),
        _ => (c, a, b),
    };
    let m = mid(&p, &q);
    push_split(out, p, m, r, px, depth - 1);
    push_split(out, m, q, r, px, depth - 1);
}

fn grey(l: f32) -> u32 {
    let v = if l <= 0.0 { 0 } else if l >= 1.0 { 255 } else { (l * 255.0 + 0.5) as u32 };
    0xFF00_0000 | v << 16 | v << 8 | v
}

/// 4x4 ordered-dither thresholds (Bayer) for the flash mesh.
pub(crate) const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Descent's screen flash (`Game::palette_add`, 6-bit adds, each at most 30) on a
/// Direct3D device: a screen-door mesh of the flash colour written over the locked
/// 16-bit back buffer, up to half the pixels at full strength. The NV1 can neither
/// blend nor colour its lighting (its vertex light is one brightness: a red tint came
/// out as a white flash on Carc's card), and this only writes video memory, never
/// reads it. Nothing to do without a flash or below 16 bits. `runs`: in the cockpit,
/// each row's visible spans of the view (`hud::transparent_runs`: row starts, then
/// (from, to) spans), so the cached cockpit frame is never written.
pub(crate) unsafe fn flash_mesh(p: *mut u8, pitch: usize, bpp: u32, w: u32, h: u32, pf: &DDPIXELFORMAT, add: [i32; 3], runs: Option<(&[u32], &[(u16, u16)])>) {
    let top = add.iter().copied().max().unwrap_or(0);
    let n = (top * 8 + 15) / 30; // sixteenths of the pixels, 1..8
    if bpp != 16 || top <= 0 {
        return;
    }
    // The colour: the flash's positive channels at full brightness (a hit is pure red).
    let ch = |a: i32| (a.max(0) * 255 / top) as u8;
    let c = pack(pf, ch(add[0]), ch(add[1]), ch(add[2]), 255) as u16;
    let whole = [(0u16, w as u16)];
    for y in 0..h as usize {
        let row = p.add(y * pitch) as *mut u16;
        let b = &BAYER4[y & 3];
        let spans: &[(u16, u16)] = match runs {
            Some((start, r)) => match start.get(y..y + 2) {
                Some(s) => &r[s[0] as usize..s[1] as usize],
                None => &[],
            },
            None => &whole,
        };
        for &(a, e) in spans {
            for x in usize::from(a)..usize::from(e) {
                if i32::from(b[x & 3]) < n {
                    *row.add(x) = c;
                }
            }
        }
    }
}

pub(crate) struct DrawStats {
    /// One DrawPrimitive per face (see `run`).
    pub(crate) perface: bool,
    pub(crate) dump: bool,
    pub(crate) faces: u64,
    pub(crate) tris: u64,
}

/// Draws the render list in its painter's order. `face_tex` holds the resolved texture
/// per face (from the residency pass before BeginScene).
pub(crate) fn draw_list(be: &mut D3dBackend, list: &RenderList, face_tex: &[(Option<TexId>, bool)], vp: &Viewport, alpha: bool, key: bool, st: &mut DrawStats) {
    let (w, h) = (vp.width, vp.height);
    let near = vp.near;
    let cv = |v: &ScreenVertex| D3DTLVERTEX {
        sx: v.x.max(0.0).min(w - 0.001),
        sy: v.y.max(0.0).min(h - 0.001),
        sz: (1.0 - near * v.inv_z).max(0.0).min(1.0),
        // Scaled to (0, 1]: some HALs drop vertices with rhw > 1 (w < 1). Perspective
        // interpolation only depends on rhw ratios, so a uniform scale is harmless.
        rhw: v.inv_z * near,
        color: grey(v.light),
        specular: 0,
        tu: v.u,
        tv: v.v,
    };
    // SAFETY: set once from the command line before rendering starts.
    let px = match unsafe { SUBDIV_PX } {
        px if px < 0.0 => 8.0,
        px => px,
    };
    let mut c = [D3DTLVERTEX::default(); 32];
    let mut out: Vec<D3DTLVERTEX> = Vec::with_capacity(96);
    for (fi, face) in list.faces.iter().enumerate() {
        let v = list.face_verts(face);
        let n = v.len().min(32);
        if n < 3 {
            continue;
        }
        for i in 0..n {
            c[i] = cv(&v[i]);
        }
        let (tex, holes) = face_tex.get(fi).copied().unwrap_or((None, false));
        if tex.is_none() {
            // not resident / unresolved: lit grey
            for k in c.iter_mut().take(n) {
                let g = (k.color & 0xFF) * 3 / 4;
                k.color = 0xFF00_0000 | g << 16 | g << 8 | g;
            }
        }
        out.clear();
        match face.kind {
            FaceKind::Quad(split) => {
                for [a, b, d] in split.triangles() {
                    if area2(&c[a], &c[b], &c[d]).abs() >= MIN_AREA2 {
                        push_split(&mut out, c[a], c[b], c[d], px, SUBDIV_DEPTH);
                    }
                }
            }
            FaceKind::Polygon => {
                for i in 1..n - 1 {
                    if area2(&c[0], &c[i], &c[i + 1]).abs() >= MIN_AREA2 {
                        push_split(&mut out, c[0], c[i], c[i + 1], px, SUBDIV_DEPTH);
                    }
                }
            }
        }
        let m = out.len();
        if m == 0 {
            continue;
        }
        if alpha {
            be.set_alpha_blend(holes);
        } else if key {
            be.set_color_key(holes);
        }
        if st.dump {
            log!("  face {} seg {} side {} kind {:?} tex {:?} holes {}", fi, face.segment, face.side, face.kind, tex.map(|t| t.0), holes);
            for k in &out[..m] {
                log!("    sx {:.2} sy {:.2} sz {:.4} rhw {:.5} c {:#010x} uv {:.3} {:.3}", k.sx, k.sy, k.sz, k.rhw, k.color, k.tu, k.tv);
            }
        }
        be.push_tl(tex, &out[..m]);
        if st.perface {
            be.end_batch();
        }
        st.faces += 1;
        st.tris += (m / 3) as u64;
    }
}

// ------------------------------------------------------------------ main

/// Copies `n` 8-byte words with x87 `fild`/`fistp qword` (bit-exact for any 64-bit
/// pattern): 64-bit stores, which the Pentium's write buffer bursts to video memory, on
/// CPUs without MMX `movq`. Two in flight per iteration to keep the FPU busy.
///
/// # Safety
/// `dst` and `src` must be valid for `n * 8` bytes.
pub(crate) unsafe fn copy_qwords(dst: *mut u8, src: *const u8, n: usize) {
    let (mut d, mut s, mut k) = (dst, src, n);
    if k >= 2 {
        let pairs = k / 2;
        core::arch::asm!(
            "2:",
            "fild qword ptr [{s}]",
            "fild qword ptr [{s} + 8]",
            "fxch st(1)",
            "fistp qword ptr [{d}]",
            "fistp qword ptr [{d} + 8]",
            "add {s}, 16",
            "add {d}, 16",
            "dec {p}",
            "jnz 2b",
            s = inout(reg) s,
            d = inout(reg) d,
            p = inout(reg) pairs => _,
            out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
            out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
            options(nostack),
        );
        k &= 1;
    }
    if k == 1 {
        core::arch::asm!(
            "fild qword ptr [{s}]",
            "fistp qword ptr [{d}]",
            s = in(reg) s,
            d = in(reg) d,
            out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
            out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
            options(nostack),
        );
    }
}

pub(crate) fn qpc() -> i64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    c
}

pub(crate) fn fail_box(text: &str) {
    if unsafe { crate::rt::TEST_MODE } {
        return;
    }
    let mut s = String::from(text);
    s.push('\0');
    unsafe { MessageBoxA(null_mut(), s.as_ptr(), b"Ascent95\0".as_ptr(), MB_OK | MB_ICONERROR) };
}

/// Where the game data is: next to the EXE (the player's own Descent folder), else the
/// bundled, unmodified official shareware set in `SHAREWARE\`. Half a pair next to the
/// EXE (only the HOG or only the PIG copied) is that folder anyway, so `load_data` says
/// which file is missing instead of the shareware quietly standing in.
pub fn find_data_dir(exe_dir: &[u8]) -> Option<Vec<u8>> {
    let has = |n: &str| unsafe {
        let h = CreateFileA(path_in(exe_dir, n).as_ptr(), GENERIC_READ, FILE_SHARE_READ, null_mut(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut());
        h != INVALID_HANDLE_VALUE && CloseHandle(h) != 0
    };
    if has("DESCENT.HOG") != has("DESCENT.PIG") {
        log!("Game data: only one of DESCENT.HOG and DESCENT.PIG is next to the EXE");
        return Some(exe_dir.to_vec());
    }
    let mut sw = exe_dir.to_vec();
    sw.extend_from_slice(b"SHAREWARE\\");
    [exe_dir.to_vec(), sw].into_iter().find(|d| data_present(d))
}

/// True if DESCENT.HOG and DESCENT.PIG are in `dir`.
pub fn data_present(dir: &[u8]) -> bool {
    ["DESCENT.HOG", "DESCENT.PIG"].iter().all(|n| unsafe {
        let h = CreateFileA(path_in(dir, n).as_ptr(), GENERIC_READ, FILE_SHARE_READ, null_mut(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut());
        if h == INVALID_HANDLE_VALUE {
            false
        } else {
            CloseHandle(h);
            true
        }
    })
}

pub(crate) fn finish(pass: &[(&str, bool)]) -> u32 {
    crate::rt::WATCHDOG_DONE.store(true, core::sync::atomic::Ordering::Release);
    crate::finish(pass)
}

pub(crate) fn save_shot(be: &mut D3dBackend, dir: &[u8], name: &str) -> bool {
    match be.read_back_buffer() {
        Ok((w, h, rgb)) => {
            let ok = crate::d3dprobe::write_bmp(&path_in(dir, name), w, h, &rgb);
            log!("{} {}x{}: {}", name, w, h, if ok { "written" } else { "write FAILED" });
            ok
        }
        Err(e) => {
            log!("{}: {}", name, e);
            false
        }
    }
}

pub fn run(cmdline: &[u8]) -> u32 {
    let mut opts = parse_opts(cmdline);
    let cam_given = opts.cam.is_some();
    let dir = exe_dir();
    let automated = opts.secs.is_some();
    unsafe { crate::rt::TEST_MODE = automated };
    log!("Ascent95 /fly {} (Descent level flythrough, Direct3D DX5)", env!("CARGO_PKG_VERSION"));
    // ASCENT.CFG (ASCENT95 /setup) sets the defaults; the command line overrides it.
    let cfg = crate::config::load_logged();
    opts.res = opts.res.or(Some((cfg.width, cfg.height)));
    if cfg.bits == 32 {
        opts.bpps = vec![32];
    }
    let v = unsafe { GetVersion() };
    log!("GetVersion={:#010x}: Windows {}.{} build {} ({})", v, v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0x7FFF,
        if v & 0x8000_0000 != 0 { "9x family" } else { "NT family" });
    log!("Options: level={} secs={:?} cycle={:?} device={} res={:?} bpp={:?} Z={} filter={} texcap={}", opts.level, opts.secs, opts.cycle,
        opts.force.map_or("auto", |d| d.name()), opts.res, opts.bpps, opts.want_z, if opts.bilinear { "linear" } else { "nearest" }, opts.texcap);
    if let Some(s) = opts.secs {
        let wd = crate::rt::start_watchdog(s + 30 + 60);
        log!("Watchdog thread ({} s): {}", s + 90, if wd { "started" } else { "FAILED to start" });
    }
    crate::rt::flush_log();
    let mut pass: Vec<(&str, bool)> = Vec::new();

    // ---- game data
    let t_load = qpc();
    let data_dir = opts.data.clone().or_else(|| find_data_dir(&dir)).unwrap_or_else(|| dir.clone());
    log!("Game data folder: {}", core::str::from_utf8(&data_dir).unwrap_or("?"));
    let data = match load_data(&data_dir) {
        Ok(d) => d,
        Err(e) => {
            let d = core::str::from_utf8(&data_dir).unwrap_or("?");
            log!("Game data: {}", e);
            log!("Looked in {}. Copy ASCENT95.EXE into your Descent folder (the one with DESCENT.HOG and DESCENT.PIG) and run it from there.", d);
            pass.push(("data", false));
            crate::rt::flush_log();
            fail_box(&alloc::format!(
                "Ascent95 needs the Descent game data.\n\n{}\n\nLooked in:\n{}\n\nCopy ASCENT95.EXE into your Descent folder (the one with DESCENT.HOG and DESCENT.PIG) and run it from there. Registered or shareware Descent 1 both work.",
                e, d));
            return finish(&pass);
        }
    };
    pass.push(("data", true));
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let freq = freq.max(1);
    let ms = |a: i64, b: i64| (b - a) as f64 * 1000.0 / freq as f64;
    log!("  data loaded in {:.0} ms", ms(t_load, qpc()));

    // ---- DirectDraw / Direct3D
    let Some(ddraw) = load_ddraw() else {
        pass.push(("device+mode", false));
        fail_box("DirectDraw (DDRAW.DLL) is not installed. Ascent95 needs DirectX 5 or later.");
        return finish(&pass);
    };
    let Some((mut dd, mut d3d, _)) = (unsafe { open_directdraw(&ddraw, true) }) else {
        pass.push(("device+mode", false));
        crate::rt::flush_log();
        fail_box("Direct3D (DirectX 5 or later) is not available.");
        return finish(&pass);
    };
    let mut devs = unsafe { enum_devices_d3d2(d3d) };
    if opts.force != Some(DevKind::Ramp) {
        // Ramp only takes 8-bit palettized textures and material lighting, which /fly
        // doesn't do; never pick it unless asked for with /dev:ramp.
        devs.retain(|d| d.kind != DevKind::Ramp);
    }
    if opts.force.is_none() {
        opts.force = crate::config::display_kind(&cfg, &devs);
    }
    for (i, d) in devs.iter().enumerate() {
        log!("  device #{} {} \"{}\" hardware={}", i, d.kind.name(), d.name, d.is_hardware());
    }

    let hinst = unsafe { GetModuleHandleA(null()) };
    let class = b"Ascent95Fly\0";
    let wc = WNDCLASSA {
        style: 0,
        lpfnWndProc: wndproc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    let hwnd = unsafe {
        RegisterClassA(&wc);
        CreateWindowExA(WS_EX_TOPMOST, class.as_ptr(), b"Ascent95\0".as_ptr(), WS_POPUP | WS_VISIBLE, 0, 0, 640, 480, null_mut(), null_mut(), hinst, null_mut())
    };
    if hwnd.is_null() {
        log!("CreateWindowExA: failed ({})", unsafe { GetLastError() });
        unsafe {
            release(&mut d3d);
            release(&mut dd);
        }
        pass.push(("device+mode", false));
        return finish(&pass);
    }
    unsafe {
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        ShowCursor(0);
        EMERGENCY_DD = dd;
        EMERGENCY_HWND = hwnd;
        crate::rt::PANIC_CLEANUP = Some(emergency_restore);
    }
    let mut modes = vec![(640, 480), (640, 400), (320, 240), (320, 200)];
    if let Some(r) = opts.res {
        modes.retain(|&m| m != r);
        modes.insert(0, r);
    }
    log!("Init (fullscreen, 16 bpp preferred):");
    let bopts = Options { hwnd, modes, force: opts.force, want_z: opts.want_z, bilinear: opts.bilinear, bpps: opts.bpps.clone(), soft: false };
    let mut be = match D3dBackend::create(dd, d3d, &devs, &bopts) {
        Ok(b) => b,
        Err(e) => {
            log!("Backend init failed: {}", e);
            unsafe {
                EMERGENCY_DD = null_mut();
                ShowCursor(1);
                DestroyWindow(hwnd);
            }
            pass.push(("device+mode", false));
            crate::rt::flush_log();
            fail_box(&alloc::format!("Direct3D initialisation failed: {}. See RESULT.TXT.", e));
            return finish(&pass);
        }
    };
    pass.push(("device+mode", true));
    let dev = be.device.clone().unwrap();
    log!("Running on: {} \"{}\" at {}x{}x{} ({}), Z buffer: {}", dev.kind.name(), dev.name, be.width, be.height, be.bpp,
        pf_string(&be.screen_pf), if be.zbuf.is_null() { "none (painter's order)" } else { "16-bit" });
    if opts.bgdebug {
        be.set_background(0.0, 0.0, 1.0);
    } else {
        be.set_background(0.0, 0.0, 0.0);
    }

    // transparency for grates / see-through walls
    let caps = *dev.caps();
    let tri = caps.tri_caps;
    let fmt_alpha = be.tex_format.is_some_and(|f| f.pf.flags & DDPF_ALPHAPIXELS != 0 && f.pf.a_mask != 0);
    // Order: 1-bit texture alpha + blending when the texture format has alpha and the
    // device can blend (the Windows 11 HAL crashes in EndScene with COLORKEYENABLE), else
    // the texture colour key (DX5 RGB offers no 1555 format), else nothing. /key, /alpha
    // and /nokey override.
    let can_key = tri.texture_caps & D3DPTEXTURECAPS_TRANSPARENCY != 0;
    let can_alpha = fmt_alpha && tri.src_blend_caps & D3DPBLENDCAPS_SRCALPHA != 0 && tri.dest_blend_caps & D3DPBLENDCAPS_INVSRCALPHA != 0;
    let use_alpha = !opts.nokey && !opts.key && (can_alpha || (opts.alpha && fmt_alpha));
    let use_key = !opts.nokey && !use_alpha && (can_key || opts.key);
    let method = if use_alpha {
        chk("SetRenderState(SRCBLEND, SRCALPHA)", be.set_render_state(D3DRENDERSTATE_SRCBLEND, D3DBLEND_SRCALPHA));
        chk("SetRenderState(DESTBLEND, INVSRCALPHA)", be.set_render_state(D3DRENDERSTATE_DESTBLEND, D3DBLEND_INVSRCALPHA));
        if tri.texture_blend_caps & D3DPTBLENDCAPS_MODULATEALPHA != 0 {
            chk("SetRenderState(TEXTUREMAPBLEND, MODULATEALPHA)", be.set_render_state(D3DRENDERSTATE_TEXTUREMAPBLEND, D3DTBLEND_MODULATEALPHA));
        }
        "1-bit texture alpha, ALPHABLENDENABLE only around faces whose texture has holes"
    } else if use_key {
        // Enabled per face, only around textures with holes (see D3dBackend::set_color_key).
        chk("SetRenderState(COLORKEYENABLE, 0)", be.set_render_state(D3DRENDERSTATE_COLORKEYENABLE, 0));
        "texture colour key, COLORKEYENABLE only around faces whose texture has holes"
    } else {
        "none: see-through walls drawn opaque"
    };
    log!("  transparency caps: colour key {}, 1555 format {}, SRCALPHA/INVSRCALPHA blend {}", can_key, fmt_alpha, can_alpha);
    log!("  transparency: {}", method);
    let summary = alloc::format!("{} \"{}\" at {}x{}x{} ({}); textures {}; transparency: {}; filter {}, perspective correction {}",
        dev.kind.name(), dev.name, be.width, be.height, be.bpp, pf_string(&be.screen_pf),
        be.tex_format.map_or(String::from("none"), |f| pf_string(&f.pf)), method, if opts.bilinear { "LINEAR" } else { "NEAREST" },
        if tri.texture_caps & D3DPTEXTURECAPS_PERSPECTIVE != 0 { "on" } else { "NOT SUPPORTED (affine)" });
    log!("DEVICE: {}", summary);
    if let Some((t, f)) = be.texture_mem() {
        log!("  texture memory before upload: total {} KB, free {} KB", t / 1024, f / 1024);
    }
    TexCache::init_palette(&mut be, &data.pal);
    let mut cache = TexCache::new(&be, &data.pal, opts.texcap, use_key);
    log!("  texture pool: up to {} textures of 64x64 ({} KB each), LRU eviction", opts.texcap, 64 * 64 * 2 / 1024);
    crate::rt::flush_log();

    let joy = if cfg.joystick { joy_open() } else { log!("Joystick: off (ASCENT.CFG joystick=0)"); None };

    // ---- per-level state
    let vp = Viewport::descent(be.width, be.height);
    let mut renderer = Renderer::new();
    if opts.nearonly {
        // Whole wall quads in painter's order (Descent's own way): no per-portal re-clipping,
        // so the gouraud lighting pattern can't shift as the camera moves.
        renderer.clip = ascent_render::ClipMode::NearOnly;
    }
    log!("Clipping: {}", if opts.nearonly { "near plane only (whole quads)" } else { "exact portal clipping" });
    let mut list = RenderList::default();
    let mut face_tex: Vec<(Option<TexId>, bool)> = Vec::with_capacity(4096);
    let mut frame: u32 = 1;
    let nlev = data.levels.len();
    let mut want_level = (opts.level - 1).min(nlev - 1);
    let mut lvl: Option<LevelState> = None;
    let mut cam = Camera { pos: Vec3::ZERO, orient: Mat3::IDENTITY };
    let mut seg = 0usize;
    let mut auto: Option<Autopilot> = None;
    let autopilot = automated || opts.autopilot;

    // Batch same-texture faces on Windows 9x (the target; fewer calls through the NV1 HAL).
    // On NT-family Windows the legacy D3D emulation drops batched geometry in some views,
    // so draw per face there unless /mergefaces asks otherwise.
    let nt = v & 0x8000_0000 == 0;
    let perface = opts.perface || (nt && !opts.mergefaces);
    log!("Draw batching: {}", if perface { "one DrawPrimitive per face" } else { "consecutive same-texture faces merged" });
    let mut dstats = DrawStats { perface, dump: false, faces: 0, tris: 0 };
    let t0 = qpc();
    let mut prev = t0;
    let mut tick = t0;
    let (mut ft_min, mut ft_max) = (f64::MAX, 0.0f64);
    // Frame-time histogram (ms bucket upper bounds) + worst frames, to diagnose stutter.
    const HIST_EDGES: [f64; 8] = [8.0, 12.0, 17.5, 25.0, 34.0, 50.0, 100.0, f64::MAX];
    let mut hist = [0u32; 8];
    let mut worst: [(f64, u32, usize, usize); 8] = [(0.0, 0, 0, 0); 8];
    let (mut prev_ft, mut jumps) = (0.0f64, 0u32);
    let mut frames_total: u32 = 0;
    let mut timed_frames: u32 = 0;
    let mut timed_secs = 0.0f64;
    let mut fps_text = TextBuf::new();
    let mut lvl_text = TextBuf::new();
    let (mut fps_frames, mut fps_t) = (0u32, t0);
    let mut shot_n = 0u32;
    let mut shots_ok = true;
    let mut shot_start_done = false;
    let mut level_t0 = t0;
    let mut fly_t0 = t0;
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let mut level_loads = 0u32;
    let mut skip_timing = 2u32;
    let mut ending = false;
    let mut seq_shots = 0u32;
    let white = pack(&be.screen_pf, 255, 255, 255, 255);
    let black = pack(&be.screen_pf, 0, 0, 0, 255);
    let scale = (be.width / 320).max(1);

    loop {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
        if unsafe { QUIT } {
            break;
        }
        if !unsafe { ACTIVE } {
            // switched away (Alt+Tab): don't render or move; resume timing afresh
            unsafe { Sleep(50) };
            tick = qpc();
            prev = tick;
            skip_timing = 2;
            continue;
        }
        let now = qpc();
        let dt = ((now - tick) as f64 / freq as f64).min(0.1) as f32;
        tick = now;

        // level change (PgUp/PgDn, /cycle, first load)
        let step = unsafe {
            let s = LEVEL_STEP;
            LEVEL_STEP = 0;
            s
        };
        if step != 0 {
            want_level = (want_level as i32 + step).rem_euclid(nlev as i32) as usize;
        }
        if let Some(c) = opts.cycle {
            if lvl.is_some() && (now - level_t0) as f64 / freq as f64 >= c as f64 {
                want_level = (want_level + 1) % nlev;
            }
        }
        if lvl.as_ref().map_or(true, |l| l.index != want_level) {
            let tl = qpc();
            lvl = None;
            match load_level(data, want_level) {
                Ok(mut l) => {
                    cache.reset();
                    let n = l.keys.len();
                    let up0 = cache.uploads;
                    for i in 0..n {
                        if cache.ensure(&mut be, &mut l, i, frame).is_none() && cache.full && cache.resident() >= cache.slots.len() {
                            break;
                        }
                    }
                    let mem = be.texture_mem();
                    log!("  textures: {} of {} resident ({} uploaded, pool {} slots, cap {}, evictions so far {}){}; level ready in {:.0} ms",
                        cache.resident(), n, cache.uploads - up0, cache.slots.len(), if cache.full { cache.slots.len() } else { cache.cap },
                        cache.evictions, mem.map_or(String::new(), |(t, f)| alloc::format!(", texture memory free {} of {} KB", f / 1024, t / 1024)),
                        ms(tl, qpc()));
                    cam = l.start;
                    seg = l.start_seg;
                    // /cam: start exactly at a logged camera (first level only)
                    if let Some((s, c)) = opts.cam.take() {
                        cam = Camera {
                            pos: vec3(c[0], c[1], c[2]),
                            orient: Mat3 { r: vec3(c[3], c[4], c[5]), u: vec3(c[6], c[7], c[8]), f: vec3(c[9], c[10], c[11]) },
                        };
                        seg = l.mine.find_segment(cam.pos, Some(s)).unwrap_or(s.min(l.mine.segs.len().saturating_sub(1)));
                    }
                    auto = if autopilot && !cam_given { Some(build_path(&l.mine, seg, cam.pos, cam.orient.f, 4000.0)) } else { None };
                    if let Some(a) = auto.as_mut() {
                        if opts.startat > 0.0 {
                            a.at = opts.startat;
                            cam.pos = a.point(a.at);
                            cam.orient = Mat3::look_along(a.point(a.at + 10.0) - cam.pos, cam.orient.u);
                            seg = l.mine.find_segment(cam.pos, Some(seg)).unwrap_or(seg);
                        }
                    }
                    if let Some(a) = &auto {
                        log!("  autopilot path: {} points, {:.0} units", a.pts.len(), a.total());
                        for (i, p) in a.pts.iter().take(6).enumerate() {
                            log!("    p{} ({:.1}, {:.1}, {:.1}) at {:.1}", i, p.x, p.y, p.z, a.dist[i]);
                        }
                    }
                    lvl_text.clear();
                    let _ = write!(lvl_text, "{}", l.name.split('.').next().unwrap_or(""));
                    lvl = Some(l);
                    level_loads += 1;
                }
                Err(e) => {
                    log!("Level {} failed to load: {}", want_level + 1, e);
                    want_level = (want_level + 1) % nlev;
                    if level_loads == 0 && want_level == 0 {
                        break;
                    }
                    continue;
                }
            }
            crate::rt::flush_log();
            level_t0 = qpc();
            if level_loads == 1 {
                fly_t0 = level_t0;
            }
            prev = level_t0;
            tick = level_t0;
            skip_timing = 2;
            continue;
        }
        let Some(l) = lvl.as_mut() else { break };
        animate(l, (now - t0) as f64 / freq as f64, None);

        // automated end
        if let Some(s) = opts.secs {
            if (now - fly_t0) as f64 / freq as f64 >= s as f64 {
                unsafe { SHOT_REQ = true };
                ending = true;
            }
        }

        // ---- movement (not before the start screenshot)
        if (shot_start_done || !automated) && !opts.still {
            if let Some(a) = auto.as_mut() {
                a.at += AUTO_SPEED * dt;
                if a.at >= a.total() - 1.0 {
                    let mut na = build_path(&l.mine, a.end_seg.min(l.mine.segs.len() - 1), cam.pos, cam.orient.f, 4000.0);
                    na.at = 0.0;
                    *a = na;
                }
                let pos = a.point(a.at);
                let ahead = a.point(a.at + 10.0);
                let want = (ahead - pos).normalized();
                let k = (dt * 2.5).min(1.0);
                let f = if want.len_sq() > 0.5 { (cam.orient.f + (want - cam.orient.f).scale(k)).normalized() } else { cam.orient.f };
                cam.pos = pos;
                cam.orient = Mat3::look_along(f, cam.orient.u);
                seg = l.mine.find_segment(cam.pos, Some(seg)).unwrap_or(seg);
            } else if unsafe { ACTIVE } {
                let js = joy.as_ref().and_then(joy_read).unwrap_or_default();
                let b = |n: u32| js.buttons & (1 << n) != 0;
                let fast = if key(0x10) || b(2) { 3.0 } else { 1.0 };
                let axis = |pos: bool, neg: bool| (pos as i32 - neg as i32) as f32;
                let turn = 1.4 * dt;
                // Modern FPS layout: WASD move/strafe, arrows look (up = look up), Q/E roll.
                let pitch = axis(key(0x28) || key(0x62), key(0x26) || key(0x68)) + js.y;
                let pitch = if cfg.invert_pitch { -pitch } else { pitch };
                let yaw = axis(key(0x27) || key(0x66), key(0x25) || key(0x64)) + js.x;
                let bank = axis(key(b'E' as i32) || key(0x69) || b(4) || b(7), key(b'Q' as i32) || key(0x67) || b(3) || b(6));
                cam.orient = rotate(&cam.orient, pitch * turn, yaw * turn, bank * 2.0 * dt);
                let fwd = axis(key(b'W' as i32) || b(0), key(b'S' as i32) || b(1));
                let side = axis(key(b'D' as i32) || key(0x63), key(b'A' as i32) || key(0x61));
                let up = axis(key(0x6D), key(0x6B));
                let speed = 30.0 * fast * dt;
                let delta = cam.orient.f.scale(fwd * speed) + cam.orient.r.scale(side * speed) + cam.orient.u.scale(up * speed);
                if delta.len_sq() > 0.0 {
                    try_move(&l.mine, &mut seg, &mut cam.pos, delta);
                }
            }
        }

        // ---- visibility + texture residency (outside the scene)
        if be.textures_lost {
            cache.refill_all(&mut be, l);
            be.textures_lost = false;
        }
        {
            let lr: &LevelState = l;
            let scene = if opts.noobjects { None } else { Some(Scene { objects: &lr.objects, models: &data.models }) };
            renderer.render_scene(&lr.mine, &cam, &vp, seg, |k| lr.see_through(k), scene, &mut list);
        }
        face_tex.clear();
        for face in list.faces.iter() {
            let (t, holes) = match l.resolve(data, face.tex) {
                Some(j) => (cache.ensure(&mut be, l, j, frame), l.tex8[j].as_ref().is_some_and(|t| t.transparent)),
                None => (None, false),
            };
            if t.is_none() {
                cache.untextured += 1;
            }
            face_tex.push((t, holes && t.is_some()));
        }

        // ---- draw
        let shot_now = unsafe { SHOT_REQ } || (automated && !shot_start_done);
        if be.begin_frame() {
            dstats.dump = frames_total == opts.dumpframe;
            if dstats.dump {
                log!("Frame {} dump: camera ({:.2}, {:.2}, {:.2}) seg {}", frames_total, cam.pos.x, cam.pos.y, cam.pos.z, seg);
            }
            draw_list(&mut be, &list, &face_tex, &vp, use_alpha, use_key, &mut dstats);
            be.end_scene();
            if shot_now {
                let name: String = if automated && !shot_start_done {
                    String::from("FLYSTART.BMP")
                } else if ending {
                    String::from("FLYEND.BMP")
                } else {
                    shot_n += 1;
                    alloc::format!("SHOT{:04}.BMP", shot_n)
                };
                shots_ok &= save_shot(&mut be, &dir, &name);
                // Exact camera, so host-viewer --cam can render the same frame for comparison.
                let o = &cam.orient;
                log!(
                    "  CAM {} seg {} pos {:.4},{:.4},{:.4} r {:.5},{:.5},{:.5} u {:.5},{:.5},{:.5} f {:.5},{:.5},{:.5}",
                    name, seg, cam.pos.x, cam.pos.y, cam.pos.z, o.r.x, o.r.y, o.r.z, o.u.x, o.u.y, o.u.z, o.f.x, o.f.y, o.f.z
                );
                unsafe { SHOT_REQ = false };
                shot_start_done = true;
                skip_timing = skip_timing.max(1);
            }
            if let Some((p, pitch, bpp)) = be.lock_back() {
                unsafe {
                    draw_text(p, pitch, bpp, be.width, be.height, 4 * scale, 4 * scale, scale, fps_text.bytes(), white, black);
                    draw_text(p, pitch, bpp, be.width, be.height, 4 * scale, 14 * scale, scale, lvl_text.bytes(), white, black);
                }
                be.unlock_back(p);
            }
            // /shotevery:N - consecutive frames as presented (overlay included), for flicker hunts
            if opts.shotevery > 0 && frames_total % opts.shotevery == 0 && seq_shots < 24 {
                seq_shots += 1;
                let name = alloc::format!("SEQ{:05}.BMP", frames_total);
                log!("  frame {}: {} faces, {} triangles in", frames_total, list.faces.len(), be.stats.tris_in);
                save_shot(&mut be, &dir, &name);
                skip_timing = skip_timing.max(1);
            }
            be.present();
        } else {
            // surfaces lost and not restorable yet (another app has the screen)
            unsafe { Sleep(20) };
            continue;
        }
        frame = frame.wrapping_add(1);
        frames_total += 1;

        let n2 = qpc();
        let ft = ms(prev, n2);
        if skip_timing > 0 {
            skip_timing -= 1;
        } else {
            ft_min = ft_min.min(ft);
            ft_max = ft_max.max(ft);
            hist[HIST_EDGES.iter().position(|&e| ft < e).unwrap_or(7)] += 1;
            if prev_ft > 0.0 && ft > prev_ft * 1.8 {
                jumps += 1;
            }
            prev_ft = ft;
            if let Some(w) = worst.iter_mut().min_by(|a, b| a.0.total_cmp(&b.0)) {
                if ft > w.0 {
                    *w = (ft, frames_total, seg, list.faces.len());
                }
            }
            timed_frames += 1;
            timed_secs += ft / 1000.0;
        }
        prev = n2;
        fps_frames += 1;
        if n2 - fps_t >= freq / 2 {
            let fps = fps_frames as f64 * freq as f64 / (n2 - fps_t) as f64;
            fps_text.clear();
            let _ = write!(fps_text, "{:.1} FPS {:.0} MS {} TRIS", fps, 1000.0 / fps.max(0.001), be.stats.tris_in / frames_total.max(1));
            fps_t = n2;
            fps_frames = 0;
        }
        if ending {
            break;
        }
    }

    // ---- results
    let secs = ms(t0, qpc()) / 1000.0;
    let st = be.stats;
    let avg = if timed_secs > 0.0 { timed_frames as f64 / timed_secs } else { 0.0 };
    log!("Final camera: segment {} pos ({:.1}, {:.1}, {:.1}) forward ({:.2}, {:.2}, {:.2}){}", seg, cam.pos.x, cam.pos.y, cam.pos.z,
        cam.orient.f.x, cam.orient.f.y, cam.orient.f.z, auto.as_ref().map_or(String::new(), |a| alloc::format!("; autopilot at {:.0} of {:.0} units", a.at, a.total())));
    log!("DEVICE: {}", summary);
    log!("Flew {} frames in {:.1} s on {} level load(s){}", frames_total, secs, level_loads, if unsafe { QUIT } { " [Esc]" } else { "" });
    log!("FPS: average {:.2} over {} timed frames; frame time min {:.1} ms, max {:.1} ms", avg, timed_frames,
        if ft_min == f64::MAX { 0.0 } else { ft_min }, ft_max);
    log!("Frame times (ms): <8:{} <12:{} <17.5:{} <25:{} <34:{} <50:{} <100:{} >=100:{}; {} frames took >1.8x the previous one",
        hist[0], hist[1], hist[2], hist[3], hist[4], hist[5], hist[6], hist[7], jumps);
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (ft, fr, sg, fc) in worst.iter().filter(|w| w.0 > 0.0) {
        log!("  slow frame {}: {:.1} ms, segment {}, {} faces", fr, ft, sg, fc);
    }
    let f = frames_total.max(1) as u64;
    log!("Per frame: {} faces, {} triangles, {:.1} DrawPrimitive calls; draw errors {}, flip errors {}, surfaces lost {}",
        dstats.faces / f, dstats.tris / f, st.draw_calls as f64 / f as f64, st.draw_errors, st.flip_errors, st.surfaces_lost);
    log!("Textures: {} uploads, {} evictions, {} pool slots (cap {}{}), {} face draws without a resident texture",
        cache.uploads, cache.evictions, cache.slots.len(), opts.texcap, if cache.full { ", pool limited by memory" } else { "" }, cache.untextured);
    pass.push(("textures", cache.uploads > 0));
    pass.push(("render", frames_total > 0 && st.draw_errors == 0 && st.flip_errors == 0));
    if automated {
        pass.push(("screenshots", shots_ok && shot_start_done));
    }
    log!("Shutdown:");
    be.shutdown();
    unsafe {
        EMERGENCY_DD = null_mut();
        crate::rt::PANIC_CLEANUP = None;
        ShowCursor(1);
        DestroyWindow(hwnd);
    }
    drop(be);
    if data.shareware && !automated {
        // Honour the shareware's purpose: point players at the full game, still on sale.
        let msg = b"You've been flying the Descent SHAREWARE levels (1-7).\n\n\
The full game has 27 levels plus 3 secret levels, and it's still for sale\n\
on GOG and Steam (\"Descent\" by Interplay). Buy it, copy ASCENT95.EXE into\n\
your Descent folder, and Ascent will fly every level.\n\n\
Descent (c) 1994 Parallax Software. Published by Interplay.\0";
        unsafe { MessageBoxA(null_mut(), msg.as_ptr(), b"Thanks for playing Ascent\0".as_ptr(), MB_OK | 0x40) };
    }
    finish(&pass)
}
