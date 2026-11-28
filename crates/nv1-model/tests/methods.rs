//! End-to-end method tests: objects bound through RAMHT, methods written to USER space,
//! pixels checked in VRAM. Images go to target/nv1-test-output/.

mod common;

use common::*;
use nv1_model::regs::*;

const H_RECT: u32 = 0x1000_0001;
const H_IFC: u32 = 0x1000_0002;
const H_BTM: u32 = 0x1000_0003;
const H_QTM: u32 = 0x1000_0004;
const H_QTMB: u32 = 0x1000_0005;
const H_BTMB: u32 = 0x1000_0006;

const X1R5G5B5_P2: u32 = 0x0100_0000;
const A1R5G5B5_P2: u32 = 0x0110_0000;
const Y8_P4: u32 = 0x0101_0000;
const X17R5G5B5: u32 = 0;

fn rig() -> Rig {
    let mut r = Rig::new();
    r.add_object(H_RECT, 0x40 + CLASS_RECT as u32, 0x17);
    r.add_object(H_IFC, 0x40 + CLASS_IFC as u32, 0x17);
    r.add_object(H_BTM, 0x40 + CLASS_BTM as u32, 0x17);
    r.add_object(H_QTM, 0x40 + CLASS_QTM as u32, 0x17);
    // Beta classes wired through a blend as the 2.30 D3D HAL does: patch config 0x1B
    // (I0 = pattern, I1 = texture; grValidateBlend_).
    r.add_object(H_QTMB, 0x40 + CLASS_QTMB as u32, 0x1B | CTX_BETA_MAXIMUM);
    r.add_object(H_BTMB, 0x40 + CLASS_BTMB as u32, 0x1B | CTX_BETA_MAXIMUM);
    r
}

fn p12_4(x: f64, y: f64) -> u32 {
    let xi = (x * 16.0).round() as i32 as u16 as u32;
    let yi = (y * 16.0).round() as i32 as u16 as u32;
    yi << 16 | xi
}

/// 16 distinct colours for a 4x4 texture, texel (i, j) = 4j + i.
fn distinct(k: usize) -> u16 {
    let r = (k as u16 * 2) & 0x1F;
    let g = (31 - k as u16 * 2) & 0x1F;
    let b = if k % 2 == 0 { 0x1F } else { 0x08 };
    r << 10 | g << 5 | b
}

/// Stream 16-bit texels two per dword, first texel in the low half, all into Color[0].
fn send_texels_555(r: &mut Rig, sub: u32, texels: &[u16]) {
    for pair in texels.chunks(2) {
        let lo = pair[0] as u32;
        let hi = *pair.get(1).unwrap_or(&0) as u32;
        r.m(sub, 0x400, hi << 16 | lo);
    }
}

#[test]
fn free_count_and_object_binding() {
    let mut r = rig();
    assert_eq!(r.free(0), 124, "idle FIFO reports NV_GUARANTEED_FIFO_SIZE");
    assert_eq!(r.free(0) & 0x7F, 124, "NVLIB masks the free count with 0x7F");
    r.m(0, 0, H_RECT);
    assert_eq!(r.nv.stats.binds, 1);
    assert_eq!((r.r(PFIFO_CACHE1_CTX_0) >> 16) & 0x7F, 0x4C, "CACHE1_CTX(0) holds the rect device");
    assert_eq!(r.r(PFIFO_INTR_0), 0);
}

