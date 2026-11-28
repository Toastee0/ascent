//! Level objects as the renderer sees them: a shape (polygon model or sprite), a
//! placement and the segments the object overlaps.
//!
//! Painter's order without a Z-buffer: each object is drawn right after the faces of a
//! segment it is in, clipped to the frustum that segment was seen through (like
//! Descent's per-segment object lists and clip windows). An object that overlaps a
//! neighbouring segment is drawn in every visit of an overlapped segment, except where
//! an overlapped segment is an ancestor in the portal traversal: the ancestor is drawn
//! later with a wider frustum and covers it (see `Renderer::render_scene`).

use alloc::vec::Vec;

use ascent_formats::gamedata::{obj_type, GameData, RenderInfo};
use ascent_formats::ham::Ham;
use ascent_formats::hog::Hog;
use ascent_formats::pig::Pig;
use ascent_formats::tbl::{self, TblBitmap, TblModel};
use ascent_formats::{pof, polymodel};

use crate::geom::MineGeom;
use crate::math::{fix_to_f32, Mat3, Vec3};
use crate::model::{Model, ModelSet};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// Polygon model number in the `ModelSet`, with an optional wall-texture override.
    Model { model: u16, tmap_override: Option<u16> },
    /// Camera-facing bitmap (game bitmap index), half-width and half-height in world
    /// units. Drawn full bright, like Descent's `g3_draw_bitmap`.
    Sprite { bitmap: u16, half_w: f32, half_h: f32 },
    /// One submodel of a model, about the object's origin (debris).
    Submodel { model: u16, submodel: u8, tmap_override: Option<u16> },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneObject {
    pub shape: Shape,
    pub pos: Vec3,
    /// Rows right, up, forward.
    pub orient: Mat3,
    pub segment: u16,
    /// Bounding radius (world units).
    pub radius: f32,
    /// Object light 0..1 (models; sprites are full bright).
    pub light: f32,
    /// Index of the level object this came from.
    pub level_index: u16,
    /// `obj_type::*` of the level object.
    pub kind: u8,
}

/// The scene's objects plus, per segment, the objects overlapping it.
#[derive(Debug, Clone, Default)]
pub struct ObjectList {
    pub objects: Vec<SceneObject>,
    /// Per object: the segments it overlaps (its own segment first).
    pub touching: Vec<Vec<u16>>,
    /// Per segment: objects overlapping it.
    pub by_segment: Vec<Vec<u16>>,
    /// Joint poses of animating models (robots): `pose_of[i]` indexes `poses` for
    /// object i, `NO_POSE` (or past the end) for the rest pose. Optional: an empty
    /// `pose_of` draws everything at rest.
    pub pose_of: Vec<u16>,
    pub poses: Vec<crate::model::JointPose>,
}

/// `ObjectList::pose_of` value for "rest pose".
pub const NO_POSE: u16 = u16::MAX;

impl ObjectList {
    /// The joint pose to draw object `i` with, if it has one.
    pub fn pose(&self, i: usize) -> Option<&crate::model::JointPose> {
        self.pose_of.get(i).and_then(|&k| self.poses.get(usize::from(k)))
    }
}

impl ObjectList {
    pub fn new(mine: &MineGeom, objects: Vec<SceneObject>) -> Self {
        let mut l = Self { objects, ..Default::default() };
        l.rebuild(mine);
        l
    }

