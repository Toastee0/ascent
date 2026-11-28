//! Software rasterizer for machines without 3D hardware (no_std + alloc): draws a
//! [`RenderList`] into an 8-bit palette-indexed framebuffer the way Descent 1 did
//! (`texmap/ntmap.c`, `scanline.c`):
//!
//! - colour = `fade[light_level][texel]`, Descent's 34x256 shading table from the `.256`
//!   palette file, with the light level interpolated linearly along each scanline;
//! - texel = `tex[(v & 63) * 64 + (u & 63)]` from the 64x64 8-bit textures, texels equal to
//!   255 skipped on see-through faces;
//! - perspective: u/z, v/z, 1/z interpolated linearly in screen space and divided every
//!   [`SPAN`] pixels, affine (6.10 fixed point) in between ("/8 perspective").
//!
//! Faces are drawn in the list's back-to-front order (painter's algorithm, no z-buffer).
//! The rasterizer allocates nothing per frame.

use crate::render::{RenderList, ScreenVertex};
use crate::texture::TEX_SIZE;

/// Pixels between perspective divides.
pub const SPAN: i32 = 8;

/// Light levels used from the fade table (Descent's `NUM_LIGHTING_LEVELS`).
const LEVELS: f32 = 32.0;

/// An 8-bit framebuffer view: `height` rows of `stride` bytes.
pub struct Target<'a> {
    pub px: &'a mut [u8],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    /// Per row, the only x runs worth drawing (e.g. what shows through the cockpit
    /// window between its struts); `None` = whole rows.
    pub rows: Option<RowRuns<'a>>,
}

/// Visible runs per row: row `y`'s runs are `runs[start[y]..start[y + 1]]`, each `[x0, x1)`.
#[derive(Clone, Copy)]
pub struct RowRuns<'a> {
    pub start: &'a [u32],
    pub runs: &'a [(u16, u16)],
}

/// What to draw a face with: its 64x64 texture (`None`: flat colour `flat`) and whether
/// texels equal to 255 are holes.
#[derive(Clone, Copy)]
pub struct FaceTex<'a> {
    pub texels: Option<&'a [u8]>,
    pub see_through: bool,
    pub flat: u8,
}

/// Round to nearest without `as i32`: on an x87-only CPU a Rust float-to-int cast switches
/// the FPU rounding mode twice and checks for saturation (dozens of cycles). Adding
/// 1.5 * 2^52 leaves the integer in the low 32 bits of the double (Descent's trick).
#[inline(always)]
fn round_i(x: f32) -> i32 {
    (x as f64 + 6_755_399_441_055_744.0).to_bits() as u32 as i32
}

/// `ceil(x)` as an integer.
#[inline(always)]
fn ceil(x: f32) -> i32 {
    let r = round_i(x);
    if (r as f32) < x { r + 1 } else { r }
}

/// Values interpolated linearly in screen space (per vertex, edge or pixel).
#[derive(Clone, Copy, Default)]
struct Attr {
    x: f32,
    iz: f32,
    uz: f32,
    vz: f32,
    l: f32,
}

impl Attr {
    #[inline(always)]
    fn lerp_step(&mut self, d: &Attr) {
        self.x += d.x;
        self.iz += d.iz;
        self.uz += d.uz;
        self.vz += d.vz;
        self.l += d.l;
    }
}

/// One polygon edge being walked down the screen: its values on the current row and
/// their change per row; it ends before row `end`.
struct Edge {
    at: Attr,
    d: Attr,
    end: i32,
}

/// The edge from vertex `a` to `b` (y in `ay`, `by`), evaluated at row `y`'s centre.
#[inline]
fn edge(a: &Attr, ay: f32, b: &Attr, by: f32, y: i32) -> Edge {
    let s = 1.0 / (by - ay);
    let d = Attr { x: (b.x - a.x) * s, iz: (b.iz - a.iz) * s, uz: (b.uz - a.uz) * s, vz: (b.vz - a.vz) * s, l: (b.l - a.l) * s };
    let o = y as f32 + 0.5 - ay;
    let at = Attr { x: a.x + d.x * o, iz: a.iz + d.iz * o, uz: a.uz + d.uz * o, vz: a.vz + d.vz * o, l: a.l + d.l * o };
    Edge { at, d, end: ceil(by - 0.5) }
}

#[derive(Default)]
pub struct Stats {
    pub faces: u32,
    pub pixels: u32,
    /// Scanline spans drawn, and those drawn affine (no per-run divide).
    pub spans: u32,
    pub affine_spans: u32,
}

// Span counters (single-threaded renderer; read and reset by `draw_list`).
static mut SPANS: u32 = 0;
static mut AFFINE_SPANS: u32 = 0;

/// Profiling switch: 0 draws normally, 1 fills spans flat (no texture fetch), 2 does
/// all the set-up but writes no pixels, 3 stops after each span's set-up, 4 walks edges
/// but draws no spans.
pub static mut PROFILE_MODE: u32 = 0;

/// Draws every face of `list` into `fb`. `tex(i)` gives face `i`'s texture.
/// `fade` is `Palette::fade` flattened (level * 256 + index).
pub fn draw_list<'t>(list: &RenderList, fade: &[u8], fb: &mut Target, mut tex: impl FnMut(usize) -> FaceTex<'t>) -> Stats {
    let mut st = Stats::default();
    for (i, face) in list.faces.iter().enumerate() {
        let v = list.face_verts(face);
        if v.len() < 3 {
            continue;
        }
        // Quads (FaceKind::Quad) and clipped polygons are both convex: one polygon each.
        st.pixels += draw_poly(v, fade, fb, tex(i));
        st.faces += 1;
    }
    unsafe {
        st.spans = SPANS;
        st.affine_spans = AFFINE_SPANS;
        SPANS = 0;
        AFFINE_SPANS = 0;
    }
    st
}

