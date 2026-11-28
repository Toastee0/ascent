//! Host tests for the Win95 build's high-score table (`platform/win95/src/scores.rs`,
//! whose file I/O is left out under `cfg(test)`).

extern crate alloc;

#[path = "../../../platform/win95/src/scores.rs"]
#[allow(dead_code)]
mod scores;

use scores::*;

fn entry(name: &str, score: i32) -> Entry {
    Entry { name: name.into(), score, starting_level: 1, ending_level: 7, diff_level: 2, kill_ratio: 85, hostage_ratio: 100, seconds: 3725 }
}

#[test]
fn file_layout_is_descents() {
    let mut s = Scores::default();
    s.saying = "Register Descent!".into();
    s.entries[0] = entry("ACE", 123456);
    s.entries[1] = Entry { starting_level: -1, ending_level: -3, ..entry("TOASTEE1", 99) };
    let b = s.to_bytes();
    assert_eq!(b.len(), 294, "3 + 1 + 50 + 10 * 24");
    assert_eq!(&b[0..4], b"DHS\x01");
    assert_eq!(&b[4..21], b"Register Descent!");
    assert_eq!(b[21], 0);
    let e0 = &b[54..78];
    assert_eq!(&e0[0..9], b"ACE\0\0\0\0\0\0");
    assert_eq!(&e0[9..13], &123456i32.to_le_bytes());
    assert_eq!((e0[13], e0[14], e0[15]), (1, 7, 2));
    assert_eq!(&e0[16..18], &85i16.to_le_bytes());
    assert_eq!(&e0[18..20], &100i16.to_le_bytes());
    assert_eq!(&e0[20..24], &3725i32.to_le_bytes());
    let e1 = &b[78..102];
    assert_eq!(&e1[0..9], b"TOASTEE1\0", "names are 8 characters and a NUL");
    assert_eq!((e1[13] as i8, e1[14] as i8), (-1, -3));
    let back = Scores::parse(&b).expect("parses");
    assert_eq!(back, s);
}

#[test]
fn bad_files_are_refused() {
    assert!(Scores::parse(b"").is_none());
    assert!(Scores::parse(&[0u8; 294]).is_none());
    let mut b = Scores::default().to_bytes();
    b[3] = 2;
    assert!(Scores::parse(&b).is_none(), "another version");
    b[3] = 1;
    b.truncate(293);
    assert!(Scores::parse(&b).is_none(), "short");
}

#[test]
fn placement_and_insertion() {
    let mut s = Scores::default();
    assert_eq!(s.position(1), Some(0), "an empty table takes anything above zero");
    assert_eq!(s.position(0), None, "but not a zero score");
    for (i, sc) in [1000, 900, 800, 700, 600, 500, 400, 300, 200, 100].iter().enumerate() {
        s.entries[i] = entry("X", *sc);
    }
    assert_eq!(s.position(950), Some(1));
    assert_eq!(s.position(1000), Some(1), "a tie goes below the older entry");
    assert_eq!(s.position(100), None);
    assert_eq!(s.position(150), Some(9));
    s.insert(1, entry("NEW", 950));
    assert_eq!(s.entries.len(), MAX_SCORES);
    assert_eq!(s.entries[1].name, "NEW");
    assert_eq!(s.entries[2].score, 900);
    assert_eq!(s.entries[9].score, 200, "the last one dropped off");
    assert_eq!(placement(0), "1st");
    assert_eq!(placement(2), "3rd");
    assert_eq!(placement(9), "10th");
}

#[test]
fn text_columns() {
    let e = entry("A", 1);
    assert_eq!(e.levels_text(), "1-7");
    assert_eq!(e.time_text(), "1:02:05");
    let e = Entry { starting_level: -2, ending_level: 12, seconds: 65, ..e };
    assert_eq!(e.levels_text(), "S2-12");
    assert_eq!(e.time_text(), "1:05");
    assert_eq!(Entry::default().levels_text(), "");
}

#[test]
fn game_stats_to_entry() {
    let g = GameStats { starting_level: 1, ending_level: 3, kills: 30, robots: 40, hostages_rescued: 3, hostages: 4, seconds: 601.7 };
    let e = g.entry("PILOT", 5000, 9);
    assert_eq!((e.kill_ratio, e.hostage_ratio, e.seconds, e.diff_level), (75, 75, 601, 4));
    let e = GameStats::default().entry("", 0, 0);
    assert_eq!((e.kill_ratio, e.hostage_ratio), (0, 0), "no division by zero");
}
