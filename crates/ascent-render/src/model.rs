//! Polygon model (POF data) interpreter: runs a model's opcode stream (see
//! `ascent_formats::polymodel`) like Descent's `g3_draw_polygon_model`, producing
//! view-space polygons in back-to-front order.
//!
//! - `DEFPOINTS` / `DEFP_START` transform points into the shared point list;
//! - `FLATPOLY` / `TMAPPOLY` are drawn only when facing the eye (back-face cull);
//! - `SORTNORM` is a BSP node: the side of its plane away from the eye goes first;
//! - `SUBCALL` runs a submodel at its offset, turned by its joint angles when the
//!   object has a pose (`draw_posed`: robots animating, Descent's `anim_angles`);
//! - `GLOW` and `RODBM` are skipped (no D1 robot, reactor or exit model uses rods).
//!
//! Models never need a depth buffer: the BSP order plus culling is exact for one model.

use alloc::vec::Vec;

use ascent_formats::ham::Ham;
use ascent_formats::level::Fix;
use ascent_formats::polymodel::{decode, Op, MAX_POINTS_PER_POLY};
use ascent_formats::{Error, Result};

use crate::math::{fix_to_f32, vec3, Vec3};
use crate::TexKey;

/// A submodel of a model (Descent's `submodel_*` arrays): its parent and where it sits
/// in the parent's frame. Submodel 0 is the body; guns and joints hang off it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Submodel {
    /// 255 for the root.
    pub parent: u8,
    pub offset: Vec3,
    pub radius: f32,
    /// Offset of the submodel's own code in `Model::data` (for drawing it alone).
    pub code: u32,
}

/// A drawable model: code plus the game bitmaps its texture numbers refer to.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub data: Vec<u8>,
    /// Game bitmap index (PIG index + 1) per model texture number.
    pub textures: Vec<u16>,
    /// Bounding radius in world units.
    pub radius: f32,
    /// Lower-detail model to use far away (Descent's `simpler_model`), if any.
    pub simpler: Option<u16>,
    /// Per submodel (index = the `SUBCALL` anim index), for gun points, joint
    /// animation and debris.
    pub submodels: Vec<Submodel>,
}

/// All polygon models of the game, indexed by model number.
#[derive(Debug, Clone, Default)]
pub struct ModelSet {
    pub models: Vec<Model>,
}

impl ModelSet {
    /// The registered game's models (copied out of the HAM tables).
    pub fn from_ham(ham: &Ham) -> Self {
        let models = ham
            .models
            .iter()
            .enumerate()
            .map(|(i, m)| Model {
                data: m.data.clone(),
                textures: ham.model_textures(i),
                radius: fix_to_f32(m.rad),
                simpler: (m.simpler_model != 0).then(|| u16::from(m.simpler_model) - 1),
                submodels: (0..usize::from(m.n_models))
                    .map(|s| Submodel { parent: m.submodel_parents[s], offset: Vec3::from_fix(m.submodel_offsets[s]), radius: fix_to_f32(m.submodel_rads[s]), code: m.submodel_ptrs[s].max(0) as u32 })
                    .collect(),
            })
            .collect();
        Self { models }
    }

    /// Descent's load-time colour remap (`g3_init_polygon_model` / interp.asm): a
    /// `FLATPOLY`'s colour word is RGB555 in the POF/HAM data and becomes the nearest
    /// palette index (`gr_find_closest_color_15bpp`). For models loaded from POF files
    /// (shareware: `objects::shareware_objects` does it); the registered HAM's models
    /// are stored already mapped. Call once, before drawing (the interpreter emits
    /// `TexKey::flat(colour)`). Without it a red laser bolt (0x7C00) reads as palette
    /// 0, black.
    pub fn remap_flat_colors(&mut self, pal: &ascent_formats::palette::Palette) {
        for m in &mut self.models {
            let mut at = Vec::new();
            let _ = flat_poly_offsets(&m.data, 0, &mut at, 0);
            // Shared code paths are reached more than once: remap each polygon once.
            at.sort_unstable();
            at.dedup();
            for &a in &at {
                let w = a + 28;
                if w + 2 <= m.data.len() {
                    let rgb = u16::from_le_bytes([m.data[w], m.data[w + 1]]);
                    let c = u16::from(pal.closest_15bpp(rgb));
                    m.data[w..w + 2].copy_from_slice(&c.to_le_bytes());
                }
            }
        }
    }
}

