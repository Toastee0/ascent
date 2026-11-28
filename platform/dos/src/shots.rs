//! Evidence from the real card, on a key: F12 saves the frame the chip is showing as a
//! BMP read back from VRAM (not the CPU's copy: exactly what the chip drew, which the
//! stream and a camera can't give us), and F11 dumps all of VRAM with the display and
//! drawing registers, for a run that has gone wrong, before the game quits to text
//! mode. Files go next to the EXE: SHOTn.BMP, VRAM.BIN, REGS.TXT.

use crate::nv1::{self, Nv1};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const VK_F11: u8 = 0x7A;
pub const VK_F12: u8 = 0x7B;

/// The framebuffer's line stride in pixels (the 640 pitch class, every mode).
const PITCH: u32 = 640;
const VRAM_BYTES: u32 = 2 * 1024 * 1024;

fn path(name: &str) -> String {
    format!("{}{}", crate::dos::exe_dir(), name)
}

/// The buffer the display is scanning out: 0 or 1 (PFB_START).
pub fn shown(nv: &Nv1) -> u32 {
    if nv.rd(nv1::PFB_START) >= 0x10_0000 { 1 } else { 0 }
}

/// `w` x `h` pixels of `buffer` read back through PDFB, as 24-bit BMP bytes.
fn frame_bmp(nv: &Nv1, buffer: u32, w: u32, h: u32) -> Vec<u8> {
    let row = (w * 3) as usize;
    let size = 54 + row * h as usize;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(size as u32).to_le_bytes());
    b.extend_from_slice(&[0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(h as i32).to_le_bytes());
    b.extend_from_slice(&[1, 0, 24, 0, 0, 0, 0, 0]);
    b.extend_from_slice(&((row * h as usize) as u32).to_le_bytes());
    b.extend_from_slice(&[0; 16]);
    let base = nv1::PDFB + buffer * 0x10_0000;
    let c = |v: u32| ((v & 31) << 3 | (v & 31) >> 2) as u8;
    for y in (0..h).rev() {
        let line = base + y * PITCH * 2;
        for x in (0..w).step_by(2) {
            let d = nv.rd(line + x * 2);
            for p in [d & 0xFFFF, d >> 16] {
                b.extend_from_slice(&[c(p), c(p >> 5), c(p >> 10)]);
            }
        }
    }
    b
}

/// F12: SHOTn.BMP of the shown buffer. Returns the file's name.
pub fn screenshot(nv: &Nv1, w: u32, h: u32, n: &mut u32) -> String {
    *n += 1;
    let name = format!("SHOT{}.BMP", *n);
    let t0 = crate::ticks::now_us();
    let bmp = frame_bmp(nv, shown(nv), w, h);
    let t1 = crate::ticks::now_us();
    let ok = crate::dosfile::write_file(&path(&name), &bmp).is_ok();
    println!("  screenshot: {} ({}x{} from buffer {}, read back in {} ms): {}", name, w, h, shown(nv), (t1 - t0) / 1000, if ok { "saved" } else { "NOT saved" });
    name
}

