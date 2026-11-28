//! Combat on real level data (track D): the weapon / robot tables, then projectiles,
//! damage and robots. Registered (`gamedata/`) and shareware data sets, each skipped
//! with a note when absent.

use ascent_engine::tables::{GameTables, WeaponRender};

mod common;
use common::*;

/// Descent 1 weapon ids (laser.h).
mod wid {
    pub const LASER1: usize = 0;
    pub const CONCUSSION: usize = 8;
    pub const FLARE: usize = 9;
    pub const VULCAN: usize = 11;
    pub const SPREADFIRE: usize = 12;
    pub const PLASMA: usize = 13;
    pub const FUSION: usize = 14;
    pub const HOMING: usize = 15;
    pub const PROXIMITY: usize = 16;
    pub const SMART: usize = 17;
    pub const MEGA: usize = 18;
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3 * (1.0 + a.abs().max(b.abs()))
}

#[test]
fn weapon_tables() {
    for d in datasets() {
        let (t, _hog) = tables(&d);
        assert!(t.weapons.len() >= 19, "{}: {} weapons", d.name, t.weapons.len());
        let laser = &t.weapons[wid::LASER1];
        assert_eq!(laser.strength, [10.0; 5], "{}", d.name);
        assert_eq!(laser.speed, [120.0; 5]);
        assert!(close(laser.energy_usage, 0.5) && close(laser.fire_wait, 0.25) && close(laser.lifetime, 10.0), "{}: {:?}", d.name, laser);
        assert!(matches!(laser.render, WeaponRender::Model { inner: Some(_), .. }), "{}: laser render {:?}", d.name, laser.render);
        assert!(close(laser.lw_ratio, 9.8) && laser.flash_sound == 13 && laser.wall_hit_sound == 28 && laser.robot_hit_vclip == 59);
        if let WeaponRender::Model { model, inner } = laser.render {
            let r = t.model_radii[usize::from(model)];
            assert!(r > 0.5 && r < 10.0, "{}: laser model radius {r}", d.name);
            assert!(t.model_radii.get(usize::from(inner.unwrap())).is_some());
        }
        let vulcan = &t.weapons[wid::VULCAN];
        assert_eq!((vulcan.ammo_usage, vulcan.speed[0], vulcan.strength[0]), (1, 500.0, 4.0), "{}", d.name);
        assert!(close(vulcan.fire_wait, 0.05) && !vulcan.destroyable && close(vulcan.lifetime, 3.0));
        assert!(matches!(vulcan.render, WeaponRender::None), "{}: vulcan {:?}", d.name, vulcan.render);
        let conc = &t.weapons[wid::CONCUSSION];
        assert_eq!((conc.strength[0], conc.speed[0], conc.damage_radius, conc.ammo_usage), (30.0, 90.0, 30.0, 1), "{}", d.name);
        assert!(!conc.destroyable && !conc.homing && matches!(conc.render, WeaponRender::Model { inner: None, .. }));
        let flare = &t.weapons[wid::FLARE];
        assert!(close(flare.lifetime, 5.0) && close(flare.fire_wait, 1.15) && close(flare.energy_usage, 1.0) && close(flare.mass, 0.1), "{}: {:?}", d.name, flare);
        let spread = &t.weapons[wid::SPREADFIRE];
        assert!(matches!(spread.render, WeaponRender::Blob { bitmap, .. } if bitmap > 0), "{}: spreadfire {:?}", d.name, spread.render);
        // v1.5 rebalanced the spreadfire (10 damage, speed 120) and the homing missile
        // (damage radius 20) against the shareware table's 6 / 130 and 30.
        assert!(close(spread.blob_size, 0.5) && close(spread.fire_wait, 0.2) && (spread.strength[0] == 6.0 || spread.strength[0] == 10.0), "{}: {:?}", d.name, spread);
        let homing = &t.weapons[wid::HOMING];
        assert!(homing.homing && homing.damage_radius >= 20.0 && homing.strength[4] >= 40.0 && homing.ammo_usage == 1, "{}: {:?}", d.name, homing);
        let prox = &t.weapons[wid::PROXIMITY];
        assert!(prox.bounce && prox.matter && close(prox.lifetime, 35.0) && close(prox.damage_radius, 40.0) && prox.speed[0] == 0.0, "{}: {:?}", d.name, prox);
        assert!(matches!(prox.render, WeaponRender::Vclip(53)));
        let smart = &t.weapons[wid::SMART];
        assert!(close(smart.lifetime, 3.0) && smart.strength[0] >= 25.0 && matches!(smart.render, WeaponRender::Model { .. }));
        // Plasma, fusion and mega are registered-only: unused slots in the shareware set.
        let plasma = &t.weapons[wid::PLASMA];
        let fusion = &t.weapons[wid::FUSION];
        let mega = &t.weapons[wid::MEGA];
        if t.shareware {
            assert!(matches!(plasma.render, WeaponRender::None) && matches!(mega.render, WeaponRender::None), "{}", d.name);
        } else {
            assert!(matches!(plasma.render, WeaponRender::Vclip(54)) && close(plasma.fire_wait, 0.15) && close(plasma.energy_usage, 0.5), "{:?}", plasma);
            // Fusion: no per-shot energy in the table (the charge-up takes it), persistent.
            assert!(fusion.persistent && fusion.strength[0] >= 40.0 && close(fusion.fire_wait, 1.0) && matches!(fusion.render, WeaponRender::Model { inner: Some(_), .. }), "{:?}", fusion);
            assert!(mega.strength[0] == 199.0 && close(mega.damage_radius, 80.0) && close(mega.impact_size, 30.0), "{:?}", mega);
        }
        // Robot weapons (ids 5, 10, 20-29) exist and move.
        for id in [5usize, 10, 20, 21, 22] {
            let w = &t.weapons[id];
            assert!(w.speed[1] > 0.0 && w.strength[1] > 0.0 && w.lifetime > 0.0, "{}: weapon {id} {:?}", d.name, w);
        }
        eprintln!("{}: {} weapons; laser {:?}, spreadfire {:?}", d.name, t.weapons.len(), laser.render, spread.render);
    }
}

