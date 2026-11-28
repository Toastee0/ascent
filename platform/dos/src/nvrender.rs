//! The NV1 rendering core shared by `/NV1FLY` (fly.rs) and the game's view (nvview.rs):
//! textures built on demand from the PIG file, the resample cache, the patch drawer
//! (`Draw`: a face as one or more QTM quads, rectangles, the 7-segment counters), the
//! object handles and the frame helpers. How a face becomes quads is described at the
//! top of fly.rs.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use ascent_formats::palette::{Palette, TRANSPARENT};
use ascent_render::math::vec3;
use ascent_render::texture::{light_level, LIGHT_LEVELS, TEX_SIZE};
use ascent_render::{ScreenVertex, TexKey, Vec3, Viewport};

use crate::nv1::{self, Nv1};
use crate::{clock, dosfile};

/// The two framebuffers are always 640x480 (pitch class 640); `/320` shows the top left
/// 320x240 of each and renders into that.
pub(crate) const FB_WIDTH: u32 = 640;
pub(crate) const FB_HEIGHT: u32 = 480;
/// 12.4 coordinates are signed 16-bit: keep every control point well inside.
pub(crate) const COORD_LIMIT: f32 = 2000.0;
/// Patch splits per face, at most: a face hugging the eye needs 5 for the 12.4 range and
/// the size rule, the swim budget one or two more on its near end (off-screen pieces are
/// culled before they cost anything).
pub(crate) const MAX_DEPTH: u32 = 7;
/// Split a patch longer than this on screen along either texture axis: a 64-texel block
/// over more pixels than that would skip source texels (a wall running several tiles
/// along a corridor aliased into speckle).
pub(crate) const SPLIT_PX: f32 = 96.0;
/// A patch that crosses the edge of the viewport is split until it is this small along
/// both texture axes, then its points are clamped to the edge (`Draw::patch`).
pub(crate) const EDGE_SPLIT_PX: f32 = 48.0;
/// Largest texel block per patch (64 x 64 = 2048 dwords).
pub(crate) const MAX_LOG2: u32 = 6;
pub(crate) const MIN_LOG2: u32 = 2;

/// Handles of the six objects, one per subchannel: QTM index = buffer * 2 + alpha (0..3),
/// then the solid rectangle (class 0x0C) for buffer 0 and 1 (4, 5): the on-screen counters.
pub(crate) const H_FLY: [u32; 6] = [0x4153_0010, 0x4153_0011, 0x4153_0012, 0x4153_0013, 0x4153_0014, 0x4153_0015];
pub(crate) const FMT_X1R5G5B5_P2: u32 = 0x0100_0000;
pub(crate) const FMT_A1R5G5B5_P2: u32 = 0x0110_0000;
/// The rectangle's unpacked solid format (X17R5G5B5), as the draw test uses.
pub(crate) const FMT_X17R5G5B5: u32 = 0;
pub(crate) const DEV_RECT: u32 = 0x4C;
/// The image blit (class 0x10, device 0x50) on subchannel 6, in buffer 0's context: the
/// cockpit art is copied on the chip from the off-screen rows (`GAP_ROW0`..). Two
/// handles for the context's patch config: ours (0x17, as the RECTs and QTMs that work on
/// the card) and NVDISP's (0x30, traced as 0x005080B0 without its user-clip bit);
/// `blit_probe` keeps the first that copies.
pub(crate) const DEV_BLIT: u32 = 0x50;
pub(crate) const H_BLIT: [u32; 2] = [0x4153_0016, 0x4153_0017];
pub(crate) const SUB_BLIT: u32 = 6;
/// Buffer 0's coordinates reach past its 480 rows into the gap before buffer 1
/// (0x96000..0x100000): rows 480..`GAP_ROW_END`, the audio ring above (`nvaudio`).
pub(crate) const GAP_ROW0: u32 = 480;
pub(crate) const GAP_ROW_END: u32 = 0xFC000 / 1280;
/// Buffer 1's pixel (x, y) in buffer 0's coordinates: 0x100000 = 819 rows of 1280 bytes
/// and 256 more, so (x + 128, y + 819) for x < 512 and (x - 512, y + 820) beyond.
pub(crate) const B1_ROW: u32 = 819;

/// 7-segment digits for the counters: bit 0..6 = a (top), b (top right), c (bottom
/// right), d (bottom), e (bottom left), f (top left), g (middle).
pub(crate) const SEG_DIGITS: [u8; 10] = [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F];
/// Digit cell: 8 px wide, 14 px tall, 2 px strokes, 10 px advance.
pub(crate) const DIGIT_W: u32 = 8;
pub(crate) const DIGIT_H: u32 = 14;
pub(crate) const DIGIT_ADV: u32 = 10;
pub(crate) const LINE_ADV: u32 = 18;
/// Counters' colour (white) and backing (black).
pub(crate) const COUNTER_FG: u32 = 0x7FFF;
pub(crate) const COUNTER_BG: u32 = 0x0000;

// ------------------------------------------------------------------ textures

/// One bitmap header of DESCENT.PIG (registered layout, see `ascent_formats::pig`).
#[derive(Clone, Copy)]
struct BmHdr {
    width: u16,
    height: u16,
    flags: u8,
    offset: u32,
}

/// DESCENT.PIG bitmap by bitmap: the 26 KB of headers are kept; the bitmap data (4.9 MB)
/// is held in memory when the heap has room for it with `PIG_KEEP_SPARE` to spare,
/// otherwise a bitmap's bytes are read with one or two DOS reads when a texture needs
/// it. The reads cost Carc's P166 about 11 ms per texture (open, seek, read on a real
/// disk), and textures built mid-game (a new robot type, a door frame) put that into the
/// frame: 250-400 ms hitches in his test 22 log.
pub(crate) struct PigFile {
    path: String,
    /// Where the bitmap data starts in the file.
    base: u32,
    hdr: Vec<BmHdr>,
    /// The file from `base` to its end, when kept in memory.
    data: Option<Vec<u8>>,
}

/// What the heap must still have after the PIG's data is taken into memory (the level,
/// the resample cache, textures, the screens): below this the data stays on disk.
const PIG_KEEP_SPARE: usize = 12 * 1024 * 1024;

const RLE: u8 = 8;
const RLE_BIG: u8 = 32;
const SUPER_TRANSPARENT_FLAG: u8 = 2;

impl PigFile {
    pub(crate) fn open(path: &str) -> Result<PigFile, String> {
        let err = |e: u16| format!("{}: DOS error {}", path, e);
        let head = dosfile::read_range(path, 0, 4).map_err(err)?;
        let start = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        if start < 8 || start > 8 * 1024 * 1024 {
            return Err(format!("{}: not a registered PIG (data start {})", path, start));
        }
        let counts = dosfile::read_range(path, start, 8).map_err(err)?;
        let nb = u32::from_le_bytes([counts[0], counts[1], counts[2], counts[3]]);
        let ns = u32::from_le_bytes([counts[4], counts[5], counts[6], counts[7]]);
        if nb == 0 || nb > 8192 || ns > 8192 {
            return Err(format!("{}: {} bitmaps, {} sounds: not a PIG", path, nb, ns));
        }
        let raw = dosfile::read_range(path, start + 8, nb * 17).map_err(err)?;
        let hdr = raw
            .chunks_exact(17)
            .map(|e| BmHdr {
                width: u16::from(e[9]) + if e[8] & 0x80 != 0 { 256 } else { 0 },
                height: u16::from(e[10]),
                flags: e[11],
                offset: u32::from_le_bytes([e[13], e[14], e[15], e[16]]),
            })
            .collect();
        let base = start + 8 + nb * 17 + ns * 20;
        let size = dosfile::file_size(path).map_err(err)?;
        let data_len = size.saturating_sub(base) as usize;
        let free = crate::heap_stats().1;
        let data = if data_len > 0 && free > data_len + PIG_KEEP_SPARE {
            match dosfile::read_range(path, base, data_len as u32) {
                Ok(v) => Some(v),
                Err(e) => {
                    println!("  view: {}: reading its {} KB failed (DOS error {}); textures come from the disk", path, data_len / 1024, e);
                    None
                }
            }
        } else {
            None
        };
        if data.is_some() {
            println!("  view: {}: {} bitmaps, {} KB of data kept in memory (textures build without the disk)", path, nb, data_len / 1024);
        } else {
            println!("  view: {}: {} bitmaps, {} KB of data left on disk ({} KB of heap free; a texture built mid-game costs a disk read)", path, nb, data_len / 1024, free / 1024);
        }
        Ok(PigFile { path: String::from(path), base, hdr, data })
    }