#[test]
fn unknown_handle_stalls_until_software_services_it() {
    let mut r = rig();
    r.m(1, 0, 0xCAFE_0001); // not in RAMHT
    assert_eq!(r.r(PFIFO_INTR_0) & 1, 1, "CACHE_ERROR");
    assert_ne!(r.r(PMC_INTR_0) & UNIT_PFIFO, 0);
    // The entry is still queued where the RM looks for it.
    let get = r.r(PFIFO_CACHE1_GET);
    assert_eq!(r.r(PFIFO_CACHE1_METHOD_0 + get * 2) , 1 << 13);
    assert_eq!(r.r(PFIFO_CACHE1_METHOD_0 + get * 2 + 4), 0xCAFE_0001);
    // More writes queue up behind it, and the free count drops.
    r.m(1, 0x304, 0x1234);
    assert_eq!(r.free(1), 124 - 8);
    // Service like NVRM's fifoService_: bind the subchannel as a software object (ctx 0),
    // skip the entry, ack the interrupt. The next entry is for that software object, so it
    // raises CACHE_ERROR again.
    r.w(PFIFO_CACHE1_CTX_0 + 16, 0);
    r.w(PFIFO_CACHE1_PULL1, 1 | 0x110);
    let next = ((nv1_model::fifo::ungray(get >> 2) + 1) & 31) as u32;
    r.w(PFIFO_CACHE1_GET, nv1_model::fifo::gray(next) << 2);
    r.w(PFIFO_INTR_0, 1);
    assert_eq!(r.r(PFIFO_INTR_0) & 1, 1, "software-object method traps too");
    assert_eq!(r.nv.stats.cache_errors, 2);
}

#[test]
fn solid_rectangle() {
    let mut r = rig();
    r.m(0, 0, H_RECT);
    r.m(0, 0x300, X17R5G5B5);
    r.m(0, 0x304, 0x7C00); // red
    r.m(0, 0x400, 20 << 16 | 10); // y=20, x=10
    r.m(0, 0x404, 40 << 16 | 30); // h=40, w=30
    r.m(0, 0x304, 0x001F); // blue, second rectangle via Rectangle[1]
    r.m(0, 0x408, (-5i16 as u16 as u32) << 16 | 600);
    r.m(0, 0x40C, 20 << 16 | 100); // clipped at the right and top edges
    assert_eq!(r.px(10, 20), 0x7C00);
    assert_eq!(r.px(39, 59), 0x7C00);
    assert_eq!(r.px(40, 59), 0);
    assert_eq!(r.px(39, 60), 0);
    assert_eq!(r.px(9, 20), 0);
    assert_eq!(r.px(639, 0), 0x001F);
    assert_eq!(r.px(639, 14), 0x001F);
    assert_eq!(r.px(639, 15), 0);
    assert_eq!(r.nv.pgraph.primitives, 2);
    r.save("rect", 0, 0, 64, 64);
}

#[test]
fn image_from_cpu() {
    let mut r = rig();
    r.m(2, 0, H_IFC);
    r.m(2, 0x300, X1R5G5B5_P2);
    r.m(2, 0x304, 5 << 16 | 7); // point (7, 5)
    r.m(2, 0x308, 2 << 16 | 3); // draw 3x2
    r.m(2, 0x30C, 2 << 16 | 4); // 4x2 supplied (row padded to whole dwords)
    let px: [u16; 8] = [0x7C00, 0x03E0, 0x001F, 0x7FFF, 0x0421, 0x0842, 0x1084, 0x2108];
    send_texels_555(&mut r, 2, &px);
    assert_eq!(r.px(7, 5), 0x7C00);
    assert_eq!(r.px(9, 5), 0x001F);
    assert_eq!(r.px(10, 5), 0, "column 3 cropped by Size");
    assert_eq!(r.px(7, 6), 0x0421);
    assert_eq!(r.px(9, 6), 0x1084);
    assert_eq!(r.nv.pgraph.primitives, 1);
}

/// Axis-aligned 4x4 texture on a 64x64 square: checks the strip direction and texel order.
#[test]
fn btm_texel_order_matches_control_points() {
    let mut r = rig();
    r.m(3, 0, H_BTM);
    r.m(3, 0x300, X1R5G5B5_P2);
    r.m(3, 0x304, 0x8888_0022);
    // BTM points: CP0 (0,0) top-left, CP1 (0,H) bottom-left, CP2 (W,0) top-right, CP3 bottom-right.
    for (k, (x, y)) in [(100.0, 100.0), (100.0, 164.0), (164.0, 100.0), (164.0, 164.0)].iter().enumerate() {
        r.m(3, 0x350 + 4 * k as u32, p12_4(*x, *y));
    }
    let tex: Vec<u16> = (0..16).map(distinct).collect();
    send_texels_555(&mut r, 3, &tex);
    for j in 0..4 {
        for i in 0..4 {
            assert_eq!(r.px(100 + 16 * i + 8, 100 + 16 * j + 8), distinct((4 * j + i) as usize), "texel ({i},{j})");
        }
    }
    // Every pixel of the square written exactly once (no gaps), nothing outside it.
    let mut n = 0;
    for y in 96..170 {
        for x in 96..170 {
            if r.px(x, y) != 0 {
                n += 1;
            }
        }
    }
    assert_eq!(n, 64 * 64);
    assert_eq!(r.nv.pgraph.primitives, 1);
    r.save("btm_order_4x4", 92, 92, 80, 80);
}