#[test]
fn robot_tables() {
    for d in datasets() {
        let (t, _hog) = tables(&d);
        let live = t.robots.iter().flatten().count();
        assert!(t.robots.len() >= 17 && live >= 10, "{}: {} robot slots, {live} live", d.name, t.robots.len());
        let mech = t.robot(0).expect("robot 0");
        assert_eq!((mech.strength, mech.weapon_type, mech.score_value), (100.0, 22, 500), "{}", d.name);
        assert!(close(mech.mass, 4.0) && close(mech.drag, 0.033) && close(mech.lighting, 0.6), "{}: {:?}", d.name, mech);
        assert_eq!((mech.exp1_vclip, mech.exp1_sound, mech.exp2_vclip, mech.exp2_sound), (2, 21, 0, 20));
        assert_eq!((mech.contains_id, mech.contains_count, mech.contains_prob, mech.contains_robots), (10, 3, 16, false));
        assert_eq!((mech.see_sound, mech.attack_sound), (172, 172));
        // $ROBOT_AI 0: fov 40 70 135 135 179 degrees -> cosines; firing wait 7 5 3 1 0.6 ...
        let fov_deg = [40.0f32, 70.0, 135.0, 135.0, 179.0];
        for (i, deg) in fov_deg.iter().enumerate() {
            let c = (deg.to_radians() as f64).cos() as f32;
            assert!((mech.field_of_view[i] - c).abs() < 2e-3, "{}: fov[{i}] {} vs cos {deg} = {c}", d.name, mech.field_of_view[i]);
        }
        // Shareware table: 7 5 3 1 0.6; the v1.5 HAM: 5 4 3 2 1.
        assert_eq!(mech.firing_wait[2], 3.0, "{}: {:?}", d.name, mech.firing_wait);
        assert!(mech.firing_wait.windows(2).all(|w| w[0] >= w[1]) && mech.firing_wait[4] >= 0.6);
        assert_eq!(&mech.rapidfire_count[..3], &[1, 1, 2]);
        assert!(close(mech.turn_time[0], 0.8) && close(mech.turn_time[4], 0.4));
        assert_eq!(mech.max_speed, [10.0, 15.0, 20.0, 25.0, 30.0]);
        assert_eq!(mech.circle_distance, [30.0; 5]);
        assert_eq!(mech.evade_speed, [0, 0, 1, 1, 3]);
        assert!(mech.n_guns >= 1 && mech.n_guns <= 8, "{}: mech has {} guns", d.name, mech.n_guns);
        assert!(mech.gun_points[0] != ascent_render::math::Vec3::ZERO, "{}: gun point 0 unset", d.name);
        assert!(mech.model.is_some());
        let subs = &t.model_submodels[usize::from(mech.model.unwrap())];
        assert!(subs.len() >= 2 && subs[0].parent == 255 && subs.iter().skip(1).all(|s| s.parent != 255), "{}: mech submodels {:?}", d.name, subs);
        assert!(usize::from(mech.gun_submodels[0]) < subs.len());
        // Joint poses: the mech animates its guns through the five states.
        let rest = t.robot_joints(mech, 0, 0);
        let fire = t.robot_joints(mech, 0, 2);
        assert!(!rest.is_empty() && rest.len() == fire.len(), "{}: mech gun 0 joints rest {} fire {}", d.name, rest.len(), fire.len());
        assert!(rest.iter().zip(fire).any(|(a, b)| a.angles != b.angles), "{}: rest and fire poses identical", d.name);
        assert!(rest.iter().all(|j| usize::from(j.joint) < subs.len() && j.joint != 0));
        let green = t.robot(1).expect("robot 1");
        assert_eq!((green.attack_type, green.strength, green.claw_sound, green.contains_id, green.contains_robots), (1, 80.0, 190, 2, false), "{}", d.name);
        assert_eq!(green.weapon_type, 0);
        assert!(green.max_speed[0] >= 15.0 && green.max_speed[4] >= 35.0 && green.max_speed.windows(2).all(|w| w[0] <= w[1]), "{}: {:?}", d.name, green.max_speed);
        let spider = t.robot(2).expect("robot 2");
        assert!(spider.contains_robots && spider.contains_id == 14 && spider.contains_count == 4, "{}: {:?}", d.name, spider);
        // Boss 1 (robot 17 in both sets).
        let boss = t.robot(17).expect("boss");
        assert!(boss.boss == 1 && boss.strength >= 1200.0 && boss.score_value == 5000, "{}: {:?}", d.name, boss);
        // The player ship: paired laser guns, left and right, in front of the ship.
        let g = &t.ship_guns;
        assert!(g[0] != ascent_render::math::Vec3::ZERO && g[1] != ascent_render::math::Vec3::ZERO, "{}: no ship guns {:?}", d.name, g);
        assert!(g[0].x * g[1].x < 0.0 && (g[0].z - g[1].z).abs() < 0.1 && g[0].z > 0.0, "{}: laser guns {:?} {:?}", d.name, g[0], g[1]);
        assert!(g[2].x * g[3].x < 0.0 && g[4].x * g[5].x < 0.0, "{}: quad / missile guns {:?}", d.name, g);
        eprintln!("{}: {} robots ({} live), {} joints, mech {} guns, ship guns {:?}", d.name, t.robots.len(), live, t.joints.len(), mech.n_guns, &g[..2]);
    }
}

/// The shareware tables (bitmaps.tbl text + POF chunks) and the registered HAM were
/// compiled from the same models: gun points, submodels and joint poses of the robots
/// both sets have must agree exactly, and so must the fields v1.5 did not rebalance.
#[test]
fn shareware_matches_registered() {
    let ds = datasets();
    let (Some(reg), Some(shw)) = (ds.iter().find(|d| d.name == "registered"), ds.iter().find(|d| d.name == "shareware")) else {
        eprintln!("need both data sets: skipped");
        return;
    };
    let (tr, _) = tables(reg);
    let (ts, _) = tables(shw);
    let check = |a: &GameTables, b: &GameTables| {
        let mut compared = 0;
        for (i, (ra, rb)) in a.robots.iter().zip(&b.robots).enumerate() {
            let (Some(ra), Some(rb)) = (ra, rb) else { continue };
            assert_eq!(ra.n_guns, rb.n_guns, "robot {i} guns");
            for g in 0..usize::from(ra.n_guns) {
                assert!((ra.gun_points[g] - rb.gun_points[g]).len() < 1e-3, "robot {i} gun {g}: {:?} vs {:?}", ra.gun_points[g], rb.gun_points[g]);
                assert_eq!(ra.gun_submodels[g], rb.gun_submodels[g], "robot {i} gun {g} submodel");
            }
            for g in 0..=usize::from(ra.n_guns) {
                for st in 0..5 {
                    let ja = a.robot_joints(ra, g, st);
                    let jb = b.robot_joints(rb, g, st);
                    assert_eq!(ja.len(), jb.len(), "robot {i} gun {g} state {st} joint count");
                    for (x, y) in ja.iter().zip(jb) {
                        assert_eq!((x.joint, x.angles), (y.joint, y.angles), "robot {i} gun {g} state {st}");
                    }
                }
            }
            assert_eq!((ra.weapon_type, ra.score_value, ra.attack_type, ra.boss, ra.cloak_type), (rb.weapon_type, rb.score_value, rb.attack_type, rb.boss, rb.cloak_type), "robot {i}");
            // (v1.5 also changed some drops: the vulcan robot drops the gun, not ammo.)
            assert_eq!((ra.contains_robots, ra.exp1_vclip, ra.exp1_sound, ra.exp2_vclip, ra.exp2_sound), (rb.contains_robots, rb.exp1_vclip, rb.exp1_sound, rb.exp2_vclip, rb.exp2_sound), "robot {i}");
            if ra.boss == 0 {
                assert_eq!(ra.strength, rb.strength, "robot {i} strength");
            }
            for k in 0..5 {
                assert!((ra.field_of_view[k] - rb.field_of_view[k]).abs() < 2e-3, "robot {i} fov {k}: {} vs {}", ra.field_of_view[k], rb.field_of_view[k]);
            }
            let ma = &a.model_submodels[usize::from(ra.model.unwrap())];
            let mb = &b.model_submodels[usize::from(rb.model.unwrap())];
            assert_eq!(ma.len(), mb.len(), "robot {i} submodel count");
            for (x, y) in ma.iter().zip(mb) {
                assert_eq!(x.parent, y.parent);
                assert!((x.offset - y.offset).len() < 1e-3 && close(x.radius, y.radius));
            }
            compared += 1;
        }
        for (i, (wa, wb)) in a.weapons.iter().zip(&b.weapons).enumerate() {
            if matches!(wb.render, WeaponRender::None) && wb.speed == [10.0; 5] {
                continue; // registered-only in the shareware table
            }
            assert_eq!((wa.ammo_usage, wa.fire_count, wa.homing, wa.bounce, wa.persistent, wa.matter, wa.destroyable), (wb.ammo_usage, wb.fire_count, wb.homing, wb.bounce, wb.persistent, wb.matter, wb.destroyable), "weapon {i}");
            assert_eq!(core::mem::discriminant(&wa.render), core::mem::discriminant(&wb.render), "weapon {i} render {:?} vs {:?}", wa.render, wb.render);
            for (x, y) in [(wa.fire_wait, wb.fire_wait), (wa.mass, wb.mass), (wa.impact_size, wb.impact_size), (wa.blob_size, wb.blob_size), (wa.lw_ratio, wb.lw_ratio)] {
                assert!(close(x, y), "weapon {i}: {x} vs {y}");
            }
            assert_eq!((wa.flash_sound, wa.wall_hit_sound, wa.robot_hit_vclip, wa.wall_hit_vclip, wa.flash_vclip), (wb.flash_sound, wb.wall_hit_sound, wb.robot_hit_vclip, wb.wall_hit_vclip, wb.flash_vclip), "weapon {i}");
            if let (WeaponRender::Model { model: ma, .. }, WeaponRender::Model { model: mb, .. }) = (wa.render, wb.render) {
                assert!(close(a.model_radii[usize::from(ma)], b.model_radii[usize::from(mb)]), "weapon {i} model radius");
            }
        }
        for g in 0..8 {
            assert!((a.ship_guns[g] - b.ship_guns[g]).len() < 1e-3, "ship gun {g}: {:?} vs {:?}", a.ship_guns[g], b.ship_guns[g]);
        }
        compared
    };
    let n = check(&tr, &ts);
    eprintln!("{n} robots agree between the registered HAM and the shareware tables");
    assert!(n >= 10);
}

