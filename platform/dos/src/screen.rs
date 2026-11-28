//! The 2D screens' display: a 640x480 X1R5G5B5 frame in system memory (`Fb16`, the shared
//! software drawing the Win95 build's menus use), copied to the NV1's framebuffer through
//! PDFB (BAR0 + 16 MB, linear VRAM) in the 640x480x15 mode `nv1.rs` sets, buffer 0 at
//! VRAM 0 shown with PFB_START = 0. A frame goes out only when it changed (dword writes
//! over PCI: 600 KB, timed in the log). Without an NV1 (or with `/NOVIDEO`) the frames
//! are drawn and not shown: the automated runs save them as BMPs either way.

use crate::nv1::{self, Nv1};
use crate::ticks;
use alloc::vec;
use alloc::vec::Vec;
use ascent_render::hud::{Fb16, PixelFormat};

/// The buffer's pitch: pitch class 640 in every mode (320 wide = the left half).
pub const PITCH: usize = 640;
/// The modes the DOS build takes (ASCENT.CFG `resolution=`): (width, height, NV lines).
pub const MODES: [(u32, u32); 3] = [(640, 480), (640, 400), (320, 240)];

pub struct Screen {
    pub nv: Option<Nv1>,
    /// The frame's size in pixels.
    pub w: usize,
    pub h: usize,
    pub buf: Vec<u16>,
    shown: Vec<u16>,
    /// Frames copied to VRAM and microseconds spent copying.
    pub blits: u32,
    pub blit_us: u64,
    /// The mode is up (leave it on close).
    mode: bool,
}

impl Screen {
    /// Finds the NV1 and sets the mode for `w` x `h` (640x480, 640x400 or 320x240; anything
    /// else is 640x480) at 15 bpp, unless `headless`.
    pub fn open(last_bus: u8, headless: bool, w: u32, h: u32) -> Screen {
        let (w, h) = if MODES.contains(&(w, h)) { (w, h) } else { (640, 480) };
        let lines = h;
        let mut nv = None;
        let mut mode = false;
        if !headless && crate::pci::mechanism1_present() {
            let mut fails = 0;
            if let Some((n, _)) = nv1::open(last_bus, |ok, what| {
                if !ok {
                    fails += 1;
                    println!("  screen: [FAIL] {}", what);
                }
            }) {
                if fails == 0 && !nv1::inside_windows() {
                    n.bring_up();
                    println!("  screen: NV1 {}x{}x15 through PDFB{}; the log continues in NV1LOG.TXT", w, h, if h == 480 { "" } else { " (320x240 as the Windows driver sets it, traced; first real-card run pending)" });
                    // Both buffers black before the mode shows them: VRAM holds whatever
                    // the last program left (Carc: "trash or the last app" on start, test 26).
                    let tz = crate::nvrender::clear_buffers(&n);
                    println!("  screen: buffers cleared before the mode switch in {} us", tz);
                    n.enter_mode(lines);
                    n.wr(nv1::PFB_START, 0);
                    mode = true;
                    nv = Some(n);
                }
            }
        }
        if nv.is_none() {
            println!("  screen: no NV1 display (headless: frames are drawn, saved by automated runs, not shown)");
        }
        let (w, h) = (w as usize, h as usize);
        Screen { nv, w, h, buf: vec![0; w * h], shown: vec![0xFFFF; w * h], blits: 0, blit_us: 0, mode }
    }

    pub fn fb(&mut self) -> Fb16<'_> {
        Fb16::new(&mut self.buf, self.w, self.h, self.w, PixelFormat::RGB555)
    }

    pub fn format() -> PixelFormat {
        PixelFormat::RGB555
    }

    /// Copies the frame to VRAM if it changed since the last copy. `force`: always.
    pub fn present(&mut self, force: bool) {
        if !force && self.buf == self.shown {
            return;
        }
        self.shown.copy_from_slice(&self.buf);
        let Some(nv) = &self.nv else { return };
        let t = ticks::now_us();
        nv.wr(nv1::PFB_START, 0);
        let src = self.buf.as_ptr() as *const u32;
        let per_row = (self.w / 2) as u32;
        for y in 0..self.h as u32 {
            let dst = nv1::PDFB + y * (PITCH as u32 * 2);
            for i in 0..per_row {
                nv.wr(dst + i * 4, unsafe { *src.add((y * per_row + i) as usize) });
            }
        }
        self.blit_us += ticks::now_us() - t;
        self.blits += 1;
    }

    /// The copy in VRAM is no longer this frame (the 3D view drew over buffer 0): the
    /// next `present` copies even an unchanged frame.
    pub fn invalidate(&mut self) {
        if let Some(p) = self.shown.first_mut() {
            *p ^= 0x8000;
        }
    }

    /// The display back to text mode.
    pub fn close(&mut self) {
        if let (Some(nv), true) = (&self.nv, self.mode) {
            nv.leave_mode();
            self.mode = false;
            if self.blits > 0 {
                println!("  screen: {} frames copied to VRAM, {} us each ({} KB/s)", self.blits, self.blit_us / u64::from(self.blits),
                    (self.w * self.h * 2) as u64 * 1000 * u64::from(self.blits) / self.blit_us.max(1));
            }
        }
    }

    /// The frame as a 24-bit BMP (automated runs' screenshots, `path` next to the EXE).
    pub fn save_bmp(&self, path: &str) -> bool {
        let (w, h) = (self.w, self.h);
        let row = w * 3;
        let size = 54 + row * h;
        let mut b = Vec::with_capacity(size);
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&(size as u32).to_le_bytes());
        b.extend_from_slice(&[0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(h as i32).to_le_bytes());
        b.extend_from_slice(&[1, 0, 24, 0, 0, 0, 0, 0]);
        b.extend_from_slice(&((row * h) as u32).to_le_bytes());
        b.extend_from_slice(&[0; 16]);
        for y in (0..h).rev() {
            for x in 0..w {
                let p = self.buf[y * w + x];
                let c = |v: u16| ((v & 31) << 3 | (v & 31) >> 2) as u8;
                b.extend_from_slice(&[c(p), c(p >> 5), c(p >> 10)]);
            }
        }
        crate::dosfile::write_file(path, &b).is_ok()
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.close();
    }
}
