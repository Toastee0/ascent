//! Descent's scrambled text files (`.txb`) and the briefing script inside `briefing.txb`,
//! `ending.txb` and `endreg.txb`.
//!
//! Every byte except `\n` is scrambled: `decode(c) = rotl(rotl(c, 1) ^ 0xd3, 1)`
//! (DXX-Rebirth `text.cpp` `decode_char`). `descent.txb` holds the game's string table one
//! string per line, with `\n` / `\t` escapes written as a backslash and a letter.
//!
//! The briefing script is a stream of text with `$` commands (Descent 1 `titles.c`):
//!
//! | command | meaning |
//! |---|---|
//! | `$S n` | start of screen `n`; a screen table maps a level to its screens |
//! | `$P` | end of page (wait for a key, clear the text window) |
//! | `$C n` | text colour 1..7 (1 green, 2 white; see `BRIEFING_COLORS`) |
//! | `$$`, `$;` | a literal `$` / `;`; a line starting with `;` is a comment |
//! | `$F` | toggle the flashing cursor |
//! | `$T n` | tab stop at column `n` (320x200 pixels) |
//! | `$R n` | spinning robot model `n` in the robot window |
//! | `$N name` / `$O name` | animated bitmap `name#0` (`$N` loops, `$O` plays once) |
//! | `$B name` | still picture `name.bbm` |
//!
//! A command consumes the rest of its line. Everything else is text, newlines included.

use alloc::string::String;
use alloc::vec::Vec;

/// Unscrambles one byte (newlines are stored as-is and must be skipped by the caller).
#[inline]
pub fn decode_byte(c: u8) -> u8 {
    (c.rotate_left(1) ^ 0xd3).rotate_left(1)
}

/// Unscrambles a whole file, keeping newlines.
pub fn decode(data: &[u8]) -> Vec<u8> {
    data.iter().map(|&c| if c == b'\n' { c } else { decode_byte(c) }).collect()
}

/// Unscrambles a file into a string (the files are 7-bit ASCII; other bytes map 1:1).
pub fn decode_string(data: &[u8]) -> String {
    decode(data).into_iter().map(char::from).collect()
}

/// The string table (`descent.txb`): one string per line, `\n` and `\t` escapes expanded,
/// as Descent's `load_text` does. Index with the `TXT_*` numbers of the original game.
pub fn strings(data: &[u8]) -> Vec<String> {
    decode_string(data)
        .split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let mut out = String::with_capacity(line.len());
            let mut it = line.chars();
            while let Some(c) = it.next() {
                if c == '\\' {
                    match it.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('\\') => out.push('\\'),
                        Some(o) => {
                            out.push('\\');
                            out.push(o);
                        }
                        None => out.push('\\'),
                    }
                } else {
                    out.push(c);
                }
            }
            out
        })
        .collect()
}

// ---------------------------------------------------------------------------------
// Briefing screens

/// One briefing screen: a background picture and the text window on it (320x200 units).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BriefingScreen {
    pub picture: &'static str,
    /// Level the screen belongs to: 0 = the pre-game briefing, negative = secret levels,
    /// [`ENDING_SHAREWARE`] / [`ENDING_REGISTERED`] = the end-game screens.
    pub level: i8,
    /// The `$S n` section of the text file shown on this screen.
    pub message: u8,
    pub text_x: u16,
    pub text_y: u16,
    pub text_w: u16,
    pub text_h: u16,
}

pub const ENDING_SHAREWARE: i8 = 0x7f;
pub const ENDING_REGISTERED: i8 = 0x7e;

const fn s(picture: &'static str, level: i8, message: u8, x: u16, y: u16, w: u16, h: u16) -> BriefingScreen {
    BriefingScreen { picture, level, message, text_x: x, text_y: y, text_w: w, text_h: h }
}

