//! The high-score table (`scores.c`): ten entries in `DESCENT.HI` next to the exe, in
//! Descent's own file layout so a table from the original game reads here and ours reads
//! there. `"DHS"`, a version byte, a 50-byte "cool saying" (the leader's), then ten
//! packed 24-byte entries: name (8 + NUL), score, starting and ending level (secret
//! levels negative), difficulty, kill and hostage ratios in percent, seconds played.
//!
//! The top half is plain `core` + `alloc` (host-tested by
//! `tools/host-viewer/tests/win95_scores.rs`); the file I/O at the bottom is not built there.

use alloc::string::String;
use alloc::vec::Vec;

pub const FILE_NAME: &str = "DESCENT.HI";
pub const MAX_SCORES: usize = 10;
pub const NAME_LEN: usize = 8;
pub const SAYING_LEN: usize = 45;
const COOL_MESSAGE_LEN: usize = 50;
const ENTRY_LEN: usize = 24;
const FILE_LEN: usize = 3 + 1 + COOL_MESSAGE_LEN + MAX_SCORES * ENTRY_LEN;

/// One table row (`stats_info`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Entry {
    pub name: String,
    pub score: i32,
    pub starting_level: i8,
    pub ending_level: i8,
    /// 0 Trainee .. 4 Insane.
    pub diff_level: u8,
    /// Robots killed over robots met, in percent.
    pub kill_ratio: i16,
    pub hostage_ratio: i16,
    pub seconds: i32,
}

impl Entry {
    /// "3-7", "S1-7": the levels column.
    pub fn levels_text(&self) -> String {
        let l = |n: i8| if n < 0 { alloc::format!("S{}", -n) } else { alloc::format!("{}", n) };
        if self.starting_level == 0 && self.ending_level == 0 {
            String::new()
        } else {
            alloc::format!("{}-{}", l(self.starting_level), l(self.ending_level))
        }
    }

    /// "1:23:45" or "23:45".
    pub fn time_text(&self) -> String {
        let (h, m, s) = (self.seconds / 3600, self.seconds % 3600 / 60, self.seconds % 60);
        if h > 0 {
            alloc::format!("{}:{:02}:{:02}", h, m, s)
        } else {
            alloc::format!("{}:{:02}", m, s)
        }
    }
}

/// The whole table (`all_scores`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scores {
    pub saying: String,
    pub entries: Vec<Entry>,
}

impl Default for Scores {
    fn default() -> Self {
        Scores { saying: String::from("No Comment"), entries: (0..MAX_SCORES).map(|_| Entry::default()).collect() }
    }
}

/// A NUL-terminated field as text (bytes outside printable ASCII dropped).
fn c_text(b: &[u8]) -> String {
    b.iter().take_while(|&&c| c != 0).filter(|c| c.is_ascii_graphic() || **c == b' ').map(|&c| c as char).collect()
}

fn put_c_text(out: &mut Vec<u8>, s: &str, len: usize) {
    let mut n = 0;
    for &c in s.as_bytes().iter().take(len - 1) {
        out.push(if c.is_ascii_graphic() || c == b' ' { c } else { b'?' });
        n += 1;
    }
    out.extend(core::iter::repeat_n(0u8, len - n));
}

impl Scores {
    /// Reads a DESCENT.HI; anything short or wrong gives `None`.
    pub fn parse(b: &[u8]) -> Option<Scores> {
        if b.len() < FILE_LEN || &b[0..3] != b"DHS" || b[3] != 1 {
            return None;
        }
        let saying = c_text(&b[4..4 + COOL_MESSAGE_LEN]);
        let mut entries = Vec::with_capacity(MAX_SCORES);
        for i in 0..MAX_SCORES {
            let e = &b[54 + i * ENTRY_LEN..54 + (i + 1) * ENTRY_LEN];
            let i32_at = |o: usize| i32::from_le_bytes([e[o], e[o + 1], e[o + 2], e[o + 3]]);
            let i16_at = |o: usize| i16::from_le_bytes([e[o], e[o + 1]]);
            entries.push(Entry {
                name: c_text(&e[0..9]),
                score: i32_at(9),
                starting_level: e[13] as i8,
                ending_level: e[14] as i8,
                diff_level: e[15].min(4),
                kill_ratio: i16_at(16),
                hostage_ratio: i16_at(18),
                seconds: i32_at(20),
            });
        }
        Some(Scores { saying, entries })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FILE_LEN);
        out.extend_from_slice(b"DHS");
        out.push(1);
        put_c_text(&mut out, &self.saying, COOL_MESSAGE_LEN);
        for i in 0..MAX_SCORES {
            let e = self.entries.get(i).cloned().unwrap_or_default();
            put_c_text(&mut out, &e.name, 9);
            out.extend_from_slice(&e.score.to_le_bytes());
            out.push(e.starting_level as u8);
            out.push(e.ending_level as u8);
            out.push(e.diff_level);
            out.extend_from_slice(&e.kill_ratio.to_le_bytes());
            out.extend_from_slice(&e.hostage_ratio.to_le_bytes());
            out.extend_from_slice(&e.seconds.to_le_bytes());
        }
        out
    }

    /// Where `score` would go (`scores_maybe_add_player`: above the first entry it beats).
    pub fn position(&self, score: i32) -> Option<usize> {
        self.entries.iter().position(|e| score > e.score)
    }

    /// Puts `e` at `pos`, everyone below moving down one; the last entry drops off.
    pub fn insert(&mut self, pos: usize, e: Entry) {
        let pos = pos.min(MAX_SCORES - 1);
        self.entries.insert(pos, e);
        self.entries.truncate(MAX_SCORES);
    }
}

/// "1st", "2nd", ... (`TXT_1ST`..`TXT_10TH`).
pub fn placement(pos: usize) -> &'static str {
    ["1st", "2nd", "3rd", "4th", "5th", "6th", "7th", "8th", "9th", "10th"][pos.min(9)]
}

/// What one game adds up to (Descent's `Players[].num_kills_total` and friends), kept by
/// the game loop and turned into an `Entry` at the end.
#[derive(Clone, Debug, Default)]
pub struct GameStats {
    pub starting_level: i8,
    pub ending_level: i8,
    pub kills: u32,
    pub robots: u32,
    pub hostages_rescued: u32,
    pub hostages: u32,
    pub seconds: f32,
}

impl GameStats {
    pub fn entry(&self, name: &str, score: i32, difficulty: u8) -> Entry {
        let ratio = |a: u32, b: u32| if b > 0 { (a * 100 / b).min(100) as i16 } else { 0 };
        Entry {
            name: String::from(name),
            score,
            starting_level: self.starting_level,
            ending_level: self.ending_level,
            diff_level: difficulty.min(4),
            kill_ratio: ratio(self.kills, self.robots),
            hostage_ratio: ratio(self.hostages_rescued, self.hostages),
            seconds: self.seconds as i32,
        }
    }
}

// ------------------------------------------------------------------ file I/O (not host-tested)

#[cfg(not(test))]
pub use glue::*;

#[cfg(not(test))]
mod glue {
    use super::*;

    fn path() -> Vec<u8> {
        crate::path_in(&crate::exe_dir(), FILE_NAME)
    }

    /// The table on disk, or the empty one.
    pub fn load() -> Scores {
        match crate::read_file(&path()) {
            Ok(b) => Scores::parse(&b).unwrap_or_default(),
            Err(_) => Scores::default(),
        }
    }

    pub fn save(s: &Scores) -> bool {
        crate::write_file(&path(), &s.to_bytes())
    }
}
