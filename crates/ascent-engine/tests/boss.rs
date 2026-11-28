//! Bosses and cloaked robots on real level data: the level 7 boss (both games) cloaks,
//! teleports and dies in a roll that starts the countdown; the registered game's super
//! boss (level 27) gates robots in; cloaked robots are drawn cloaked and still hurt.

use ascent_engine::api::Event;
use ascent_engine::object::object_flags;
use ascent_engine::robots::boss::{cloak_draw, CloakDraw, BOSS_CLOAK_DURATION, BOSS_DEATH_DURATION, SUPER_BOSS_GATE_LIST};
use ascent_engine::{Game, Input, ObjId};
use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Mat3, Vec3};

mod common;
use common::*;

fn boss_level(d: &Data, index: usize) -> Option<Game> {
    let (t, hog) = tables(d);
    let names = level_names(&hog);
    let mut g = game(&t, &hog, names.get(index)?);
    g.difficulty = 1;
    Some(g)
}

fn find_boss(g: &Game) -> ObjId {
    g.objects.iter().find(|(_, o)| o.kind == obj_type::ROBOT && g.tables.robot(o.id).is_some_and(|r| r.boss != 0)).map(|(id, _)| id).expect("a boss")
}

/// Puts the player at the centre of segment `seg`.
fn put_player(g: &mut Game, seg: u16) {
    let c = g.mine.segs[usize::from(seg)].center;
    let pid = g.player_id;
    let p = g.objects.get_mut(pid).unwrap();
    p.pos = c;
    p.segment = seg;
    p.phys.velocity = Vec3::ZERO;
}

fn step(g: &mut Game, ev: &mut Vec<Event>) {
    g.step(&Input::default(), 1.0 / 30.0);
    ev.extend(g.drain_events());
}

