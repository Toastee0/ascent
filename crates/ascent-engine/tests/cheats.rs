//! Descent 1's typed cheats (`cheats`): the key watchers, then each code's effect on
//! real level data (registered and shareware, each skipped when absent).

use ascent_engine::api::{keys, Event};
use ascent_engine::cheats::{Cheat, CheatKeys};
use ascent_engine::game::{Game, MAX_SHIELDS, SECONDARY_AMMO_MAX, VULCAN_AMMO_MAX};
use ascent_engine::Input;
use ascent_formats::gamedata::{obj_type, wall_type};

mod common;
use common::*;

/// The cheats `text` completes on a fresh watcher (`enabled`: cheats already on).
fn typed(text: &[u8], enabled: bool) -> Vec<Cheat> {
    let mut k = CheatKeys::default();
    let mut out = Vec::new();
    let mut on = enabled;
    for &c in text {
        k.key(c, on, false, &mut out);
        on |= out.contains(&Cheat::Enable);
    }
    out
}

#[test]
fn the_enable_code_comes_first() {
    assert_eq!(typed(b"gabbagabbahey", false), [Cheat::Enable]);
    assert_eq!(typed(b"GABBAGABBAHEY", false), [Cheat::Enable], "Descent compares scan codes: case does not matter");
    // Nothing else works until cheats are on.
    assert_eq!(typed(b"scourge mitzi racerx", false), []);
    assert_eq!(typed(b"gabbagabbaheyscourge", false), [Cheat::Enable, Cheat::Wowie]);
}

#[test]
fn a_wrong_key_starts_the_code_over_without_counting_itself() {
    // The extra g breaks the run and is not taken as a new first letter.
    assert_eq!(typed(b"ggabbagabbahey", false), []);
    assert_eq!(typed(b"gg gabbagabbahey", false), [Cheat::Enable]);
    // Any other key (0: Shift, an arrow, a digit...) breaks a code too.
    assert_eq!(typed(b"scou\0rge", true), []);
    assert_eq!(typed(b"scou1rge", true), []);
}

#[test]
fn every_code() {
    let all: &[(&[u8], Cheat)] = &[
        (b"scourge", Cheat::Wowie),
        (b"bigred", Cheat::Wowie2),
        (b"mitzi", Cheat::AllKeys),
        (b"racerx", Cheat::Invulnerable),
        (b"guile", Cheat::Cloak),
        (b"twilight", Cheat::Shields),
        (b"farmerjoe", Cheat::Warp),
        (b"astral", Cheat::Astral),
        (b"buggin", Cheat::Turbo),
        (b"bruin", Cheat::ExtraLife),
        (b"flash", Cheat::ExitPath),
        (b"ahimsa", Cheat::RobotFiring),
        (b"poboys", Cheat::KillReactor),
        (b"porgys", Cheat::RapidFire),
        (b"lunacy", Cheat::Lunacy),
        (b"pletch123", Cheat::Paint(123)),
        (b"pletch007", Cheat::Paint(7)),
    ];
    for &(text, c) in all {
        assert_eq!(typed(text, true), [c], "{}", core::str::from_utf8(text).unwrap());
    }
    // Typed twice in a row they work twice, except `buggin`: its index is not reset
    // when it completes, so the next key always breaks it (as in game.c).
    assert_eq!(typed(b"racerxracerx", true), [Cheat::Invulnerable; 2]);
    assert_eq!(typed(b"bugginbuggin", true), [Cheat::Turbo]);
    assert_eq!(typed(b"buggin buggin", true), [Cheat::Turbo; 2]);
    // `pletch` wants exactly three digits.
    assert_eq!(typed(b"pletch12x", true), []);
}

#[test]
fn no_pletch_during_the_exit_sequence() {
    let mut k = CheatKeys::default();
    let mut out = Vec::new();
    for &c in b"pletch123" {
        k.key(c, true, true, &mut out);
    }
    assert!(out.is_empty());
}

#[test]
fn warp_level_reads_like_atoi() {
    assert_eq!(Game::warp_level("3", 7), Some(3));
    assert_eq!(Game::warp_level(" 7x", 7), Some(7));
    assert_eq!(Game::warp_level("8", 7), None);
    assert_eq!(Game::warp_level("0", 7), None);
    assert_eq!(Game::warp_level("", 7), None);
}

fn type_in(g: &mut Game, text: &[u8]) -> Option<Cheat> {
    let mut last = None;
    for &c in text {
        last = g.cheat_key(c).or(last);
    }
    last
}

