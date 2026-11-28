//! The HUD against the real data: assets load, both modes draw, and the cached
//! `HudRenderer` (flip chain, 3D pass owning the top 2/3) presents exactly what a full
//! redraw would. Skipped with a note when `gamedata/` is absent.

use std::path::Path;

use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::palette::Palette;
use ascent_formats::pig::Pig;
use ascent_render::hud::{draw_hud, CockpitMode, Fb16, HudAssets, HudRenderer, HudText, HudView, PixelFormat, KEY_RED};

const W: usize = 640;
const H: usize = 480;

fn data() -> Option<(Vec<u8>, Vec<u8>)> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
    let r = std::fs::read(d.join("DESCENT.HOG")).ok().zip(std::fs::read(d.join("DESCENT.PIG")).ok());
    if r.is_none() {
        eprintln!("gamedata/: no registered data, skipping");
    }
    r
}

fn assets(fmt: PixelFormat) -> Option<HudAssets> {
    let (hog, pig) = data()?;
    let hog = Hog::parse(&hog).unwrap();
    let pig_p = Pig::parse(&pig).unwrap();
    let ham = Ham::parse(&pig[pig_p.ham_range.clone()]).unwrap();
    let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
    Some(HudAssets::load(&hog, &pig_p, &ham, &pal, W, H, fmt).expect("HUD assets"))
}

/// The shareware set: the same HUD from bitmaps.tbl's tables.
#[test]
fn shareware_hud_loads_and_draws_both_modes() {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/shareware/rpm/usr/share/d1x/d1shar");
    let Some((hog, pig)) = std::fs::read(d.join("descent.hog")).ok().zip(std::fs::read(d.join("descent.pig")).ok()) else {
        eprintln!("no shareware data, skipping");
        return;
    };
    let hog = Hog::parse(&hog).unwrap();
    let pig = Pig::parse(&pig).unwrap();
    assert!(pig.is_shareware());
    let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
    let a = HudAssets::load_shareware(&hog, &pig, hog.get("bitmaps.bin").unwrap(), &pal, W, H, PixelFormat::RGB555).expect("shareware HUD assets");
    assert!(a.cockpit_pixels() > W * H / 4);
    let mut px = vec![0u16; W * H];
    let n = draw_hud(&mut Fb16::new(&mut px, W, H, W, PixelFormat::RGB555), &a, &view(1, CockpitMode::FullScreen));
    assert!(n > 1000 && n < 20_000, "{n} pixels");
    // Every primary/secondary weapon, including those without a shareware picture.
    for i in 0..5u32 {
        let mut v = view(i, CockpitMode::Cockpit);
        v.primary = i as u8;
        v.secondary = i as u8;
        let n = draw_hud(&mut Fb16::new(&mut px, W, H, W, PixelFormat::RGB555), &a, &v);
        assert!(n > a.cockpit_pixels(), "weapon {i}: {n} pixels");
    }
}

#[allow(dead_code)]
fn registered_assets_via_tables(fmt: PixelFormat) -> Option<HudAssets> {
    let (hog, pig) = data()?;
    let hog = Hog::parse(&hog).unwrap();
    let pig_p = Pig::parse(&pig).unwrap();
    let ham = Ham::parse(&pig[pig_p.ham_range.clone()]).unwrap();
    let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
    Some(HudAssets::load(&hog, &pig_p, &ham, &pal, W, H, fmt).expect("HUD assets"))
}

fn view(i: u32, mode: CockpitMode) -> HudView {
    let mut v = HudView {
        mode,
        shields: 100 - (i as i32 * 7) % 100,
        energy: 100 - (i as i32 * 3) % 101,
        score: i as i32 * 125,
        lives: 3,
        keys: (i / 4) as u8 & 7,
        primary: (i / 9 % 5) as u8,
        laser_level: (i / 5 % 4) as u8,
        quad_lasers: i % 7 == 0,
        vulcan_ammo: 900 - i as u16,
        secondary: (i / 6 % 5) as u8,
        secondary_ammo: [(i % 5) as u8, 3, 0, 2, 1],
        primary_ready: i % 3 != 0,
        secondary_ready: true,
        missile_gun: (i % 2) as u8,
        homing_lock: i % 11 < 4,
        invulnerable: i % 13 == 5,
        time_ms: i * 70,
        ..Default::default()
    };
    v.messages[0] = HudText::new("Red Key!");
    v
}

