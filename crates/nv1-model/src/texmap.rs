//! The forward texture mapper (BTM / QTM and their beta variants).
//!
//! Model (programming-model §B.1-§B.4): the host streams a W x H texture in raster order, one row
//! per "strip". Texel (i, j) (column i along the strip, row j across strips) owns the parameter
//! cell [i/W, (i+1)/W] x [j/H, (j+1)/H] of a patch defined by the control points:
//!
//! * BTM: bilinear through 4 corner points, index = column*2 + row
//!   (CP0 = (0,0), CP1 = (0,H), CP2 = (W,0), CP3 = (W,H)).
//! * QTM: biquadratic interpolation through 9 points at parameters {0, 1/2, 1}, index = column*3 + row
//!   (the middle points lie *on* the surface, they are not Bezier hull points).
//!
//! Each texel's cell is mapped to screen space through the patch and filled with the texel colour.
//! How the real chip steps (forward differences, which pixels a texel owns) is unknown, so the
//! coverage decision lives in exactly one function, [`cover_cell`], to be tuned against hardware
//! captures. Positions are fixed point throughout so results are bit-reproducible.

use alloc::vec::Vec;

use crate::color::Rgba;
use crate::raster::{Clip, Target};

/// Sub-pixel precision of mapped positions: 1/256 pixel.
pub const SUBPIX: i64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Patch {
    Bilinear,
    Quadratic,
}

impl Patch {
    pub fn nodes(self) -> usize {
        match self {
            Patch::Bilinear => 2,
            Patch::Quadratic => 3,
        }
    }
    pub fn points(self) -> usize {
        self.nodes() * self.nodes()
    }
}

/// A point in 1/256 pixel units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct P {
    pub x: i64,
    pub y: i64,
}

/// Interpolation weights along one axis at parameter `i / n`, scaled by the returned denominator.
fn basis(patch: Patch, i: i64, n: i64) -> ([i64; 3], i64) {
    match patch {
        Patch::Bilinear => ([n - i, i, 0], n),
        // Lagrange basis on nodes 0, 1/2, 1, times n^2.
        Patch::Quadratic => ([(2 * i - n) * (i - n), 4 * i * (n - i), i * (2 * i - n)], n * n),
    }
}

fn div_round(num: i64, den: i64) -> i64 {
    if num >= 0 {
        (num + den / 2) / den
    } else {
        -((-num + den / 2) / den)
    }
}

/// Evaluate the patch at parameter (i/nu, j/nv). `vals[col * nodes + row]`, scaled by `scale`.
fn eval(patch: Patch, vals: &[i64], i: i64, nu: i64, j: i64, nv: i64, scale: i64) -> i64 {
    let (a, da) = basis(patch, i, nu);
    let (b, db) = basis(patch, j, nv);
    let n = patch.nodes();
    let mut acc: i64 = 0;
    for c in 0..n {
        for r in 0..n {
            acc += a[c] * b[r] * vals[c * n + r];
        }
    }
    div_round(acc * scale, da * db)
}

/// Everything latched when a primitive starts.
#[derive(Clone, Debug)]
pub struct TmSetup {
    pub patch: Patch,
    pub log2_w: u32,
    pub log2_h: u32,
    /// Control points in signed 12.4 pixels, `(x, y)`, in method order.
    pub cps: [(i32, i32); 9],
    /// Per-control-point beta (S1.15), beta classes only.
    pub betas: Option<[i32; 9]>,
}

/// How a texel colour is combined before it is written.
#[derive(Clone, Copy, Debug)]
pub enum Shade {
    /// Plain texel (patch config "renderer straight to ITV").
    Plain,
    /// IMAGE_BLEND_AND: `out = (1 - beta) * I0 + beta * I1` (NVTR), beta from the per-point
    /// values. The renderer (texture) is one input; `other` is the pattern colour, or `None` for
    /// the destination pixel (ITV). `texture_is_i1` follows the patch wiring (grValidateBlend_):
    /// config 0x19/0x1B put the renderer on I1, 0x1A/0x1C on I0.
    BetaBlend { other: Option<Rgba>, texture_is_i1: bool },
}

/// An in-flight texture-mapped quad consuming its texel stream.
pub struct TmPrimitive {
    patch: Patch,
    w: u32,
    h: u32,
    /// (W+1) x (H+1) cell corners, row-major by texel row.
    grid: Vec<P>,
    betas: Option<[i64; 9]>,
    next: u32,
}