/// The 2.30 D3D HAL's sequence (nvdd32 FUN_baa1cc10): SubdivideIn 0x88880022 at +0x304, free
/// count polled at +0x10, nine 12.4 points at +0x350, beta pairs at +0x380, then 4x4 texels
/// two per dword into the +0x400 COLOR port.
#[test]
fn nvdd32_qtmb_sequence_decodes() {
    let mut r = rig();
    let sub = 4;
    r.m(sub, 0, H_QTMB);
    r.m(sub, 0x300, X1R5G5B5_P2);
    r.m(sub, 0x304, 0x8888_0022);
    let mut polls = 0;
    while r.free(sub) < 0x44 {
        polls += 1;
        assert!(polls < 10);
    }
    // A gently warped quad (perspective-like): 9 points, index = column*3 + row.
    let corner = [(200.0, 120.0), (190.0, 300.0), (420.0, 150.0), (430.0, 270.0)]; // TL, BL, TR, BR
    let lerp = |a: (f64, f64), b: (f64, f64), t: f64| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let mut pts = [(0.0, 0.0); 9];
    for c in 0..3 {
        for row in 0..3 {
            let s = c as f64 / 2.0;
            let t = row as f64 / 2.0;
            let top = lerp(corner[0], corner[2], s * s * 0.3 + s * 0.7);
            let bot = lerp(corner[1], corner[3], s * s * 0.3 + s * 0.7);
            pts[c * 3 + row] = lerp(top, bot, t);
        }
    }
    for (k, p) in pts.iter().enumerate() {
        r.m(sub, 0x350 + 4 * k as u32, p12_4(p.0, p.1));
    }
    // Betas as nvdd32 sends them for an unlit (DECAL) texture: 0x7FFF on every point, two per
    // dword, b8 alone in the last (captured from the 2.30 HAL under Win95).
    for j in 0..4 {
        r.m(sub, 0x380 + 4 * j, 0x7FFF_7FFF);
    }
    r.m(sub, 0x390, 0x0000_7FFF);
    let tex: Vec<u16> = (0..16).map(|k| if (k % 4 + k / 4) % 2 == 0 { 0x7FFF } else { 0x7C00 }).collect();
    send_texels_555(&mut r, sub, &tex);
    assert_eq!(r.nv.stats.pgraph_traps, 1, "SetColorFormat, RM software, acked by the rig");
    assert_eq!(r.nv.stats.cache_errors, 0);
    assert_eq!(r.nv.pgraph.primitives, 1);
    // Corners map to the requested points (inside by one pixel).
    assert_eq!(r.px(202, 123), 0x7FFF, "texel (0,0) at CP0");
    assert_eq!(r.px(417, 155), 0x7C00, "texel (3,0) at CP6");
    assert_eq!(r.px(193, 296), 0x7C00, "texel (0,3) at CP2");
    assert_eq!(r.px(425, 266), 0x7FFF, "texel (3,3) at CP8");
    // Further texels after W*H are swallowed.
    r.m(sub, 0x400, 0x001F_001F);
    assert_eq!(r.px(202, 123), 0x7FFF);
    r.save("qtmb_nvdd32_checker", 180, 110, 270, 200);
}

