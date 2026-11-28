//! Briefing pages rendered by `ascent_render::briefing` from a data set's
//! `briefing.txb`, fully typed, one PNG per page: `<out>/briefing-NN.png`, plus a
//! contact sheet `<out>/briefing-sheet.png` (half size, 4 across).
//!
//! `cargo run --release -p host-viewer --example briefing -- DATA_DIR [--level N]... [--out DIR] [--8bit]`
//! (default levels 0 and 1: the story and level 1, as a new game shows them). `--8bit`
//! draws palette indices, shown through each screen's palette (the software renderer's
//! 8-bit screen).
#[allow(dead_code)]
#[path = "../src/png.rs"]
mod png;

use ascent_formats::fnt::Font;
use ascent_formats::hog::Hog;
use ascent_formats::{bbm, pcx, txb};
use ascent_render::briefing::Briefing;
use ascent_render::hud::{Fb16, PixelFormat};

const W: usize = 640;
const H: usize = 480;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("DATA_DIR"));
    let (mut levels, mut out, mut indexed) = (Vec::new(), String::from("target/briefing"), false);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--level" => levels.push(args.next().and_then(|v| v.parse::<i8>().ok()).expect("--level N")),
            "--out" => out = args.next().expect("--out DIR"),
            "--8bit" => indexed = true,
            o => panic!("unknown option {o}"),
        }
    }
    if levels.is_empty() {
        levels = vec![0, 1];
    }
    std::fs::create_dir_all(&out).unwrap();
    let hog_bytes = std::fs::read(dir.join("DESCENT.HOG")).or_else(|_| std::fs::read(dir.join("descent.hog"))).expect("DESCENT.HOG");
    let hog = Hog::parse(&hog_bytes).unwrap();
    let shareware = hog.get("endreg.txb").is_none();
    let table = if shareware { txb::SHAREWARE_SCREENS } else { txb::REGISTERED_SCREENS };
    let text = txb::decode_string(hog.get("briefing.txb").unwrap());
    let font = Font::parse(hog.get("font3-1.fnt").unwrap()).unwrap();
    let fmt = if indexed { PixelFormat::INDEXED8 } else { PixelFormat::RGB555 };
    let mut b = Briefing::new(table, &levels, &text, &font, W, H, fmt);
    println!("{} data, levels {levels:?}: {} pages", if shareware { "shareware" } else { "registered" }, b.pages.len());

    let mut px = vec![0u16; W * H];
    let mut px8 = vec![0u8; W * H];
    let mut sheet_pages = Vec::new();
    let mut n = 0;
    while !b.is_done() {
        let name = b.backdrop_name().unwrap();
        let img = pcx::parse(hog.get(name).unwrap()).unwrap();
        b.set_backdrop(name, &img, fmt);
        let page = b.current().unwrap().clone();
        if let Some(p) = &page.picture {
            let file = format!("{p}.bbm");
            match hog.get(&file).map(bbm::parse) {
                Some(Ok(img)) => b.set_picture(p, &img, fmt),
                _ => println!("  page {n}: picture {file} not found"),
            }
        }
        b.update(u32::MAX / 2); // fully typed
        let rgb: Vec<[u8; 3]> = if indexed {
            b.draw(&mut Fb16::new8(&mut px8, W, H, W), 0);
            px8.iter().map(|&i| b.palette()[usize::from(i)]).collect()
        } else {
            b.draw(&mut Fb16::new(&mut px, W, H, W, fmt), 0);
            px.iter().map(|&p| fmt.unpack(p)).collect()
        };
        let path = format!("{out}/briefing-{n:02}.png");
        std::fs::write(&path, png::rgb(W as u32, H as u32, &rgb)).unwrap();
        println!(
            "  page {n:2}: {name:12} {:4} chars{}{}{}",
            page.chars.len(),
            page.picture.as_deref().map(|p| format!(", picture {p}")).unwrap_or_default(),
            page.robot.map(|r| format!(", robot {r}")).unwrap_or_default(),
            page.animation.as_ref().map(|(a, l)| format!(", animation {a}{}", if *l { " (loop)" } else { "" })).unwrap_or_default(),
        );
        sheet_pages.push(rgb);
        n += 1;
        b.press(); // already typed: next page
    }

    // Contact sheet: half size, 4 across.
    let (tw, th, cols) = (W / 2, H / 2, 4);
    let rows = sheet_pages.len().div_ceil(cols);
    let mut sheet = vec![[0u8; 3]; tw * cols * th * rows];
    for (i, p) in sheet_pages.iter().enumerate() {
        let (ox, oy) = ((i % cols) * tw, (i / cols) * th);
        for y in 0..th {
            for x in 0..tw {
                sheet[(oy + y) * tw * cols + ox + x] = p[(y * 2) * W + x * 2];
            }
        }
    }
    let path = format!("{out}/briefing-sheet.png");
    std::fs::write(&path, png::rgb((tw * cols) as u32, (th * rows) as u32, &sheet)).unwrap();
    println!("wrote {n} pages and {path}");
}
