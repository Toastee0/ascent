//! Headless game tests on real level data: registered (`gamedata/`, never committed)
//! and the official shareware set (`reference/shareware/...`, from the d1x-rebirth
//! package). Each test is skipped, with a note, when its data is absent.

use ascent_engine::api::Event;
use ascent_engine::game::{powerup, Game};
use ascent_engine::nav::{route, Pilot};
use ascent_engine::walls::door_state;
use ascent_engine::Input;
use ascent_formats::gamedata::{obj_type, wall_type};
use ascent_render::math::{vec3, Mat3, Vec3};

mod common;
use common::*;

/// Puts the player at `pos` in `seg`, looking along `dir`, at rest.
fn place(g: &mut Game, seg: usize, pos: Vec3, dir: Vec3) {
    let id = g.player_id;
    let p = g.objects.get_mut(id).unwrap();
    p.segment = seg as u16;
    p.pos = pos;
    p.orient = Mat3::look_along(dir, if dir.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
    p.phys.velocity = Vec3::ZERO;
    p.phys.rotvel = Vec3::ZERO;
    p.phys.turnroll = 0.0;
}

fn forward() -> Input {
    Input { thrust: vec3(0.0, 0.0, 1.0), ..Default::default() }
}

fn run(g: &mut Game, input: Input, secs: f32) -> Vec<Event> {
    let mut ev = Vec::new();
    for _ in 0..(secs * 60.0) as usize {
        g.step(&input, 1.0 / 60.0);
        ev.extend(g.drain_events());
    }
    ev
}

fn seg_dist(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let e = b - a;
    let t = ((p - a).dot(e) / e.len_sq().max(1e-9)).clamp(0.0, 1.0);
    (p - (a + e * t)).len()
}

/// True distance from the player's centre to the nearest solid wall polygon in its
/// segment and the neighbours, minus its radius (>= 0: not touching).
fn wall_clearance(g: &Game) -> f32 {
    let p = g.player_object();
    let s0 = usize::from(p.segment);
    let mut segs = vec![s0];
    for sd in &g.mine.segs[s0].sides {
        if let Some(c) = sd.child {
            segs.push(usize::from(c));
        }
    }
    let mut best = f32::MAX;
    for &s in &segs {
        for d in 0..6 {
            if g.walls.fly[s * 6 + d] {
                continue;
            }
            let side = &g.mine.segs[s].sides[d];
            let pts = g.mine.side_points(s, d);
            for (k, tri) in side.split.triangles().iter().enumerate() {
                let v = [pts[tri[0]], pts[tri[1]], pts[tri[2]]];
                let n = side.normals[k];
                let dist = n.dot(p.pos - v[0]);
                let q = p.pos - n * dist;
                let inside = (0..3).all(|i| (v[(i + 1) % 3] - v[i]).cross(q - v[i]).dot(n) >= -1e-4);
                let dd = if inside { dist.abs() } else { (0..3).map(|i| seg_dist(p.pos, v[i], v[(i + 1) % 3])).fold(f32::MAX, f32::min) };
                best = best.min(dd);
            }
        }
    }
    best - p.size
}

/// A segment with a solid wall the player can fly at from the segment's centre.
fn solid_side(g: &Game) -> (usize, usize) {
    let start = usize::from(g.player_object().segment);
    for s in start..g.mine.segs.len() {
        for d in 0..6 {
            let sd = &g.mine.segs[s].sides[d];
            let dist = (g.mine.side_center(s, d) - g.mine.segs[s].center).len();
            if sd.child.is_none() && dist > g.player_object().size * 2.0 {
                return (s, d);
            }
        }
    }
    panic!("no solid side");
}

#[test]
fn level1_tables_and_start() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        assert!(t.wall_anims.iter().flatten().count() >= 10, "{}: wall clips", d.name);
        assert!((t.ship.mass - 4.0).abs() < 0.01 && (t.ship.max_thrust - 7.8).abs() < 0.01, "{}: {:?}", d.name, t.ship);
        let names = level_names(&hog);
        let g = game(&t, &hog, &names[0]);
        let p = g.player_object();
        eprintln!("{}: {} player size {:.2}, {} objects, {} walls, {} triggers", d.name, names[0], p.size, g.objects.count(), g.walls.walls.len(), g.walls.triggers.len());
        assert!(g.mine.contains(usize::from(p.segment), p.pos, 1e-2));
        assert!(!g.walls.triggers.is_empty());
        assert!(!g.wall_textures().is_empty());
        // every level loads and its triggers point at real walls
        for n in &names {
            let g = game(&t, &hog, n);
            for tr in &g.walls.triggers {
                for &(s, side) in &tr.links {
                    assert!(usize::from(s) < g.mine.segs.len() && side < 6, "{n}");
                }
            }
        }
    }
}