    /// Recompute segment membership (after objects moved).
    pub fn rebuild(&mut self, mine: &MineGeom) {
        self.by_segment.clear();
        self.by_segment.resize(mine.segs.len(), Vec::new());
        self.touching.clear();
        for (i, o) in self.objects.iter().enumerate() {
            let home = usize::from(o.segment);
            let mut t = Vec::new();
            if home < mine.segs.len() {
                t.push(o.segment);
                for side in 0..6 {
                    let s = &mine.segs[home].sides[side];
                    let Some(child) = s.child else { continue };
                    // Distance inside the side's plane(s); overlapping the neighbour if
                    // the bounding sphere crosses it.
                    let pts = mine.side_points(home, side);
                    let tris = s.split.triangles();
                    let d = (0..2)
                        .map(|k| s.normals[k].dot(o.pos - pts[tris[k][0]]))
                        .fold(f32::MAX, |a, b| if b < a { b } else { a });
                    if d < o.radius && !t.contains(&child) {
                        t.push(child);
                    }
                }
            }
            for &s in &t {
                self.by_segment[usize::from(s)].push(i as u16);
            }
            self.touching.push(t);
        }
    }
}

/// What placing level objects needs from the game tables, from either the registered
/// HAM (`from_ham`) or the shareware bitmaps.tbl + POF files (`shareware_objects`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObjectTables {
    /// Robot id -> model number (`None`: no model in this data set).
    pub robot_models: Vec<Option<u16>>,
    pub reactor_model: Option<u16>,
    /// Powerup id -> (game bitmap of its clip's first frame, radius); `None` if unused.
    pub powerups: Vec<Option<(u16, f32)>>,
    /// Vclip number -> game bitmap of its first frame (hostages use their own clip).
    pub vclip_frames: Vec<Option<u16>>,
    /// Weapon id -> (model number, inner model number) for polygon-model weapons.
    pub weapon_models: Vec<Option<(u16, Option<u16>)>>,
    /// The destroyed reactor's model.
    pub reactor_dead_model: Option<u16>,
    /// The mine's exit structure seen from the surface in the exit sequence, and its
    /// destroyed look (`exit_modelnum`, `destroyed_exit_modelnum`).
    pub exit_model: Option<u16>,
    pub exit_destroyed_model: Option<u16>,
    /// The player ship (drawn in the exit sequence and by other players).
    pub player_model: Option<u16>,
}

impl ObjectTables {
    pub fn from_ham(ham: &Ham) -> Self {
        let model = |m: i32| u16::try_from(m).ok().filter(|&m| usize::from(m) < ham.models.len());
        Self {
            robot_models: ham.robots.iter().map(|r| model(r.model_num)).collect(),
            reactor_model: ham.reactor_model().and_then(|m| model(m as i32)),
            reactor_dead_model: ham.reactor_model().and_then(|m| ham.dead_models.get(m)).and_then(|&d| model(d)),
            weapon_models: ham.weapons.iter().map(|w| (w.render_type == 2).then(|| model(i32::from(w.model_num))).flatten().map(|m| (m, model(i32::from(w.model_num_inner))))).collect(),
            powerups: ham
                .powerups
                .iter()
                .map(|p| {
                    let f = ham.vclip_first_frame(usize::try_from(p.vclip_num).ok()?)?;
                    (p.size > 0).then(|| (f, fix_to_f32(p.size)))
                })
                .collect(),
            vclip_frames: (0..ham.vclips.len()).map(|v| ham.vclip_first_frame(v)).collect(),
            exit_model: model(ham.exit_model),
            exit_destroyed_model: model(ham.destroyed_exit_model),
            player_model: ham.player_ship.as_ref().and_then(|s| model(s.model_num)).or_else(|| model(ham.player_model)),
        }
    }
}

