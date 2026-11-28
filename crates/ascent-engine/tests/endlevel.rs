//! The exit sequence on real level data: from the exit trigger, the ship flies down the
//! tunnel segment by segment to the exit side, the camera takes over a third of the way
//! in, the ship leaves the mine (which blows up), and the sequence ends after the
//! original's 2 s outside + 3 s stopped. The camera stays finite throughout.

use ascent_engine::api::Event;
use ascent_engine::endlevel::{EndLevel, EndStage, FLY_SPEED, SOUND_BIG_ENDLEVEL_EXPLOSION};
use ascent_engine::Game;
use ascent_formats::endlevel;
use ascent_formats::gamedata::{trigger_flags, GameData};
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_render::math::{Mat3, Vec3};

mod common;
use common::*;

/// The game on `name` with the player just through the exit trigger, flying on.
fn at_exit_trigger(t: &ascent_engine::GameTables, hog: &Hog, name: &str) -> Option<(Game, (u16, u8), endlevel::EndLevelData)> {
    let bytes = hog.get(name)?;
    let level = Level::parse(bytes).ok()?;
    let gd = GameData::parse(bytes, level.gamedata_range.clone()).ok()?;
    let exit = endlevel::find_exit(&level)?;
    let end = endlevel::load(hog, name, "level01.rdl")?;
    let w = gd.walls.iter().find(|w| w.trigger >= 0 && gd.triggers.get(w.trigger as usize).is_some_and(|tr| tr.flags & trigger_flags::EXIT != 0))?;
    let (seg, side) = (w.segment as usize, w.side as usize);
    let mut g = game(t, hog, name);
    let into = g.mine.segs[seg].sides[side].child? as usize;
    let c = g.mine.side_center(seg, side);
    let dir = (g.mine.segs[into].center - c).normalized();
    let up = g.mine.side_center(into, 1) - g.mine.side_center(into, 3);
    let pid = g.player_id;
    let p = g.objects.get_mut(pid).unwrap();
    p.pos = c + dir * 1.0;
    p.segment = into as u16;
    p.orient = Mat3::look_along(dir, up);
    p.phys.velocity = dir * 30.0;
    Some((g, exit, end))
}

fn finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn connected(g: &Game, a: usize, b: usize) -> bool {
    g.mine.segs[a].sides.iter().any(|s| s.child.map(usize::from) == Some(b))
}

struct Run {
    stages: Vec<(EndStage, f32)>,
    ship_segs: Vec<usize>,
    sounds: Vec<i16>,
    el: EndLevel,
    total: f32,
}

fn run(g: &mut Game, mut el: EndLevel, dt: f32) -> Run {
    let mut stages = vec![(el.stage(), 0.0)];
    let mut ship_segs = vec![g.player_object().segment as usize];
    let mut sounds = Vec::new();
    let mut t = 0.0;
    while t < 60.0 {
        let s = g.endlevel_tick(&mut el, dt);
        t += dt;
        for e in g.drain_events() {
            if let Event::Sound { id, .. } = e {
                sounds.push(id);
            }
        }
        if s != stages.last().unwrap().0 {
            stages.push((s, el.time));
        }
        let (cam, seg) = el.camera(&g.mine);
        assert!(finite(cam.pos) && finite(cam.orient.f) && finite(cam.orient.u) && finite(cam.orient.r), "camera at {:?} in {:?}", cam, s);
        assert!((cam.orient.f.len() - 1.0).abs() < 1e-2, "{:?}", cam.orient);
        assert!(seg < g.mine.segs.len());
        if s.inside() {
            let ps = g.player_object().segment as usize;
            if *ship_segs.last().unwrap() != ps {
                ship_segs.push(ps);
            }
        }
        if s == EndStage::Done {
            break;
        }
    }
    Run { stages, ship_segs, sounds, el, total: t }
}

