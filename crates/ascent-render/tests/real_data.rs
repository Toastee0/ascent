//! Objects of every shipped level resolve to models/sprites and render. Skipped (with
//! a note) when the game data is absent: registered in `gamedata/`, shareware from the
//! d1x-rebirth package in `reference/shareware/`.

use std::path::{Path, PathBuf};

use ascent_formats::gamedata::GameData;
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::pig::Pig;
use ascent_render::math::Mat3;
use ascent_render::model::{object_xform, Interpreter};
use ascent_render::objects::{level_objects, shareware_objects, ObjectList, ObjectTables};
use ascent_render::{Camera, MineGeom, ModelSet, RenderList, Renderer, Scene, Shape, Viewport};

fn data(dir: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(dir);
    let read = |n: &str| -> Option<Vec<u8>> {
        let p: PathBuf = d.join(n);
        std::fs::read(&p).or_else(|_| std::fs::read(d.join(n.to_ascii_lowercase()))).ok()
    };
    let r = read("DESCENT.HOG").zip(read("DESCENT.PIG"));
    if r.is_none() {
        eprintln!("{dir}: no game data, skipping");
    }
    r
}

/// Every level: all objects but player starts resolve; every model runs; a view from
/// each object's own segment centre towards it renders it without errors.
fn check(hog: &Hog, pig: &Pig, tables: &ObjectTables, models: &ModelSet, ext: &str) -> (usize, usize) {
    let mut interp = Interpreter::new();
    for (i, m) in models.models.iter().enumerate() {
        let cam = Camera { pos: ascent_render::math::vec3(0.0, 0.0, -3.0 * m.radius), orient: Mat3::IDENTITY };
        let xf = object_xform(&cam, ascent_render::Vec3::ZERO, &Mat3::IDENTITY);
        let mut n = 0;
        interp.draw(m, &xf, 1.0, None, &mut |_| n += 1).unwrap_or_else(|e| panic!("model {i}: {e}"));
        assert!(n > 0, "model {i} shows nothing from the front");
    }
    let (mut levels, mut objects) = (0, 0);
    let mut renderer = Renderer::new();
    let mut list = RenderList::default();
    let vp = Viewport::descent(320, 240);
    for e in hog.entries() {
        if !e.name().to_ascii_lowercase().ends_with(ext) {
            continue;
        }
        levels += 1;
        let bytes = hog.get(e.name()).unwrap();
        let level = Level::parse(bytes).unwrap();
        let gd = GameData::parse(bytes, level.gamedata_range.clone()).unwrap();
        let mine = MineGeom::new(&level, Some(&gd.walls));
        let (objs, skipped) = level_objects(&gd, tables, models, pig, &mine);
        assert_eq!((skipped.unresolved, skipped.other), (0, 0), "{}: {skipped:?}", e.name());
        objects += objs.len();
        let list_objs = ObjectList::new(&mine, objs);
        let scene = Scene { objects: &list_objs, models };
        for (oi, o) in list_objs.objects.iter().enumerate() {
            if let Shape::Sprite { bitmap, .. } = o.shape {
                assert!(bitmap > 0 && usize::from(bitmap) <= pig.bitmaps.len());
            }
            // Look at it from its segment's centre.
            let seg = usize::from(o.segment);
            let pos = mine.segs[seg].center;
            let dir = o.pos - pos;
            if dir.len() < 1.0 {
                continue;
            }
            let cam = Camera { pos, orient: Mat3::look_along(dir, mine.segs[seg].sides[1].normals[0]) };
            renderer.render_scene(&mine, &cam, &vp, seg, |_| false, Some(scene), &mut list);
            assert!(
                list.faces.iter().any(|f| f.object == Some(oi as u16)) || o.radius > dir.len(),
                "{} object {}: not drawn from its segment centre",
                e.name(),
                o.level_index
            );
        }
    }
    (levels, objects)
}

#[test]
fn registered_objects_render() {
    let Some((hog_bytes, pig_bytes)) = data("gamedata") else { return };
    let hog = Hog::parse(&hog_bytes).unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).unwrap();
    let (levels, objects) = check(&hog, &pig, &ObjectTables::from_ham(&ham), &ModelSet::from_ham(&ham), ".rdl");
    assert_eq!(levels, 30);
    eprintln!("registered: {objects} objects in {levels} levels");
}

#[test]
fn shareware_objects_render() {
    let Some((hog_bytes, pig_bytes)) = data("reference/shareware/rpm/usr/share/d1x/d1shar") else { return };
    let hog = Hog::parse(&hog_bytes).unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let (tables, models) = shareware_objects(hog.get("bitmaps.bin").unwrap(), &hog, &pig);
    assert_eq!(tables.robot_models.len(), 24);
    assert!(tables.reactor_model.is_some());
    // Every texture of every shareware model is in the shareware PIG.
    for (i, m) in models.models.iter().enumerate() {
        assert!(m.textures.iter().all(|&t| t > 0), "model {i}: {:?}", m.textures);
    }
    let (levels, objects) = check(&hog, &pig, &tables, &models, ".sdl");
    assert_eq!(levels, 7);
    eprintln!("shareware: {objects} objects in {levels} levels, {} models", models.models.len());
}
