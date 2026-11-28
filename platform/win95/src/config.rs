//! `ASCENT.CFG`: the player's hardware choices, like Descent's own SETUP program. A plain
//! `key=value` text file next to ASCENT95.EXE (CRLF, human-editable), written by
//! `ASCENT95 /setup` and read by `/play` and `/fly`. The config only sets defaults:
//! command-line options (`/dev:`, `/res:`, `/bpp:32`, `/snd:N`, `/midi:N`, `/wave`,
//! `/nomusic`, `/nosound`, `/rate:`, `/cockpit`, `/brief`, `/nobrief`) still override it.
//!
//! ```text
//! display=auto                     | {GUID} name      (a Direct3D device)
//! resolution=640x480
//! bits=16                          | 32
//! cockpit=0
//! briefings=1
//! sound=default                    | waveout | none | {GUID} name   (a DirectSound device)
//! rate=22050                       | 11025 | 44100
//! music=mapper                     | none | N name   (MIDI out device N)
//! joystick=1
//! invert_pitch=0
//! mouse=1
//! mouse_sensitivity=8              | 1..16
//! mouse_left=fire_primary          | mouse_right=fire_secondary  mouse_middle=flare  (or none)
//! key_forward=W                    | key_<action>=KEY[,KEY]: see `Action` and `KEY_NAMES`
//! proxy=192.168.1.20               (the Ascent Proxy last found; written by the
//!                                   Multiplayer menu, absent until then)
//! ```
//!
//! Unknown keys and comment lines (`;` or `#`) are ignored, a missing file means the
//! defaults, and a bad value keeps its default (with a note for RESULT.TXT). Cards get
//! swapped between machines (an SB16 today, an Aureal Vortex tomorrow): a device that is no
//! longer present is looked up by name, and failing that the default is used, with a note.
//!
//! The top half is plain `core` + `alloc` (host-tested by
//! `tools/host-viewer/tests/win95_config.rs`); the Win32 glue at the bottom is not built
//! there.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub const FILE_NAME: &str = "ASCENT.CFG";

/// The Direct3D device to draw with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Display {
    /// `choose_device`'s pick: NV1 HAL > other HAL > RGB > MMX.
    Auto,
    Device { guid: [u8; 16], name: String },
}

/// Where sound effects go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sound {
    /// Windows' preferred DirectSound device (waveOut if DirectSound fails).
    Default,
    DirectSound { guid: [u8; 16], name: String },
    /// waveOut through the wave mapper, no DirectSound.
    WaveOut,
    None,
}

/// Where music goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Music {
    /// The MIDI mapper (Windows' choice).
    Mapper,
    Device { index: u32, name: String },
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub display: Display,
    pub width: u32,
    pub height: u32,
    /// 16 (the NV1's only 3D depth) or 32.
    pub bits: u32,
    pub cockpit: bool,
    pub briefings: bool,
    pub sound: Sound,
    pub rate: u32,
    pub music: Music,
    pub joystick: bool,
    pub invert_pitch: bool,
    pub controls: Controls,
    /// The Ascent Proxy's address that last answered (`proxy=A.B.C.D`): tried first, with
    /// the LAN broadcast alongside.
    pub proxy: Option<[u8; 4]>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            display: Display::Auto,
            width: 640,
            height: 480,
            bits: 16,
            cockpit: false,
            briefings: true,
            sound: Sound::Default,
            rate: 22050,
            music: Music::Mapper,
            joystick: true,
            invert_pitch: false,
            controls: Controls::default(),
            proxy: None,
        }
    }
}

/// A sound choice resolved against this machine's DirectSound list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundChoice {
    Default,
    /// Index into the `DirectSoundEnumerate` list (what `/snd:N` counts).
    DirectSound(usize),
    WaveOut,
    None,
}

/// A music choice resolved against this machine's MIDI out devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicChoice {
    Mapper,
    Device(u32),
    None,
}

