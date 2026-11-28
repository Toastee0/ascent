//! Where do fan overlays (tmap2 = fan01, tmap 329) sit in level 1, and what's behind them?
use ascent_formats::{hog::Hog, level::Level};
fn main() {
    let hog_bytes = std::fs::read("gamedata/DESCENT.HOG").unwrap();
    let hog = Hog::parse(&hog_bytes).unwrap();
    let lvl = Level::parse(hog.get("level01.rdl").unwrap()).unwrap();
    for (si, s) in lvl.segments.iter().enumerate() {
        for side in 0..6 {
            let sd = &s.sides[side];
            if sd.tmap2 & 0x3FFF == 329 {
                println!("seg {si} side {side}: base tmap {} wall {:?} child {:?}", sd.tmap, sd.wall, s.children[side]);
                if let Some(c) = s.children[side].filter(|&c| c >= 0) {
                    let cs = &lvl.segments[c as usize];
                    let t: Vec<_> = (0..6).filter(|&k| cs.side_is_rendered(k)).map(|k| cs.sides[k].tmap).collect();
                    println!("   behind: seg {c} textures {t:?}");
                }
            }
        }
    }
}
