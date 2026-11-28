//! Dump the HAM object tables: `cargo run -p ascent-formats --example hamobjs -- gamedata`
use ascent_formats::{ham::Ham, pig::Pig};

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "gamedata".into());
    let pig_bytes = std::fs::read(format!("{dir}/DESCENT.PIG")).expect("read DESCENT.PIG");
    let pig = Pig::parse(&pig_bytes).expect("parse PIG");
    let ham = Ham::parse(&pig_bytes[pig.ham_range.clone()]).expect("parse HAM");
    let name = |g: u16| {
        g.checked_sub(1)
            .and_then(|i| pig.bitmaps.get(usize::from(i)))
            .map(|b| match b.frame {
                Some(f) => format!("{}#{f}", b.name()),
                None => b.name().to_string(),
            })
            .unwrap_or_else(|| format!("<{g}>"))
    };
    println!("{} vclips, {} robots, {} powerups, {} models", ham.vclips.len(), ham.robots.len(), ham.powerups.len(), ham.models.len());
    for (i, r) in ham.robots.iter().enumerate() {
        let tex: Vec<String> = ham.model_textures(r.model_num as usize).into_iter().map(name).collect();
        println!("robot {i}: model {} guns {} tex {:?}", r.model_num, r.n_guns, tex);
    }
    for (i, p) in ham.powerups.iter().enumerate() {
        println!("powerup {i}: vclip {} size {:.2} first frame {:?}", p.vclip_num, p.size as f32 / 65536.0,
            ham.vclip_first_frame(p.vclip_num as usize).map(name));
    }
    for (i, m) in ham.models.iter().enumerate() {
        println!("model {i}: {} submodels, {} bytes, rad {:.2}, tex {}+{}, simpler {}", m.n_models, m.data.len(), m.rad as f32 / 65536.0, m.first_texture, m.n_textures, m.simpler_model);
    }
    println!("obj types {:?}", ham.obj_types);
    println!("reactor model {:?}, exit {} / {}, player {}", ham.reactor_model(), ham.exit_model, ham.destroyed_exit_model, ham.player_model);
}