/// Scan-converts one convex polygon by walking its two edge chains down from the top
/// vertex (one divide per edge, adds per row). Returns the pixels written.
fn draw_poly(v: &[ScreenVertex], fade: &[u8], fb: &mut Target, t: FaceTex) -> u32 {
    let n = v.len().min(32);
    let ts = TEX_SIZE as f32;
    let mut a = [Attr::default(); 32];
    let mut ys = [0f32; 32];
    let (mut top, mut ymax) = (0usize, f32::MIN);
    for (i, p) in v[..n].iter().enumerate() {
        a[i] = Attr { x: p.x, iz: p.inv_z, uz: p.u * ts * F10 * p.inv_z, vz: p.v * ts * F10 * p.inv_z, l: p.light * LEVELS };
        ys[i] = p.y;
        if p.y < ys[top] {
            top = i;
        }
        ymax = ymax.max(p.y);
    }
    // Pixel centres at y + 0.5: rows y0..y1.
    let y0 = ceil(ys[top] - 0.5).max(0);
    let y1 = ceil(ymax - 0.5).min(fb.height as i32);
    if y0 >= y1 {
        return 0;
    }
    // Next edge of a chain (step -1 or +1 around the polygon) that covers row `y`.
    let next_edge = |cur: &mut usize, step: usize, y: i32| -> Option<Edge> {
        for _ in 0..n {
            let nx = (*cur + step) % n;
            if ceil(ys[nx] - 0.5) > y {
                let e = edge(&a[*cur], ys[*cur], &a[nx], ys[nx], y);
                *cur = nx;
                return Some(e);
            }
            *cur = nx;
        }
        None
    };
    let (mut lc, mut rc) = (top, top);
    let (Some(mut le), Some(mut re)) = (next_edge(&mut lc, n - 1, y0), next_edge(&mut rc, 1, y0)) else { return 0 };
    let mut written = 0u32;
    for y in y0..y1 {
        if y >= le.end {
            match next_edge(&mut lc, n - 1, y) {
                Some(e) => le = e,
                None => break,
            }
        }
        if y >= re.end {
            match next_edge(&mut rc, 1, y) {
                Some(e) => re = e,
                None => break,
            }
        }
        let (l, r) = if le.at.x <= re.at.x { (&le.at, &re.at) } else { (&re.at, &le.at) };
        written += match fb.rows {
            _ if unsafe { PROFILE_MODE } == 4 => 0,
            // Only the visible runs of this row (e.g. between the cockpit's struts).
            Some(rr) => {
                let (a, b) = (rr.start[y as usize] as usize, rr.start[y as usize + 1] as usize);
                let mut n = 0;
                for &(x0, x1) in &rr.runs[a..b] {
                    n += span(fb, y as usize, l, r, fade, &t, i32::from(x0), i32::from(x1));
                }
                n
            }
            None => span(fb, y as usize, l, r, fade, &t, 0, fb.width as i32),
        };
        le.at.lerp_step(&le.d);
        re.at.lerp_step(&re.d);
    }
    written
}

/// 6.10 fixed point, in texels: the packed u/v register's precision.
const F10: f32 = 1024.0;
/// `1 / run` for a run of `run & 7` pixels (0 = a full run of 8): partial runs step u/v
/// with a multiply, not a 46-cycle integer divide.
const RECIP: [f32; 8] = [0.125, 1.0, 0.5, 1.0 / 3.0, 0.25, 0.2, 1.0 / 6.0, 1.0 / 7.0];
/// Light (16.16 levels) is kept inside [LMIN, LMAX], so its per-pixel rounding drift along
/// a span never leaves the fade table.
const LMIN: f32 = 0.25 * 65536.0;
const LMAX: f32 = (LEVELS - 0.5) * 65536.0;

/// How a span's pixels are written.
#[derive(Clone, Copy, PartialEq)]
enum Fill {
    Opaque,
    SeeThrough,
    Flat,
    /// Profiling: everything but the pixels.
    Skip,
}

/// u, v (6.10 texels) packed in one register: u in bits 16..31, v in 0..15, so one add
/// steps both (Descent/Quake-era trick: v's rare carry into u is 1/1024 texel). u's
/// integer part is the top six bits, so the texel index takes one shift for u.
#[inline(always)]
fn pack(u: i32, v: i32) -> u32 {
    ((u as u32) << 16).wrapping_add(v as u32 & 0xFFFF)
}

/// A packed step: signed `dv` added whole (its borrow from u cancels on the way back).
#[inline(always)]
fn pack_step(du: i32, dv: i32) -> u32 {
    ((du as u32) << 16).wrapping_add(dv as u32)
}

/// `(v_int << 6) | u_int` of a packed u/v: the texel's index.
#[inline(always)]
fn tex_index(uv: u32) -> usize {
    (((uv >> 4) & 0xFC0) | (uv >> 26)) as usize
}

/// Writes `run` pixels (1..=8) at `d` through fade row `frow`, stepping `uv`.
///
/// # Safety
/// `d..d + run` is writable, `frow` has 256 entries and `tp` (for textured fills) 4096.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn draw_run(fill: Fill, d: *mut u8, run: i32, frow: *const u8, tp: *const u8, flat: u8, uv: &mut u32, duv: u32) {
    match fill {
        Fill::Opaque if run == SPAN => {
            // Two dword stores, not eight byte stores: the P5 doesn't allocate a cache line
            // on a write miss, so every byte store would go out on the bus by itself.
            let mut px = || {
                let c = *frow.add(*tp.add(tex_index(*uv)) as usize);
                *uv = uv.wrapping_add(duv);
                u32::from(c)
            };
            let a = px() | px() << 8 | px() << 16 | px() << 24;
            let b = px() | px() << 8 | px() << 16 | px() << 24;
            d.cast::<u32>().write_unaligned(a);
            d.add(4).cast::<u32>().write_unaligned(b);
        }
        Fill::Opaque => {
            for k in 0..run as usize {
                *d.add(k) = *frow.add(*tp.add(tex_index(*uv)) as usize);
                *uv = uv.wrapping_add(duv);
            }
        }
        Fill::SeeThrough => {
            for k in 0..run as usize {
                let c = *tp.add(tex_index(*uv));
                if c != 255 {
                    *d.add(k) = *frow.add(c as usize);
                }
                *uv = uv.wrapping_add(duv);
            }
        }
        Fill::Flat => {
            let c = *frow.add(flat as usize);
            for k in 0..run as usize {
                *d.add(k) = c;
            }
        }
        Fill::Skip => {}
    }
}