// ------------------------------------------------------------------ projectiles

use ascent_engine::api::{Event, Input};
use ascent_engine::game::Game;
use ascent_engine::object::ObjId;
use ascent_formats::gamedata::obj_type;
use ascent_render::math::{vec3, Mat3, Vec3};

/// A test range: the player at the centre of its start segment looking down the
/// longest free line, and (optionally) a robot moved onto that line `dist` ahead.
struct Range {
    g: Game,
    dir: Vec3,
    free: f32,
}

fn range(d: &Data) -> Range {
    let (t, hog) = tables(d);
    let mut g = game(&t, &hog, &level_names(&hog)[0]);
    g.wiggle = false;
    let seg = usize::from(g.player_object().segment);
    let c = g.mine.segs[seg].center;
    // The direction with the most room (sphere of the player's size).
    let mut best = (0.0f32, vec3(0.0, 0.0, 1.0));
    for side in 0..6 {
        let dir = (g.mine.side_center(seg, side) - c).normalized();
        let hit = g.sweep(seg, c, c + dir * 200.0, 4.0);
        let free = (hit.pos - c).len();
        if free > best.0 {
            best = (free, dir);
        }
    }
    let id = g.player_id;
    let p = g.objects.get_mut(id).unwrap();
    p.pos = c;
    p.segment = seg as u16;
    p.orient = Mat3::look_along(best.1, if best.1.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
    p.phys.velocity = Vec3::ZERO;
    p.phys.rotvel = Vec3::ZERO;
    // The player's weapons alone (robots still move, they just don't shoot back).
    g.robots.firing = false;
    Range { g, dir: best.1, free: best.0 }
}

impl Range {
    /// Moves the first robot of type `kind` to `dist` units ahead of the player.
    fn robot(&mut self, kind: u8, dist: f32, side: f32) -> ObjId {
        let id = self.g.objects.iter().find(|(_, o)| o.kind == obj_type::ROBOT && o.id == kind).map(|(i, _)| i).expect("robot");
        let p = *self.g.player_object();
        let pos = p.pos + self.dir * dist + p.orient.r * side;
        let seg = self.g.find_point_seg(pos, usize::from(p.segment)).or_else(|| self.g.mine.find_segment(pos, Some(usize::from(p.segment)))).expect("robot in the mine");
        let r = self.g.objects.get_mut(id).unwrap();
        r.pos = pos;
        r.segment = seg as u16;
        r.phys.velocity = Vec3::ZERO;
        id
    }

    fn step(&mut self, input: Input) -> Vec<Event> {
        self.g.step(&input, 1.0 / 60.0);
        self.g.drain_events().collect()
    }

    fn run(&mut self, input: Input, ticks: usize) -> Vec<Event> {
        let mut ev = Vec::new();
        for _ in 0..ticks {
            ev.extend(self.step(input));
        }
        ev
    }

    fn weapons(&self) -> Vec<(ObjId, ascent_engine::Object)> {
        self.g.objects.iter().filter(|(_, o)| o.kind == obj_type::WEAPON).map(|(i, o)| (i, *o)).collect()
    }

    fn count(&self, kind: u8) -> usize {
        self.g.objects.iter().filter(|(_, o)| o.kind == kind).count()
    }
}

#[test]
fn a_running_robot_opens_the_door_it_bumps_into() {
    use ascent_engine::walls::door_state;
    use ascent_formats::gamedata::wall_type;
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        g.wiggle = false;
        g.robots.firing = false;
        // A closed, unlocked, keyless door, and its front segment.
        let doors: Vec<(usize, u16, u8)> = (0..g.walls.walls.len())
            .filter_map(|wi| {
                let w = g.walls.walls[wi];
                (w.kind == wall_type::DOOR && w.state == door_state::CLOSED && w.keys & 14 == 0 && w.flags & ascent_engine::walls::wall_flags::DOOR_LOCKED == 0).then_some((wi, w.seg, w.side))
            })
            .collect();
        let (wi, seg, side) = doors[0];
        let id = g.objects.iter().find(|(_, o)| o.kind == obj_type::ROBOT).map(|(i, _)| i).expect("a robot");
        let c = g.mine.segs[usize::from(seg)].center;
        let towards = (g.mine.side_center(usize::from(seg), usize::from(side)) - c).normalized();
        for runner in [false, true] {
            g.walls.walls[wi].state = door_state::CLOSED;
            let r = g.objects.get_mut(id).unwrap();
            r.pos = c;
            r.segment = seg;
            // The AI stays out of it: the physics pushes the robot into the door.
            g.robots.ai[usize::from(id.0)].active = false;
            g.robots.ai[usize::from(id.0)].behavior = if runner { ascent_engine::robots::aib::RUN_FROM } else { ascent_engine::robots::aib::NORMAL };
            let mut opened = false;
            for _ in 0..90 {
                g.objects.get_mut(id).unwrap().phys.velocity = towards * 40.0;
                g.step(&Input::default(), 1.0 / 30.0);
                opened |= g.drain_events().any(|e| matches!(e, Event::DoorOpening { segment, side: s } if segment == seg && s == side));
            }
            assert_eq!(opened, runner, "{}: runner {} (door at wall {} seg {} side {})", d.name, runner, wi, seg, side);
            assert_eq!(g.walls.walls[wi].state != door_state::CLOSED, runner, "{}", d.name);
        }
    }
}

fn fire() -> Input {
    Input { fire_primary: true, ..Default::default() }
}