/// Byte offsets of every `FLATPOLY` reachable from `at` (all `SORTNORM` / `SUBCALL`
/// branches).
fn flat_poly_offsets(data: &[u8], mut at: usize, out: &mut Vec<usize>, depth: u32) -> Result<()> {
    if depth > 64 {
        return Err(Error::Invalid { what: "model nesting depth", value: depth.into() });
    }
    loop {
        let (op, size) = decode(data, at)?;
        match op {
            Op::Eof => return Ok(()),
            Op::Poly(p) if !p.textured() => out.push(at),
            Op::SortNorm { front, back, .. } => {
                flat_poly_offsets(data, front, out, depth + 1)?;
                flat_poly_offsets(data, back, out, depth + 1)?;
            }
            Op::SubCall { code, .. } => flat_poly_offsets(data, code, out, depth + 1)?,
            _ => {}
        }
        at += size;
    }
}

/// Model space -> view space: `view = ex * x + ey * y + ez * z + t`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelXform {
    pub ex: Vec3,
    pub ey: Vec3,
    pub ez: Vec3,
    pub t: Vec3,
}

impl ModelXform {
    pub fn rotate(&self, v: Vec3) -> Vec3 {
        self.ex * v.x + self.ey * v.y + self.ez * v.z
    }
    pub fn apply(&self, v: Vec3) -> Vec3 {
        self.rotate(v) + self.t
    }
    fn translated(&self, offset: Vec3) -> Self {
        Self { t: self.apply(offset), ..*self }
    }
    /// A child frame at `offset` turned by `m` (`g3_start_instance_matrix`: child
    /// point p sits at offset + m.r * p.x + m.u * p.y + m.f * p.z in this frame).
    fn instance(&self, offset: Vec3, m: &crate::Mat3) -> Self {
        Self { ex: self.rotate(m.r), ey: self.rotate(m.u), ez: self.rotate(m.f), t: self.apply(offset) }
    }
}

/// Joint angles of a model's submodels (pitch, bank, heading; 65536 = one turn), as
/// Descent's `anim_angles`. Submodel 0 (the body) never turns.
pub type JointPose = [[i16; 3]; MAX_SUBMODELS];

/// Most submodels in a Descent 1 model.
pub const MAX_SUBMODELS: usize = 10;

/// `(sin, cos)` of an angle in turns (x87-friendly polynomial, ~1e-6).
pub fn sin_cos_turns(turns: f32) -> (f32, f32) {
    const TAU: f32 = 2.0 * core::f32::consts::PI;
    const PI: f32 = core::f32::consts::PI;
    let k = (turns + if turns >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32;
    let mut r = (turns - k) * TAU;
    let mut csign = 1.0;
    if r > PI * 0.5 {
        r = PI - r;
        csign = -1.0;
    } else if r < -PI * 0.5 {
        r = -PI - r;
        csign = -1.0;
    }
    let r2 = r * r;
    let s = r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 + r2 * (-1.0 / 5040.0 + r2 * (1.0 / 362_880.0)))));
    let c = 1.0 + r2 * (-0.5 + r2 * (1.0 / 24.0 + r2 * (-1.0 / 720.0 + r2 * (1.0 / 40320.0 - r2 * (1.0 / 3_628_800.0)))));
    (s, c * csign)
}

