# Ascent DOS platform: Rust to 32-bit DOS (toolchain spike)

Target machine: Pentium P166 (P5: no CMOV, MMX or SSE; x87 present), 16 MB RAM, MS-DOS, nVidia NV1 on PCI.

## Chosen approach

**Rust nightly (pinned) + custom `i586` target JSON + `-Z build-std=core,alloc` + rust-lld (ELF with
`--emit-relocs`) + `elf2le` (our ~450-line converter in this directory) → LE executable bound to
the DOS/32A 9.12 extender.** The result is a single self-contained `ASCENT.EXE` (about 68 KB, of which
27 KB is DOS/32A).

```
src/*.rs ──rustc (cpu=pentium, static, panic=abort)──► rust-lld + link.ld ──► ascent (ELF32, 2 windows, relocs kept)
                                                                             │
                                  elf2le (--stub dos32a.exe, binds like `SB /B`)
                                                                             ▼
                                              out/ASCENT.EXE  = [DOS/32A MZ] + [LE: obj1 code R-X, obj2 data RW-]
```

Why:
- **Flat, zero-based memory model.** DOS/32A sets CS, DS and SS to base 0 with a 4 GB limit, so a Rust
  pointer *is* a linear address. DPMI `0501h` heap blocks and `0800h` MMIO mappings (the NV1 BAR) are
  plain pointers, with no far pointers and no `__djgpp_nearptr_enable` hacks.
- **DOS/4GW-compatible INT 21h extensions.** File and console calls take 32-bit `DS:EDX` buffers
  anywhere in memory, so file I/O needs no transfer-buffer code. Descent itself shipped as a
  DOS/4GW LE, and DOS/32A is the standard drop-in replacement for DOS/4GW.
- **Its own DPMI host.** DOS/32A runs on raw, XMS, VCPI (EMM386) or an external DPMI host. We ship one
  file and don't need CWSDPMI.
- **No C toolchain.** The whole program is LLVM output from one pinned compiler, the codegen is
  audited by `build.ps1`, and build-std compiles `core` and `alloc` themselves with `cpu=pentium`.
- **Licence allows redistribution.** The licence is BSD-style (see Licensing).
- **Usable crash reports.** DOS/32A's crash dump prints an *unrelocated* address (`1:000069F4`),
  which maps directly back to the ELF.

### Rejected options (one line each)
- **(b) DJGPP gcc linking a Rust staticlib:** DJGPP binutils accept only COFF-go32 objects. Rust/LLVM
  emits ELF or MS-COFF, so this needs an ELF→COFF *object* converter, and none is maintained (the
  rust-le-demo author tried this path and gave up). It also brings in a second compiler toolchain and
  a non-zero-based DS (MMIO through farptr or nearptr). The parts we'd want from it (`__dpmi_*`, file
  I/O) are about 300 lines here.
- **PE + HX DOS extender:** the runner-up, since lld-link emits PE natively and no converter is needed. It
  was rejected because the licensing is murky (freeware; the HXRT runtime licence is separate), it
  needs HDPMI32 and DPMILD32 shipped alongside, and its Win32 emulation layer is something we don't use.
- **PE + WDOSX:** unmaintained since about 2005, and it has no advantage over DOS/32A.
- **go32 COFF + CWSDPMI stub without DJGPP:** we'd have to write a COFF-exe writer and reimplement
  `crt0` against the go32 stub. The data segment isn't zero-based, and CWSDPMI is fine but no better.
- **DOS/4GW:** proprietary, and only redistributable under the Watcom licence. DOS/32A replaces it.
- **rust-le-demo's `elf2le` (ceionia):** its author calls it a "proof of concept" with "bad code".
  We wrote a small, strict converter checked against DOS/32A's own loader source (`src/dos32a/loader.asm`).
- **depp/elf2dos (Go):** same idea, but it needs Go and its binding step needs DOSBox.
- **16-bit real-mode Rust (.COM):** no 32-bit flat model, so it can't address a 16 MB box sensibly.

## Tools (exact versions)

| Tool | Version | Source | SHA-256 |
|---|---|---|---|
| Rust | `nightly-2026-10-24-x86_64-pc-windows-gnu` (rustc 1.101.0-nightly 48f4b0553 2026-10-23), components `rust-src`, `llvm-tools` | `rustup` (pinned in `rust-toolchain.toml`) | n/a |
| DOS/32A | 9.12 (binaries in repo `binw/`), commit `06d8e3a0b2397d872205d6c99a7de0d6b8628bcc` | https://github.com/amindlost/dos32a/archive/06d8e3a0b2397d872205d6c99a7de0d6b8628bcc.zip | zip `0ee01f740988711313f9fc37c1f2177491c108eb9dca60d14f7238e24545a721`; `binw/dos32a.exe` `d189be603e72f79d3c2f68114eb34d0cab8bd9744ef0f327497d57bcd8e16817` |
| DOSBox-X (testing only) | 2026.10.01, vsbuild win64 portable | https://github.com/joncampbell123/dosbox-x/releases/download/dosbox-x-v2026.10.01/dosbox-x-vsbuild-win64-2026.10.01-portable.zip | `3c50915e63aefe35777d65ebb4391a06b4a2c2342e4c75cbee6bbda4c6916e33` |
| crates.io | `linked_list_allocator` 0.10.6 (MIT/Apache-2.0), locked in `Cargo.lock` | crates.io | n/a |

