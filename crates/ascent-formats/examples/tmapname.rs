//! Print the TmapInfo names of the tmap numbers given on the command line.
use ascent_formats::{ham::Ham, pig::Pig};
fn main() {
    let pig_bytes = std::fs::read("gamedata/DESCENT.PIG").unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).unwrap();
    for a in std::env::args().skip(1) {
        let t: usize = a.parse().unwrap();
        let i = &ham.tmap_info[t];
        println!("tmap {t}: {} flags {:#x} lighting {:.2}", i.filename(), i.flags, i.lighting as f64 / 65536.0);
    }
}