/// One scanline from `l` to `r` (pixel centres x + 0.5 inside [l.x, r.x)), limited to
/// pixels `lo..hi`. Drawn in runs that end on multiples of 8 pixels (aligned stores), one
/// light level per run; u/v perspective-correct at run ends, or affine across the whole
/// span when its depth hardly changes.
#[allow(clippy::too_many_arguments)]
fn span(fb: &mut Target, y: usize, l: &Attr, r: &Attr, fade: &[u8], t: &FaceTex, lo: i32, hi: i32) -> u32 {
    let hi = hi.min(fb.width as i32);
    #[cfg(target_arch = "x86")]
    if let Some(tx) = t.texels.filter(|tx| tx.len() >= TEX_SIZE * TEX_SIZE) {
        // SAFETY: the checks are `span_x86`'s requirements; `lo` comes from a row run
        // (non-negative) or is 0, and `y` is a row of the polygon, inside the target.
        if !t.see_through && unsafe { ASM_RUNS && PROFILE_MODE == 0 } && fade.len() >= 34 * 256 && lo >= 0 && lo <= hi && fb.width <= 1024 && y < fb.height {
            return unsafe { span_x86(fb, y, l, r, fade, tx, lo, hi) };
        }
    }
    let xs = ceil(l.x - 0.5).max(lo);
    let xe = ceil(r.x - 0.5).min(hi);
    if xe <= xs || fade.len() < 34 * 256 {
        return 0;
    }
    let dx = r.x - l.x;
    let inv = if dx > 1e-6 { 1.0 / dx } else { 0.0 };
    let d = |a: f32, b: f32| (b - a) * inv;
    let (diz, duz, dvz, dl) = (d(l.iz, r.iz), d(l.uz, r.uz), d(l.vz, r.vz), d(l.l, r.l));
    // Values at the first pixel centre.
    let o = xs as f32 + 0.5 - l.x;
    let (mut iz, mut uz, mut vz) = (l.iz + diz * o, l.uz + duz * o, l.vz + dvz * o);
    let n = xe - xs;
    let last = (n - 1) as f32;
    let inv_last = if n > 1 { 1.0 / last } else { 0.0 };
    // Light: both ends clamped, stepped linearly between them, so it never leaves the
    // table (no per-pixel clamp: the P5 has no CMOV).
    let l0 = ((l.l + dl * o) * 65536.0).clamp(LMIN, LMAX);
    let l1 = ((l.l + dl * (o + last)) * 65536.0).clamp(LMIN, LMAX);
    let dlight = round_i((l1 - l0) * inv_last);
    let (dl4, dl8) = (dlight << 2, dlight << 3);
    let mut light = round_i(l0);
    // u, v (6.10 texels) at the first pixel.
    let rz = if iz > 1e-9 { 1.0 / iz } else { 0.0 };
    let (mut u, mut v) = (round_i(uz * rz), round_i(vz * rz));
    // Nearly constant depth along the span (far walls, short spans): affine across the
    // whole of it, one divide at the far end instead of one per run (Descent drew distant
    // geometry linearly too).
    let iz_end = iz + diz * last;
    let affine = n <= SPAN || (iz_end.to_bits() as i32 - iz.to_bits() as i32).abs() < AFFINE_BITS;
    unsafe {
        SPANS += 1;
        AFFINE_SPANS += affine as u32;
    }
    let mut duv = 0;
    if affine && n > 1 {
        let re = 1.0 / iz_end;
        let (ue, ve) = ((uz + duz * last) * re, (vz + dvz * last) * re);
        duv = pack_step(round_i((ue - u as f32) * inv_last), round_i((ve - v as f32) * inv_last));
    }
    let (diz8, duz8, dvz8) = (diz * 8.0, duz * 8.0, dvz * 8.0);
    let mut uv = pack(u, v);
    // Lengths checked once: every index below is masked into range.
    let (fill, tp) = match t.texels {
        Some(tx) if tx.len() >= TEX_SIZE * TEX_SIZE => (if t.see_through { Fill::SeeThrough } else { Fill::Opaque }, tx.as_ptr()),
        _ => (Fill::Flat, core::ptr::null()),
    };
    let fill = match unsafe { PROFILE_MODE } {
        0 => fill,
        1 => Fill::Flat,
        3 => return n as u32,
        _ => Fill::Skip,
    };
    let fp = fade.as_ptr();
    let row = &mut fb.px[y * fb.stride..y * fb.stride + fb.width];
    // SAFETY: xs..xe is inside the row (clamped to 0..width above).
    let mut dst = unsafe { row.as_mut_ptr().add(xs as usize) };
    let mut x = xs;
    while x < xe {
        let run = (SPAN - (x & 7)).min(xe - x);
        let full = run == SPAN;
        if !affine {
            // Perspective-correct u, v at the end of this run, affine steps across it.
            let (iz2, uz2, vz2) = if full {
                (iz + diz8, uz + duz8, vz + dvz8)
            } else {
                let f = run as f32;
                (iz + diz * f, uz + duz * f, vz + dvz * f)
            };
            let rz = if iz2 > 1e-9 { 1.0 / iz2 } else { 0.0 };
            let (u2, v2) = (round_i(uz2 * rz), round_i(vz2 * rz));
            duv = if full {
                pack_step((u2 - u) >> 3, (v2 - v) >> 3)
            } else {
                let rc = RECIP[(run & 7) as usize];
                pack_step(round_i((u2 - u) as f32 * rc), round_i((v2 - v) as f32 * rc))
            };
            uv = pack(u, v);
            (u, v, iz, uz, vz) = (u2, v2, iz2, uz2, vz2);
        }
        // One light level per run (at its middle): the fade row is a single pointer.
        let (mid, step) = if full { (dl4, dl8) } else { (dlight * (run >> 1), dlight * run) };
        // SAFETY: light stays in [LMIN, LMAX] (clamped ends, linear between), so the row
        // is inside the 34 x 256 table; texel indices are masked to 0..4096 and `tp`
        // holds 4096 texels; dst..dst + run is inside the row.
        unsafe {
            let frow = fp.add((((light + mid) >> 16) as usize) << 8);
            draw_run(fill, dst, run, frow, tp, t.flat, &mut uv, duv);
            dst = dst.add(run as usize);
        }
        light += step;
        x += run;
    }
    n as u32
}

