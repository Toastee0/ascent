//! Dynamic objects: a fixed pool (Descent's `MAX_OBJECTS`), spawn/remove by id, and the
//! renderer's `ObjectList` rebuilt from it each tick without allocating.

use alloc::vec::Vec;

use ascent_formats::gamedata::obj_type;
use ascent_render::geom::MineGeom;
use ascent_render::math::{Mat3, Vec3};
use ascent_render::objects::{ObjectList, SceneObject, Shape};

use crate::physics::PhysInfo;
use crate::tables::GameTables;

/// Descent 1's object limit.
pub const MAX_OBJECTS: usize = 350;

/// An object slot. Ids are reused after removal; compare `Object::signature` to tell
/// a new occupant from the one you remember.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Movement {
    None,
    /// Thrust, drag and collision (`physics::sim`).
    Physics,
    /// Spins in place (revolutions per second about r, u, f).
    Spinning(Vec3),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Render {
    /// Not drawn (the player, invisible objects).
    None,
    /// A polygon model from the `ModelSet`.
    Model { model: u16, tmap_override: Option<u16> },
    /// A looping sprite animation (`GameTables::vclips[vclip]`), `time` seconds in.
    Vclip { vclip: u16, time: f32 },
    /// A single camera-facing bitmap (game bitmap index) of the given half extents
    /// (weapon blobs).
    Sprite { bitmap: u16, half_w: f32, half_h: f32 },
    /// One submodel of a model (debris).
    Submodel { model: u16, submodel: u8, tmap_override: Option<u16> },
}

/// `Object::flags`
pub mod object_flags {
    /// Removed at the end of this tick.
    pub const SHOULD_BE_DEAD: u8 = 1;
    /// Blowing up (robots, the player): inert, no more damage.
    pub const EXPLODING: u8 = 2;
    /// A weapon that makes no sound (the extra laser bolts).
    pub const SILENT: u8 = 4;
    /// A weapon that does no damage (every other quad laser bolt).
    pub const HARMLESS: u8 = 8;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Object {
    /// `ascent_formats::gamedata::obj_type::*`
    pub kind: u8,
    /// Robot / powerup / weapon id within its kind.
    pub id: u8,
    /// `control_type::*` from the level (AI etc.), for track D.
    pub control: u8,
    pub segment: u16,
    pub pos: Vec3,
    /// Rows right, up, forward.
    pub orient: Mat3,
    /// Collision radius.
    pub size: f32,
    pub shields: f32,
    /// Seconds left to live (`f32::INFINITY` = forever).
    pub lifetime: f32,
    pub movement: Movement,
    pub phys: PhysInfo,
    pub render: Render,
    /// What it drops when destroyed: (type, id, count).
    pub contains: (u8, u8, u8),
    /// Who created it (weapons: the shooter).
    pub parent: Option<ObjId>,
    /// Index in the level's object list, for level objects.
    pub level_index: Option<u16>,
    pub signature: u32,
    pub flags: u8,
    /// Free for the owning module (AI state index, weapon data, ...).
    pub user: u32,
}

impl Object {
    pub fn new(kind: u8, id: u8, segment: u16, pos: Vec3, orient: Mat3, size: f32) -> Self {
        Object {
            kind,
            id,
            control: 0,
            segment,
            pos,
            orient,
            size,
            shields: 100.0,
            lifetime: f32::INFINITY,
            movement: Movement::None,
            phys: PhysInfo::default(),
            render: Render::None,
            contains: (0, 0, 0),
            parent: None,
            level_index: None,
            signature: 0,
            flags: 0,
            user: 0,
        }
    }

