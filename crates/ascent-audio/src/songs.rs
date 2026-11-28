//! Song list: `descent.sng` (registered HOG) or DXX's built-in default (shareware).
//!
//! `descent.sng` has one song per line, `file.hmp <melodic bank> <drum bank>` (the banks
//! are for the OPL driver; only the first token is used). Order (Descent's `songs.h`):
//! title, briefing, end of level, end of game, credits, then the level songs; level `n`
//! (1-based) plays level song `(n - 1) % count`. Secret levels (negative numbers) use
//! `(-n - 1) % count`.
//!
//! Without `descent.sng` (the shareware HOG), the list is DXX's default:
//! `descent.hmp`, `briefing.hmp`, `endlevel.hmp`, `endgame.hmp`, `credits.hmp`, then
//! `game01.hmp`.. or, where that is missing, `game0.hmp`.. (shareware naming).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use ascent_formats::hog::Hog;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongId {
    Title,
    Briefing,
    EndLevel,
    EndGame,
    Credits,
    /// A level number: 1.. for normal levels, negative for secret levels.
    Level(i32),
}

#[derive(Debug, Clone, Default)]
pub struct SongList {
    /// Fixed songs, in `SongId` order (title .. credits).
    pub fixed: Vec<String>,
    pub levels: Vec<String>,
}

impl SongList {
    /// Parses `descent.sng` text.
    pub fn parse_sng(text: &[u8]) -> Self {
        let names: Vec<String> = text
            .split(|&c| c == b'\n' || c == b'\r')
            .filter_map(|l| {
                let l = core::str::from_utf8(l).ok()?;
                // Skip blank lines and the DOS end-of-file byte (0x1A) that ends the file.
                let first = l.split_whitespace().next().filter(|w| w.contains('.'))?;
                Some(first.to_ascii_lowercase())
            })
            .collect();
        let split = names.len().min(5);
        SongList { fixed: names[..split].to_vec(), levels: names[split..].to_vec() }
    }

    /// From the HOG: `descent.sng` if present, else the built-in default list of the
    /// `.hmp` files the HOG actually has.
    pub fn from_hog(hog: &Hog) -> Self {
        if let Some(sng) = hog.get("descent.sng") {
            return Self::parse_sng(sng);
        }
        let fixed = ["descent.hmp", "briefing.hmp", "endlevel.hmp", "endgame.hmp", "credits.hmp"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut levels = Vec::new();
        for i in 0..30 {
            let a = alloc::format!("game{:02}.hmp", i + 1);
            let b = alloc::format!("game{}.hmp", i);
            if hog.get(&a).is_some() {
                levels.push(a);
            } else if hog.get(&b).is_some() {
                levels.push(b);
            }
        }
        SongList { fixed, levels }
    }

    /// File name of a song, if the list has one.
    pub fn file(&self, id: SongId) -> Option<&str> {
        let s = match id {
            SongId::Title => self.fixed.first(),
            SongId::Briefing => self.fixed.get(1),
            SongId::EndLevel => self.fixed.get(2),
            SongId::EndGame => self.fixed.get(3),
            SongId::Credits => self.fixed.get(4),
            SongId::Level(n) => {
                if self.levels.is_empty() {
                    None
                } else {
                    let i = if n > 0 { n - 1 } else { -n - 1 }.max(0) as usize;
                    self.levels.get(i % self.levels.len())
                }
            }
        };
        s.map(|s| s.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sng_and_wraps_levels() {
        let s = SongList::parse_sng(b"descent.hmp\thammelo.bnk\thamdrum.bnk\r\nbriefing.hmp a b\r\nendlevel.hmp\nendgame.hmp\ncredits.hmp\nGAME01.HMP x y\ngame02.hmp\n\n");
        assert_eq!(s.file(SongId::Title), Some("descent.hmp"));
        assert_eq!(s.file(SongId::Credits), Some("credits.hmp"));
        assert_eq!(s.file(SongId::Level(1)), Some("game01.hmp"));
        assert_eq!(s.file(SongId::Level(2)), Some("game02.hmp"));
        assert_eq!(s.file(SongId::Level(3)), Some("game01.hmp"));
        assert_eq!(s.file(SongId::Level(-1)), Some("game01.hmp"));
    }
}