#[test]
fn fullscreen_hud_draws_text_and_reticle() {
    for fmt in [PixelFormat::RGB555, PixelFormat::RGB565] {
        let Some(a) = assets(fmt) else { return };
        let mut px = vec![0u16; W * H];
        let mut v = view(1, CockpitMode::FullScreen);
        v.keys = KEY_RED;
        let n = draw_hud(&mut Fb16::new(&mut px, W, H, W, fmt), &a, &v);
        assert!(n > 1000 && n < 20_000, "{n} pixels");
        let lit = |x0: usize, y0: usize, x1: usize, y1: usize| (y0..y1).any(|y| (x0..x1).any(|x| px[y * W + x] != 0));
        assert!(lit(0, H - 30, 200, H), "shield/energy text bottom left");
        assert!(lit(W - 200, H - 30, W, H), "weapons bottom right");
        assert!(lit(W - 200, 0, W, 16), "score top right");
        assert!(lit(W / 2 - 40, H / 2 - 20, W / 2 + 40, H / 2 + 30), "reticle");
        assert!(!lit(200, 100, 280, 200), "nothing elsewhere");
        // The score is green.
        let (x, y) = (W - 200..W).flat_map(|x| (0..16).map(move |y| (x, y))).find(|&(x, y)| px[y * W + x] != 0).unwrap();
        let [r, g, b] = fmt.unpack(px[y * W + x]);
        assert!(g > 150 && r < 60 && b < 60, "score colour {r},{g},{b}");
    }
}

/// The 8-bit indexed HUD shows exactly what the 16-bit one does, seen through the palette.
#[test]
fn indexed_hud_matches_16_bit_through_the_palette() {
    let Some((hog, pig)) = data() else { return };
    let hog = Hog::parse(&hog).unwrap();
    let pig_p = Pig::parse(&pig).unwrap();
    let ham = Ham::parse(&pig[pig_p.ham_range.clone()]).unwrap();
    let pal = Palette::parse(hog.get("palette.256").unwrap()).unwrap();
    let fmt = PixelFormat::RGB565;
    let a16 = HudAssets::load(&hog, &pig_p, &ham, &pal, W, H, fmt).unwrap();
    let a8 = HudAssets::load(&hog, &pig_p, &ham, &pal, W, H, PixelFormat::INDEXED8).unwrap();
    for i in [0, 1, 7, 13, 30] {
        for mode in [CockpitMode::FullScreen, CockpitMode::Cockpit] {
            let v = view(i, mode);
            let mut px16 = vec![fmt.pack(pal.rgb8(0)); W * H];
            let mut px8 = vec![0u8; W * H];
            let n16 = draw_hud(&mut Fb16::new(&mut px16, W, H, W, fmt), &a16, &v);
            let n8 = draw_hud(&mut Fb16::new8(&mut px8, W, H, W), &a8, &v);
            assert_eq!(n16, n8, "view {i} {mode:?}: pixels written");
            let seen: Vec<u16> = px8.iter().map(|&c| fmt.pack(pal.rgb8(c))).collect();
            assert!(seen == px16, "view {i} {mode:?}: 8-bit HUD differs from 16-bit");
        }
    }
}

/// The cockpit layer is exactly what the cockpit sprite paints, and its runs are the
/// pixels it leaves alone.
#[test]
fn cockpit_layer_matches_the_drawn_cockpit() {
    let Some(a) = assets(PixelFormat::RGB555) else { return };
    let rows = a.view_height(CockpitMode::Cockpit);
    let layer = a.cockpit_layer(rows);
    let mut px = vec![0x7FFFu16; W * H];
    draw_hud(&mut Fb16::new(&mut px, W, H, W, PixelFormat::RGB555), &a, &HudView { mode: CockpitMode::Cockpit, hide_reticle: true, ..Default::default() });
    // Below the top band (score, messages), every view-row pixel the cockpit leaves white
    // is transparent in the layer and every one it paints is opaque.
    for y in 40..rows {
        for x in 0..W {
            assert_eq!(px[y * W + x] == 0x7FFF, layer[y * W + x] == 255, "pixel ({x}, {y})");
        }
    }
    let (start, runs) = ascent_render::hud::transparent_runs(&layer, W);
    assert_eq!(start.len(), rows + 1);
    let shown: usize = runs.iter().map(|&(a, b)| usize::from(b - a)).sum();
    assert_eq!(shown, layer.iter().filter(|&&c| c == 255).count());
}