#[test]
fn qtm_large_checker_and_y8() {
    let mut r = rig();
    // 4x4 checker, quadratic, curved edges.
    r.m(5, 0, H_QTM);
    r.m(5, 0x300, X1R5G5B5_P2);
    r.m(5, 0x304, 0x8888_0022);
    let pts = [
        (40.0, 40.0), (30.0, 140.0), (40.0, 240.0), // column 0: CP0, CP1, CP2
        (150.0, 60.0), (150.0, 140.0), (150.0, 220.0), // column 1
        (260.0, 40.0), (270.0, 140.0), (260.0, 240.0), // column 2
    ];
    for (k, p) in pts.iter().enumerate() {
        r.m(5, 0x310 + 4 * k as u32, (p.1 as i32 as u32) << 16 | (p.0 as i32 as u16 as u32)); // S16 form
    }
    let tex: Vec<u16> = (0..16).map(|k| if (k % 4 + k / 4) % 2 == 0 { rgb555(255, 255, 255) } else { rgb555(0, 0, 255) }).collect();
    send_texels_555(&mut r, 5, &tex);
    assert_eq!(r.px(150, 140), rgb555(255, 255, 255), "centre: texel (2,2) is white");
    assert_eq!(r.px(45, 45), rgb555(255, 255, 255));
    assert_eq!(r.px(150, 58), 0, "top edge bows inward at the midpoint");

    // Y8, four texels per dword, 8x4 gray ramp on a BTM.
    r.m(6, 0, H_BTM);
    r.m(6, 0x300, Y8_P4);
    r.m(6, 0x304, 0x8888_0023); // log2 W = 2 (4 texels per strip, one dword), log2 H = 3 (8 strips)
    for (k, (x, y)) in [(320.0, 40.0), (320.0, 240.0), (420.0, 40.0), (420.0, 240.0)].iter().enumerate() {
        r.m(6, 0x350 + 4 * k as u32, p12_4(*x, *y));
    }
    for row in 0..8u32 {
        let v = row * 32 + 16;
        r.m(6, 0x400, v | v << 8 | v << 16 | v << 24);
    }
    let y = |row: u32| ((row * 32 + 16) >> 3) as u16;
    assert_eq!(r.px(330, 45), y(0) << 10 | y(0) << 5 | y(0));
    assert_eq!(r.px(330, 235), y(7) << 10 | y(7) << 5 | y(7));
    r.save("qtm_checker_and_y8", 20, 20, 420, 240);
}

#[test]
fn alpha_zero_texels_leave_the_framebuffer() {
    let mut r = rig();
    r.m(0, 0, H_RECT);
    r.m(0, 0x304, 0x03E0);
    r.m(0, 0x400, 0);
    r.m(0, 0x404, 64 << 16 | 64);
    r.m(1, 0, H_BTM);
    r.m(1, 0x300, A1R5G5B5_P2);
    r.m(1, 0x304, 0x8888_0022);
    for (k, (x, y)) in [(0.0, 0.0), (0.0, 64.0), (64.0, 0.0), (64.0, 64.0)].iter().enumerate() {
        r.m(1, 0x350 + 4 * k as u32, p12_4(*x, *y));
    }
    // Opaque red except texel (1,0), which has A = 0.
    let tex: Vec<u16> = (0..16).map(|k| if k == 1 { 0x7C00 } else { 0xFC00 }).collect();
    send_texels_555(&mut r, 1, &tex);
    assert_eq!(r.px(8, 8), 0x7C00);
    assert_eq!(r.px(24, 8), 0x03E0, "transparent texel kept the green underneath");
}

