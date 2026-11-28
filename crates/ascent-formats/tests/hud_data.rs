//! HUD-related formats against the real data (fonts, PCX, BBM, HAM gauge tables).
//! Skipped with a note when the data is absent: registered in `gamedata/`, shareware
//! in `reference/shareware/...` (as in `real_data.rs`).

use std::path::Path;

use ascent_formats::fnt::{self, Font};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::pig::Pig;
use ascent_formats::{bbm, pcx};

fn load(dir: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(dir);
    let read = |n: &str| std::fs::read(d.join(n)).or_else(|_| std::fs::read(d.join(n.to_ascii_lowercase()))).ok();
    let r = read("DESCENT.HOG").zip(read("DESCENT.PIG"));
    if r.is_none() {
        eprintln!("{dir}: no game data, skipping");
    }
    r
}

fn check_hog(hog: &Hog) -> (usize, usize, usize) {
    let (mut fonts, mut pcxs, mut bbms) = (0, 0, 0);
    for e in hog.entries() {
        let name = e.name().to_ascii_lowercase();
        let data = hog.get(e.name()).unwrap();
        if name.ends_with(".fnt") {
            let f = Font::parse(data).unwrap_or_else(|err| panic!("{name}: {err}"));
            assert_eq!(f.glyphs.len(), usize::from(f.max_char - f.min_char) + 1, "{name}");
            for g in &f.glyphs {
                assert_eq!(g.pixels.len(), usize::from(g.width) * usize::from(f.height), "{name}");
            }
            // Every font draws the digits and capitals the HUD uses.
            for c in b"0123456789SHIELD" {
                let g = f.glyph(*c).unwrap_or_else(|| panic!("{name}: no glyph {}", *c as char));
                assert!(g.pixels.iter().any(|&p| p != fnt::CLEAR), "{name}: glyph {} empty", *c as char);
            }
            assert_eq!(f.is_color(), f.palette.is_some());
            fonts += 1;
        } else if name.ends_with(".pcx") {
            let img = pcx::parse(data).unwrap_or_else(|err| panic!("{name}: {err}"));
            assert!(img.width >= 64 && img.height >= 64, "{name} {}x{}", img.width, img.height);
            // A picture, not a flat fill.
            let first = img.pixels[0];
            assert!(img.pixels.iter().any(|&p| p != first), "{name} is a single colour");
            pcxs += 1;
        } else if name.ends_with(".bbm") {
            let img = bbm::parse(data).unwrap_or_else(|err| panic!("{name}: {err}"));
            assert_eq!(img.pixels.len(), usize::from(img.width) * usize::from(img.height));
            bbms += 1;
        }
    }
    (fonts, pcxs, bbms)
}

#[test]
fn registered_fonts_pcx_bbm() {
    let Some((hog, _)) = load("gamedata") else { return };
    let hog = Hog::parse(&hog).unwrap();
    let (f, p, b) = check_hog(&hog);
    assert_eq!(f, 5, "font1-1, font2-1..3, font3-1");
    assert!(p >= 20, "{p} PCX files");
    assert!(b >= 10, "{b} BBM files");
    // font3-1 is the HUD's GAME_FONT: small, mono; font2-* are colour menu fonts.
    let small = Font::parse(hog.get("font3-1.fnt").unwrap()).unwrap();
    assert!(!small.is_color() && small.height <= 8, "font3-1 h={}", small.height);
    assert!(Font::parse(hog.get("font2-1.fnt").unwrap()).unwrap().is_color());
    let menu = pcx::parse(hog.get("menu.pcx").unwrap()).unwrap();
    assert_eq!((menu.width, menu.height), (320, 200));
}

#[test]
fn shareware_fonts_pcx_bbm() {
    let Some((hog, _)) = load("reference/shareware/rpm/usr/share/d1x/d1shar") else { return };
    let hog = Hog::parse(&hog).unwrap();
    let (f, p, _) = check_hog(&hog);
    assert!(f >= 5 && p >= 5);
}

