//! The exit sequence data (`levelNN.txb` = the `.end` files) against the real HOG: every
//! level has one, it parses, and the bitmaps it names exist and decode (skipped with a
//! note when a data set is absent).

use std::path::Path;

use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::{bbm, endlevel};

fn load(dir: &str) -> Option<Vec<u8>> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(dir);
    let r = std::fs::read(d.join("DESCENT.HOG")).or_else(|_| std::fs::read(d.join("descent.hog"))).ok();
    if r.is_none() {
        eprintln!("{dir}: no game data, skipping");
    }
    r
}

fn levels(hog: &Hog) -> Vec<String> {
    let mut v: Vec<String> = hog
        .entries()
        .iter()
        .map(|e| e.name().to_string())
        .filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".rdl") || n.ends_with(".sdl")
        })
        .collect();
    v.sort_by_key(|n| n.to_ascii_lowercase());
    v
}

fn check(hog: &Hog, expect_levels: usize) {
    let names = levels(hog);
    assert_eq!(names.len(), expect_levels);
    let first = names.iter().find(|n| n.to_ascii_lowercase().starts_with("level01")).unwrap().clone();
    for name in &names {
        let txb = format!("{}.txb", name.split('.').next().unwrap());
        let raw = hog.get(&txb).unwrap_or_else(|| panic!("{txb} missing"));
        let e = endlevel::parse_txb(raw).unwrap_or_else(|err| panic!("{txb}: {err}"));
        assert_eq!(endlevel::load(hog, name, &first).as_ref(), Some(&e));
        for b in [&e.terrain_bitmap, &e.height_map, &e.satellite_bitmap] {
            let d = hog.get(b).unwrap_or_else(|| panic!("{txb}: {b} not in the HOG"));
            let img = bbm::parse(d).unwrap_or_else(|err| panic!("{b}: {err}"));
            assert!(img.width > 0 && img.height > 0);
        }
        let hm = bbm::parse(hog.get(&e.height_map).unwrap()).unwrap();
        assert!(hm.width <= 64 && hm.height <= 64, "{}: {}x{} height map", e.height_map, hm.width, hm.height);
        // The exit cell lies inside the grid (Descent's org_i = y, org_j = x).
        assert!((1..i32::from(hm.width)).contains(&e.exit_point.0) && (1..i32::from(hm.height)).contains(&e.exit_point.1), "{txb}: {:?}", e.exit_point);
        assert!(e.satellite_size > 0);
        // And the level has an exit side for the sequence to fly out of.
        let level = Level::parse(hog.get(name).unwrap()).unwrap();
        assert!(endlevel::find_exit(&level).is_some(), "{name}: no exit side");
    }
}

#[test]
fn registered_end_files() {
    let Some(d) = load("gamedata") else { return };
    let hog = Hog::parse(&d).unwrap();
    check(&hog, 30);
    let e = endlevel::parse_txb(hog.get("level01.txb").unwrap()).unwrap();
    assert_eq!((e.terrain_bitmap.as_str(), e.exit_point, e.exit_heading, e.satellite_bitmap.as_str()), ("moon01.bbm", (5, 10), 1, "earth.bbm"));
    // The terrain textures and satellites are 64x64 (one texture each).
    for b in ["moon01.bbm", "moon02.bbm", "moon03.bbm", "moon04.bbm", "earth.bbm", "earth2.bbm", "sun.bbm", "empty.bbm"] {
        let img = bbm::parse(hog.get(b).unwrap()).unwrap();
        assert_eq!((img.width, img.height), (64, 64), "{b}");
    }
    assert_eq!(bbm::transparent_color(hog.get("lev01ter.bbm").unwrap()), Some(255));
    assert_eq!(bbm::transparent_color(hog.get("sun.bbm").unwrap()), Some(239));
}

#[test]
fn shareware_end_files() {
    let Some(d) = load("reference/shareware/rpm/usr/share/d1x/d1shar") else { return };
    let hog = Hog::parse(&d).unwrap();
    let n = levels(&hog).len();
    check(&hog, n);
}