#[test]
fn cockpit_covers_lower_screen_and_keeps_window() {
    let Some(a) = assets(PixelFormat::RGB555) else { return };
    let mut px = vec![0x7FFFu16; W * H]; // white "3D view"
    draw_hud(&mut Fb16::new(&mut px, W, H, W, PixelFormat::RGB555), &a, &view(3, CockpitMode::Cockpit));
    let white = |y0: usize, y1: usize| (y0..y1).flat_map(|y| px[y * W..(y + 1) * W].iter()).filter(|&&p| p == 0x7FFF).count();
    assert_eq!(white(H * 2 / 3 + 8, H), 0, "cockpit opaque below the 3D window");
    assert!(white(40, 200) > W * 100, "window stays transparent");
    let (cockpit_px, window) = (a.cockpit_pixels(), a.cockpit_indexed());
    assert_eq!((window.1, window.2), (320, 200));
    assert!(cockpit_px > W * H / 4 && cockpit_px < W * H / 2, "{cockpit_px}");
}

/// The software renderer's masked view: the "3D pass" writes only the cockpit layer's
/// transparent pixels (every frame, both buffers), and the renderer, told so, leaves the
/// cockpit frame alone; what it presents must still equal a full redraw every frame.
#[test]
fn masked_view_renderer_matches_full_redraw() {
    let fmt = PixelFormat::RGB565;
    let Some(a) = assets(fmt) else { return };
    let view_h = a.view_height(CockpitMode::Cockpit);
    let layer = a.cockpit_layer(view_h);
    let mut r = HudRenderer::new(2, Some(view_h + 1));
    r.view_masked = true;
    let mut bufs = [vec![0x1234u16; W * H], vec![0x4321u16; W * H]];
    let mut steady = 0;
    for i in 0..40u32 {
        // The last frames hold still: the steady state.
        let mut v = view(i.min(35), CockpitMode::Cockpit);
        if i % 7 == 3 {
            v.messages[0] = HudText::new("A much longer message to wipe later");
        }
        let scene = |x: usize, y: usize| ((x * 7 + y * 37) as u16) ^ i as u16;
        let b = &mut bufs[(i % 2) as usize];
        for y in 0..view_h {
            for x in 0..W {
                if layer[y * W + x] == 255 {
                    b[y * W + x] = scene(x, y);
                }
            }
        }
        r.draw(&mut Fb16::new(b, W, H, W, fmt), &a, &v);
        if i >= 38 {
            steady = steady.max(r.stats.pixels);
        }
        let mut want: Vec<u16> = (0..H * W).map(|k| if k / W < view_h { scene(k % W, k / W) } else { 0 }).collect();
        draw_hud(&mut Fb16::new(&mut want, W, H, W, fmt), &a, &v);
        for y in 0..H {
            let diff: Vec<usize> = (0..W).filter(|&x| b[y * W + x] != want[y * W + x]).collect();
            assert!(diff.is_empty(), "frame {i} row {y}: {} pixels differ, x {:?}..{:?}", diff.len(), diff.first(), diff.last());
        }
    }
    assert!(steady < a.cockpit_pixels_above(view_h + 1) / 2, "masked steady state writes {steady} px");
}