#[test]
fn level1_exit_sequence() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let Some((mut g, exit, end)) = at_exit_trigger(&t, &hog, &names[0]) else {
            panic!("{}: no exit trigger / end data on level 1", d.name);
        };
        let start_seg = g.player_object().segment as usize;
        let el = g.start_endlevel(&end, exit).unwrap_or_else(|| panic!("{}: the sequence did not start", d.name));
        assert_eq!(el.exit_seg, usize::from(exit.0));
        assert!(el.tunnel_length >= 3, "{}: tunnel of {}", d.name, el.tunnel_length);
        let transition = el.transition_seg;
        let tunnel = el.tunnel_length;
        let r = run(&mut g, el, 1.0 / 30.0);
        let names: Vec<&str> = r.stages.iter().map(|s| s.0.name()).collect();
        eprintln!("{}: tunnel {} segments; stages {:?}; ship segments {:?}; {:.2} s", d.name, tunnel, r.stages, r.ship_segs, r.total);
        assert_eq!(names, ["flythrough", "lookback", "outside", "stopped", "done"], "{}", d.name);
        let at = |s: EndStage| r.stages.iter().find(|x| x.0 == s).unwrap().1;
        // The original's timers: 2 s outside, 3 s stopped (a tick of slack each).
        let tick = g.tick_secs();
        assert!(((at(EndStage::Stopped) - at(EndStage::Outside)) - 2.0).abs() <= 2.0 * tick + 1e-3);
        assert!(((at(EndStage::Done) - at(EndStage::Stopped)) - 3.0).abs() <= 2.0 * tick + 1e-3);
        // Inside: about the tunnel's length at 50 units/s (segments are ~20 units).
        let inside = at(EndStage::Outside);
        assert!(inside > tunnel as f32 * 5.0 / FLY_SPEED && inside < tunnel as f32 * 60.0 / FLY_SPEED, "{}: {inside} s inside", d.name);
        // The ship went from segment to neighbouring segment, never back, from where it
        // started down the tunnel, through the transition segment.
        assert_eq!(r.ship_segs[0], start_seg);
        for w in r.ship_segs.windows(2) {
            assert!(connected(&g, w[0], w[1]), "{}: {:?}", d.name, r.ship_segs);
        }
        let mut seen = r.ship_segs.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), r.ship_segs.len(), "{}: revisited {:?}", d.name, r.ship_segs);
        assert!(r.ship_segs.contains(&transition));
        // The camera reached the exit segment; the ship came out and the mine blew.
        assert!(r.el.lights_out(), "{}: the ship never left the mine", d.name);
        assert!(r.el.exit_destroyed());
        assert!(r.sounds.contains(&SOUND_BIG_ENDLEVEL_EXPLOSION));
        let (ship, _) = r.el.ship();
        assert!((ship - r.el.side_exit_point).dot(r.el.exit_orient.f) > 0.0);
        // Ship and camera ended up outside the mine.
        assert!(g.mine.find_segment(ship, None).is_none(), "{}: ship still inside", d.name);
    }
}

#[test]
fn full_sequence_pans_and_chases() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let (mut g, exit, end) = at_exit_trigger(&t, &hog, &names[0]).unwrap();
        let mut el = g.start_endlevel(&end, exit).unwrap();
        el.short_sequence = false;
        let r = run(&mut g, el, 1.0 / 60.0);
        let names: Vec<&str> = r.stages.iter().map(|s| s.0.name()).collect();
        eprintln!("{}: {:?}", d.name, r.stages);
        assert_eq!(&names[..4], ["flythrough", "lookback", "outside", "stopped"]);
        assert!(names.contains(&"panning"), "{}: {names:?}", d.name);
    }
}

#[test]
fn no_sequence_without_a_tunnel_to_the_exit() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let (_, exit, end) = at_exit_trigger(&t, &hog, &names[0]).unwrap();
        // At the level start the way on is not the exit tunnel.
        let mut g = game(&t, &hog, &names[0]);
        assert!(g.start_endlevel(&end, exit).is_none(), "{}", d.name);
    }
}

#[test]
fn every_level_starts_its_sequence() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        for name in level_names(&hog) {
            let Some((mut g, exit, end)) = at_exit_trigger(&t, &hog, &name) else {
                eprintln!("{}: {name}: no exit trigger", d.name);
                continue;
            };
            let el = g.start_endlevel(&end, exit);
            let Some(el) = el else {
                eprintln!("{}: {name}: no sequence (the trigger is not at a tunnel to the exit)", d.name);
                continue;
            };
            // At the NV1's frame times (0.18 s) as well as a smooth 30 fps.
            let r = run(&mut g, el, 0.18);
            eprintln!("{}: {name}: tunnel {}, {:?}", d.name, r.el.tunnel_length, r.stages.iter().map(|s| (s.0.name(), (s.1 * 10.0).round() / 10.0)).collect::<Vec<_>>());
            down_the_tunnel(&d.name, &name, &g, &r);
            let (mut g, exit, end) = at_exit_trigger(&t, &hog, &name).unwrap();
            let el = g.start_endlevel(&end, exit).unwrap();
            let r = run(&mut g, el, 1.0 / 30.0);
            down_the_tunnel(&d.name, &name, &g, &r);
        }
    }
}