// ------------------------------------------------------------------ x86 span
//
// On the Pentium build an opaque textured span is drawn by inline assembly
// (`span_asm`), the same algorithm as `span` + `draw_run` above. The Rust version was
// ~700 cycles of set-up per span (four divides nothing overlaps, eight x87 compare
// chains for the clamps and guards, spills) and ~15 cycles a pixel (two 3-cycle MOVZX,
// address-generation interlocks). Here the divides are issued ahead of integer work
// or of the previous run's pixels, the light is clamped in integers, and the pixel
// sequence is paired for the P5's two pipes (~7 cycles in full runs). Pixels match the
// Rust path except where rounding moves a texel edge by one (the `/rastertest` check).

/// `ASM_RUNS = false` keeps the Rust path on x86 (`/softasm:0`), for comparison.
pub static mut ASM_RUNS: bool = true;

/// The span shared with the assembly (single-threaded renderer): every field is four
/// bytes and the templates below use the offsets checked by the assertion that follows.
#[cfg(target_arch = "x86")]
#[repr(C)]
struct SpanState {
    /// Inputs: the span ends (`Attr`), pixel limits, row, fade table, texture.
    lx: f32,
    liz: f32,
    luz: f32,
    lvz: f32,
    ll: f32,
    rx: f32,
    riz: f32,
    ruz: f32,
    rvz: f32,
    rl: f32,
    lo: i32,
    hi: i32,
    row: *mut u8,
    fade: *const u8,
    tex: *const u8,
    /// 1/z, u/z, v/z at the start of the current run (its end once a run is set up).
    iz: f32,
    uz: f32,
    vz: f32,
    /// Per pixel and per eight pixels.
    diz: f32,
    duz: f32,
    dvz: f32,
    diz8: f32,
    duz8: f32,
    dvz8: f32,
    /// u, v (6.10) at the start of the current run; `u2`, `v2` at its end.
    u: i32,
    v: i32,
    u2: i32,
    v2: i32,
    duv: u32,
    /// Light (16.16 levels) at the next pixel, and per pixel.
    light: i32,
    dlight: i32,
    dst: *mut u8,
    /// Full 8-pixel runs, pixels in the span (0: nothing drawn), first and end pixel.
    runs: u32,
    n: i32,
    xs: i32,
    xe: i32,
    cnt: u32,
    tmp: i32,
    iz_end: f32,
    /// The head / tail partial run's length, light steps per 4 and 8 pixels.
    run: i32,
    tail: i32,
    dl4: i32,
    dl8: i32,
    /// Affine spans: packed u/v at the start of the current full run; 1 if affine.
    uv: u32,
    affine: u32,
}

#[cfg(target_arch = "x86")]
static mut SS: SpanState = SpanState {
    lx: 0.0, liz: 0.0, luz: 0.0, lvz: 0.0, ll: 0.0, rx: 0.0, riz: 0.0, ruz: 0.0, rvz: 0.0, rl: 0.0,
    lo: 0, hi: 0, row: core::ptr::null_mut(), fade: core::ptr::null(), tex: core::ptr::null(),
    iz: 0.0, uz: 0.0, vz: 0.0, diz: 0.0, duz: 0.0, dvz: 0.0, diz8: 0.0, duz8: 0.0, dvz8: 0.0,
    u: 0, v: 0, u2: 0, v2: 0, duv: 0, light: 0, dlight: 0, dst: core::ptr::null_mut(),
    runs: 0, n: 0, xs: 0, xe: 0, cnt: 0, tmp: 0, iz_end: 0.0, run: 0, tail: 0, dl4: 0, dl8: 0, uv: 0, affine: 0,
};

#[cfg(target_arch = "x86")]
const _: () = {
    use core::mem::offset_of as o;
    assert!(o!(SpanState, lx) == 0 && o!(SpanState, liz) == 4 && o!(SpanState, luz) == 8 && o!(SpanState, lvz) == 12 && o!(SpanState, ll) == 16);
    assert!(o!(SpanState, rx) == 20 && o!(SpanState, riz) == 24 && o!(SpanState, ruz) == 28 && o!(SpanState, rvz) == 32 && o!(SpanState, rl) == 36);
    assert!(o!(SpanState, lo) == 40 && o!(SpanState, hi) == 44 && o!(SpanState, row) == 48 && o!(SpanState, fade) == 52 && o!(SpanState, tex) == 56);
    assert!(o!(SpanState, iz) == 60 && o!(SpanState, uz) == 64 && o!(SpanState, vz) == 68);
    assert!(o!(SpanState, diz) == 72 && o!(SpanState, duz) == 76 && o!(SpanState, dvz) == 80);
    assert!(o!(SpanState, diz8) == 84 && o!(SpanState, duz8) == 88 && o!(SpanState, dvz8) == 92);
    assert!(o!(SpanState, u) == 96 && o!(SpanState, v) == 100 && o!(SpanState, u2) == 104 && o!(SpanState, v2) == 108);
    assert!(o!(SpanState, duv) == 112 && o!(SpanState, light) == 116 && o!(SpanState, dlight) == 120 && o!(SpanState, dst) == 124);
    assert!(o!(SpanState, runs) == 128 && o!(SpanState, n) == 132 && o!(SpanState, xs) == 136 && o!(SpanState, xe) == 140);
    assert!(o!(SpanState, cnt) == 144 && o!(SpanState, tmp) == 148 && o!(SpanState, iz_end) == 152 && o!(SpanState, run) == 156);
    assert!(o!(SpanState, tail) == 160 && o!(SpanState, dl4) == 164 && o!(SpanState, dl8) == 168 && o!(SpanState, uv) == 172 && o!(SpanState, affine) == 176);
};

