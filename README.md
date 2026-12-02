# Ascent

A new implementation of the game engine of **Descent** (1995), written in Rust, for the PCs
and 3D cards of 1995–97. Its first target is the card nobody else wrote for: the **NVIDIA NV1**
(Diamond Edge 3D), drawn with the chip's native curved quads straight from MS-DOS.

Ascent contains **no game data**. You need your own copy of Descent: the registered game
(`DESCENT.HOG` and `DESCENT.PIG`, sold today on GOG and Steam) or the official shareware
release. Ascent is a non-commercial fan project and is not affiliated with anyone who made or
owns Descent or the hardware it runs on.

## What it does

- **The whole game.** All 30 registered levels (or the 7 shareware ones): physics, doors,
  robots and their AI, weapons, pickups, the reactor and the countdown, bosses, secret levels,
  the exit sequence, briefings, menus, the cockpit and the automap, high scores, sound and music.
- **Windows 95** (`ASCENT95.EXE`): Direct3D (DirectX 5) on any card with a Direct3D driver of
  the time, including the NV1 through Diamond's driver and the 3dfx Voodoo, with a software
  renderer for machines that have no 3D card. It also runs on current Windows.
- **MS-DOS** (`ASCENT.EXE`): a native NV1 renderer that programs the chip's registers itself,
  with no NVIDIA software loaded. Sound Blaster 16/Pro/2.0 sound, OPL3 or MPU-401 music,
  mouse and joystick.
- **Multiplayer** (Anarchy): two PCs directly over a LAN, or over the internet through a
  small proxy program that runs on a modern PC and does the parts a 1995 machine can't.
  The DOS build brings its own network stack and talks to the card through a packet driver.
- **An NV1 emulator core** (`crates/nv1-model`), written from what the documents and the real
  chip say, which plugs into a fork of the 86Box emulator. Every build is proven there before
  it goes to real hardware.

The target machine is a Pentium 166 with 16 MB of RAM. The code is audited at build time to
contain no instruction a first-generation Pentium lacks.

## Status

A work in progress. Ascent was Carcenomy's idea, and he tests the builds on real hardware,
live on his Twitch stream.
The Windows build is playable
start to finish on a real NV1 and a real Voodoo. The DOS native renderer flies the game on a
real Diamond Edge 3D, slowly so far; its newer features (cockpit, exit sequence, automap,
networking) have run only in the emulator. Expect rough edges.

## Layout

| Path | What |
|---|---|
| `crates/ascent-formats` | Descent's file formats: HOG, PIG, levels, models, tables, fonts |
| `crates/ascent-engine` | the game: physics, AI, weapons, doors, reactor, level flow |
| `crates/ascent-render` | portal renderer, HUD, automap, briefings; ends in a backend trait |
| `crates/ascent-audio` | sound bank, mixer, HMP music |
| `crates/ascent-net`, `ascent-netgame`, `ascent-lobby` | netplay protocol, the multiplayer menus, the proxy and the lobby server |
| `crates/nv1-model`, `nv1-capi` | the NV1 emulation core and its C interface for 86Box |
| `platform/win95` | the Windows 95 program |
| `platform/dos` | the DOS program, and `elf2le`, which turns a Rust ELF into a DOS executable |
| `tools/host-viewer` | a reference renderer and test tools for a modern PC |
| `emu/` | scripts that build the emulator and run builds in it unattended; `emu/86box-nv1/` is the patch that adds the NV1 to 86Box |
| `docs/` | the plan, how the game is put together, how multiplayer works, and what is known about the NV1 |
| `agents/` | notes for AI coding agents that work on the code; not needed to build or play |

`docs/nv1/programming-model.md` is, as far as we know, the most complete public description
of how to program an NV1. It is written in this project's own words. NVIDIA's NV1 SDK itself
is not included here; it is preserved on archive.org for anyone who wants to read it.

## Building

You need Rust (each platform folder pins its nightly in `rust-toolchain.toml`) and, for the
scripts, PowerShell 7.

```
cargo test                          # everything that runs on a modern PC
pwsh platform/win95/build.ps1       # ASCENT95.EXE
pwsh platform/dos/build.ps1 -FetchTools   # ASCENT.EXE (fetches the DOS/32A extender)
```

Tests that need game data look for it in `gamedata/` and skip when it is absent. See
`platform/win95/README.md` and `platform/dos/README.md` for the details and the switches.

## Licence

**Non-commercial use only.** Ascent was written with Parallax Software's 1997 source release of
Descent as its behaviour reference and follows that release's terms: use it, change it and
share it freely, but never for revenue. A few parts that have nothing to do with Descent
(the NV1 emulator core, the executable converter, the emulator scripts) are MIT. The full
terms are in [`LICENSE.md`](LICENSE.md); credits, third-party notices and the provenance of
the NV1 knowledge are in [`NOTICE.md`](NOTICE.md).

Descent is a trademark of its owner. Buy the game: it is still on sale, and it is still good.