// ------------------------------------------------------------------ GUID text

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` for a GUID in Windows' binary layout (Data1..3
/// little-endian, Data4 as bytes).
pub fn guid_text(g: &[u8; 16]) -> String {
    let order = [3usize, 2, 1, 0, 255, 5, 4, 255, 7, 6, 255, 8, 9, 255, 10, 11, 12, 13, 14, 15];
    let mut s = String::with_capacity(38);
    s.push('{');
    for &i in &order {
        if i == 255 {
            s.push('-');
        } else {
            s.push(HEX[usize::from(g[i] >> 4)] as char);
            s.push(HEX[usize::from(g[i] & 15)] as char);
        }
    }
    s.push('}');
    s
}

/// Parses `guid_text`'s form (braces optional, any case).
pub fn parse_guid(s: &str) -> Option<[u8; 16]> {
    let s = s.trim();
    let s = s.strip_prefix('{').unwrap_or(s);
    let s = s.strip_suffix('}').unwrap_or(s);
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8usize, 4, 4, 4, 12];
    if parts.len() != 5 || parts.iter().zip(lens).any(|(p, n)| p.len() != n) {
        return None;
    }
    let hex: String = parts.concat();
    let mut b = [0u8; 16];
    for (i, out) in b.iter_mut().enumerate() {
        *out = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    // Text order -> binary layout: Data1..3 are little-endian.
    let mut g = b;
    g[0..4].copy_from_slice(&[b[3], b[2], b[1], b[0]]);
    g[4..6].copy_from_slice(&[b[5], b[4]]);
    g[6..8].copy_from_slice(&[b[7], b[6]]);
    Some(g)
}

/// `{GUID} name` -> (guid, name).
fn parse_guid_name(v: &str) -> Option<([u8; 16], String)> {
    let v = v.trim();
    if !v.starts_with('{') {
        return None;
    }
    let end = v.find('}')?;
    Some((parse_guid(&v[..=end])?, String::from(v[end + 1..].trim())))
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "yes" | "on" | "true" => Some(true),
        "0" | "no" | "off" | "false" => Some(false),
        _ => None,
    }
}

/// `A.B.C.D` (each part 0-255).
pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut a = [0u8; 4];
    let mut parts = s.trim().split('.');
    for x in a.iter_mut() {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *x = p.parse().ok()?;
    }
    parts.next().is_none().then_some(a)
}

pub fn ipv4_text(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

fn b01(b: bool) -> u8 {
    u8::from(b)
}

/// Keeps a value on one line (names come from drivers).
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).collect::<String>().trim().into()
}

// ------------------------------------------------------------------ parse / write

impl Config {
    /// Parses ASCENT.CFG text. Never fails: bad values keep their defaults and are reported
    /// in the returned notes; unknown keys are ignored silently (newer versions may add some).
    pub fn parse(text: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let mut notes = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                notes.push(format!("ASCENT.CFG: line \"{line}\" has no '=': ignored"));
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let v = v.trim();
            let lv = v.to_ascii_lowercase();
            let mut bad = false;
            match key.as_str() {
                "display" => match lv.as_str() {
                    "auto" | "" => c.display = Display::Auto,
                    _ => match parse_guid_name(v) {
                        Some((guid, name)) => c.display = Display::Device { guid, name },
                        None => bad = true,
                    },
                },
                "resolution" => {
                    let mut it = lv.split('x').map(|n| n.trim().parse::<u32>());
                    match (it.next(), it.next(), it.next()) {
                        (Some(Ok(w)), Some(Ok(h)), None) if (320..=4096).contains(&w) && (200..=4096).contains(&h) => {
                            c.width = w;
                            c.height = h;
                        }
                        _ => bad = true,
                    }
                }
                "bits" => match lv.as_str() {
                    "16" => c.bits = 16,
                    "32" => c.bits = 32,
                    _ => bad = true,
                },
                "rate" => match lv.parse::<u32>() {
                    Ok(r @ (11025 | 22050 | 44100)) => c.rate = r,
                    _ => bad = true,
                },
                "sound" => match lv.as_str() {
                    "default" | "" => c.sound = Sound::Default,
                    "waveout" => c.sound = Sound::WaveOut,
                    "none" => c.sound = Sound::None,
                    _ => match parse_guid_name(v) {
                        Some((guid, name)) => c.sound = Sound::DirectSound { guid, name },
                        None => bad = true,
                    },
                },
                "music" => match lv.as_str() {
                    "mapper" | "" => c.music = Music::Mapper,
                    "none" => c.music = Music::None,
                    _ => {
                        let (n, name) = v.split_once(' ').unwrap_or((v, ""));
                        match n.parse::<u32>() {
                            Ok(index) => c.music = Music::Device { index, name: String::from(name.trim()) },
                            Err(_) => bad = true,
                        }
                    }
                },
                "proxy" => match lv.as_str() {
                    "" | "none" => c.proxy = None,
                    _ => match parse_ipv4(v) {
                        Some(a) => c.proxy = Some(a),
                        None => bad = true,
                    },
                },
                "cockpit" | "briefings" | "joystick" | "invert_pitch" => match parse_bool(v) {
                    Some(b) => match key.as_str() {
                        "cockpit" => c.cockpit = b,
                        "briefings" => c.briefings = b,
                        "joystick" => c.joystick = b,
                        _ => c.invert_pitch = b,
                    },
                    None => bad = true,
                },
                _ => {
                    if c.controls.set(&key, v) == Some(false) {
                        bad = true;
                    }
                }
            }
            if bad {
                notes.push(format!("ASCENT.CFG: {key}={v} not understood: keeping the default"));
            }
        }
        (c, notes)
    }

    /// The file's text (CRLF line endings, a short header explaining the values).
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str("; ASCENT.CFG: Ascent's hardware setup. \"ASCENT95 /setup\" (SETUP.BAT) writes it; you may edit it.\r\n");
        s.push_str("; display=auto or {GUID} name   sound=default, waveout, none or {GUID} name   music=mapper, none or N name\r\n");
        s.push_str("; Command-line options such as /dev:hal /res:640x480 /snd:1 /midi:0 /nomusic /cockpit override this file.\r\n");
        for (k, v) in self.pairs() {
            s.push_str(&k);
            s.push('=');
            s.push_str(&v);
            s.push_str("\r\n");
        }
        s.push_str("; Controls: key_<action>=KEY or KEY,KEY (none to unbind). Keys: A-Z 0-9 F1-F12 UP DOWN LEFT RIGHT SPACE CTRL SHIFT ALT TAB ENTER\r\n");
        s.push_str(";   BACKSPACE INS DEL HOME END PGUP PGDN CAPSLOCK NUM0-NUM9 NUM+ NUM- NUM* NUM/ NUM. and ; = , - . / ` [ \\ ] '\r\n");
        s.push_str(";   Mouse buttons take an action name or none. mouse_sensitivity is 1-16 (8 = Descent's default). invert_pitch flips both.\r\n");
        for (k, v) in self.controls.pairs() {
            s.push_str(&k);
            s.push('=');
            s.push_str(&v);
            s.push_str("\r\n");
        }
        s
    }

    /// One line for RESULT.TXT (the hardware; the key bindings stay in the file).
    pub fn summary(&self) -> String {
        let mut s = String::new();
        let mouse = [(String::from("mouse"), format!("{}", b01(self.controls.mouse)))];
        for (i, (k, v)) in self.pairs().into_iter().chain(mouse).enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(&k);
            s.push('=');
            s.push_str(&v);
        }
        s
    }

    fn pairs(&self) -> Vec<(String, String)> {
        let display = match &self.display {
            Display::Auto => String::from("auto"),
            Display::Device { guid, name } => format!("{} {}", guid_text(guid), one_line(name)),
        };
        let sound = match &self.sound {
            Sound::Default => String::from("default"),
            Sound::WaveOut => String::from("waveout"),
            Sound::None => String::from("none"),
            Sound::DirectSound { guid, name } => format!("{} {}", guid_text(guid), one_line(name)),
        };
        let music = match &self.music {
            Music::Mapper => String::from("mapper"),
            Music::None => String::from("none"),
            Music::Device { index, name } => format!("{} {}", index, one_line(name)),
        };
        [
            ("display", display),
            ("resolution", format!("{}x{}", self.width, self.height)),
            ("bits", format!("{}", self.bits)),
            ("cockpit", format!("{}", b01(self.cockpit))),
            ("briefings", format!("{}", b01(self.briefings))),
            ("sound", sound),
            ("rate", format!("{}", self.rate)),
            ("music", music),
            ("joystick", format!("{}", b01(self.joystick))),
            ("invert_pitch", format!("{}", b01(self.invert_pitch))),
        ]
        .into_iter()
        .chain(self.proxy.map(|a| ("proxy", ipv4_text(a))))
        .map(|(k, v)| (String::from(k), v))
        .collect()
    }

    // ------------------------------------------------------------------ device lookup

    /// The configured display device in this machine's Direct3D list (`(guid, name)` per
    /// device): by GUID, else by name. `None` = automatic (configured so, or not found:
    /// then the note says why).
    pub fn find_display(&self, devs: &[([u8; 16], &str)]) -> (Option<usize>, Option<String>) {
        let Display::Device { guid, name } = &self.display else { return (None, None) };
        if let Some(i) = devs.iter().position(|d| d.0 == *guid) {
            return (Some(i), None);
        }
        if let Some(i) = devs.iter().position(|d| d.1.eq_ignore_ascii_case(name)) {
            return (Some(i), Some(format!("display device {} \"{}\" found by name only", guid_text(guid), name)));
        }
        (None, Some(format!("display device \"{}\" {} is not on this machine: using the automatic choice", name, guid_text(guid))))
    }

    /// The configured sound output in this machine's DirectSound list (`(guid, name)`, the
    /// primary device with no GUID): by GUID, else by name (a re-installed driver gets a new
    /// GUID), else Windows' default.
    pub fn find_sound(&self, devs: &[(Option<[u8; 16]>, &str)]) -> (SoundChoice, Option<String>) {
        match &self.sound {
            Sound::Default => (SoundChoice::Default, None),
            Sound::WaveOut => (SoundChoice::WaveOut, None),
            Sound::None => (SoundChoice::None, None),
            Sound::DirectSound { guid, name } => {
                if let Some(i) = devs.iter().position(|d| d.0 == Some(*guid)) {
                    return (SoundChoice::DirectSound(i), None);
                }
                if let Some(i) = devs.iter().position(|d| d.0.is_some() && d.1.eq_ignore_ascii_case(name)) {
                    return (SoundChoice::DirectSound(i), Some(format!("sound device \"{}\" found by name (new GUID)", name)));
                }
                (SoundChoice::Default, Some(format!("sound device \"{}\" {} is not on this machine: using Windows' default", name, guid_text(guid))))
            }
        }
    }

    /// The configured music device among this machine's MIDI out names: the same index with
    /// the same name, else the name at another index, else the MIDI mapper.
    pub fn find_music(&self, devs: &[&str]) -> (MusicChoice, Option<String>) {
        match &self.music {
            Music::Mapper => (MusicChoice::Mapper, None),
            Music::None => (MusicChoice::None, None),
            Music::Device { index, name } => {
                if devs.get(*index as usize).is_some_and(|d| d.eq_ignore_ascii_case(name) || name.is_empty()) {
                    return (MusicChoice::Device(*index), None);
                }
                if let Some(i) = devs.iter().position(|d| d.eq_ignore_ascii_case(name)) {
                    return (MusicChoice::Device(i as u32), Some(format!("MIDI device \"{}\" is now number {}", name, i)));
                }
                (MusicChoice::Mapper, Some(format!("MIDI device {} \"{}\" is not on this machine: using the MIDI mapper", index, name)))
            }
        }
    }
}