    /// Bytes `[at, at + len)` of the file: from memory when the data is kept.
    fn read(&self, at: u32, len: u32) -> Option<Vec<u8>> {
        match &self.data {
            Some(d) => {
                let s = at.checked_sub(self.base)? as usize;
                d.get(s..s.checked_add(len as usize)?).map(|b| b.to_vec())
            }
            None => dosfile::read_range(&self.path, at, len).ok(),
        }
    }

    /// No PIG at all (every texture missing): for a run without data.
    pub(crate) fn empty() -> PigFile {
        PigFile { path: String::new(), base: 0, hdr: Vec::new(), data: None }
    }

    #[allow(dead_code)]
    pub(crate) fn bitmaps(&self) -> usize {
        self.hdr.len()
    }

    /// Bitmap `i` as `width * height` palette indices, plus its flags.
    fn pixels(&self, i: usize) -> Option<(Vec<u8>, usize, usize, u8)> {
        let h = *self.hdr.get(i)?;
        let (w, ht) = (usize::from(h.width), usize::from(h.height));
        let at = self.base + h.offset;
        if h.flags & RLE == 0 {
            let px = self.read(at, (w * ht) as u32)?;
            return Some((px, w, ht, h.flags));
        }
        let size = self.read(at, 4)?;
        let total = u32::from_le_bytes([size[0], size[1], size[2], size[3]]).max(4).min(1 << 20);
        let data = self.read(at, total)?;
        let big = h.flags & RLE_BIG != 0;
        let mut pos = 4usize;
        let mut lens = Vec::with_capacity(ht);
        for _ in 0..ht {
            let n = if big {
                let v = usize::from(u16::from_le_bytes([*data.get(pos)?, *data.get(pos + 1)?]));
                pos += 2;
                v
            } else {
                let v = usize::from(*data.get(pos)?);
                pos += 1;
                v
            };
            lens.push(n);
        }
        let mut out = Vec::with_capacity(w * ht);
        for n in lens {
            let line = data.get(pos..pos + n)?;
            pos += n;
            let before = out.len();
            let mut it = line.iter().copied();
            while let Some(b) = it.next() {
                if b & 0xE0 != 0xE0 {
                    out.push(b);
                    continue;
                }
                let run = usize::from(b & 0x1F);
                if run == 0 {
                    break;
                }
                let v = it.next()?;
                out.extend(core::iter::repeat(v).take(run));
            }
            out.resize(before + w, 0);
        }
        Some((out, w, ht, h.flags))
    }
}

/// Nearest-neighbour resample to 64 x 64 (Descent's non-64 bitmaps: model and sprite art).
fn to_tex_size(px: Vec<u8>, w: usize, h: usize) -> Vec<u8> {
    if w == TEX_SIZE && h == TEX_SIZE {
        return px;
    }
    let mut out = Vec::with_capacity(TEX_SIZE * TEX_SIZE);
    for y in 0..TEX_SIZE {
        for x in 0..TEX_SIZE {
            out.push(px.get((y * h / TEX_SIZE) * w + x * w / TEX_SIZE).copied().unwrap_or(0));
        }
    }
    out
}

pub(crate) struct Tex {
    /// 64 x 64 palette indices, row = v, column = u.
    pub(crate) px: Vec<u8>,
    pub(crate) transparent: bool,
}

/// The textures a frame can ask for, built on demand from the PIG file: walls (base tmap
/// with the rotated overlay composed in, as Descent's texmerge), door and wall-clip
/// frames, object bitmaps (`TexKey::bitmap`) and flat colours (`TexKey::flat`). An index
/// once given never changes (the resample cache keys on it).
pub(crate) struct Textures {
    pig: PigFile,
    /// `tmap -> game bitmap` (PIG index + 1), the HAM's table.
    tmaps: Vec<u16>,
    pub(crate) list: Vec<Tex>,
    map: BTreeMap<TexKey, Option<u16>>,
    /// `lut[level * 256 + index]`: A1R5G5B5 of palette `index` lit at fade level `level`
    /// (bit 15 set for opaque, 0 for the transparent index). The X1R5G5B5 object ignores
    /// bit 15; the alpha object leaves A = 0 pixels alone.
    pub(crate) lut: Vec<u16>,
    pub(crate) built: u32,
    pub(crate) missing: u32,
    pub(crate) build_us: u64,
}

impl Textures {
    pub(crate) fn new(pig: PigFile, tmaps: Vec<u16>, pal: &Palette) -> Textures {
        let mut lut = Vec::with_capacity(LIGHT_LEVELS * 256);
        for level in 0..LIGHT_LEVELS {
            for i in 0..256usize {
                let c = pal.fade[level][i];
                lut.push(if i == usize::from(TRANSPARENT) { 0 } else { 0x8000 | pal.rgb555(c) });
            }
        }
        Textures { pig, tmaps, list: Vec::new(), map: BTreeMap::new(), lut, built: 0, missing: 0, build_us: 0 }
    }

    fn game_bitmap(&self, game: u16) -> Option<(Vec<u8>, u8)> {
        let i = usize::from(game).checked_sub(1)?;
        let (px, w, h, flags) = self.pig.pixels(i)?;
        Some((to_tex_size(px, w, h), flags))
    }

    fn build(&self, key: TexKey) -> Option<Tex> {
        let pixels = if let Some(game) = key.as_bitmap() {
            self.game_bitmap(game)?.0
        } else if let Some(c) = key.as_flat() {
            alloc::vec![c; TEX_SIZE * TEX_SIZE]
        } else if key.as_external().is_some() {
            return None;
        } else {
            let game_of = |tmap: u16| self.tmaps.get(usize::from(tmap)).copied().filter(|&g| g != 0);
            let (mut px, _) = self.game_bitmap(game_of(key.base())?)?;
            if let Some(o) = key.overlay() {
                let (over, oflags) = self.game_bitmap(game_of(o)?)?;
                px = ascent_render::texture::compose(&px, &over, key.rotation(), oflags & SUPER_TRANSPARENT_FLAG != 0);
            }
            px
        };
        let transparent = pixels.contains(&TRANSPARENT);
        Some(Tex { px: pixels, transparent })
    }

    /// The texture's index, building it on first use (None: the key names nothing).
    pub(crate) fn get(&mut self, key: TexKey) -> Option<usize> {
        if let Some(&r) = self.map.get(&key) {
            return r.map(usize::from);
        }
        let t0 = clock::cheap_us();
        let r = self.build(key).map(|t| {
            self.list.push(t);
            (self.list.len() - 1) as u16
        });
        self.build_us += clock::cheap_us().wrapping_sub(t0);
        if r.is_some() {
            self.built += 1;
        } else {
            self.missing += 1;
        }
        self.map.insert(key, r);
        r.map(usize::from)
    }

    /// A texture of the caller's own under `key` (the exit sequence's terrain and
    /// satellite, `TexKey::external`), replacing what `key` had.
    pub(crate) fn insert(&mut self, key: TexKey, px: Vec<u8>) -> usize {
        let transparent = px.contains(&TRANSPARENT);
        match self.map.get(&key).copied().flatten() {
            Some(i) => {
                self.list[usize::from(i)] = Tex { px, transparent };
                usize::from(i)
            }
            None => {
                self.list.push(Tex { px, transparent });
                let i = self.list.len() - 1;
                self.map.insert(key, Some(i as u16));
                i
            }
        }
    }

