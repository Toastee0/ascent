//! Per-level exit sequence data: the `.end` files (`levelNN.end`, stored in the HOG as
//! `levelNN.txb`, scrambled like every `.txb`), as read by Descent's `load_endlevel_data`.
//!
//! Eight values, one per line, in this order (`;` starts a comment, blank lines are
//! skipped; values are positional, not named):
//!
//! | # | value | example |
//! |---|---|---|
//! | 0 | terrain texture (IFF bitmap) | `moon01.bbm` |
//! | 1 | terrain height map (IFF bitmap, one byte per grid point) | `lev01ter.bbm` |
//! | 2 | grid cell under the mine exit: `x,y` in height-map pixels | `5,10` |
//! | 3 | exit heading: how the surface is turned about the exit's up axis, degrees | `1` |
//! | 4 | satellite (planet / sun) bitmap | `earth.bbm` |
//! | 5 | satellite direction from the exit: `heading,pitch` in degrees | `205,0` |
//! | 6 | satellite size (half width in world units; the height is 9/4 of it) | `200` |
//! | 7 | space station direction: `heading,pitch` (the chase target) | `90,40` |
//!
//! The mine's exit itself is the segment side whose child is `-2` (`find_exit`).

use alloc::string::{String, ToString};

use crate::hog::Hog;
use crate::level::{Level, EXIT};
use crate::{txb, Error, Result};

/// One level's exit sequence settings (degrees and world units as in the file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndLevelData {
    pub terrain_bitmap: String,
    pub height_map: String,
    /// Height-map pixel (x, y) the mine exit stands on (Descent's `exit_point_bmx/bmy`).
    pub exit_point: (i32, i32),
    /// Degrees.
    pub exit_heading: i32,
    pub satellite_bitmap: String,
    /// (heading, pitch) in degrees, in the surface's frame.
    pub satellite_dir: (i32, i32),
    /// World units (Descent's `satellite_size`).
    pub satellite_size: i32,
    /// (heading, pitch) in degrees, in the surface's frame.
    pub station_dir: (i32, i32),
}

/// Number of values in a `.end` file.
pub const NUM_VARS: usize = 8;

fn pair(s: &str, what: &'static str) -> Result<(i32, i32)> {
    let mut it = s.split(',');
    let mut num = || -> Result<i32> {
        let t = it.next().ok_or(Error::Invalid { what, value: 0 })?;
        int(t, what)
    };
    Ok((num()?, num()?))
}

/// C's `atoi` on a trimmed field (a leading sign, then digits; trailing junk ignored).
fn int(s: &str, what: &'static str) -> Result<i32> {
    let s = s.trim();
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let mut v: i32 = 0;
    let mut any = false;
    for c in digits.bytes() {
        if !c.is_ascii_digit() {
            break;
        }
        any = true;
        v = v.saturating_mul(10).saturating_add(i32::from(c - b'0'));
    }
    if !any {
        return Err(Error::Invalid { what, value: 0 });
    }
    Ok(if neg { -v } else { v })
}

/// Parses the decoded text of a `.end` file.
pub fn parse(text: &str) -> Result<EndLevelData> {
    let mut vals: [&str; NUM_VARS] = [""; NUM_VARS];
    let mut n = 0;
    for line in text.split('\n') {
        let line = line.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if n < NUM_VARS {
            vals[n] = line;
        }
        n += 1;
    }
    if n < NUM_VARS {
        return Err(Error::Truncated { what: "end-level data lines", offset: n });
    }
    Ok(EndLevelData {
        terrain_bitmap: vals[0].to_string(),
        height_map: vals[1].to_string(),
        exit_point: pair(vals[2], "end-level exit point")?,
        exit_heading: int(vals[3], "end-level exit heading")?,
        satellite_bitmap: vals[4].to_string(),
        satellite_dir: pair(vals[5], "end-level satellite direction")?,
        satellite_size: int(vals[6], "end-level satellite size")?,
        station_dir: pair(vals[7], "end-level station direction")?,
    })
}

/// Parses a scrambled `.txb` copy of a `.end` file.
pub fn parse_txb(data: &[u8]) -> Result<EndLevelData> {
    parse(&txb::decode_string(data))
}