#[test]
fn shareware_gauge_tables_match_registered_layout() {
    let Some((hog, pig)) = load("reference/shareware/rpm/usr/share/d1x/d1shar") else { return };
    let hog = Hog::parse(&hog).unwrap();
    let pig_p = Pig::parse(&pig).unwrap();
    assert!(pig_p.is_shareware());
    let t = ascent_formats::tbl::shareware_hud(hog.get("bitmaps.bin").unwrap(), &pig_p);
    let bm = |g: u16| &pig_p.bitmaps[usize::from(g) - 1];
    // Same Gauges[] layout as the registered HAM (gauges.c's GAUGE_* numbers), minus the
    // key icons (68..70), which the shareware table does not list.
    assert_eq!(t.gauges.len(), 68);
    for i in 0..20 {
        assert_eq!((bm(t.gauges[i]).name(), bm(t.gauges[i]).frame), ("gauge01", Some(i as u8)));
    }
    let named = |i: usize| bm(t.gauges[i]).name().to_string();
    assert_eq!(named(21), "gauge03");
    assert_eq!(named(23), "gauge05");
    assert_eq!((named(24), bm(t.gauges[24]).frame), ("gauge02".into(), Some(0)));
    assert_eq!(named(37), "lives");
    assert_eq!(named(38), "gauge06");
    assert_eq!(named(46), "targ01");
    assert_eq!(named(48), "targ02");
    assert_eq!(named(51), "targ03");
    assert_eq!(named(56), "gauge16");
    assert_eq!(named(57), "gauge17");
    assert_eq!((named(67), bm(t.gauges[67]).frame), ("targ06".into(), Some(4)));
    let c = bm(t.cockpit_bitmaps[0]);
    assert_eq!((c.name(), c.width, c.height), ("cockpit", 320, 200));
    assert_eq!(bm(t.cockpit_bitmaps[2]).name(), "status");
    // Weapon pictures by weapon id: laser, concussion; the registered-only plasma (13),
    // fusion (14) and mega (18) have none in this PIG.
    assert_eq!(bm(t.weapon_pictures[0]).name(), "gauge06");
    assert_eq!(bm(t.weapon_pictures[8]).name(), "gauge11");
    assert_eq!(bm(t.weapon_pictures[12]).name(), "gauge08");
    assert_eq!([t.weapon_pictures[13], t.weapon_pictures[14], t.weapon_pictures[18]], [0, 0, 0]);
}

#[test]
fn registered_gauge_tables() {
    let Some((_, pig)) = load("gamedata") else { return };
    let pig_p = Pig::parse(&pig).unwrap();
    let ham = Ham::parse(&pig[pig_p.ham_range.clone()]).unwrap();
    assert!(ham.object_tables_error.is_none());
    let bm = |g: u16| &pig_p.bitmaps[usize::from(g) - 1];
    assert_eq!(ham.gauges.len(), 80);
    // GAUGE_SHIELDS..: gauge01 frames 0..19 (shield rings, then invulnerable frames).
    for i in 0..20 {
        assert_eq!((bm(ham.gauges[i]).name(), bm(ham.gauges[i]).frame), ("gauge01", Some(i as u8)));
    }
    let named = |i: usize| bm(ham.gauges[i]).name().to_string();
    assert_eq!(named(21), "gauge03"); // GAUGE_ENERGY_LEFT
    assert_eq!(named(37), "lives");
    assert_eq!(named(46), "targ01"); // RETICLE_CROSS
    assert_eq!(named(48), "targ02"); // RETICLE_PRIMARY
    assert_eq!(named(51), "targ03"); // RETICLE_SECONDARY
    assert_eq!(named(68), "gauge18"); // KEY_ICON_BLUE
    let c = bm(ham.cockpit_bitmaps[0]);
    assert_eq!((c.name(), c.width, c.height), ("cockpit", 320, 200));
    // Laser (weapon 0) and concussion missile (weapon 8) cockpit pictures.
    assert!(bm(ham.weapon_pictures[0]).height > 30);
    assert!(bm(ham.weapon_pictures[8]).height > 30);
}
