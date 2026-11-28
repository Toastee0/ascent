//! The planet surface of the exit sequence (Descent's `terrain.c` and the external
//! scene of `endlevel.c`): a height-map grid, lit once from a fixed light direction,
//! textured with the level's terrain bitmap, under a starfield and a satellite (planet
//! or sun), with the mine's exit structure, the ship and the explosion as models and
//! sprites.
//!
//! Everything is emitted into a `RenderList` in painter's order, so the platform's
//! existing face drawing (software rasteriser or Direct3D) draws it unchanged:
//! `render_outside` = stars, satellite, terrain cells far to near (the mine, through a
//! callback, once the four cells under the exit are down, as `render_terrain` does),
//! the exit model, the explosion, the ship.
//!
//! Cost: the registered game's height map is 16 x 16 (225 cells, 450 triangles at
//! most, back-facing ones culled before clipping); no allocation per frame.

use alloc::vec::Vec;

use crate::math::{vec3, Mat3, Vec3};
use crate::model::{object_xform, Interpreter, ModelSet};
use crate::render::{Camera, FaceKind, RenderList, ScreenVertex, Viewport, OBJECT_SIDE};
use crate::TexKey;

/// World units between grid points (`GRID_SCALE`, 2 * 20).
pub const GRID_SCALE: f32 = 40.0;
/// World units per height-map step (`HEIGHT_SCALE`).
pub const HEIGHT_SCALE: f32 = 1.0;
/// Largest grid `load_terrain` accepts.
pub const GRID_MAX_SIZE: usize = 64;
/// How far away the satellite hangs (`SATELLITE_DIST`).
pub const SATELLITE_DIST: f32 = 1024.0;
/// How far away the space station is (`STATION_DIST`).
pub const STATION_DIST: f32 = 1024.0;
/// Stars in the sky (`MAX_STARS`).
pub const MAX_STARS: usize = 500;

/// The light direction of `build_light_table` (`{0x2e14, 0xe8f5, 0x5eb8}`).
const LIGHT_DIR: Vec3 = vec3(0x2e14 as f32 / 65536.0, 0xe8f5 as f32 / 65536.0, 0x5eb8 as f32 / 65536.0);

/// A terrain height map with its light table.
#[derive(Debug, Clone, Default)]
pub struct Terrain {
    pub w: usize,
    pub h: usize,
    /// Heights (`w * h`, row `i` = height-map row), lowest point 0.
    pub heights: Vec<u8>,
    /// Light per grid point, 0..255 (0..1 in 1/256 steps).
    pub light: Vec<u8>,
}

impl Terrain {
    /// From the height map's pixels (`load_terrain`: heights are the palette indices,
    /// shifted so the lowest is 0). `None` for an empty or oversized map.
    pub fn new(pixels: &[u8], w: usize, h: usize) -> Option<Self> {
        if w < 2 || h < 2 || w > GRID_MAX_SIZE || h > GRID_MAX_SIZE || pixels.len() < w * h {
            return None;
        }
        let min = pixels[..w * h].iter().copied().min().unwrap_or(0);
        let heights: Vec<u8> = pixels[..w * h].iter().map(|&p| p - min).collect();
        let mut t = Terrain { w, h, heights, light: alloc::vec![0; w * h] };
        t.build_light_table();
        Some(t)
    }

    /// `HEIGHT(i, j)`, clamped to the grid.
    pub fn height(&self, i: i32, j: i32) -> u8 {
        let i = i.clamp(0, self.h as i32 - 1) as usize;
        let j = j.clamp(0, self.w as i32 - 1) as usize;
        self.heights[i * self.w + j]
    }

    fn light_at(&self, i: usize, j: usize) -> f32 {
        f32::from(self.light[i * self.w + j]) * (1.0 / 256.0)
    }

    /// `get_pnt`: grid point (i, j) in the grid's own frame (x along i, z along j).
    fn grid_point(&self, i: i32, j: i32) -> Vec3 {
        vec3(GRID_SCALE * i as f32, f32::from(self.height(i, j)) * HEIGHT_SCALE, GRID_SCALE * j as f32)
    }

