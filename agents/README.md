# For AI coding agents

Most of Ascent's code was written by AI coding agents working in parallel under one person's
direction. This folder is for the next agent, and whoever is driving it. Nothing here is
needed to build or play the game.

## Read first

- `README.md`, then `docs/PLAN.md` (goals, risks, roadmap).
- `docs/GAME.md`: module boundaries and the interfaces between them.
- `docs/MULTIPLAYER.md` for anything on the network.
- `docs/nv1/programming-model.md` and `docs/nv1/emulator-notes.md` for anything that touches
  the NV1.
- `platform/dos/README.md`, `platform/win95/README.md` and `emu/README.md` for the builds, the
  switches and the emulator test loop.

## Work tracks

The game was built as parallel tracks with strict file ownership. Comments in the code still
name them by letter:

| Track | What | Where |
|---|---|---|
| A | engine: game state, physics, collision, doors, pickups, the play loop | `crates/ascent-engine`, `platform/win95/src/play.rs` |
| B | audio: mixer, sound bank, HMP music | `crates/ascent-audio`, `platform/win95/src/audio.rs` |
| C | HUD: fonts, cockpit and gauges | `crates/ascent-render/src/hud.rs` |
| D | combat: weapons and robots | `crates/ascent-engine/src/weapons`, `robots` |
| E | level flow: reactor, exit, briefings, menus | `crates/ascent-engine/src/reactor.rs`, `crates/ascent-render` |

## Rules

- **Licence.** Non-commercial only; see `LICENSE.md`. Keep it that way.
- **No game data, ever.** No Descent file, disc image, driver, SDK file or product key goes
  into the repository. Tests look for the user's own game data in `gamedata/` and skip
  without it.
- **Read, then write new.** Parallax's 1997 source release and DXX-Rebirth are the behaviour
  reference: read them for behaviour, constants and layouts, then write new Rust. Paste nothing.
  The same goes for NVIDIA's SDK and drivers, which are not redistributable.
- **Never write the NV1's password (PAUTH) registers.** A wrong value throttles the chip until
  power-off.
- **The machine is a Pentium 166 with 16 MB.** No allocation per frame in hot paths. The build
  scripts fail on any instruction a first-generation Pentium lacks.
- **Before a commit:** `cargo test`, `pwsh platform/win95/build.ps1` and
  `pwsh platform/dos/build.ps1` all pass. The `no_std` crates must keep building without `std`.
- **Working beside other agents:** commit only your own files (never `git add -A`), check that
  the commit builds in a clean `git worktree`, and keep each file's existing line endings.
- **Emulator first, hardware second.** Every build is proven in 86Box before it goes to a real
  card. One 86Box per VM at a time, and never close one you did not start.
- **The real chip overrules the emulator.** The emulator cannot judge speed or texture
  distortion. When a real card disagrees with the model or the documents, the card is right:
  fix the model and write down what was learned.

## Also here

- `perf-research-brief.md`: a research brief as it was handed to an agent (making the software
  renderer fast on a Pentium), kept as an example of the form.