#[test]
fn laser_bolts_fly_and_hit_the_wall() {
    for d in datasets() {
        let mut r = range(&d);
        assert!(r.free > 20.0, "{}: only {} units of room", d.name, r.free);
        let e0 = r.g.player.energy;
        let ev = r.step(fire());
        let bolts = r.weapons();
        assert_eq!(bolts.len(), 2, "{}: two laser bolts per volley", d.name);
        for (_, b) in &bolts {
            assert_eq!(usize::from(b.id), wid::LASER1);
            let v = b.phys.velocity;
            assert!((v.len() - 120.0).abs() < 1.0 && v.normalized().dot(r.dir) > 0.999, "{}: bolt velocity {:?}", d.name, v);
            assert!((b.shields - 10.0).abs() < 1e-3);
            // Descent's hit sphere for a bolt: model radius / length-to-width ratio.
            assert!(b.size > 0.1 && b.size < 1.0, "bolt hit radius {}", b.size);
            assert!(matches!(b.render, ascent_engine::Render::Model { .. }));
        }
        // Rookie pays 3/4 of the 0.5 energy.
        assert!((e0 - r.g.player.energy - 0.375).abs() < 1e-3, "{}: energy {} -> {}", d.name, e0, r.g.player.energy);
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 13, pos: None, .. })), "{}: laser fire sound", d.name);
        assert_eq!(ev.iter().filter(|e| matches!(e, Event::Fired { weapon: 0 })).count(), 2);
        // They reach the wall and explode: wall hit sound 28, a fireball, both bolts gone.
        let ttw = (r.free / 120.0 * 60.0) as usize + 10;
        let ev = r.run(Input::default(), ttw);
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 28, pos: Some(_), .. })), "{}: no wall hit sound in {:?} events", d.name, ev.len());
        assert_eq!(r.weapons().len(), 0, "{}: bolts still flying after {} ticks", d.name, ttw);
        assert_eq!(r.g.weapons.stats.wall_hits, 1, "{}: one audible bolt counts as a wall hit", d.name);
        // Hold the trigger: fire_wait 0.25 s -> 4 volleys (8 bolts) in a second.
        let ev = r.run(fire(), 60);
        let fired = ev.iter().filter(|e| matches!(e, Event::Fired { .. })).count();
        assert!((8..=10).contains(&fired), "{}: {fired} bolts in a second", d.name);
        r.run(Input::default(), 120);
        assert!(r.count(obj_type::FIREBALL) <= 2, "{}: explosions linger", d.name);
        assert_eq!(r.weapons().len(), 0);
    }
}

#[test]
fn lasers_kill_a_robot_and_it_drops() {
    for d in datasets() {
        let mut r = range(&d);
        let rid = r.robot(3, 20.0, 0.0); // josh: 25 shields, 200 points
        let sig = r.g.objects.get(rid).unwrap().signature;
        let shields0 = r.g.objects.get(rid).unwrap().shields;
        assert_eq!(shields0, 25.0);
        r.g.objects.get_mut(rid).unwrap().contains = (obj_type::POWERUP, 1, 2); // two energy boosts
        let mut ev = Vec::new();
        let mut killed_at = None;
        let mut debris_seen = 0;
        for i in 0..240 {
            let e = r.step(fire());
            if killed_at.is_none() && e.iter().any(|e| matches!(e, Event::RobotKilled { .. })) {
                killed_at = Some(i);
            }
            debris_seen = debris_seen.max(r.count(obj_type::DEBRIS));
            ev.extend(e);
        }
        let hits: Vec<f32> = ev.iter().filter_map(|e| if let Event::RobotHit { robot: 3, damage } = e { Some(*damage) } else { None }).collect();
        assert!(hits.len() >= 3, "{}: {} hits", d.name, hits.len());
        assert!(hits.iter().all(|&h| (h - 10.0).abs() < 1e-3), "{}: {:?}", d.name, hits);
        assert!(ev.iter().any(|e| matches!(e, Event::RobotKilled { robot: 3, score: 200 })), "{}: not killed", d.name);
        assert_eq!(r.g.player.score, 200, "{}", d.name);
        assert_eq!(r.g.weapons.stats.kills, 1);
        let killed_at = killed_at.unwrap();
        // The third bolt kills: it takes 2 volleys (0.25 s apart) plus flight time.
        assert!(killed_at < 60, "{}: killed only at tick {killed_at}", d.name);
        // Robot hit sound (exp1 sound 21) and explosion vclips appeared.
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 21, pos: Some(_), .. })), "{}: no robot hit sound", d.name);
        // Gone within a second of dying (delayed explosion + second explosion half-life).
        assert!(r.g.objects.get(rid).map_or(true, |o| o.signature != sig), "{}: robot still there", d.name);
        // Drops: two energy powerups bouncing around.
        let powerups: Vec<ascent_engine::Object> = r.g.objects.iter().filter(|(_, o)| o.kind == obj_type::POWERUP && o.id == 1 && o.level_index.is_none()).map(|(_, o)| *o).collect();
        assert_eq!(powerups.len(), 2, "{}: dropped {} energies", d.name, powerups.len());
        for p in &powerups {
            assert!(r.g.mine.contains(usize::from(p.segment), p.pos, 0.5), "{}: drop outside its segment", d.name);
        }
        // Debris flew off (josh has 3 submodels) and is gone after its 2 s life.
        assert!(debris_seen >= 2, "{}: {debris_seen} debris pieces", d.name);
        r.run(Input::default(), 200);
        assert_eq!(r.count(obj_type::DEBRIS), 0, "{}: debris lingers", d.name);
        eprintln!("{}: killed at tick {killed_at}, {} hits, {} debris pieces seen, {} powerups", d.name, hits.len(), debris_seen, powerups.len());
    }
}

#[test]
fn vulcan_spreadfire_and_selection() {
    for d in datasets() {
        let mut r = range(&d);
        // Selecting a weapon you don't have.
        let ev = r.step(Input { select: 2, ..Default::default() });
        assert!(ev.iter().any(|e| matches!(e, Event::Message(m) if m.as_str().contains("have the Vulcan"))), "{}: {:?}", d.name, ev);
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 156, .. })));
        assert_eq!(r.g.player.primary, 0);
        r.step(Input::default());
        // Pick up the vulcan: selected, rearm delay, ammo.
        r.g.do_powerup(13);
        assert_eq!(r.g.player.primary, 1);
        assert_eq!(r.g.player.vulcan_ammo, 196);
        r.step(Input { select: 2, ..Default::default() });
        let ev = r.run(fire(), 90);
        let shots = ev.iter().filter(|e| matches!(e, Event::Fired { weapon: 11 })).count();
        // Rearm takes a second; then one round per 0.05 s (every third tick).
        assert!((8..=12).contains(&shots), "{}: {shots} vulcan rounds in 1.5 s", d.name);
        assert_eq!(r.g.player.vulcan_ammo, 196 - shots as i32);
        let w = r.weapons();
        assert!(w.iter().all(|(_, o)| o.id == 11 && (o.phys.velocity.len() - 500.0).abs() < 2.0), "{}: {:?}", d.name, w.iter().map(|w| w.1.phys.velocity.len()).collect::<Vec<_>>());
        // Vulcan rounds are invisible.
        assert!(w.iter().all(|(_, o)| matches!(o.render, ascent_engine::Render::None)));
        // Out of ammo: auto-select falls back to the laser.
        r.g.player.vulcan_ammo = 1;
        r.run(fire(), 30);
        assert_eq!(r.g.player.primary, 0, "{}: no fallback to the laser", d.name);
        // Spreadfire: three blobs per shot.
        r.g.do_powerup(14);
        r.run(Input::default(), 65);
        let ev = r.step(fire());
        assert_eq!(ev.iter().filter(|e| matches!(e, Event::Fired { weapon: 12 })).count(), 3, "{}", d.name);
        let w = r.weapons();
        assert!(w.iter().all(|(_, o)| matches!(o.render, ascent_engine::Render::Sprite { .. })), "{}: spreadfire render", d.name);
        let dirs: Vec<Vec3> = w.iter().map(|(_, o)| o.phys.velocity.normalized()).collect();
        assert!(dirs.iter().any(|v| v.dot(r.dir) < 0.999) && dirs.iter().any(|v| v.dot(r.dir) > 0.999), "{}: spread {:?}", d.name, dirs);
        // Secondary selection: no homing missiles.
        let ev = r.step(Input { select: 7, ..Default::default() });
        assert!(ev.iter().any(|e| matches!(e, Event::Message(m) if m.as_str().contains("no Homing"))), "{}: {:?}", d.name, ev);
    }
}