#[test]
fn fly_into_wall_and_stop() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        let (s, side) = solid_side(&g);
        let c = g.mine.segs[s].center;
        let to = g.mine.side_center(s, side) - c;
        place(&mut g, s, c, to);
        let r = g.player_object().size;
        let mut min_clear = f32::MAX;
        for _ in 0..240 {
            g.step(&forward(), 1.0 / 60.0);
            min_clear = min_clear.min(wall_clearance(&g));
        }
        let p = g.player_object();
        eprintln!("{}: wall seg {s} side {side}: clearance min {min_clear:.3} (radius {r:.2}), speed {:.2}", d.name, p.phys.velocity.len());
        assert!(min_clear > -0.05, "{}: went into the wall ({min_clear})", d.name);
        assert!(p.phys.velocity.dot(to.normalized()) < 1.0, "{}: still moving into the wall", d.name);
        assert!(g.mine.contains(usize::from(p.segment), p.pos, 1e-2));
        // and it got there: within a couple of units of touching
        let mv = ascent_engine::fvi::MineView { mine: &g.mine, fly: &g.walls.fly };
        assert!(mv.side_dist(s, side, p.pos) < r + 2.0, "{}: never reached the wall", d.name);
    }
}

#[test]
fn slide_along_wall() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        let (s, side) = solid_side(&g);
        let n = g.mine.segs[s].sides[side].normals[0];
        let c = g.mine.segs[s].center;
        // A tangent along the wall, then aim 45 degrees between it and the wall.
        let tangent = (g.mine.side_points(s, side)[1] - g.mine.side_points(s, side)[0]).normalized();
        let tangent = (tangent - n * tangent.dot(n)).normalized();
        place(&mut g, s, c, (tangent - n).normalized());
        let start = g.player_object().pos;
        let mut min_clear = f32::MAX;
        let mut slid = 0.0f32;
        for i in 0..150 {
            g.step(&forward(), 1.0 / 60.0);
            min_clear = min_clear.min(wall_clearance(&g));
            let p = g.player_object();
            if i > 30 {
                slid = slid.max((p.pos - start).dot(tangent));
            }
        }
        eprintln!("{}: slid {slid:.1} units along seg {s} side {side}, clearance {min_clear:.3}", d.name);
        assert!(min_clear > -0.05, "{}: went into the wall", d.name);
        assert!(slid > 5.0, "{}: didn't slide ({slid})", d.name);
    }
}

/// Finds a door reachable from the start and the route to it.
fn door_route(g: &Game, want_key: bool) -> Option<(Vec<(u16, u8)>, usize)> {
    let start = usize::from(g.player_object().segment);
    let r = route(g, start, 0, |s, d| {
        g.walls.wall_at(s, d).is_some_and(|w| {
            let w = &g.walls.walls[w];
            w.kind == wall_type::DOOR && (w.keys != 0) == want_key && w.flags & ascent_engine::walls::wall_flags::DOOR_LOCKED == 0
        })
    })?;
    let &(s, d) = r.last()?;
    Some((r.clone(), g.walls.wall_at(usize::from(s), usize::from(d)).unwrap()))
}