    pub fn is_dead(&self) -> bool {
        self.flags & object_flags::SHOULD_BE_DEAD != 0
    }
}

/// The object pool plus the per-segment lists used for drawing and collision queries.
pub struct Objects {
    slots: Vec<Option<Object>>,
    /// One past the highest occupied slot: loops stop there (`Object` is ~200 bytes;
    /// sweeping all 350 slots each tick ran through the P5's 8 KB cache many times).
    hi: usize,
    next_signature: u32,
    /// Live ids in slot order (rebuilt by `relink`).
    pub live: Vec<ObjId>,
    /// What the renderer draws (rebuilt by `relink`).
    pub scene: ObjectList,
    /// `scene.objects[i]` is object `scene_ids[i]`.
    pub scene_ids: Vec<ObjId>,
    /// Per segment: live objects whose sphere overlaps it (any kind, drawn or not).
    pub by_segment: Vec<Vec<ObjId>>,
    /// Per slot: the segments its sphere overlapped at the last `relink`, and the
    /// position, segment and radius they were computed for. Most objects (powerups,
    /// hostages, the reactor, idle robots) don't move between ticks, so `relink`
    /// reuses the set instead of testing the sphere against six sides again.
    link: Vec<Link>,
}

#[derive(Debug, Clone, Copy)]
struct Link {
    signature: u32,
    pos: [f32; 3],
    segment: u16,
    radius: f32,
    n: u8,
    segs: [u16; 7],
}

impl Link {
    const NONE: Link = Link { signature: 0, pos: [f32::NAN; 3], segment: u16::MAX, radius: 0.0, n: 0, segs: [0; 7] };
}

impl Objects {
    pub fn new(segments: usize) -> Self {
        // Per-segment lists: a robot's death puts an explosion, its debris and its
        // drops in one segment, so leave room (a longer list would reallocate mid-tick).
        const PER_SEGMENT: usize = 24;
        let mut by_segment = Vec::with_capacity(segments);
        for _ in 0..segments {
            by_segment.push(Vec::with_capacity(PER_SEGMENT));
        }
        let mut scene = ObjectList::default();
        scene.objects.reserve(MAX_OBJECTS);
        scene.by_segment = (0..segments).map(|_| Vec::with_capacity(PER_SEGMENT)).collect();
        scene.touching = (0..MAX_OBJECTS).map(|_| Vec::with_capacity(7)).collect();
        scene.pose_of.reserve(MAX_OBJECTS);
        scene.poses.reserve(MAX_OBJECTS);
        Objects {
            slots: alloc::vec![None; MAX_OBJECTS],
            hi: 0,
            next_signature: 1,
            live: Vec::with_capacity(MAX_OBJECTS),
            scene,
            scene_ids: Vec::with_capacity(MAX_OBJECTS),
            by_segment,
            link: alloc::vec![Link::NONE; MAX_OBJECTS],
        }
    }

    /// Adds an object; `None` when all `MAX_OBJECTS` slots are taken.
    pub fn spawn(&mut self, mut o: Object) -> Option<ObjId> {
        let i = self.slots.iter().position(|s| s.is_none())?;
        o.signature = self.next_signature;
        self.next_signature = self.next_signature.wrapping_add(1);
        self.slots[i] = Some(o);
        self.hi = self.hi.max(i + 1);
        Some(ObjId(i as u16))
    }

    /// Lowers `hi` past slots emptied at the top.
    fn shrink(&mut self) {
        while self.hi > 0 && self.slots[self.hi - 1].is_none() {
            self.hi -= 1;
        }
    }

    /// Removes an object at once (prefer `kill`, which waits for the end of the tick).
    pub fn remove(&mut self, id: ObjId) {
        if let Some(s) = self.slots.get_mut(usize::from(id.0)) {
            *s = None;
        }
        self.shrink();
    }

    /// Marks an object to be removed at the end of the tick.
    pub fn kill(&mut self, id: ObjId) {
        if let Some(o) = self.get_mut(id) {
            o.flags |= object_flags::SHOULD_BE_DEAD;
        }
    }

    pub fn get(&self, id: ObjId) -> Option<&Object> {
        self.slots.get(usize::from(id.0)).and_then(|s| s.as_ref())
    }
    pub fn get_mut(&mut self, id: ObjId) -> Option<&mut Object> {
        self.slots.get_mut(usize::from(id.0)).and_then(|s| s.as_mut())
    }