#[test]
fn concussion_missile_splash_damage() {
    for d in datasets() {
        let mut r = range(&d);
        let rid = r.robot(4, 24.0, 0.0); // violet: 35 shields
        r.g.player.secondary_ammo[0] = 3;
        let ev = r.step(Input { fire_secondary: true, ..Default::default() });
        assert!(ev.iter().any(|e| matches!(e, Event::Fired { weapon: 8 })), "{}", d.name);
        assert_eq!(r.g.player.secondary_ammo[0], 2);
        let m = r.weapons();
        assert_eq!(m.len(), 1);
        assert!((m[0].1.phys.velocity.len() - 90.0).abs() < 1.0);
        let shields0 = r.g.player.shields;
        let ev = r.run(Input::default(), 60);
        // 30 direct damage plus the splash: the robot (35) is dead.
        assert!(ev.iter().any(|e| matches!(e, Event::RobotKilled { robot: 4, .. })), "{}: violet survived: {:?}", d.name, r.g.objects.get(rid).map(|o| o.shields));
        // Badass explosion sound and the splash reaching the player 24 units away:
        // 30 * (1 - 24/30) = 6 points.
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 11, .. })));
        let lost = shields0 - r.g.player.shields;
        assert!(lost > 3.0 && lost < 12.0, "{}: splash took {lost} shields", d.name);
        // A proximity bomb drops behind, barely moving, and explodes after 35 s.
        r.g.player.secondary_ammo[2] = 1;
        let ev = r.step(Input { bomb: true, ..Default::default() });
        assert!(ev.iter().any(|e| matches!(e, Event::Fired { weapon: 16 })), "{}", d.name);
        let b = r.weapons();
        assert_eq!(b.len(), 1);
        assert!(b[0].1.phys.velocity.len() < 1.0 && (b[0].1.lifetime - 35.0).abs() < 0.1);
    }
}

#[test]
fn homing_missile_tracks_a_robot() {
    for d in datasets() {
        let mut r = range(&d);
        // Off to the side: a straight missile misses, a homing one turns into it.
        let rid = r.robot(3, 40.0, 7.0);
        let robot_pos = r.g.objects.get(rid).unwrap().pos;
        r.g.player.secondary_ammo[1] = 2;
        r.g.player.secondary = 1;
        let ev = r.step(Input { fire_secondary: true, ..Default::default() });
        assert!(ev.iter().any(|e| matches!(e, Event::Fired { weapon: 15 })), "{}", d.name);
        let m = r.weapons();
        assert_eq!(m.len(), 1);
        let mid = m[0].0;
        assert_eq!(r.g.weapons.aux(mid).track, Some(rid), "{}: no lock on the robot", d.name);
        let mut closest = f32::MAX;
        let mut killed = false;
        for _ in 0..120 {
            let ev = r.step(Input::default());
            if let Some(m) = r.g.objects.get(mid) {
                closest = closest.min((m.pos - robot_pos).len());
            }
            killed |= ev.iter().any(|e| matches!(e, Event::RobotKilled { robot: 3, .. }));
        }
        assert!(killed, "{}: homing missile missed (closest {closest})", d.name);
    }
}

#[test]
fn flares_stick_to_walls() {
    for d in datasets() {
        let mut r = range(&d);
        let e0 = r.g.player.energy;
        let ev = r.step(Input { flare: true, ..Default::default() });
        assert!(ev.iter().any(|e| matches!(e, Event::Fired { weapon: 9 })), "{}", d.name);
        assert!((e0 - r.g.player.energy - 0.75).abs() < 1e-3, "{}: flare energy", d.name);
        let f = r.weapons();
        assert_eq!(f.len(), 1);
        assert!(f[0].1.lifetime > 2.5 && f[0].1.lifetime < 7.5, "{}: flare life {}", d.name, f[0].1.lifetime);
        // Holding the key fires only once (edge triggered, 1/4 s apart).
        let ev = r.run(Input { flare: true, ..Default::default() }, 30);
        assert!(!ev.iter().any(|e| matches!(e, Event::Fired { weapon: 9 })), "{}: flare repeats", d.name);
        // After hitting the wall it stays there (stuck) until its lifetime runs out.
        let ttw = (r.free / 120.0 * 60.0) as usize + 10;
        r.run(Input::default(), ttw);
        let f = r.weapons();
        assert_eq!(f.len(), 1, "{}: flare vanished on the wall", d.name);
        assert!(f[0].1.phys.velocity.len() < 0.1, "{}: flare still moving {:?}", d.name, f[0].1.phys.velocity);
        r.run(Input::default(), 60 * 8);
        assert_eq!(r.weapons().len(), 0, "{}: flare outlived its time", d.name);
    }
}

#[test]
fn player_death_and_respawn() {
    for d in datasets() {
        let mut r = range(&d);
        let start = r.g.player_object().pos;
        // Fly off the start first, pick up a laser upgrade and some missiles, then die.
        r.g.player.laser_level = 2;
        r.g.player.secondary_ammo[0] = 4;
        r.run(Input { thrust: vec3(0.0, 0.0, 1.0), ..Default::default() }, 45);
        let moved = (r.g.player_object().pos - start).len();
        assert!(moved > 5.0, "{}: only moved {moved}", d.name);
        let lives0 = r.g.player.lives;
        r.g.damage_player(500.0);
        let ev = r.step(Input::default());
        assert!(r.g.player.dead && r.g.death.is_some() && !r.g.player_exploded(), "{}: {:?}", d.name, ev);
        // The camera pulls back behind the ship; the ship tumbles, then blows up at 2 s.
        let mut ev = r.run(Input::default(), 60 * 2 + 10);
        assert!(r.g.player_exploded(), "{}: ship not exploded after 2 s", d.name);
        assert!(r.g.player_object().is_ghost());
        let (cam, cseg) = r.g.camera();
        assert!((cam.pos - r.g.player_object().pos).len() > 3.0, "{}: camera on the ship", d.name);
        assert!(r.g.mine.contains(cseg, cam.pos, 1.0), "{}: camera outside the mine", d.name);
        assert!(ev.iter().any(|e| matches!(e, Event::Message(m) if m.as_str().contains("destroyed"))), "{}", d.name);
        // Dropped: two laser powerups (laser level 2) and a 4-pack of missiles.
        let lasers = r.g.objects.iter().filter(|(_, o)| o.kind == obj_type::POWERUP && o.id == 3 && o.level_index.is_none()).count();
        let missiles = r.g.objects.iter().filter(|(_, o)| o.kind == obj_type::POWERUP && o.id == 11 && o.level_index.is_none()).count();
        assert_eq!((lasers, missiles), (2, 1), "{}: dropped {lasers} lasers, {missiles} missile packs", d.name);
        // Three seconds later: a new ship at the start, one life fewer, stats reset.
        ev.extend(r.run(Input::default(), 60 * 3 + 10));
        assert!(ev.iter().any(|e| matches!(e, Event::Respawn { .. })), "{}: no respawn", d.name);
        assert_eq!(r.g.player.lives, lives0 - 1);
        assert!(!r.g.player.dead && r.g.death.is_none());
        let p = r.g.player_object();
        assert!((p.pos - start).len() < 0.01 && p.kind == obj_type::PLAYER, "{}: respawned at {:?}", d.name, p.pos);
        assert_eq!((r.g.player.shields, r.g.player.energy, r.g.player.laser_level), (100.0, 100.0, 0));
        assert_eq!(r.g.player.secondary_ammo[0], 2 + 5 - 1);
        assert!(r.g.objects.iter().all(|(_, o)| o.kind != obj_type::WEAPON && o.kind != obj_type::DEBRIS), "{}: transient objects survive the restart", d.name);
        // Pressing fire after the explosion cuts the wait short; the last life is game over.
        r.g.player.lives = 1;
        r.g.damage_player(500.0);
        r.run(Input::default(), 60 * 2 + 10);
        assert!(r.g.player_exploded());
        let ev = r.run(fire(), 3);
        assert!(ev.iter().any(|e| matches!(e, Event::GameOver)), "{}: no game over", d.name);
        assert!(r.g.game_over() && r.g.player.lives == 0 && r.g.player.dead);
    }
}