/// `vm_angles_2_matrix`: rows r, u, f of the rotation for angles (p, b, h).
pub fn angles_to_matrix(a: [i16; 3]) -> crate::Mat3 {
    let k = 1.0 / 65536.0;
    let (sp, cp) = sin_cos_turns(f32::from(a[0]) * k);
    let (sb, cb) = sin_cos_turns(f32::from(a[1]) * k);
    let (sh, ch) = sin_cos_turns(f32::from(a[2]) * k);
    let (sbsh, cbch, cbsh, sbch) = (sb * sh, cb * ch, cb * sh, sb * ch);
    crate::Mat3 {
        r: vec3(cbch + sp * sbsh, sb * cp, sp * sbch - cbsh),
        u: vec3(sp * cbsh - sbch, cb * cp, sbsh + sp * cbch),
        f: vec3(sh * cp, -sp, ch * cp),
    }
}

/// 0..1 without `f32::clamp` (its NaN assert path).
#[allow(clippy::manual_clamp)]
fn clamp01(x: f32) -> f32 {
    if x < 0.0 {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

fn fvec(v: [Fix; 3]) -> Vec3 {
    Vec3::from_fix(v)
}

/// One output polygon in view space.
pub struct ModelPoly<'a> {
    pub verts: &'a [Vec3],
    /// Texture coordinates per vertex (1.0 = the whole bitmap).
    pub uv: &'a [[f32; 2]],
    pub tex: TexKey,
    /// Descent's model shading: `light * (1/4 + 3/4 * facing)`, 0..1.
    pub light: f32,
}

/// Reusable interpreter state (the point list).
#[derive(Default)]
pub struct Interpreter {
    points: Vec<Vec3>,
    pub polys_drawn: u32,
    pub polys_culled: u32,
}

impl Interpreter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `model` with transform `xf`, calling `emit` for every visible polygon in
    /// back-to-front order. `light` (0..1) is the object's light; `tmap_override`
    /// replaces every texture with a wall texture (Descent's per-object override).
    pub fn draw(
        &mut self,
        model: &Model,
        xf: &ModelXform,
        light: f32,
        tmap_override: Option<u16>,
        emit: &mut dyn FnMut(&ModelPoly),
    ) -> Result<()> {
        let mut ctx = Ctx { model, light, tmap_override, emit, pose: None };
        self.exec(&mut ctx, 0, xf, 0)
    }

    /// `draw` with joint angles (`g3_draw_polygon_model` with `anim_angles`): each
    /// `SUBCALL` turns its submodel by `pose[submodel]` (pitch, bank, heading in 16-bit
    /// angle units) about the submodel's offset in its parent.
    pub fn draw_posed(
        &mut self,
        model: &Model,
        xf: &ModelXform,
        light: f32,
        tmap_override: Option<u16>,
        pose: Option<&JointPose>,
        emit: &mut dyn FnMut(&ModelPoly),
    ) -> Result<()> {
        let mut ctx = Ctx { model, light, tmap_override, emit, pose };
        self.exec(&mut ctx, 0, xf, 0)
    }

    /// Like `draw`, but runs only submodel `submodel`'s code (debris: one piece of a
    /// robot, drawn about the object's own origin, as Descent's `subobj_flags` do).
    pub fn draw_submodel(
        &mut self,
        model: &Model,
        submodel: u8,
        xf: &ModelXform,
        light: f32,
        tmap_override: Option<u16>,
        emit: &mut dyn FnMut(&ModelPoly),
    ) -> Result<()> {
        let Some(sub) = model.submodels.get(usize::from(submodel)) else {
            return Err(Error::Invalid { what: "model submodel", value: submodel.into() });
        };
        let at = sub.code as usize;
        if at >= model.data.len() {
            return Err(Error::Invalid { what: "model submodel code", value: at as i64 });
        }
        let mut ctx = Ctx { model, light, tmap_override, emit, pose: None };
        self.exec(&mut ctx, at, xf, 0)
    }

    fn exec(&mut self, ctx: &mut Ctx, mut at: usize, xf: &ModelXform, depth: u32) -> Result<()> {
        if depth > 64 {
            return Err(Error::Invalid { what: "model nesting depth", value: depth.into() });
        }
        let data = &ctx.model.data[..];
        loop {
            let (op, size) = decode(data, at)?;
            match op {
                Op::Eof => return Ok(()),
                Op::DefPoints { start, n, raw } => {
                    if self.points.len() < start + n {
                        self.points.resize(start + n, Vec3::ZERO);
                    }
                    for i in 0..n {
                        self.points[start + i] = xf.apply(fvec(Op::point(raw, i)));
                    }
                }
                Op::Poly(p) => {
                    let point = xf.apply(fvec(p.point));
                    let normal = xf.rotate(fvec(p.normal));
                    // The eye is the view-space origin.
                    if normal.dot(point) >= 0.0 {
                        self.polys_culled += 1;
                    } else {
                        self.polys_drawn += 1;
                        let mut verts = [Vec3::ZERO; MAX_POINTS_PER_POLY];
                        let mut uv = [[0.0f32; 2]; MAX_POINTS_PER_POLY];
                        for i in 0..p.n {
                            verts[i] = *self.points.get(p.vert(i)).ok_or(Error::Invalid {
                                what: "model polygon vertex",
                                value: p.vert(i) as i64,
                            })?;
                            if let Some([u, v, _]) = p.uvl(i) {
                                uv[i] = [fix_to_f32(u), fix_to_f32(v)];
                            }
                        }
                        let tex = if p.textured() {
                            match ctx.tmap_override {
                                Some(t) => TexKey::new(t, 0),
                                None => TexKey::bitmap(ctx.model.textures.get(usize::from(p.value)).copied().unwrap_or(0)),
                            }
                        } else {
                            TexKey::flat(p.value as u8)
                        };
                        // Descent: color = 1/4 + 3/4 * -dot(view forward, normal), times the
                        // object light. View forward is +z; normals are unit length. Flat
                        // polygons are not lit at all (interp.asm `op_flatpoly` just sets
                        // the colour): laser bolts stay bright red in the dark.
                        let l = if p.textured() {
                            let facing = -normal.z;
                            clamp01(ctx.light * (0.25 + 0.75 * facing))
                        } else {
                            1.0
                        };
                        (ctx.emit)(&ModelPoly { verts: &verts[..p.n], uv: &uv[..p.n], tex, light: l });
                    }
                }
                Op::SortNorm { normal, point, front, back } => {
                    let point = xf.apply(fvec(point));
                    let normal = xf.rotate(fvec(normal));
                    let (first, second) = if normal.dot(point) < 0.0 { (back, front) } else { (front, back) };
                    self.exec(ctx, first, xf, depth + 1)?;
                    self.exec(ctx, second, xf, depth + 1)?;
                }
                Op::SubCall { anim, offset, code } => {
                    let a = ctx.pose.and_then(|p| p.get(usize::from(anim))).copied().unwrap_or([0; 3]);
                    let sub = if a == [0; 3] { xf.translated(fvec(offset)) } else { xf.instance(fvec(offset), &angles_to_matrix(a)) };
                    self.exec(ctx, code, &sub, depth + 1)?;
                }
                Op::Rod { .. } | Op::Glow(_) => {}
            }
            at += size;
        }
    }
}