// ------------------------------------------------------------------ controls

/// A player action with a key binding (`key_<name>=` in ASCENT.CFG): Descent's control
/// list, less the ones the game has no use for yet. Weapon selection (1-0), the automap
/// (Tab), the HUD (F3), screenshots (F12) and Esc are fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Forward,
    Reverse,
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
    PitchUp,
    PitchDown,
    TurnLeft,
    TurnRight,
    BankLeft,
    BankRight,
    /// Double thrust while held (the platform's "fast" key).
    Fast,
    FirePrimary,
    FireSecondary,
    Flare,
    Bomb,
}

pub const N_ACTIONS: usize = 17;

impl Action {
    pub const ALL: [Action; N_ACTIONS] = [
        Action::Forward,
        Action::Reverse,
        Action::SlideLeft,
        Action::SlideRight,
        Action::SlideUp,
        Action::SlideDown,
        Action::PitchUp,
        Action::PitchDown,
        Action::TurnLeft,
        Action::TurnRight,
        Action::BankLeft,
        Action::BankRight,
        Action::Fast,
        Action::FirePrimary,
        Action::FireSecondary,
        Action::Flare,
        Action::Bomb,
    ];

    /// The ASCENT.CFG name (`key_<name>`, `mouse_left=<name>`).
    pub fn name(self) -> &'static str {
        match self {
            Action::Forward => "forward",
            Action::Reverse => "reverse",
            Action::SlideLeft => "slide_left",
            Action::SlideRight => "slide_right",
            Action::SlideUp => "slide_up",
            Action::SlideDown => "slide_down",
            Action::PitchUp => "pitch_up",
            Action::PitchDown => "pitch_down",
            Action::TurnLeft => "turn_left",
            Action::TurnRight => "turn_right",
            Action::BankLeft => "bank_left",
            Action::BankRight => "bank_right",
            Action::Fast => "fast",
            Action::FirePrimary => "fire_primary",
            Action::FireSecondary => "fire_secondary",
            Action::Flare => "flare",
            Action::Bomb => "bomb",
        }
    }

    pub fn parse(s: &str) -> Option<Action> {
        let s = s.trim().to_ascii_lowercase();
        Action::ALL.iter().copied().find(|a| a.name() == s)
    }

    /// Default keys: WASD moves, arrows look (up = look up), Q/E roll, numpad as Descent
    /// laid it out, Shift fast, Ctrl / Space fire, F flare, B bomb.
    fn default_keys(self) -> [u8; 2] {
        match self {
            Action::Forward => [b'W', 0],
            Action::Reverse => [b'S', 0],
            Action::SlideLeft => [b'A', VK_NUMPAD1],
            Action::SlideRight => [b'D', VK_NUMPAD3],
            Action::SlideUp => [VK_SUBTRACT, 0],
            Action::SlideDown => [VK_ADD, 0],
            Action::PitchUp => [VK_UP, VK_NUMPAD8],
            Action::PitchDown => [VK_DOWN, VK_NUMPAD2],
            Action::TurnLeft => [VK_LEFT, VK_NUMPAD4],
            Action::TurnRight => [VK_RIGHT, VK_NUMPAD6],
            Action::BankLeft => [b'Q', VK_NUMPAD7],
            Action::BankRight => [b'E', VK_NUMPAD9],
            Action::Fast => [VK_SHIFT, 0],
            Action::FirePrimary => [VK_CONTROL, 0],
            Action::FireSecondary => [VK_SPACE, 0],
            Action::Flare => [b'F', 0],
            Action::Bomb => [b'B', 0],
        }
    }
}

