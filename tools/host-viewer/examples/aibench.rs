//! Robot AI cost on the host: level 1 with the player sitting at the start, the N
//! robots nearest him kept awake, 30 s of ticks with the AI on and off.
//! `cargo run --release -p host-viewer --example aibench -- [DATA_DIR] [N]`
use std::time::Instant;

use ascent_engine::game::{Game, LevelData};
use ascent_engine::object::ObjId;
use ascent_engine::tables::GameTables;
use ascent_engine::Input;
use ascent_formats::gamedata::{obj_type, GameData};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::pig::Pig;
use ascent_render::objects::{shareware_objects, ObjectTables};
use ascent_render::ModelSet;

fn nanos() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().unwrap_or_else(|| "reference/shareware/rpm/usr/share/d1x/d1shar".into());
    let n: usize = a.next().and_then(|s| s.parse().ok()).unwrap_or(10);
    let read = |f: &str| std::fs::read(format!("{dir}/{f}")).or_else(|_| std::fs::read(format!("{dir}/{}", f.to_ascii_lowercase()))).unwrap();
    let (hb, pb) = (read("DESCENT.HOG"), read("DESCENT.PIG"));
    let hog = Hog::parse(&hb).unwrap();
    let pig = Pig::parse(&pb).unwrap();
    let tables = if pig.is_shareware() {
        let bin = hog.get("bitmaps.bin").unwrap();
        let (o, m) = shareware_objects(bin, &hog, &pig);
        GameTables::shareware_with_hog(bin, &hog, &pig, &m, &o)
    } else {
        let h = &pb[pig.ham_range.clone()];
        let ham = Ham::parse(h).unwrap();
        GameTables::registered(h, &ham, &pig, &ModelSet::from_ham(&ham), &ObjectTables::from_ham(&ham))
    };
    let mut names: Vec<String> = hog.entries().iter().map(|e| e.name().to_string()).filter(|n| n.to_ascii_lowercase().contains(".sdl") || n.to_ascii_lowercase().contains(".rdl")).collect();
    names.sort();
    let bytes = hog.get(&names[0]).unwrap();
    let level = Level::parse(bytes).unwrap();
    let gd = GameData::parse(bytes, level.gamedata_range.clone()).unwrap();
    for ai in [true, false] {
        let mut g = Game::new(&tables, &LevelData { level: &level, game: &gd });
        g.robots.enabled = ai;
        g.prof.clock = Some(nanos);
        g.player.invulnerable = 1e9;
        let t0 = Instant::now();
        let mut awake = 0;
        for i in 0..60 * 30 {
            if i % 60 == 0 {
                let p = g.player_object().pos;
                let mut near: Vec<(f32, ObjId)> = g.objects.iter().filter(|(_, o)| o.kind == obj_type::ROBOT).map(|(i, o)| ((o.pos - p).len(), i)).collect();
                near.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                for &(_, id) in near.iter().take(n) {
                    g.wake_robot(id);
                }
            }
            g.step(&Input::default(), 1.0 / 60.0);
            for _ in g.drain_events() {}
            awake += g.robots.stats.awake;
        }
        for (k, name) in ascent_engine::game::prof::NAMES.iter().enumerate() {
            println!("  {name:14} {:.2} us/tick", g.prof.acc[k] as f64 / 1000.0 / 1800.0);
        }
        let us = t0.elapsed().as_secs_f64() * 1e6 / (60.0 * 30.0);
        println!("AI {ai}: {us:.1} us per tick, {:.1} robots awake on average, {} robot shots, {} paths", awake as f64 / 1800.0, g.robots.stats.shots, g.robots.paths.created);
    }
}