#[test]
fn boss_cloaks_teleports_and_dies_into_the_countdown() {
    for d in datasets() {
        let Some(mut g) = boss_level(&d, 6) else { continue };
        let boss = find_boss(&g);
        let reactor = g.reactor.id.expect("the level has a (ghosted) reactor object");
        let start_seg = g.objects.get(boss).unwrap().segment;
        // The player next to the boss, in sight; nobody shoots the player.
        put_player(&mut g, start_seg);
        g.robots.firing = false;
        let mut ev = Vec::new();
        step(&mut g, &mut ev);
        let b = *g.boss();
        assert_eq!(b.id, Some(boss), "{}", d.name);
        assert_eq!(b.flag, 1);
        assert!(b.n_teleport > 10, "{}: {} teleport segments", d.name, b.n_teleport);
        assert!(b.n_gate >= b.n_teleport);
        assert_eq!(b.teleport_segs[0], start_seg);
        // The reactor is a ghost on a boss level.
        assert_eq!(g.reactor.id, None, "{}", d.name);
        assert_eq!(g.objects.get(reactor).unwrap().kind, obj_type::GHOST);

        // It cloaks at once, teleports within the cloak, uncloaks after 7 s.
        let mut cloaked_at = None;
        let mut teleported_at = None;
        for _ in 0..30 * 6 {
            step(&mut g, &mut ev);
            if cloaked_at.is_none() && g.robot_cloak(boss).is_some() {
                cloaked_at = Some(g.time);
            }
            if teleported_at.is_none() && g.boss().teleports > 0 {
                teleported_at = Some(g.time);
                assert!(g.robot_cloak(boss).is_some(), "{}: teleported while visible", d.name);
            }
        }
        let cloaked_at = cloaked_at.expect("the boss cloaked");
        let teleported_at = teleported_at.expect("the boss teleported");
        assert!(cloaked_at < 0.2, "{}: cloaked at {cloaked_at}", d.name);
        let into = teleported_at - cloaked_at;
        assert!(into > BOSS_CLOAK_DURATION / 3.0 - 0.1 && into < BOSS_CLOAK_DURATION * 2.0 / 3.0, "{}: teleported {into} s into the cloak", d.name);
        let bo = *g.objects.get(boss).unwrap();
        let b = *g.boss();
        assert!(b.teleport_segs[..b.n_teleport].contains(&bo.segment), "{}: in segment {}", d.name, bo.segment);
        assert!(ev.iter().any(|e| matches!(e, Event::Loop { id: 183, max_distance, .. } if *max_distance == 512.0)), "{}: no roar loop", d.name);
        assert!(b.roaring, "{}: the roar follows the boss from its first teleport", d.name);
        assert_eq!(b.gated, 0, "{}: the level 7 boss doesn't gate", d.name);

        // Descent 1's boss is hurt while cloaked (Descent 2 made it invulnerable).
        assert!(g.robot_cloak(boss).is_some());
        let s0 = g.objects.get(boss).unwrap().shields;
        assert!(!g.damage_robot(boss, 10.0, Some(g.player_id)));
        assert_eq!(g.objects.get(boss).unwrap().shields, s0 - 10.0);
        assert!(g.boss().been_hit);

        // Uncloaks at the end; a hit cloaks it again at once.
        while g.time < b.cloak_end + 0.2 {
            step(&mut g, &mut ev);
        }
        assert!(g.robot_cloak(boss).is_none(), "{}: still cloaked after 7 s", d.name);
        g.robots.boss.hit_this_frame = true;
        step(&mut g, &mut ev);
        step(&mut g, &mut ev);
        assert!(g.robot_cloak(boss).is_some(), "{}: a hit didn't cloak it", d.name);

        // Lethal damage: the death roll, then the blast and the countdown.
        let score0 = g.player.score;
        ev.clear();
        assert!(g.damage_robot(boss, 1e6, Some(g.player_id)));
        assert!(g.boss().dying);
        let died = g.time;
        let mut fireballs = 0;
        while g.time < died + BOSS_DEATH_DURATION - 0.3 {
            step(&mut g, &mut ev);
            let o = g.objects.get(boss).expect("the boss rolls");
            assert_eq!(o.flags & object_flags::EXPLODING, 0);
            fireballs = fireballs.max(g.objects.iter().filter(|(_, o)| o.kind == obj_type::FIREBALL).count());
            assert!(g.reactor.countdown.is_none(), "{}: countdown during the roll", d.name);
        }
        assert!(g.objects.get(boss).unwrap().phys.rotvel.len() > 0.3, "{}: not rolling", d.name);
        assert!(fireballs >= 3, "{}: {fireballs} explosions on the boss", d.name);
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 185, .. })), "{}: no death cry", d.name);
        for _ in 0..30 {
            step(&mut g, &mut ev);
        }
        assert!(g.reactor.countdown.is_some(), "{}: no countdown", d.name);
        assert!(g.reactor.seconds_left() >= 0);
        assert!(g.hud().countdown > 0);
        assert!(ev.iter().any(|e| matches!(e, Event::ReactorDestroyed)));
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 11, .. })), "{}: no final blast", d.name);
        assert!(g.objects.get(boss).map_or(true, |o| o.flags & object_flags::EXPLODING != 0 || o.kind != obj_type::ROBOT));
        // The hit that kills scores the boss's value as for any robot (the caller of
        // `damage_robot` does that); the roll and the blast add nothing.
        assert_eq!(g.player.score, score0, "{}", d.name);
        eprintln!("{}: {} teleport segs, cloaked {cloaked_at:.2}s, teleported {teleported_at:.2}s, {fireballs} fireballs", d.name, b.n_teleport);
    }
}

#[test]
fn super_boss_gates_robots_in() {
    for d in datasets() {
        if d.name != "registered" {
            continue;
        }
        let Some(mut g) = boss_level(&d, 26) else { continue };
        let boss = find_boss(&g);
        let mut ev = Vec::new();
        g.robots.firing = false;
        step(&mut g, &mut ev);
        let b = *g.boss();
        assert_eq!(b.flag, 2);
        assert_eq!(b.gate_interval, 4.5);
        let seg = g.objects.get(boss).unwrap().segment;
        put_player(&mut g, seg);
        let robots0: Vec<ObjId> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(id, _)| id).collect();
        for _ in 0..30 * 12 {
            g.player.shields = 100.0;
            step(&mut g, &mut ev);
        }
        let b = *g.boss();
        assert!(b.gated >= 1, "{}: nothing gated in", d.name);
        let gated: Vec<_> = g.objects.iter().filter(|(id, o)| o.kind == obj_type::ROBOT && !robots0.contains(id) && g.robot_ai(*id).is_some_and(|s| s.gated)).map(|(_, o)| o.id).collect();
        assert!(!gated.is_empty());
        assert!(gated.iter().all(|k| SUPER_BOSS_GATE_LIST.contains(k)), "{gated:?}");
        let alive = gated.len() as i32;
        assert!(alive <= 2 * i32::from(g.difficulty) + 4, "{alive} gated robots");
        eprintln!("{}: {} gated in, {alive} alive: {gated:?}", d.name, b.gated);
    }
}