    /// `get_avg_light`, including its neighbour indexing (`(f + 1) % 5`).
    fn avg_light(&self, i: i32, j: i32) -> f32 {
        let pp = self.grid_point(i, j);
        let p = [
            self.grid_point(i - 1, j),
            self.grid_point(i, j - 1),
            self.grid_point(i + 1, j - 1),
            self.grid_point(i + 1, j),
            self.grid_point(i, j + 1),
            self.grid_point(i - 1, j + 1),
        ];
        let mut sum = 0.0;
        for f in 0..6 {
            // vm_vec_normal(pp, p[f], p[f+1 % 5]): cross(p1 - p0, p2 - p1), normalised.
            let n = (p[f] - pp).cross(p[(f + 1) % 5] - p[f]).normalized();
            sum += -n.dot(LIGHT_DIR);
        }
        sum / 6.0
    }

    /// `build_light_table`: the average face light at each grid point, scaled so the
    /// darkest point is 0 and the brightest just under 1. Row and column 0, which
    /// Descent leaves unset, copy their neighbour.
    fn build_light_table(&mut self) {
        let (w, h) = (self.w, self.h);
        let mut raw = alloc::vec![0.0f32; w * h];
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for i in 1..h {
            for j in 1..w {
                let l = self.avg_light(i as i32, j as i32);
                raw[i * w + j] = l;
                lo = lo.min(l);
                hi = hi.max(l);
            }
        }
        for i in 1..h {
            for j in 1..w {
                let l = raw[i * w + j];
                let v = if hi > lo { ((l - lo) / (hi - lo) * 256.0) as i32 } else { (l * 256.0) as i32 };
                self.light[i * w + j] = v.clamp(0, 255) as u8;
            }
        }
        for i in 0..h {
            self.light[i * w] = self.light[i * w + 1];
        }
        for j in 0..w {
            self.light[j] = self.light[w + j];
        }
    }
}

/// An IFF bitmap (terrain texture or satellite) as a game texture: its own palette
/// mapped to the game palette (`gr_remap_bitmap_good`: nearest colour in 6-bit units),
/// its transparent colour (`bbm::transparent_color`) to `TRANSPARENT`, resampled to
/// 64 x 64 if it is another size. Done once per level.
pub fn iff_texture(img: &ascent_formats::pcx::Image, transparent: Option<u8>, pal: &ascent_formats::palette::Palette) -> Option<crate::texture::Texture8> {
    use crate::texture::TEX_SIZE;
    use ascent_formats::palette::TRANSPARENT;
    let (w, h) = (usize::from(img.width), usize::from(img.height));
    if w == 0 || h == 0 || img.pixels.len() < w * h {
        return None;
    }
    let mut map = [0u8; 256];
    for (i, m) in map.iter_mut().enumerate() {
        let want = img.palette[i].map(|c| i32::from(c >> 2));
        let mut best = (i32::MAX, 0u8);
        for k in 0..254usize {
            let c = pal.rgb6[k];
            let d: i32 = (0..3).map(|j| (want[j] - i32::from(c[j])).pow(2)).sum();
            if d < best.0 {
                best = (d, k as u8);
            }
        }
        *m = best.1;
    }
    let mut pixels = alloc::vec![0u8; TEX_SIZE * TEX_SIZE];
    let mut holes = false;
    for y in 0..TEX_SIZE {
        for x in 0..TEX_SIZE {
            let s = img.pixels[(y * h / TEX_SIZE) * w + x * w / TEX_SIZE];
            pixels[y * TEX_SIZE + x] = if Some(s) == transparent {
                holes = true;
                TRANSPARENT
            } else {
                map[usize::from(s)]
            };
        }
    }
    Some(crate::texture::Texture8 { pixels, transparent: holes })
}