const VK_BACK: u8 = 0x08;
const VK_TAB: u8 = 0x09;
const VK_RETURN: u8 = 0x0D;
const VK_SHIFT: u8 = 0x10;
const VK_CONTROL: u8 = 0x11;
const VK_MENU: u8 = 0x12;
const VK_CAPITAL: u8 = 0x14;
const VK_SPACE: u8 = 0x20;
const VK_PRIOR: u8 = 0x21;
const VK_NEXT: u8 = 0x22;
const VK_END: u8 = 0x23;
const VK_HOME: u8 = 0x24;
const VK_LEFT: u8 = 0x25;
const VK_UP: u8 = 0x26;
const VK_RIGHT: u8 = 0x27;
const VK_DOWN: u8 = 0x28;
const VK_INSERT: u8 = 0x2D;
const VK_DELETE: u8 = 0x2E;
const VK_NUMPAD0: u8 = 0x60;
const VK_NUMPAD1: u8 = 0x61;
const VK_NUMPAD2: u8 = 0x62;
const VK_NUMPAD3: u8 = 0x63;
const VK_NUMPAD4: u8 = 0x64;
const VK_NUMPAD6: u8 = 0x66;
const VK_NUMPAD7: u8 = 0x67;
const VK_NUMPAD8: u8 = 0x68;
const VK_NUMPAD9: u8 = 0x69;
const VK_MULTIPLY: u8 = 0x6A;
const VK_ADD: u8 = 0x6B;
const VK_SUBTRACT: u8 = 0x6D;
const VK_DECIMAL: u8 = 0x6E;
const VK_DIVIDE: u8 = 0x6F;