/// The sequence went down the tunnel and out: every stage, no segment twice, inside for
/// about the tunnel's length at FLY_SPEED, and never the MAX_SECONDS cap. (Before the
/// path was kept, a flyer that drifted beside the tunnel toured the mine until the cap:
/// 96 s on the real NV1, level 2, 2026-11-06.)
fn down_the_tunnel(dataset: &str, name: &str, g: &Game, r: &Run) {
    let names: Vec<&str> = r.stages.iter().map(|s| s.0.name()).collect();
    assert_eq!(names, ["flythrough", "lookback", "outside", "stopped", "done"], "{dataset}: {name}");
    for w in r.ship_segs.windows(2) {
        assert!(connected(g, w[0], w[1]), "{dataset}: {name}: {:?}", r.ship_segs);
    }
    let mut seen = r.ship_segs.clone();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), r.ship_segs.len(), "{dataset}: {name}: revisited {:?}", r.ship_segs);
    let outside = r.stages.iter().find(|s| s.0 == EndStage::Outside).unwrap().1;
    let tunnel = r.el.tunnel_length as f32;
    assert!(outside < tunnel * 60.0 / FLY_SPEED && outside < 40.0, "{dataset}: {name}: {outside} s inside for {tunnel} segments");
    assert!(r.el.lights_out(), "{dataset}: {name}: the ship never left the mine");
}

/// Sliding sideways (or up) into the exit trigger instead of flying through it: the
/// sequence must still find the tunnel and follow it. Descent chose the way on from
/// the direction of motion; a player strafing into the trigger sent its flythrough
/// back into the mine (Carc's stream, 2026-11-03).
#[test]
fn sliding_into_the_trigger() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        for name in level_names(&hog) {
            for side in [0usize, 1] {
                let Some((mut g, exit, end)) = at_exit_trigger(&t, &hog, &name) else { continue };
                let pid = g.player_id;
                let p = g.objects.get_mut(pid).unwrap();
                let v = if side == 0 { p.orient.r } else { p.orient.u };
                p.phys.velocity = v * 30.0 + p.orient.f * 2.0;
                let Some(el) = g.start_endlevel(&end, exit) else {
                    eprintln!("{}: {name}: no sequence", d.name);
                    continue;
                };
                let r = run(&mut g, el, 1.0 / 30.0);
                eprintln!("{}: {name} sliding {}: tunnel {}, {:?}", d.name, if side == 0 { "right" } else { "up" }, r.el.tunnel_length, r.stages.iter().map(|s| (s.0.name(), (s.1 * 10.0).round() / 10.0)).collect::<Vec<_>>());
                down_the_tunnel(&d.name, &name, &g, &r);
            }
        }
    }
}