/// Laser bolts are flat-shaded POF models whose colours are RGB555 in the data;
/// Descent maps them to the palette at load time and draws them unlit (bright red).
#[test]
fn laser_bolts_are_bright_red() {
    use ascent_formats::palette::Palette;
    use ascent_formats::pig::Pig;
    use ascent_render::model::{object_xform, Interpreter};
    use ascent_render::objects::{shareware_objects, ObjectTables};
    use ascent_render::{Camera, ModelSet};
    for d in datasets() {
        let (t, hog) = tables(&d);
        let pig = Pig::parse(&d.pig).unwrap();
        let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
        // shareware_objects maps the POF colours; the HAM's are already palette indices.
        let models = if pig.is_shareware() {
            shareware_objects(hog.get("bitmaps.bin").unwrap(), &hog, &pig).1
        } else {
            let ham = ascent_formats::ham::Ham::parse(&d.pig[pig.ham_range.clone()]).unwrap();
            let _ = ObjectTables::from_ham(&ham);
            ModelSet::from_ham(&ham)
        };
        let WeaponRender::Model { model, .. } = t.weapon(wid::LASER1 as u8).unwrap().render else { panic!("{}: laser is not a model", d.name) };
        let m = &models.models[usize::from(model)];
        let mut interp = Interpreter::new();
        let mut flat = Vec::new();
        for dir in [vec3(0.0, 0.0, 1.0), vec3(0.0, 0.0, -1.0), vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0)] {
            let cam = Camera { pos: -dir * 20.0, orient: Mat3::look_along(dir, if dir.y.abs() > 0.5 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) }) };
            interp.draw(m, &object_xform(&cam, Vec3::ZERO, &Mat3::IDENTITY), 0.3, None, &mut |p| {
                if let Some(c) = p.tex.as_flat() {
                    flat.push((c, p.light));
                }
            }).unwrap();
        }
        assert!(!flat.is_empty(), "{}: laser model has no flat polygons", d.name);
        for &(c, l) in &flat {
            let [r, g, b] = pal.rgb8(c);
            assert!(r > 150 && r > 2 * g.max(b), "{}: laser colour {c} = {:?}", d.name, [r, g, b]);
            assert_eq!(l, 1.0, "{}: flat polygons are unlit", d.name);
        }
    }
}

/// A robot knocked towards the player stops at the player's hull: they bump (Descent's
/// `collide_robot_and_player`), the player is pushed and takes force damage.
#[test]
fn robots_bump_the_player_instead_of_passing_through() {
    for d in datasets() {
        let mut r = range(&d);
        let rid = r.robot(3, 15.0, 0.0);
        let rsize = r.g.objects.get(rid).unwrap().size;
        let psize = r.g.player_object().size;
        r.g.objects.get_mut(rid).unwrap().phys.velocity = -r.dir * 60.0;
        let shields0 = r.g.player.shields;
        let p0 = r.g.player_object().pos;
        let mut closest = f32::MAX;
        let mut ev = Vec::new();
        for _ in 0..60 {
            ev.extend(r.step(Input::default()));
            let rp = r.g.objects.get(rid).unwrap().pos;
            closest = closest.min((rp - r.g.player_object().pos).len());
        }
        assert!(closest > (rsize + psize) * 0.8, "{}: robot came within {closest} (radii {rsize} + {psize})", d.name);
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id: 17, .. })), "{}: no robot-hit-player sound", d.name);
        assert!(r.g.player.shields < shields0, "{}: no bump damage", d.name);
        let pushed = (r.g.player_object().pos - p0).dot(r.dir);
        assert!(pushed < -0.5, "{}: player pushed {pushed} along the robot's path", d.name);
        eprintln!("{}: closest {closest:.2} (radii {:.2}), shields {shields0} -> {:.2}, pushed {pushed:.2}", d.name, rsize + psize, r.g.player.shields);
    }
}

/// Robot AI scenario on level 1: every other robot removed, one robot placed.
struct Arena {
    g: Game,
    robot: ObjId,
}

/// Puts a robot of type `kind` (taken from the level) where `place` says (position,
/// segment, facing), deletes every other robot.
fn arena(d: &Data, kind: u8, place: impl Fn(&Game) -> (Vec3, u16, Vec3)) -> Arena {
    let (t, hog) = tables(d);
    let mut g = game(&t, &hog, &level_names(&hog)[0]);
    let ids: Vec<ObjId> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(i, _)| i).collect();
    // One the level gives Descent's normal behaviour (chase / path), if there is one.
    let of_kind = |i: &&ObjId| g.objects.get(**i).unwrap().id == kind;
    let robot = *ids.iter().filter(of_kind).find(|&&i| g.robot_ai(i).is_some_and(|s| s.behavior == ascent_engine::robots::aib::NORMAL)).or_else(|| ids.iter().find(of_kind)).expect("robot type in level 1");
    for &i in &ids {
        if i != robot {
            g.objects.remove(i);
        }
    }
    let (pos, seg, facing) = place(&g);
    let r = g.objects.get_mut(robot).unwrap();
    r.pos = pos;
    r.segment = seg;
    r.orient = Mat3::look_along(facing, if facing.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
    r.phys.velocity = Vec3::ZERO;
    g.objects.relink(&g.mine, &g.tables);
    Arena { g, robot }
}

/// A robot type in level 1 that shoots (not a claw robot), with guns.
fn shooter(d: &Data) -> u8 {
    let (t, hog) = tables(d);
    let g = game(&t, &hog, &level_names(&hog)[0]);
    let mut kinds: Vec<u8> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(_, o)| o.id).collect();
    kinds.sort();
    kinds.dedup();
    let normal = |k: u8| g.objects.iter().any(|(i, o)| o.kind == obj_type::ROBOT && o.id == k && g.robot_ai(i).is_some_and(|s| s.behavior == ascent_engine::robots::aib::NORMAL));
    let ok = |k: &&u8| t.robot(**k).is_some_and(|r| r.attack_type == 0 && r.n_guns > 0 && r.weapon_type >= 0);
    *kinds.iter().filter(ok).find(|&&k| normal(k)).or_else(|| kinds.iter().find(ok)).expect("a shooting robot in level 1")
}