/// COLORKEYENABLE as the 2.30 D3D HAL does it: the chroma object holds the key (alpha set =
/// active) and the texture object's context carries bit 5. Texels equal to the key leave the
/// framebuffer alone; without bit 5, or with the key's alpha clear, they are drawn.
#[test]
fn chroma_keyed_texels_leave_the_framebuffer() {
    const H_CHROMA: u32 = 0x1000_0007;
    const H_BTM_KEY: u32 = 0x1000_0008;
    let mut r = rig();
    r.add_object(H_CHROMA, 0x40 + CLASS_CHROMA as u32, 1 << 13); // A1R5G5B5
    r.add_object(H_BTM_KEY, 0x40 + CLASS_BTM as u32, 0x17 | CTX_CHROMA_KEY);
    let green = |r: &mut Rig| {
        r.m(0, 0, H_RECT);
        r.m(0, 0x304, 0x03E0);
        r.m(0, 0x400, 0);
        r.m(0, 0x404, 64 << 16 | 64);
    };
    let quad = |r: &mut Rig, sub: u32, h: u32| {
        r.m(sub, 0, h);
        r.m(sub, 0x300, X1R5G5B5_P2);
        r.m(sub, 0x304, 0x8888_0022);
        for (k, (x, y)) in [(0.0, 0.0), (0.0, 64.0), (64.0, 0.0), (64.0, 64.0)].iter().enumerate() {
            r.m(sub, 0x350 + 4 * k as u32, p12_4(*x, *y));
        }
    };
    // Red except texel (1,0), which is black: the key.
    let tex: Vec<u16> = (0..16).map(|k| if k == 1 { 0x0000 } else { 0x7C00 }).collect();
    green(&mut r);
    r.m(2, 0, H_CHROMA);
    r.m(2, 0x304, 0x8000); // black, alpha set: active
    assert_eq!(r.r(PGRAPH_CHROMA), 1 << 30, "key stored as A1R10G10B10");
    quad(&mut r, 1, H_BTM_KEY);
    send_texels_555(&mut r, 1, &tex);
    assert_eq!(r.px(8, 8), 0x7C00);
    assert_eq!(r.px(24, 8), 0x03E0, "keyed texel kept the green underneath");
    // The same texels through an object without context bit 5 draw the black texel.
    quad(&mut r, 3, H_BTM);
    send_texels_555(&mut r, 3, &tex);
    assert_eq!(r.px(24, 8), 0x0000, "no key without context bit 5");
    // An inactive key (alpha clear) draws it too.
    green(&mut r);
    r.m(2, 0x304, 0x0000);
    quad(&mut r, 1, H_BTM_KEY);
    send_texels_555(&mut r, 1, &tex);
    assert_eq!(r.px(24, 8), 0x0000, "key inactive while PGRAPH_CHROMA alpha is clear");
    assert_eq!(r.nv.stats.pgraph_traps, 3, "one SetColorFormat per quad, RM software");
}

#[test]
fn btmb_beta_zero_shows_pattern_colour() {
    let mut r = rig();
    r.w(PGRAPH_PATT_COLOR0_0, 0); // black
    r.m(7, 0, H_BTMB);
    r.m(7, 0x300, X1R5G5B5_P2);
    r.m(7, 0x304, 0x8888_0022);
    for (k, (x, y)) in [(0.0, 0.0), (0.0, 64.0), (64.0, 0.0), (64.0, 64.0)].iter().enumerate() {
        r.m(7, 0x350 + 4 * k as u32, p12_4(*x, *y));
    }
    // beta: CP0 = 0, CP1 = 0, CP2 = 0x7FFF, CP3 = 0x7FFF -> left edge black (pattern colour),
    // right edge full texel (beta = 1 shows the texture).
    r.m(7, 0x380, 0);
    r.m(7, 0x384, 0x7FFF_7FFF);
    send_texels_555(&mut r, 7, &[0x7FFF; 16]);
    let left = r.px(4, 32) >> 10;
    let right = r.px(60, 32) >> 10;
    assert!(left < 8 && right > 24, "left {left} right {right}");
    r.save("btmb_beta_ramp", 0, 0, 64, 64);
}

#[test]
fn incomplete_points_trap() {
    let mut r = rig();
    r.m(3, 0, H_QTM);
    r.m(3, 0x304, 0x8888_0022);
    r.m(3, 0x350, 0);
    r.m(3, 0x400, 0x7FFF_7FFF);
    assert_eq!(r.nv.stats.pgraph_traps, 1);
    assert_ne!(r.r(PGRAPH_INTR_0) & PGRAPH_INTR_METHOD_COUNT, 0);
    assert_eq!(r.r(PGRAPH_TRAPPED_DATA), 0x7FFF_7FFF);
}