/// `1 / n` for n up to the widest span (`span_asm` is only used for rows up to 1024
/// pixels), for the per-pixel steps of partial runs and affine spans.
#[cfg(target_arch = "x86")]
static RECIP_N: [f32; 1025] = {
    let mut t = [0.0f32; 1025];
    let mut i = 1;
    while i < t.len() {
        t[i] = 1.0 / i as f32;
        i += 1;
    }
    t
};

#[cfg(target_arch = "x86")]
static HALF: f32 = 0.5;
/// `round(x - EPS)` (to nearest, in double) is `ceil(x - 0.5)` for any f32 `x >= 0.5`:
/// a tie at a pixel centre goes down, as the Rust path's `ceil` has it, and an `x`
/// above a tie is above it by at least its ulp (2^-24 or more), which EPS is below.
#[cfg(target_arch = "x86")]
static EPS: f32 = 1.0 / 33_554_432.0;
#[cfg(target_arch = "x86")]
static K65536: f32 = 65536.0;
/// Light bounds in 16.16: `LMIN`, `LMAX`.
#[cfg(target_arch = "x86")]
const LMIN_I: i32 = (0.25 * 65536.0) as i32;
#[cfg(target_arch = "x86")]
const LMAX_I: i32 = ((LEVELS - 0.5) * 65536.0) as i32;
/// `|bits(a) - bits(b)| < AFFINE_BITS` is `a / b` within about 8% (the mantissa is
/// close to linear in log2): the affine-span test, same in both paths.
const AFFINE_BITS: i32 = 0x000E_3500;

/// One pixel of a full run: ecx = its packed u/v, ebp = its `(v_int << 6)` part,
/// esi = texture, edi = fade row; the shaded byte is shifted into ebx. Leaves ecx and
/// ebp set for the pixel before it (full runs are drawn from pixel 7 down to 0, so the
/// dword comes out in memory order). Paired for the P5: the next pixel's v part is
/// computed in the two address interlock slots of this one's loads.
#[cfg(target_arch = "x86")]
macro_rules! px {
    () => {
        "mov eax, ecx
        sub ecx, dword ptr [{ss} + 112]
        shr eax, 26
        mov edx, ecx
        shr edx, 4
        add ebp, eax
        and edx, 0xFC0
        mov al, byte ptr [esi + ebp]
        mov ebp, edx
        shl ebx, 8
        mov bl, byte ptr [edi + eax]
        "
    };
}

/// A full run's fade row into edi: `light + dl4` is its middle, then `light += dl8`.
#[cfg(target_arch = "x86")]
macro_rules! run_light {
    () => {
        "mov eax, dword ptr [{ss} + 116]
        mov edi, eax
        add eax, dword ptr [{ss} + 168]
        add edi, dword ptr [{ss} + 164]
        mov dword ptr [{ss} + 116], eax
        shr edi, 16
        shl edi, 8
        add edi, dword ptr [{ss} + 52]
        "
    };
}

/// Eight pixels from ecx = pixel 7's packed u/v, as two dword stores; `dst` advances.
#[cfg(target_arch = "x86")]
macro_rules! run_px8 {
    () => {
        concat!(
            "mov ebp, ecx
            shr ebp, 4
            and ebp, 0xFC0
            ",
            px!(), px!(), px!(), px!(),
            "mov edx, dword ptr [{ss} + 124]
            mov dword ptr [edx + 4], ebx
            ",
            px!(), px!(), px!(), px!(),
            "mov edx, dword ptr [{ss} + 124]
            mov dword ptr [edx], ebx
            add edx, 8
            mov dword ptr [{ss} + 124], edx
            "
        )
    };
}

/// A partial run of `run` (1..7) pixels from ecx = packed u/v at its first pixel,
/// stepping `duv`, one byte store each; the light row is the run's middle. Leaves ecx
/// at the next pixel and `dst`, `light` advanced.
#[cfg(target_arch = "x86")]
macro_rules! partial_run {
    () => {
        "mov eax, dword ptr [{ss} + 156]
        mov ebx, dword ptr [{ss} + 120]
        mov edx, eax
        shr edx, 1
        imul edx, ebx
        imul ebx, eax
        mov dword ptr [{ss} + 144], eax
        mov eax, dword ptr [{ss} + 116]
        mov edi, eax
        add edi, edx
        add eax, ebx
        mov dword ptr [{ss} + 116], eax
        shr edi, 16
        shl edi, 8
        add edi, dword ptr [{ss} + 52]
        mov edx, dword ptr [{ss} + 124]
        mov ebp, ecx
        shr ebp, 4
        and ebp, 0xFC0
        4:
        mov eax, ecx
        add ecx, dword ptr [{ss} + 112]
        shr eax, 26
        mov ebx, ecx
        shr ebx, 4
        add ebp, eax
        and ebx, 0xFC0
        mov al, byte ptr [esi + ebp]
        mov ebp, ebx
        mov al, byte ptr [edi + eax]
        mov byte ptr [edx], al
        inc edx
        dec dword ptr [{ss} + 144]
        jnz 4b
        mov dword ptr [{ss} + 124], edx
        "
    };
}

/// A perspective partial run of `run` pixels: u, v at its end from 1/z there, the
/// per-pixel step through `RECIP_N`, then `partial_run`. On entry `iz`/`uz`/`vz` and
/// `u`/`v` are the run's start; on exit its end.
#[cfg(target_arch = "x86")]
macro_rules! persp_partial {
    () => {
        concat!(
            "fild dword ptr [{ss} + 156]
            fld st(0)
            fmul dword ptr [{ss} + 72]
            fadd dword ptr [{ss} + 60]
            fst dword ptr [{ss} + 60]
            fld1
            fdivrp st(1), st
            fld st(1)
            fmul dword ptr [{ss} + 76]
            fadd dword ptr [{ss} + 64]
            fst dword ptr [{ss} + 64]
            fmul st, st(1)
            fistp dword ptr [{ss} + 104]
            fxch st(1)
            fmul dword ptr [{ss} + 80]
            fadd dword ptr [{ss} + 68]
            fst dword ptr [{ss} + 68]
            fmulp st(1), st
            fistp dword ptr [{ss} + 108]
            mov eax, dword ptr [{ss} + 156]
            fild dword ptr [{ss} + 104]
            fisub dword ptr [{ss} + 96]
            fmul dword ptr [{rn} + eax*4]
            fistp dword ptr [{ss} + 148]
            fild dword ptr [{ss} + 108]
            fisub dword ptr [{ss} + 100]
            fmul dword ptr [{rn} + eax*4]
            fistp dword ptr [{ss} + 112]
            mov eax, dword ptr [{ss} + 148]
            shl eax, 16
            add dword ptr [{ss} + 112], eax
            mov ecx, dword ptr [{ss} + 96]
            shl ecx, 16
            mov eax, dword ptr [{ss} + 100]
            and eax, 0xFFFF
            add ecx, eax
            mov eax, dword ptr [{ss} + 104]
            mov dword ptr [{ss} + 96], eax
            mov eax, dword ptr [{ss} + 108]
            mov dword ptr [{ss} + 100], eax
            ",
            partial_run!()
        )
    };
}