    /// The index of a texture already built.
    #[allow(dead_code)]
    pub(crate) fn find(&self, key: TexKey) -> Option<usize> {
        self.map.get(&key).copied().flatten().map(usize::from)
    }

    pub(crate) fn see_through(&mut self, key: TexKey) -> bool {
        self.get(key).is_some_and(|i| self.list[i].transparent)
    }

    /// Builds every key of `keys` now; (built, missing) among them.
    pub(crate) fn prebuild(&mut self, keys: &[TexKey]) -> (u32, u32) {
        let (b0, m0) = (self.built, self.missing);
        for &k in keys {
            self.get(k);
        }
        (self.built - b0, self.missing - m0)
    }

    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }

    /// Forgets every texture (a new level: the old one's 1-2 MB go back to the heap; the
    /// indices restart, so the resample cache must be reset with it).
    pub(crate) fn clear(&mut self) {
        self.list.clear();
        self.map.clear();
    }
}

// ------------------------------------------------------------------ patches

/// A patch corner: view-space position, Descent texture coordinates, light 0..1.
#[derive(Clone, Copy)]
pub(crate) struct Pc {
    pub(crate) p: Vec3,
    pub(crate) u: f32,
    pub(crate) v: f32,
    pub(crate) l: f32,
}

impl Pc {
    /// Halfway to `o`: the bilinear patch's edge and centre points are plain averages
    /// (six flops each, against the 54 of a general bilinear interpolation).
    #[inline(always)]
    fn mid(self, o: Pc) -> Pc {
        Pc { p: (self.p + o.p).scale(0.5), u: (self.u + o.u) * 0.5, v: (self.v + o.v) * 0.5, l: (self.l + o.l) * 0.5 }
    }
}

/// The nine points of a QTM patch over the corners `c` (corner 0 at (s, t) = (0, 0), 1
/// at (1, 0), 2 at (1, 1), 3 at (0, 1)): k = column * 3 + row, column along s, row along
/// t, so CP0 = corner 0, CP6 = corner 1, CP8 = corner 2, CP2 = corner 3. The bilinear
/// patch's values at the half positions, as averages.
#[inline(always)]
pub(crate) fn nine(c: &[Pc; 4]) -> [Pc; 9] {
    let (m01, m32, m03, m12) = (c[0].mid(c[1]), c[3].mid(c[2]), c[0].mid(c[3]), c[1].mid(c[2]));
    [c[0], m03, c[3], m01, m01.mid(m32), m32, c[1], m12, c[2]]
}

/// The texel density (`Opts::density`, pixels per texel) as the split thresholds the
/// patch code compares against: `thr[i]` is the squared length on screen, in 12.4
/// units squared, from which a block has 2^(MIN_LOG2 + i + 1) texels a side. Texels per
/// block side = the largest power of two at or below pixels / density, 4..64 (density
/// 1.33: a texel covers 1.3..2.7 px; with SPLIT_PX, mostly 1.5..2). The texel stream is
/// the frame's cost (B.7): density buys speed.
#[derive(Clone, Copy)]
pub(crate) struct Density {
    thr: [i64; (MAX_LOG2 - MIN_LOG2) as usize],
}

impl Density {
    pub(crate) fn new(density: f32) -> Density {
        let mut thr = [0i64; (MAX_LOG2 - MIN_LOG2) as usize];
        for (i, t) in thr.iter_mut().enumerate() {
            let side = (2u32 << (MIN_LOG2 + i as u32)) as f32 * density;
            *t = (side * side * 256.0) as i64;
        }
        Density { thr }
    }

    /// log2 of the texels per block side for a squared length `px2` (12.4 squared).
    #[inline(always)]
    fn log2_for(&self, px2: i64) -> u32 {
        let mut l = MIN_LOG2;
        while l < MAX_LOG2 && self.thr[(l - MIN_LOG2) as usize] <= px2 {
            l += 1;
        }
        l
    }
}

/// f32 -> 12.4 fixed point, rounded to nearest, as `round_i32` does it but keeping the
/// whole integer (an i64 from the f64's bits), so a far-off projection can't wrap into
/// a plausible coordinate. Exact for |x| < 2^47.
#[inline(always)]
fn fix16(x: f32) -> i64 {
    const MAGIC: f64 = 6_755_399_441_055_744.0;
    (x as f64 * 16.0 + MAGIC).to_bits() as i64 - MAGIC.to_bits() as i64
}

/// Branchless min/max: a P5 compare-and-branch guesses, and a float compare also drains
/// the x87 pipeline for its status word.
#[inline(always)]
fn imin(a: i32, b: i32) -> i32 {
    b + ((a - b) & ((a - b) >> 31))
}

#[inline(always)]
fn imax(a: i32, b: i32) -> i32 {
    a - ((a - b) & ((a - b) >> 31))
}

/// f32 -> i32, rounded to nearest, without the x87 control-word dance Rust's saturating
/// `as i32` needs (fldcw twice plus three compares per conversion, 50+ cycles on a P5):
/// adding 1.5 * 2^52 in f64 leaves the integer in the low mantissa bits. Exact for
/// |x| < 2^51; anything bigger is garbage, so callers keep their ranges sane.
#[inline(always)]
pub(crate) fn round_i32(x: f32) -> i32 {
    (x as f64 + 6_755_399_441_055_744.0).to_bits() as i32
}

// ------------------------------------------------------------------ resample cache

/// What a resampled block depends on: the texture, the block size, the light level and
/// the patch's four (u, v) corners in 6.10 texels (the same camera gives the same bits).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CacheKey {
    pub(crate) tex: u16,
    pub(crate) lw: u8,
    pub(crate) lh: u8,
    pub(crate) lv: u8,
    pub(crate) uv: [i32; 8],
}

pub(crate) struct CacheEntry {
    key: CacheKey,
    /// The block: `len` dwords at `at` in the arena.
    at: u32,
    len: u32,
    /// Frame the block was last streamed in.
    last_used: u32,
}

/// Block sizes are w * h / 2 dwords with w, h powers of two from 4 to 64: 8 to 2048
/// dwords, nine classes, class = log2(dwords) - 3.
const POOL_CLASSES: usize = 9;

/// Texel blocks kept across frames: standing still, every patch is a hit and the
/// resample work goes away; moving, the blocks of the last two frames are kept within a
/// byte budget, older ones evicted when room is needed.
///
/// The blocks live in one arena taken from the heap once, handed out by size class from
/// free lists (a bump pointer while the arena is fresh). Before (tests 22-29) every block
/// was its own heap allocation: the allocator's first-fit walk over the holes a few
/// thousand blocks' churn leaves grew to 60-90 ms a frame in the emulator, and the churn
/// fragmented the heap for the textures and the engine as well.
pub(crate) struct Cache {
    pub(crate) map: BTreeMap<CacheKey, usize>,
    pub(crate) entries: Vec<Option<CacheEntry>>,
    pub(crate) free_slots: Vec<usize>,
    arena: Vec<u32>,
    /// Dwords of the arena handed out so far (never given back: freed chunks go to
    /// their class's list).
    top: usize,
    free: [Vec<u32>; POOL_CLASSES],
    pub(crate) bytes: usize,
    pub(crate) budget: usize,
    pub(crate) frame: u32,
    /// The frame the last eviction sweep ran in (one sweep per frame at most).
    pub(crate) swept: u32,
    pub(crate) hits: u32,
    pub(crate) misses: u32,
    pub(crate) evicted: u32,
    /// Blocks not cached because the budget was full of this frame's and the last one's.
    pub(crate) refused: u32,
}

/// Entries unused for this many frames go first when room is needed.
pub(crate) const CACHE_KEEP_FRAMES: u32 = 2;