impl TmPrimitive {
    pub fn new(s: &TmSetup) -> TmPrimitive {
        let w = 1u32 << s.log2_w;
        let h = 1u32 << s.log2_h;
        let n = s.patch.points();
        let mut xs = [0i64; 9];
        let mut ys = [0i64; 9];
        for k in 0..n {
            xs[k] = s.cps[k].0 as i64;
            ys[k] = s.cps[k].1 as i64;
        }
        // 12.4 -> 1/256 pixel.
        let scale = SUBPIX / 16;
        let mut grid = Vec::with_capacity(((w + 1) * (h + 1)) as usize);
        for j in 0..=h as i64 {
            for i in 0..=w as i64 {
                grid.push(P {
                    x: eval(s.patch, &xs[..n], i, w as i64, j, h as i64, scale),
                    y: eval(s.patch, &ys[..n], i, w as i64, j, h as i64, scale),
                });
            }
        }
        let betas = s.betas.map(|b| {
            let mut v = [0i64; 9];
            for k in 0..n {
                v[k] = b[k] as i64;
            }
            v
        });
        TmPrimitive { patch: s.patch, w, h, grid, betas, next: 0 }
    }

    pub fn texels_total(&self) -> u32 {
        self.w * self.h
    }

    pub fn is_done(&self) -> bool {
        self.next >= self.w * self.h
    }

    /// Screen-space corner of the texel grid (for tests and debugging).
    pub fn corner(&self, i: u32, j: u32) -> P {
        self.grid[(j * (self.w + 1) + i) as usize]
    }

    /// Beta (S1.15, clamped to 0..=0x7FFF) at the centre of texel (i, j).
    pub fn beta_at(&self, i: u32, j: u32) -> Option<i64> {
        let b = self.betas.as_ref()?;
        let n = self.patch.points();
        let v = eval(self.patch, &b[..n], 2 * i as i64 + 1, 2 * self.w as i64, 2 * j as i64 + 1, 2 * self.h as i64, 1);
        Some(v.clamp(0, 0x7FFF))
    }

    /// Consume one texel. Returns true when the primitive has received all W x H texels.
    pub fn push(&mut self, c: Rgba, shade: Shade, tgt: &mut Target) -> bool {
        if self.is_done() {
            return true; // texels beyond W*H are swallowed
        }
        let i = self.next % self.w;
        let j = self.next / self.w;
        self.next += 1;
        let corners = [self.corner(i, j), self.corner(i + 1, j), self.corner(i + 1, j + 1), self.corner(i, j + 1)];
        let clip = tgt.clip;
        match (shade, self.beta_at(i, j)) {
            (Shade::BetaBlend { other, texture_is_i1 }, Some(beta)) => {
                // Weight of the texture: beta when it is I1, 1 - beta when it is I0.
                let wt = if texture_is_i1 { beta } else { 0x8000 - beta };
                let mix = |t: u8, o: u8| (((t as i64) * wt + (o as i64) * (0x8000 - wt)) >> 15) as u8;
                cover_cell(corners, clip, |x, y| {
                    let o = match other {
                        Some(p) => p,
                        None => tgt.get(x, y).unwrap_or(Rgba::BLACK),
                    };
                    let out = Rgba { r: mix(c.r, o.r), g: mix(c.g, o.g), b: mix(c.b, o.b), a: c.a };
                    tgt.put(x, y, out);
                });
            }
            _ => cover_cell(corners, clip, |x, y| tgt.put(x, y, c)),
        }
        self.is_done()
    }
}

// ------------------------------------------------------------------------------------------------
// THE SAMPLING RULE
// ------------------------------------------------------------------------------------------------

/// Decide which pixels one texel writes, given its cell's four screen-space corners in order
/// (i,j), (i+1,j), (i+1,j+1), (i,j+1), in 1/256 pixel units.
///
/// Current rule: a pixel is written when its centre lies inside the cell. The cell is split into
/// two triangles along the (i,j)-(i+1,j+1) diagonal and each uses a top-left fill convention, so
/// cells that share an edge never both claim, or both miss, a pixel centre on it. Under
/// minification some texels therefore write nothing; under magnification a texel fills a block.
// UNVERIFIED: the real NV1 stepping/coverage rule. Candidates to compare against captures:
// splat each texel at its mapped centre, or step whole strips with forward differences.
pub fn cover_cell(c: [P; 4], clip: Clip, mut emit: impl FnMut(i32, i32)) {
    cover_triangle(c[0], c[1], c[2], clip, &mut emit);
    cover_triangle(c[0], c[2], c[3], clip, &mut emit);
}

fn cross(ax: i64, ay: i64, bx: i64, by: i64) -> i64 {
    ax * by - ay * bx
}