#[test]
fn blit_copies_overlapping_regions() {
    let mut r = rig();
    r.add_object(0x1000_0007, 0x40 + CLASS_BLIT as u32, 0x17);
    r.m(0, 0, H_RECT);
    r.m(0, 0x304, 0x7C00);
    r.m(0, 0x400, 0);
    r.m(0, 0x404, 10 << 16 | 10);
    r.m(1, 0, 0x1000_0007);
    r.m(1, 0x300, 0); // from (0,0)
    r.m(1, 0x304, 5 << 16 | 5); // to (5,5), overlapping
    r.m(1, 0x308, 10 << 16 | 10);
    assert_eq!(r.px(14, 14), 0x7C00);
    assert_eq!(r.px(5, 5), 0x7C00);
    assert_eq!(r.px(15, 15), 0);
    assert_eq!(r.nv.stats.pgraph_traps, 0);
}

#[test]
fn software_method_traps_like_nvrm_expects() {
    let mut r = rig();
    r.rm = false;
    r.m(0, 0, H_RECT);
    r.m(0, 0x200, 0x1234); // SetImageOutput: resource-manager software
    assert_eq!(r.r(PGRAPH_INTR_0) & 1, 1, "INTR_0 bit 0 summarises INTR_1");
    assert_eq!(r.r(PGRAPH_INTR_1) & 1, 1);
    assert_eq!(r.r(PGRAPH_TRAPPED_ADDR) & 0x1FFF, 0x200);
    assert_eq!((r.r(PGRAPH_MISC) >> 12) & 0x1F, CLASS_RECT as u32);
    assert_eq!(r.r(PGRAPH_CTX_SWITCH) & 0xFFFF, 0x8017);
}

/// Carc's NV1, native14 (2026-11-03): the QTM's SetColorFormat trapped as a software method
/// and the puller stopped at the next method, GET already past the 0x300, until the RM acks
/// INTR_1 bit 0. Then everything queued behind it runs.
#[test]
fn set_color_format_stalls_the_puller_until_acked() {
    let mut r = rig();
    r.rm = false;
    r.m(0, 0, H_RECT);
    r.m(0, 0x300, X17R5G5B5);
    r.m(0, 0x304, 0x7C00);
    r.m(0, 0x400, 20 << 16 | 10);
    r.m(0, 0x404, 40 << 16 | 30);
    assert_eq!(r.r(PGRAPH_INTR_1) & 1, 1);
    assert_eq!(r.r(PGRAPH_TRAPPED_ADDR) & 0x1FFF, 0x300);
    assert_eq!(r.r(PGRAPH_TRAPPED_DATA), X17R5G5B5);
    assert_eq!(r.px(10, 20), 0, "nothing drawn while the trap is pending");
    assert_ne!(r.r(PFIFO_CACHE1_GET), r.r(PFIFO_CACHE1_PUT), "the queue waits");
    r.w(PGRAPH_INTR_1, 1);
    r.w(PGRAPH_INTR_0, 1);
    assert_eq!(r.r(PFIFO_CACHE1_GET), r.r(PFIFO_CACHE1_PUT), "drained after the ack");
    assert_eq!(r.px(10, 20), 0x7C00);
}

