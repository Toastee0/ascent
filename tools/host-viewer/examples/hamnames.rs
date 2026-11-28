use ascent_formats::{ham::Ham, pig::Pig};
fn main() {
    let pig_bytes = std::fs::read("gamedata/DESCENT.PIG").unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).unwrap();
    for (i, t) in ham.tmap_info.iter().enumerate() {
        let b = ham.textures[i];
        let n = b
            .checked_sub(1)
            .and_then(|b| pig.bitmaps.get(b as usize))
            .map(|b| (b.name().to_string(), b.frame));
        println!("{i} {} eclip={} {:?}", t.filename(), t.eclip, n);
    }
}
