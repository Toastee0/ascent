//! Which effect clips hum, and how many sides of each level hum (`set_sound_sources`).
//! `cargo run -p ascent-formats --example hums -- gamedata`
fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "gamedata".into());
    let hog_bytes = std::fs::read(format!("{dir}/DESCENT.HOG")).expect("HOG");
    let pig_bytes = std::fs::read(format!("{dir}/DESCENT.PIG")).expect("PIG");
    let hog = ascent_formats::hog::Hog::parse(&hog_bytes).expect("parse HOG");
    let pig = ascent_formats::pig::Pig::parse(&pig_bytes).expect("parse PIG");
    let ham = ascent_formats::ham::Ham::parse(&pig_bytes[pig.ham_range.clone()]).expect("parse HAM");
    let (sounds, _) = ascent_formats::ham::sound_tables(&pig_bytes[pig.ham_range.clone()]).expect("sound tables");
    let hums: Vec<(u16, i16, usize)> = ham.eclips.iter().enumerate().filter(|(_, e)| e.changing_wall_texture >= 0 && e.sound >= 0).map(|(i, e)| (e.changing_wall_texture as u16, e.sound as i16, i)).collect();
    for &(tmap, snd, i) in &hums {
        let name = ham.tmap_info.get(usize::from(tmap)).map(|t| t.filename().to_string()).unwrap_or_default();
        let pigname = usize::try_from(sounds[usize::from(snd as u16)]).ok().and_then(|p| pig.sounds.get(p)).map(|s| s.name().to_string()).unwrap_or_default();
        println!("eclip {i:3} tmap {tmap:4} {name:14} sound {snd:3} ({pigname}) dest_bm {} crit {}", ham.eclips[i].dest_bm, ham.eclips[i].crit_clip);
    }
    for (i, e) in ham.eclips.iter().enumerate().filter(|(_, e)| e.dest_bm >= 0 || e.crit_clip >= 0) {
        let tname = |t: i32| usize::try_from(t).ok().and_then(|t| ham.tmap_info.get(t)).map(|t| t.filename().to_string()).unwrap_or_default();
        println!("eclip {i:3} tmap {:4} {:14} dest_bm {:4} {:14} dest_vclip {:3} dest_size {:5.1} dest_eclip {:3} crit_clip {:3} sound {}", e.changing_wall_texture, tname(i32::from(e.changing_wall_texture)), e.dest_bm, tname(e.dest_bm), e.dest_vclip, e.dest_size, e.dest_eclip, e.crit_clip, e.sound);
    }
    let drops = ham.robots.iter().enumerate().filter(|(_, r)| r.contains_type != 2 && r.contains_id == 9 && r.contains_count > 0).count();
    println!("{} robot types drop the full map powerup", drops);
    let mut names: Vec<&str> = hog.entries().iter().map(|e| e.name()).filter(|n| n.to_ascii_lowercase().ends_with(".rdl")).collect();
    names.sort();
    for n in names {
        let bytes = hog.get(n).unwrap();
        let level = ascent_formats::level::Level::parse(bytes).expect("level");
        let mut per: std::collections::BTreeMap<i16, usize> = Default::default();
        for seg in &level.segments {
            for side in &seg.sides {
                let t2 = side.tmap2 & 0x3fff;
                if t2 != 0 {
                    if let Some(h) = hums.iter().find(|h| h.0 == t2) {
                        *per.entry(h.1).or_default() += 1;
                        if n.eq_ignore_ascii_case("level01.rdl") {
                            let c = seg.verts.iter().fold([0.0f32; 3], |a, &v| {
                                let p = level.vertices[usize::from(v)];
                                [a[0] + p[0] as f32 / 65536.0 / 8.0, a[1] + p[1] as f32 / 65536.0 / 8.0, a[2] + p[2] as f32 / 65536.0 / 8.0]
                            });
                            println!("  level01 fan: segment {} near ({:.0}, {:.0}, {:.0})", level.segments.iter().position(|x| core::ptr::eq(x, seg)).unwrap(), c[0], c[1], c[2]);
                        }
                    }
                }
            }
        }
        let total: usize = per.values().sum();
        let gd = ascent_formats::gamedata::GameData::parse(bytes, level.gamedata_range.clone()).ok();
        let maps = gd.as_ref().map_or(0, |g| g.objects.iter().filter(|o| o.kind == ascent_formats::gamedata::obj_type::POWERUP && o.id == 9).count());
        println!("{n:14} {total:3} humming sides {per:?}; {maps} full-map powerups");
    }
}
