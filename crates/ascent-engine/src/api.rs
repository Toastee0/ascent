//! The engine's plain-data interface to platforms, audio (track B) and the HUD (track C).
//! Nothing here allocates: messages are fixed-size byte buffers, events are `Copy`.

use ascent_render::math::Vec3;

/// One frame of player controls. Axes are -1..1 (values up to 2 act as a boost, used by
/// the platform's "fast" key); see `Game::step`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Input {
    /// Thrust along the ship's right, up and forward axes.
    pub thrust: Vec3,
    /// Rotation: x = pitch (> 0 nose down), y = heading (> 0 turn right),
    /// z = bank (> 0 right wing down). Descent halves the keyboard pitch rate.
    pub rotate: Vec3,
    pub fire_primary: bool,
    pub fire_secondary: bool,
    pub flare: bool,
    pub bomb: bool,
    /// Weapon selection: 0 none, 1..=5 primary 1-5 (Descent's keys 1-5), 6..=10
    /// secondary 1-5 (keys 6-0). Held values are debounced inside `Game`.
    pub select: u8,
}

/// Longest HUD message, in bytes (Descent's HUD lines are about this long).
pub const MESSAGE_LEN: usize = 48;

/// A short ASCII text (HUD message) without allocation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Text {
    pub bytes: [u8; MESSAGE_LEN],
    pub len: u8,
}

impl Default for Text {
    fn default() -> Self {
        Text { bytes: [0; MESSAGE_LEN], len: 0 }
    }
}

impl Text {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl core::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &c in s.as_bytes() {
            if usize::from(self.len) < MESSAGE_LEN {
                self.bytes[usize::from(self.len)] = c;
                self.len += 1;
            }
        }
        Ok(())
    }
}

impl core::fmt::Debug for Text {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// Builds a `Text` like `format!` (truncated to `MESSAGE_LEN`).
#[macro_export]
macro_rules! text {
    ($($arg:tt)*) => {{
        let mut t = $crate::api::Text::default();
        let _ = core::fmt::Write::write_fmt(&mut t, format_args!($($arg)*));
        t
    }};
}

/// Primary weapons (Descent 1 order).
pub const PRIMARY_NAMES: [&str; 5] = ["Laser", "Vulcan", "Spreadfire", "Plasma", "Fusion"];
/// Secondary weapons (Descent 1 order).
pub const SECONDARY_NAMES: [&str; 5] = ["Concussion", "Homing", "Proximity", "Smart", "Mega"];

/// Key flags (`HudState::keys`, `PlayerState::flags`), Descent's `PLAYER_FLAGS_*_KEY`.
pub mod keys {
    pub const BLUE: u8 = 2;
    pub const RED: u8 = 4;
    pub const GOLD: u8 = 8;
}

/// Keys of looping sounds (`Event::Loop`), shared by the engine and the platform so
/// neither can collide with the other's.
pub mod loop_key {
    /// A wall's effect-clip hum (the platform starts these from the level data).
    pub const fn side(seg: u16, side: u8) -> u32 {
        (seg as u32) << 3 | side as u32
    }
    /// The boss's roar, linked to the boss.
    pub const BOSS_ROAR: u32 = 1 << 24;
}

/// Everything the HUD shows, filled by `Game::hud`. Plain data, `Copy`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HudState {
    /// 0..200 (Descent shows the integer part).
    pub shields: i32,
    pub energy: i32,
    pub score: i32,
    pub lives: i32,
    /// `keys::*` bits.
    pub keys: u8,
    /// Laser level 0..3 (shown as 1..4).
    pub laser_level: u8,
    pub quad_lasers: bool,
    /// Selected primary / secondary weapon (index into `PRIMARY_NAMES` / `SECONDARY_NAMES`).
    pub primary: u8,
    pub secondary: u8,
    /// Bit i: primary weapon i is owned (laser always).
    pub primaries_owned: u8,
    /// Vulcan rounds.
    pub vulcan_ammo: i32,
    /// Missiles/bombs per secondary weapon.
    pub secondary_ammo: [u8; 5],
    pub cloaked: bool,
    pub invulnerable: bool,
    /// Seconds of cloak / invulnerability left (0 when off).
    pub cloak_secs: f32,
    pub invuln_secs: f32,
    pub hostages_on_board: u16,
    pub hostages_rescued: u16,
    /// Current HUD message (empty when none), and seconds it has been shown.
    pub message: Text,
    pub message_age: f32,
    pub dead: bool,
    /// A robot's homing weapon is tracking the player (the cockpit's lock warning).
    pub homing_lock: bool,
    /// Descent's alternating missile gun counter: bit 0 says which side the next
    /// missile leaves from (the reticle's missile arrow).
    pub missile_gun: u8,
    /// Seconds since the level started.
    pub level_time: f32,
    /// The reactor countdown: seconds left ("T-n s"), or -1 while there is none.
    pub countdown: i32,
}

/// The end-of-level bonuses (`DoEndLevelScoreGlitz`), already added to the score.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bonus {
    pub shield: i32,
    pub energy: i32,
    pub hostage: i32,
    pub skill: i32,
    /// Every hostage of the level rescued.
    pub full_rescue: i32,
    pub total: i32,
}

/// Something that happened during `Game::step` (`Game::drain_events`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// Play Descent sound number `id` (index into the game's `Sounds[]` table, e.g. a
    /// powerup's `hit_sound`, a door's `open_sound`) at `pos` (world), volume 0..1.
    /// `pos == None`: a sound "in the player's head" (pickups, HUD).
    Sound { id: i16, pos: Option<Vec3>, volume: f32 },
    /// A looping sound (`digi_link_sound_to_object(..., forever)`): start it under `key`
    /// (see [`loop_key`]), or move it there if it is already running. Sent every tick
    /// the source moves; `max_distance` in world units (Descent's default is 256).
    Loop { key: u32, id: i16, pos: Vec3, volume: f32, max_distance: f32 },
    /// The looping sound under `key` ends (its source died or was shot out).
    LoopStop { key: u32 },
    /// A new HUD message (also in `HudState::message`).
    Message(Text),
    /// The level is over: the player flew through an exit trigger (`secret`: the
    /// secret exit) or died in the mine's blast; the bonuses are in the score.
    LevelEnd { secret: bool, bonus: Bonus },
    /// The countdown ran out: the player died in the blast (a life lost, no bonus).
    MineBlewUp,
    /// Shields fell below zero.
    Death,
    /// A powerup was collected (powerup id).
    Pickup { id: u8 },
    /// A door started opening.
    DoorOpening { segment: u16, side: u8 },
    /// A trigger switched on the robot generator in `segment` (the engine makes the
    /// robots itself, `Game::matcen_on`; this is for information).
    MatcenOn { segment: u16 },
    /// The player fired weapon `weapon` (Descent weapon id).
    Fired { weapon: u8 },
    /// A player weapon damaged robot type `robot` (`damage` shield points).
    RobotHit { robot: u8, damage: f32 },
    /// The player destroyed a robot (score awarded).
    RobotKilled { robot: u8, score: i32 },
    /// The reactor's shields ran out (track E runs the countdown).
    ReactorDestroyed,
    /// The player's ship was reset at the level start after dying (lives left).
    Respawn { lives: i32 },
    /// The player died with no lives left.
    GameOver,
}
