//! Dynamic light, Descent 1's `lighting.c` `set_dynamic_light`: each frame, fireballs,
//! shots, flares, powerups, robots and debris add light to the mine vertices around
//! them, on top of the level's static light (the renderer adds it per face corner and
//! saturates at full brightness, `render.c`).
//!
//! Descent lit the vertices of the segments it was about to draw; here the caller passes
//! the segments drawn last frame (`Renderer::visited`), one frame behind, which nobody
//! can see. Descent also spread the work over two frames (odd and even vertices); every
//! vertex is lit every frame here.

use alloc::vec::Vec;

use ascent_formats::gamedata::obj_type;
use ascent_render::math::{sqrt, Vec3};

use crate::game::Game;
use crate::weapons::wid;

/// `MIN_LIGHT_DIST`: nearer vertices get the light of this distance.
const MIN_DIST: f32 = 4.0;

/// `Obj_light_xlate`: flares flicker at different rates.
const FLICKER: [u32; 16] = [0x1234, 0x3321, 0x2468, 0x1735, 0x0123, 0x19af, 0x3f03, 0x232a, 0x2123, 0x39af, 0x0f03, 0x132a, 0x3123, 0x29af, 0x1f03, 0x032a];

/// The dynamic light of the mine's vertices, kept across frames (only what was set last
/// time is cleared).
#[derive(Debug, Default)]
pub struct DynamicLight {
    /// Extra light per mine vertex (0 = none), to add to the static light.
    pub light: Vec<f32>,
    /// Vertices of the segments being lit this frame.
    verts: Vec<u16>,
    seen: Vec<bool>,
}

impl DynamicLight {
    pub fn new() -> Self {
        Self::default()
    }
}

/// The distinct vertices of segment `seg` (its sides share them).
fn seg_verts(g: &Game, seg: usize, out: &mut [u16; 8]) -> usize {
    let mut n = 0;
    for side in &g.mine.segs[seg].sides {
        for &v in &side.verts {
            if !out[..n].contains(&v) && n < 8 {
                out[n] = v;
                n += 1;
            }
        }
    }
    n
}

impl Game {
    /// `set_dynamic_light` over segments `segs`: fills `d.light` for their vertices from
    /// the light-giving objects whose own segment is one of them.
    pub fn dynamic_light(&self, segs: &[u16], d: &mut DynamicLight) {
        let nv = self.mine.verts.len();
        d.light.resize(nv, 0.0);
        d.seen.resize(nv, false);
        // After a level change the list can name vertices the new, smaller mine doesn't
        // have (Carc, test 08: index 1733 of 1313); those went with the resize.
        for &v in d.verts.iter().filter(|&&v| usize::from(v) < nv) {
            d.light[usize::from(v)] = 0.0;
            d.seen[usize::from(v)] = false;
        }
        d.verts.clear();
        let mut sv = [0u16; 8];
        for &s in segs {
            let s = usize::from(s);
            if s >= self.mine.segs.len() {
                continue;
            }
            let n = seg_verts(self, s, &mut sv);
            for &v in &sv[..n] {
                if usize::from(v) < nv && !d.seen[usize::from(v)] {
                    d.seen[usize::from(v)] = true;
                    d.verts.push(v);
                }
            }
        }
        // cast_muzzle_flash_light: (1/3 s - age) x FLASH_SCALE (9), so 3 at the shot.
        for &(t, seg, pos) in self.weapons.muzzle.iter().flatten() {
            let age = self.time - t;
            if (0.0..1.0 / 3.0).contains(&age) {
                self.apply_light((1.0 / 3.0 - age) * 9.0, usize::from(seg), pos, d);
            }
        }
        let game_time = (self.time * 65536.0) as u32;
        for &s in segs {
            for &id in self.objects_in_segment(usize::from(s)) {
                let Some(o) = self.objects.get(id) else { continue };
                // The scene lists hold every segment an object touches; Descent lit from
                // the object's own segment only.
                if o.segment != s {
                    continue;
                }
                let intensity = match o.kind {
                    obj_type::FIREBALL => match self.tables.vclips.get(usize::from(o.id)) {
                        Some(v) => {
                            let play = v.frame_time * v.frames.len() as f32;
                            if o.lifetime < 4.0 && play > 0.0 {
                                o.lifetime / play * v.light
                            } else {
                                v.light
                            }
                        }
                        None => 0.0,
                    },
                    obj_type::ROBOT => 0.5,
                    obj_type::WEAPON => {
                        let l = self.tables.weapon(o.id).map_or(0.0, |w| w.light);
                        if o.id == wid::FLARE {
                            let flicker = (game_time ^ FLICKER[usize::from(id.0) & 15]) & 0x3fff;
                            2.0 * (l.min(o.lifetime) + flicker as f32 / 65536.0)
                        } else {
                            l
                        }
                    }
                    obj_type::POWERUP => self.tables.powerups.get(usize::from(o.id)).map_or(0.0, |p| p.light),
                    obj_type::DEBRIS => 0.25,
                    _ => 0.0,
                };
                if intensity > 0.0 {
                    self.apply_light(intensity, usize::from(o.segment), o.pos, d);
                }
            }
        }
    }

    /// `apply_light`: dim sources (`64 * intensity <= 8`) light only their own segment's
    /// vertices, with a sharper falloff; others every lit vertex within `64 * intensity`.
    fn apply_light(&self, intensity: f32, seg: usize, pos: Vec3, d: &mut DynamicLight) {
        let reach = intensity * 64.0;
        if reach <= 8.0 {
            let mut sv = [0u16; 8];
            let n = seg_verts(self, seg, &mut sv);
            for &v in &sv[..n] {
                let v = usize::from(v);
                let dist = (pos - self.mine.verts[v]).len() / 4.0;
                let dist = dist * dist;
                if dist < reach {
                    if !d.seen[v] {
                        // Its own segment wasn't drawn last frame: lit all the same, and
                        // cleared with the rest next time.
                        d.seen[v] = true;
                        d.verts.push(v as u16);
                    }
                    d.light[v] += intensity / dist.max(MIN_DIST);
                }
            }
        } else {
            // Squared distances first: most vertices are out of reach, and a square root
            // costs ~70 cycles on a Pentium.
            let reach2 = reach * reach;
            for &v in &d.verts {
                let v = usize::from(v);
                let d2 = (pos - self.mine.verts[v]).len_sq();
                if d2 < reach2 {
                    d.light[v] += intensity / sqrt(d2).max(MIN_DIST);
                }
            }
        }
    }
}
