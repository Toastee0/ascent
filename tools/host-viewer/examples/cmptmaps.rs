//! Check the shareware texture numbering (bitmaps.bin) against the registered HAM:
//! every side of shareware level0N.sdl must name the same bitmap as the registered
//! level0N.rdl. `cargo run -p host-viewer --example cmptmaps -- REG_DIR SHARE_DIR`
use ascent_formats::{ham::Ham, hog::Hog, level::Level, pig::Pig, tbl};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let rh = std::fs::read(format!("{}/DESCENT.HOG", a[1])).unwrap();
    let rp = std::fs::read(format!("{}/DESCENT.PIG", a[1])).unwrap();
    let sh = std::fs::read(format!("{}/DESCENT.HOG", a[2])).unwrap();
    let sp = std::fs::read(format!("{}/DESCENT.PIG", a[2])).unwrap();
    let (rh, sh) = (Hog::parse(&rh).unwrap(), Hog::parse(&sh).unwrap());
    let (rpig, spig) = (Pig::parse(&rp).unwrap(), Pig::parse(&sp).unwrap());
    let ham = Ham::parse(&rp[rpig.ham_range.clone()]).unwrap();
    let stex = tbl::shareware_textures(sh.get("bitmaps.bin").unwrap(), &spig);
    println!(
        "shareware: {} tmaps ({} resolve), registered {}",
        stex.len(),
        stex.iter().filter(|&&b| b != 0).count(),
        ham.textures.len()
    );
    let name = |pig: &Pig, t: &[u16], n: u16| {
        t.get(n as usize)
            .and_then(|&b| b.checked_sub(1))
            .and_then(|b| pig.bitmaps.get(b as usize))
            .map(|b| (b.name().to_ascii_lowercase(), b.frame))
    };
    for n in 1..=7 {
        let l1 = Level::parse(rh.get(&format!("level0{n}.rdl")).unwrap()).unwrap();
        let l2 = Level::parse(sh.get(&format!("level0{n}.sdl")).unwrap()).unwrap();
        let (mut same, mut diff, mut missing) = (0, 0, 0);
        for (s1, s2) in l1.segments.iter().zip(&l2.segments) {
            for (x, y) in s1.sides.iter().zip(&s2.sides) {
                for (t1, t2) in [(x.tmap, y.tmap), (x.tmap2 & 0x3fff, y.tmap2 & 0x3fff)] {
                    if t1 == 0 && t2 == 0 {
                        continue;
                    }
                    let (a, b) = (name(&rpig, &ham.textures, t1), name(&spig, &stex, t2));
                    if b.is_none() {
                        missing += 1
                    } else if a == b {
                        same += 1
                    } else {
                        diff += 1;
                        if diff <= 3 {
                            println!("  level {n}: reg {t1} {a:?} vs share {t2} {b:?}");
                        }
                    }
                }
            }
        }
        println!("level {n}: {same} same, {diff} different, {missing} unresolved");
    }
}
