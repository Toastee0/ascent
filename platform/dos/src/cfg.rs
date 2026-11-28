//! `ASCENT.CFG` for the DOS build: the same file and format as the Win95 build's
//! (`platform/win95/src/config.rs`, whose plain-`core` half this ports), so a player's key
//! bindings, mouse and joystick settings carry over between the two executables in one
//! folder. `key=value` lines, CRLF, `;`/`#` comments, unknown keys ignored, a bad value
//! keeps its default with a note.
//!
//! The Windows-only settings (`display=`, `sound=`, `music=`, `bits=`, `proxy=`) are kept as
//! written and written back unchanged, so a DOS save never loses the Win95 setup. The DOS
//! build adds its own keys, which Win95 ignores:
//!
//! ```text
//! dos_sound=auto        | sb | none            (auto: the BLASTER variable, else none)
//! dos_music=auto        | opl | mpu | none     (auto: OPL3/OPL2 FM if one answers at 388h)
//! dos_joystick_cal=cx,cy,left,top,right,bottom   (raw game-port clocks; Options menu)
//! dos_ip=A.B.C.D  dos_mask=255.255.255.0  dos_gw=A.B.C.D   (multiplayer; none: DHCP)
//! ```
//!
//! Key codes stay Windows virtual-key codes in memory and in the file (`W`, `NUM8`,
//! `CTRL`...); `vk.rs` turns them into scan codes for the DOS keyboard handler.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub const FILE_NAME: &str = "ASCENT.CFG";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DosSound {
    Auto,
    Sb,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DosMusic {
    Auto,
    Opl,
    Mpu,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Win95's `display=`, `sound=`, `music=`, `bits=` values, verbatim.
    pub display: String,
    pub sound: String,
    pub music: String,
    pub bits: String,
    pub proxy: Option<String>,
    pub width: u32,
    pub height: u32,
    pub cockpit: bool,
    pub briefings: bool,
    pub rate: u32,
    pub joystick: bool,
    pub invert_pitch: bool,
    pub controls: Controls,
    pub dos_sound: DosSound,
    pub dos_music: DosMusic,
    pub joy_cal: Option<crate::joy::Cal>,
    /// Multiplayer address (`inet.rs`), verbatim; none: DHCP.
    pub dos_ip: Option<String>,
    pub dos_mask: Option<String>,
    pub dos_gw: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            display: String::from("auto"),
            sound: String::from("default"),
            music: String::from("mapper"),
            bits: String::from("16"),
            proxy: None,
            width: 640,
            height: 480,
            cockpit: false,
            briefings: true,
            rate: 22050,
            joystick: true,
            invert_pitch: false,
            controls: Controls::default(),
            dos_sound: DosSound::Auto,
            dos_music: DosMusic::Auto,
            joy_cal: None,
            dos_ip: None,
            dos_mask: None,
            dos_gw: None,
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "yes" | "on" | "true" => Some(true),
        "0" | "no" | "off" | "false" => Some(false),
        _ => None,
    }
}

fn b01(b: bool) -> u8 {
    u8::from(b)
}

