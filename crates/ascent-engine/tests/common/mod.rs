//! Shared loaders for the real-data tests.
#![allow(dead_code)]

use std::path::Path;

use ascent_engine::game::{Game, LevelData};
use ascent_engine::tables::GameTables;
use ascent_formats::gamedata::GameData;
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::pig::Pig;
use ascent_render::objects::{shareware_objects, ObjectTables};
use ascent_render::ModelSet;

pub struct Data {
    pub hog: Vec<u8>,
    pub pig: Vec<u8>,
    pub name: &'static str,
}

pub fn load(dir: &str, name: &'static str) -> Option<Data> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(dir);
    let read = |n: &str| std::fs::read(d.join(n)).or_else(|_| std::fs::read(d.join(n.to_ascii_lowercase()))).ok();
    match read("DESCENT.HOG").zip(read("DESCENT.PIG")) {
        Some((hog, pig)) => Some(Data { hog, pig, name }),
        None => {
            eprintln!("{dir}: no game data, skipping");
            None
        }
    }
}

pub fn datasets() -> Vec<Data> {
    [load("gamedata", "registered"), load("reference/shareware/rpm/usr/share/d1x/d1shar", "shareware")].into_iter().flatten().collect()
}

pub fn tables(d: &Data) -> (GameTables, Hog<'_>) {
    let hog = Hog::parse(&d.hog).unwrap();
    let pig = Pig::parse(&d.pig).unwrap();
    let t = if pig.is_shareware() {
        let bin = hog.get("bitmaps.bin").unwrap();
        let (objs, models) = shareware_objects(bin, &hog, &pig);
        GameTables::shareware_with_hog(bin, &hog, &pig, &models, &objs)
    } else {
        let hb = &d.pig[pig.ham_range.clone()];
        let ham = Ham::parse(hb).unwrap();
        GameTables::registered(hb, &ham, &pig, &ModelSet::from_ham(&ham), &ObjectTables::from_ham(&ham))
    };
    (t, hog)
}

pub fn level_names(hog: &Hog) -> Vec<String> {
    let mut v: Vec<String> = hog
        .entries()
        .iter()
        .map(|e| e.name().to_string())
        .filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".rdl") || n.ends_with(".sdl")
        })
        .collect();
    v.sort_by_key(|n| {
        let s = n.to_ascii_lowercase();
        let num: u32 = s.trim_start_matches("levels").trim_start_matches("level").split('.').next().unwrap_or("").parse().unwrap_or(99);
        (s.starts_with("levels"), num)
    });
    v
}

pub fn game(t: &GameTables, hog: &Hog, name: &str) -> Game {
    let bytes = hog.get(name).unwrap();
    let level = Level::parse(bytes).unwrap();
    let gd = GameData::parse(bytes, level.gamedata_range.clone()).unwrap();
    let mut g = Game::new(t, &LevelData { level: &level, game: &gd });
    g.wiggle = false;
    g
}