/// The shareware screen table (Descent 1 `titles.c` `Briefing_screens`, shareware build).
pub const SHAREWARE_SCREENS: &[BriefingScreen] = &[
    s("brief01.pcx", 0, 1, 13, 140, 290, 59),
    s("brief02.pcx", 0, 2, 27, 34, 257, 177),
    s("brief03.pcx", 0, 3, 20, 22, 257, 177),
    s("brief02.pcx", 0, 4, 27, 34, 257, 177),
    s("moon01.pcx", 1, 5, 10, 10, 300, 170),
    s("moon01.pcx", 2, 6, 10, 10, 300, 170),
    s("moon01.pcx", 3, 7, 10, 10, 300, 170),
    s("venus01.pcx", 4, 8, 15, 15, 300, 200),
    s("venus01.pcx", 5, 9, 15, 15, 300, 200),
    s("brief03.pcx", 6, 10, 20, 22, 257, 177),
    s("merc01.pcx", 6, 10, 10, 15, 300, 200),
    s("merc01.pcx", 7, 11, 10, 15, 300, 200),
    s("end01.pcx", ENDING_SHAREWARE, 1, 23, 40, 320, 200),
];

/// The registered screen table.
pub const REGISTERED_SCREENS: &[BriefingScreen] = &[
    s("brief01.pcx", 0, 1, 13, 140, 290, 59),
    s("brief02.pcx", 0, 2, 27, 34, 257, 177),
    s("brief03.pcx", 0, 3, 20, 22, 257, 177),
    s("brief02.pcx", 0, 4, 27, 34, 257, 177),
    s("moon01.pcx", 1, 5, 10, 10, 300, 170),
    s("moon01.pcx", 2, 6, 10, 10, 300, 170),
    s("moon01.pcx", 3, 7, 10, 10, 300, 170),
    s("venus01.pcx", 4, 8, 15, 15, 300, 200),
    s("venus01.pcx", 5, 9, 15, 15, 300, 200),
    s("brief03.pcx", 6, 10, 20, 22, 257, 177),
    s("merc01.pcx", 6, 11, 10, 15, 300, 200),
    s("merc01.pcx", 7, 12, 10, 15, 300, 200),
    s("brief03.pcx", 8, 13, 20, 22, 257, 177),
    s("mars01.pcx", 8, 14, 10, 100, 300, 200),
    s("mars01.pcx", 9, 15, 10, 100, 300, 200),
    s("brief03.pcx", 10, 16, 20, 22, 257, 177),
    s("mars01.pcx", 10, 17, 10, 100, 300, 200),
    s("jup01.pcx", 11, 18, 10, 40, 300, 200),
    s("jup01.pcx", 12, 19, 10, 40, 300, 200),
    s("brief03.pcx", 13, 20, 20, 22, 257, 177),
    s("jup01.pcx", 13, 21, 10, 40, 300, 200),
    s("jup01.pcx", 14, 22, 10, 40, 300, 200),
    s("saturn01.pcx", 15, 23, 10, 40, 300, 200),
    s("brief03.pcx", 16, 24, 20, 22, 257, 177),
    s("saturn01.pcx", 16, 25, 10, 40, 300, 200),
    s("brief03.pcx", 17, 26, 20, 22, 257, 177),
    s("saturn01.pcx", 17, 27, 10, 40, 300, 200),
    s("uranus01.pcx", 18, 28, 100, 100, 300, 200),
    s("uranus01.pcx", 19, 29, 100, 100, 300, 200),
    s("uranus01.pcx", 20, 30, 100, 100, 300, 200),
    s("uranus01.pcx", 21, 31, 100, 100, 300, 200),
    s("neptun01.pcx", 22, 32, 10, 20, 300, 200),
    s("neptun01.pcx", 23, 33, 10, 20, 300, 200),
    s("neptun01.pcx", 24, 34, 10, 20, 300, 200),
    s("pluto01.pcx", 25, 35, 10, 20, 300, 200),
    s("pluto01.pcx", 26, 36, 10, 20, 300, 200),
    s("pluto01.pcx", 27, 37, 10, 20, 300, 200),
    s("aster01.pcx", -1, 38, 10, 90, 300, 200),
    s("aster01.pcx", -2, 39, 10, 90, 300, 200),
    s("aster01.pcx", -3, 40, 10, 90, 300, 200),
    s("end01.pcx", ENDING_SHAREWARE, 1, 23, 40, 320, 200),
    s("end02.pcx", ENDING_REGISTERED, 1, 5, 5, 300, 200),
    s("end01.pcx", ENDING_REGISTERED, 2, 23, 40, 320, 200),
    s("end03.pcx", ENDING_REGISTERED, 3, 5, 5, 300, 200),
];