/// Shareware: models from the HOG's POF files, tables from its bitmaps.tbl (the
/// registered game compiles both into the HAM). Registered-only robots and models
/// whose POF is missing or invalid get no model; a texture missing from the PIG is
/// game bitmap 0 (not drawn).
pub fn shareware_objects(bitmaps_bin: &[u8], hog: &Hog, pig: &Pig) -> (ObjectTables, ModelSet) {
    let t = tbl::parse_objects(&tbl::decode_bitmaps_bin(bitmaps_bin));
    let game = |i: Option<usize>| i.map_or(0, |i| (i + 1) as u16);
    let mut models = ModelSet::default();
    let textures_of = |texs: &[TblBitmap]| -> Vec<u16> {
        texs.iter()
            .map(|tex| match tex {
                TblBitmap::Bitmap(n) => game(pig.find_bitmap(n, None).or_else(|| pig.find_bitmap(n, Some(0)))),
                TblBitmap::ObjEclip(e) => game(t.obj_eclip(*e).and_then(|n| pig.find_bitmap(n, Some(0)))),
            })
            .collect()
    };
    let load = |file: &str, textures: Vec<u16>| -> Option<Model> {
        let p = hog.get(file).and_then(|d| pof::parse(d).ok())?;
        polymodel::validate(p.data, textures.len()).ok()?;
        let submodels = p
            .subobjects
            .iter()
            .map(|s| crate::model::Submodel { parent: u8::try_from(s.parent).unwrap_or(255), offset: Vec3::from_fix(s.offset), radius: fix_to_f32(s.radius), code: s.ptr.max(0) as u32 })
            .collect();
        Some(Model { data: p.data.to_vec(), textures, radius: fix_to_f32(p.radius), simpler: None, submodels })
    };
    // Load a model and its simpler variants; returns the full model's number.
    let add = |models: &mut ModelSet, m: &TblModel| -> Option<u16> {
        let mut loaded = Vec::new();
        for (file, texs) in &m.variants {
            let Some(md) = load(file, textures_of(texs)) else { break };
            loaded.push(md);
        }
        let first = models.models.len();
        let n = loaded.len();
        for (k, mut md) in loaded.into_iter().enumerate() {
            md.simpler = (k + 1 < n).then(|| (first + k + 1) as u16);
            models.models.push(md);
        }
        (n > 0).then_some(first as u16)
    };
    let robot_models = t.robots.iter().map(|r| r.as_ref().and_then(|r| add(&mut models, r))).collect();
    let reactor_model = t.reactor.as_ref().and_then(|r| add(&mut models, r));
    let reactor_dead_model = t.reactor_dead.as_ref().and_then(|r| add(&mut models, r));
    // Weapons: the outer model (with its simpler variants), then the inner model, which
    // shares the outer model's textures (`bm_read_weapon`).
    let weapons = tbl::parse_weapons(&tbl::decode_bitmaps_bin(bitmaps_bin));
    let mut weapon_models = Vec::with_capacity(weapons.len());
    for w in &weapons {
        let Some((w, m)) = w.as_ref().and_then(|w| w.model.as_ref().map(|m| (w, m))) else {
            weapon_models.push(None);
            continue;
        };
        let outer = add(&mut models, m);
        let inner = w.pof_inner.as_deref().and_then(|f| load(f, textures_of(&m.variants[0].1))).map(|md| {
            models.models.push(md);
            (models.models.len() - 1) as u16
        });
        weapon_models.push(outer.map(|o| (o, inner)));
    }
    let frame0 = |v: i32| u32::try_from(v).ok().and_then(|v| t.vclip(v)).and_then(|n| pig.find_bitmap(n, Some(0)));
    let powerups = t
        .powerups
        .iter()
        .map(|&(v, size)| (size > 0.0).then_some(()).and_then(|_| frame0(v)).map(|f| ((f + 1) as u16, size)))
        .collect();
    let max_clip = t.vclips.iter().map(|v| v.0 as usize + 1).max().unwrap_or(0);
    let vclip_frames = (0..max_clip).map(|v| frame0(v as i32).map(|f| (f + 1) as u16)).collect();
    // POF flat colours are RGB555; Descent maps them to the palette when it loads a
    // model (the registered HAM stores them already mapped).
    if let Some(pal) = hog.get("palette.256").and_then(|d| ascent_formats::palette::Palette::parse(d).ok()) {
        models.remap_flat_colors(&pal);
    }
    // The exit structure (its destroyed look is not loaded here: the intact one stands in).
    let exit_model = t.exit.as_ref().and_then(|m| add(&mut models, m));
    // The ship: was `None` here, so shareware never showed it in the exit sequence or
    // its death explosion (Carc, tests 11-13).
    let player_model = t.player_ship.as_ref().and_then(|m| add(&mut models, m));
    (ObjectTables { robot_models, reactor_model, reactor_dead_model, powerups, vclip_frames, weapon_models, exit_model, exit_destroyed_model: exit_model, player_model }, models)
}

