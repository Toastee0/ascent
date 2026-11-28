# Ascent game architecture (from flythrough to game)

Status: the renderer (walls, animated textures, static objects), the formats and the D3D/NV1 path
are done (`/fly`). This document fixes module boundaries for the game work so parallel engineers
don't collide. **File ownership below is strict**: touch another track's files only via its owner.

Behaviour reference: the Descent 1 source release (Parallax, 1997, non-commercial licence) and
DXX-Rebirth. Read them for behaviour, constants and data layouts; write new Rust code.

## Crates and ownership

| Path | Track | Contents |
|---|---|---|
| `crates/ascent-engine/` (new, no_std+alloc) | **A** engine | `Game` state, fixed-step update, physics, collision, segment tracking, walls/doors/triggers, pickups, player ship, object system, events. Later: weapons + robots modules (track **D**, inside this crate under `src/weapons/`, `src/robots/` once A hands over) |
| `crates/ascent-render/src/render.rs`, `geom.rs` | **A** | dynamic wall state (door frames, open doors) fed to the portal renderer |
| `platform/win95/src/play.rs` (new) | **A** | `/play [level]`: input → `Game::step` → render (reusing `gfx_d3d.rs` + the texture pool) → HUD → present |
| `crates/ascent-audio/` (new, no_std+alloc) | **B** audio | software mixer (8-bit 11 kHz PIG sounds → 16-bit/22 kHz stereo), 3D pan/volume, HMP → MIDI event stream |
| `platform/win95/src/audio.rs` (new) | **B** | DirectSound streaming buffer (fallback waveOut), MIDI out via winmm |
| `crates/ascent-render/src/hud.rs` (new), `crates/ascent-formats/src/fnt.rs`, `pcx.rs`/`bbm.rs` (new) | **C** HUD | fonts, cockpit/gauge bitmaps, software drawing of the HUD into a 16-bit framebuffer |
| `platform/win95/src/fly.rs`, `gfx_d3d.rs`, `d3dprobe.rs`, `main.rs` | lead | shared backend; ask the lead for changes (small additive APIs are fine, announce them) |
| `crates/ascent-formats/` other files | shared | additive changes only (new fns/fields); never change existing behaviour without tests |

## Interfaces (initial; owners may extend)

```rust
// ascent-engine
pub struct Input { pub thrust: Vec3 /*right, up, fwd in -1..1*/, pub rotate: Vec3 /*pitch, yaw, bank*/,
                   pub fire_primary: bool, pub fire_secondary: bool, pub flare: bool, pub bomb: bool }
pub struct Game { /* world, player, objects, walls, ... */ }
impl Game {
    pub fn new(tables: &GameTables, level: &LevelData) -> Game;
    pub fn step(&mut self, input: &Input, dt: f32);          // fixed 1/60 s inside, accumulates
    pub fn camera(&self) -> (Camera, usize /*segment*/);
    pub fn objects(&self) -> &ObjectList;                       // ascent-render's type, for drawing
    pub fn wall_view(&self) -> &WallView;                       // per-side texture/open overrides for the renderer
    pub fn hud(&self) -> HudState;                               // shields, energy, score, lives, keys, weapons, ammo, messages
    pub fn drain_events(&mut self) -> impl Iterator<Item = Event>; // Sound{id, pos, volume}, Music{..}, Message{..}, LevelEnd, Death...
}
// ascent-audio
pub struct Mixer; impl Mixer { pub fn play(&mut self, samples: &'static [u8], vol: f32, pan: f32, looped: bool) -> Voice; pub fn mix(&mut self, out: &mut [i16]); }
// ascent-render::hud
pub struct HudState { /* plain data, defined by C, filled by A */ }
pub fn draw_hud(fb: &mut Fb16, assets: &HudAssets, st: &HudState);
```

`HudState` and `Event` live in a tiny shared module `crates/ascent-engine/src/api.rs` that **A** owns;
**B** and **C** may propose fields via the lead.

## Rules for every track
- no_std+alloc crates must keep building for `x86_64-unknown-linux-gnu` (no_std check) and the
  win95 build must keep passing its Pentium audit and import allow-list (`platform/win95/build.ps1`).
- Host-side tests first (headless sim, golden images). Then the emulated NV1:
  `emu\nv1-w95-run.ps1` (only one 86Box at a time: check none is running; never kill an 86Box you
  didn't start; never touch `emu\vm\w95-osr2` or the golden images).
- Commit only your own files; verify the commit builds in a clean `git worktree` (`cargo test
  --workspace`) before pushing. Keep each file's existing line endings.
- Performance budget: P166, 16 MB, NV1. No per-frame allocation in hot paths; f32 is fine (x87).