#[test]
fn robot_wakes_on_sight_fires_and_hits_the_player() {
    for d in datasets() {
        let kind = shooter(&d);
        let r0 = range(&d);
        let (dir, p, free) = (r0.dir, *r0.g.player_object(), r0.free);
        let mut a = arena(&d, kind, |g| {
            let pos = p.pos + dir * (free * 0.6).min(40.0);
            let seg = g.find_point_seg(pos, usize::from(p.segment)).or_else(|| g.mine.find_segment(pos, Some(usize::from(p.segment)))).unwrap();
            // Facing the player: it sees him at once.
            (pos, seg as u16, -dir)
        });
        let pid = a.g.player_id;
        *a.g.objects.get_mut(pid).unwrap() = p;
        a.g.objects.relink(&a.g.mine, &a.g.tables);
        let robot = a.robot;
        let g = &mut a.g;
        assert!(!g.robot_ai(robot).unwrap().awake(), "{}: awake before seeing anything", d.name);
        let shields0 = g.player.shields;
        let mut woke = None;
        let mut ev = Vec::new();
        for i in 0..60 * 6 {
            g.step(&Input::default(), 1.0 / 60.0);
            ev.extend(g.drain_events());
            if woke.is_none() && g.robot_ai(robot).unwrap().awake() {
                woke = Some(i);
            }
        }
        let st = g.robots.stats;
        eprintln!("{}: robot type {kind} woke at tick {:?}, fired {} shots, shields {shields0} -> {:.1}, (mode, cur, goal, aware) {:?}", d.name, woke, st.shots, g.player.shields, g.robot_ai(robot).map(|s| (s.mode, s.current_state, s.goal_state, s.awareness)));
        assert!(woke.is_some_and(|w| w < 30), "{}: robot never woke", d.name);
        // The renderer gets its joint pose (milestone 5): off the model's rest angles.
        let si = g.objects.scene_ids.iter().position(|&i| i == robot).expect("robot in the scene list");
        let pose = g.objects().pose(si).copied();
        assert_eq!(pose.as_ref(), g.robot_pose(robot), "{}: scene pose != AI pose", d.name);
        assert!(pose.is_some_and(|p| p.iter().any(|a| *a != [0; 3])), "{}: no joint pose for the renderer", d.name);
        assert!(st.shots >= 2, "{}: robot fired {} shots", d.name, st.shots);
        assert!(g.player.shields < shields0, "{}: robot shots never hit", d.name);
        let see = i16::from(g.tables.robot(kind).unwrap().see_sound);
        assert!(ev.iter().any(|e| matches!(e, Event::Sound { id, pos: Some(_), .. } if *id == see)), "{}: no see sound {see}", d.name);
    }
}

/// Segments (a, b, c): a -> b -> c through open sides, c not adjacent to a, no line of
/// sight between the centres of a and c, room for a ship at both ends.
fn around_the_corner(g: &mut Game) -> Option<(usize, usize, usize)> {
    let n = g.mine.segs.len();
    let open = |g: &Game, s: usize, k: usize| g.mine.segs[s].sides[k].child.filter(|_| g.walls.fly[s * 6 + k]).map(usize::from);
    for a in 0..n {
        for ka in 0..6 {
            let Some(b) = open(g, a, ka) else { continue };
            for kb in 0..6 {
                let Some(c) = open(g, b, kb) else { continue };
                if c == a || (0..6).any(|k| open(g, a, k) == Some(c)) {
                    continue;
                }
                let (ca, cc) = (g.mine.segs[a].center, g.mine.segs[c].center);
                if (cc - ca).len() < 25.0 || g.visible(a, ca, cc) {
                    continue;
                }
                let roomy = |g: &mut Game, s: usize, p: Vec3| g.sweep(s, p, p + vec3(0.0, 0.01, 0.0), 5.0).kind == ascent_engine::fvi::HitKind::None;
                if roomy(g, a, ca) && roomy(g, c, cc) {
                    return Some((a, b, c));
                }
            }
        }
    }
    None
}