/// `level01.rdl` -> `level01` + `ext` (Descent's `convert_ext`: the dot must be within
/// the first 9 characters).
fn with_ext(level_name: &str, ext: &str) -> Option<String> {
    let dot = level_name.find('.')?;
    if dot > 8 {
        return None;
    }
    let mut s = String::from(&level_name[..dot + 1]);
    s.push_str(ext);
    Some(s)
}

/// The end-level data of a level: its `.end` (plain text), else its `.txb`; a level
/// without either uses the first level's (`first_level`), as Descent does. `None` if
/// neither exists (Descent then skips the sequence).
pub fn load(hog: &Hog, level_name: &str, first_level: &str) -> Option<EndLevelData> {
    for name in [level_name, first_level] {
        if let Some(d) = with_ext(name, "end").and_then(|n| hog.get(&n)) {
            if let Ok(e) = parse(&latin1(d)) {
                return Some(e);
            }
        }
        if let Some(d) = with_ext(name, "txb").and_then(|n| hog.get(&n)) {
            if let Ok(e) = parse_txb(d) {
                return Some(e);
            }
        }
    }
    None
}

/// Bytes -> `String`, one char per byte (plain `.end` files are ASCII).
fn latin1(d: &[u8]) -> String {
    d.iter().map(|&c| char::from(c)).collect()
}

/// The mine's exit: the first (segment, side) whose child is the exit (`-2`), searched
/// in segment order like `load_endlevel_data`.
pub fn find_exit(level: &Level) -> Option<(u16, u8)> {
    level.segments.iter().enumerate().find_map(|(s, seg)| {
        seg.children.iter().position(|&c| c == Some(EXIT)).map(|side| (s as u16, side as u8))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_level01() {
        let e = parse("moon01.bbm\nlev01ter.bbm\n5,10\n1\nearth.bbm\n205,0\n200\n90,40\n").unwrap();
        assert_eq!(e.terrain_bitmap, "moon01.bbm");
        assert_eq!(e.height_map, "lev01ter.bbm");
        assert_eq!(e.exit_point, (5, 10));
        assert_eq!(e.exit_heading, 1);
        assert_eq!(e.satellite_bitmap, "earth.bbm");
        assert_eq!(e.satellite_dir, (205, 0));
        assert_eq!(e.satellite_size, 200);
        assert_eq!(e.station_dir, (90, 40));
    }

    #[test]
    fn comments_blank_lines_and_spaces() {
        let e = parse("; exit data\r\n moon02.bbm ; ground\r\n\r\nlev01ter.bbm\n 8, 8\n-90\nsun.bbm\n350,5\n250\n91,14").unwrap();
        assert_eq!(e.terrain_bitmap, "moon02.bbm");
        assert_eq!(e.exit_point, (8, 8));
        assert_eq!(e.exit_heading, -90);
        assert_eq!(e.station_dir, (91, 14));
    }

    #[test]
    fn short_file_is_an_error() {
        assert!(parse("moon01.bbm\nlev01ter.bbm\n5,10\n").is_err());
        assert!(parse("a\nb\nx,y\n1\nc\n1,2\n3\n4,5\n").is_err());
    }

    #[test]
    fn names() {
        assert_eq!(with_ext("level01.rdl", "txb").as_deref(), Some("level01.txb"));
        assert_eq!(with_ext("levelS1.sdl", "end").as_deref(), Some("levelS1.end"));
        assert_eq!(with_ext("noext", "end"), None);
    }

    #[test]
    fn scrambled_round_trip() {
        // txb's scrambling inverted: rotr(rotr(c) ^ 0xd3).
        let plain = "moon01.bbm\nlev01ter.bbm\n5,10\n1\nearth.bbm\n205,0\n200\n90,40\n";
        let enc: alloc::vec::Vec<u8> = plain.bytes().map(|c| if c == b'\n' { c } else { (c.rotate_right(1) ^ 0xd3).rotate_right(1) }).collect();
        assert_eq!(parse_txb(&enc).unwrap(), parse(plain).unwrap());
    }
}
