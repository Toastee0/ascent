//! `--hud`: composites `ascent_render::hud` over a rendered view and writes PNGs, in
//! both cockpit modes and in both 16-bit layouts, and times the HUD per frame.

use std::time::Instant;

use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_render::hud::{draw_hud, CockpitMode, Fb16, HudAssets, HudRenderer, HudTables, HudText, HudView, PixelFormat, KEY_BLUE, KEY_GOLD};

use crate::png;

/// A plausible mid-level HUD state.
pub fn sample_view(mode: CockpitMode) -> HudView {
    let mut v = HudView {
        mode,
        shields: 87,
        energy: 64,
        score: 12_345,
        lives: 3,
        score_added: 500,
        score_added_fade: 24,
        keys: KEY_BLUE | KEY_GOLD,
        primary: 0,
        laser_level: 1,
        quad_lasers: true,
        vulcan_ammo: 1_250,
        secondary: 1,
        secondary_ammo: [4, 6, 0, 2, 0],
        primary_ready: true,
        secondary_ready: true,
        missile_gun: 0,
        homing_lock: true,
        time_ms: 0x4000 * 1000 / 65536, // the blink "on" phase
        ..Default::default()
    };
    v.messages[0] = HudText::new("Blue Key!");
    v.messages[1] = HudText::new("Homing Missile x 2!");
    v
}

fn to_16(px: &[u8], pal: &Palette, f: PixelFormat) -> Vec<u16> {
    let lut: Vec<u16> = (0..=255u8).map(|i| f.pack(pal.rgb8(i))).collect();
    px.iter().map(|&i| lut[usize::from(i)]).collect()
}

/// `full`: the view rendered at `w x h`; `top`: rendered at `w x (2h/3)` (the cockpit
/// window). Writes `<prefix>-hud-full.png`, `<prefix>-hud-cockpit.png` (555) and
/// `<prefix>-hud-cockpit565.png`.
#[allow(clippy::too_many_arguments)]
pub fn write(prefix: &str, hog: &Hog, pig: &Pig, ham: Option<&Ham>, pal: &Palette, w: usize, h: usize, full: &[u8], top: &[u8]) {
    // Registered: the HAM's gauge tables; shareware: the same from bitmaps.tbl.
    let tables = match ham {
        Some(h) => HudTables::registered(h),
        None => HudTables::shareware(hog.get("bitmaps.bin").expect("bitmaps.bin in the shareware HOG"), pig),
    };
    for (fmt, tag) in [(PixelFormat::RGB555, ""), (PixelFormat::RGB565, "565")] {
        let t0 = Instant::now();
        let assets = HudAssets::load_tables(hog, pig, &tables, pal, w, h, fmt).expect("HUD assets");
        println!("  HUD assets {tag}: {:.1} ms, cockpit {} opaque px", t0.elapsed().as_secs_f64() * 1e3, assets.cockpit_pixels());
        for mode in [CockpitMode::FullScreen, CockpitMode::Cockpit] {
            if tag == "565" && mode == CockpitMode::FullScreen {
                continue;
            }
            let base: Vec<u16> = match mode {
                CockpitMode::FullScreen => to_16(full, pal, fmt),
                CockpitMode::Cockpit => {
                    let mut b = to_16(top, pal, fmt);
                    b.resize(w * h, 0);
                    b
                }
            };
            let view = sample_view(mode);
            let mut px = base.clone();
            let n = draw_hud(&mut Fb16::new(&mut px, w, h, w, fmt), &assets, &view);
            let name = match mode {
                CockpitMode::FullScreen => "full",
                CockpitMode::Cockpit => "cockpit",
            };
            let path = format!("{prefix}-hud-{name}{tag}.png");
            let rgb: Vec<[u8; 3]> = px.iter().map(|&p| fmt.unpack(p)).collect();
            std::fs::write(&path, png::rgb(w as u32, h as u32, &rgb)).expect("write PNG");

            // Timing: stateless full redraw, then the cached renderer (3D pass owning
            // rows above 2h/3, energy changing every frame).
            let iters = 2000;
            let mut fbpx = base.clone();
            let t = Instant::now();
            for _ in 0..iters {
                draw_hud(&mut Fb16::new(&mut fbpx, w, h, w, fmt), &assets, &view);
            }
            let full_us = t.elapsed().as_secs_f64() * 1e6 / f64::from(iters);
            let mut r = HudRenderer::new(2, Some(h * 2 / 3));
            let (mut pix, mut v2) = (0usize, view);
            let t = Instant::now();
            for i in 0..iters {
                v2.energy = 64 - (i / 30) % 20;
                v2.time_ms = i as u32 * 33;
                r.draw(&mut Fb16::new(&mut fbpx, w, h, w, fmt), &assets, &v2);
                pix += r.stats.pixels;
            }
            let cached_us = t.elapsed().as_secs_f64() * 1e6 / f64::from(iters);
            println!(
                "  wrote {path}: {n} px; host {full_us:.1} us/frame full redraw; cached {cached_us:.1} us/frame, {} px/frame",
                pix / iters as usize
            );
            if mode == CockpitMode::Cockpit {
                // Cockpit drawn by the 3D pass instead: gauges + text only, every frame.
                let mut r = HudRenderer::new(2, None);
                r.software_cockpit = false;
                let t = Instant::now();
                for _ in 0..iters {
                    r.draw(&mut Fb16::new(&mut fbpx, w, h, w, fmt), &assets, &view);
                }
                let us = t.elapsed().as_secs_f64() * 1e6 / f64::from(iters);
                println!("  gauges only (cockpit in 3D pass): {us:.1} us/frame, {} px/frame", r.stats.pixels);
            }
        }
    }
}