#[test]
fn points_lines_triangles_and_mono_text() {
    let mut r = rig();
    for (h, class) in [(0x2000_0001u32, CLASS_POINT), (0x2000_0002, CLASS_LINE), (0x2000_0003, CLASS_LIN), (0x2000_0004, CLASS_TRIANGLE), (0x2000_0005, CLASS_BITMAP)] {
        r.add_object(h, 0x40 + class as u32, 0x17);
    }
    // ColorPoint
    r.m(0, 0, 0x2000_0001);
    r.m(0, 0x500, 0x001F);
    r.m(0, 0x504, 3 << 16 | 2);
    assert_eq!(r.px(2, 3), 0x001F);
    // Line inclusive vs lin exclusive
    r.m(1, 0, 0x2000_0002);
    r.m(1, 0x304, 0x7C00);
    r.m(1, 0x400, 10 << 16 | 0);
    r.m(1, 0x404, 10 << 16 | 10);
    assert_eq!(r.px(10, 10), 0x7C00);
    r.m(2, 0, 0x2000_0003);
    r.m(2, 0x304, 0x03E0);
    r.m(2, 0x400, 20 << 16 | 0);
    r.m(2, 0x404, 20 << 16 | 10);
    assert_eq!(r.px(9, 20), 0x03E0);
    assert_eq!(r.px(10, 20), 0);
    // Triangle
    r.m(3, 0, 0x2000_0004);
    r.m(3, 0x304, 0x7FFF);
    r.m(3, 0x310, 30 << 16 | 0);
    r.m(3, 0x314, 30 << 16 | 20);
    r.m(3, 0x318, 50 << 16 | 0);
    assert_eq!(r.px(2, 32), 0x7FFF);
    assert_eq!(r.px(19, 49), 0);
    // Mono 8x2 glyph, LE: row 0 = 0b1010_1010, row 1 = 0b0000_1111
    r.m(4, 0, 0x2000_0005);
    r.m(4, 0x300, 0x0010_0000); // X16A1R5G5B5: colour 0 transparent when A = 0
    r.m(4, 0x304, 0);
    r.m(4, 0x308, 0x0000);
    r.m(4, 0x30C, 0xFFFF);
    r.m(4, 0x310, 60 << 16 | 40);
    r.m(4, 0x314, 2 << 16 | 8);
    r.m(4, 0x318, 2 << 16 | 8);
    // Rows packed contiguously: 8 bits of row 0, then 8 bits of row 1.
    r.m(4, 0x400, 0x0F << 8 | 0xAA);
    assert_eq!(r.px(41, 60), 0x7FFF);
    assert_eq!(r.px(40, 60), 0);
    assert_eq!(r.px(40, 61), 0x7FFF);
    assert_eq!(r.px(44, 61), 0);
    assert_eq!(r.nv.stats.pgraph_traps, 0);
}