/// Descent's `generate_starfield`: directions in the surface's frame (x, z within
/// +-4096, y 0..2048: the upper half of the sky), from Watcom's `rand()` sequence.
pub fn starfield(seed: u32) -> Vec<Vec3> {
    let mut s = seed;
    let mut rand = || {
        s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((s >> 16) & 0x7fff) as i32
    };
    (0..MAX_STARS)
        .map(|_| {
            let x = (rand() - 16384) as f32 * (16384.0 / 65536.0);
            let z = (rand() - 16384) as f32 * (16384.0 / 65536.0);
            let y = (rand() / 2) as f32 * (16384.0 / 65536.0);
            vec3(x, y, z)
        })
        .collect()
}

/// A model to draw: (model number, position, orientation rows).
pub type Placed = (u16, Vec3, Mat3);

/// Everything outside the mine, as positioned by the exit sequence.
pub struct OutsideScene<'a> {
    pub terrain: &'a Terrain,
    pub terrain_tex: TexKey,
    /// `mine_ground_exit_point`: the grid point under the exit (`exit_cell`) sits here.
    pub ground: Vec3,
    /// `surface_orient`: the grid's i axis is `r`, its j axis `f`, heights go along `u`.
    pub surface: Mat3,
    /// `(exit_point_bmx, exit_point_bmy)` from the `.end` file.
    pub exit_cell: (i32, i32),
    /// Star directions (`starfield`) in the surface frame and a flat white texture.
    pub stars: &'a [Vec3],
    pub star_tex: TexKey,
    /// Pixels per star (1 at 320 wide).
    pub star_size: f32,
    /// (position, up vector to the top of the rod, half width, texture).
    pub satellite: Option<(Vec3, Vec3, f32, TexKey)>,
    pub exit_model: Option<Placed>,
    /// The big explosion at the tunnel mouth: (position, half width, half height, game bitmap).
    pub explosion: Option<(Vec3, f32, f32, u16)>,
    pub ship: Option<Placed>,
}

/// A vertex in view space with its attributes.
#[derive(Debug, Clone, Copy, Default)]
struct V {
    p: Vec3,
    u: f32,
    v: f32,
    l: f32,
}

const MAX_V: usize = 24;

/// Near plane and the four screen edges (`n . p >= d`).
fn planes(vp: &Viewport) -> [(Vec3, f32); 5] {
    [
        (vec3(0.0, 0.0, 1.0), vp.near),
        (vec3(vp.fx, 0.0, vp.cx), 0.0),
        (vec3(-vp.fx, 0.0, vp.width - vp.cx), 0.0),
        (vec3(0.0, -vp.fy, vp.cy), 0.0),
        (vec3(0.0, vp.fy, vp.height - vp.cy), 0.0),
    ]
}

/// Clips a convex view-space polygon to the frustum and appends it.
fn emit(vp: &Viewport, pl: &[(Vec3, f32); 5], src: &[V], tex: TexKey, see_through: bool, object: Option<u16>, out: &mut RenderList) {
    let mut a = [V::default(); MAX_V];
    let mut b = [V::default(); MAX_V];
    let mut n = src.len().min(MAX_V);
    a[..n].copy_from_slice(&src[..n]);
    for &(pn, pd) in pl {
        let mut inside = 0;
        let mut d = [0.0f32; MAX_V];
        for k in 0..n {
            d[k] = pn.dot(a[k].p) - pd;
            inside += usize::from(d[k] >= 0.0);
        }
        if inside == n {
            continue;
        }
        if inside == 0 {
            return;
        }
        let mut m = 0;
        for k in 0..n {
            let (cur, dc) = (a[k], d[k]);
            let (prv, dp) = if k == 0 { (a[n - 1], d[n - 1]) } else { (a[k - 1], d[k - 1]) };
            if (dc >= 0.0) != (dp >= 0.0) && m < MAX_V {
                let t = dp / (dp - dc);
                b[m] = V { p: prv.p.lerp(cur.p, t), u: prv.u + (cur.u - prv.u) * t, v: prv.v + (cur.v - prv.v) * t, l: prv.l + (cur.l - prv.l) * t };
                m += 1;
            }
            if dc >= 0.0 && m < MAX_V {
                b[m] = cur;
                m += 1;
            }
        }
        n = m;
        a[..n].copy_from_slice(&b[..n]);
        if n < 3 {
            return;
        }
    }
    let mut sv = [ScreenVertex::default(); MAX_V];
    for k in 0..n {
        let p = a[k].p;
        let (x, y) = vp.project(p);
        sv[k] = ScreenVertex { x, y, z: p.z, inv_z: 1.0 / p.z, u: a[k].u, v: a[k].v, light: a[k].l };
    }
    out.push_face(&sv[..n], tex, FaceKind::Polygon, see_through, 0, OBJECT_SIDE, object);
}

