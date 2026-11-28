//! Robot joint poses: every robot model of the data set in each animation state (rest,
//! alert, fire, recoil, flinch), from the robot's POF/HAM joint tables, drawn with
//! `Interpreter::draw_posed` by the reference rasterizer. One row per robot type, one
//! column per state, written to `<out>/poses.png` (the golden image for joint
//! animation: a pose differing from rest shows guns / arms / claws moved).
//!
//! `cargo run --release -p host-viewer --example poses -- [DATA_DIR] [--out DIR]`
#[allow(dead_code)]
#[path = "../src/png.rs"]
mod png;
#[path = "../src/raster.rs"]
mod raster;

use ascent_engine::tables::GameTables;
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_render::math::{vec3, Mat3, Vec3};
use ascent_render::model::{object_xform, Interpreter, JointPose};
use ascent_render::objects::{shareware_objects, ObjectTables};
use ascent_render::texture::TextureBuilder;
use ascent_render::{Camera, ModelSet, ScreenVertex, Triangle, Viewport};

const TILE: (usize, usize) = (128, 112);
const STATES: [&str; 5] = ["rest", "alert", "fire", "recoil", "flinch"];
const GREY: u8 = 0x10;

#[allow(clippy::too_many_arguments)]
fn tile(fb: &mut raster::Framebuffer, ox: usize, oy: usize, model: &ascent_render::Model, pose: &JointPose, tex: &mut TextureBuilder, pal: &Palette) -> usize {
    let (w, h) = TILE;
    let mut t = raster::Framebuffer::new(w, h);
    t.px.fill(pal.fade[31][usize::from(GREY)]);
    let eye = vec3(-0.8, 0.45, 1.0).normalized().scale(model.radius * 2.2);
    let cam = Camera { pos: eye, orient: Mat3::look_along(-eye, vec3(0.0, 1.0, 0.0)) };
    let vp = Viewport::descent(w as u32, h as u32);
    let xf = object_xform(&cam, Vec3::ZERO, &Mat3::IDENTITY);
    let mut tris = Vec::new();
    Interpreter::new()
        .draw_posed(model, &xf, 1.0, None, Some(pose), &mut |p| {
            if p.verts.iter().any(|v| v.z < 0.1) {
                return;
            }
            let sv: Vec<ScreenVertex> = p
                .verts
                .iter()
                .zip(p.uv)
                .map(|(v, uv)| {
                    let (x, y) = vp.project(*v);
                    ScreenVertex { x, y, z: v.z, inv_z: 1.0 / v.z, u: uv[0], v: uv[1], light: p.light }
                })
                .collect();
            for i in 1..sv.len() - 1 {
                tris.push(Triangle { v: [sv[0], sv[i], sv[i + 1]], tex: p.tex, see_through: false });
            }
        })
        .expect("model runs");
    for tr in &tris {
        let tx = tex.get(tr.tex).cloned();
        raster::draw_triangle(&mut t, tr, tx.as_ref(), pal);
    }
    for y in 0..h {
        let row = (oy + y) * fb.w + ox;
        fb.px[row..row + w].copy_from_slice(&t.px[y * w..(y + 1) * w]);
    }
    tris.len()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut dir = String::from("gamedata");
    let mut out = String::from("target/host-viewer");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = args.next().unwrap(),
            _ => dir = a,
        }
    }
    let read = |n: &str| std::fs::read(format!("{dir}/{n}")).or_else(|_| std::fs::read(format!("{dir}/{}", n.to_ascii_lowercase()))).unwrap();
    let (hog_bytes, pig_bytes) = (read("DESCENT.HOG"), read("DESCENT.PIG"));
    let hog = Hog::parse(&hog_bytes).unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
    let rgb: [[u8; 3]; 256] = std::array::from_fn(|i| pal.rgb8(i as u8));
    let (tmaps, models, tables) = if pig.is_shareware() {
        let bin = hog.get("bitmaps.bin").unwrap();
        let (o, m) = shareware_objects(bin, &hog, &pig);
        let t = GameTables::shareware_with_hog(bin, &hog, &pig, &m, &o);
        (ascent_formats::tbl::shareware_textures(bin, &pig), m, t)
    } else {
        let hb = &pig_bytes[pig.ham_range.clone()];
        let ham = Ham::parse(hb).unwrap();
        let (o, m) = (ObjectTables::from_ham(&ham), ModelSet::from_ham(&ham));
        let t = GameTables::registered(hb, &ham, &pig, &m, &o);
        (ham.textures.clone(), m, t)
    };
    let mut tex = TextureBuilder::new(&pig, &tmaps);
    let robots: Vec<(usize, ascent_engine::tables::RobotInfo)> = tables.robots.iter().enumerate().filter_map(|(i, r)| r.filter(|r| r.model.is_some() && r.n_guns > 0).map(|r| (i, r))).collect();
    let (w, h) = (TILE.0 * STATES.len(), TILE.1 * robots.len());
    let mut fb = raster::Framebuffer::new(w, h);
    for (row, (i, r)) in robots.iter().enumerate() {
        let model = &models.models[usize::from(r.model.unwrap())];
        let mut moved = Vec::new();
        for (col, _) in STATES.iter().enumerate() {
            // The state's full pose (what do_silly_animation moves the joints towards).
            let mut pose: JointPose = [[0; 3]; 10];
            for gun in 0..=usize::from(r.n_guns) {
                for jp in tables.robot_joints(r, gun, col) {
                    if let Some(p) = pose.get_mut(usize::from(jp.joint)) {
                        *p = jp.angles;
                    }
                }
            }
            moved.push(pose.iter().filter(|a| **a != [0; 3]).count());
            tile(&mut fb, col * TILE.0, row * TILE.1, model, &pose, &mut tex, &pal);
        }
        println!("robot {i:2}: model {:2}, {} guns, joints off rest per state {:?}", r.model.unwrap(), r.n_guns, moved);
    }
    std::fs::create_dir_all(&out).unwrap();
    let path = format!("{out}/poses.png");
    std::fs::write(&path, png::indexed(w as u32, h as u32, &fb.px, &rgb)).unwrap();
    println!("wrote {path} ({} robots x {} states)", robots.len(), STATES.len());
}