struct Ram(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
impl nv1_model::SysMem for Ram {
    fn read(&mut self, a: u32, b: &mut [u8]) {
        b.copy_from_slice(&self.0.borrow()[a as usize..a as usize + b.len()]);
    }
    fn write(&mut self, a: u32, b: &[u8]) {
        self.0.borrow_mut()[a as usize..a as usize + b.len()].copy_from_slice(b);
    }
}

#[test]
fn image_to_and_from_memory_through_a_dma_object() {
    let mut r = rig();
    let ram = std::rc::Rc::new(std::cell::RefCell::new(vec![0u8; 0x40000]));
    r.nv.set_sysmem(Box::new(Ram(ram.clone())));
    // DMA instance 0x400 (PRAMIN 0x4000): buffer at page offset 0x100, 0x3000 bytes, pages at
    // physical 0x10000 and 0x23000 (non-contiguous).
    let inst = 0x400u32;
    r.w(PRAMIN + inst * 16, 0x10000 | 0x100);
    r.w(PRAMIN + inst * 16 + 4, 0x100 + 0x3000);
    r.w(PRAMIN + inst * 16 + 8, 0x10000);
    r.w(PRAMIN + inst * 16 + 12, 0x23000);
    r.w(PRAMIN + inst * 16 + 16, 0xFFFF_FFFF);
    r.w(PGRAPH_DMA, inst);
    for (h, class) in [(0x3000_0001u32, CLASS_IMAGE_TO_MEM), (0x3000_0002, CLASS_IMAGE_FROM_MEM)] {
        r.add_object(h, 0x40 + class as u32, 0x17);
    }
    // Something to copy: a red 4x2 block at (100,100).
    r.m(0, 0, H_RECT);
    r.m(0, 0x304, 0x7C00);
    r.m(0, 0x400, 100 << 16 | 100);
    r.m(0, 0x404, 2 << 16 | 4);
    r.m(1, 0, 0x3000_0001);
    r.m(1, 0x308, 100 << 16 | 100);
    r.m(1, 0x30C, 2 << 16 | 4);
    r.m(1, 0x310, 0xF00); // pitch: second row crosses into the next page
    r.m(1, 0x314, 0);
    assert_eq!(&ram.borrow()[0x10100..0x10102], &0x7C00u16.to_le_bytes());
    // row 1 at offset 0xF00 -> L = 0x1000 -> second page
    assert_eq!(&ram.borrow()[0x23000..0x23002], &0x7C00u16.to_le_bytes());
    // And back to (200, 50)
    r.m(2, 0, 0x3000_0002);
    r.m(2, 0x308, 50 << 16 | 200);
    r.m(2, 0x30C, 2 << 16 | 4);
    r.m(2, 0x310, 0xF00);
    r.m(2, 0x314, 0);
    assert_eq!(r.px(203, 51), 0x7C00);
    assert_eq!(r.nv.stats.dma_faults, 0);
}

/// The 2.30 HAL loads its lighting pattern as 0x8000 through a pattern object whose context
/// selects A1R5G5B5 (format index 0 + alpha bit 13): opaque black, so beta 0 must give black.
#[test]
fn pattern_colour_uses_the_pattern_objects_format() {
    let mut r = rig();
    r.add_object(0x4000_0001, 0x40 + CLASS_PATTERN as u32, 1 << 13);
    r.m(6, 0, 0x4000_0001);
    r.m(6, 0x310, 0x801F); // opaque blue in A1R5G5B5
    r.m(6, 0x314, 0x801F);
    r.m(7, 0, H_BTMB);
    r.m(7, 0x300, X1R5G5B5_P2);
    r.m(7, 0x304, 0x8888_0022);
    for (k, (x, y)) in [(0.0, 0.0), (0.0, 64.0), (64.0, 0.0), (64.0, 64.0)].iter().enumerate() {
        r.m(7, 0x350 + 4 * k as u32, p12_4(*x, *y));
    }
    r.m(7, 0x380, 0);
    r.m(7, 0x384, 0);
    send_texels_555(&mut r, 7, &[0x7FFF; 16]);
    assert_eq!(r.px(32, 32), 0x001F, "beta 0 shows the pattern colour, decoded in the object's format");
}

/// MISC bit 4 (DMA) off: the rectangle's methods run and nothing reaches VRAM, as on Carc's
/// real NV1 after initGr_'s MISC = 0x07000100 (native tests 06-10); NVRM's 0x07000111 draws.
#[test]
fn misc_dma_off_draws_nothing() {
    let mut r = rig();
    r.w(PGRAPH_MISC, 0x0700_0100); // FIFO off, DMA off, FLOWTHRU on (initGr_)
    r.w(PGRAPH_MISC, 0x0100_0001); // FIFO back on only
    r.m(0, 0, H_RECT);
    r.m(0, 0x300, X17R5G5B5);
    r.m(0, 0x304, 0x7C00);
    r.m(0, 0x400, 20 << 16 | 10);
    r.m(0, 0x404, 40 << 16 | 30);
    assert_eq!(r.px(10, 20), 0, "DMA off: no pixel");
    assert_eq!(r.r(PFIFO_CACHE1_GET), r.r(PFIFO_CACHE1_PUT), "the methods were still pulled");
    r.w(PGRAPH_MISC, 0x0700_0111); // NVRM after a patch load
    r.m(0, 0x400, 20 << 16 | 10);
    r.m(0, 0x404, 40 << 16 | 30);
    assert_eq!(r.px(10, 20), 0x7C00, "DMA on: drawn");
}

/// CTX_CONTROL with CHID invalid (bit 16 clear): the first method raises CONTEXT_SWITCH and
/// the puller waits until INTR_0 bit 4 is acked, as Carc's real NV1 did with 0x10000000.
#[test]
fn ctx_control_chid_invalid_asks_for_a_switch() {
    let mut r = rig();
    r.w(PGRAPH_CTX_CONTROL, 0x1000_0000);
    r.m(0, 0, H_RECT);
    r.m(0, 0x300, X17R5G5B5);
    assert_ne!(r.r(PGRAPH_INTR_0) & PGRAPH_INTR_CONTEXT_SWITCH, 0, "CONTEXT_SWITCH raised");
    assert_ne!(r.r(PFIFO_CACHE1_GET), r.r(PFIFO_CACHE1_PUT), "the puller waits");
    r.w(PGRAPH_CTX_CONTROL, 0x1001_0000);
    r.w(PGRAPH_INTR_0, PGRAPH_INTR_CONTEXT_SWITCH);
    assert_eq!(r.r(PFIFO_CACHE1_GET), r.r(PFIFO_CACHE1_PUT), "acked: the puller drained");
}