fn messages(g: &mut Game) -> Vec<String> {
    g.drain_events().filter_map(|e| if let Event::Message(t) = e { Some(t.as_str().to_string()) } else { None }).collect()
}

#[test]
fn cheats_on_zero_the_score_and_stop_scoring() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        g.add_score(1234);
        type_in(&mut g, b"gabbagabbahey");
        assert!(g.player.cheats.enabled);
        assert_eq!(g.player.score, 0);
        let ev: Vec<Event> = g.drain_events().collect();
        assert!(ev.contains(&Event::Message(ascent_engine::text!("Cheats Enabled!!"))), "{}: {ev:?}", d.name);
        let snd = if t.shareware { 156 } else { 200 };
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id, .. } if *id == snd)), "{}: SOUND_CHEATER", d.name);
        g.add_score(500);
        assert_eq!(g.player.score, 0, "{}: add_points_to_score does nothing", d.name);
        assert_eq!(g.level_bonus().total, 0, "{}: no bonus for a cheater", d.name);
        assert_eq!(g.player.score, 0);
    }
}

#[test]
fn weapons_keys_shields_and_lives() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        type_in(&mut g, b"gabbagabbahey");
        g.player.shields = 50.0;
        type_in(&mut g, b"scourge");
        let p = g.player;
        assert_eq!((p.primaries, p.vulcan_ammo, p.laser_level, p.quad_lasers, p.energy), (0b111, VULCAN_AMMO_MAX, 3, true, 200.0), "{}", d.name);
        assert_eq!(p.secondary_ammo, [20, 10, 10, 0, 0]);
        type_in(&mut g, b"bigred");
        let p = g.player;
        if t.shareware {
            assert_eq!((p.primaries, p.secondary_ammo), (0b111, [20, 10, 10, 0, 0]), "shareware: no plasma, fusion, smart, mega");
        } else {
            assert_eq!((p.primaries, p.secondary_ammo), (0x1f, SECONDARY_AMMO_MAX));
        }
        type_in(&mut g, b"mitzi");
        assert_eq!(g.player.keys, keys::BLUE | keys::RED | keys::GOLD);
        type_in(&mut g, b"twilight");
        assert_eq!(g.player.shields, MAX_SHIELDS);
        let lives = g.player.lives;
        type_in(&mut g, b"bruin");
        assert_eq!(g.player.lives, lives + 1);
        g.player.lives = 50;
        type_in(&mut g, b"bruin");
        assert_eq!(g.player.lives, 50, "no more than 50");
        let m = messages(&mut g);
        for s in ["Wowie Zowie Weapons!!", "SUPER Wowie Zowie Weapons!!", "All Keys!", "Shields Recharged!", "Extra life!"] {
            assert!(m.iter().any(|x| x == s), "{}: {s:?} in {m:?}", d.name);
        }
    }
}

#[test]
fn toggles() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        type_in(&mut g, b"gabbagabbahey");
        messages(&mut g);
        type_in(&mut g, b"racerx");
        assert!(g.player.invulnerable > 1000.0, "{}", d.name);
        type_in(&mut g, b"racerx");
        assert_eq!(g.player.invulnerable, 0.0);
        type_in(&mut g, b"guile");
        assert_eq!(g.player.cloak, 30.0);
        type_in(&mut g, b"guile");
        assert_eq!(g.player.cloak, 0.0);
        type_in(&mut g, b"ahimsa");
        assert!(!g.robots.firing);
        type_in(&mut g, b"ahimsa");
        assert!(g.robots.firing);
        assert_eq!(
            messages(&mut g),
            ["Invulnerability On!", "Invulnerability Off!", "Cloak On!", "Cloak Off!", "Robot firing Off!", "Robot firing On!"]
        );
        // Lunacy: insane difficulty with rookie firing.
        g.difficulty = 1;
        let r = g.tables.robots.iter().flatten().next().copied().unwrap();
        type_in(&mut g, b"lunacy");
        assert_eq!(g.difficulty, 4);
        let r2 = g.tables.robots.iter().flatten().next().copied().unwrap();
        assert_eq!((r2.firing_wait[4], r2.rapidfire_count[4]), (r.firing_wait[1], r.rapidfire_count[1]), "{}", d.name);
        type_in(&mut g, b"lunacy");
        assert_eq!(g.difficulty, 1);
        let r3 = g.tables.robots.iter().flatten().next().copied().unwrap();
        assert_eq!((r3.firing_wait[4], r3.rapidfire_count[4]), (r.firing_wait[4], r.rapidfire_count[4]));
        assert_eq!(messages(&mut g), ["Robots move fast, fire seldom", "Robots are normal"]);
        type_in(&mut g, b"pletch042");
        assert_eq!(g.player.cheats.paint, Some(42));
        type_in(&mut g, b"pletch999");
        assert_eq!(g.player.cheats.paint, None);
    }
}