/// Key names for ASCENT.CFG (letters and digits are themselves; `F1`..`F12`).
/// Windows 95's `GetAsyncKeyState` does not tell left from right Shift/Ctrl/Alt, so
/// there are no `LSHIFT`-style names.
const KEY_NAMES: &[(&str, u8)] = &[
    ("BACKSPACE", VK_BACK),
    ("TAB", VK_TAB),
    ("ENTER", VK_RETURN),
    ("SHIFT", VK_SHIFT),
    ("CTRL", VK_CONTROL),
    ("ALT", VK_MENU),
    ("CAPSLOCK", VK_CAPITAL),
    ("SPACE", VK_SPACE),
    ("PGUP", VK_PRIOR),
    ("PGDN", VK_NEXT),
    ("END", VK_END),
    ("HOME", VK_HOME),
    ("LEFT", VK_LEFT),
    ("UP", VK_UP),
    ("RIGHT", VK_RIGHT),
    ("DOWN", VK_DOWN),
    ("INS", VK_INSERT),
    ("DEL", VK_DELETE),
    ("NUM0", VK_NUMPAD0),
    ("NUM1", VK_NUMPAD1),
    ("NUM2", VK_NUMPAD2),
    ("NUM3", VK_NUMPAD3),
    ("NUM4", VK_NUMPAD4),
    ("NUM5", 0x65),
    ("NUM6", VK_NUMPAD6),
    ("NUM7", VK_NUMPAD7),
    ("NUM8", VK_NUMPAD8),
    ("NUM9", VK_NUMPAD9),
    ("NUM*", VK_MULTIPLY),
    ("NUM+", VK_ADD),
    ("NUM-", VK_SUBTRACT),
    ("NUM.", VK_DECIMAL),
    ("NUM/", VK_DIVIDE),
    (";", 0xBA),
    ("=", 0xBB),
    (",", 0xBC),
    ("-", 0xBD),
    (".", 0xBE),
    ("/", 0xBF),
    ("`", 0xC0),
    ("[", 0xDB),
    ("\\", 0xDC),
    ("]", 0xDD),
    ("'", 0xDE),
];