#[test]
fn robot_paths_to_the_player_and_dies_to_lasers() {
    for d in datasets() {
        let kind = shooter(&d);
        let mut probe = arena(&d, kind, |g| (g.mine.segs[0].center, 0, vec3(0.0, 0.0, 1.0)));
        let (sa, sb, sc) = around_the_corner(&mut probe.g).expect("a corner in level 1");
        let mut a = arena(&d, kind, |g| (g.mine.segs[sc].center, sc as u16, (g.mine.segs[sb].center - g.mine.segs[sc].center).normalized()));
        let robot = a.robot;
        let g = &mut a.g;
        let pid = g.player_id;
        let pc = g.mine.segs[sa].center;
        let to_b = (g.mine.segs[sb].center - pc).normalized();
        {
            let p = g.objects.get_mut(pid).unwrap();
            p.pos = pc;
            p.segment = sa as u16;
            p.orient = Mat3::look_along(to_b, if to_b.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
            p.phys.velocity = Vec3::ZERO;
        }
        g.objects.relink(&g.mine, &g.tables);
        // create_path_to_player from around the corner: c -> b -> a, with a point just
        // inside each side crossed.
        g.robot_create_path_to_player(robot, 10);
        let path: Vec<(u16, Vec3)> = g.robot_path(robot).to_vec();
        let segs: Vec<usize> = path.iter().map(|p| usize::from(p.0)).collect();
        assert_eq!(segs, [sc, sb, sb, sa, sa], "{}: path {:?}", d.name, path);
        assert!((path[0].1 - g.mine.segs[sc].center).len() < 1e-3 && (path[4].1 - pc).len() < 1e-3);
        for &(k, s0, s1) in &[(1usize, sc, sb), (3, sb, sa)] {
            let side = (0..6).find(|&x| g.mine.segs[s0].sides[x].child == Some(s1 as u16)).unwrap();
            let sp = g.mine.side_center(s0, side);
            assert!((path[k].1 - sp).len() < (g.mine.segs[s0].center - sp).len() / 15.0, "{}: side point {k} {:?} vs {:?}", d.name, path[k].1, sp);
        }
        // Descent 1's normal robots drop a path the moment they lose all sight of the
        // player (ai.c AIM_FOLLOW_PATH), so fly this one as a path follower: it takes
        // the path round the corner, then (normal again) fights.
        g.set_robot_behavior(robot, ascent_engine::robots::aib::FOLLOW_PATH, sa as i16);
        g.robot_create_path_to_player(robot, 10);
        let mut fighting = false;
        let mut segs_visited = vec![sc];
        let mut seen_at = None;
        let shields0 = g.player.shields;
        for i in 0..60 * 20 {
            g.step(&Input::default(), 1.0 / 60.0);
            for _ in g.drain_events() {}
            let o = *g.objects.get(robot).unwrap();
            if segs_visited.last() != Some(&usize::from(o.segment)) {
                segs_visited.push(usize::from(o.segment));
            }
            if std::env::var_os("AITRACE").is_some() && i % 20 == 0 {
                let s = g.robot_ai(robot).unwrap();
                eprintln!("  t{i} seg {} pos {:.1?} vel {:.1} mode {} st {}/{} aw {} path {}/{} vis {} dist {:.1}", o.segment, o.pos, o.phys.velocity.len(), s.mode, s.current_state, s.goal_state, s.awareness, s.cur_path_index, s.path_length, s.previous_visibility, (o.pos - g.player_object().pos).len());
            }
            if !fighting && usize::from(o.segment) == sa {
                g.set_robot_behavior(robot, ascent_engine::robots::aib::NORMAL, -1);
                fighting = true;
            }
            if seen_at.is_none() && fighting && g.robot_ai(robot).unwrap().previous_visibility == 2 {
                seen_at = Some(i);
            }
            if seen_at.is_some_and(|s| i > s + 120) && g.robots.stats.shots > 0 {
                break;
            }
        }
        eprintln!("{}: corner {sa} -> {sb} -> {sc}; robot went {:?}, saw the player at tick {:?}, {} paths, {} shots, shields {shields0} -> {:.1}", d.name, segs_visited, seen_at, g.robots.paths.created, g.robots.stats.shots, g.player.shields);
        assert!(g.robots.paths.created > 0, "{}: no path created", d.name);
        assert!(segs_visited.starts_with(&[sc, sb, sa]), "{}: robot went {:?}, not {sc} -> {sb} -> {sa}", d.name, segs_visited);
        assert!(seen_at.is_some(), "{}: robot never got the player in view", d.name);
        assert!(g.robots.stats.shots > 0, "{}: robot never fired", d.name);
        // Now shoot it: it dies to exactly the expected number of laser hits.
        let strength = g.tables.robot(kind).unwrap().strength;
        let dmg = g.tables.weapon(0).unwrap().strength[usize::from(g.difficulty)];
        let shields = g.objects.get(robot).unwrap().shields;
        assert_eq!(shields, strength, "{}: robot took damage already", d.name);
        let need = (strength / dmg).floor() as usize + 1;
        let sig = g.objects.get(robot).unwrap().signature;
        let mut hits = 0;
        let mut killed = false;
        for _ in 0..60 * 15 {
            let aim = g.objects.get(robot).filter(|o| o.signature == sig && o.flags & ascent_engine::object::object_flags::EXPLODING == 0).map(|o| o.pos);
            if let Some(t) = aim {
                let p = g.objects.get_mut(pid).unwrap();
                let f = (t - p.pos).normalized();
                p.orient = Mat3::look_along(f, p.orient.u);
                p.phys.rotvel = Vec3::ZERO;
            }
            g.player.shields = 100.0;
            g.step(&Input { fire_primary: aim.is_some(), ..Default::default() }, 1.0 / 60.0);
            for e in g.drain_events() {
                match e {
                    Event::RobotHit { robot: k, .. } if k == kind => hits += 1,
                    Event::RobotKilled { robot: k, .. } if k == kind => killed = true,
                    _ => {}
                }
            }
            if killed {
                break;
            }
        }
        eprintln!("{}: killed {killed} after {hits} hits (strength {strength}, laser {dmg})", d.name);
        assert!(killed, "{}: robot survived {hits} hits", d.name);
        assert_eq!(hits, need, "{}: hits to kill", d.name);
    }
}


/// Dynamic light (`lighting.c`): an explosion lights the mine vertices around it, the
/// light fades as the explosion burns out, and vertices no longer lit are cleared.
#[test]
fn explosions_light_the_walls_around_them() {
    use ascent_engine::lighting::DynamicLight;
    for d in datasets() {
        let mut r = range(&d);
        let (vc, light) = r.g.tables.vclips.iter().enumerate().map(|(i, v)| (i, v.light)).fold((0, 0.0f32), |a, b| if b.1 > a.1 { b } else { a });
        assert!(light > 0.0, "{}: no vclip gives off light", d.name);
        let p = *r.g.player_object();
        let pos = p.pos + r.dir * 10.0;
        let seg = r.g.find_point_seg(pos, usize::from(p.segment)).unwrap_or(usize::from(p.segment));
        r.g.create_explosion(seg, pos, 5.0, vc as i16).expect("explosion");
        r.step(Input::default()); // scene lists
        let all: Vec<u16> = (0..r.g.mine.segs.len() as u16).collect();
        let near: Vec<usize> = (0..r.g.mine.verts.len()).filter(|&v| (r.g.mine.verts[v] - pos).len() < 25.0).collect();
        assert!(!near.is_empty());
        let mut dl = DynamicLight::new();
        r.g.dynamic_light(&all, &mut dl);
        let lit = near.iter().map(|&v| dl.light[v]).fold(0.0f32, f32::max);
        r.run(Input::default(), 600);
        r.g.dynamic_light(&all, &mut dl);
        let later = near.iter().map(|&v| dl.light[v]).fold(0.0f32, f32::max);
        assert!(lit > 0.05 && later < lit * 0.5, "{}: vclip {vc} (light {light}): {lit} lit, {later} after it burned out", d.name);
        r.g.dynamic_light(&[], &mut dl);
        assert!(dl.light.iter().all(|&l| l == 0.0), "{}: light left behind", d.name);
    }
}

/// The dynamic light outlives a level change (the front end keeps one): from the
/// biggest mine to the smallest, with last frame's segments from the old mine, it must
/// not index past the new mine's vertices (Carc, test 08: "index 1733, len 1313").
#[test]
fn dynamic_light_survives_a_smaller_level() {
    use ascent_engine::lighting::DynamicLight;
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut games: Vec<Game> = level_names(&hog).iter().map(|n| game(&t, &hog, n)).collect();
        games.sort_by_key(|g| g.mine.verts.len());
        let (small, big) = (&games[0], &games[games.len() - 1]);
        assert!(big.mine.verts.len() > small.mine.verts.len(), "{}: levels all the same size", d.name);
        let all: Vec<u16> = (0..big.mine.segs.len() as u16).collect();
        let mut dl = DynamicLight::new();
        big.dynamic_light(&all, &mut dl);
        small.dynamic_light(&all, &mut dl);
        assert_eq!(dl.light.len(), small.mine.verts.len(), "{}", d.name);
        small.dynamic_light(&[], &mut dl);
        assert!(dl.light.iter().all(|&l| l == 0.0), "{}: light left behind", d.name);
    }
}
#[test]
fn a_shot_monitor_blows_out() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        // The first wall in the game whose overlay is a destructible effect (a monitor).
        let mut found = None;
        'levels: for name in level_names(&hog) {
            let g = game(&t, &hog, &name);
            for (s, seg) in g.mine.segs.iter().enumerate() {
                for (side, sd) in seg.sides.iter().enumerate() {
                    if !sd.draw || sd.child.is_some() {
                        continue;
                    }
                    let Some(ov) = sd.tex.overlay() else { continue };
                    if t.eclip_of_tmap(ov).is_some_and(|e| e.dest_tmap >= 0) {
                        found = Some((name.clone(), s, side));
                        break 'levels;
                    }
                }
            }
        }
        let Some((name, s, side)) = found else {
            eprintln!("{}: no monitor in any level", d.name);
            continue;
        };
        let mut g = game(&t, &hog, &name);
        g.robots.firing = false;
        let c = g.mine.segs[s].center;
        let dir = (g.mine.side_center(s, side) - c).normalized();
        let id = g.player_id;
        let p = g.objects.get_mut(id).unwrap();
        p.pos = c;
        p.segment = s as u16;
        p.orient = Mat3::look_along(dir, if dir.y.abs() > 0.9 { vec3(0.0, 0.0, 1.0) } else { vec3(0.0, 1.0, 0.0) });
        p.phys.velocity = Vec3::ZERO;
        p.phys.rotvel = Vec3::ZERO;
        let before = g.mine.segs[s].sides[side].tex;
        let ec = *t.eclip_of_tmap(before.overlay().unwrap()).unwrap();
        assert!(ec.dest_vclip >= 0 && ec.dest_size > 0.0, "{}: {:?}", d.name, ec);
        g.step(&fire(), 1.0 / 60.0);
        let mut ticks = 0;
        while g.weapons.stats.effects_blown == 0 && ticks < 120 {
            g.step(&Input::default(), 1.0 / 60.0);
            ticks += 1;
        }
        let ev: Vec<Event> = g.drain_events().collect();
        assert_eq!(g.weapons.stats.effects_blown, 1, "{}: {} segment {s} side {side} overlay {:?} not shot out in {ticks} ticks ({} events)", d.name, name, before.overlay(), ev.len());
        let after = g.mine.segs[s].sides[side].tex;
        assert_eq!(after.overlay(), Some(ec.dest_tmap as u16), "{}: destroyed look", d.name);
        assert_eq!((after.base(), after.rotation()), (before.base(), before.rotation()), "{}: base and rotation kept", d.name);
        assert!(g.objects.iter().any(|(_, o)| o.kind == obj_type::FIREBALL && o.id == ec.dest_vclip as u8), "{}: no explosion of vclip {}", d.name, ec.dest_vclip);
        // A second volley at the blown screen does nothing more.
        g.step(&fire(), 1.0 / 60.0);
        for _ in 0..60 {
            g.step(&Input::default(), 1.0 / 60.0);
        }
        assert_eq!(g.weapons.stats.effects_blown, 1, "{}: shot out twice", d.name);
        eprintln!("{}: {} segment {s} side {side}: overlay {} -> {} after {ticks} ticks", d.name, name, before.overlay().unwrap(), ec.dest_tmap);
    }
}
