//! Lava (`TmapInfo` damage / `TMI_VOLATILE`) on real level data: pressing against a
//! damaging wall burns the shields, flashes red, hisses and shoves the ship off it
//! (`scrape_object_on_wall`); a plain wall does none of that. Shots exploding on lava
//! make the volatile-wall explosion (`collide_weapon_and_wall`). Registered and
//! shareware data, each skipped with a note when absent.

use ascent_engine::api::{Event, Input};
use ascent_engine::game::Game;
use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Mat3, Vec3};

mod common;
use common::*;

/// SOUND_VOLATILE_WALL_HISS, SOUND_VOLATILE_WALL_HIT.
const HISS: i16 = 151;
const VOLATILE_HIT: i16 = 21;

/// A solid side (no connection, no wall) of the level with room in front of it for
/// the ship, whose base texture does damage (`lava`) or not.
fn find_side(g: &mut Game, lava: bool) -> Option<(usize, usize)> {
    let size = g.player_object().size;
    for seg in 0..g.mine.segs.len() {
        for side in 0..6 {
            let s = &g.mine.segs[seg].sides[side];
            if s.child.is_some() || s.wall_type.is_some() || !s.draw {
                continue;
            }
            let t = g.tables.tmap(s.tex.base());
            if (t.damage > 0.0) != lava || (!lava && s.tex.overlay().is_some()) {
                continue;
            }
            let n = s.normals[0];
            let c = g.mine.side_center(seg, side);
            let start = c + n * (size + 2.0);
            if !g.mine.contains(seg, start, 0.0) {
                continue;
            }
            // Flying straight at it from there hits this very side.
            let hit = g.sweep(seg, start, c - n * 2.0, size);
            if (hit.pos - start).len() > 1.0 && (hit.pos - start).len() < 2.5 && hit.normal.dot(n) > 0.99 {
                if let ascent_engine::fvi::HitKind::Wall { seg: hs, side: hd } = hit.kind {
                    if (usize::from(hs), usize::from(hd)) == (seg, side) {
                        return Some((seg, side));
                    }
                }
            }
        }
    }
    None
}

/// The first level with a lava side, with that side; robots removed (they would
/// shoot or ram), the player facing the side from just in front of it.
fn lava_level(d: &Data) -> Option<(Game, usize, usize)> {
    let (t, hog) = tables(d);
    for name in level_names(&hog) {
        let mut g = game(&t, &hog, &name);
        if let Some((seg, side)) = find_side(&mut g, true) {
            eprintln!("{}: lava on {name}, segment {seg} side {side}", d.name);
            return Some((g, seg, side));
        }
    }
    None
}

fn face(g: &mut Game, seg: usize, side: usize) -> Vec3 {
    let robots: Vec<_> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(i, _)| i).collect();
    for r in robots {
        g.objects.remove(r);
    }
    g.robots.firing = false;
    let n = g.mine.segs[seg].sides[side].normals[0];
    let c = g.mine.side_center(seg, side);
    let id = g.player_id;
    let p = g.objects.get_mut(id).unwrap();
    p.pos = c + n * (p.size + 2.0);
    p.segment = seg as u16;
    p.orient = Mat3::look_along(-n, if n.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
    p.phys.velocity = Vec3::ZERO;
    p.phys.rotvel = Vec3::ZERO;
    n
}

/// What happened while the ship flew into the side, thrust held, for `ticks` 60ths.
struct Run {
    shields_lost: f32,
    hisses: usize,
    max_red: i32,
    /// Fastest the ship moved away from the side.
    max_away: f32,
    /// Distance from the side's plane once coasting is done, minus where it was
    /// when the thrust was released.
    backed_off: f32,
}

fn fly_into(g: &mut Game, seg: usize, side: usize, ticks: usize) -> Run {
    let n = face(g, seg, side);
    let plane = g.mine.side_center(seg, side);
    let shields = g.player.shields;
    let mut hisses = 0;
    let mut max_red = 0;
    let thrust = Input { thrust: vec3(0.0, 0.0, 1.0), ..Default::default() };
    let count = |g: &mut Game, hisses: &mut usize| {
        for e in g.drain_events() {
            if let Event::Sound { id: HISS, .. } = e {
                *hisses += 1;
            }
        }
    };
    let mut max_away = f32::MIN;
    for _ in 0..ticks {
        g.step(&thrust, 1.0 / 60.0);
        count(g, &mut hisses);
        max_red = max_red.max(g.palette_add[0]);
        max_away = max_away.max(g.player_object().phys.velocity.dot(n));
    }
    let shields_lost = shields - g.player.shields;
    let at_release = (g.player_object().pos - plane).dot(n);
    for _ in 0..30 {
        g.step(&Input::default(), 1.0 / 60.0);
        count(g, &mut hisses);
        max_away = max_away.max(g.player_object().phys.velocity.dot(n));
    }
    let backed_off = (g.player_object().pos - plane).dot(n) - at_release;
    Run { shields_lost, hisses, max_red, max_away, backed_off }
}