/// The screens shown before `level`, in order. Level 0 is the pre-game story; Descent
/// shows it and then goes on to level 1's screens, so a new game asks for 0 and then 1.
pub fn screens_for_level(table: &'static [BriefingScreen], level: i8) -> impl Iterator<Item = &'static BriefingScreen> {
    table.iter().filter(move |sc| sc.level == level)
}

/// The text of screen `n`: everything after `$S n` up to the next `$S`. `None` when the
/// file has no such screen (Descent then shows nothing for it).
pub fn screen_text(text: &str, n: u8) -> Option<&str> {
    let mut rest = text;
    loop {
        let start = rest.find("$S")?;
        let after = &rest[start + 2..];
        let (num, consumed) = parse_num(after);
        rest = &after[consumed..];
        if num == u32::from(n) {
            let end = rest.find("$S").unwrap_or(rest.len());
            return Some(&rest[..end]);
        }
    }
}

/// The text colours `$C 1..7` as Descent 1 sets them (`titles.c`, RGB 0..63): green,
/// warm white, red, blue, grey, yellow, cyan. Descent itself only uses 1 and 2.
pub const BRIEFING_COLORS: [(u8, u8, u8); 7] = [(0, 54, 0), (42, 38, 32), (63, 0, 0), (0, 0, 54), (14, 14, 14), (54, 54, 0), (0, 54, 54)];

/// Milliseconds per typed character (`KEY_DELAY_DEFAULT`, 20 ms).
pub const TYPE_DELAY_MS: u32 = 20;

/// Line spacing in 320x200 units (`FSPACY(5) + FSPACY(5) * 3 / 5`).
pub const LINE_HEIGHT: u16 = 8;

/// One instruction of a briefing page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// Text to type out, newlines included.
    Text(String),
    /// `$C n`: colour 1-based; out-of-range values clamp like the game.
    Color(u8),
    /// `$F`: toggle the flashing cursor.
    Flash,
    /// `$T n`: tab stop.
    Tab(u16),
    /// `$R n`: show robot model `n` spinning.
    Robot(u8),
    /// `$N` (`looped`) / `$O`: an animated bitmap, by base name (the game appends `#0`).
    Animation { name: String, looped: bool },
    /// `$B name`: a still `.bbm` picture (name without extension).
    Picture(String),
}

/// A page: its items in order. Pages end at `$P` or at the end of the screen's text.
pub type Page = Vec<Item>;

/// Splits one screen's text (from [`screen_text`]) into pages of items.
pub fn parse_pages(text: &str) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut page: Page = Vec::new();
    let mut buf = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let flush = |buf: &mut String, page: &mut Page| {
        if !buf.is_empty() {
            page.push(Item::Text(core::mem::take(buf)));
        }
    };
    while i < bytes.len() {
        let c = bytes[i];
        let line_start = i == 0 || bytes[i - 1] == b'\n';
        if c == b';' && line_start {
            i += skip_line(&text[i..]); // a comment line
            continue;
        }
        if c != b'$' || i + 1 >= bytes.len() {
            buf.push(char::from(c));
            i += 1;
            continue;
        }
        let cmd = bytes[i + 1];
        if cmd == b'$' || cmd == b';' {
            buf.push(char::from(cmd)); // `$$` and `$;` print the character
            i += 2;
            continue;
        }
        let rest = &text[i + 2..];
        flush(&mut buf, &mut page);
        match cmd {
            b'C' | b'T' | b'R' => {
                let (n, used) = parse_num(rest);
                page.push(match cmd {
                    b'C' => Item::Color(n.clamp(1, 7) as u8),
                    b'T' => Item::Tab(n.min(u32::from(u16::MAX)) as u16),
                    _ => Item::Robot(n.min(255) as u8),
                });
                i += 2 + used;
            }
            b'F' => {
                page.push(Item::Flash);
                i += 2 + skip_line(rest);
            }
            b'N' | b'O' | b'B' => {
                let (name, used) = parse_name(rest);
                page.push(if cmd == b'B' {
                    Item::Picture(name)
                } else {
                    Item::Animation { name, looped: cmd == b'N' }
                });
                i += 2 + used;
            }
            b'P' => {
                pages.push(core::mem::take(&mut page));
                i += 2 + skip_line(rest);
            }
            b'S' => break, // the caller already cut the screen; a stray $S ends it
            _ => {
                // Unknown (Descent 2 only, e.g. $A $Z $D $U $:): drop the line like the game.
                i += 2 + skip_line(rest);
            }
        }
    }
    flush(&mut buf, &mut page);
    if !page.is_empty() || pages.is_empty() {
        pages.push(page);
    }
    pages
}

