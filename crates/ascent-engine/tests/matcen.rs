//! Robot generators and fuel centers (fuelcen.c) on real level data.

use ascent_engine::api::Event;
use ascent_engine::game::Game;
use ascent_engine::Input;
use ascent_formats::gamedata::{obj_type, trigger_flags};
use ascent_formats::hog::Hog;
use ascent_formats::level::special;

mod common;
use common::*;

/// The first level with a matcen trigger: the game, the wall side carrying the
/// trigger and the matcen segment it switches on.
fn matcen_level(t: &ascent_engine::GameTables, hog: &Hog, names: &[String]) -> Option<(Game, (usize, usize), u16)> {
    for n in names {
        let g = game(t, hog, n);
        for w in &g.walls.walls {
            let Some(tr) = usize::try_from(w.trigger).ok().and_then(|i| g.walls.triggers.get(i)) else { continue };
            if tr.flags & trigger_flags::MATCEN == 0 {
                continue;
            }
            let Some(&(seg, _)) = tr.links.iter().find(|&&(s, _)| g.matcens.list.iter().any(|m| m.segment == s)) else { continue };
            let side = (usize::from(w.seg), usize::from(w.side));
            return Some((g, side, seg));
        }
    }
    None
}

/// Robots made by the matcens (not in the level's object list).
fn made_robots(g: &Game) -> Vec<u8> {
    g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT && o.level_index.is_none()).map(|(_, o)| o.id).collect()
}

fn run(g: &mut Game, secs: f32, sounds: &mut Vec<i16>) {
    let input = Input::default();
    for _ in 0..(secs * 30.0) as usize {
        g.step(&input, 1.0 / 30.0);
        for e in g.drain_events() {
            if let Event::Sound { id, .. } = e {
                sounds.push(id);
            }
        }
    }
}

/// Removes the matcens' robots (the player shooting them as they appear).
fn clear(g: &mut Game) {
    let ids: Vec<_> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT && o.level_index.is_none()).map(|(i, _)| i).collect();
    for id in ids {
        g.objects.remove(id);
    }
}

/// `run`, removing new robots every frame; returns their types.
fn run_clearing(g: &mut Game, secs: f32, sounds: &mut Vec<i16>) -> Vec<u8> {
    let mut types = Vec::new();
    for _ in 0..(secs * 30.0) as usize {
        run(g, 1.0 / 30.0, sounds);
        types.extend(made_robots(g));
        clear(g);
    }
    types
}

#[test]
fn a_triggered_matcen_makes_robots_up_to_its_capacity() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let (mut g, (seg, side), mseg) = matcen_level(&t, &hog, &names).expect("a level with a matcen trigger");
        g.difficulty = 1; // capacity 4, on for 28 s
        g.robots.firing = false;
        g.player.invulnerable = 1e6;
        g.fire_trigger(seg, side);
        let m = *g.matcens.list.iter().find(|m| m.segment == mseg).unwrap();
        assert!(m.enabled, "{}: the trigger switched the matcen on", d.name);
        assert_eq!((m.lives, m.capacity), (2, 4));
        // A trigger may switch on several matcens.
        let on: Vec<_> = g.matcens.list.iter().filter(|m| m.enabled).copied().collect();
        let k = on.len() as u32;
        let flags = on.iter().fold(0, |f, m| f | m.robot_flags);
        assert_ne!(flags, 0, "{}", d.name);

        let mut sounds = Vec::new();
        run(&mut g, 1.0, &mut sounds);
        assert_eq!(g.matcens.made_total, k, "{}: the first robot comes half a morph clip in", d.name);
        // The player "kills" each robot as it appears, so none blocks the matcen.
        let mut made = made_robots(&g);
        clear(&mut g);
        made.extend(run_clearing(&mut g, 30.0, &mut sounds));
        assert_eq!(g.matcens.made_total, 4 * k, "{}: capacity 4 at rookie, made {:?}", d.name, made);
        assert_eq!(made.len() as u32, 4 * k, "{}: every robot seen", d.name);
        for &id in &made {
            assert!(flags & (1 << id) != 0, "{}: robot type {id} allowed by {flags:#x}", d.name);
        }
        let morph_sound = t.vclips[10].sound;
        if morph_sound >= 0 {
            assert!(sounds.contains(&morph_sound), "{}: the morphing clip's sound", d.name);
        }
        assert!(g.matcens.list.iter().all(|m| !m.enabled), "{}: switched off after 28 s", d.name);

        // Two more activations, then none.
        for lives in [1, 0] {
            g.matcen_on(mseg);
            let m = *g.matcens.list.iter().find(|m| m.segment == mseg).unwrap();
            assert!(m.enabled && m.lives == lives, "{}", d.name);
            run_clearing(&mut g, 30.0, &mut sounds);
        }
        assert_eq!(g.matcens.made_total, 4 * k + 8, "{}: three activations of 4", d.name);
        g.matcen_on(mseg);
        assert!(!g.matcens.list.iter().find(|m| m.segment == mseg).unwrap().enabled, "{}: no fourth activation", d.name);
    }
}