impl Config {
    /// Parses ASCENT.CFG text; never fails (notes say what was not understood).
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
                "display" => c.display = String::from(v),
                "sound" => c.sound = String::from(v),
                "music" => c.music = String::from(v),
                "bits" => c.bits = String::from(v),
                "proxy" => c.proxy = (!v.is_empty() && lv != "none").then(|| String::from(v)),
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
                "rate" => match lv.parse::<u32>() {
                    Ok(r @ (11025 | 22050 | 44100)) => c.rate = r,
                    _ => bad = true,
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
                "dos_sound" => match lv.as_str() {
                    "auto" | "" => c.dos_sound = DosSound::Auto,
                    "sb" => c.dos_sound = DosSound::Sb,
                    "none" => c.dos_sound = DosSound::None,
                    _ => bad = true,
                },
                "dos_music" => match lv.as_str() {
                    "auto" | "" => c.dos_music = DosMusic::Auto,
                    "opl" | "fm" => c.dos_music = DosMusic::Opl,
                    "mpu" | "midi" => c.dos_music = DosMusic::Mpu,
                    "none" => c.dos_music = DosMusic::None,
                    _ => bad = true,
                },
                "dos_joystick_cal" => match crate::joy::Cal::parse(v) {
                    Some(cal) => c.joy_cal = Some(cal),
                    None if lv.is_empty() || lv == "none" => c.joy_cal = None,
                    None => bad = true,
                },
                "dos_ip" | "dos_mask" | "dos_gw" => {
                    let val = (!v.is_empty() && lv != "none").then(|| String::from(v));
                    if val.as_deref().is_some_and(|a| crate::pktdrv::parse_ip(a).is_none()) {
                        bad = true;
                    } else {
                        match key.as_str() {
                            "dos_ip" => c.dos_ip = val,
                            "dos_mask" => c.dos_mask = val,
                            _ => c.dos_gw = val,
                        }
                    }
                }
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

    /// The file's text (CRLF), the Win95 build's layout with the DOS keys after it.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str("; ASCENT.CFG: Ascent's setup. \"ASCENT95 /setup\" or the DOS Options menu writes it; you may edit it.\r\n");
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
        s.push_str("; DOS (ASCENT.EXE): dos_sound=auto, sb or none; dos_music=auto, opl, mpu or none; dos_joystick_cal from Options.\r\n");
        s.push_str("; DOS multiplayer: dos_ip=A.B.C.D dos_mask=255.255.255.0 dos_gw=A.B.C.D (left out: DHCP).\r\n");
        for (k, v) in self.dos_pairs() {
            s.push_str(&k);
            s.push('=');
            s.push_str(&v);
            s.push_str("\r\n");
        }
        s
    }

    /// One line for the log.
    pub fn summary(&self) -> String {
        let mut s = String::new();
        let extra = [(String::from("mouse"), format!("{}", b01(self.controls.mouse)))];
        for (i, (k, v)) in self.pairs().into_iter().chain(extra).chain(self.dos_pairs()).enumerate() {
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
        [
            ("display", self.display.clone()),
            ("resolution", format!("{}x{}", self.width, self.height)),
            ("bits", self.bits.clone()),
            ("cockpit", format!("{}", b01(self.cockpit))),
            ("briefings", format!("{}", b01(self.briefings))),
            ("sound", self.sound.clone()),
            ("rate", format!("{}", self.rate)),
            ("music", self.music.clone()),
            ("joystick", format!("{}", b01(self.joystick))),
            ("invert_pitch", format!("{}", b01(self.invert_pitch))),
        ]
        .into_iter()
        .chain(self.proxy.clone().map(|a| ("proxy", a)))
        .map(|(k, v)| (String::from(k), v))
        .collect()
    }

    fn dos_pairs(&self) -> Vec<(String, String)> {
        let snd = match self.dos_sound {
            DosSound::Auto => "auto",
            DosSound::Sb => "sb",
            DosSound::None => "none",
        };
        let mus = match self.dos_music {
            DosMusic::Auto => "auto",
            DosMusic::Opl => "opl",
            DosMusic::Mpu => "mpu",
            DosMusic::None => "none",
        };
        let mut v = vec![(String::from("dos_sound"), String::from(snd)), (String::from("dos_music"), String::from(mus))];
        if let Some(c) = self.joy_cal {
            v.push((String::from("dos_joystick_cal"), c.text()));
        }
        for (k, a) in [("dos_ip", &self.dos_ip), ("dos_mask", &self.dos_mask), ("dos_gw", &self.dos_gw)] {
            if let Some(a) = a {
                v.push((String::from(k), a.clone()));
            }
        }
        v
    }
}

// ------------------------------------------------------------------ controls (as Win95)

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

