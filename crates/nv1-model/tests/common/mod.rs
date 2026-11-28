//! Shared test rig: a powered-up NV1 with one channel, objects in RAMHT, and image output.
#![allow(dead_code)]

use std::path::PathBuf;

use nv1_model::fifo::{ramht_depth, ramht_hash};
use nv1_model::regs::*;
use nv1_model::{Config, Nv1};

pub const W: u32 = 640;
pub const H: u32 = 480;

pub struct Rig {
    pub nv: Nv1,
    pub vram: Vec<u8>,
    pub chid: u32,
    /// Play the resource manager: a software-method trap (INTR_1 bit 0, which stops the
    /// puller as on Carc's NV1) is acked right after the method that raised it. Off to
    /// look at the trap itself.
    pub rm: bool,
}

impl Rig {
    /// Bring the chip up the way NVIDIA's DOS resource manager does (programming-model §G):
    /// enable all units, 12 KB RAMIN, PFIFO with channel 0 open, a 640x480x16 canvas.
    pub fn new() -> Rig {
        let mut r = Rig { nv: Nv1::new(Config::default()), vram: vec![0; 2 << 20], chid: 0, rm: true };
        r.w(PMC_ENABLE, 0xFFFF_FFFF);
        r.w(PRAM_CONFIG_0, 0);
        r.w(PFIFO_CONFIG_0, 0);
        r.w(PFIFO_CACHES, 0);
        r.w(PFIFO_CACHE1_PUSH1, 0);
        r.w(PFIFO_CACHE1_PUT, 0);
        r.w(PFIFO_CACHE1_GET, 0);
        r.w(PFIFO_CACHE1_PUSH0, 1);
        r.w(PFIFO_CACHE1_PULL0, 1);
        r.w(PFIFO_CACHES, 1);
        r.w(PFIFO_INTR_0, 0xFFFF_FFFF);
        r.w(PFIFO_INTR_EN_0, 0x111);
        r.w(PGRAPH_INTR_0, 0xFFFF_FFFF);
        r.w(PGRAPH_INTR_EN_0, 0x1111_1111);
        // 640 pixel pitch class, 16 bpp; 480 visible lines.
        r.w(PFB_CONFIG_0, 1 << 4 | 2 << 8);
        r.w(PFB_VER_DISP_WIDTH, H);
        r
    }

    pub fn w(&mut self, a: u32, v: u32) {
        self.nv.write32(a, v, &mut self.vram);
    }

    pub fn r(&mut self, a: u32) -> u32 {
        self.nv.read32(a, &mut self.vram)
    }

    /// Insert a RAMHT entry binding `handle` to a hardware object.
    pub fn add_object(&mut self, handle: u32, device: u32, patch_config: u32) {
        let ctx = device << 16 | CTX_PATCH_ID | patch_config;
        let depth = ramht_depth(self.r(PRAM_CONFIG_0));
        let h = ramht_hash(handle, self.chid);
        for i in 0..depth {
            let a = PRAMHT + (h * depth + i) * 8;
            if self.r(a + 4) == 0 {
                self.w(a, handle);
                self.w(a + 4, ctx | self.chid << 24);
                return;
            }
        }
        panic!("RAMHT bucket full");
    }

    /// Write a method on a subchannel of our channel.
    pub fn m(&mut self, sub: u32, mthd: u32, v: u32) {
        self.w(USER + self.chid * USER_CHANNEL_STRIDE + sub * USER_SUBCHANNEL_STRIDE + mthd, v);
        if self.rm && self.r(PGRAPH_INTR_1) & 1 != 0 {
            let addr = self.r(PGRAPH_TRAPPED_ADDR);
            if addr & 0x1FFC == 0x300 {
                // mthdSetColorFormat_ (emulator-notes W1): the format's index in
                // _grColorFormatTable (alpha and packed bits masked) goes to the object's
                // context bits 12:9 (plus 5 x buffer), alpha to bit 13.
                let data = self.r(PGRAPH_TRAPPED_DATA);
                let ctxa = PFIFO_CACHE1_CTX_0 + (self.r(PFIFO_CACHE1_PULL1) & 7) * 16;
                let ctx = self.r(ctxa);
                const TABLE: [u32; 5] = [0, 1, 2, 0x10000, 0x10001];
                let idx = TABLE.iter().position(|&f| f == data & !(1 << 20 | 1 << 24)).unwrap_or(0) as u32;
                let buf = ((ctx >> 9) & 0xF) / 5;
                let alpha = if data & (1 << 20) != 0 { 1 << 13 } else { 0 };
                self.w(ctxa, (ctx & !(0x1F << 9)) | (idx + 5 * buf) << 9 | alpha);
            }
            self.w(PGRAPH_INTR_1, 1);
            self.w(PGRAPH_INTR_0, 1);
        }
    }

    pub fn free(&mut self, sub: u32) -> u32 {
        self.r(USER + self.chid * USER_CHANNEL_STRIDE + sub * USER_SUBCHANNEL_STRIDE + USER_FREE)
    }

    /// Framebuffer pixel as X1R5G5B5.
    pub fn px(&self, x: u32, y: u32) -> u16 {
        let o = ((y * W + x) * 2) as usize;
        u16::from_le_bytes([self.vram[o], self.vram[o + 1]])
    }

    /// Save a region of the 16 bpp framebuffer as PNG (and PPM) under target/nv1-test-output/.
    pub fn save(&self, name: &str, x0: u32, y0: u32, w: u32, h: u32) -> PathBuf {
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let p = self.px(x, y);
                for s in [10, 5, 0] {
                    let c = ((p >> s) & 0x1F) as u8;
                    rgb.push(c << 3 | c >> 2);
                }
            }
        }
        let dir = out_dir();
        let png = dir.join(format!("{name}.png"));
        std::fs::write(&png, encode_png(w, h, &rgb)).unwrap();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        ppm.extend_from_slice(&rgb);
        std::fs::write(dir.join(format!("{name}.ppm")), ppm).unwrap();
        png
    }
}

pub fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/nv1-test-output");
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn rgb555(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 >> 3) << 10) | ((g as u16 >> 3) << 5) | (b as u16 >> 3)
}

// ---- Minimal PNG encoder (stored deflate blocks) ----------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

pub fn encode_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    for y in 0..h as usize {
        raw.push(0);
        raw.extend_from_slice(&rgb[y * w as usize * 3..(y + 1) * w as usize * 3]);
    }
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&(b << 16 | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}