#[test]
fn matcens_keep_running_once_the_reactor_is_destroyed() {
    // Descent's `robotmaker_proc` has no reactor check: the generators run through the
    // countdown.
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let (mut g, (seg, side), _) = matcen_level(&t, &hog, &names).expect("a level with a matcen trigger");
        g.robots.firing = false;
        g.player.invulnerable = 1e6;
        if let Some(id) = g.reactor.id {
            g.damage_reactor(id, 1e6);
        } else {
            continue;
        }
        assert!(g.reactor.countdown.is_some());
        g.fire_trigger(seg, side);
        let mut sounds = Vec::new();
        let made = run_clearing(&mut g, 10.0, &mut sounds);
        assert!(!made.is_empty(), "{}", d.name);
    }
}

#[test]
fn a_fuel_center_refills_energy_to_100() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let mut found = false;
        for n in &names {
            let mut g = game(&t, &hog, n);
            let Some(seg) = (0..g.mine.segs.len()).find(|&s| g.matcens.special[s] == special::FUELCEN) else { continue };
            found = true;
            g.robots.firing = false;
            g.player.invulnerable = 1e6;
            let pid = g.player_id;
            let c = g.mine.segs[seg].center;
            let p = g.objects.get_mut(pid).unwrap();
            p.pos = c;
            p.segment = seg as u16;
            g.player.energy = 10.0;
            let mut sounds = Vec::new();
            run(&mut g, 2.0, &mut sounds);
            let e = g.player.energy;
            assert!((e - 60.0).abs() < 1.0, "{} {n}: 25 a second for 2 s from 10, got {e}", d.name);
            let hums = sounds.iter().filter(|&&s| s == 62).count();
            assert!((7..=9).contains(&hums), "{} {n}: refuel sound every 0.25 s, {hums} times", d.name);
            run(&mut g, 4.0, &mut sounds);
            assert_eq!(g.player.energy, 100.0, "{} {n}: stops at 100", d.name);
            break;
        }
        assert!(found, "{}: a level with a fuel center", d.name);
    }
}

#[test]
fn nothing_hurts_the_player_after_the_exit() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let mut g = game(&t, &hog, &names[0]);
        let exit = g.walls.walls.iter().find(|w| {
            usize::try_from(w.trigger).ok().and_then(|i| g.walls.triggers.get(i)).is_some_and(|tr| tr.flags & trigger_flags::EXIT != 0)
        });
        let w = *exit.expect("level 1 has an exit trigger");
        let id = g.reactor.id.expect("level 1 has a reactor");
        g.damage_reactor(id, 1e6);
        g.fire_trigger(usize::from(w.seg), usize::from(w.side));
        let ended = g.drain_events().any(|e| matches!(e, Event::LevelEnd { .. }));
        assert!(ended, "{}: the exit ended the level", d.name);
        let (lives, shields) = (g.player.lives, g.player.shields);
        g.damage_player(50.0);
        assert_eq!(g.player.shields, shields, "{}: no damage after the exit", d.name);
        assert!(!g.robots.firing);
        let mut sounds = Vec::new();
        run(&mut g, 60.0, &mut sounds);
        assert_eq!(g.player.lives, lives, "{}: the mine can't take a life after the exit", d.name);
        assert!(!sounds.contains(&33), "{}: no mine blast", d.name);
        assert!(!g.player.dead);
    }
}