impl Cache {
    /// A cache of `budget` bytes, taken from the heap now (none if the heap can't give
    /// it: every block then streams uncached).
    pub(crate) fn new(budget: usize) -> Cache {
        let mut arena = Vec::new();
        let budget = if budget > 0 && arena.try_reserve_exact(budget / 4).is_ok() {
            arena.resize(budget / 4, 0);
            budget / 4 * 4
        } else {
            0
        };
        Cache {
            map: BTreeMap::new(),
            entries: Vec::new(),
            free_slots: Vec::new(),
            arena,
            top: 0,
            free: Default::default(),
            bytes: 0,
            budget,
            frame: 0,
            swept: u32::MAX,
            hits: 0,
            misses: 0,
            evicted: 0,
            refused: 0,
        }
    }

    pub(crate) fn get(&mut self, key: &CacheKey) -> Option<usize> {
        match self.map.get(key) {
            Some(&i) => {
                self.hits += 1;
                if let Some(e) = &mut self.entries[i] {
                    e.last_used = self.frame;
                }
                Some(i)
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    pub(crate) fn data(&self, i: usize) -> &[u32] {
        match &self.entries[i] {
            Some(e) => &self.arena[e.at as usize..(e.at + e.len) as usize],
            None => &[],
        }
    }

    /// The size class of a key's block: 2^(lw + lh - 1) dwords, lw and lh 2..6. (Not a
    /// bit scan of the length: LLVM makes that a TZCNT, which the build's P5 audit rejects.)
    fn class(key: &CacheKey) -> Option<usize> {
        let c = key.lw as usize + key.lh as usize;
        (4..4 + POOL_CLASSES).contains(&c).then(|| c - 4)
    }

    /// Drops the entries not used in the last CACHE_KEEP_FRAMES frames.
    pub(crate) fn sweep(&mut self) {
        self.swept = self.frame;
        for i in 0..self.entries.len() {
            let old = matches!(&self.entries[i], Some(e) if e.last_used + CACHE_KEEP_FRAMES <= self.frame);
            if old {
                if let Some(e) = self.entries[i].take() {
                    self.map.remove(&e.key);
                    self.bytes -= e.len as usize * 4;
                    self.evicted += 1;
                    self.free_slots.push(i);
                    if let Some(c) = Self::class(&e.key) {
                        self.free[c].push(e.at);
                    }
                }
            }
        }
    }

    /// A chunk of `dwords` from the class's free list or the arena's top.
    fn take(&mut self, class: usize, dwords: usize) -> Option<u32> {
        if let Some(at) = self.free[class].pop() {
            return Some(at);
        }
        if self.top + dwords <= self.arena.len() {
            let at = self.top;
            self.top += dwords;
            return Some(at as u32);
        }
        None
    }

    /// Keeps `data` for `key` if the budget allows (after one sweep per frame).
    pub(crate) fn insert(&mut self, key: CacheKey, data: &[u32]) {
        let dwords = data.len();
        let Some(class) = Self::class(&key) else { return };
        if self.budget == 0 || dwords != 8 << class {
            return;
        }
        let mut at = self.take(class, dwords);
        if at.is_none() && self.swept != self.frame {
            self.sweep();
            at = self.take(class, dwords);
        }
        let Some(at) = at else {
            self.refused += 1;
            return;
        };
        self.arena[at as usize..at as usize + dwords].copy_from_slice(data);
        let e = CacheEntry { key, at, len: dwords as u32, last_used: self.frame };
        let i = match self.free_slots.pop() {
            Some(i) => {
                self.entries[i] = Some(e);
                i
            }
            None => {
                self.entries.push(Some(e));
                self.entries.len() - 1
            }
        };
        self.map.insert(key, i);
        self.bytes += dwords * 4;
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct FrameStats {
    pub(crate) faces: u32,
    /// Faces whose texture is unknown.
    pub(crate) skipped: u32,
    /// Patches sent to the chip.
    pub(crate) patches: u32,
    /// Patches split in four.
    pub(crate) splits: u32,
    /// Patches dropped as wholly off screen.
    pub(crate) culled: u32,
    /// Patches with a point clamped into the 12.4 range (split limit reached).
    pub(crate) clamped: u32,
    /// Patches clamped to the viewport's edge (after the edge splits).
    pub(crate) edge: u32,
    /// Splits forced by the swim budget alone, and the largest swim seen (1/100 px).
    pub(crate) swim_splits: u32,
    pub(crate) swim_max: u32,
    /// Splits forced by the light step alone.
    pub(crate) light_splits: u32,
    pub(crate) texel_dwords: u32,
    /// Microseconds in the parts of `patch`, from `settle`: the geometry (nine points
    /// averaged and projected, the split decisions, the cache key; split parents and
    /// culled patches included), the points and methods (setup), resampling, the texel
    /// stream, and the resample cache's insert. Measured with the TSC: a PTIMER read is
    /// a PCI read and the 8254 is four port accesses, and four of those per patch cost
    /// Carc's P166 about 20 ms a frame in tests 21-26.
    pub(crate) us_geo: u64,
    pub(crate) us_setup: u64,
    pub(crate) us_resample: u64,
    pub(crate) us_stream: u64,
    pub(crate) us_insert: u64,
    cy_geo: u64,
    cy_setup: u64,
    cy_resample: u64,
    cy_stream: u64,
    cy_insert: u64,
}

pub(crate) struct Draw<'a> {
    pub(crate) nv: &'a Nv1,
    /// One free-byte budget for the whole channel: CACHE1 is one queue shared by the
    /// subchannels, and the free count read on any of them is the same number. Four
    /// cached budgets (native16 on Carc's NV1, 2026-11-03) pushed up to four times what
    /// fit and the chip answered RUNOUT (PFIFO_INTR_0 0x10) at the first binds.
    pub(crate) free: u32,
    /// The back buffer being drawn (0 or 1).
    pub(crate) back: u32,
    pub(crate) vp: Viewport,
    /// 1 / pixels-per-texel (`Opts::density`).
    pub(crate) density: Density,
    /// `Opts::swim`.
    pub(crate) swim: f32,
    /// `Opts::light_step` as a light difference (levels / 32).
    pub(crate) light_step: f32,
    pub(crate) buf: Vec<u32>,
    pub(crate) st: FrameStats,
    pub(crate) cache: Cache,
}

impl Draw<'_> {
    pub(crate) fn sub(&self, alpha: bool) -> u32 {
        self.back * 2 + alpha as u32
    }

    pub(crate) fn project(&self, p: Vec3) -> (f32, f32) {
        let z = if p.z < 1e-4 { 1e-4 } else { p.z };
        let iz = 1.0 / z;
        (self.vp.cx + self.vp.fx * p.x * iz, self.vp.cy - self.vp.fy * p.y * iz)
    }

}

impl FrameStats {
    /// TSC cycles accumulated by `patch` become the `us_*` microseconds: once a frame.
    pub(crate) fn settle(&mut self) {
        let us = |cy: &mut u64| {
            let v = crate::ticks::tsc_us(*cy);
            *cy = 0;
            v
        };
        self.us_geo += us(&mut self.cy_geo);
        self.us_setup += us(&mut self.cy_setup);
        self.us_resample += us(&mut self.cy_resample);
        self.us_stream += us(&mut self.cy_stream);
        self.us_insert += us(&mut self.cy_insert);
    }
}

impl Draw<'_> {
    /// One bilinear patch: split, cull, or send as a QTM quad.
    pub(crate) fn patch(&mut self, tx: &Textures, c: &[Pc; 4], tex: usize, alpha: bool, depth: u32) {
        if self.nv.stuck.get() {
            return;
        }
        let tg = crate::ticks::rdtsc();
        // The 9 points: k = column * 3 + row, column along s (texels of a strip), row
        // along t (strips), so CP0 = (0,0), CP6 = (1,0), CP2 = (0,1), CP8 = (1,1).
        // Everything here runs for every patch, split parents and culled ones included,
        // and on Carc's P166 it was 70-85 us a patch (a third to a half of the frame,
        // tests 22-29): all f32 on the x87, where a min/max is a compare, a status-word
        // move and a branch, a root 70 cycles and a divide 39. So: the nine points are
        // averages, not bilerps; lengths stay squared; the curve-reach loop runs only for
        // a patch near an edge; the swim test divides twice, not six times.
        let pc = nine(c);
        // The nine points on screen in 12.4 (what the chip takes), clamped to the
        // COORD_LIMIT box; from here the bounds, the lengths and the edge tests are
        // integer work.
        const LIM: i32 = COORD_LIMIT as i32 * 16;
        let mut sc = [(0i32, 0i32); 9];
        let (mut zmin, mut zmax) = (f32::MAX, 0.0f32);
        // (Not i32::MAX/MIN: `imin`'s subtraction must not overflow.)
        let (mut xmin, mut xmax, mut ymin, mut ymax) = (1 << 30, -(1 << 30), 1 << 30, -(1 << 30));
        let mut out_of_range = false;
        for k in 0..9 {
            let q = &pc[k];
            let (x, y) = self.project(q.p);
            let (xl, yl) = (fix16(x), fix16(y));
            let mut xi = xl as i32;
            let mut yi = yl as i32;
            if xl > LIM as i64 || xl < -LIM as i64 || yl > LIM as i64 || yl < -LIM as i64 {
                out_of_range = true;
                xi = imax(imin(xl.clamp(-(1 << 30), 1 << 30) as i32, LIM), -LIM);
                yi = imax(imin(yl.clamp(-(1 << 30), 1 << 30) as i32, LIM), -LIM);
            }
            sc[k] = (xi, yi);
            zmin = zmin.min(q.p.z);
            zmax = zmax.max(q.p.z);
            xmin = imin(xmin, xi);
            xmax = imax(xmax, xi);
            ymin = imin(ymin, yi);
            ymax = imax(ymax, yi);
        }
        let (vw, vh) = (round_i32(self.vp.width * 16.0), round_i32(self.vp.height * 16.0));
        if xmax < 0 || xmin > vw || ymax < 0 || ymin > vh {
            self.st.culled += 1;
            self.st.cy_geo += crate::ticks::rdtsc().wrapping_sub(tg);
            return;
        }
        // Crossing the framebuffer's edge. Nothing on the chip bounds the drawing to the
        // screen as it is set up (canvas = the whole coordinate space, no clip region):
        // on Carc's NV1 (test 22) what a patch drew past column 639 came out at the left
        // of the next row, as the linear framebuffer address has it. The emulator model
        // stops at the surface's edge, so it never showed. Such a patch is split until it
        // is small, then clamped to the edge (`edge` below). The framebuffer's edges, not
        // the viewport's: in cockpit mode the view's bottom edge is crossed by most of
        // the floor, and the overflow below it stays inside the buffer's rows and is
        // covered by the art again (nvview.rs).
        // The chip walks a parabola through each row's and column's three points, and
        // with perspective the middle point is not midway on screen, so the curve
        // overshoots the end points by up to |p0 - 2 p1 + p2| / 8 (a near patch whose
        // points lie at x = 500, 630, 640 peaks at 647). The extent that counts as
        // crossing is the curve's, not the points': Carc's test 25 screen still had a
        // strip of the right side down the left edge with the points-only test; test 27's
        // curve test cleared it (build 30 on his card).
        // |a - 2b + c| is at most twice the points' span, so the reach is within a quarter
        // of the box: a patch further than that from every edge needs no curve test.
        const FW: i32 = FB_WIDTH as i32 * 16;
        const FH: i32 = FB_HEIGHT as i32 * 16;
        let (rx, ry) = ((xmax - xmin) >> 2, (ymax - ymin) >> 2);
        let crossing = if xmin - rx >= 0 && xmax + rx <= FW && ymin - ry >= 0 && ymax + ry <= FH {
            false
        } else {
            let (mut cxmin, mut cxmax, mut cymin, mut cymax) = (xmin, xmax, ymin, ymax);
            for i in 0..3 {
                for (a, b, c) in [(sc[i], sc[3 + i], sc[6 + i]), (sc[3 * i], sc[3 * i + 1], sc[3 * i + 2])] {
                    let ox = (a.0 - 2 * b.0 + c.0).abs() >> 3;
                    let oy = (a.1 - 2 * b.1 + c.1).abs() >> 3;
                    cxmin = imin(cxmin, imin(a.0, c.0) - ox);
                    cxmax = imax(cxmax, imax(a.0, c.0) + ox);
                    cymin = imin(cymin, imin(a.1, c.1) - oy);
                    cymax = imax(cymax, imax(a.1, c.1) + oy);
                }
            }
            cxmin < 0 || cxmax > FW || cymin < 0 || cymax > FH
        };
        // Block size from the patch's edges on screen: s along CP0-CP6 / CP2-CP8, t along
        // CP0-CP2 / CP6-CP8. Squared lengths in 12.4 squared throughout: every use is a
        // comparison.
        let dist2 = |a: (i32, i32), b: (i32, i32)| {
            let (dx, dy) = ((a.0 - b.0) as i64, (a.1 - b.1) as i64);
            dx * dx + dy * dy
        };
        let ws2 = dist2(sc[0], sc[6]).max(dist2(sc[2], sc[8]));
        let hs2 = dist2(sc[0], sc[2]).max(dist2(sc[6], sc[8]));
        let len2 = ws2.max(hs2);
        const SPLIT2: i64 = (SPLIT_PX * 16.0 * SPLIT_PX * 16.0) as i64;
        const EDGE2: i64 = (EDGE_SPLIT_PX * 16.0 * EDGE_SPLIT_PX * 16.0) as i64;
        let big = len2 > SPLIT2;
        // Texture swim: along a straight edge from depth z1 to z2 the true texel position
        // goes as 1 / (1 + t (r - 1)), r = z2 / z1; the chip walks the parabola through
        // t = 0, 1/2, 1 instead. Its worst miss, scaled to the patch's longest edge, is the
        // swim in pixels (r = 3 over 96 px: 6.7 px; r = 1.5: 0.8 px). Evaluated at
        // t = 1/4 and 3/4, near where the miss peaks. With d = (r - 1) / 4 the four
        // values are 1 / (1 + k d), k = 1..4: one reciprocal of the product gives them all.
        let steep = if zmin > 0.0 && zmax > zmin * 1.05 {
            let d = (zmax - zmin) / (4.0 * zmin);
            let (a, b, cc, dd) = (1.0 + d, 1.0 + 2.0 * d, 1.0 + 3.0 * d, 1.0 + 4.0 * d);
            let inv = 1.0 / (a * b * cc * dd);
            let (f25, f50, f75, f100) = (b * cc * dd * inv, a * cc * dd * inv, a * b * dd * inv, a * b * cc * inv);
            // The parabola through (0, 1), (1/2, f50), (1, f100) at t = 1/4 and 3/4.
            let q25 = 0.375 + 0.75 * f50 - 0.125 * f100;
            let q75 = -0.125 + 0.75 * f50 + 0.375 * f100;
            // miss = max |f - q| / (1 - f100); swim = miss * len; compared squared, in
            // 12.4 squared like len2.
            let num = (f25 - q25).abs().max((f75 - q75).abs());
            let den = 1.0 - f100;
            let swim2 = num * num * len2 as f32;
            let budget2 = self.swim * self.swim * 256.0 * den * den;
            let max2 = (self.st.swim_max as f32) * (self.st.swim_max as f32) * den * den;
            if swim2 * (10_000.0 / 256.0) > max2 {
                self.st.swim_max = (ascent_render::math::sqrt(swim2 * (1.0 / 256.0)) / den * 100.0) as u32;
            }
            swim2 > budget2
        } else {
            false
        };
        if steep && !big && !out_of_range {
            self.st.swim_splits += 1;
        }
        // Flat lighting per patch: split while the corners' light differs by more than the
        // allowed step and the patch is big enough for a step to show.
        let (lmin, lmax) = c.iter().fold((1.0f32, 0.0f32), |(a, b), q| (a.min(q.l), b.max(q.l)));
        let lit = self.light_step > 0.0 && lmax - lmin > self.light_step && len2 > 16 * 16 * 256;
        if lit && !big && !out_of_range && !steep {
            self.st.light_splits += 1;
        }
        let steep = steep || lit;
        let edge = crossing && len2 > EDGE2;
        if (out_of_range || steep || big || edge) && depth < MAX_DEPTH {
            self.st.splits += 1;
            self.st.cy_geo += crate::ticks::rdtsc().wrapping_sub(tg);
            // Sub-patch (a, b) covers s in [a/2, (a+1)/2], t in [b/2, (b+1)/2]; its corners
            // are the parent's points, so shared edges match exactly.
            for a in 0..2usize {
                for b in 0..2usize {
                    let at = |si: usize, ti: usize| pc[si * 3 + ti];
                    let sub = [at(a, b), at(a + 1, b), at(a + 1, b + 1), at(a, b + 1)];
                    self.patch(tx, &sub, tex, alpha, depth + 1);
                }
            }
            return;
        }
        if out_of_range {
            // Already clamped to the COORD_LIMIT box above (split limit reached).
            self.st.clamped += 1;
        }
        if crossing {
            // Clamp the four corners to the edge and make the patch flat between them:
            // the chip walks a parabola through each row's three points, and a parabola
            // through clamped points can still overshoot the edge (600, 640, 640 peaks at
            // 645). Collinear, evenly spaced points keep it straight. The texture is
            // affine over the patch, which at EDGE_SPLIT_PX or less is not visible.
            self.st.edge += 1;
            // One 12.4 step inside the exclusive edge.
            let cl = |p: (i32, i32)| (imin(imax(p.0, 0), FW - 1), imin(imax(p.1, 0), FH - 1));
            let (c00, c10, c01, c11) = (cl(sc[0]), cl(sc[6]), cl(sc[2]), cl(sc[8]));
            let mid = |a: (i32, i32), b: (i32, i32)| ((a.0 + b.0) >> 1, (a.1 + b.1) >> 1);
            let top = [c00, mid(c00, c10), c10];
            let bot = [c01, mid(c01, c11), c11];
            for si in 0..3 {
                sc[si * 3] = top[si];
                sc[si * 3 + 1] = mid(top[si], bot[si]);
                sc[si * 3 + 2] = bot[si];
            }
        }
        let (lw, lh) = (self.density.log2_for(ws2), self.density.log2_for(hs2));
        let (w, h) = (1usize << lw, 1usize << lh);
        let light = (c[0].l + c[1].l + c[2].l + c[3].l) * 0.25;
        let lv = light_level(light);
        let fix = |x: f32| round_i32(x * (TEX_SIZE as f32 * 1024.0));
        let key = CacheKey {
            tex: tex as u16,
            lw: lw as u8,
            lh: lh as u8,
            lv: lv as u8,
            uv: [fix(c[0].u), fix(c[0].v), fix(c[1].u), fix(c[1].v), fix(c[2].u), fix(c[2].v), fix(c[3].u), fix(c[3].v)],
        };

        let sub = self.sub(alpha);
        let nv = self.nv;
        let free = &mut self.free;
        let ta = crate::ticks::rdtsc();
        self.st.cy_geo += ta.wrapping_sub(tg);
        nv.m(free, sub, 0x304, 0x8888_0000 | lw << 4 | lh);
        for (k, &(x, y)) in sc.iter().enumerate() {
            nv.m(free, sub, 0x350 + 4 * k as u32, (y as u32 & 0xFFFF) << 16 | (x as u32 & 0xFFFF));
        }
        let tb = crate::ticks::rdtsc();
        // A block resampled in the last frames for the same key is streamed as it is.
        if let Some(i) = self.cache.get(&key) {
            let data = self.cache.data(i);
            nv.stream(free, sub, data);
            let td = crate::ticks::rdtsc();
            self.st.cy_setup += tb.wrapping_sub(ta);
            self.st.cy_stream += td.wrapping_sub(tb);
            self.st.patches += 1;
            self.st.texel_dwords += data.len() as u32;
            return;
        }
        // Resample: texel (i, j) samples the texture at the patch's (u, v) for
        // s = (i + 1/2) / W, t = (j + 1/2) / H. The DOS texture-mapper way: u and v as
        // 6.10 fixed texels packed in one register (v in the high half), one add per
        // texel; a wrap of u past 64 leaks 1/1024 texel into v, invisible. Raw pointers:
        // the i386 has six registers, and the checked version spilled on every texel.
        let t8 = &tx.list[tex].px;
        let lut = &tx.lut[lv * 256..lv * 256 + 256];
        debug_assert!(t8.len() == TEX_SIZE * TEX_SIZE && lut.len() == 256);
        let inv_w = 1.0 / w as f32;
        let dwords = w * h / 2;
        self.buf.clear();
        self.buf.reserve(dwords);
        // SAFETY: u32 needs no drop and the loop below writes all `dwords` before any read.
        unsafe { self.buf.set_len(dwords) };
        let mut op = self.buf.as_mut_ptr();
        let (tp, lp) = (t8.as_ptr(), lut.as_ptr());
        for j in 0..h {
            let t = (j as f32 + 0.5) / h as f32;
            let (ul, vl) = (c[0].u + (c[3].u - c[0].u) * t, c[0].v + (c[3].v - c[0].v) * t);
            let (ur, vr) = (c[1].u + (c[2].u - c[1].u) * t, c[1].v + (c[2].v - c[1].v) * t);
            let (du, dv) = ((ur - ul) * inv_w, (vr - vl) * inv_w);
            let mut uv = fix(vl + dv * 0.5).wrapping_shl(16).wrapping_add(fix(ul + du * 0.5)) as u32;
            let duv = fix(dv).wrapping_shl(16).wrapping_add(fix(du)) as u32;
            // SAFETY: every index is masked to 0..4096 (texture) / 0..256 (LUT); `op` walks
            // exactly `w * h / 2` dwords of a buffer sized to that above.
            unsafe {
                for _ in 0..w / 2 {
                    let i0 = ((uv >> 20) & 0xFC0 | (uv >> 10) & 0x3F) as usize;
                    uv = uv.wrapping_add(duv);
                    let i1 = ((uv >> 20) & 0xFC0 | (uv >> 10) & 0x3F) as usize;
                    uv = uv.wrapping_add(duv);
                    let c0 = *lp.add(*tp.add(i0) as usize) as u32;
                    let c1 = *lp.add(*tp.add(i1) as usize) as u32;
                    *op = c1 << 16 | c0;
                    op = op.add(1);
                }
            }
        }
        let tc = crate::ticks::rdtsc();
        nv.stream(free, sub, &self.buf);
        let td = crate::ticks::rdtsc();
        self.cache.insert(key, &self.buf);
        let te = crate::ticks::rdtsc();
        self.st.cy_setup += tb.wrapping_sub(ta);
        self.st.cy_resample += tc.wrapping_sub(tb);
        self.st.cy_stream += td.wrapping_sub(tc);
        self.st.cy_insert += te.wrapping_sub(td);
        self.st.patches += 1;
        self.st.texel_dwords += self.buf.len() as u32;
    }

    /// A screen-aligned quad of `w` x `h` pixels at (x, y) with a ready `2^lw` x `2^lh`
    /// texel block (the HUD tiles): SubdivideIn, the nine points on the rectangle, the
    /// block as it is. `alpha`: through the A1R5G5B5 object (A = 0 texels leave the scene).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn block_quad(&mut self, x: u32, y: u32, w: u32, h: u32, lw: u32, lh: u32, data: &[u32], alpha: bool) {
        if self.nv.stuck.get() {
            return;
        }
        let sub = self.sub(alpha);
        let nv = self.nv;
        let free = &mut self.free;
        nv.m(free, sub, 0x304, 0x8888_0000 | lw << 4 | lh);
        for si in 0..3u32 {
            for ti in 0..3u32 {
                let (px, py) = (x * 16 + si * w * 8, y * 16 + ti * h * 8);
                nv.m(free, sub, 0x350 + 4 * (si * 3 + ti), (py & 0xFFFF) << 16 | (px & 0xFFFF));
            }
        }
        nv.stream(free, sub, data);
        self.st.patches += 1;
        self.st.texel_dwords += data.len() as u32;
    }

    /// One chip blit in buffer 0's coordinates (ControlPointIn, ControlPointOut, Size).
    pub(crate) fn blit(&mut self, sx: u32, sy: u32, dx: u32, dy: u32, w: u32, h: u32) {
        let nv = self.nv;
        nv.m(&mut self.free, SUB_BLIT, 0x300, sy << 16 | sx);
        nv.m(&mut self.free, SUB_BLIT, 0x304, dy << 16 | dx);
        nv.m(&mut self.free, SUB_BLIT, 0x308, h << 16 | w);
    }

    /// A blit from buffer 0's off-screen rows to (x, y) of `buffer` (split at x = 512 for
    /// buffer 1, so no coordinate passes column 639).
    pub(crate) fn blit_to(&mut self, buffer: u32, sx: u32, sy: u32, x: u32, y: u32, w: u32, h: u32) {
        if buffer == 0 {
            self.blit(sx, sy, x, y, w, h);
            return;
        }
        if x < 512 {
            let w1 = w.min(512 - x);
            self.blit(sx, sy, x + 128, y + B1_ROW, w1, h);
        }
        if x + w > 512 {
            let xs = x.max(512);
            self.blit(sx + (xs - x), sy, xs - 512, y + B1_ROW + 1, x + w - xs, h);
        }
    }

    /// A solid rectangle through the buffer's RECT object: Point (0x400) then Size (0x404).
    pub(crate) fn rect(&mut self, x: u32, y: u32, w: u32, h: u32) {
        let sub = 4 + self.back;
        let nv = self.nv;
        nv.m(&mut self.free, sub, 0x400, y << 16 | x);
        nv.m(&mut self.free, sub, 0x404, h << 16 | w);
    }

    pub(crate) fn rect_color(&mut self, c: u32) {
        let sub = 4 + self.back;
        let nv = self.nv;
        nv.m(&mut self.free, sub, 0x304, c);
    }

    /// Digits, '.' and ' ' as 7-segment glyphs at (x, y), on a black backing.
    pub(crate) fn counter(&mut self, x: u32, y: u32, text: &[u8]) {
        self.rect_color(COUNTER_BG);
        self.rect(x.saturating_sub(2), y.saturating_sub(2), text.len() as u32 * DIGIT_ADV + 2, DIGIT_H + 4);
        self.rect_color(COUNTER_FG);
        let mut cx = x;
        for &ch in text {
            if ch == b'.' {
                self.rect(cx + 3, y + DIGIT_H - 2, 2, 2);
            } else if ch.is_ascii_digit() {
                let segs = SEG_DIGITS[usize::from(ch - b'0')];
                let (w, h, m) = (DIGIT_W, DIGIT_H, DIGIT_H / 2);
                for (bit, (sx, sy, sw, sh)) in [
                    (0, (0, 0, w, 2)),             // a
                    (1, (w - 2, 0, 2, m + 1)),     // b
                    (2, (w - 2, m - 1, 2, m + 1)), // c
                    (3, (0, h - 2, w, 2)),         // d
                    (4, (0, m - 1, 2, m + 1)),     // e
                    (5, (0, 0, 2, m + 1)),         // f
                    (6, (0, m - 1, w, 2)),         // g
                ] {
                    if segs & (1 << bit) != 0 {
                        self.rect(cx + sx, y + sy, sw, sh);
                    }
                }
            }
            cx += DIGIT_ADV;
        }
    }

    /// A face from the render list: the quad's four corners, or a near-clipped polygon
    /// fanned into quads (the last one a triangle with a repeated corner).
    pub(crate) fn face(&mut self, tx: &Textures, verts: &[ScreenVertex], tex: usize, alpha: bool) {
        let vp = self.vp;
        let pc = |v: &ScreenVertex| Pc {
            p: vec3((v.x - vp.cx) * v.z / vp.fx, (vp.cy - v.y) * v.z / vp.fy, v.z),
            u: v.u,
            v: v.v,
            l: v.light,
        };
        let n = verts.len();
        if n < 3 {
            return;
        }
        let mut i = 1;
        while i + 1 < n {
            let d = if i + 2 < n { i + 2 } else { i + 1 };
            let c = [pc(&verts[0]), pc(&verts[i]), pc(&verts[i + 1]), pc(&verts[d])];
            self.patch(tx, &c, tex, alpha, 0);
            i += 2;
        }
    }
}

/// What a texel costs on this CPU: the resample inner loop over a 64x64 texture, 64 K
/// texel pairs, and 4096 fixed-point conversions, timed on `clock`. Logged once so a
/// real-machine log says how the emulator's numbers relate to a P166's.
pub(crate) fn bench(nv: &Nv1, tex: &Textures) {
    let Some(t) = tex.list.first() else { return };
    let mut buf = alloc::vec![0u32; 64 * 1024];
    let (tp, lp) = (t.px.as_ptr(), tex.lut.as_ptr());
    let t0 = clock::now_us(nv);
    let mut uv = 0x0000_0200u32;
    let duv = 0x0006_8355u32;
    let mut op = buf.as_mut_ptr();
    unsafe {
        for _ in 0..buf.len() {
            let i0 = ((uv >> 20) & 0xFC0 | (uv >> 10) & 0x3F) as usize;
            uv = uv.wrapping_add(duv);
            let i1 = ((uv >> 20) & 0xFC0 | (uv >> 10) & 0x3F) as usize;
            uv = uv.wrapping_add(duv);
            let c0 = *lp.add(*tp.add(i0) as usize) as u32;
            let c1 = *lp.add(*tp.add(i1) as usize) as u32;
            *op = c1 << 16 | c0;
            op = op.add(1);
        }
    }
    let t1 = clock::now_us(nv);
    let mut acc = 0i32;
    let mut x = 0.37f32;
    for _ in 0..4096 {
        acc = acc.wrapping_add(round_i32(x * 65536.0));
        x += 1.013;
    }
    let t2 = clock::now_us(nv);
    println!("  bench: {} texels resampled in {} us ({} ns/texel), 4096 float->int in {} us (checksum {}, {})",
        buf.len() * 2, t1 - t0, (t1 - t0) * 1000 / (buf.len() as u64 * 2), t2 - t1, acc, core::hint::black_box(buf[777]));
}

/// Waits for the FIFO to drain and PGRAPH to go idle, servicing traps meanwhile. Quiet.
pub(crate) fn wait_idle(nv: &Nv1) -> bool {
    for _ in 0..4_000_000u32 {
        if nv.rd(nv1::PFIFO_CACHE1_GET) == nv.rd(nv1::PFIFO_CACHE1_PUT) && nv.rd(nv1::PGRAPH_STATUS) == 0 {
            return true;
        }
        nv.service(0, 0);
    }
    false
}


/// Context bit 7 (`CTX_USER_CLIP`, nv1_ref.h): the object draws inside ABS_UCLIP only.
/// The D3D HAL sets it on every texture object (W17). Only with `/UCLIP` (`chip_clip`).
pub(crate) const CTX_USER_CLIP: u32 = 1 << 7;

/// Whether the QTM objects carry `CTX_USER_CLIP` and the chip's user clip confines the
/// scene (`/UCLIP`). Off by default: on Carc's NV1 (native20/21, 2026-11-06) the QTMs
/// with the bit drew nothing at all, with ABS_UCLIP written as the whole screen, while
/// the RECTs without it drew the counters; no trap, no error, every patch accepted. The
/// model clips to the rectangle as written, so the emulator never showed it. Until the
/// real recipe is known the contexts are native17's (plain, proven on the chip) and the
/// clipping is done in software (nvview.rs: the art goes back over the overflow).
/// `/CANVAS`: `PGRAPH_CANVAS_MAX` is written as the screen (640 x 480) instead of NVRM's
/// whole coordinate space. If the chip clips its drawing to the canvas, that stops the
/// right-edge wrap for free; unverified on silicon, so a switch for Carc to try (the
/// software edge clip runs regardless).
pub(crate) fn canvas_clip() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering};
    static STATE: AtomicU8 = AtomicU8::new(0);
    match STATE.load(Ordering::Relaxed) {
        0 => {
            let on = crate::dos::cmdline().split_whitespace().any(|t| t == "/CANVAS");
            STATE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        s => s == 2,
    }
}