#[test]
fn lunacy_carries_into_the_next_level() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let mut g = game(&t, &hog, &names[0]);
        type_in(&mut g, b"gabbagabbaheylunacy");
        let prev = g.player;
        let mut g2 = game(&t, &hog, &names[1]);
        g2.carry_over(&prev);
        g2.difficulty = 2;
        g2.step(&Input::default(), 1.0 / 60.0);
        assert_eq!(g2.difficulty, 4, "{}", d.name);
        type_in(&mut g2, b"lunacy");
        assert_eq!(g2.difficulty, 2, "{}: back to the game's own difficulty", d.name);
    }
}

#[test]
fn turbo_runs_twice_the_ticks() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        type_in(&mut g, b"gabbagabbaheybuggin");
        assert!(g.player.cheats.turbo);
        let t0 = g.ticks;
        for _ in 0..30 {
            g.step(&Input::default(), 1.0 / 60.0);
        }
        assert_eq!(g.ticks - t0, 60, "{}", d.name);
    }
}

#[test]
fn poboys_starts_the_countdown() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        type_in(&mut g, b"poboys");
        assert!(g.reactor.countdown.is_none(), "{}: not before cheats are on", d.name);
        type_in(&mut g, b"gabbagabbaheypoboys");
        assert!(g.reactor.countdown.is_some(), "{}", d.name);
        assert!(g.drain_events().any(|e| e == Event::ReactorDestroyed));
    }
}

#[test]
fn porgys_rapid_fire_and_mega_wowie() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        g.robots.firing = false;
        type_in(&mut g, b"gabbagabbaheyporgys");
        assert!(g.player.cheats.rapid_fire);
        assert_eq!((g.player.shields, g.player.energy, g.player.vulcan_ammo), (200.0, 200.0, 200), "{}", d.name);
        assert_eq!(g.player.secondary_ammo[..3], [200; 3]);
        assert!(messages(&mut g).iter().any(|m| m == "MEGA-WOWIE-ZOWIE!"));
        // Laser bolts: a 25th of a second apart instead of a quarter.
        let fire = Input { fire_primary: true, ..Default::default() };
        for _ in 0..60 {
            g.step(&fire, 1.0 / 60.0);
        }
        let shots = g.drain_events().filter(|e| matches!(e, Event::Fired { .. })).count();
        assert!(shots >= 20, "{}: {shots} volleys in a second", d.name);
    }
}

#[test]
fn flash_marks_the_way_to_the_exit_once() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        g.player.keys = keys::BLUE | keys::RED | keys::GOLD;
        let energy = |g: &Game| g.objects.iter().filter(|(_, o)| o.kind == obj_type::POWERUP && o.id == 1).count();
        let before = energy(&g);
        type_in(&mut g, b"gabbagabbaheyflash");
        let added = energy(&g) - before;
        assert!(added > 3, "{}: {added} markers", d.name);
        assert!(messages(&mut g).iter().any(|m| m == "Exit path illuminated!"));
        type_in(&mut g, b"flash");
        assert_eq!(energy(&g) - before, added, "{}: once a level", d.name);
    }
}

#[test]
fn astral_flies_through_a_closed_door() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        g.robots.firing = false;
        g.robots.enabled = false;
        // A keyed door the player cannot open.
        let Some(w) = g.walls.walls.iter().find(|w| w.kind == wall_type::DOOR && w.keys != 0).copied() else {
            eprintln!("{}: no keyed door", d.name);
            continue;
        };
        let (seg, side) = (usize::from(w.seg), usize::from(w.side));
        let child = usize::from(g.mine.segs[seg].sides[side].child.unwrap());
        let fly_at = |g: &mut Game| {
            let c = g.mine.segs[seg].center;
            let dir = (g.mine.side_center(seg, side) - c).normalized();
            let id = g.player_id;
            let p = g.objects.get_mut(id).unwrap();
            p.pos = c;
            p.segment = seg as u16;
            p.phys.velocity = dir * 80.0;
            for _ in 0..30 {
                g.step(&Input::default(), 1.0 / 60.0);
            }
            usize::from(g.player_object().segment)
        };
        assert_ne!(fly_at(&mut g), child, "{}: the door stops the ship", d.name);
        type_in(&mut g, b"gabbagabbaheyastral");
        assert!(g.player.cheats.ghost);
        assert_ne!(fly_at(&mut g), seg, "{}: a ghost passes it", d.name);
    }
}