/// `strtoul` then drop the rest of the line: returns (value, bytes consumed).
fn parse_num(s: &str) -> (u32, usize) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    let mut n: u32 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add(u32::from(b[i] - b'0'));
        i += 1;
    }
    (n, i + skip_line(&s[i..]))
}

/// A name up to a space or newline, then the rest of the line: (name, bytes consumed).
fn parse_name(s: &str) -> (String, usize) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    let start = i;
    while i < b.len() && b[i] != b' ' && b[i] != b'\n' {
        i += 1;
    }
    let name = String::from(&s[start..i]);
    (name, i + skip_line(&s[i..]))
}

/// Bytes up to and including the next newline (or to the end).
fn skip_line(s: &str) -> usize {
    match s.find('\n') {
        Some(p) => p + 1,
        None => s.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn decode_roundtrip_of_known_text() {
        // Encoding is the inverse of decoding: rotr, xor, rotr.
        let enc = |c: u8| (c.rotate_right(1) ^ 0xd3).rotate_right(1);
        let plain = b"$S1\nHello, Material Defender\n";
        let scrambled: Vec<u8> = plain.iter().map(|&c| if c == b'\n' { c } else { enc(c) }).collect();
        assert_eq!(decode(&scrambled), plain);
    }

    #[test]
    fn string_table_escapes() {
        let enc = |c: u8| (c.rotate_right(1) ^ 0xd3).rotate_right(1);
        let plain = b"New game\nTwo\\nlines\nTab\\there";
        let scrambled: Vec<u8> = plain.iter().map(|&c| if c == b'\n' { c } else { enc(c) }).collect();
        assert_eq!(strings(&scrambled), vec!["New game", "Two\nlines", "Tab\there"]);
    }

    #[test]
    fn screens_and_pages() {
        let text = "$S1\n$F\n$C1\nStation Shiva\n$S2\n$C2\nDamn bureaucrats.\n$P\n$T 90\n$Bendguy\n$R 3\n$Nmoon01\nAfter.\n$S3\nx";
        assert_eq!(screen_text(text, 1), Some("$F\n$C1\nStation Shiva\n"));
        assert_eq!(screen_text(text, 3), Some("x"));
        assert_eq!(screen_text(text, 4), None);
        let pages = parse_pages(screen_text(text, 2).unwrap());
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0], vec![Item::Color(2), Item::Text("Damn bureaucrats.\n".into())]);
        assert_eq!(
            pages[1],
            vec![
                Item::Tab(90),
                Item::Picture("endguy".into()),
                Item::Robot(3),
                Item::Animation { name: "moon01".into(), looped: true },
                Item::Text("After.\n".into()),
            ]
        );
        assert_eq!(parse_pages(screen_text(text, 1).unwrap()), vec![vec![Item::Flash, Item::Color(1), Item::Text("Station Shiva\n".into())]]);
        // Comment lines, literal `$` and `;`.
        assert_eq!(parse_pages(";note\nCost $$5$; ok\n;x\n"), vec![vec![Item::Text("Cost $5; ok\n".into())]]);
    }

    #[test]
    fn level_screens() {
        assert_eq!(screens_for_level(SHAREWARE_SCREENS, 0).count(), 4);
        assert_eq!(screens_for_level(SHAREWARE_SCREENS, 6).map(|s| s.picture).collect::<Vec<_>>(), ["brief03.pcx", "merc01.pcx"]);
        assert_eq!(screens_for_level(REGISTERED_SCREENS, -3).next().unwrap().message, 40);
        assert_eq!(screens_for_level(REGISTERED_SCREENS, ENDING_REGISTERED).count(), 3);
    }
}