#[test]
fn open_door_and_pass() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        let (path, wi) = door_route(&g, false).expect("a door");
        let door = g.walls.walls[wi];
        let beyond = usize::from(g.mine.segs[usize::from(door.seg)].sides[usize::from(door.side)].child.unwrap());
        eprintln!("{}: door wall {wi} at seg {} side {} ({} sides from the start), leads to {beyond}", d.name, door.seg, door.side, path.len());
        let mut pilot = Pilot::along(&g, &path, 8.0);
        let mut events = Vec::new();
        let mut opened = false;
        let mut passed = false;
        let mut min_clear = f32::MAX;
        for i in 0..60 * 60 {
            let inp = pilot.input(&g);
            if i % 60 == 0 {
                let mut st = String::new();
                g.describe(&mut st);
                eprintln!("  t={} wp {}/{} {st} in {:?}", i / 60, pilot.next, pilot.points.len(), inp.rotate);
            }
            g.step(&inp, 1.0 / 60.0);
            events.extend(g.drain_events());
            min_clear = min_clear.min(wall_clearance(&g));
            opened |= g.walls.walls[wi].state != door_state::CLOSED;
            passed |= usize::from(g.player_object().segment) == beyond;
            if passed && pilot.done() {
                break;
            }
        }
        eprintln!("{}: opened {opened} passed {passed} at t={:.1}s; min clearance {min_clear:.3}", d.name, g.time);
        assert!(opened, "{}: door never opened", d.name);
        assert!(events.iter().any(|e| matches!(e, Event::DoorOpening { .. })));
        assert!(passed, "{}: never got through", d.name);
        assert!(min_clear > -0.05, "{}: clipped into a wall", d.name);
        // The door closes again after DOOR_WAIT_TIME once nobody is in it.
        run(&mut g, Input::default(), 10.0);
        let w = g.walls.walls[wi];
        assert!(w.flags & ascent_engine::walls::wall_flags::DOOR_AUTO == 0 || w.state == door_state::CLOSED, "{}: door state {}", d.name, w.state);
    }
}

#[test]
fn locked_door_blocks() {
    let mut tested = 0;
    for d in datasets() {
        let (t, hog) = tables(&d);
        for name in level_names(&hog).iter().take(3) {
            let mut g = game(&t, &hog, name);
            let Some((path, wi)) = door_route(&g, true) else { continue };
            let door = g.walls.walls[wi];
            let beyond = usize::from(g.mine.segs[usize::from(door.seg)].sides[usize::from(door.side)].child.unwrap());
            let mut pilot = Pilot::along(&g, &path, 8.0);
            let mut events = Vec::new();
            for _ in 0..60 * 25 {
                let inp = pilot.input(&g);
                g.step(&inp, 1.0 / 60.0);
                events.extend(g.drain_events());
                assert_ne!(usize::from(g.player_object().segment), beyond, "{}: passed a locked door", d.name);
            }
            let denied = events.iter().any(|e| matches!(e, Event::Message(m) if m.as_str().contains("Access denied")));
            eprintln!("{} {name}: door at seg {} side {} needs key {}; denied message: {denied}", d.name, door.seg, door.side, door.keys);
            assert!(denied, "{}: no access denied message", d.name);
            assert_eq!(g.walls.walls[wi].state, door_state::CLOSED);
            // With the key it opens.
            g.player.keys |= door.keys;
            let mut pilot = Pilot::along(&g, &[(door.seg, door.side)], 8.0);
            let mut passed = false;
            for _ in 0..60 * 15 {
                let inp = pilot.input(&g);
                g.step(&inp, 1.0 / 60.0);
                passed |= usize::from(g.player_object().segment) == beyond;
            }
            assert!(passed, "{}: with the key the door should open", d.name);
            tested += 1;
            break;
        }
    }
    if tested == 0 {
        eprintln!("no data: skipped");
    }
}