/// Draws the span in `SS` (see `span`): sets `SS.n` (pixels) and `SS.affine`.
///
/// # Safety
/// `SS` holds a span whose pixels `lo..hi` lie in `row` (a row of at most 1024
/// pixels), a 34 x 256 fade table and a 64 x 64 texture; single-threaded.
#[cfg(target_arch = "x86")]
unsafe fn span_asm() {
    core::arch::asm!(
        "push esi",
        "push ebp",
        // xs = max(ceil(l.x - 0.5), lo), xe = min(ceil(r.x - 0.5), hi): pixel centres
        // inside [l.x, r.x).
        "fld dword ptr [{ss}]",
        "fsub dword ptr [{eps}]",
        "fistp dword ptr [{ss} + 136]",
        "fld dword ptr [{ss} + 20]",
        "fsub dword ptr [{eps}]",
        "fistp dword ptr [{ss} + 140]",
        "mov eax, dword ptr [{ss} + 136]",
        "mov ecx, dword ptr [{ss} + 40]",
        "cmp eax, ecx",
        "jge 5f",
        "mov eax, ecx",
        "5:",
        "mov edx, dword ptr [{ss} + 140]",
        "mov ecx, dword ptr [{ss} + 44]",
        "cmp edx, ecx",
        "jle 5f",
        "mov edx, ecx",
        "5:",
        "mov dword ptr [{ss} + 136], eax",
        "mov ecx, edx",
        "sub ecx, eax",
        "mov dword ptr [{ss} + 132], ecx",
        "jle 90f",
        "add eax, dword ptr [{ss} + 48]",
        "mov dword ptr [{ss} + 124], eax",
        // 1/dx, issued first: the run layout below is integer work under it.
        "fld dword ptr [{ss} + 20]",
        "fsub dword ptr [{ss}]",
        "fld1",
        "fdivrp st(1), st",
        // head = pixels to the next multiple of 8 (0 if aligned), full runs, tail.
        "mov eax, dword ptr [{ss} + 136]",
        "and eax, 7",
        "jz 5f",
        "neg eax",
        "add eax, 8",
        "cmp eax, ecx",
        "jle 5f",
        "mov eax, ecx",
        "5:",
        "mov dword ptr [{ss} + 156], eax",
        "sub ecx, eax",
        "mov eax, ecx",
        "shr eax, 3",
        "mov dword ptr [{ss} + 128], eax",
        "and ecx, 7",
        "mov dword ptr [{ss} + 160], ecx",
        "mov eax, dword ptr [{ss} + 132]",
        "dec eax",
        "mov dword ptr [{ss} + 148], eax",
        // Per-pixel gradients; st0 = 1/dx.
        "fld dword ptr [{ss} + 24]",
        "fsub dword ptr [{ss} + 4]",
        "fmul st, st(1)",
        "fstp dword ptr [{ss} + 72]",
        "fld dword ptr [{ss} + 28]",
        "fsub dword ptr [{ss} + 8]",
        "fmul st, st(1)",
        "fstp dword ptr [{ss} + 76]",
        "fld dword ptr [{ss} + 32]",
        "fsub dword ptr [{ss} + 12]",
        "fmul st, st(1)",
        "fstp dword ptr [{ss} + 80]",
        "fld dword ptr [{ss} + 36]",
        "fsub dword ptr [{ss} + 16]",
        "fmulp st(1), st",
        // st0 = dl. o = xs + 0.5 - l.x: values at the first pixel centre, and the light
        // (16.16) at the last one.
        "fild dword ptr [{ss} + 136]",
        "fadd dword ptr [{half}]",
        "fsub dword ptr [{ss}]",
        "fld st(1)",
        "fmul st, st(1)",
        "fadd dword ptr [{ss} + 16]",
        "fmul dword ptr [{k64k}]",
        "fistp dword ptr [{ss} + 116]",
        "fild dword ptr [{ss} + 148]",
        "fadd st, st(1)",
        "fmul st, st(2)",
        "fadd dword ptr [{ss} + 16]",
        "fmul dword ptr [{k64k}]",
        "fistp dword ptr [{ss} + 152]",
        "fld dword ptr [{ss} + 72]",
        "fmul st, st(1)",
        "fadd dword ptr [{ss} + 4]",
        "fstp dword ptr [{ss} + 60]",
        "fld dword ptr [{ss} + 76]",
        "fmul st, st(1)",
        "fadd dword ptr [{ss} + 8]",
        "fstp dword ptr [{ss} + 64]",
        "fld dword ptr [{ss} + 80]",
        "fmulp st(1), st",
        "fadd dword ptr [{ss} + 12]",
        "fstp dword ptr [{ss} + 68]",
        "fstp st(0)",
        // Light: both ends clamped into the table, stepped linearly between them.
        "mov eax, dword ptr [{ss} + 116]",
        "cmp eax, {lmin}",
        "jge 5f",
        "mov eax, {lmin}",
        "5:",
        "cmp eax, {lmax}",
        "jle 5f",
        "mov eax, {lmax}",
        "5:",
        "mov dword ptr [{ss} + 116], eax",
        "mov ecx, dword ptr [{ss} + 152]",
        "cmp ecx, {lmin}",
        "jge 5f",
        "mov ecx, {lmin}",
        "5:",
        "cmp ecx, {lmax}",
        "jle 5f",
        "mov ecx, {lmax}",
        "5:",
        "sub ecx, eax",
        "mov dword ptr [{ss} + 152], ecx",
        "mov edx, dword ptr [{ss} + 148]",
        "fild dword ptr [{ss} + 152]",
        "fmul dword ptr [{rn} + edx*4]",
        "fistp dword ptr [{ss} + 120]",
        // 1/z at the first pixel, issued; the integer set-up below runs under it.
        "fld dword ptr [{ss} + 60]",
        "fld1",
        "fdivrp st(1), st",
        "mov eax, dword ptr [{ss} + 120]",
        "lea ecx, [eax*4]",
        "mov dword ptr [{ss} + 164], ecx",
        "lea ecx, [eax*8]",
        "mov dword ptr [{ss} + 168], ecx",
        // Steps per eight pixels: exponent + 3.
        "mov eax, dword ptr [{ss} + 72]",
        "add eax, 0x01800000",
        "mov dword ptr [{ss} + 84], eax",
        "mov eax, dword ptr [{ss} + 76]",
        "add eax, 0x01800000",
        "mov dword ptr [{ss} + 88], eax",
        "mov eax, dword ptr [{ss} + 80]",
        "add eax, 0x01800000",
        "mov dword ptr [{ss} + 92], eax",
        "mov esi, dword ptr [{ss} + 56]",
        // u, v at the first pixel (st0 = 1/z).
        "fld dword ptr [{ss} + 64]",
        "fmul st, st(1)",
        "fistp dword ptr [{ss} + 96]",
        "fld dword ptr [{ss} + 68]",
        "fmulp st(1), st",
        "fistp dword ptr [{ss} + 100]",
        // Affine across the whole span when short, or when 1/z hardly changes.
        "mov eax, dword ptr [{ss} + 132]",
        "dec eax",
        "mov dword ptr [{ss} + 148], eax",
        "fild dword ptr [{ss} + 148]",
        "fmul dword ptr [{ss} + 72]",
        "fadd dword ptr [{ss} + 60]",
        "fstp dword ptr [{ss} + 152]",
        "cmp eax, 7",
        "jle 20f",
        "mov eax, dword ptr [{ss} + 152]",
        "sub eax, dword ptr [{ss} + 60]",
        "cmp eax, {abits}",
        "jge 40f",
        "cmp eax, -{abits}",
        "jle 40f",
        // ---- affine: one divide at the far end gives the step for the whole span.
        "20:",
        "mov dword ptr [{ss} + 176], 1",
        "mov dword ptr [{ss} + 112], 0",
        "mov eax, dword ptr [{ss} + 148]",
        "test eax, eax",
        "jz 21f",
        "fld dword ptr [{ss} + 152]",
        "fld1",
        "fdivrp st(1), st",
        "fild dword ptr [{ss} + 148]",
        "fld st(0)",
        "fmul dword ptr [{ss} + 76]",
        "fadd dword ptr [{ss} + 64]",
        "fmul st, st(2)",
        "fisub dword ptr [{ss} + 96]",
        "fmul dword ptr [{rn} + eax*4]",
        "fistp dword ptr [{ss} + 104]",
        "fmul dword ptr [{ss} + 80]",
        "fadd dword ptr [{ss} + 68]",
        "fmulp st(1), st",
        "fisub dword ptr [{ss} + 100]",
        "fmul dword ptr [{rn} + eax*4]",
        "fistp dword ptr [{ss} + 108]",
        "mov eax, dword ptr [{ss} + 104]",
        "shl eax, 16",
        "add eax, dword ptr [{ss} + 108]",
        "mov dword ptr [{ss} + 112], eax",
        "21:",
        "mov ecx, dword ptr [{ss} + 96]",
        "shl ecx, 16",
        "mov eax, dword ptr [{ss} + 100]",
        "and eax, 0xFFFF",
        "add ecx, eax",
        "cmp dword ptr [{ss} + 156], 0",
        "je 22f",
        partial_run!(),
        "22:",
        "cmp dword ptr [{ss} + 128], 0",
        "je 24f",
        "mov dword ptr [{ss} + 172], ecx",
        "23:",
        "mov ecx, dword ptr [{ss} + 172]",
        "mov eax, dword ptr [{ss} + 112]",
        "lea edx, [eax*8]",
        "add dword ptr [{ss} + 172], edx",
        "sub edx, eax",
        "add ecx, edx",
        run_light!(),
        run_px8!(),
        "dec dword ptr [{ss} + 128]",
        "jnz 23b",
        "mov ecx, dword ptr [{ss} + 172]",
        "24:",
        "mov eax, dword ptr [{ss} + 160]",
        "test eax, eax",
        "jz 90f",
        "mov dword ptr [{ss} + 156], eax",
        partial_run!(),
        "jmp 90f",
        // ---- perspective: u, v at the end of each run from a divide there.
        "40:",
        "mov dword ptr [{ss} + 176], 0",
        "cmp dword ptr [{ss} + 156], 0",
        "je 41f",
        persp_partial!(),
        "41:",
        "cmp dword ptr [{ss} + 128], 0",
        "je 44f",
        // 1/z, u/z, v/z at the end of the first full run, and its divide.
        "fld dword ptr [{ss} + 60]",
        "fadd dword ptr [{ss} + 84]",
        "fld dword ptr [{ss} + 64]",
        "fadd dword ptr [{ss} + 88]",
        "fld dword ptr [{ss} + 68]",
        "fadd dword ptr [{ss} + 92]",
        "fxch st(2)",
        "fld1",
        "fdiv st, st(1)",
        // Loop: st0 = 1/z, st1 = 1/z, st2 = u/z, st3 = v/z at the end of this run.
        "42:",
        "fld st(2)",
        "fmul st, st(1)",
        "fxch st(1)",
        "fmul st, st(4)",
        "fxch st(1)",
        "fistp dword ptr [{ss} + 104]",
        "fistp dword ptr [{ss} + 108]",
        "cmp dword ptr [{ss} + 128], 1",
        "je 43f",
        // On to the end of the next run; its divide runs under the pixels below.
        "fadd dword ptr [{ss} + 84]",
        "fxch st(1)",
        "fadd dword ptr [{ss} + 88]",
        "fxch st(2)",
        "fadd dword ptr [{ss} + 92]",
        "fxch st(2)",
        "fxch st(1)",
        "fld1",
        "fdiv st, st(1)",
        "43:",
        // duv = ((u2 - u) >> 3) << 16 + ((v2 - v) >> 3); ecx = pixel 7's u/v.
        "mov eax, dword ptr [{ss} + 104]",
        "mov edx, dword ptr [{ss} + 108]",
        "mov ecx, dword ptr [{ss} + 96]",
        "mov ebx, dword ptr [{ss} + 100]",
        "mov dword ptr [{ss} + 96], eax",
        "mov dword ptr [{ss} + 100], edx",
        "sub eax, ecx",
        "sub edx, ebx",
        "sar eax, 3",
        "sar edx, 3",
        "shl eax, 16",
        "add eax, edx",
        "mov dword ptr [{ss} + 112], eax",
        "shl ecx, 16",
        "and ebx, 0xFFFF",
        "add ecx, ebx",
        "lea edx, [eax*8]",
        "sub edx, eax",
        "add ecx, edx",
        run_light!(),
        run_px8!(),
        "dec dword ptr [{ss} + 128]",
        "jnz 42b",
        // 1/z, u/z, v/z at the end of the last full run, for the tail.
        "fstp dword ptr [{ss} + 60]",
        "fstp dword ptr [{ss} + 64]",
        "fstp dword ptr [{ss} + 68]",
        "44:",
        "mov eax, dword ptr [{ss} + 160]",
        "test eax, eax",
        "jz 90f",
        "mov dword ptr [{ss} + 156], eax",
        persp_partial!(),
        "90:",
        "pop ebp",
        "pop esi",
        ss = sym SS,
        rn = sym RECIP_N,
        half = sym HALF,
        eps = sym EPS,
        k64k = sym K65536,
        lmin = const LMIN_I,
        lmax = const LMAX_I,
        abits = const AFFINE_BITS,
        out("eax") _, out("ebx") _, out("ecx") _, out("edx") _, out("edi") _,
        out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
        out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
    );
}