struct Ctx<'m, 'e> {
    pose: Option<&'m JointPose>,
    model: &'m Model,
    light: f32,
    tmap_override: Option<u16>,
    emit: &'e mut dyn FnMut(&ModelPoly),
}

/// The transform for an object at `pos` with orientation rows `orient` (right, up,
/// forward), seen by a camera.
pub fn object_xform(cam: &crate::Camera, pos: Vec3, orient: &crate::Mat3) -> ModelXform {
    let c = &cam.orient;
    ModelXform {
        ex: c.transform(orient.r),
        ey: c.transform(orient.u),
        ez: c.transform(orient.f),
        t: cam.to_view(pos),
    }
}

/// Identity transform translated by `t` (handy for tests).
pub fn translation(t: Vec3) -> ModelXform {
    ModelXform { ex: vec3(1.0, 0.0, 0.0), ey: vec3(0.0, 1.0, 0.0), ez: vec3(0.0, 0.0, 1.0), t }
}

/// Builders for synthetic model data (tests).
#[cfg(test)]
pub(crate) mod build {
    use alloc::vec::Vec;

    use ascent_formats::polymodel::op;

    pub const F: i32 = 65536;

    fn fx(p: [f32; 3]) -> [i32; 3] {
        p.map(|c| (c * F as f32) as i32)
    }