pub(crate) fn chip_clip() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering};
    static STATE: AtomicU8 = AtomicU8::new(0);
    match STATE.load(Ordering::Relaxed) {
        0 => {
            let on = crate::dos::cmdline().split_whitespace().any(|t| t == "/UCLIP");
            STATE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        s => s == 2,
    }
}

/// How many of a 16 x 12 grid of pixels inside a rectangle of `buffer` are not black,
/// read back from VRAM through PDFB: whether a frame's pixels reached memory. The log
/// cannot see the screen; this can (native20 sent every patch and showed black).
pub(crate) fn census(nv: &Nv1, buffer: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> (u32, u32) {
    let (mut lit, mut n) = (0u32, 0u32);
    for j in 0..12u32 {
        for i in 0..16u32 {
            let x = x0 + (x1 - x0) * (2 * i + 1) / 32;
            let y = y0 + (y1 - y0) * (2 * j + 1) / 24;
            let off = (y * FB_WIDTH * 2 + x * 2) & !3;
            if nv.rd(nv1::PDFB + buffer * 0x10_0000 + off) & 0x7FFF_7FFF != 0 {
                lit += 1;
            }
            n += 1;
        }
    }
    (lit, n)
}

/// The objects' RAMHT entries: (handle, context). The six drawing objects, then the two
/// blit candidates (`H_BLIT`).
pub(crate) fn object_table() -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = (0..6u32)
        .map(|i| (H_FLY[i as usize], if i < 4 { nv1::ctx_plain(nv1::DEV_QTM, i / 2, i % 2 == 1) | if chip_clip() { CTX_USER_CLIP } else { 0 } } else { nv1::ctx_plain(DEV_RECT, i - 4, false) }))
        .collect();
    v.push((H_BLIT[0], nv1::ctx_plain(DEV_BLIT, 0, false)));
    v.push((H_BLIT[1], DEV_BLIT << 16 | 0x8000 | 0x30));
    v
}