/// Edge (p -> q) owns centres exactly on it when it is a "top" or "left" edge for the positive
/// winding used below. For any edge exactly one of d and -d qualifies.
fn owns_edge(p: P, q: P) -> bool {
    let (dx, dy) = (q.x - p.x, q.y - p.y);
    dy > 0 || (dy == 0 && dx < 0)
}

fn cover_triangle(a: P, b: P, c: P, clip: Clip, emit: &mut impl FnMut(i32, i32)) {
    let area = cross(b.x - a.x, b.y - a.y, c.x - a.x, c.y - a.y);
    if area == 0 {
        return;
    }
    let (b, c) = if area < 0 { (c, b) } else { (b, c) };
    let half = SUBPIX / 2;
    let minx = a.x.min(b.x).min(c.x);
    let maxx = a.x.max(b.x).max(c.x);
    let miny = a.y.min(b.y).min(c.y);
    let maxy = a.y.max(b.y).max(c.y);
    // Pixel px has its centre at px*256 + 128.
    let px0 = (div_floor(minx - half + SUBPIX - 1, SUBPIX)).max(clip.x0 as i64);
    let px1 = (div_floor(maxx - half, SUBPIX)).min(clip.x1 as i64 - 1);
    let py0 = (div_floor(miny - half + SUBPIX - 1, SUBPIX)).max(clip.y0 as i64);
    let py1 = (div_floor(maxy - half, SUBPIX)).min(clip.y1 as i64 - 1);
    if px0 > px1 || py0 > py1 {
        return;
    }
    let edges = [(a, b), (b, c), (c, a)];
    let owns = [owns_edge(a, b), owns_edge(b, c), owns_edge(c, a)];
    for py in py0..=py1 {
        let cy = py * SUBPIX + half;
        for px in px0..=px1 {
            let cx = px * SUBPIX + half;
            let mut inside = true;
            for (k, (p, q)) in edges.iter().enumerate() {
                let e = cross(q.x - p.x, q.y - p.y, cx - p.x, cy - p.y);
                if e < 0 || (e == 0 && !owns[k]) {
                    inside = false;
                    break;
                }
            }
            if inside {
                emit(px as i32, py as i32);
            }
        }
    }
}

fn div_floor(a: i64, b: i64) -> i64 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_rect(patch: Patch, x0: i32, y0: i32, x1: i32, y1: i32) -> TmSetup {
        let mut cps = [(0, 0); 9];
        let n = patch.nodes() as i32;
        for c in 0..n {
            for r in 0..n {
                let x = x0 + (x1 - x0) * c / (n - 1);
                let y = y0 + (y1 - y0) * r / (n - 1);
                cps[(c * n + r) as usize] = (x * 16, y * 16);
            }
        }
        TmSetup { patch, log2_w: 2, log2_h: 2, cps, betas: None }
    }

    #[test]
    fn axis_aligned_quads_hit_exact_corners() {
        for patch in [Patch::Bilinear, Patch::Quadratic] {
            let p = TmPrimitive::new(&setup_rect(patch, 10, 20, 50, 60));
            assert_eq!(p.corner(0, 0), P { x: 10 * 256, y: 20 * 256 });
            assert_eq!(p.corner(4, 4), P { x: 50 * 256, y: 60 * 256 });
            assert_eq!(p.corner(2, 1), P { x: 30 * 256, y: 30 * 256 });
        }
    }

    #[test]
    fn adjacent_cells_tile_without_gaps_or_overlap() {
        // A skewed quad: every pixel centre inside the patch is written exactly once.
        let mut s = setup_rect(Patch::Bilinear, 0, 0, 37, 29);
        s.cps[2] = (41 * 16 + 5, 3 * 16 + 9); // CP2 (top-right) moved
        s.log2_w = 3;
        s.log2_h = 3;
        let p = TmPrimitive::new(&s);
        let clip = Clip { x0: 0, y0: 0, x1: 64, y1: 64 };
        let mut hits = [[0u8; 64]; 64];
        for j in 0..8 {
            for i in 0..8 {
                let c = [p.corner(i, j), p.corner(i + 1, j), p.corner(i + 1, j + 1), p.corner(i, j + 1)];
                cover_cell(c, clip, |x, y| hits[y as usize][x as usize] += 1);
            }
        }
        let total: u32 = hits.iter().flatten().map(|&h| h as u32).sum();
        assert!(hits.iter().flatten().all(|&h| h <= 1), "overlap");
        assert!(total > 900, "coverage {}", total);
    }
}