/// A key's ASCENT.CFG name (`None` for 0 and codes without one).
pub fn key_name(vk: u8) -> Option<String> {
    match vk {
        0 => None,
        b'0'..=b'9' | b'A'..=b'Z' => Some(String::from(vk as char)),
        0x70..=0x7B => Some(format!("F{}", vk - 0x70 + 1)),
        _ => KEY_NAMES.iter().find(|(_, k)| *k == vk).map(|(n, _)| String::from(*n)),
    }
}

/// Parses `key_name`'s form (any case).
pub fn parse_key(s: &str) -> Option<u8> {
    let s = s.trim().to_ascii_uppercase();
    let b = s.as_bytes();
    match b {
        [c @ (b'0'..=b'9' | b'A'..=b'Z')] => Some(*c),
        [b'F', rest @ ..] if !rest.is_empty() && rest.iter().all(u8::is_ascii_digit) => {
            let n: u8 = s[1..].parse().ok()?;
            (1..=12).contains(&n).then(|| 0x70 + n - 1)
        }
        _ => KEY_NAMES.iter().find(|(n, _)| *n == s).map(|(_, k)| *k),
    }
}

/// The player's controls: up to two keys per action, and the mouse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controls {
    /// Virtual-key codes per `Action::ALL` entry; 0 = unbound.
    pub keys: [[u8; 2]; N_ACTIONS],
    pub mouse: bool,
    /// 1..=16; Descent's 8 is one full turn rate per 35 counts in a 1/30 s frame.
    pub mouse_sensitivity: u8,
    /// Left, right and middle button actions.
    pub mouse_buttons: [Option<Action>; 3],
}

