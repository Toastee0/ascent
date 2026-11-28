//! `Game::step` must not allocate once the level is loaded (P166 budget): fly the
//! level 1 route through its first door, with doors animating and pickups, and count
//! heap allocations during the steps.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

mod common;
use common::*;

use ascent_engine::nav::{route, Pilot};
use ascent_formats::gamedata::wall_type;

struct Counting;
static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn step_does_not_allocate() {
    for d in datasets() {
        let (t, hog) = tables(&d);
        let mut g = game(&t, &hog, &level_names(&hog)[0]);
        let start = usize::from(g.player_object().segment);
        let path = route(&g, start, 0, |s, side| g.walls.wall_at(s, side).is_some_and(|w| g.walls.walls[w].kind == wall_type::DOOR && g.walls.walls[w].keys == 0)).unwrap();
        let mut pilot = Pilot::along(&g, &path, 8.0);
        let mut inputs = Vec::with_capacity(60 * 60);
        // Combat on: the pilot fires lasers and a missile now and then, drops a flare,
        // and a robot sits in its way (hits, explosions, debris, drops).
        g.player.secondary_ammo[0] = 20;
        let start_seg = start;
        let (c, f) = {
            let p = g.player_object();
            (g.mine.segs[start_seg].center, p.orient.f)
        };
        let robot = g.objects.iter().find(|(_, o)| o.kind == ascent_formats::gamedata::obj_type::ROBOT).map(|(i, _)| i);
        if let Some(rid) = robot {
            let hit = g.sweep(start_seg, c, c + f * 40.0, 4.0);
            let pos = c + (hit.pos - c) * 0.6;
            let seg = g.find_point_seg(pos, start_seg).unwrap_or(start_seg);
            let r = g.objects.get_mut(rid).unwrap();
            r.pos = pos;
            r.segment = seg as u16;
            r.contains = (ascent_formats::gamedata::obj_type::POWERUP, 1, 2);
        }
        // Warm up one second (lists grow to their working size), then count.
        for i in 0..60 * 50 {
            let mut inp = pilot.input(&g);
            inp.fire_primary = i % 40 < 20;
            inp.fire_secondary = i % 300 == 10;
            inp.flare = i % 200 == 5;
            inputs.push(inp);
            if i == 60 {
                COUNTING.store(true, Ordering::SeqCst);
            }
            g.step(&inp, 1.0 / 60.0);
            for _ in g.drain_events() {}
            let _ = g.hud();
            COUNTING.store(false, Ordering::SeqCst);
            if i >= 60 {
                COUNTING.store(true, Ordering::SeqCst);
            }
        }
        COUNTING.store(false, Ordering::SeqCst);
        let n = ALLOCS.swap(0, Ordering::SeqCst);
        eprintln!("{}: {} allocations in {} ticks", d.name, n, g.ticks);
        assert_eq!(n, 0, "{}: Game::step allocated", d.name);
    }
}