    /// All live objects with their ids.
    pub fn iter(&self) -> impl Iterator<Item = (ObjId, &Object)> {
        self.slots[..self.hi].iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|o| (ObjId(i as u16), o)))
    }

    pub fn count(&self) -> usize {
        self.slots[..self.hi].iter().filter(|s| s.is_some()).count()
    }

    /// Removes dead objects and expired lifetimes (`dt` seconds passed).
    pub fn reap(&mut self, dt: f32) {
        for s in self.slots[..self.hi].iter_mut() {
            if let Some(o) = s {
                o.lifetime -= dt;
                if o.lifetime <= 0.0 || o.is_dead() {
                    *s = None;
                }
            }
        }
        self.shrink();
    }

    /// Rebuilds the per-segment lists and the renderer's `ObjectList` (no allocation
    /// once the lists have grown to their working size).
    pub fn relink(&mut self, mine: &MineGeom, tables: &GameTables) {
        self.relink_with(mine, tables, true);
    }

    /// `relink`, optionally without the renderer's list: the tick only needs the
    /// per-segment lists (collisions); the scene is rebuilt once per frame
    /// (`Game::step`), not on every tick of a slow frame.
    pub fn relink_with(&mut self, mine: &MineGeom, tables: &GameTables, scene: bool) {
        for l in self.by_segment.iter_mut() {
            l.clear();
        }
        self.live.clear();
        if scene {
            for l in self.scene.by_segment.iter_mut() {
                l.clear();
            }
            self.scene.objects.clear();
            self.scene.pose_of.clear();
            self.scene.poses.clear();
            self.scene_ids.clear();
        }
        let nseg = mine.segs.len();
        for (i, slot) in self.slots[..self.hi].iter().enumerate() {
            let Some(o) = slot else { continue };
            let id = ObjId(i as u16);
            self.live.push(id);
            let home = usize::from(o.segment);
            if home >= nseg {
                continue;
            }
            let shape = shape_of(o, tables);
            let si = self.scene.objects.len();
            let in_scene = scene && shape.is_some();
            if let Some((shape, radius)) = shape.filter(|_| scene) {
                // Weapons and explosions glow (Descent draws them unlit).
                let bright = o.kind == obj_type::WEAPON || o.kind == obj_type::FIREBALL || o.kind == obj_type::FLARE;
                self.scene.objects.push(SceneObject {
                    shape,
                    pos: o.pos,
                    orient: o.orient,
                    segment: o.segment,
                    radius,
                    light: if bright { 1.0 } else { mine.segs[home].static_light },
                    level_index: o.level_index.unwrap_or(u16::MAX),
                    kind: o.kind,
                });
                self.scene_ids.push(id);
                self.scene.pose_of.push(ascent_render::objects::NO_POSE);
                if self.scene.touching.len() <= si {
                    self.scene.touching.push(Vec::with_capacity(7));
                }
                self.scene.touching[si].clear();
            }
            // The home segment, plus neighbours the sphere reaches into: recomputed only
            // when the object moved, changed segment or size, or the slot was reused.
            let r = o.size.max(shape.map_or(0.0, |s| s.1));
            let pos = [o.pos.x, o.pos.y, o.pos.z];
            let c = &mut self.link[i];
            if c.signature != o.signature || c.segment != o.segment || c.radius != r || c.pos != pos {
                *c = Link { signature: o.signature, pos, segment: o.segment, radius: r, n: 1, segs: [home as u16; 7] };
                for k in 0..6 {
                    let s = &mine.segs[home].sides[k];
                    let Some(child) = s.child else { continue };
                    let pts = mine.side_points(home, k);
                    let tris = s.split.triangles();
                    let d0 = s.normals[0].dot(o.pos - pts[tris[0][0]]);
                    let d1 = s.normals[1].dot(o.pos - pts[tris[1][0]]);
                    if (if d0 < d1 { d0 } else { d1 }) >= r || c.segs[..usize::from(c.n)].contains(&child) {
                        continue;
                    }
                    c.segs[usize::from(c.n)] = child;
                    c.n += 1;
                }
            }
            let c = *c;
            for &seg in &c.segs[..usize::from(c.n)] {
                let seg = usize::from(seg);
                self.by_segment[seg].push(id);
                if in_scene {
                    self.scene.touching[si].push(seg as u16);
                    self.scene.by_segment[seg].push(si as u16);
                }
            }
        }
    }
}

/// How the renderer draws an object, and its drawing radius.
fn shape_of(o: &Object, tables: &GameTables) -> Option<(Shape, f32)> {
    match o.render {
        Render::None => None,
        Render::Model { model, tmap_override } => {
            let r = tables.model_radii.get(usize::from(model)).copied()?;
            Some((Shape::Model { model, tmap_override }, r))
        }
        Render::Vclip { vclip, time } => {
            let v = tables.vclips.get(usize::from(vclip))?;
            if v.frames.is_empty() {
                return None;
            }
            let f = if v.frame_time > 0.0 { (time / v.frame_time) as usize % v.frames.len() } else { 0 };
            let size = o.size;
            let (half_w, half_h) = if v.aspect > 1.0 { (size, size / v.aspect) } else { (size * v.aspect, size) };
            Some((Shape::Sprite { bitmap: v.frames[f], half_w, half_h }, size))
        }
        Render::Sprite { bitmap, half_w, half_h } => (bitmap > 0).then_some((Shape::Sprite { bitmap, half_w, half_h }, if half_w > half_h { half_w } else { half_h })),
        Render::Submodel { model, submodel, tmap_override } => Some((Shape::Submodel { model, submodel, tmap_override }, o.size)),
    }
}

/// Kinds the player collects by touching.
pub fn is_pickup(kind: u8) -> bool {
    kind == obj_type::POWERUP || kind == obj_type::HOSTAGE
}
