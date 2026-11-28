//! Software reference rasterizer: perspective-correct textured triangles into an 8-bit
//! framebuffer, lit through the palette's fade tables like Descent's texture mapper.

use ascent_formats::palette::{Palette, TRANSPARENT};
use ascent_render::texture::{light_level, Texture8, TEX_SIZE};
use ascent_render::{ScreenVertex, Triangle};

pub struct Framebuffer {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Framebuffer {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![0; w * h],
        }
    }
}

fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

/// Top-left fill rule for a clockwise-in-screen-space (y down) triangle, so triangles
/// sharing an edge never both draw (or both skip) a pixel.
fn is_top_left(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.1 == b.1 && b.0 < a.0) || b.1 < a.1
}

/// Draw one triangle. `tex = None` draws a flat debug colour.
pub fn draw_triangle(fb: &mut Framebuffer, t: &Triangle, tex: Option<&Texture8>, pal: &Palette) {
    let mut v: [ScreenVertex; 3] = t.v;
    let p = |v: &ScreenVertex| (v.x, v.y);
    let mut area = edge(p(&v[0]), p(&v[1]), p(&v[2]));
    if area == 0.0 {
        return;
    }
    if area < 0.0 {
        v.swap(1, 2);
        area = -area;
    }
    let (a, b, c) = (p(&v[0]), p(&v[1]), p(&v[2]));
    let minx = a.0.min(b.0).min(c.0).floor().max(0.0) as usize;
    let maxx = (a.0.max(b.0).max(c.0).ceil() as isize).min(fb.w as isize - 1);
    let miny = a.1.min(b.1).min(c.1).floor().max(0.0) as usize;
    let maxy = (a.1.max(b.1).max(c.1).ceil() as isize).min(fb.h as isize - 1);
    if maxx < 0 || maxy < 0 {
        return;
    }
    let tl = [is_top_left(b, c), is_top_left(c, a), is_top_left(a, b)];
    let inv_area = 1.0 / area;
    // Perspective-correct attributes: interpolate u/z, v/z, 1/z; light is linear in
    // screen space, as in Descent's mapper.
    let uz = v.map(|q| q.u * q.inv_z * TEX_SIZE as f32);
    let vz = v.map(|q| q.v * q.inv_z * TEX_SIZE as f32);
    let iz = v.map(|q| q.inv_z);
    let li = v.map(|q| q.light);
    for y in miny..=maxy as usize {
        let py = y as f32 + 0.5;
        for x in minx..=maxx as usize {
            let pp = (x as f32 + 0.5, py);
            let w = [edge(b, c, pp), edge(c, a, pp), edge(a, b, pp)];
            if (0..3).any(|i| w[i] < 0.0 || (w[i] == 0.0 && !tl[i])) {
                continue;
            }
            let bw = w.map(|e| e * inv_area);
            let z = bw[0] * iz[0] + bw[1] * iz[1] + bw[2] * iz[2];
            let u = (bw[0] * uz[0] + bw[1] * uz[1] + bw[2] * uz[2]) / z;
            let vv = (bw[0] * vz[0] + bw[1] * vz[1] + bw[2] * vz[2]) / z;
            let l = bw[0] * li[0] + bw[1] * li[1] + bw[2] * li[2];
            let c = match tex {
                Some(tex) => {
                    let tu = (u.floor() as i32 & (TEX_SIZE as i32 - 1)) as usize;
                    let tv = (vv.floor() as i32 & (TEX_SIZE as i32 - 1)) as usize;
                    tex.pixels[tv * TEX_SIZE + tu]
                }
                None => 0xC0,
            };
            if c == TRANSPARENT {
                continue;
            }
            fb.px[y * fb.w + x] = pal.fade[light_level(l)][usize::from(c)];
        }
    }
}
