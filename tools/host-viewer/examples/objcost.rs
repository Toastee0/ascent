//! Per-frame object cost over many views: every 7th segment of every level, camera at
//! the segment centre looking at each side. Prints mean / 90th percentile / max of wall
//! and object triangles per frame.
//! `cargo run --release -p host-viewer --example objcost -- [gamedata]`
use ascent_formats::gamedata::GameData;
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::level::Level;
use ascent_formats::pig::Pig;
use ascent_render::math::Mat3;
use ascent_render::objects::{level_objects, shareware_objects, ObjectList, ObjectTables};
use ascent_render::{Camera, MineGeom, ModelSet, RenderList, Renderer, Scene, Viewport};

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "gamedata".into());
    let read = |n: &str| std::fs::read(format!("{dir}/{n}")).or_else(|_| std::fs::read(format!("{dir}/{}", n.to_ascii_lowercase()))).unwrap();
    let (hog_bytes, pig_bytes) = (read("DESCENT.HOG"), read("DESCENT.PIG"));
    let hog = Hog::parse(&hog_bytes).unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let (tables, models) = if pig.is_shareware() {
        shareware_objects(hog.get("bitmaps.bin").unwrap(), &hog, &pig)
    } else {
        let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).unwrap();
        (ObjectTables::from_ham(&ham), ModelSet::from_ham(&ham))
    };
    let vp = Viewport::descent(640, 480);
    let mut renderer = Renderer::new();
    if let Some(s) = std::env::var("LOD").ok().and_then(|s| s.parse().ok()) {
        renderer.model_lod_scale = s; // Descent: 50
    }
    let mut list = RenderList::default();
    let (mut wall, mut obj, mut drawn, mut clipped) = (Vec::new(), Vec::new(), Vec::new(), 0u64);
    for e in hog.entries() {
        let n = e.name().to_ascii_lowercase();
        if !(n.ends_with(".rdl") || n.ends_with(".sdl")) {
            continue;
        }
        let bytes = hog.get(e.name()).unwrap();
        let level = Level::parse(bytes).unwrap();
        let gd = GameData::parse(bytes, level.gamedata_range.clone()).unwrap();
        let mine = MineGeom::new(&level, Some(&gd.walls));
        let (o, _) = level_objects(&gd, &tables, &models, &pig, &mine);
        let objs = ObjectList::new(&mine, o);
        let scene = Scene { objects: &objs, models: &models };
        for seg in (0..mine.segs.len()).step_by(7) {
            for side in 0..6 {
                let pos = mine.segs[seg].center;
                let cam = Camera { pos, orient: Mat3::look_along(mine.side_center(seg, side) - pos, mine.segs[seg].sides[1].normals[0]) };
                renderer.render_scene(&mine, &cam, &vp, seg, |_| false, Some(scene), &mut list);
                let (mut w, mut t) = (0usize, 0usize);
                for f in &list.faces {
                    let n = list.face_verts(f).len() - 2;
                    if f.object.is_some() { t += n } else { w += n }
                }
                wall.push(w);
                obj.push(t);
                drawn.push(list.stats.objects_drawn as usize);
                clipped += u64::from(list.stats.object_faces_clipped);
            }
        }
    }
    let stats = |v: &mut Vec<usize>| {
        v.sort_unstable();
        let mean = v.iter().sum::<usize>() as f64 / v.len() as f64;
        (mean, v[v.len() * 9 / 10], v[v.len() * 99 / 100], *v.last().unwrap())
    };
    println!("{} views", wall.len());
    println!("wall triangles   mean/p90/p99/max {:?}", stats(&mut wall));
    println!("object triangles mean/p90/p99/max {:?}", stats(&mut obj));
    println!("objects drawn    mean/p90/p99/max {:?}", stats(&mut drawn));
    println!("object polygons through frustum clipping: {:.1} per view", clipped as f64 / obj.len() as f64);
}