#[test]
fn lava_textures_do_damage() {
    for d in datasets() {
        let (t, _hog) = tables(&d);
        let lava: Vec<usize> = (0..t.tmap_props.len()).filter(|&i| t.tmap_props[i].damage > 0.0).collect();
        // misc11 (the shareware lava, eclip 10) and, registered, lava02 too: damage=10 volatile.
        assert!(!lava.is_empty(), "{}: no damaging texture", d.name);
        for &i in &lava {
            assert_eq!((t.tmap_props[i].damage, t.tmap_props[i].volatile), (10.0, true), "{}: tmap {i}", d.name);
        }
        assert!(t.tmap_props.iter().filter(|p| p.volatile).count() == lava.len(), "{}", d.name);
        eprintln!("{}: lava tmaps {lava:?}", d.name);
    }
}

#[test]
fn lava_burns_and_shoves_the_player_off() {
    for d in datasets() {
        let Some((mut g, seg, side)) = lava_level(&d) else { panic!("{}: no level with lava", d.name) };
        let r = fly_into(&mut g, seg, side, 90);
        eprintln!(
            "{}: lava: lost {:.2} shields, {} hisses, red {}, away {:.2} u/s, backed off {:.2}",
            d.name, r.shields_lost, r.hisses, r.max_red, r.max_away, r.backed_off
        );
        // 10 a second while pressed against it: most of the 1.5 s thrusting into it.
        assert!(r.shields_lost > 5.0 && r.shields_lost < 16.0, "{}: lost {}", d.name, r.shields_lost);
        assert!(r.hisses >= 3, "{}: {} hisses", d.name, r.hisses);
        assert!(r.max_red > 0, "{}: no red flash", d.name);
        // Let go and the last shove carries the ship off the wall.
        assert!(r.max_away > 1.0 && r.backed_off > 0.1, "{}: away {} backed off {}", d.name, r.max_away, r.backed_off);
        assert!(!g.player.dead);
    }
}

#[test]
fn a_plain_wall_does_nothing_of_the_sort() {
    for d in datasets() {
        let Some((mut g, _, _)) = lava_level(&d) else { panic!("{}: no level with lava", d.name) };
        let (seg, side) = find_side(&mut g, false).expect("a plain wall");
        let r = fly_into(&mut g, seg, side, 90);
        eprintln!("{}: plain wall: lost {:.2}, {} hisses, away {:.2}", d.name, r.shields_lost, r.hisses, r.max_away);
        assert_eq!((r.shields_lost, r.hisses, r.max_red), (0.0, 0, 0), "{}", d.name);
        assert!(r.max_away < 0.5 && r.backed_off.abs() < 0.5, "{}: away {} backed off {}", d.name, r.max_away, r.backed_off);
    }
}

#[test]
fn invulnerable_player_is_shoved_but_not_hurt() {
    for d in datasets() {
        let Some((mut g, seg, side)) = lava_level(&d) else { continue };
        g.player.invulnerable = 30.0;
        let r = fly_into(&mut g, seg, side, 60);
        assert_eq!(r.shields_lost, 0.0, "{}", d.name);
        assert!(r.hisses >= 2 && r.max_away > 1.0, "{}: {} hisses, away {}", d.name, r.hisses, r.max_away);
    }
}

#[test]
fn a_shot_into_lava_makes_the_volatile_explosion() {
    for d in datasets() {
        let Some((mut g, seg, side)) = lava_level(&d) else { continue };
        face(&mut g, seg, side);
        let mut sounds = Vec::new();
        let fire = Input { fire_primary: true, ..Default::default() };
        for i in 0..20 {
            g.step(&if i == 0 { fire } else { Input::default() }, 1.0 / 60.0);
            for e in g.drain_events() {
                if let Event::Sound { id, .. } = e {
                    sounds.push(id);
                }
            }
        }
        assert!(sounds.contains(&VOLATILE_HIT), "{}: sounds {sounds:?}", d.name);
        // Laser strength 10: 10/4 + 10 damage within 30 units, the ship 2 units off.
        assert!(g.player.shields < 100.0, "{}: shields {}", d.name, g.player.shields);
    }
}
