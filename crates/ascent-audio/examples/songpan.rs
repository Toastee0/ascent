//! Pan (CC 10) and volume (CC 7) events in every HMP song of a HOG, per channel: what
//! a synth's stereo placement does with Descent's music.
//! `cargo run -p ascent-audio --example songpan -- [DATA_DIR]`
use ascent_formats::hog::Hog;

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "gamedata".into());
    let hog_bytes = std::fs::read(format!("{dir}/DESCENT.HOG")).expect("DESCENT.HOG");
    let hog = Hog::parse(&hog_bytes).unwrap();
    for e in hog.entries() {
        let name = e.name().to_string();
        if !name.to_ascii_lowercase().ends_with(".hmp") {
            continue;
        }
        let Ok(song) = ascent_audio::load_song(&hog, &name) else { continue };
        let mut pans: Vec<(u8, u8, u32)> = Vec::new();
        for ev in &song.events {
            if ev.status & 0xF0 == 0xB0 && ev.data1 == 10 {
                pans.push((ev.status & 0x0F, ev.data2, ev.tick));
            }
        }
        let summary: Vec<String> = pans.iter().map(|(c, v, t)| format!("ch{c}={v}@{t}")).collect();
        println!("{name:14} {} pan events: {}", pans.len(), summary.join(" "));
    }
}