#[test]
fn pick_up_shield() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let names = level_names(&hog);
        let found = names.iter().find_map(|n| {
            let g = game(&t, &hog, n);
            let id = g.objects.iter().find(|(_, o)| o.kind == obj_type::POWERUP && o.id == powerup::SHIELD_BOOST).map(|(i, _)| i)?;
            Some((g, id))
        });
        let Some((mut g, id)) = found else { panic!("{}: no shield powerup", d.name) };
        let o = *g.objects.get(id).unwrap();
        let s = usize::from(o.segment);
        let c = g.mine.segs[s].center;
        let from = if (o.pos - c).len() > 6.0 { c } else { o.pos + (c - o.pos).normalized() * 0.0 };
        place(&mut g, s, from, o.pos - from);
        g.player.shields = 100.0;
        let mut ev = Vec::new();
        for _ in 0..180 {
            let p = g.player_object();
            let to = o.pos - p.pos;
            let inp = if p.orient.f.dot(to.normalized()) > 0.9 || to.len() < 6.0 { forward() } else { Input::default() };
            g.step(&inp, 1.0 / 60.0);
            ev.extend(g.drain_events());
            if g.objects.get(id).is_none() {
                break;
            }
        }
        eprintln!("{}: shields {} events {:?}", d.name, g.player.shields, ev);
        assert!(g.objects.get(id).is_none(), "{}: powerup still there", d.name);
        assert_eq!(g.player.shields, 115.0, "{}: Descent's rookie shield boost is 15", d.name);
        assert!(ev.iter().any(|e| matches!(e, Event::Message(m) if m.as_str() == "Shield boosted to 115")));
        assert!(ev.iter().any(|e| matches!(e, Event::Pickup { id: powerup::SHIELD_BOOST })));
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { .. })));
        assert!(g.objects().objects.iter().all(|so| so.level_index != o.level_index.unwrap()), "{}: still drawn", d.name);
    }
}

#[test]
fn open_door_is_seen_through() {
    use ascent_formats::hog::Hog;
    use ascent_formats::pig::Pig;
    use ascent_render::texture::TextureBuilder;
    use ascent_render::{RenderList, Renderer, Viewport};
    for d in datasets() {
        let (t, hog) = tables(&d);
        let pig = Pig::parse(&d.pig).unwrap();
        let tmaps: Vec<u16> = if pig.is_shareware() {
            ascent_formats::tbl::shareware_textures(Hog::parse(&d.hog).unwrap().get("bitmaps.bin").unwrap(), &pig)
        } else {
            ascent_formats::ham::Ham::parse(&d.pig[pig.ham_range.clone()]).unwrap().textures
        };
        let builder = TextureBuilder::new(&pig, &tmaps);
        let mut see = |k| builder.build(k).is_ok_and(|t| t.transparent);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        let (_, wi) = door_route(&g, false).unwrap();
        let w = g.walls.walls[wi];
        let (s, side) = (usize::from(w.seg), usize::from(w.side));
        let beyond = g.mine.segs[s].sides[side].child.unwrap();
        let c = g.mine.segs[s].center;
        let dir = g.mine.side_center(s, side) - c;
        place(&mut g, s, c, dir);
        let mut r = Renderer::new();
        let mut list = RenderList::default();
        let vp = Viewport::descent(320, 200);
        let mut beyond_faces = |g: &Game, see: &mut dyn FnMut(ascent_render::TexKey) -> bool| {
            let (cam, cs) = g.camera();
            r.render_dynamic(&g.mine, &cam, &vp, cs, |k| see(k), None, Some(g.wall_view()), &mut list);
            list.faces.iter().filter(|f| f.segment == beyond).count()
        };
        assert_eq!(beyond_faces(&g, &mut see), 0, "{}: closed door hides what's behind", d.name);
        let mut snd = |_: i16, _: u16, _: u8| {};
        assert!(g.walls.open_door(&g.tables.clone(), wi, &mut snd));
        run(&mut g, Input::default(), 1.5);
        assert_eq!(g.walls.walls[wi].state, door_state::WAITING);
        let n = beyond_faces(&g, &mut see);
        eprintln!("{}: {n} faces of segment {beyond} visible through the open door", d.name);
        assert!(n > 0, "{}: open door still opaque", d.name);
        // The static view (no WallView) still shows the closed door.
        let (cam, cs) = g.camera();
        r.render_scene(&g.mine, &cam, &vp, cs, |k| see(k), None, &mut list);
        assert_eq!(list.faces.iter().filter(|f| f.segment == beyond).count(), 0);
    }
}
