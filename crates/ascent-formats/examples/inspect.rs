//! Smoke-test the parsers against real game data:
//! `cargo run -p ascent-formats --example inspect -- gamedata`
use ascent_formats::{hog::Hog, palette::Palette, pig::Pig};

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "gamedata".into());
    let hog_bytes = std::fs::read(format!("{dir}/DESCENT.HOG")).expect("read DESCENT.HOG");
    let pig_bytes = std::fs::read(format!("{dir}/DESCENT.PIG")).expect("read DESCENT.PIG");

    let hog = Hog::parse(&hog_bytes).expect("parse HOG");
    println!("HOG: {} entries", hog.entries().len());
    for e in hog.entries() {
        println!("  {:13} {:8}", e.name(), e.size);
    }

    for name in ["palette.256", "groupa.256", "alphaa.256", "water.256", "fire.256", "ice.256"] {
        match hog.get(name).map(Palette::parse) {
            Some(Ok(p)) => println!("{name}: ok, color 0 = {:?}, fade[16][255] = {}", p.rgb8(0), p.fade[16][255]),
            Some(Err(e)) => println!("{name}: ERROR {e}"),
            None => println!("{name}: not in HOG"),
        }
    }

    let pig = Pig::parse(&pig_bytes).expect("parse PIG");
    println!(
        "PIG: HAM {} bytes, {} bitmaps, {} sounds",
        pig.ham_range.len(),
        pig.bitmaps.len(),
        pig.sounds.len()
    );
    let (mut ok, mut rle, mut anim) = (0, 0, 0);
    for (i, b) in pig.bitmaps.iter().enumerate() {
        let px = pig.bitmap_pixels(i).unwrap_or_else(|e| panic!("bitmap {i} {}: {e}", b.name()));
        assert_eq!(px.len(), usize::from(b.width) * usize::from(b.height));
        ok += 1;
        rle += usize::from(b.flags & ascent_formats::pig::flags::RLE != 0);
        anim += usize::from(b.frame.is_some());
    }
    println!("decoded {ok} bitmaps ({rle} RLE, {anim} animation frames)");
    for b in pig.bitmaps.iter().take(8) {
        println!("  {:8} {:?} {}x{} flags={:#04x}", b.name(), b.frame, b.width, b.height, b.flags);
    }
    let total: usize = (0..pig.sounds.len()).map(|i| pig.sound_stored(i).expect("sound").len()).sum();
    let compressed = pig.sounds.iter().filter(|s| s.is_compressed()).count();
    println!(
        "sounds: {total} bytes stored, {compressed} compressed, first = {}",
        pig.sounds[0].name()
    );

    if pig.is_shareware() {
        let anims = ascent_formats::tbl::shareware_animations(hog.get("bitmaps.bin").expect("bitmaps.bin"), &pig);
        println!("shareware: {} wall animations from bitmaps.bin", anims.len());
        for (t, f, ft) in anims.iter().take(6) {
            let name = pig.bitmaps[usize::from(f[0]) - 1].name();
            println!("  anim tmap {t} {name} frames {} ({ft:.3}s each)", f.len());
        }
    }
    let ham = (!pig.is_shareware())
        .then(|| ascent_formats::ham::Ham::parse(&pig_bytes[pig.ham_range.clone()]).expect("parse HAM"));
    let ham_textures = ham.as_ref().map_or(0, |h| h.textures.len());
    let ham = ham.unwrap_or_default();
    let mut mismatches = 0;
    for (t, (&bm, info)) in ham.textures.iter().zip(&ham.tmap_info).enumerate() {
        let pig_bm = bm.checked_sub(1).and_then(|i| pig.bitmaps.get(usize::from(i)));
        let pig_name = pig_bm.map(|b| (b.name(), b.frame));
        // TmapInfo names may carry an extension ("rock001.bbm") or an animation frame ("wall01#3").
        let stem = info.filename().split('.').next().unwrap_or("");
        let (base, frame) = match stem.split_once('#') {
            Some((b, f)) => (b, f.parse::<u8>().ok()),
            None => (stem, None),
        };
        if pig_name.is_none_or(|(n, f)| !n.eq_ignore_ascii_case(base) || f.unwrap_or(0) != frame.unwrap_or(0)) {
            mismatches += 1;
            if mismatches <= 5 {
                println!("  tmap {t}: HAM {:?} vs PIG {:?}", info.filename(), pig_name);
            }
        }
    }
    println!("HAM: {ham_textures} textures, {mismatches} name mismatches");
    let mut bad_frames = 0;
    for (i, e) in ham.eclips.iter().enumerate() {
        let names: Vec<String> = e.vc.frames.iter().map(|&b| {
            b.checked_sub(1).and_then(|i| pig.bitmaps.get(usize::from(i)))
                .map(|bm| format!("{}#{}", bm.name(), bm.frame.map_or(-1, i32::from))).unwrap_or_else(|| "?".into())
        }).collect();
        let base = names.first().and_then(|n| n.split('#').next()).unwrap_or("").to_string();
        bad_frames += names.iter().filter(|n| !n.starts_with(&format!("{base}#"))).count();
        if i < 6 || e.changing_wall_texture < 0 {
            println!("  eclip {i}: tmap {} frames {} ({:.3}s each): {} .. {}", e.changing_wall_texture, names.len(),
                e.vc.frame_time as f64 / 65536.0, names.first().map_or("", |s| s), names.last().map_or("", |s| s));
        }
    }
    println!("HAM: {} eclips, {} animate walls, {bad_frames} frames not matching their clip's base name",
        ham.eclips.len(), ham.eclips.iter().filter(|e| e.changing_wall_texture >= 0).count());

    let mut level_names: Vec<&str> =
        hog.entries().iter().map(|e| e.name()).filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".rdl") || n.ends_with(".sdl")
        })
        .collect();
    level_names.sort();
    for name in level_names {
        match ascent_formats::level::Level::parse(hog.get(name).unwrap()) {
            Ok(l) => {
                let bad_tmaps = l
                    .segments
                    .iter()
                    .flat_map(|s| (0..6).filter(|&i| s.side_is_rendered(i)).map(move |i| s.sides[i].tmap))
                    .filter(|&t| ham_textures > 0 && usize::from(t) >= ham_textures)
                    .count();
                println!(
                    "{name}: v{} {} verts, {} segs, gamedata {} bytes, out-of-range tmaps {bad_tmaps}",
                    l.version,
                    l.vertices.len(),
                    l.segments.len(),
                    l.gamedata_range.len()
                );
            }
            Err(e) => println!("{name}: ERROR {e}"),
        }
    }

    if let Ok(path) = std::env::var("ASCENT_SHEET") {
        let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
        contact_sheet(&pig, &pal, 128, &path);
        println!("wrote {path}");
    }
}

/// Write a contact sheet of the first `n` non-animated 64x64 bitmaps as a binary PPM.
fn contact_sheet(pig: &Pig, pal: &Palette, n: usize, path: &str) {
    let ids: Vec<usize> = (0..pig.bitmaps.len())
        .filter(|&i| pig.bitmaps[i].width == 64 && pig.bitmaps[i].height == 64 && pig.bitmaps[i].frame.is_none())
        .take(n)
        .collect();
    let cols = 16;
    let rows = ids.len().div_ceil(cols);
    let (w, h) = (cols * 64, rows * 64);
    let mut img = vec![0u8; w * h * 3];
    for (k, &i) in ids.iter().enumerate() {
        let px = pig.bitmap_pixels(i).unwrap();
        let (ox, oy) = ((k % cols) * 64, (k / cols) * 64);
        for y in 0..64 {
            for x in 0..64 {
                let o = ((oy + y) * w + ox + x) * 3;
                img[o..o + 3].copy_from_slice(&pal.rgb8(px[y * 64 + x]));
            }
        }
    }
    let mut out = format!("P6 {w} {h} 255\n").into_bytes();
    out.extend(img);
    std::fs::write(path, out).unwrap();
}