/// `render_terrain`: the grid cells in Descent's order (from the grid's far edges in
/// towards the cell under the viewer), back faces culled. `mine` runs once the four
/// cells around the exit point are down (`render_mine(exit_segnum)` in `draw_cell`).
pub fn render_terrain(sc: &OutsideScene, cam: &Camera, vp: &Viewport, out: &mut RenderList, mine: &mut dyn FnMut(&mut RenderList)) {
    let t = sc.terrain;
    let (org_i, org_j) = (sc.exit_cell.1, sc.exit_cell.0);
    let s = &sc.surface;
    let start = sc.ground - s.r * (org_i as f32 * GRID_SCALE) - s.f * (org_j as f32 * GRID_SCALE);
    let rel = cam.pos - start;
    let (high_i, high_j) = (t.h as i32 - 1, t.w as i32 - 1);
    // Integer division truncating towards zero, as Descent's fixed-point divide.
    let viewer_i = ((rel.dot(s.r) / GRID_SCALE) as i32).clamp(0, high_i);
    let viewer_j = ((rel.dot(s.f) / GRID_SCALE) as i32).clamp(0, high_j);
    let pl = planes(vp);
    let mut tiles = 0u8;
    let mut cell = |i: i32, j: i32, out: &mut RenderList, tiles: &mut u8| {
        let world = |ii: i32, jj: i32| start + s.r * (ii as f32 * GRID_SCALE) + s.f * (jj as f32 * GRID_SCALE) + s.u * (f32::from(t.height(ii, jj)) * HEIGHT_SCALE);
        let (p0, p1, p2, p3) = (world(i, j), world(i, j + 1), world(i + 1, j + 1), world(i + 1, j));
        let lt = |ii: i32, jj: i32| t.light_at(ii as usize, jj as usize);
        let uv = |ii: i32, jj: i32| (ii as f32 * 0.25, jj as f32 * 0.25);
        // Two triangles: (i,j) (i,j+1) (i+1,j) and (i,j+1) (i+1,j+1) (i+1,j).
        for tri in [[(p0, i, j), (p1, i, j + 1), (p3, i + 1, j)], [(p1, i, j + 1), (p2, i + 1, j + 1), (p3, i + 1, j)]] {
            // g3_check_and_draw_tmap: drawn when its normal faces the eye.
            let n = (tri[1].0 - tri[0].0).cross(tri[2].0 - tri[1].0);
            if n.dot(tri[0].0 - cam.pos) >= 0.0 {
                continue;
            }
            let mut v = [V::default(); 3];
            for (k, &(p, ii, jj)) in tri.iter().enumerate() {
                let (u, vv) = uv(ii, jj);
                v[k] = V { p: cam.to_view(p), u, v: vv, l: lt(ii, jj) };
            }
            emit(vp, &pl, &v, sc.terrain_tex, false, None, out);
        }
        if i == org_i && j == org_j {
            *tiles |= 1;
        }
        if i == org_i - 1 && j == org_j {
            *tiles |= 2;
        }
        if i == org_i && j == org_j - 1 {
            *tiles |= 4;
        }
        if i == org_i - 1 && j == org_j - 1 {
            *tiles |= 8;
        }
        if *tiles == 0xf {
            mine(out);
            *tiles = 0x10;
        }
    };
    // Rows before the viewer's, then rows after it (from the far end back), each row
    // from both ends in towards the viewer's column.
    for i in 0..viewer_i {
        for j in 0..viewer_j {
            cell(i, j, out, &mut tiles);
        }
        for j in (viewer_j..high_j).rev() {
            cell(i, j, out, &mut tiles);
        }
    }
    for i in (viewer_i..high_i).rev() {
        for j in 0..viewer_j {
            cell(i, j, out, &mut tiles);
        }
        for j in (viewer_j..high_j).rev() {
            cell(i, j, out, &mut tiles);
        }
    }
    if tiles & 0x10 == 0 {
        // The exit is off the grid: the mine still has to be drawn.
        mine(out);
    }
}