#[test]
fn cloak_draw_phases() {
    // Cloaking from t=10 to t=17: fade out, darken in, shimmer, darken out, fade in.
    assert_eq!(cloak_draw(10.0, 10.0, 17.0), CloakDraw::Fade(0.5));
    assert_eq!(cloak_draw(10.75, 10.0, 17.0), CloakDraw::Darken(7));
    for k in 0..30 {
        match cloak_draw(12.0 + k as f32 * 0.1, 10.0, 17.0) {
            CloakDraw::Darken(v) => assert!((24..=28).contains(&v)),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(cloak_draw(16.25, 10.0, 17.0), CloakDraw::Darken(7));
    assert_eq!(cloak_draw(17.0, 10.0, 17.0), CloakDraw::Fade(0.5));
}

#[test]
fn cloaked_robots_are_cloaked_and_still_hurt() {
    for d in datasets() {
        // Level 4 has two cloaked "green" robots (type 18, always cloaked).
        let Some(mut g) = boss_level(&d, 3) else { continue };
        let id = g.objects.iter().find(|(_, o)| o.kind == obj_type::ROBOT && o.id == 18).map(|(id, _)| id).expect("a cloaked robot");
        assert_eq!(g.tables.robot(18).unwrap().cloak_type, 1);
        assert!(g.robot_ai(id).unwrap().cloaked);
        assert!(matches!(g.robot_cloak(id), Some(CloakDraw::Darken(24..=28))), "{}: {:?}", d.name, g.robot_cloak(id));
        assert!(g.boss().id.is_none());
        // Not a boss level: the reactor stays.
        let mut ev = Vec::new();
        step(&mut g, &mut ev);
        assert!(g.reactor.id.is_some());
        // A clear line from the player's segment; the robot 20 units ahead.
        let seg = usize::from(g.player_object().segment);
        let c = g.mine.segs[seg].center;
        let mut best = (0.0f32, vec3(0.0, 0.0, 1.0));
        for side in 0..6 {
            let dir = (g.mine.side_center(seg, side) - c).normalized();
            let hit = g.sweep(seg, c, c + dir * 200.0, 4.0);
            let free = (hit.pos - c).len();
            if free > best.0 {
                best = (free, dir);
            }
        }
        assert!(best.0 > 30.0, "{}: no room", d.name);
        let pid = g.player_id;
        let p = g.objects.get_mut(pid).unwrap();
        p.pos = c;
        p.segment = seg as u16;
        p.orient = Mat3::look_along(best.1, if best.1.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
        p.phys.velocity = Vec3::ZERO;
        p.phys.rotvel = Vec3::ZERO;
        let pos = c + best.1 * 20.0;
        let rseg = g.find_point_seg(pos, seg).or_else(|| g.mine.find_segment(pos, Some(seg))).unwrap();
        let r = g.objects.get_mut(id).unwrap();
        r.pos = pos;
        r.segment = rseg as u16;
        r.phys.velocity = Vec3::ZERO;
        g.robots.enabled = false; // it drifts: the player's shots alone
        let s0 = g.objects.get(id).unwrap().shields;
        let mut hits = 0;
        for _ in 0..30 {
            g.step(&Input { fire_primary: true, ..Default::default() }, 1.0 / 60.0);
            hits += g.drain_events().filter(|e| matches!(e, Event::RobotHit { robot: 18, .. })).count();
        }
        let s1 = g.objects.get(id).map_or(-1.0, |o| o.shields);
        assert!(hits >= 1, "{}: no hits on the cloaked robot", d.name);
        assert!(s1 < s0, "{}: shields {s0} -> {s1}", d.name);
    }
}