/// `span` for an opaque textured span on the Pentium build (see `span_asm`).
///
/// # Safety
/// `fade` has 34 x 256 entries, `tex` 4096 texels, `0 <= lo <= hi <= fb.width <= 1024`
/// and `y < fb.height`.
#[cfg(target_arch = "x86")]
#[allow(clippy::too_many_arguments)]
unsafe fn span_x86(fb: &mut Target, y: usize, l: &Attr, r: &Attr, fade: &[u8], tex: &[u8], lo: i32, hi: i32) -> u32 {
    let ss = &mut *core::ptr::addr_of_mut!(SS);
    (ss.lx, ss.liz, ss.luz, ss.lvz, ss.ll) = (l.x, l.iz, l.uz, l.vz, l.l);
    (ss.rx, ss.riz, ss.ruz, ss.rvz, ss.rl) = (r.x, r.iz, r.uz, r.vz, r.l);
    (ss.lo, ss.hi) = (lo, hi);
    ss.row = fb.px.as_mut_ptr().add(y * fb.stride);
    ss.fade = fade.as_ptr();
    ss.tex = tex.as_ptr();
    span_asm();
    if ss.n <= 0 {
        return 0;
    }
    SPANS += 1;
    AFFINE_SPANS += ss.affine;
    ss.n as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sv(x: f32, y: f32, z: f32, u: f32, v: f32, l: f32) -> ScreenVertex {
        ScreenVertex { x, y, z, inv_z: 1.0 / z, u, v, light: l }
    }

    #[test]
    fn fills_a_quad_with_the_texture_through_the_fade_table() {
        // A 4x4-pixel square, full bright, flat (same z): texel row 0 -> colours 0..
        let tex: alloc::vec::Vec<u8> = (0..64 * 64).map(|i| (i % 64) as u8).collect();
        // Fade: level 31 maps every index to itself + 1 (so the lookup is visible).
        let mut fade = vec![0u8; 34 * 256];
        for c in 0..256 {
            fade[31 * 256 + c] = (c as u8).wrapping_add(1);
        }
        let mut px = vec![0u8; 8 * 8];
        let mut fb = Target { px: &mut px, width: 8, height: 8, stride: 8, rows: None };
        // u spans 4 texels across 4 pixels: 1.0 = 64 texels.
        let quad = [sv(2.0, 2.0, 1.0, 0.0, 0.0, 1.0), sv(6.0, 2.0, 1.0, 4.0 / 64.0, 0.0, 1.0), sv(6.0, 6.0, 1.0, 4.0 / 64.0, 4.0 / 64.0, 1.0), sv(2.0, 6.0, 1.0, 0.0, 4.0 / 64.0, 1.0)];
        let n = draw_poly(&quad, &fade, &mut fb, FaceTex { texels: Some(&tex), see_through: false, flat: 0 });
        assert_eq!(n, 16);
        assert_eq!(&px[2 * 8..2 * 8 + 8], &[0, 0, 1, 2, 3, 4, 0, 0]);
        assert_eq!(px[0], 0);
    }

    #[test]
    fn holes_and_perspective() {
        let tex = vec![255u8; 64 * 64];
        let fade = vec![9u8; 34 * 256];
        let mut px = vec![7u8; 16];
        let mut fb = Target { px: &mut px, width: 4, height: 4, stride: 4, rows: None };
        let tri = [sv(0.0, 0.0, 1.0, 0.0, 0.0, 1.0), sv(4.0, 0.0, 4.0, 1.0, 0.0, 1.0), sv(0.0, 4.0, 1.0, 0.0, 1.0, 1.0)];
        draw_poly(&tri, &fade, &mut fb, FaceTex { texels: Some(&tex), see_through: true, flat: 0 });
        assert!(px.iter().all(|&p| p == 7), "transparent texels leave the frame untouched");
    }
}