/// `draw_stars`: one dot per star in front of the camera (directions only: the stars
/// are infinitely far), dimmer in groups of 64.
pub fn render_stars(sc: &OutsideScene, cam: &Camera, vp: &Viewport, out: &mut RenderList) {
    let s = &sc.surface;
    let mut intensity = 31.0f32;
    let k = sc.star_size.max(1.0);
    for (n, st) in sc.stars.iter().enumerate() {
        if n & 63 == 0 && n > 0 {
            intensity -= 3.0;
        }
        let d = s.r * st.x + s.u * st.y + s.f * st.z;
        let p = cam.orient.transform(d);
        if p.z <= 0.0 {
            continue;
        }
        let (x, y) = vp.project(p);
        if x < 0.0 || y < 0.0 || x + k > vp.width || y + k > vp.height {
            continue;
        }
        let (x, y) = ((x as i32) as f32, (y as i32) as f32);
        let l = intensity / 31.0;
        let iz = 1.0 / p.z;
        let c = |x: f32, y: f32| ScreenVertex { x, y, z: p.z, inv_z: iz, u: 0.5, v: 0.5, light: l };
        out.push_face(&[c(x, y), c(x + k, y), c(x + k, y + k), c(x, y + k)], sc.star_tex, FaceKind::Polygon, false, 0, OBJECT_SIDE, None);
    }
}

/// `g3_draw_rod_tmap`: a bitmap from `bot` to `top` (world), `half_w` either side of
/// the rod, turned to face the camera about the rod's axis. `v` runs 0 at the top to 1
/// at the bottom.
#[allow(clippy::too_many_arguments)]
pub fn render_rod(bot: Vec3, top: Vec3, half_w: f32, tex: TexKey, light: f32, cam: &Camera, vp: &Viewport, out: &mut RenderList) {
    let (b, t) = (cam.to_view(bot), cam.to_view(top));
    let delta = (b - t).normalized();
    let norm = delta.cross(t.normalized()).normalized();
    let w = vec3(norm.x * half_w, norm.y * half_w, 0.0);
    let v = [
        V { p: t + w, u: 0.0, v: 0.0, l: light },
        V { p: t - w, u: 1.0, v: 0.0, l: light },
        V { p: b - w, u: 1.0, v: 1.0, l: light },
        V { p: b + w, u: 0.0, v: 1.0, l: light },
    ];
    emit(vp, &planes(vp), &v, tex, true, None, out);
}

/// A camera-facing sprite (fireballs) of the given half extents.
pub fn render_sprite(pos: Vec3, half_w: f32, half_h: f32, tex: TexKey, cam: &Camera, vp: &Viewport, out: &mut RenderList) {
    let c = cam.to_view(pos);
    let v = [
        V { p: vec3(c.x - half_w, c.y + half_h, c.z), u: 0.0, v: 0.0, l: 1.0 },
        V { p: vec3(c.x + half_w, c.y + half_h, c.z), u: 1.0, v: 0.0, l: 1.0 },
        V { p: vec3(c.x + half_w, c.y - half_h, c.z), u: 1.0, v: 1.0, l: 1.0 },
        V { p: vec3(c.x - half_w, c.y - half_h, c.z), u: 0.0, v: 1.0, l: 1.0 },
    ];
    emit(vp, &planes(vp), &v, tex, true, Some(u16::MAX), out);
}