/// Whether the chip's blit copies (`/NOBLIT`: never try). Binds each `H_BLIT` candidate on
/// `SUB_BLIT`, copies a 16-pixel pattern from the gap's test row into both buffers (the
/// bottom row, under the cockpit art, which the next frame puts back) and reads them back
/// through PDFB. Returns the working handle's index, logged either way.
pub(crate) fn blit_probe(nv: &Nv1, free: &mut u32) -> Option<usize> {
    if crate::dos::cmdline().split_whitespace().any(|t| t.eq_ignore_ascii_case("/NOBLIT")) {
        println!("  blit: off (/NOBLIT): the cockpit art goes through PDFB");
        return None;
    }
    let test_row = GAP_ROW_END - 2;
    let pat = |k: u32| (0x1234_0567u32.wrapping_mul(k + 1) ^ 0x0A5A_05A5) & 0x7FFF_7FFF;
    let (y, x1) = (FB_HEIGHT - 1, 504u32);
    for (i, &h) in H_BLIT.iter().enumerate() {
        for k in 0..8u32 {
            nv.wr(nv1::PDFB + test_row * 1280 + k * 4, pat(k + 8 * i as u32));
        }
        let mut d_free = *free;
        nv.m(&mut d_free, SUB_BLIT, 0, h);
        // Buffer 0 at (0, y); buffer 1 at (x1, y), across the x = 512 split.
        nv.m(&mut d_free, SUB_BLIT, 0x300, test_row << 16);
        nv.m(&mut d_free, SUB_BLIT, 0x304, y << 16);
        nv.m(&mut d_free, SUB_BLIT, 0x308, 1 << 16 | 16);
        nv.m(&mut d_free, SUB_BLIT, 0x300, test_row << 16);
        nv.m(&mut d_free, SUB_BLIT, 0x304, (y + B1_ROW) << 16 | (x1 + 128));
        nv.m(&mut d_free, SUB_BLIT, 0x308, 1 << 16 | (512 - x1));
        nv.m(&mut d_free, SUB_BLIT, 0x300, test_row << 16 | (512 - x1));
        nv.m(&mut d_free, SUB_BLIT, 0x304, (y + B1_ROW + 1) << 16);
        nv.m(&mut d_free, SUB_BLIT, 0x308, 1 << 16 | (16 - (512 - x1)));
        *free = d_free;
        let idle = wait_idle(nv);
        let b0 = (0..8u32).filter(|&k| nv.rd(nv1::PDFB + y * 1280 + k * 4) & 0x7FFF_7FFF == pat(k + 8 * i as u32)).count();
        let b1 = (0..8u32).filter(|&k| nv.rd(nv1::PDFB + 0x10_0000 + y * 1280 + x1 * 2 + k * 4) & 0x7FFF_7FFF == pat(k + 8 * i as u32)).count();
        println!("  blit: candidate {} (context {:#x}): {} of 8 dwords right in buffer 0, {} of 8 in buffer 1 (across the split){}; traps {}",
            i, if i == 0 { nv1::ctx_plain(DEV_BLIT, 0, false) } else { DEV_BLIT << 16 | 0x8030 }, b0, b1, if idle { "" } else { ", chip NOT idle" }, nv.traps.get());
        if b0 == 8 && b1 == 8 {
            println!("  blit: the cockpit art is copied on the chip from VRAM rows {}..{}", GAP_ROW0, GAP_ROW_END);
            return Some(i);
        }
    }
    println!("  blit: no candidate copied; the cockpit art goes through PDFB as before");
    None
}