/// Two-buffer flip chain, as /play drives it: in cockpit mode the "3D pass" repaints
/// rows `0..view_height` (one less than the preserved row, the slack play.rs leaves);
/// a lost surface fills a whole buffer with garbage and is followed by `invalidate()`.
/// Whatever the cached renderer presents must equal a full redraw, every frame.
#[test]
fn cached_renderer_matches_full_redraw() {
    for fmt in [PixelFormat::RGB555, PixelFormat::RGB565] {
        let Some(a) = assets(fmt) else { return };
        let view_h = a.view_height(CockpitMode::Cockpit);
        assert_eq!(view_h, H * 2 / 3);
        let keep = view_h + 1;
        let mut r = HudRenderer::new(2, Some(keep));
        let mut bufs = [vec![0x1234u16; W * H], vec![0x4321u16; W * H]];
        let mut total = 0;
        for i in 0..60u32 {
            let mode = if (10..14).contains(&i) { CockpitMode::FullScreen } else { CockpitMode::Cockpit };
            let v = view(i, mode);
            let b = &mut bufs[(i % 2) as usize];
            let scene = |y: usize| (y as u16).wrapping_mul(37) ^ i as u16;
            if i == 30 {
                b.fill(0xFFFF);
                r.invalidate();
            }
            let limit = if mode == CockpitMode::FullScreen { H } else { view_h };
            for y in 0..limit {
                b[y * W..(y + 1) * W].fill(scene(y));
            }
            r.draw(&mut Fb16::new(b, W, H, W, fmt), &a, &v);
            total += r.stats.pixels;
            let mut want: Vec<u16> = (0..H).flat_map(|y| std::iter::repeat_n(scene(y), W)).collect();
            draw_hud(&mut Fb16::new(&mut want, W, H, W, fmt), &a, &v);
            for y in 0..H {
                let diff: Vec<usize> = (0..W).filter(|&x| b[y * W + x] != want[y * W + x]).collect();
                assert!(diff.is_empty(), "frame {i} ({v:?}) row {y}: {} pixels differ, x {:?}..{:?}", diff.len(), diff.first(), diff.last());
            }
        }
        let _ = total;
        // Steady state (nothing changes, both buffers primed): only the cockpit's window
        // frame above the preserved row, the straddling rows of the energy bars and the
        // numerical display, and the text/reticle are written; no gauge is redrawn whole.
        let v = view(59, CockpitMode::Cockpit);
        for i in 0..4 {
            r.draw(&mut Fb16::new(&mut bufs[i % 2], W, H, W, fmt), &a, &v);
        }
        let frame_px = a.cockpit_pixels_above(keep);
        assert!(frame_px > 30_000 && frame_px < 60_000, "window frame {frame_px} px");
        assert!(r.stats.pixels < frame_px + 12_000, "{} vs frame {}", r.stats.pixels, frame_px);
        assert_eq!(r.stats.items_redrawn, 0);
        // And it still presents the full redraw.
        let b = &mut bufs[1];
        let mut want = b.clone();
        draw_hud(&mut Fb16::new(&mut want, W, H, W, fmt), &a, &v);
        assert_eq!(*b, want);
    }
}

/// The HUD composed into a buffer only it draws to (`hudtiles.rs`: textures over the 3D
/// pass): with `clear`, the cached cockpit renderer leaves exactly what a full redraw
/// into a cleared buffer would, and the clear colour is never a HUD pixel.
#[test]
fn cleared_buffer_renderer_matches_full_redraw() {
    for fmt in [PixelFormat::RGB555, PixelFormat::RGB565] {
        let Some(a) = assets(fmt) else { return };
        let spare = a.spare_color(&[fmt.pack([255, 255, 255]), 0], fmt.pack([8, 0, 8]));
        let mut r = HudRenderer::new(1, Some(0));
        r.view_masked = true;
        r.clear = Some(spare);
        let mut b = vec![0x1234u16; W * H];
        for i in 0..40u32 {
            let mut v = view(i, CockpitMode::Cockpit);
            if i % 7 == 3 {
                v.messages[0] = HudText::new("A much longer message to wipe later");
            }
            r.draw(&mut Fb16::new(&mut b, W, H, W, fmt), &a, &v);
            let mut want = vec![spare; W * H];
            draw_hud(&mut Fb16::new(&mut want, W, H, W, fmt), &a, &v);
            assert!(b == want, "{fmt:?} frame {i}: {} pixels differ", b.iter().zip(&want).filter(|(x, y)| x != y).count());
            // Full-screen mode draws over a cleared buffer: the spare colour stays only
            // where nothing was drawn.
            let mut full = vec![spare; W * H];
            let n = draw_hud(&mut Fb16::new(&mut full, W, H, W, fmt), &a, &view(i, CockpitMode::FullScreen));
            assert_eq!(full.iter().filter(|&&p| p != spare).count(), n, "{fmt:?} frame {i}: a HUD pixel has the spare colour");
        }
    }
}
