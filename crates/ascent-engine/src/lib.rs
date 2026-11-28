//! Ascent's game logic (no_std + alloc, f32 math for the Pentium's x87).
//!
//! `Game` runs one level: `Game::new(&GameTables, &LevelData)`, then per frame
//! `step(&Input, dt)` (fixed 1/60 s ticks inside), `camera()`, `objects()` and
//! `wall_view()` for `ascent_render::Renderer::render_dynamic`, `hud()` and
//! `drain_events()` for the HUD and audio.
//!
//! Modules: `api` (Input, HudState, Event), `tables` (wall clips, ship, powerups from
//! HAM / bitmaps.tbl), `fvi` (sphere sweeps through the segment graph), `physics`
//! (Descent's flight model), `walls` (doors, triggers), `matcen` (robot generators,
//! fuel centers), `object` (the object pool), `cheats` (the typed cheat codes),
//! `game` (the tick, pickups), `net` (multiplayer: ship states, events, Anarchy). Behaviour follows the Descent 1 source release.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod api;
pub mod cheats;
pub mod endlevel;
pub mod fvi;
pub mod game;
pub mod lighting;
pub mod mathx;
pub mod matcen;
pub mod nav;
pub mod net;
pub mod object;
pub mod physics;
pub mod reactor;
pub mod robots;
pub mod tables;
pub mod walls;
pub mod weapons;

pub use api::{Event, HudState, Input, Text};
pub use cheats::{Cheat, CheatFlags};
pub use game::{Game, LevelData, PlayerState, TICK};
pub use object::{Movement, ObjId, Object, Render};
pub use tables::GameTables;