/// `draw_polygon_model` outside the mine: the whole model, its polygons back to front,
/// clipped to the screen. Skipped when its bounding sphere is off screen.
#[allow(clippy::too_many_arguments)]
pub fn render_model(models: &ModelSet, interp: &mut Interpreter, placed: Placed, light: f32, cam: &Camera, vp: &Viewport, out: &mut RenderList) {
    let (model, pos, orient) = placed;
    let Some(m) = models.models.get(usize::from(model)) else { return };
    let c = cam.to_view(pos);
    let pl = planes(vp);
    for &(n, d) in &pl {
        if n.dot(c) - d < -m.radius * n.len() {
            return;
        }
    }
    let xf = object_xform(cam, pos, &orient);
    let _ = interp.draw(m, &xf, light, None, &mut |mp| {
        let mut v = [V::default(); MAX_V];
        let k = mp.verts.len().min(MAX_V);
        for (d, (p, uv)) in v.iter_mut().zip(mp.verts.iter().zip(mp.uv)) {
            *d = V { p: *p, u: uv[0], v: uv[1], l: mp.light };
        }
        // The backends take holes from the texture itself.
        emit(vp, &pl, &v[..k], mp.tex, false, Some(model), out);
    });
}

/// Appends `src`'s faces to `out` (the mine rendered on its own, for the `mine`
/// callback), the walls' light scaled by `light` (0 once the mine's lights went out).
pub fn append_list(out: &mut RenderList, src: &RenderList, light: f32) {
    let mut v = [ScreenVertex::default(); 255];
    for f in &src.faces {
        let fv = src.face_verts(f);
        let n = fv.len().min(255);
        let l = if f.object.is_none() { light } else { 1.0 };
        v[..n].copy_from_slice(&fv[..n]);
        for x in &mut v[..n] {
            x.light *= l;
        }
        out.push_face(&v[..n], f.tex, f.kind, f.see_through, f.segment, f.side, f.object);
    }
}