/// Counts of level objects that were not turned into scene objects, by reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Player / coop starts (not drawn in single player).
    pub players: u32,
    /// No table entry, model or bitmap for the object.
    pub unresolved: u32,
    /// Types the renderer does not draw (none in the shipped levels).
    pub other: u32,
}

/// Build the drawable objects of a level, the way gamesave.c `verify_object` fixes
/// them up: robots use their robot type's model (ids beyond the table wrap, as in
/// Descent 1), the reactor the control-center model, powerups their powerup clip and
/// size, hostages their own clip. Sprites show the clip's first frame. Objects keep
/// the level's order; models are lit with their segment's static light.
pub fn level_objects(
    gd: &GameData,
    tables: &ObjectTables,
    models: &ModelSet,
    pig: &Pig,
    mine: &MineGeom,
) -> (Vec<SceneObject>, Skipped) {
    let mut out = Vec::new();
    let mut skipped = Skipped::default();
    let model_shape = |model: Option<u16>, tmap_override: Option<u16>| {
        let m = model?;
        let md = models.models.get(usize::from(m))?;
        Some((Shape::Model { model: m, tmap_override }, md.radius))
    };
    let sprite = |frame: u16, size: f32| -> Option<(Shape, f32)> {
        let h = pig.bitmaps.get(usize::from(frame).checked_sub(1)?)?;
        let (w, hh) = (f32::from(h.width.max(1)), f32::from(h.height.max(1)));
        // Descent's draw_object_blob: the larger dimension spans the object size.
        let (half_w, half_h) = if w > hh { (size, size * hh / w) } else { (size * w / hh, size) };
        Some((Shape::Sprite { bitmap: frame, half_w, half_h }, size))
    };
    for (i, o) in gd.objects.iter().enumerate() {
        let pos = Vec3::from_fix(o.placement.pos);
        let seg = o.placement.segment;
        let light = mine.segs.get(seg as usize).map_or(0.5, |s| s.static_light);
        let shape = match o.kind {
            obj_type::PLAYER | obj_type::COOP => {
                skipped.players += 1;
                continue;
            }
            obj_type::ROBOT => {
                let tmap_override = match o.render_info {
                    RenderInfo::Polyobj { tmap_override, .. } => u16::try_from(tmap_override).ok(),
                    _ => None,
                };
                let n = tables.robot_models.len().max(1);
                model_shape(tables.robot_models.get(usize::from(o.id) % n).copied().flatten(), tmap_override)
            }
            obj_type::CNTRLCEN => model_shape(tables.reactor_model, None),
            obj_type::POWERUP => tables.powerups.get(usize::from(o.id)).copied().flatten().and_then(|(f, size)| sprite(f, size)),
            obj_type::HOSTAGE => match o.render_info {
                RenderInfo::Vclip { vclip, .. } => usize::try_from(vclip)
                    .ok()
                    .and_then(|v| tables.vclip_frames.get(v).copied().flatten())
                    .and_then(|f| sprite(f, fix_to_f32(o.size))),
                _ => None,
            },
            _ => {
                skipped.other += 1;
                continue;
            }
        };
        let Some((shape, radius)) = shape else {
            skipped.unresolved += 1;
            continue;
        };
        // Level segment numbers can be stale; trust the position.
        let segment = mine
            .find_segment(pos, usize::try_from(seg).ok())
            .map_or(seg.max(0) as u16, |s| s as u16);
        out.push(SceneObject {
            shape,
            pos,
            orient: Mat3::from_fix(o.placement.orient),
            segment,
            radius,
            light,
            level_index: i as u16,
            kind: o.kind,
        });
    }
    (out, skipped)
}