    #[derive(Default)]
    pub struct Code(pub Vec<u8>);

    impl Code {
        pub fn w(&mut self, v: &[u16]) -> &mut Self {
            v.iter().for_each(|x| self.0.extend_from_slice(&x.to_le_bytes()));
            self
        }
        pub fn l(&mut self, v: &[i32]) -> &mut Self {
            v.iter().for_each(|x| self.0.extend_from_slice(&x.to_le_bytes()));
            self
        }
        pub fn pos(&self) -> usize {
            self.0.len()
        }
        pub fn defpoints(&mut self, start: u16, pts: &[[f32; 3]]) -> &mut Self {
            if start == 0 {
                self.w(&[op::DEFPOINTS, pts.len() as u16]);
            } else {
                self.w(&[op::DEFP_START, pts.len() as u16, start, 0]);
            }
            for p in pts {
                self.l(&fx(*p));
            }
            self
        }
        /// Textured polygon on `verts` with plane `point`/`normal`, texture `tex`, uvs
        /// u = corner index, v = 0.
        pub fn tmappoly(&mut self, point: [f32; 3], normal: [f32; 3], tex: u16, verts: &[u16]) -> &mut Self {
            let n = verts.len();
            self.w(&[op::TMAPPOLY, n as u16]);
            self.l(&fx(point));
            self.l(&fx(normal));
            self.w(&[tex]);
            self.w(verts);
            if n & 1 == 0 {
                self.w(&[0]);
            }
            for i in 0..n {
                self.l(&[i as i32 * F, 0, F]);
            }
            self
        }
        pub fn flatpoly(&mut self, point: [f32; 3], normal: [f32; 3], color: u16, verts: &[u16]) -> &mut Self {
            let n = verts.len();
            self.w(&[op::FLATPOLY, n as u16]);
            self.l(&fx(point));
            self.l(&fx(normal));
            self.w(&[color]);
            self.w(verts);
            if n & 1 == 0 {
                self.w(&[0]);
            }
            self
        }
        /// SORTNORM with placeholder offsets; returns its position for `patch`.
        pub fn sortnorm(&mut self, point: [f32; 3], normal: [f32; 3]) -> usize {
            let at = self.pos();
            self.w(&[op::SORTNORM, 0]);
            self.l(&fx(normal));
            self.l(&fx(point));
            self.w(&[0, 0]);
            at
        }
        /// SUBCALL with a placeholder code offset; returns its position.
        pub fn subcall(&mut self, offset: [f32; 3]) -> usize {
            let at = self.pos();
            self.w(&[op::SUBCALL, 0]);
            self.l(&fx(offset));
            self.w(&[0, 0]);
            at
        }
        /// Point the u16 at `field` (relative to the opcode at `at`) to the current end.
        pub fn patch(&mut self, at: usize, field: usize) {
            let rel = (self.pos() - at) as u16;
            self.0[at + field..at + field + 2].copy_from_slice(&rel.to_le_bytes());
        }
        pub fn eof(&mut self) -> &mut Self {
            self.w(&[op::EOF])
        }
    }