impl Default for Controls {
    fn default() -> Self {
        Controls {
            keys: Action::ALL.map(Action::default_keys),
            mouse: true,
            mouse_sensitivity: 8,
            mouse_buttons: [Some(Action::FirePrimary), Some(Action::FireSecondary), Some(Action::Flare)],
        }
    }
}

const MOUSE_BUTTON_KEYS: [&str; 3] = ["mouse_left", "mouse_right", "mouse_middle"];

impl Controls {
    pub fn keys_of(&self, a: Action) -> [u8; 2] {
        self.keys[Action::ALL.iter().position(|&x| x == a).unwrap_or(0)]
    }

    /// Handles one ASCENT.CFG line; `None` when the key is not a control.
    fn set(&mut self, key: &str, v: &str) -> Option<bool> {
        if let Some(name) = key.strip_prefix("key_") {
            let a = Action::parse(name)?;
            let i = Action::ALL.iter().position(|&x| x == a)?;
            let mut keys = [0u8; 2];
            let mut n = 0;
            for part in v.split(',').map(str::trim).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("none")) {
                match parse_key(part) {
                    Some(k) if n < 2 => {
                        keys[n] = k;
                        n += 1;
                    }
                    _ => return Some(false),
                }
            }
            self.keys[i] = keys;
            return Some(true);
        }
        if let Some(i) = MOUSE_BUTTON_KEYS.iter().position(|k| *k == key) {
            if v.eq_ignore_ascii_case("none") || v.is_empty() {
                self.mouse_buttons[i] = None;
                return Some(true);
            }
            return Some(match Action::parse(v) {
                Some(a) => {
                    self.mouse_buttons[i] = Some(a);
                    true
                }
                None => false,
            });
        }
        match key {
            "mouse" => Some(match parse_bool(v) {
                Some(b) => {
                    self.mouse = b;
                    true
                }
                None => false,
            }),
            "mouse_sensitivity" => Some(match v.parse::<u8>() {
                Ok(s @ 1..=16) => {
                    self.mouse_sensitivity = s;
                    true
                }
                _ => false,
            }),
            _ => None,
        }
    }

    fn pairs(&self) -> Vec<(String, String)> {
        let mut out = vec![("mouse".into(), format!("{}", b01(self.mouse))), ("mouse_sensitivity".into(), format!("{}", self.mouse_sensitivity))];
        for (k, a) in MOUSE_BUTTON_KEYS.iter().zip(self.mouse_buttons) {
            out.push((String::from(*k), String::from(a.map_or("none", Action::name))));
        }
        for (a, keys) in Action::ALL.iter().zip(self.keys) {
            let names: Vec<String> = keys.iter().filter_map(|&k| key_name(k)).collect();
            out.push((format!("key_{}", a.name()), if names.is_empty() { String::from("none") } else { names.join(",") }));
        }
        out
    }
}

