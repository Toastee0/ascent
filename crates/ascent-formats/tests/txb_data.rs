//! `.txb` text files against the real data (skipped with a note when a data set is absent:
//! registered in `gamedata/`, shareware in `reference/shareware/...` as in `real_data.rs`).

use std::path::Path;

use ascent_formats::hog::Hog;
use ascent_formats::txb::{self, Item, ENDING_REGISTERED, ENDING_SHAREWARE, REGISTERED_SCREENS, SHAREWARE_SCREENS};

fn load(dir: &str) -> Option<Vec<u8>> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(dir);
    let r = std::fs::read(d.join("DESCENT.HOG")).or_else(|_| std::fs::read(d.join("descent.hog"))).ok();
    if r.is_none() {
        eprintln!("{dir}: no game data, skipping");
    }
    r
}

const SHAREWARE_DIR: &str = "reference/shareware/rpm/usr/share/d1x/d1shar";

/// Every screen in the table has text, every page parses, and only known commands occur.
fn check_briefing(hog: &Hog, table: &[txb::BriefingScreen], briefing: &str, ending: &str) -> usize {
    let text = txb::decode_string(hog.get(briefing).expect(briefing));
    assert!(text.starts_with("$S1\n"), "{briefing} starts {:?}", &text[..8]);
    let end_text = txb::decode_string(hog.get(ending).expect(ending));
    let mut pages = 0;
    for sc in table {
        let src = if sc.level == ENDING_SHAREWARE || sc.level == ENDING_REGISTERED { &end_text } else { &text };
        let st = txb::screen_text(src, sc.message).unwrap_or_else(|| panic!("{briefing}/{ending}: no $S{} for {:?}", sc.message, sc));
        let pg = txb::parse_pages(st);
        assert!(!pg.is_empty());
        for p in &pg {
            assert!(p.iter().any(|i| matches!(i, Item::Text(t) if t.trim().len() > 0) || !matches!(i, Item::Text(_))), "empty page on screen {}", sc.message);
        }
        pages += pg.len();
        assert!(hog.get(sc.picture).is_some(), "{} missing", sc.picture);
    }
    pages
}

#[test]
fn shareware_briefing_and_strings() {
    let Some(data) = load(SHAREWARE_DIR) else { return };
    let hog = Hog::parse(&data).unwrap();
    let pages = check_briefing(&hog, SHAREWARE_SCREENS, "briefing.txb", "ending.txb");
    assert!(pages >= 20, "{pages} pages");
    // Level 1's screen is the mission directive (a tab stop, then text); spinning robots
    // appear on the pre-game story screens.
    let text = txb::decode_string(hog.get("briefing.txb").unwrap());
    let l1: Vec<Item> = txb::parse_pages(txb::screen_text(&text, 5).unwrap()).concat();
    assert!(matches!(l1.first(), Some(Item::Tab(30))), "{l1:?}");
    let story: Vec<Item> = (1..=4).flat_map(|n| txb::parse_pages(txb::screen_text(&text, n).unwrap()).concat()).collect();
    assert!(story.iter().any(|i| matches!(i, Item::Robot(_))), "no $R in the story screens");
    let strings = txb::strings(hog.get("descent.txb").unwrap());
    assert_eq!(strings[0], "New game");
    assert!(strings.iter().any(|s| s == "EXTRA LIFE!"));
    assert!(strings.len() > 300, "{} strings", strings.len());
    // The ending screen's picture command.
    let end = txb::decode_string(hog.get("ending.txb").unwrap());
    let p = txb::parse_pages(txb::screen_text(&end, 1).unwrap());
    assert!(p[0].contains(&Item::Picture("endguy".into())), "{:?}", p[0]);
}

#[test]
fn registered_briefing_and_strings() {
    let Some(data) = load("gamedata") else { return };
    let hog = Hog::parse(&data).unwrap();
    let pages = check_briefing(&hog, REGISTERED_SCREENS, "briefing.txb", "endreg.txb");
    assert!(pages >= 60, "{pages} pages");
    let strings = txb::strings(hog.get("descent.txb").unwrap());
    assert_eq!(strings[0], "New game");
    assert!(strings.len() > 300);
    // Level title files decode to plain lines.
    let l1 = txb::decode_string(hog.get("level01.txb").unwrap());
    assert!(l1.starts_with("moon01.bbm\n"), "{l1:?}");
}