    /// Four squares, two at z = +1 and two at z = -1, one of each pair facing +z and
    /// one facing -z, under a SORTNORM on the plane z = 0 (front subtree: z = +1).
    /// Squares are 2x2 in x/y; a pentagon sits in a submodel offset by x = +10
    /// behind a SUBCALL, facing +z. Textures: 0, 1 (squares), 2 (pentagon); flat
    /// colours 7 (z = +1) and 9 (z = -1).
    pub fn sample() -> crate::model::Model {
        let mut c = Code::default();
        let s = 1.0;
        c.defpoints(
            0,
            &[[-s, -s, 1.0], [s, -s, 1.0], [s, s, 1.0], [-s, s, 1.0], [-s, -s, -1.0], [s, -s, -1.0], [s, s, -1.0], [-s, s, -1.0]],
        );
        let sn = c.sortnorm([0.0; 3], [0.0, 0.0, 1.0]);
        let sub = c.subcall([10.0, 0.0, 0.0]);
        c.eof();
        c.patch(sn, 28);
        c.tmappoly([0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 0, &[0, 1, 2, 3]);
        c.flatpoly([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], 7, &[3, 2, 1, 0]);
        c.eof();
        c.patch(sn, 30);
        c.tmappoly([0.0, 0.0, -1.0], [0.0, 0.0, 1.0], 1, &[4, 5, 6, 7]);
        c.flatpoly([0.0, 0.0, -1.0], [0.0, 0.0, -1.0], 9, &[7, 6, 5, 4]);
        c.eof();
        c.patch(sub, 16);
        c.defpoints(20, &[[0.0, 1.0, 0.0], [1.0, 0.3, 0.0], [0.6, -1.0, 0.0], [-0.6, -1.0, 0.0], [-1.0, 0.3, 0.0]]);
        c.tmappoly([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2, &[20, 21, 22, 23, 24]);
        c.eof();
        crate::model::Model { data: c.0, textures: alloc::vec![101, 102, 103], radius: 12.0, simpler: None, submodels: Vec::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::build::sample;
    use super::*;
    use crate::math::Mat3;
    use crate::Camera;
    use ascent_formats::polymodel::validate;

    type Out = Vec<(TexKey, Vec<Vec3>, Vec<[f32; 2]>, f32)>;

    fn run(m: &Model, eye: Vec3, forward: Vec3) -> Out {
        let cam = Camera { pos: eye, orient: Mat3::look_along(forward, vec3(0.0, 1.0, 0.0)) };
        let xf = object_xform(&cam, Vec3::ZERO, &Mat3::IDENTITY);
        let mut out = Vec::new();
        Interpreter::new()
            .draw(m, &xf, 1.0, None, &mut |p| out.push((p.tex, p.verts.to_vec(), p.uv.to_vec(), p.light)))
            .unwrap();
        out
    }

    #[test]
    fn synthetic_model_validates() {
        let m = sample();
        let st = validate(&m.data, 3).unwrap();
        assert_eq!((st.textured_polys, st.flat_polys, st.sortnorms, st.subcalls), (3, 2, 1, 1));
        assert_eq!(st.points, 25);
    }

    #[test]
    fn culls_back_faces_and_sorts_back_to_front() {
        let m = sample();
        // Eye on +z looking towards -z: the +z-facing squares and the pentagon show,
        // the far square (z = -1) first.
        let out = run(&m, vec3(0.0, 0.0, 30.0), vec3(0.0, 0.0, -1.0));
        let keys: Vec<TexKey> = out.iter().map(|o| o.0).collect();
        assert_eq!(keys, [TexKey::bitmap(102), TexKey::bitmap(101), TexKey::bitmap(103)]);
        assert!(out[0].1[0].z > out[1].1[0].z);
        // Eye on -z looking towards +z: the -z-facing flat squares, near one last.
        let out = run(&m, vec3(0.0, 0.0, -30.0), vec3(0.0, 0.0, 1.0));
        let keys: Vec<TexKey> = out.iter().map(|o| o.0).collect();
        assert_eq!(keys, [TexKey::flat(7), TexKey::flat(9)]);
        assert!(out[0].1[0].z > out[1].1[0].z);
    }

    #[test]
    fn submodel_offset_uvs_light_and_pentagon() {
        let m = sample();
        let out = run(&m, vec3(0.0, 0.0, 30.0), vec3(0.0, 0.0, -1.0));
        let (_, verts, uv, light) = &out[2];
        assert_eq!(verts.len(), 5, "polygons with more than 4 vertices pass through");
        // Submodel offset x = +10 in model space; looking down -z, model +x is view -x.
        assert!((verts[0].x + 10.0).abs() < 1e-4 && (verts[0].y - 1.0).abs() < 1e-4);
        assert!((verts[0].z - 30.0).abs() < 1e-4);
        assert_eq!(uv[3], [3.0, 0.0]);
        // Facing the eye head-on: full model light (1/4 + 3/4).
        assert!((light - 1.0).abs() < 1e-4);
        // Seen at 60 degrees off-axis the light drops to 1/4 + 3/4 * cos(60).
        let out = run(&m, vec3(0.0, 0.0, 30.0), vec3(0.866, 0.0, -0.5));
        let l = out.iter().find(|o| o.0 == TexKey::bitmap(103)).unwrap().3;
        assert!((l - 0.625).abs() < 1e-2, "{l}");
    }

    #[test]
    fn joint_pose_turns_the_submodel_about_its_offset() {
        use crate::model::{angles_to_matrix, object_xform, Interpreter, JointPose};
        let m = sample();
        let cam = crate::Camera { pos: vec3(0.0, 0.0, 30.0), orient: crate::Mat3::look_along(vec3(0.0, 0.0, -1.0), vec3(0.0, 1.0, 0.0)) };
        let xf = object_xform(&cam, Vec3::ZERO, &crate::Mat3::IDENTITY);
        let collect = |pose: Option<&JointPose>| {
            let mut v = Vec::new();
            Interpreter::new().draw_posed(&m, &xf, 1.0, None, pose, &mut |p| v.push((p.tex, p.verts.to_vec()))).unwrap();
            v
        };
        let rest = collect(None);
        assert_eq!(collect(Some(&[[0; 3]; 10])), rest, "zero angles are the rest pose");
        // A half turn of heading flips the pentagon (submodel 0's SUBCALL) about x = 10:
        // its vertex at model x = 10 - 1 stays at the same distance from the offset but
        // on the other side, and it now faces away (culled).
        let mut pose: JointPose = [[0; 3]; 10];
        pose[0] = [0, 0, -32768];
        let turned = collect(Some(&pose));
        assert!(turned.iter().all(|t| t.0 != TexKey::bitmap(103)), "the turned pentagon faces away");
        assert_eq!(turned.len(), rest.len() - 1);
        // The matrix itself: heading turns +z to +x, pitch +z to -y.
        let h = angles_to_matrix([0, 0, 16384]);
        assert!((h.f.x - 1.0).abs() < 1e-5);
        let p = angles_to_matrix([16384, 0, 0]);
        assert!((p.f.y + 1.0).abs() < 1e-5);
    }

    #[test]
    fn tmap_override_replaces_textures() {
        let m = sample();
        let cam = Camera { pos: vec3(0.0, 0.0, 30.0), orient: Mat3::look_along(vec3(0.0, 0.0, -1.0), vec3(0.0, 1.0, 0.0)) };
        let xf = object_xform(&cam, Vec3::ZERO, &Mat3::IDENTITY);
        let mut keys = Vec::new();
        Interpreter::new().draw(&m, &xf, 0.5, Some(42), &mut |p| keys.push((p.tex, p.light))).unwrap();
        assert!(!keys.is_empty() && keys.iter().all(|k| k.0 == TexKey::new(42, 0)));
        assert!(keys.iter().all(|k| (k.1 - 0.5).abs() < 1e-4));
    }

    #[test]
    fn bad_code_is_an_error_not_a_panic() {
        let mut m = sample();
        m.data[0] = 99; // unknown opcode
        let cam = Camera { pos: vec3(0.0, 0.0, 30.0), orient: Mat3::IDENTITY };
        let xf = object_xform(&cam, Vec3::ZERO, &Mat3::IDENTITY);
        assert!(Interpreter::new().draw(&m, &xf, 1.0, None, &mut |_| {}).is_err());
        m.data.truncate(10);
        assert!(Interpreter::new().draw(&m, &xf, 1.0, None, &mut |_| {}).is_err());
    }
}