/// The bug from the real-hardware run of shareware level 1: shooting the exit door
/// ended the level (the shot fired the door's exit trigger) with the reactor alive,
/// and the exit sequence then had no tunnel to fly. As Descent: the exit door is
/// locked, lasers and bumps don't open it or fire its trigger, the reactor's death
/// opens it (its trigger list), and flying through it ends the level with the sequence.
#[test]
fn level1_exit_opens_only_with_the_reactor() {
    use ascent_engine::fvi::HitKind;
    use ascent_engine::walls::{door_state, wall_flags};
    use ascent_engine::Input;
    use ascent_formats::gamedata::wall_type;
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let bytes = hog.get(&names[0]).unwrap();
        let exit = endlevel::find_exit(&Level::parse(bytes).unwrap()).unwrap();
        let end = endlevel::load(&hog, &names[0], "level01.rdl").unwrap();
        let mut g = game(&t, &hog, &names[0]);
        g.robots.firing = false;
        g.player.invulnerable = 1e6;
        let wi = (0..g.walls.walls.len())
            .find(|&i| usize::try_from(g.walls.walls[i].trigger).ok().and_then(|k| g.walls.triggers.get(k)).is_some_and(|tr| tr.flags & trigger_flags::EXIT != 0))
            .expect("level 1 has an exit trigger");
        let w = g.walls.walls[wi];
        let (seg, side) = (usize::from(w.seg), usize::from(w.side));
        assert_eq!(w.kind, wall_type::DOOR, "{}: the exit trigger sits on a door", d.name);
        assert_ne!(w.flags & wall_flags::DOOR_LOCKED, 0, "{}: the exit door loads locked", d.name);
        assert!(g.walls.reactor_links.contains(&(w.seg, w.side)), "{}: the reactor's trigger list opens it: {:?}", d.name, g.walls.reactor_links);

        let ended = |ev: &[Event]| ev.iter().any(|e| matches!(e, Event::LevelEnd { .. }));
        let door_opened = |ev: &[Event]| ev.iter().any(|e| matches!(e, Event::DoorOpening { segment, side: s } if usize::from(*segment) == seg && usize::from(*s) == side));
        let aim = |g: &mut Game| {
            let c = g.mine.segs[seg].center;
            let dir = (g.mine.side_center(seg, side) - c).normalized();
            let pid = g.player_id;
            let p = g.objects.get_mut(pid).unwrap();
            p.pos = c;
            p.segment = seg as u16;
            p.orient = Mat3::look_along(dir, if dir.y.abs() > 0.9 { ascent_render::math::vec3(0.0, 0.0, 1.0) } else { ascent_render::math::vec3(0.0, 1.0, 0.0) });
            p.phys.velocity = Vec3::ZERO;
            p.phys.rotvel = Vec3::ZERO;
            dir
        };
        let run = |g: &mut Game, input: Input, secs: f32, stop_at_end: bool| -> Vec<Event> {
            let mut ev = Vec::new();
            for _ in 0..(secs * 60.0) as usize {
                g.step(&input, 1.0 / 60.0);
                ev.extend(g.drain_events());
                if stop_at_end && ended(&ev) {
                    break;
                }
            }
            ev
        };

        // Shoot the locked door from its segment's centre: the bolts hit it, it stays
        // shut and the level goes on.
        let dir = aim(&mut g);
        let c = g.mine.segs[seg].center;
        let hit = g.sweep(seg, c, c + dir * 100.0, 0.1);
        assert_eq!(hit.kind, HitKind::Wall { seg: seg as u16, side: side as u8 }, "{}: the line of fire ends at the door", d.name);
        let hits = g.weapons.stats.wall_hits;
        let ev = run(&mut g, Input { fire_primary: true, ..Default::default() }, 2.0, false);
        assert!(g.weapons.stats.wall_hits > hits, "{}: the bolts hit the door", d.name);
        assert!(!ended(&ev), "{}: shooting the exit door ended the level", d.name);
        assert!(!door_opened(&ev), "{}: the shots opened the locked door", d.name);
        assert_eq!(g.walls.walls[wi].state, door_state::CLOSED, "{}", d.name);
        assert!(!g.walls.fly[seg * 6 + side], "{}", d.name);

        // Ramming it does nothing either.
        aim(&mut g);
        let ev = run(&mut g, Input { thrust: ascent_render::math::vec3(0.0, 0.0, 1.0), ..Default::default() }, 2.0, false);
        assert!(!ended(&ev) && !door_opened(&ev), "{}: bumping the locked exit door", d.name);
        assert_eq!(g.walls.walls[wi].state, door_state::CLOSED, "{}", d.name);

        // The reactor dies: the door opens and stays open.
        let id = g.reactor.id.expect("level 1 has a reactor");
        g.damage_reactor(id, 1e6);
        assert_ne!(g.walls.walls[wi].state, door_state::CLOSED, "{}: the reactor's death opens the exit door", d.name);
        aim(&mut g);
        let ev = run(&mut g, Input::default(), 3.0, false);
        assert!(!ended(&ev), "{}", d.name);
        assert!(g.walls.fly[seg * 6 + side], "{}: the exit door is open", d.name);

        // Fly through: the level ends and the exit sequence starts down the tunnel.
        aim(&mut g);
        let ev = run(&mut g, Input { thrust: ascent_render::math::vec3(0.0, 0.0, 1.0), ..Default::default() }, 5.0, true);
        assert!(ev.iter().any(|e| matches!(e, Event::LevelEnd { secret: false, .. })), "{}: flying through the open exit ends the level", d.name);
        let el = g.start_endlevel(&end, exit).unwrap_or_else(|| panic!("{}: no exit sequence from segment {}", d.name, g.player_object().segment));
        assert_eq!(el.exit_seg, usize::from(exit.0));
    }
}