/// `render_external_scene`: the whole outside view, painter's order. `mine` draws the
/// mine (seen through the tunnel mouth) when the terrain under it is down.
#[allow(clippy::too_many_arguments)]
pub fn render_outside(sc: &OutsideScene, models: &ModelSet, interp: &mut Interpreter, cam: &Camera, vp: &Viewport, out: &mut RenderList, mine: &mut dyn FnMut(&mut RenderList)) {
    out.clear();
    render_stars(sc, cam, vp, out);
    if let Some((pos, up, half_w, tex)) = sc.satellite {
        if cam.to_view(pos).z > 0.0 {
            render_rod(pos, pos + up, half_w, tex, 1.0, cam, vp, out);
        }
    }
    render_terrain(sc, cam, vp, out, mine);
    if let Some(e) = sc.exit_model {
        render_model(models, interp, e, 1.0, cam, vp, out);
    }
    if let Some((pos, hw, hh, bm)) = sc.explosion {
        render_sprite(pos, hw, hh, TexKey::bitmap(bm), cam, vp, out);
    }
    if let Some(s) = sc.ship {
        render_model(models, interp, s, 1.0, cam, vp, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(n: usize) -> Terrain {
        Terrain::new(&alloc::vec![7u8; n * n], n, n).unwrap()
    }

    fn scene(t: &Terrain) -> OutsideScene<'_> {
        OutsideScene {
            terrain: t,
            terrain_tex: TexKey::external(0),
            ground: Vec3::ZERO,
            surface: Mat3::IDENTITY,
            exit_cell: (8, 8),
            stars: &[],
            star_tex: TexKey::flat(255),
            star_size: 1.0,
            satellite: None,
            exit_model: None,
            explosion: None,
            ship: None,
        }
    }

    #[test]
    fn heights_start_at_zero_and_light_is_bounded() {
        let mut px = alloc::vec![0u8; 16 * 16];
        for (k, p) in px.iter_mut().enumerate() {
            *p = 40 + ((k * 7) % 13) as u8;
        }
        let t = Terrain::new(&px, 16, 16).unwrap();
        assert_eq!(t.heights.iter().copied().min(), Some(0));
        assert!(t.light.iter().any(|&l| l > 200) && t.light.iter().any(|&l| l < 50));
        assert!(Terrain::new(&px, 65, 1).is_none());
    }

    #[test]
    fn flat_ground_seen_from_above_fills_the_lower_screen() {
        let t = flat(16);
        let sc = scene(&t);
        // 30 units up over the exit, looking level along +j.
        let cam = Camera { pos: vec3(0.0, 30.0, 0.0), orient: Mat3::IDENTITY };
        let vp = Viewport::descent(320, 240);
        let mut out = RenderList::default();
        let mut mine_calls = 0;
        render_terrain(&sc, &cam, &vp, &mut out, &mut |_| mine_calls += 1);
        assert_eq!(mine_calls, 1);
        assert!(out.faces.len() > 50, "{} faces", out.faces.len());
        for f in &out.faces {
            for v in out.face_verts(f) {
                assert!(v.y >= vp.cy - 0.01 && v.y <= vp.height + 0.01 && v.x >= -0.01 && v.x <= vp.width + 0.01, "{v:?}");
                assert!(v.z >= vp.near && v.u.is_finite() && v.light >= 0.0);
            }
        }
        // From below the ground nothing faces the camera.
        let under = Camera { pos: vec3(0.0, -30.0, 0.0), orient: Mat3::look_along(vec3(0.0, 0.5, 1.0), vec3(0.0, 1.0, 0.0)) };
        out.clear();
        render_terrain(&sc, &under, &vp, &mut out, &mut |_| {});
        assert_eq!(out.faces.len(), 0);
    }

    #[test]
    fn far_cells_come_first() {
        let t = flat(16);
        let sc = scene(&t);
        let cam = Camera { pos: vec3(0.0, 30.0, 0.0), orient: Mat3::IDENTITY };
        let vp = Viewport::descent(320, 240);
        let mut out = RenderList::default();
        render_terrain(&sc, &cam, &vp, &mut out, &mut |_| {});
        let first = out.face_verts(&out.faces[0]).iter().map(|v| v.z).fold(0.0f32, f32::max);
        let last = out.face_verts(out.faces.last().unwrap()).iter().map(|v| v.z).fold(0.0f32, f32::max);
        assert!(first > last, "{first} {last}");
    }

    #[test]
    fn stars_are_in_the_upper_sky() {
        let s = starfield(1);
        assert_eq!(s.len(), MAX_STARS);
        assert!(s.iter().all(|v| v.y >= 0.0 && v.x.abs() <= 4096.0 && v.z.abs() <= 4096.0));
        let t = flat(16);
        let mut sc = scene(&t);
        sc.stars = &s;
        let up = Camera { pos: Vec3::ZERO, orient: Mat3::look_along(vec3(0.0, 1.0, 0.1), vec3(0.0, 0.0, 1.0)) };
        let mut out = RenderList::default();
        render_stars(&sc, &up, &Viewport::descent(320, 240), &mut out);
        assert!(out.faces.len() > 20);
        out.clear();
        let down = Camera { pos: Vec3::ZERO, orient: Mat3::look_along(vec3(0.0, -1.0, 0.1), vec3(0.0, 0.0, 1.0)) };
        render_stars(&sc, &down, &Viewport::descent(320, 240), &mut out);
        assert_eq!(out.faces.len(), 0);
    }

    #[test]
    fn rod_faces_the_camera() {
        let cam = Camera { pos: Vec3::ZERO, orient: Mat3::IDENTITY };
        let vp = Viewport::descent(320, 240);
        let mut out = RenderList::default();
        render_rod(vec3(0.0, -50.0, 500.0), vec3(0.0, 50.0, 500.0), 40.0, TexKey::external(1), 1.0, &cam, &vp, &mut out);
        assert_eq!(out.faces.len(), 1);
        let v = out.face_verts(&out.faces[0]);
        assert_eq!(v.len(), 4);
        let xs: Vec<f32> = v.iter().map(|v| v.x).collect();
        let w = xs.iter().copied().fold(f32::MIN, f32::max) - xs.iter().copied().fold(f32::MAX, f32::min);
        assert!((w - 80.0 * vp.fx / 500.0).abs() < 0.5, "{w}");
        assert!(out.faces[0].see_through);
    }
}
