//! Consistency checks against the real game data. Skipped (with a note) when the data
//! is not present: registered v1.5 in `gamedata/`, shareware in the d1x-rebirth
//! package under `reference/shareware/` (or a bundled `dist/*/SHAREWARE/`).

use std::path::{Path, PathBuf};

use ascent_formats::gamedata::{obj_type, render_type, GameData, RenderInfo};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::pig::Pig;
use ascent_formats::polymodel;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(dir: &Path) -> Option<(Vec<u8>, Vec<u8>)> {
    let read = |n: &str| std::fs::read(dir.join(n)).or_else(|_| std::fs::read(dir.join(n.to_ascii_lowercase()))).ok();
    Some((read("DESCENT.HOG")?, read("DESCENT.PIG")?))
}

fn registered() -> Option<(Vec<u8>, Vec<u8>)> {
    let d = load(&root().join("gamedata"));
    if d.is_none() {
        eprintln!("registered data not found in gamedata/: skipping");
    }
    d
}

fn shareware() -> Option<(Vec<u8>, Vec<u8>)> {
    let d = load(&root().join("reference/shareware/rpm/usr/share/d1x/d1shar"));
    if d.is_none() {
        eprintln!("shareware data not found: skipping");
    }
    d
}

fn bitmap_name(pig: &Pig, game: u16) -> String {
    game.checked_sub(1)
        .and_then(|i| pig.bitmaps.get(usize::from(i)))
        .map(|b| b.name().to_ascii_lowercase())
        .unwrap_or_default()
}

#[test]
fn registered_ham_object_tables() {
    let Some((_, pig_bytes)) = registered() else { return };
    let pig = Pig::parse(&pig_bytes).unwrap();
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).unwrap();
    assert_eq!(ham.object_tables_error, None, "the whole HAM blob is consumed exactly");
    assert_eq!(ham.robots.len(), 24);
    assert_eq!(ham.models.len(), 78);
    assert!(ham.powerups.len() >= 26);
    // Every model's code decodes, stays in bounds and uses its own textures only.
    for (i, m) in ham.models.iter().enumerate() {
        let st = polymodel::validate(&m.data, usize::from(m.n_textures)).unwrap_or_else(|e| panic!("model {i}: {e}"));
        assert!(st.textured_polys + st.flat_polys > 0, "model {i} draws nothing");
        assert!(usize::from(m.first_texture) + usize::from(m.n_textures) <= ham.obj_bitmap_ptrs.len());
        assert!(usize::from(m.simpler_model) <= ham.models.len());
    }
    // Robots: valid models whose textures are robot bitmaps from the PIG.
    let mut rbot = 0;
    let mut total = 0;
    for (i, r) in ham.robots.iter().enumerate() {
        let m = usize::try_from(r.model_num).unwrap();
        assert!(m < ham.models.len(), "robot {i} model {m}");
        for g in ham.model_textures(m) {
            let n = bitmap_name(&pig, g);
            assert!(!n.is_empty(), "robot {i}: texture {g} not in the PIG");
            total += 1;
            rbot += usize::from(n.starts_with("rbot"));
        }
    }
    assert!(rbot * 2 > total, "only {rbot} of {total} robot textures are rbot*");
    assert_eq!(bitmap_name(&pig, ham.model_textures(ham.robots[0].model_num as usize)[0]), "rbot010");
    // Powerups: real ones have a vclip with frames (keys are key01..03).
    for (i, p) in ham.powerups.iter().enumerate() {
        if p.size == 0 {
            continue; // unused slot
        }
        let f = ham.vclip_first_frame(p.vclip_num as usize).unwrap_or_else(|| panic!("powerup {i} vclip {}", p.vclip_num));
        assert!(!bitmap_name(&pig, f).is_empty());
    }
    assert_eq!(bitmap_name(&pig, ham.vclip_first_frame(ham.powerups[4].vclip_num as usize).unwrap()), "key01");
    let reactor = ham.reactor_model().unwrap();
    assert!(reactor < ham.models.len());
    assert!(bitmap_name(&pig, ham.model_textures(reactor)[0]).starts_with("rcore") || ham.model_textures(reactor).len() > 1);
    assert!((ham.exit_model as usize) < ham.models.len());
}

/// Every object of every level references valid tables.
fn check_levels(hog: &Hog, ham: Option<&Ham>, ext: &str, expect_levels: usize) {
    let mut levels = 0;
    let mut counts = [0usize; 16];
    for e in hog.entries() {
        let name = e.name().to_ascii_lowercase();
        if !name.ends_with(ext) {
            continue;
        }
        levels += 1;
        let data = hog.get(e.name()).unwrap();
        let level = Level::parse(data).unwrap();
        let gd = GameData::parse(data, level.gamedata_range.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(gd.player.is_some(), "{name}: no player start");
        let mut reactors = 0;
        for (oi, o) in gd.objects.iter().enumerate() {
            let what = || format!("{name} object {oi} (type {} id {})", o.kind, o.id);
            assert!((o.placement.segment as usize) < level.segments.len(), "{}", what());
            counts[usize::from(o.kind).min(15)] += 1;
            match o.kind {
                obj_type::ROBOT => {
                    assert_eq!(o.render, render_type::POLYOBJ, "{}", what());
                    if let Some(ham) = ham {
                        assert!(usize::from(o.id) % 24 < ham.robots.len(), "{}", what());
                    }
                }
                obj_type::POWERUP => {
                    assert_eq!(o.render, render_type::POWERUP, "{}", what());
                    if let Some(ham) = ham {
                        let p = ham.powerups.get(usize::from(o.id)).unwrap_or_else(|| panic!("{}", what()));
                        assert!(p.size > 0, "{}", what());
                        assert!(ham.vclip_first_frame(p.vclip_num as usize).is_some(), "{}", what());
                    }
                }
                obj_type::HOSTAGE => {
                    let RenderInfo::Vclip { vclip, .. } = o.render_info else { panic!("{}", what()) };
                    if let Some(ham) = ham {
                        assert!(ham.vclip_first_frame(vclip as usize).is_some(), "{}", what());
                    }
                }
                obj_type::CNTRLCEN => reactors += 1,
                obj_type::PLAYER | obj_type::COOP => {}
                _ => panic!("unexpected {}", what()),
            }
        }
        assert!(reactors <= 1, "{name}: {reactors} reactors");
    }
    assert_eq!(levels, expect_levels);
    eprintln!(
        "{levels} levels: {} robots, {} hostages, {} players, {} powerups, {} reactors, {} coop",
        counts[2], counts[3], counts[4], counts[7], counts[9], counts[14]
    );
}

#[test]
fn registered_level_objects() {
    let Some((hog_bytes, pig_bytes)) = registered() else { return };
    let pig = Pig::parse(&pig_bytes).unwrap();
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).unwrap();
    check_levels(&Hog::parse(&hog_bytes).unwrap(), Some(&ham), ".rdl", 30);
}

#[test]
fn shareware_level_objects() {
    let Some((hog_bytes, _)) = shareware() else { return };
    check_levels(&Hog::parse(&hog_bytes).unwrap(), None, ".sdl", 7);
}