    /// The Win95 build's defaults (WASD, arrows, Q/E, the numpad as Descent laid it out).
    fn default_keys(self) -> [u8; 2] {
        use crate::vk::*;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controls {
    /// Virtual-key codes per `Action::ALL` entry; 0 = unbound.
    pub keys: [[u8; 2]; N_ACTIONS],
    pub mouse: bool,
    pub mouse_sensitivity: u8,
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

    fn set(&mut self, key: &str, v: &str) -> Option<bool> {
        if let Some(name) = key.strip_prefix("key_") {
            let a = Action::parse(name)?;
            let i = Action::ALL.iter().position(|&x| x == a)?;
            let mut keys = [0u8; 2];
            let mut n = 0;
            for part in v.split(',').map(str::trim).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("none")) {
                match crate::vk::parse_key(part) {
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
            let names: Vec<String> = keys.iter().filter_map(|&k| crate::vk::key_name(k)).collect();
            out.push((format!("key_{}", a.name()), if names.is_empty() { String::from("none") } else { names.join(",") }));
        }
        out
    }
}

// ------------------------------------------------------------------ file I/O

/// ASCENT.CFG next to the EXE.
pub fn path() -> String {
    format!("{}{}", crate::dos::exe_dir(), FILE_NAME)
}

/// The config on disk (or the defaults), with lines for the log.
pub fn load() -> (Config, Vec<String>) {
    match crate::dos::File::open(&path()).and_then(|mut f| f.read_to_vec()) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let (c, mut notes) = Config::parse(&text);
            notes.insert(0, format!("Config: {}: {}", path(), c.summary()));
            (c, notes)
        }
        Err(_) => {
            let c = Config::default();
            (c.clone(), vec![format!("Config: no {} (defaults): {}", path(), c.summary())])
        }
    }
}

/// ASCENT.CFG is there (else `/NV1FLY` keeps Descent's own DOS keys).
pub fn exists() -> bool {
    crate::dos::File::open(&path()).is_ok()
}

impl Controls {
    /// Descent's DOS keyboard, as `/NV1FLY` had it before ASCENT.CFG: arrows pitch (up =
    /// nose down) and turn, A/Z forward/back, Q/E or numpad 7/9 bank, numpad 1/3 slide,
    /// numpad +/- up/down, Shift faster; Ctrl fires, Space the secondary, F flare, B bomb.
    pub fn descent_dos() -> Controls {
        use crate::vk::*;
        let mut c = Controls::default();
        let set = |c: &mut Controls, a: Action, k: [u8; 2]| c.keys[Action::ALL.iter().position(|&x| x == a).unwrap_or(0)] = k;
        set(&mut c, Action::Forward, [b'A', 0]);
        set(&mut c, Action::Reverse, [b'Z', 0]);
        set(&mut c, Action::SlideLeft, [VK_NUMPAD1, 0]);
        set(&mut c, Action::SlideRight, [VK_NUMPAD3, 0]);
        set(&mut c, Action::SlideUp, [VK_ADD, 0]);
        set(&mut c, Action::SlideDown, [VK_SUBTRACT, 0]);
        set(&mut c, Action::PitchDown, [VK_UP, 0]);
        set(&mut c, Action::PitchUp, [VK_DOWN, 0]);
        set(&mut c, Action::TurnLeft, [VK_LEFT, 0]);
        set(&mut c, Action::TurnRight, [VK_RIGHT, 0]);
        set(&mut c, Action::BankLeft, [b'Q', VK_NUMPAD7]);
        set(&mut c, Action::BankRight, [b'E', VK_NUMPAD9]);
        c
    }
}

pub fn save(c: &Config) -> bool {
    crate::dosfile::write_file(&path(), c.to_text().as_bytes()).is_ok()
}

/// Round-trip and Win95-compatibility checks for the self-tests.
pub fn self_test() -> (bool, String) {
    let w95 = "display={12345678-1234-1234-1234-123456789ABC} NVIDIA NV1\r\nresolution=640x400\r\nbits=16\r\nsound=waveout\r\nmusic=0 SB16 MIDI\r\nproxy=192.168.1.20\r\n\
               key_forward=I\r\nkey_fire_primary=CTRL,NUM0\r\nmouse_left=bomb\r\nmouse_sensitivity=12\r\ninvert_pitch=1\r\nkey_bomb=nonsense\r\ndos_music=mpu\r\ndos_joystick_cal=500,400,100,80,900,760\r\n";
    let (c, notes) = Config::parse(w95);
    let again = Config::parse(&c.to_text()).0;
    let ok = c == again
        && c.controls.keys_of(Action::Forward) == [b'I', 0]
        && c.controls.keys_of(Action::FirePrimary) == [crate::vk::VK_CONTROL, crate::vk::VK_NUMPAD0]
        && c.controls.keys_of(Action::Bomb) == [b'B', 0]
        && c.controls.mouse_buttons[0] == Some(Action::Bomb)
        && c.controls.mouse_sensitivity == 12
        && c.invert_pitch
        && (c.width, c.height) == (640, 400)
        && c.display.starts_with("{12345678")
        && c.music == "0 SB16 MIDI"
        && c.dos_music == DosMusic::Mpu
        && c.joy_cal.is_some()
        && notes.len() == 1;
    (ok, format!("{} notes ({}); round trip {}", notes.len(), notes.first().map_or("", |s| s.as_str()), if c == again { "equal" } else { "DIFFERS" }))
}