The toolchain uses the **gnu** host because the msvc host needs Visual Studio's `link.exe` for build
scripts (build-std compiles `compiler_builtins`' `build.rs`). On a machine with VS Build Tools you can
drop the `-x86_64-pc-windows-gnu` suffix. The DOS target itself always links with rust-lld.

Archives go under `<repo>/tools/` (gitignored), each in its own new directory:
`tools/dos32a-src/dos32a-<commit>/`, `tools/dosbox-x/`, and the downloaded zips in `tools/_dl/`.

## Build

From a clean checkout, in PowerShell 7 or Windows PowerShell:

```powershell
pwsh -File platform/dos/build.ps1 -FetchTools   # downloads + hash-checks DOS/32A and DOSBox-X once
pwsh -File platform/dos/build.ps1 -Run          # build + audit + run in DOSBox-X
```

`build.ps1` steps:
1. Installs the pinned toolchain if it's missing, then runs `cargo build --release` in `platform/dos`.
   The custom target and build-std come from `.cargo/config.toml`, and `build.rs` passes `-Tlink.ld
   --emit-relocs` and writes `target/ascent.map`.
2. Builds `elf2le` for the host from the repo root, so `platform/dos/.cargo` doesn't apply to it,
   then converts the ELF to `out/ASCENT.EXE` and copies `data/TEST.TXT` next to it.
3. **Instruction audit:** runs `llvm-objdump -d` on the ELF and **fails the build** on any CMOV, FCMOV,
   FCOMI/FUCOMI, long NOP (`0F 1F`), MMX/SSE register, SYSENTER, POPCNT and similar. It writes
   `target/ascent-release.dis`.
4. `-Run` calls `run-dosbox.ps1`.

`cargo build --release` inside `platform/dos` also works on its own. This directory is a standalone
workspace (`[workspace]` in `Cargo.toml`), not a member of the repo-root workspace.

**Using shared crates** (`no_std` + `alloc`) from `../../crates/`:
```toml
[dependencies]
ascent-formats = { path = "../../crates/ascent-formats", default-features = false }
```
They are compiled with this target, so they must not use `std` or float functions that need `libm`
(`f64::sqrt` and friends are not in `core`; use x87 inline asm, as `x87_sqrt` does, or the `libm` crate).
The root workspace's `[profile]` does not apply here; see this `Cargo.toml`.

## Running

- **DOSBox-X, headless:** `pwsh -File platform/dos/run-dosbox.ps1`. It uses `dosbox/ascent-test.conf`
  (`cputype=pentium`, 16 MB, PCI bus + PCI S3), runs `ASCENT.EXE > RESULT.TXT`, prints the output,
  and returns non-zero unless every check passes. `-Interactive` opens a window at `C:\` instead.
- **Real DOS:** copy `out/ASCENT.EXE` and `out/TEST.TXT` to the machine and run `ASCENT`. Nothing else
  is needed (DOS/32A is bound in). HIMEM.SYS is recommended (see caveats).

## NV1 native: `/NV1DRAW` and `/NV1FLY`

Both drive the NV1 through its FIFO with no driver (`src/nv1.rs`: PCI find, BAR0 map, PFIFO/PGRAPH
bring-up as NVRM.LIB does it, RAMHT objects, the traced 640x400x15 mode set from `src/nv1_mode.rs`
or its 480-line variant, context-switch and software-method trap service, display restore on every
exit including panics). They must run from real MS-DOS (MS-DOS mode), not a DOS box.

- `ASCENT.EXE /NV1DRAW [/480]`: the bring-up test (rectangle, QTM checkerboard, BTM gradient,
  PDFB readback, 20 checks). `/480` uses the derived 640x480 timing.
- `ASCENT.EXE /NV1FLY [levelN] [/data:DIR] [/secs:N] [/kbbios] [/freecam] [/norobots]` (`src/fly.rs`): Descent's
  level N (default 1) flown at 640x480x15, double-buffered. `/data:` names the folder with
  DESCENT.HOG and DESCENT.PIG (default: the EXE's own folder); `/secs:N` exits after N seconds
  (automated runs); `/kbbios` polls INT 16h instead of hooking IRQ1; `/freecam` flies the Win95
  `/fly` camera instead of the engine's ship. Keys as Descent: arrows pitch/turn (up = nose down),
  A/Z forward/back, Q/E or numpad 7/9 bank, numpad 1/3 slide, numpad -/+ down/up, Shift faster,
  Ctrl fire, Space secondary, F flare, B bomb, 1-0 weapons, Esc exits. With an ASCENT.CFG next to
  the EXE, its bindings (the Win95 build's) are used instead, along with the mouse and joystick.
  The level's robots are alive: AI, weapons, doors and the reactor run, with every sound and the
  level song (`game.rs` / `sound.rs`). Nothing draws objects yet. `/norobots` takes the robots out
  as native17 did. The engine ticks at 30 Hz, the exit ends the flight, and the per-tick profile
  closes the log. Everything printed while the NV mode is up goes to `NV1LOG.TXT` only.
  Counters top left (7-segment digits from the rectangle object): fps with one decimal, patches
  and texel KB of the previous frame.
- Budget switches: `/density:N` pixels per texel aimed at (default 1.33; a block is the largest
  power of two at or below pixels / N); `/320` a 320x240x15 mode derived from the 480-line set
  (UNVERIFIED on the chip: SCANLINE_DUPLICATE and PCLK_VCLK_RATIO = 1 in PFB_CONFIG_0, horizontal
  timing halved); `/light:N` the light step in fade levels (of 32) a flat-lit patch may span
  before it is split (default 4, 0 = off; it doubles the patches of a lit room); `/swim:PX` the
  texture swim a patch may have (default 2); `/cache:KB` the resample cache (default: what the
  heap has left after loading less 2 MB, at most 6 MB; 0 = off); `/burst` streams texels in
  full 31-dword bursts with one free-count read each (default: whatever is free per read).
- **`ASCENT.EXE /PLAY` on the NV1 is the whole game** (`src/nvview.rs`, the `game::View`): the
  screens, menus and briefings through `screen.rs` (buffer 0 through PDFB), the levels through
  the QTM renderer. `level()` prebuilds the level's wall keys and `g.wall_textures()` (door and
  wall-clip frames); `frame()` renders the mine from `g.camera()` with `g.wall_view()` (doors in
  their current frame, hidden sides skipped) and the objects from `g.objects()` through the
  renderer's `Scene` (robots, powerups, weapon bolts, the reactor: model polygons and sprites
  fanned into QTM quads in the painter's order, lit as the engine says), then the HUD, then the
  counters, and flips into the buffer `PFB_START` does not show. The HUD is the shared `hud`
  code composed into system memory when its draw key changes and cut into 32x32 tiles; a tile
  with pixels keeps an A1R5G5B5 block (the spare colour = alpha 0) that goes out every frame as
  a screen-aligned quad through the alpha object, after the scene (full-screen HUD: 18 tiles,
  36 KB of texels a frame; the alternative, PDFB writes, would need the scene's pixels back for
  the tiles' empty parts). The resample cache keys on textures, so object bitmaps and door
  frames cache like walls. `/STATUSVIEW` runs the game with the text page instead; the
  `/NV1FLY` switches (`/density`, `/light`, `/swim`, `/cache`, `/burst`) apply to `/PLAY` too.
- **Cockpit mode** (default, as Win95; F3 toggles; `/NOCOCKPIT` starts full screen): the cockpit
  art is the HUD compose in `CockpitMode::Cockpit`. Everything outside the 3D window's bounding
  box goes into both buffers through PDFB once (level start, after a menu or the automap, F3);
  gauge tiles outside the window go through PDFB only when they change. The scene is clipped to
  the window's box **in software**: the QTM contexts are plain, the scene and the alpha tiles
  run over the window's edge, and once the chip is idle the art outside the window goes back
  over the back buffer through PDFB (about 200 KB a frame; the dwords are kept between HUD
  composes). The exit sequence's letterbox is two black rectangles after the scene. `/UCLIP`
  uses the chip's user clip instead (`ABS_UCLIP`; `CTX_USER_CLIP`, bit 7, in the QTM contexts,
  as the D3D HAL's textures have it), which is what native20/21 did: **on Carc's NV1 it drew
  nothing at all** (2026-11-06: every patch accepted, no trap, black screen, only the
  rectangles' counters showing, even with the clip written as the whole screen), and the
  emulator's model could not show that. `check f1: N of 192 sampled pixels ... lit` lines read
  the frame back from VRAM so the log says whether a picture reached memory. Descent's window
  is not a rectangle, so the frame's pixels inside the box (the slanted lower corners, 23.5 K
  dwords = 91 KB) are written into the back buffer through PDFB after each frame's scene; tiles
  inside the window with HUD items stay alpha tiles. Cockpit frames are cheaper overall (the
  viewport is 640x320: 614-1086 patches against 968-1575 full screen).
- **Exit sequence** (`NvView::exit_sequence`, the Win95 endlevel.rs): the engine's EndLevel
  stages: the tunnel flythrough and look-back through the portal renderer, then the surface
  through `terrain::render_outside` (height-map terrain quads, the satellite and stars as
  sprites, the exit and ship models, the mine exploding behind, seen through the tunnel mouth),
  letterboxed from the look-back on with the user clip over black buffers; the end-level song;
  Esc skips. The `.end`/`.txb`, height map and IFF bitmaps come from the HOG directory (a HOG of
  the two entries is made for `endlevel::load`). Automated `/EXIT:` runs check the stages.
- **Automap** (Tab; `NvView::automap`, the Win95 automap.rs): the visited segments' edges drawn
  in software into the Screen's frame and copied through PDFB each frame while the game pauses,
  Descent's controls; Tab again returns and the cockpit art is copied back.
- **Resolution**: ASCENT.CFG's shared `resolution=` picks 640x480, 640x400 (the traced mode) or
  320x240 (derived, unverified on a real NV1); the Options row cycles them and they apply at the
  next start. The frame buffer keeps the 640 pitch in every mode. Everything scales with the
  screen (menus, briefings, HUD, cockpit, tiles, letterbox, automap).
- **Speed** (emulator, level 1 start, 8 s automated runs; the dword and patch counts carry over
  to the real card, the frame times do not): 640x480 cockpit 993 patches / 288 texel KB / 122 ms,
  with `/light:0` 362 / 326 KB / 68 ms; 640x480 full-screen HUD 1303 / 391 KB / 149 ms, `/light:0`
  567 / 443 KB / 90 ms; 640x400 cockpit 902 / 292 KB / 112 ms; 320x240 cockpit 449 / 104 KB / 61 ms,
  `/light:0` 139 / 117 KB / 33 ms. The light rule halves the frame time through the patch count
  (fewer, bigger blocks also round to slightly more texels); on the real card the texel stream
  is the larger share, so the fast setting is `/light:0` plus `/density:2` or 320x240.
- The log: heap per part after loading, the resample bench and PCI write rate, then every 32
  frames the frame time split (render / patch setup / resample / stream / flip), faces, patches,
  texel dwords, splits (and those by the swim and light rules alone), culled, cache hits/misses,
  switches, traps, and the stream's free-count waits (spin waits, spins, re-reads per patch,
  effective KB/s); the summary says whether waiting on the chip or the writes dominate.
  Emulator numbers to keep in mind: its PCI path runs at 100+ MB/s and its FIFO never fills, so
  only the dword and patch counts carry over to the real card (Carc's native17: 21 MB/s raw,
  9.4 MB/s effective into the FIFO, 128 ms per frame of which stream 37, resample 34, setup 9).
- Per face: the shared renderer's face (a whole side, or a near-clipped polygon fanned into quads)
  is a bilinear patch; it is split in four while a control point would leave the 12.4 range, its
  depth ratio exceeds 3, or it is longer than 96 px on screen. Each patch then goes out as one
  QTM quad: `SubdivideIn` (0x304) = `0x88880000 | log2W<<4 | log2H`, nine `ControlPointOut12d4`
  (0x350+4k, k = column*3 + row, the patch at (s, t) in {0, 1/2, 1}, projected), then W*H/2 texel
  dwords to `Color[0]` (0x400): the 64x64 texture resampled over the patch's (u, v) range (wrapping)
  with the palette's fade table for the patch's light, two X1R5G5B5 texels per dword, the lower
  first. W and H are 4..64, the largest power of two at or below 3/4 of the patch's pixels.
- Objects: four QTM handles bound once on subchannels 0..3, `SetColorFormat` sent once each
  (it traps, we ack): opaque X1R5G5B5 and alpha A1R5G5B5 (see-through walls, A = 0 texels), each
  for buffer 0 and for buffer 1 (context bits 12:9 = 5). Flip: drain, PGRAPH idle, vblank
  (PGRAPH_INTR_0 bit 8, ack 0x100), `PFB_START` = 0 / 0x100000.
- Emulator loop: `pwsh -File emu\run-in-86box.ps1 platform\dos\out\ASCENT.EXE -Args_ "/NV1FLY /secs:10"
  -Vm emu\vm\nv1\dos -Emu emu\bin-nv1\86Box.exe -Extra gamedata\DESCENT.HOG,gamedata\DESCENT.PIG`
  (the two `-Extra` paths as separate array elements when calling from PowerShell). The script's
  screenshot comes after the run; use the automation's `record start 2000 <dir>` for frames
  during it. `NV1LOG.TXT` stays on the disk image (`mcopy -i disk.img@@32256 ::/ASCENT/NV1LOG.TXT`).

## DOS input and audio (everything but the 3D)

The DOS build reaches the Win95 build's game through these modules. Each one has a
self-test that ends in a `RESULT: n/n` line for the emulator loop.

### Input (`ticks.rs`, `vk.rs`, `cfg.rs`, `input.rs`, `mouse.rs`, `joy.rs`)

- **Clock** (`ticks.rs`): microseconds from the 8254, with the BIOS tick count plus the
  latched channel-0 count and OUT state, read with interrupts off. The counter wraps a
  few microseconds before IRQ0 counts the tick, so a read in that window is one tick
  early. A value more than half a tick below the previous one is moved on by a tick.
  The emulator showed 3 such steps in 115,000 reads before this fix and none after.
  The TSC is calibrated against the 8254 once (`calibrate`) and drives the engine's
  per-tick profile (`Game::prof.clock = ticks::tsc`).
- **Bindings** (`cfg.rs`): ASCENT.CFG is the Win95 build's file and format. The
  plain-`core` half of `platform/win95/src/config.rs` is ported here, with the same
  actions, defaults, key names, mouse buttons and sensitivity, so bindings carry over
  in both directions. The Windows-only values (`display`, `sound`, `music`, `bits`,
  `proxy`) are kept verbatim and written back, so a DOS save never loses them. The DOS
  build's own keys are `dos_sound`, `dos_music` and `dos_joystick_cal`; Win95 ignores
  them.
- **Keys** (`vk.rs`): bindings stay Windows VK codes. Each one maps to the set-1 scan
  code(s) that `kbd.rs`'s IRQ1 handler records. The handler drops E0, so a grey key and
  its numpad twin count as one key (UP = NUM8).
- **Mouse** (`mouse.rs`): INT 33h through DPMI 0300h. It needs a DOS mouse driver
  (MOUSE.COM, CTMOUSE). Function 0Bh gives the mickeys since the last read, as
  Descent's `mouse_get_delta`, and function 03h gives the buttons.
- **Joystick** (`joy.rs`): the game port at 201h, timed on the 8254 with interrupts off,
  as Descent's `joystick.c`. It times out after 4000 clocks (3.4 ms). Calibration is
  Descent's centre / upper-left / lower-right, stored as `dos_joystick_cal`. Without it,
  the first reading is the centre and the range grows as the stick moves.
- **Mapping** (`input.rs`): `player_input` is the Win95 `play::player_input` on these
  devices, with the same axes, mouse divisors (35/25 counts per 1/30 s at sensitivity
  8), dead zone, joystick buttons and weapon keys 1-0.
- **Test**: `ASCENT.EXE /INPUTTEST [/EXPECT:MOUSE]`. In the emulator, give the VM a
  PS/2 mouse and CTMOUSE, then run `emu/run-in-86box.ps1 ... -Inputs '500:key down 0x17',
  '600:key up 0x17', '300:key down 0x1d', '400:key up 0x1d', '300:mouse 40 0 0', ...`.
  The script waits for `ASCENT-INPUT-READY` on COM1, then sends each automation command
  after its delay in emulated ms. Checked: the 8254 clock against 10 BIOS ticks, the
  config round trip of a Win95 file with rebound keys, the VK table, the joystick maths
  and detection, the mouse driver, and then live input in the engine's `Input`:
  `key_forward=I` thrusts, Ctrl fires, the mouse turns, and the left button fires.

### Audio (`sb.rs`, `opl.rs`, `mpu.rs`, `sound.rs`)

- **Same API as Win95**: `sound::Audio` has the Win95 `audio::Audio` methods
  (`play_event`, `loop_start`/`loop_stop`, `set_listener` + `update` every frame,
  `music(level)`, `music_song(id)`, `music_song_keep`, `stop_music`, volumes). The game
  loop's event-to-sound code therefore carries over line for line.
  `ascent_audio::AudioCore` does the mixing (16-bit stereo, 22050 Hz, or 11025 with
  `/RATE:11025`).
- **Sound Blaster** (`sb.rs`): found from `BLASTER`. The DSP version picks the path:
  - 4.xx (SB16): 16-bit stereo on the high DMA channel, commands 41h/B6h.
  - 3.xx (SB Pro): 8-bit stereo, mixer register 0Eh, time constant for twice the rate,
    48h/90h high-speed auto-init. It first sends Creative's one-byte priming transfer so
    the channels start on the left.
  - 2.xx: 8-bit mono, 1Ch.
  - 1.xx (no auto-init): not supported.

  One auto-init DMA loop runs over two halves of 1024 frames (46 ms) in conventional
  memory (DPMI 0100h, kept within one DMA page). The DSP interrupt mixes the next block
  into the half that just played, as HMI SOS did for Descent, so a slow frame never
  starves the card.

  The handler switches to its own 16 KB stack, FNSAVEs the FPU, never allocates and
  never re-enables interrupts. The game's calls into the mixer run with interrupts off
  (`sound::with`). `stop` and the panic path put the DSP, DMA mask, PIC mask and vector
  back.
- **Music**: the song clock advances by each mixed block inside the same interrupt.
  - **OPL3/OPL2 FM** (`opl.rs`, the default when 388h answers the AdLib timer test)
    uses Descent's own banks from the HOG. `descent.sng` gives each song its melodic and
    drum `.bnk`. These are AdLib BNK files of 128 two-operator records; record p is
    program p, and drum record n is note n on channel 10. HMI's driver is binary-only, so
    that mapping is the banks' layout, and the drums sound at their own note's pitch.
  - There are 18 voices (9 on an OPL2), with volume x expression, OPL3 left/right/both
    pan, pitch bend of ±2 semitones, and velocity and volume at 20 log10 in 0.75 dB
    steps. The song pan is centred on FM by default, as the Win95 build does for FM
    synths (`/SONGPAN` keeps it).
  - **MPU-401** (`mpu.rs`, `dos_music=mpu` or `/MIDI:MPU[:330]`) uses UART mode, with
    the messages sent as Win95 sends them to `midiOutShortMsg`.
  - Without a Sound Blaster interrupt, `update` advances the music from the frame clock.
- **Windows Sound System / AD1848**: not implemented. Carc's NV1 machine has a real
  SB16. The Edge 3D's own audio function needs Diamond's `RM.EXE` (an SB/MIDI emulator,
  not an AD1848 SoundPort), so the SB path covers it if RM.EXE is loaded.
- **Memory**: the PIG's sound bytes only (1,261 KB in one read; the sound headers are
  read on their own) plus the mixer and synth: 1,299 KB of heap in all. The HOG is read
  entry by entry (`dosfile::HogDir`).
- **Options**: `/RATE:11025|22050`, `/NOSOUND`, `/NOMUSIC`, `/MIDI:OPL`,
  `/MIDI:MPU[:port]`, `/CENTREPAN`, `/SONGPAN`, `/NOPAN`, `/SWAPLR` (SB Pro channels
  reversed). The ASCENT.CFG keys are `rate`, `dos_sound`, `dos_music`.
- **Test**: `ASCENT.EXE /AUDIOTEST` plays six effects, then a pan sweep (hard left 0.5 s,
  3 s sweep, hard right 0.5 s), then 15 s of the title song.
  `emu/run-in-86box.ps1 -AudioDir DIR` records 86Box's streams, and
  `python -I platform/dos/tools/wavcheck.py DIR` checks them: main.wav is not silent, the
  sweep goes left to right through the centre, and music.wav (86Box's OPL stream) plays
  during the song.
  Emulator (2026-11-03), all 6/6 in the program and 6/6 in wavcheck:
  - SB16 at 22050 Hz and at 11025 Hz.
  - SB Pro v2 with `/SWAPLR`. 86Box restarts the channel toggle on every DMA start, so
    the priming byte cannot work there.
  - SB 2.0 plays mono, as designed.
  - The MPU-401 UART handshake works and 2,031 bytes went out. 86Box has no MIDI synth
    attached, so nothing is heard.

  The handler took 250 us per 46 ms block at 22050 Hz with the OPL3 song (173 us at
  11025 Hz) on the emulated P166.

### Screens and the game around the levels (`screen.rs`, `menus.rs`, `game.rs`)

- **`ASCENT.EXE /PLAY [N] [/DIFF:N] [/NOBRIEF] [/NOVIDEO] [/DATA:DIR]`**: the game, after
  the Win95 build's `play::run`. The flow is: hardware screen, main menu, difficulty,
  briefing (the story, then level 1), the level, the score box, the next level (secret
  exits as Descent's table), the ending, Game Over, and high scores with name entry
  (DESCENT.HI next to the EXE). The Esc menu has Resume, Options, Abort and Quit to DOS.
  `farmerjoe` warps.
- **Drawing**: the screens are a port of Win95's `screens.rs` and its briefing loop. They
  use the same shared `ascent_render::screens` / `briefing` drawing (`Fb16`) and the
  HOG's fonts and PCX/BBM pictures.
  - `screen.rs` draws into a 640x480 X1R5G5B5 frame in system memory. When the frame
    changes, it copies it to the NV1 through PDFB in the 640x480x15 mode `nv1.rs` sets
    (buffer 0, PFB_START 0).
  - The emulator copies at 164 MB/s (3.7 ms a frame). Real PCI PIO should be about
    20 MB/s, or 30 ms, which is fine for menus.
  - Without an NV1, or with `/NOVIDEO`, the frames are only drawn.
- **Differences from Win95**: there is no Multiplayer item (no network stack on DOS).
  The Options menu adds "Calibrate joystick" (Descent's three steps). Its Resolution row
  is the Win95 build's; DOS plays 640x480.
- **Shared code**: `DESCENT.HI` is read and written by the Win95 build's own `scores.rs`.
  It is included with `#[path]` and given the four root functions it needs
  (`w95shim.rs`). ASCENT.CFG is `cfg.rs`, the port described above.
- **The game state**: the engine runs in full. That covers robots and AI, weapons,
  powerups, doors, triggers, matcens and the reactor, ticking at 30 Hz.
  - `game::handle_events` maps the engine's events onto `sound::Audio` as Win95's loop
    does: one-shots, looping sources, and `level_audio` for the humming walls at half
    volume and the level song.
  - The listener follows `g.camera()` every frame.
  - `hud_view` is Win95's `play::hud_view`: the HUD data, ready for the renderer.
  - At the end the log has the per-tick profile (AI, vision, anim, paths, robot physics,
    other physics, weapons, relink) in us from the TSC, over every level played.
- **The renderer's hook** is the `game::View` trait:
  - `level()`: a level is up. Build its textures, including `g.wall_textures()`, the
    door and wall-clip frames that `g.wall_view()` hands out while a door animates.
  - `frame()`: draw the mine from `g.camera()` with `g.wall_view()`, the objects from
    `g.objects()` and the HUD from the `HudView`, then flip.

  Until `fly.rs` implements it, `StatusView` puts a text page of the game state on the
  NV1 twice a second.
  `game::run_with(.., make_view)` runs the whole game with any `View`; `/PLAY` passes
  `StatusView`.
- **Tests**:
  - `/PLAY /SECS:N [/SCREENS /MENU /BRIEF] [/EXIT:S]` is automated. The autopilot flies
    to the nearest keyless door and checks four things: it blocks until it opens (no
    frame beyond it while closed), it opens on contact, its sound plays, and the ship
    passes.
  - It then flies to the nearest key door, rams it for 4 s without the key (it must stay
    shut; the HUD says "Access denied"), gives the keys, and checks that it opens and
    the ship passes.
  - Next it hunts and shoots robots. `/EXIT:S` blows the reactor and flies out of the
    exit, which checks the score box and the next level's briefing and load.
  - `/SCREENS` saves every screen as a BMP next to the EXE (HARDWARE, OPTIONS, KEYS,
    SCORES, MENU, BRIEF1/2, SCORE...).
  - `/PLAY /KEYTEST` with scripted keys (`-Inputs`) drives the real menus: hardware
    screen, Options (invert pitch, saved to ASCENT.CFG), New Game, difficulty, skip the
    briefing, the Esc menu's Abort, then Quit.
  - Emulator, 2026-11-03: `/PLAY /SECS:120 /SCREENS /MENU /BRIEF /EXIT:66` gave 9/9 and
    `/PLAY /KEYTEST` gave 4/4.
  - Level 1 ran with 39 robots (7 awake at most). The simulation averaged 1.8-2.0 ms per
    1/30 s tick on the emulated P166, 6 ms worst. Per tick: AI 0.35, robot physics 0.27,
    other physics 0.16, weapons 0.09, relink 0.54 ms.
  - Memory: about 1.2 MB for the screen's two frames, 0.7-0.8 MB for a level's game state,
    and 1.3 MB for audio; 11 MB of a 13.6 MB heap stayed free on the 16 MB VM.

## DOS network (multiplayer)

DOS has no network stack, so the DOS build brings its own, down to the card's packet
driver. The game above it is the Win95 build's (`crates/ascent-netgame`).

| Layer | File | What |
|---|---|---|
| Card | `pktdrv.rs` | PC/TCP packet driver client (spec 1.09): finds "PKT DRVR" on INT 60h-80h (`/PKTINT:0x60` forces one), `driver_info`, `access_type` for 0800h and 0806h, `get_address`, `send_pkt` from DOS memory, `release_type` on every exit (Drop, and the exit hook in `dos::exit`, which the panic handler reaches too) |
| Receive | `pktdrv.rs` | a 119-byte **real-mode** receiver stub in a 34 KB DOS block (DPMI 0100h): it answers both upcalls (AX=0: give ES:DI for CX bytes, or 0:0 to drop; AX=1: the frame is in the buffer) in real mode and fills a 16-slot ring of 2 KB slots; the game copies filled slots out each poll. No DPMI 0303h callback: no mode switch inside the card's IRQ, nothing to lock, the same under any DPMI host. A frame finding the ring full is dropped and counted |
| IP | `inet.rs` | smoltcp 0.14 (0BSD) with `medium-ethernet`, `proto-ipv4`, `proto-dhcpv4`, `socket-udp`, `socket-dhcpv4`, `auto-icmp-echo-reply` only (no TCP, IPv6, DNS); its `Device` is the packet driver. One stack per run, up at first use. `inet::Udp`: open on a port (0 = any from 49152), `send_to`, `recv_any`, as Win95's `net::Udp` |
| Address | `inet.rs`, `cfg.rs` | `/IP: /MASK: /GW:`, else ASCENT.CFG `dos_ip= dos_mask= dos_gw=`, else DHCP for 10 s (`/DHCPSECS:N`), else "no address"; the lease is not renewed (one run) |
| Netplay | `dosnet.rs` | the shared code's clock, log and socket; `Mp`, the hooks `game.rs` calls (Games screen due, `begin`, `pump`, chat keys, HUD lines, `finish`); `/NETTEST` |
| Menu | `netmenu.rs` | the shared Multiplayer menu (`ascent_netgame::menu`) drawn with `menus.rs`; main menu item "Multiplayer" (Descent's order) |

Command line (as Win95): `/PLAY /NET [/PROXY:IP[:PORT]] [/NAME:X]` (Games screen),
`/PLAY /DIRECT:IP[:PORT] /SLOT:0|1` (two machines, no proxy), automated with `/SECS:N`
plus `/MPHOST:NAME[,PW] [/MPSLOTS:N]` or `/MPJOIN:ID|NAME[,PW]`; `/PKTTEST`; `/NETTEST
/PEER:IP [/SECS:30]`. DOS upper-cases the command line, so names arrive in capitals
(the hub compares passwords without case). In a game `;` opens the chat line.

Memory: 73 KB of code for smoltcp and the stack (ASCENT.EXE 1.18 -> 1.26 MB), 238 KB
more once netplay links in (the engine's multiplayer code and ascent-netgame); 34 KB of
DOS memory for the ring; 3 KB of heap for the stack and 23 KB per UDP socket.

### Emulator (2026-11-03)

VM `emu/vm/nv1/dos-net` (a copy of `dos-sys`, own 86Box binary copy `emu/bin-nv1-net`
so it never blocks the other loops): `[Network] net_01_card = ne2k, net_01_net_type =
slirp, net_01_link = 504`, `[NE2000 Compatible #1] base = 0300, irq = 10`; Crynwr
NE2000.COM 11.4.3 loaded as `NE2000 0x60 10 0x300`. Found on the way:
- `net_01_link = 506` (86Box writes it after a run without a backend) has bit 1,
  NET_LINK_DOWN: nothing arrives. 504 is the link up.
- A **UDP** SLiRP port forward (`[SLiRP Port Forwarding #1] 0_protocol = udp`) crashes
  this 86Box build (access violation in libslirp, whatever the port); TCP forwards
  are fine. So nothing on the host can start a conversation with the VM: every test
  has the VM talk first (SLiRP's NAT then lets the replies in), and ping from the host
  can't be tried. ICMP echo replies are therefore unverified.
- SLiRP passes no broadcast to the host: in the VM, use `/PROXY:10.0.2.2`.

Results (real time):
- `/PKTTEST`: 5/5 (driver "NE2000" class 1 type 54, MAC 00:86:b0:00:12:34, ARP
  reply from 10.0.2.2); a second run in the same boot passes too (handles released).
- `/NETTEST /PEER:10.0.2.2 /SECS:20` against `netpeer --peer any`: DHCP 10.0.2.15/24
  in 29 ms, both PASS, RTT 2/21/71 ms, events in order.
- `/PLAY /DIRECT:10.0.2.2 /SLOT:0 /SECS:40` against `mpeer`: 769 states and 14 events
  applied, 3 of 422 packets lost, mpeer's laser took the DOS ship's shields 80 -> 70.
- `/PLAY /NET /PROXY:10.0.2.2 /MPHOST:DOSGAME /MPSLOTS:2 /SECS:45` with a local
  `ascent-hub` and `ascent-proxy` and `mpeer` joining through `ctl`: connected in 9 s,
  887 states, 17 events. The Win95 build (run on Phobos) joined the same way: 190
  states applied, its RESULT 5/5. While a level loads the game doesn't poll, so the
  ring fills and drops (75 frames in that run); the links resend.

- By keys (`-Inputs`, no `/SECS`): main menu > Multiplayer, the network up by DHCP,
  the saved `proxy=10.0.2.2` answered, Games > Host a game > Host this game (4
  players), mpeer joined, the level; `;` H I Enter sent "hi" (mpeer got the `Chat`
  event, the proxy console the CHAT_ECHO); Esc > Abort Game > Y back to the Games
  screen (BYE, CANCEL), Esc to the main menu.

Not verified: a real card and its packet driver (the receive stub under DOS/32A on
real MS-DOS 7 especially), DHCP from a real router, ICMP echo, two DOS machines on one
LAN, and more than two players from DOS.

## What was verified (2026-10-24, on this Windows 11 box)

- **Build:** clean `build.ps1` run from empty `target/` and `out/` succeeded: 9,596 instructions,
  **0 non-P5 instructions**, 49 x87 instructions, 438 LE fixups.
- **Negative control:** the same program built with `-C target-cpu=pentiumpro` makes the audit flag
  250 instructions, and under DOSBox-X `cputype=pentium` it crashes with DOS/32A "invalid opcode fault"
  on a `0F 1F` long NOP. The audit and the emulator's CPU model both catch P6 code.
- **DOSBox-X 2026.10.01 run: 7/7 checks passed.**
  ```
  [1] text output: OK
  [2] heap Vec: len=10000 sum=333283335000 1MB vec ok=true at 0x001da020: OK
  [3] file read: TEST.TXT 78 bytes, cksum 0x202c47b8: OK
    DPMI 0800h(0xC0000) refused (0x8021); below 1MB linear == physical
  [4] VGA BIOS @C0000: 55 AA 20 FE 38 26 00 CB (size 16 KB): OK
    PCI BIOS v2.10 mechanism flags=0x01 last bus=0 ; config mechanism #1 present
      00:00.0 121a:0001 class 040000 ; 00:01.0 5333:8811 class 030000 BAR0=e0000008
  [5] PCI: 2 function(s) found: OK
  [4b] DPMI 0800h(BAR 0xe0000000, 4KB) -> linear 0xe0000000 ... OK ; 0801h unmap: OK
  [6] x87: sqrt(2)=1.414213562373095 pi~3.141592653341 FPU CW=0x027f: OK
  [7] PM IRQ0 hook: counted 10 ticks, restored: OK
  ```
- **GOG-bundled DOSBox (the user's Descent install; version string not reported), our own config: 6/7.** Check 5 fails as expected
  because vanilla DOSBox has no PCI bus. Everything else passed, and the program degrades cleanly.

**Not verified:** real hardware, an actual NV1, DOS/32A's VCPI path (EMM386/QEMM), and external DPMI
hosts (CWSDPMI, HDPMI, Windows 9x). In DOSBox-X, DOS/32A ran its built-in host in raw/XMS mode, in which
`0800h` returns linear = physical.

## How it works (for maintainers)

- **Target** (`i586-ascent-dos.json`): `llvm-target i586-unknown-none-elf`, `cpu pentium`,
  `relocation-model static`, `panic abort`, `frame-pointer always`, rust-lld (`gnu-lld`).
- **Layout** (`link.ld`): code (`.text` + `.rodata`) is linked at `0x10000000` and data (`.data` +
  `.bss` + a 256 KB stack) at `0x20000000`. These are only link addresses; DOS/32A loads each LE object
  anywhere and applies fixups. Two objects are required because DOS/32A gives the EIP object a code
  selector and the ESP object a data selector.
- **elf2le:** turns `R_386_32` into LE fixup type 07h and PC-relative relocations that cross objects
  into type 08h; same-object PC-relative relocations need nothing. Anything else is a hard error.
  It binds the stub exactly as `SB /B` does: moves the MZ reloc table to 40h, sets the LE offset at
  3Ch, and writes the data-pages offset as an absolute file offset.
- **Entry** (`_start` in `main.rs`): saves the PSP selector (passed in ES), sets ES = DS (required by
  DPMI calls such as `0300h`), runs `fninit`, and sets the FPU control word to `027Fh` (53-bit precision
  so f64 rounds like IEEE double). `.bss` is zero-filled by the loader.
- **INT thunks** (`dos.rs`) are `global_asm` taking a register block, which avoids the inline-asm
  restrictions on EBX/ESI on i386.
- **IRQ0 demo:** an asm handler reloads DS from a static via `cs:` (CS is flat), increments a counter,
  and `jmp fword`-chains to the previous handler. Code and data are locked with `0600h`.

## Real-hardware caveats

- **DOS/32A modes.** With no memory manager or with HIMEM.SYS only, DOS/32A runs **raw/XMS with
  paging off**, so linear = physical and `0800h` is a no-op returning the physical address. Under
  **EMM386/QEMM (VCPI)** it maps pages into its own page tables, setting PCD|PWT (uncached) on
  486 and later. Its table space is limited, so map only the NV1 windows you need rather than the
  whole BAR. VCPI also adds V86-mode overhead to every IRQ and real-mode call. **Recommend a clean
  boot with HIMEM.SYS and no EMM386** for the game. Under **Windows 9x DOS boxes** or other external
  DPMI hosts, port I/O to CF8/CFC and the NV1 is virtualised or contested, so don't support that.
- **CWSDPMI vs others.** We don't use CWSDPMI. If a DPMI host is already resident (CWSDPMI, HDPMI,
  QDPMI), DOS/32A runs as its client. That should work, but it's untested.
- **`0800h` below 1 MB.** DPMI 0.9 defines `0800h` only for physical addresses at or above 1 MB, and
  DOS/32A returns 8021h below that. Use linear = physical for the first MB (verified with the VGA ROM
  at C0000h). `0801h` (unmap) is DPMI 1.0; DOS/32A has it, and other hosts may not.
- **PCI access.** We use **configuration mechanism #1** (0CF8h/0CFCh) directly, which every PCI
  Pentium chipset (Intel 430FX/HX/VX/TX, VIA, SiS) implements. INT 1Ah B101h is called through DPMI
  `0300h` (real-mode simulation) only for presence, version and last bus. **The 32-bit PCI BIOS (BIOS32
  `_32_` / `$PCI` entry) is not needed** for any of this. Mechanism #2-only boards (some 1993–94
  designs) would need a fallback; the spike reports "mechanism #1 NOT present" in that case. Check
  that the NV1 BAR is assigned and that memory-space enable (command register bit 1) is set; on
  non-PnP setups the BIOS may leave it unassigned.
- **Caching / write-combining.** The P5 has **no MTRRs or PAT, so write-combining doesn't exist**.
  MMIO cacheability comes from the chipset (KEN#), and on 430-series chipsets PCI memory above
  top-of-RAM is uncacheable. With paging off (raw/XMS) nothing else applies, and under VCPI DOS/32A
  sets PCD|PWT. Always use `read_volatile`/`write_volatile` for NV1 registers, because LLVM may merge
  or reorder plain accesses. P5 writes go out in order through its write buffers.
- **IRQ handlers.** Lock code and data (`0600h`; it matters under VM hosts). Never allocate or use
  the FPU in a handler, because DOS/32A doesn't save x87 state for you. Reload DS as the demo does.
  Keyboard IRQ1 works the same way at vector `PIC master + 1`. DOS/32A warns if the PICs have been
  remapped.
- **Memory.** On a 16 MB box DOS/32A saw about 14.6 MB free in the emulator. The game should allocate
  its heap with `0501h`, as `init_heap` does (sized to the HOG/PIG working set), and keep the stack
  size in `link.ld` in mind. There's no guard page in raw mode: a stack overflow silently corrupts
  `.bss`.
- **Debugging.** On a crash, DOS/32A prints `Unrelocated crash address 1:XXXXXXXX`. Object 1 is the
  code at link address `0x10000000 + X`. Look it up with
  `llvm-objdump -d -l --start-address=0x1000XXXX --stop-address=... target/i586-ascent-dos/release/ascent`
  or in `target/ascent.map`. The spike also prints its object load addresses at start-up. The
  DOSBox-X debugger works on the binary as-is. DOS/32A's `SS.EXE` (setup) and `SD.EXE` (debugger)
  are in `binw/`; run them inside DOS.

## Licensing

`ASCENT.EXE` contains DOS/32A. Its licence (BSD-style, Narech K.) allows redistribution in binary
form provided that **the copyright notice and disclaimer are reproduced in the documentation**,
**the end-user docs (or the software, where third-party credits appear) say "This product uses
DOS/32 Advanced DOS Extender technology."**, and the product isn't called DOS/32A. The full text is
`tools/dos32a-src/dos32a-*/license`, and it must ship with the game. `linked_list_allocator` is
MIT/Apache-2.0.

## Files

| Path | Purpose |
|---|---|
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml` | standalone workspace, pinned nightly, target + build-std |
| `i586-ascent-dos.json`, `link.ld`, `build.rs` | target spec, two-object layout, linker args |
| `src/main.rs` | entry, heap, panic, the 7 checks |
| `src/dos.rs`, `src/dpmi.rs`, `src/pci.rs` | INT 21h/31h thunks, files, DPMI services, PCI config |
| `src/ticks.rs`, `src/vk.rs`, `src/cfg.rs`, `src/input.rs`, `src/mouse.rs`, `src/joy.rs` | clock, key codes, ASCENT.CFG, the player's controls, INT 33h mouse, game-port joystick |
| `src/sb.rs`, `src/opl.rs`, `src/mpu.rs`, `src/sound.rs` | Sound Blaster + interrupt mixer, OPL FM music, MPU-401, the game's audio API |
| `src/screen.rs`, `src/menus.rs`, `src/game.rs`, `src/w95shim.rs` | 640x480 frames to the NV1, the screens, `/PLAY`, Win95 `scores.rs` glue |
| `src/dosfile.rs`, `src/systest.rs`, `tools/wavcheck.py` | files and HOG entries, `/INPUTTEST` and `/AUDIOTEST`, the WAV check |
| `elf2le/` | host tool: ELF → LE + DOS/32A binding |
| `build.ps1`, `run-dosbox.ps1`, `dosbox/ascent-test.conf` | build + audit, emulator run |
| `data/TEST.TXT` | file read by check 3 |