/// The registers worth reading when a frame went wrong: (name, offset).
const REGS: &[(&str, u32)] = &[
    ("PMC_BOOT_0", 0x000000), ("PMC_INTR_0", 0x000100), ("PMC_ENABLE", 0x000200),
    ("PFIFO_INTR_0", 0x002100), ("PFIFO_CACHE1_PUSH0", 0x003200), ("PFIFO_CACHE1_PULL0", 0x003250),
    ("PFIFO_CACHE1_GET", 0x003270), ("PFIFO_CACHE1_PUT", 0x003210), ("PFIFO_RUNOUT_STATUS", 0x002400),
    ("PGRAPH_DEBUG_0", 0x400080), ("PGRAPH_DEBUG_1", 0x400084), ("PGRAPH_DEBUG_2", 0x400088),
    ("PGRAPH_INTR_0", 0x400100), ("PGRAPH_INTR_1", 0x400104), ("PGRAPH_CTX_SWITCH", 0x400180),
    ("PGRAPH_CTX_CONTROL", 0x400190), ("PGRAPH_TRAPPED_ADDR", 0x400400), ("PGRAPH_TRAPPED_DATA", 0x400404),
    ("PGRAPH_ABS_UCLIP_XMIN", 0x400460), ("PGRAPH_ABS_UCLIP_XMAX", 0x400464), ("PGRAPH_ABS_UCLIP_YMIN", 0x400468), ("PGRAPH_ABS_UCLIP_YMAX", 0x40046C),
    ("PGRAPH_ROP3", 0x400624), ("PGRAPH_PLANE_MASK", 0x400628), ("PGRAPH_CHROMA", 0x40062C), ("PGRAPH_BETA", 0x400630),
    ("PGRAPH_CANVAS_MISC", 0x400634), ("PGRAPH_XY_LOGIC_MISC1", 0x400644), ("PGRAPH_CANVAS_MIN", 0x400688), ("PGRAPH_CANVAS_MAX", 0x40068C),
    ("PGRAPH_CLIP0_MIN", 0x400690), ("PGRAPH_CLIP0_MAX", 0x400694), ("PGRAPH_CLIP_MISC", 0x4006A0), ("PGRAPH_MISC", 0x4006A4), ("PGRAPH_STATUS", 0x4006B0),
    ("PFB_BOOT_0", 0x600000), ("PFB_DELAY", 0x600040), ("PFB_GREEN_0", 0x6000C0), ("PFB_CONFIG_0", 0x600200), ("PFB_CONFIG_1", 0x600204), ("PFB_START", 0x600400),
    ("PFB_HOR_FRNT_PORCH", 0x600500), ("PFB_HOR_SYNC_WIDTH", 0x600510), ("PFB_HOR_BACK_PORCH", 0x600520), ("PFB_HOR_DISP_WIDTH", 0x600530),
    ("PFB_VER_FRNT_PORCH", 0x600540), ("PFB_VER_SYNC_WIDTH", 0x600550), ("PFB_VER_BACK_PORCH", 0x600560), ("PFB_VER_DISP_WIDTH", 0x600570),
    ("PRM_IGNORE", 0x602200),
];

/// F11: VRAM.BIN (all 2 MB, both buffers and RAMIN) and REGS.TXT (the list above, the
/// STG1764's indexed registers 0x00-0x5F, and the RAMHT's first 64 dwords). Slow (the
/// PCI read rate): a second or two on a real card.
pub fn dump(nv: &Nv1, why: &str) {
    println!("  dump ({}): reading VRAM...", why);
    let t0 = crate::ticks::now_us();
    let mut v: Vec<u8> = Vec::with_capacity(VRAM_BYTES as usize);
    for off in (0..VRAM_BYTES).step_by(4) {
        v.extend_from_slice(&nv.rd(nv1::PDFB + off).to_le_bytes());
    }
    let t1 = crate::ticks::now_us();
    let ok = crate::dosfile::write_file(&path("VRAM.BIN"), &v).is_ok();
    println!("  dump: VRAM.BIN ({} KB read back in {} ms, {} KB/s): {}", VRAM_BYTES / 1024, (t1 - t0) / 1000, u64::from(VRAM_BYTES) * 1000 / (t1 - t0).max(1), if ok { "saved" } else { "NOT saved" });
    let mut s = String::new();
    s.push_str(&format!("Ascent DOS register dump ({}), build {}\r\n", why, option_env!("ASCENT_BUILD").unwrap_or("unknown")));
    for &(name, off) in REGS {
        s.push_str(&format!("{:<24} {:#08x} = {:#010x}\r\n", name, off, nv.rd(off)));
    }
    s.push_str("STG1764 indexed registers 0x00-0x5f:\r\n");
    for i in 0..0x60u32 {
        nv.wr(0x60_9010, i);
        nv.wr(0x60_9014, 0);
        s.push_str(&format!("  [{:#04x}] = {:#04x}\r\n", i, nv.rd(0x60_9018) & 0xFF));
    }
    s.push_str("RAMHT (RAMIN + 0, first 64 dwords):\r\n");
    for i in 0..64u32 {
        s.push_str(&format!("  +{:#05x} {:#010x}\r\n", i * 4, nv.rd(0x60_0000 + 0x10_0000 + i * 4)));
    }
    let ok = crate::dosfile::write_file(&path("REGS.TXT"), s.as_bytes()).is_ok();
    println!("  dump: REGS.TXT: {}", if ok { "saved" } else { "NOT saved" });
}
