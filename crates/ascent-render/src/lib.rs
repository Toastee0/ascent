//! Descent level renderer core (no_std + alloc, f32 math for the Pentium's x87).
//!
//! Pipeline: `MineGeom::new(level, walls)` once per level, then per frame
//! `Renderer::render(mine, camera, viewport, start_segment, see_through, &mut list)`.
//! The `RenderList` holds faces in back-to-front (painter's) order, already clipped to
//! the near plane and to the portals they are seen through, so a backend can draw them
//! in order with no depth buffer:
//! - `RenderList::for_each_triangle` / `triangles()` for the Direct3D backend;
//! - `RenderList::for_each_quad` / `quads()` for the NV1 (unclipped sides keep their
//!   4 real corners);
//! - `RenderList::faces` + `face_verts` for anything else.
//!
//! Objects: `ModelSet` (polygon models, from the HAM or shareware POFs) +
//! `objects::level_objects` -> `ObjectList`, then `Renderer::render_scene(..,
//! Some(Scene { objects, models }), ..)`. Object polygons land in the same `RenderList`
//! (`Face::object` is set), in painter's order after their segment's walls, so every
//! backend draws them unchanged. `model::Interpreter` runs the POF opcode stream.
//!
//! Textures are named by `TexKey` (base tmap + overlay tmap2 with rotation; or an
//! object bitmap / flat colour, see `TexKey::bitmap` and `TexKey::flat`);
//! `texture::TextureBuilder` turns keys into 64x64 indexed / RGB555 / RGB565 textures.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod automap;
pub mod briefing;
pub mod geom;
pub mod hud;
pub mod math;
pub mod model;
pub mod objects;
pub mod render;
pub mod screens;
pub mod soft;
pub mod terrain;
pub mod texture;

#[cfg(test)]
mod tests;

pub use geom::{MineGeom, Split};
pub use math::{Mat3, Vec3};
pub use model::{Model, ModelSet};
pub use objects::{ObjectList, SceneObject, Shape};
pub use render::{
    Camera, ClipMode, Face, FaceKind, Quad, RenderList, Renderer, Scene, ScreenVertex, SideView,
    Triangle, Viewport, WallView, OBJECT_SIDE,
};

/// A side's texture: base `tmap` (low 16 bits) and the raw `tmap2` (high 16 bits: low
/// 14 bits overlay texture, 0 = none; top 2 bits rotation 0..3 in 90-degree steps).
///
/// Objects reuse the same key space with two encodings `new` never produces (a
/// rotation without an overlay): `TexKey::bitmap` names a game bitmap directly (model
/// textures, sprite frames) and `TexKey::flat` a solid palette colour (flat-shaded
/// model polygons). `TextureBuilder` understands all three.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TexKey(pub u32);

impl TexKey {
    pub fn new(tmap: u16, tmap2: u16) -> Self {
        // No overlay: drop stray rotation bits so equal-looking sides share a key.
        let tmap2 = if tmap2 & 0x3FFF == 0 { 0 } else { tmap2 };
        TexKey(u32::from(tmap) | (u32::from(tmap2) << 16))
    }
    pub fn base(self) -> u16 {
        self.0 as u16
    }
    pub fn overlay(self) -> Option<u16> {
        let o = (self.0 >> 16) as u16 & 0x3FFF;
        (o != 0).then_some(o)
    }
    /// Overlay rotation, 0..3 (Descent's `tmap_num2 >> 14`).
    pub fn rotation(self) -> u8 {
        (self.0 >> 30) as u8
    }

    const BITMAP_TAG: u32 = 0x4000 << 16;
    const FLAT_TAG: u32 = 0x8000 << 16;

    /// A game bitmap (PIG index + 1) used as-is: object model textures and sprites.
    pub fn bitmap(game_bitmap: u16) -> Self {
        TexKey(u32::from(game_bitmap) | Self::BITMAP_TAG)
    }
    /// A solid palette colour (flat-shaded model polygons).
    pub fn flat(color: u8) -> Self {
        TexKey(u32::from(color) | Self::FLAT_TAG)
    }
    /// The game bitmap of a `TexKey::bitmap` key.
    pub fn as_bitmap(self) -> Option<u16> {
        (self.0 & 0xFFFF_0000 == Self::BITMAP_TAG).then_some(self.0 as u16)
    }
    /// The palette colour of a `TexKey::flat` key.
    pub fn as_flat(self) -> Option<u8> {
        (self.0 & 0xFFFF_0000 == Self::FLAT_TAG).then_some(self.0 as u8)
    }
    /// A wall texture (tmap + overlay), as opposed to an object bitmap or flat colour.
    pub fn is_wall(self) -> bool {
        self.as_bitmap().is_none() && self.as_flat().is_none() && self.as_external().is_none()
    }

    const EXTERNAL_TAG: u32 = 0xC000 << 16;

    /// A texture that is not in the PIG (the end-level terrain and satellite bitmaps,
    /// loaded from the HOG's IFF files): number `n` in the caller's own table.
    /// `TextureBuilder` does not know these; the caller resolves them first.
    pub fn external(n: u16) -> Self {
        TexKey(u32::from(n) | Self::EXTERNAL_TAG)
    }
    /// The number of a `TexKey::external` key.
    pub fn as_external(self) -> Option<u16> {
        (self.0 & 0xFFFF_0000 == Self::EXTERNAL_TAG).then_some(self.0 as u16)
    }
}