// ------------------------------------------------------------------ Win32 glue (not host-tested)

#[cfg(not(test))]
pub use glue::*;

#[cfg(not(test))]
mod glue {
    use super::*;
    use crate::audio::AudioConfig;
    use crate::gfx_d3d::{DevKind, DeviceInfo};

    pub fn path() -> Vec<u8> {
        crate::path_in(&crate::exe_dir(), FILE_NAME)
    }

    pub fn exists() -> bool {
        crate::read_file(&path()).is_ok()
    }

    /// Reads ASCENT.CFG next to the EXE: `(config, lines for RESULT.TXT)`.
    pub fn load() -> (Config, Vec<String>) {
        match crate::read_file(&path()) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let (c, mut notes) = Config::parse(&text);
                notes.insert(0, format!("Config: ASCENT.CFG: {}", c.summary()));
                (c, notes)
            }
            Err(_) => {
                let c = Config::default();
                (c.clone(), alloc::vec![format!("Config: no ASCENT.CFG (run ASCENT95 /setup), defaults: {}", c.summary())])
            }
        }
    }

    /// Loads and logs (for `/play` and `/fly`).
    pub fn load_logged() -> Config {
        let (c, lines) = load();
        for l in &lines {
            log!("{}", l);
        }
        c
    }

    pub fn save(c: &Config) -> bool {
        crate::write_file(&path(), c.to_text().as_bytes())
    }

    pub fn guid_bytes(g: &crate::dx::GUID) -> [u8; 16] {
        // SAFETY: GUID is #[repr(C)] u32, u16, u16, [u8; 8]: 16 bytes, Windows' layout.
        unsafe { core::mem::transmute::<crate::dx::GUID, [u8; 16]>(*g) }
    }

    /// The device kind to force for the configured display device (`None` = automatic).
    /// Callers apply it only when the command line has no `/dev:`.
    pub fn display_kind(c: &Config, devs: &[DeviceInfo]) -> Option<DevKind> {
        let list: Vec<([u8; 16], &str)> = devs.iter().map(|d| (guid_bytes(&d.guid), d.name.as_str())).collect();
        let (i, note) = c.find_display(&list);
        if let Some(n) = note {
            log!("Config: {}", n);
        }
        let i = i?;
        log!("Config: display device {} \"{}\"", devs[i].kind.name(), devs[i].name);
        Some(devs[i].kind)
    }

    /// The audio settings: ASCENT.CFG first (resolved against the devices present), then
    /// the command line on top.
    pub fn audio_config(c: &Config, cmdline: &[u8]) -> AudioConfig {
        let mut a = AudioConfig { rate: c.rate, ..AudioConfig::default() };
        match c.sound {
            Sound::DirectSound { .. } => {
                let ds = crate::audio::ds_devices();
                let list: Vec<(Option<[u8; 16]>, &str)> = ds.iter().map(|d| (d.0, d.1.as_str())).collect();
                let (choice, note) = c.find_sound(&list);
                if let Some(n) = note {
                    log!("Config: {}", n);
                }
                if let SoundChoice::DirectSound(i) = choice {
                    a.ds_device = Some(i as u32);
                }
            }
            Sound::WaveOut => a.dsound = false,
            Sound::None => a.sfx = false,
            Sound::Default => {}
        }
        match c.music {
            Music::Device { .. } => {
                let midi = crate::audio::devices().1;
                let names: Vec<&str> = midi.iter().map(|s| s.as_str()).collect();
                let (choice, note) = c.find_music(&names);
                if let Some(n) = note {
                    log!("Config: {}", n);
                }
                if let MusicChoice::Device(i) = choice {
                    a.midi_device = Some(i);
                }
            }
            Music::None => a.music = false,
            Music::Mapper => {}
        }
        a.apply_cmdline(cmdline);
        a
    }
}