/// Binds the six objects on subchannels 0..5 and sends each its colour format once
/// (a software method the chip traps; serviced). Returns the free budget and whether
/// the binds drained.
pub(crate) fn bind_objects(nv: &Nv1) -> (u32, bool) {
    let mut free = 0u32;
    for i in 0..6u32 {
        nv.m(&mut free, i, 0, H_FLY[i as usize]);
        nv.m(&mut free, i, 0x300, if i >= 4 { FMT_X17R5G5B5 } else if i % 2 == 1 { FMT_A1R5G5B5_P2 } else { FMT_X1R5G5B5_P2 });
    }
    // The blit: bound only (its 0x300 is ControlPointIn, not a format).
    nv.m(&mut free, SUB_BLIT, 0, H_BLIT[0]);
    let bound = nv.drain("bind four QTM objects and two RECTs");
    (free, bound)
}

/// Both 640x480 buffers black through PDFB (only the buffers: RAMIN lives at the top of
/// VRAM, Carc's native16). Returns the microseconds it took (the PCI write rate).
pub(crate) fn clear_buffers(nv: &Nv1) -> u64 {
    let tz = clock::now_us(nv);
    for base in [0u32, 0x10_0000] {
        for off in (0..FB_WIDTH * FB_HEIGHT * 2).step_by(4) {
            nv.wr(nv1::PDFB + base + off, 0);
        }
    }
    clock::now_us(nv) - tz
}

/// Formats `v` as digits for the counters (`decimal`: one decimal place). Returns the length.
pub(crate) fn digits(v: u32, buf: &mut [u8; 8], decimal: bool) -> usize {
    let mut n = 0;
    let mut d = [0u8; 8];
    let mut x = v;
    loop {
        d[n] = b'0' + (x % 10) as u8;
        n += 1;
        x /= 10;
        if x == 0 || n == 7 {
            break;
        }
    }
    if decimal && n < 2 {
        d[n] = b'0';
        n += 1;
    }
    let mut o = 0;
    for i in (0..n).rev() {
        if decimal && i == 0 {
            buf[o] = b'.';
            o += 1;
        }
        buf[o] = d[i];
        o += 1;
    }
    o
}
