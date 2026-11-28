# Ascent Win95 platform: Rust to a Win32 PE for Windows 95 OSR2 (toolchain spike)

Target machine: Pentium P166 (P5: no CMOV, MMX or SSE; x87 present), 16 MB RAM, **Windows 95 OSR2**
(4.00.950 B), nVidia NV1 (Diamond Edge 3D) running NVIDIA's own Win95 drivers.

> **Status (2026-10-24):** the spike (`/test`) passes on Windows 11 and in the Win95 OSR2 86Box VM. The
> **DirectDraw + Direct3D (DirectX 5) backend** and its probe (`/d3dprobe`) render correctly on Windows 11 (HAL, RGB)
> and in the VM with DirectX 5 installed (RGB). Nothing has run on a real NV1 yet: `/d3dprobe` is the build to send to
> Carc. See [Direct3D backend](#direct3d-backend-directx-5-and-d3dprobe).

## Chosen approach

**Rust nightly (pinned) + custom `i586-ascent-win95` target JSON + `-Z build-std=core,alloc` (no_std +
alloc, no C runtime) + rust-lld in lld-link mode → PE32 GUI EXE, with subsystem/OS version 4.0.
Imports come from `raw-dylib`, so rustc writes the import libraries itself.** We need no Visual Studio,
Windows SDK, MinGW, dlltool or downloads beyond the rustup toolchain the DOS build already pins.

```
src/*.rs ──rustc (cpu=pentium, LLVM triple i586-pc-windows-gnu, panic=abort)──► COFF objects
           #[link(kind="raw-dylib", import_name_type="undecorated")] ──► kernel32/user32/gdi32 import libs
                         rust-lld -flavor link  /SUBSYSTEM:WINDOWS,4.0 /OSVERSION:4.0 /ENTRY:ascent_start ...
                                                     ▼
                                     out/ASCENT95.EXE  (48 KB, PE32 i386, base 0x400000, .reloc kept)
                 build.ps1: llvm-objdump P5 audit + check-pe.ps1 (headers + Win95 import allow-list)
```

Why:
- **Same toolchain and same audit as `platform/dos`.** One pinned nightly, the same build-std pattern, and
  the same `llvm-objdump` regex that fails the build on CMOV, FCOMI, MMX, SSE or long NOPs. Shared
  `crates/*` (no_std + alloc) compile unchanged: `ascent-formats` is a path dependency and is called
  from the spike.
- **rust-lld accepts legacy versions.** Modern MSVC `link.exe` refuses `/SUBSYSTEM:WINDOWS,4.0` (minimum
  5.01/6.0) and would need an `editbin` post-pass. lld-link writes `MajorSubsystemVersion = 4` and
  `MajorOperatingSystemVersion = 4` directly. rust9x dropped its editbin step for the same reason.
- **raw-dylib instead of .def + dlltool.** The `llvm-tools` component ships no `llvm-dlltool` or `llvm-lib`
  (checked: only llvm-ar, nm, objdump, objcopy and so on). raw-dylib needs no extra tool, and the imports
  sit in the Rust source next to their signatures. Fallback if ever needed: `llvm-ar.exe` copied or
  renamed to `llvm-dlltool.exe` works as dlltool, because LLVM picks the driver from the executable
  name.
- **No CRT means full control of the import table.** The EXE imports exactly 44 functions from
  kernel32, user32 and gdi32, all checked against the allow-list. std (even rust9x's) brings in hundreds
  of imports, needs an MSVC CRT, and needs unicows on 9x.

### Rejected options
- **(b) rust9x** (github.com/rust9x/rust): actively maintained (latest `rust9x-1.99.1-v1`, Oct 2026),
  with prebuilt toolchains since `1.98.0-beta-v4`, `i486/i586/i686-rust9x-windows-msvc` targets, and
  std on 95/98/ME/NT3.51+. It links fine with rust-lld, so `link.exe` is **not** a blocker. Rejected for
  now because:
  1. Its std needs an **MSVC CRT import or static lib**, and per its docs only the **VC6 or VC7.1** CRTs
     support Windows 95 (VC8+ is 98+). Those come only from old Visual Studio media, which isn't
     redistributable and which we don't have. The alternative, its own `r9xrsrt`, has "no float support"
     and needs std recompiled.
  2. It needs a Platform SDK ≤ 5.2.3790 for `unicows.lib`, plus `unicows.dll` shipped beside the game.
  3. Its docs say floating point on targets without SSE2 (i586) is "generally unsound". It's also a
     second compiler fork to pin, and its host toolchain is `x86_64-pc-windows-msvc`, which needs
     MSVC `link.exe` for build scripts.
  
  We'd gain std, but this project's game code is no_std + alloc anyway (it shares crates with DOS).
  Revisit if we ever need std threads, sockets or `std::fs` on Win95.
- **Built-in `i686-pc-windows-msvc`/`-gnu` + std:** these are SSE2 (`pentium4`) targets, and their std
  imports Unicode and Vista+ APIs (SRW locks, `GetSystemTimePreciseAsFileTime`, ...). They don't load on
  95.
- **MinGW-w64 gcc + Rust staticlib:** mingw-w64's CRT and winpthreads target XP+. Old mingw.org builds
  would work, but bring a second toolchain for no gain over our own 150-line runtime.
- **LLVM triple `i586-pc-windows-msvc`:** tried first. MSVC-flavoured codegen calls the CRT helpers
  `__aulldiv`/`__aullrem`/`__chkstk` and needs `_fltused`, none of which compiler_builtins provides. The
  MinGW triple calls `__udivdi3` and friends, which compiler_builtins does provide. The object format is
  the same COFF either way, and lld-link links both.
- **HX DOS extender / Win32s / DOS build under Win95:** the DOS build already exists, and this platform
  exists to drive the NV1 through NVIDIA's Win95 driver stack (NVAPI.DLL, DirectDraw), which needs a
  real Win32 process.

## Direct3D backend (DirectX 5) and `/d3dprobe`

Goal: draw Descent through the **Diamond 2.30 driver's Direct3D HAL** (`nvdd32.dll`) on the NV1, **fullscreen**
(the NV1's own SDK games only ran windowed). The 2.30 README says the HAL works but shows cracks between polygons and
dropped pixels (the NV1 natively does quadratic forward texture mapping), and that there is **no HAL in 8 bpp modes**,
so the backend runs at 15/16 bpp. `nvdd32.dll` also reads an `nvd3d.ini`, with keys "Maximal perspective distortion"
and "Minimal perspective correction area,pixels" (strings in the DLL). Worth trying on Carc's machine if perspective
looks wrong.

### Design

| File | What |
|---|---|
| `src/dx.rs` | Hand-written no_std COM bindings: `IDirectDraw2`, `IDirectDrawSurface`, and DirectX 5 `IDirect3D2`, `IDirect3DDevice2`, `IDirect3DViewport2`, `IDirect3DTexture2`, `IDirect3DMaterial2`, plus `IDirect3D` (DX2/3, enumeration only). Full vtables in DX5 SDK order (unused slots are `usize` placeholders so the numbering can't drift). Structs `DDSURFACEDESC` (108 bytes), `DDPIXELFORMAT` (32), `D3DDEVICEDESC` (204, DX5), `D3DPRIMCAPS` (56), `D3DTLVERTEX` (32), `D3DVIEWPORT2` (44), `D3DMATERIAL` (80) and `DDBLTFX` (100), all checked with compile-time size asserts. IIDs, constants, and an HRESULT-to-name table (`Hr`). Layouts follow the DX5 SDK headers; Wine's LGPL headers were used only to cross-check them |
| `src/gfx_d3d.rs` | The backend. `TriangleSink::draw_triangles(tex: Option<TexId>, space, &[Vertex])` takes plain triangle lists. `Vertex = { x, y, z, w, u, v, rgba }`, in **screen space** (pixels, z 0..1, w = view depth for perspective) or **homogeneous clip space** (D3D convention: -w..w, 0 <= z <= w). Clipping is done in software (Sutherland-Hodgman: 6 planes in clip space or 4 edges in screen space, UV perspective-correct). The result is fan-triangulated into D3DTLVERTEX batches (at most 1024 vertices per call) and drawn with `DrawPrimitive(TRIANGLELIST, TLVERTEX, D3DDP_DONOTCLIP\|D3DDP_WAIT)`, so it doesn't depend on a 1996 HAL's guard band. A texture change starts a new batch. `rgba` modulates the texel (Descent lighting) |
| | Init: `SetCooperativeLevel(EXCLUSIVE\|FULLSCREEN\|ALLOWREBOOT)`. `SetDisplayMode` tries 640x480, 640x400, 320x240 and 320x200 at **16 bpp**, then the same modes at 32 bpp (modern Windows only). Primary flipping chain `PRIMARYSURFACE\|FLIP\|COMPLEX\|3DDEVICE` with 1 back buffer. If the device reports Z depths, a 16-bit Z buffer (video memory for a HAL, system memory for software) is attached to the back buffer. Then `CreateDevice` on the back buffer, the viewport and background material, and the render states: gouraud, perspective if capable, MODULATE (else COPY or DECAL), nearest filter, WRAP, dither, no culling, Z on if present |
| | Textures: a system-memory `DDSCAPS_TEXTURE` surface in the chosen format, filled through Lock. For a HAL there is also a `VIDEOMEMORY\|ALLOCONLOAD` copy filled with `IDirect3DTexture2::Load`, then `GetHandle`. The format comes from `EnumTextureFormats`, in this order of preference: 16-bit 1555 (for Descent's transparent texels), 565, 555, then any 16-bit RGB |
| | Frames: the target is cleared with a DirectDraw colour-fill `Blt`, because the DX5 RGB and Ramp rasterisers clear 16-bit targets to the wrong colour from the background material (green instead of dark blue). Z is cleared with `IDirect3DViewport2::Clear`. Each frame runs `BeginScene`/`EndScene` and `Flip(DDFLIP_WAIT)`, and lost surfaces are restored. `shutdown()` (also called on Drop) releases everything, calls `RestoreDisplayMode` and `SetCooperativeLevel(NORMAL)`, and resets the x87 control word |
| `src/d3dprobe.rs` | `ASCENT95.EXE /d3dprobe` (below) |

**`ddraw.dll` is not imported.** It is loaded with `LoadLibraryA` + `GetProcAddress("DirectDrawCreate"/"DirectDrawEnumerateA")`,
so the EXE still starts on a machine with no DirectX and the log says so. All Direct3D entry points are reached through
`QueryInterface`. `IDirectDraw2` exists from DirectX 2; **`IDirect3D2` and everything else used here needs DirectX 5**.
The new static imports are `CreateThread` and `GetVersion` (kernel32) and `ShowCursor`, `SetCursor`,
`SetForegroundWindow` and `SetFocus` (user32). All are on the allow-list, and `check-imports-real.py` finds every
import in the real OSR2 DLLs (`TOTAL MISSING 0`).

### `/d3dprobe`

```
ASCENT95.EXE /d3dprobe [/dev:hal|rgb|mmx|ramp] [/res:WxH] [/secs:N] [/noz] [/linear] [/bpp:32] [/hangtest]
```
1. Starts a **30 s watchdog thread**. If the run hasn't finished by then, the watchdog writes `RESULT.TXT` (ending
   `RESULT: FAIL (watchdog)`) and calls `ExitProcess(4)`; DirectDraw's process-detach cleanup then restores the display
   mode. `/hangtest` hangs in fullscreen on purpose to prove this.
2. Logs the Windows version, and the path and file version of `DDRAW.DLL`, `D3DIM.DLL`, `D3DHAL.DLL`, `D3DHALF.DLL`
   and `NVDD32.DLL`. Versions are read from the `VS_FIXEDFILEINFO` block and mapped to a DirectX release.
3. Calls `DirectDrawEnumerateA`, `DirectDrawCreate(NULL)` and `IDirectDraw2`. Logs the driver and HEL `DDCAPS` (DX5
   size 364, falling back to 316 for DX2/3), `GetAvailableVidMem`, the desktop mode, and every display mode (16-bit
   modes tagged 555 or 565).
4. Calls `IDirect3D2::EnumDevices` and dumps, per device: colour model, devcaps, render and Z depths, the triangle caps
   (misc, raster, Z compare, blend, alpha compare, shade, texture, filter, texture blend, address), and min/max texture
   size. On a pre-DX5 runtime it enumerates through `IDirect3D` instead, logs the same caps, says "install DirectX 5"
   and exits.
5. Picks the device in this order: NV/EDGE/NVIDIA-named HAL, any HAL, RGB, MMX, Ramp (`/dev:` overrides). Goes
   fullscreen at 640x480x16 (with the fallbacks above), and logs the chosen texture format and every
   `EnumTextureFormats` entry.
6. Renders for 5 s, every quad drawn as two triangles:
   - a perspective 64x64 checker floor in clip space, wrapping 2x4 times, with a red texel border on row and column 0 so
     wrap seams show;
   - a rotating, gouraud-lit brick wall that swings off-screen (tests the clipper);
   - a textured gouraud quad rotating in 2D;
   - an untextured gouraud quad;
   - a fronto-parallel checker at 1:1 texel scale.

   It flips every frame and logs fps, the frame-time range, triangles into and out of the clipper, draw calls and errors.
7. Reads the last back buffer (Lock, any 16/24/32-bit RGB masks, converted to 24-bit) into **`D3DSHOT.BMP`** and
   restores the desktop. Writes `RESULT.TXT`, ending `RESULT: n/6 checks passed` (ddraw, d3d2, device+mode, textures,
   render, screenshot), and exits 0 if all passed. Esc ends the run early. Every COM call's HRESULT is logged by name.

Failure paths:
- Backend init errors drop the backend, which restores the mode, before the log is written.
- A panic flushes the log, then calls `RestoreDisplayMode` and `SetCooperativeLevel(NORMAL)` through a saved pointer.
- The watchdog covers hangs.
- The log is flushed at several points, so a hard crash still leaves a partial `RESULT.TXT`.

### Results (2026-10-24)

Build tested: `out/ASCENT95.EXE` 126,464 bytes, SHA-256 `3e94bd319311423cc0603ef567546d9150d3a489278b5387fe1af4cef5b6872b`
(reproducible with `-Repro`), 28,681 instructions with 0 non-P5, 51 imports all on the allow-list and all present in
the real OSR2 DLLs; `/test` still passes 8/8 on Windows 11 and in the VM.

| Environment | DirectX | Device chosen | Mode | Texture format | fps (5 s) | Result |
|---|---|---|---|---|---|---|
| Windows 11 26200, NVIDIA (modern) | `DDRAW.DLL` 10.0.26100.8115, `D3DIM.DLL` 10.0.26100.4202 | **HAL** "Direct3D HAL" | 640x480x16 (565) | 1555, vidmem via Load | ~98-110 (vsync/DWM) | 6/6, [shot](shots/win11-hal-640x480x16.png) |
| same, `/bpp:32` | | HAL | 640x480x32 | 1555 | ~104 | 6/6 |
| same, `/dev:rgb` | | RGB Emulation | 640x480x16 | 565, sysmem | ~97 | 6/6, [shot](shots/win11-rgb-640x480x16.png) |
| same, `/dev:ramp` | | Ramp Emulation | 640x480x16 | none (only 8-bit palettized offered) | ~98 | 5/6 (no textures), [shot](shots/win11-ramp-640x480x16.png) |
| 86Box Win95 OSR2, S3 Trio64, P166, 16 MB, **stock** | DirectX **2a** (`DDRAW`/`D3DIM` 4.03.00.1096) | none | none | none | none | 1/2: `IDirect3D2` = `E_NOINTERFACE`; caps of Ramp + RGB dumped via `IDirect3D` |
| same, **`clean-osr2-dx5.img`** | DirectX **5** (4.05.00.0155) | **RGB Emulation** (the S3 has no D3D HAL) | 640x480x16 (565) | 565, sysmem | 4.4 (emulated) | 6/6, [shot](shots/win95-osr2-dx5-rgb-640x480x16.png) |
| same, `/hangtest` | DirectX 5 | RGB | 640x480x16 | 565 | none | watchdog fired at 30 s, log written, exit 4; Windows then shut down normally |

What the screenshots show: with the HAL and with both RGB rasterisers, the checker floor is perspective-correct, with no
kink or crack along the triangle diagonals, and the wrap seams fall where expected. Point-sampling details differ by
rasteriser because of texel-centre conventions. Under minification, the Win11 HAL skips the 1-texel red rows; the DX5
RGB rasteriser in the VM shows them. The DX5 RGB rasteriser also draws a short red stub at u = 1.0 on the 1:1 quad,
where its two triangles round the same edge differently. Ramp draws flat, untextured, single-colour polygons. It needs
8-bit palettized textures and material-based lighting, which the backend doesn't implement. Ramp is only a last resort;
Descent would want RGB or the HAL.

**Windows 11 notes.**
- Modern ddraw lists only 32-bit modes at first, so the very first run failed `SetDisplayMode(…x16)` with
  `DDERR_UNSUPPORTED`.
- Windows then registered the `DWM8And16BitMitigation` compatibility layer for the EXE's path on its own
  (`HKCU`/`HKLM\…\AppCompatFlags\Layers`). After that, 8- and 16-bit modes are listed (emulated by DWM), and every later
  run, including from a new path, got 640x480x16. Launching with `__COMPAT_LAYER=16BITCOLOR` has the same effect.
- The 32-bpp fallback, tested with `/bpp:32`, covers machines where no layer applies.
- The HAL there is the modern driver's DX7-level HAL: textures from 1x1 to 16384x16384, no pow2 or square limits, all
  blend modes, Z at 16/24/32.

**Win95 VM notes.**
- `DDCAPS`: the S3 driver reports `BLT COLORKEY BLTCOLORFILL`, no 3D, and 2216 KB of video memory. The HEL adds `3D`
  and Z blits at 16 and 32 bits.
- The mode list tags 16-bit modes as 555, but the 640x480x16 primary that gets created is **565**. Always read the
  surface's own pixel format.
- The DX2a runtime rejects `DDCAPS` at the DX5 size (364) with `DDERR_INVALIDPARAMS`; 316 works.
- The x87 control word was already 0x023F before `CreateDevice` (same precision and rounding as 0x027F). `CreateDevice`
  didn't change it, either on DX5 RGB or on Windows 11. The backend still resets it to 0x027F at shutdown.
- Twice, 86Box's automation socket closed during the post-run shutdown step (`closed after step 30000`). Both times
  another engineer's 86Box (`emu\bin-nv1`) started during the run. Outputs were intact in `run.img`. A rerun with no
  other 86Box went through.

**Caps highlights (DX5 software devices, both environments):**
- RGB: gouraud RGB, perspective, `POW2` textures, filters NEAREST/LINEAR/mip. Texture blend MODULATE/COPY only,
  address WRAP only. No alpha blending (`srcblend: -`); alpha only as stippled. Colour-key `TRANSPARENCY`, 16-bit Z,
  at most 2021 vertices per call, and no texture size limits reported (0x0).
- Ramp: mono gouraud, NEAREST only, one 8-bit palettized texture format.

None of this says anything about the NV1 HAL. Its caps are the main thing `/d3dprobe` will tell us from Carc's machine.

### DirectX runtime in the VM: `clean-osr2-dx5.img`

OSR2 ships **DirectX 2a**, which has `IDirectDraw2` but no `IDirect3D2`. `emu\make-win95-dx5.ps1` builds the DX5
golden image from Microsoft's **DirectX 5.0 end-user redistributable**. Its licence (`LICENSE.TXT` in the package)
allows redistribution.

- The package is `DX5ENG.EXE`, 5,804,600 bytes, from <https://archive.org/download/DX5ENG/DX5ENG.EXE>. The identical file
  is also in archive.org item `dx5eng_202002`.
  - SHA-256 `b6e119062bcd618a2135c41310f22c22184f56b44ca4df0788297779033461a1`
  - MD5 `b8a02eef392f110095b92d4c953d0f41`
  - SHA-1 `6e93780b1b5bef7f6949de0b5f2ab9ac31cc9b00`
  - Authenticode signature valid, "Microsoft Corporation" (VeriSign, 1997).
  - It is an IExpress (WEXTRACT) cabinet; `DXVER.INF` says DirectX 4.05.00.0155.
- DX5's `DXSETUP.EXE` has no unattended mode, so the script does what its INF sections do:
  1. Unpacks the package with 7-Zip on the host. Nothing from the package runs on the host.
  2. Copies a fresh `clean-osr2.img`, then writes the 25 files from `DIRECTX.INF`'s DirectDraw and Direct3D sections,
     plus `DDHELP.EXE` and `MTRR.VXD`, into `C:\WINDOWS\SYSTEM` offline.
  3. Boots once through `run-in-win95.ps1 -PreCmd`, which applies `D3D.INF`, `DDRAW.INF` and `DXVER.INF` with
     `RUNDLL SETUPX.DLL,InstallHinfSection DefaultInstall 128`. That sets the D3D driver keys, the DDraw COM and
     compatibility keys, MTRR, and `HKLM\Software\Microsoft\DirectX\Version`.
  4. Runs `/d3dprobe` as a smoke test, then shuts down.
  5. Empties `C:\ASCENT` and saves the disk read-only as `emu\vm\win95\clean-osr2-dx5.img`.

  DirectSound, DirectInput, DirectPlay and the package's display and sound drivers are not installed.
- To use it: `pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE -Args_ /d3dprobe -Golden emu\vm\win95\clean-osr2-dx5.img`.
- Two changes to the loop came with this:
  - It copies any `*.BMP` the program writes (`D3DSHOT.BMP`) to `vm\w95-test\out\`.
  - It presses Enter on Win95's "You must quit this program before you quit Windows" dialog, so the disk is shut down
    cleanly. The dialog appears because `ExitWindows` is called from the StartUp batch that is still running. Before
    this change, every run was powered off at that dialog.

### For Carc

1. Zip `out\ASCENT95.EXE` on its own.
2. Run `ASCENT95.EXE /d3dprobe` from a writable folder, with the desktop at 15/16 bpp or higher. The screen shows the
   test scene on a dark blue background for about 5 s, then returns to the desktop.
3. Send back `RESULT.TXT` and `D3DSHOT.BMP`.

If it picks the RGB device instead of the NV1 HAL, also try `/dev:hal`. If the HAL has trouble, try `/res:320x240`,
`/noz` and `/linear`. It **needs DirectX 5 or later**. If `RESULT.TXT` says "install DirectX 5", DX5 is the minimum to
install; the Diamond 2.30 package ships `DSETUP.DLL` from 1995, i.e. an older DirectX. In the worst case the program ends
itself after 30 s.

### Pitfall found: `trailing_zeros()` = `rep bsf`
LLVM lowers `u32::trailing_zeros()` to `rep bsf`, which the disassembler shows, and the P5 audit flags, as `TZCNT`. A
Pentium ignores the prefix and runs BSF, which only differs for an input of 0. The audit is still right to be strict, so
`gfx_d3d::mask_info` uses plain loops instead.

## Hardware setup (`/setup`, `ASCENT.CFG`)

Like Descent's SETUP program, `ASCENT95 /setup` (`SETUP.BAT`) is a plain Win95 window of standard
controls (`src/setup.rs`, CreateWindowEx, DEFAULT_GUI_FONT) where the player picks the Direct3D
device (enumerated without a mode switch; the NV1 HAL is marked when NVDD32.DLL is loaded), the
resolution (DirectDraw's 16-bit modes), the sound-effects device (DirectSound devices, waveOut,
none), the music device (MIDI mapper, each MIDI out, none), the sample rate, and the cockpit /
briefing / joystick / invert-pitch options. "Test sound" plays a Descent sound and a few seconds of
the briefing music through the chosen devices. The choices go to `ASCENT.CFG` next to the EXE, a
`key=value` CRLF text file (`src/config.rs`, host-tested by `tools/host-viewer/tests/win95_config.rs`).
`/play` and `/fly` read it as their defaults; command-line options still override it. Devices are
stored by GUID (DirectSound, Direct3D) or index (MIDI) plus name: a card that is gone is looked up by
name, else the default is used and RESULT.TXT says so. Running ASCENT95.EXE with no arguments
shows the setup window first when there is no ASCENT.CFG yet, then plays.
Automation: `/setup /auto:save|play|cancel [/secs:N] [/notest]`.

## Recording a video on a test machine (`/record`, `tools/record/`)

`ASCENT95 /play ... /fps /record:PORT[,MB]` records what the real machine shows: every
frame as it leaves the CPU (the back buffer as `unlock_back` releases it: menus, briefing,
game, exit sequence), every palette change and every block the mixer produces, each with
its time. The records go into a RAM ring of MB megabytes (default 32; the test machines'
disks are slow) and a thread streams the ring over TCP to the one receiver that connects
to PORT (`src/record.rs`). Full ring = the frame is dropped and counted; the timing is
kept either way. `/fps` draws just the frame counter in the top-right corner (the game
loop and the exit sequence), so the counter in the video is the machine's own.

On the LAN machine: `python -I tools/record/recsink.py HOST PORT out.rec` (retries until
the game listens), then `python -I tools/record/rec2mp4.py out.rec out.mp4 [--scale 4]
[--skip SECS] [--audio-delay MS]`: ffmpeg at a constant 60 fps, each frame held until the
next one's time, 8-bit frames through the recorded palette, the sound placed by its own
time stamps. RESULT.TXT gets `Recording: N frames (D dropped), ... frame copy X us average`
(the cost of reading the frame back out of video memory) and a `recording` check.
What the video cannot carry: the MIDI music, which the test machine's own synth plays.

## Tools (exact versions)

| Tool | Version | Source |
|---|---|---|
| Rust | `nightly-2026-10-24-x86_64-pc-windows-gnu` (rustc 1.101.0-nightly 48f4b0553 2026-10-23, cargo 15be64aa0 2026-10-20), components `rust-src` and `llvm-tools` | `rustup`, pinned in `rust-toolchain.toml` (same pin as `platform/dos`) |
| rust-lld | LLD 23.1.4 (rust-lang/llvm-project f738f3b0ed65) | ships with the toolchain |
| llvm-objdump | LLVM 23.1.4-rust-1.101.0-nightly | `llvm-tools` component |
| Anything downloaded | **none** | `tools/` isn't used by this platform |

The gnu host is used for the same reason as on DOS: the msvc host needs Visual Studio's `link.exe` for
build scripts. The Win95 target itself always links with rust-lld.

## Build

```powershell
pwsh -File platform/win95/build.ps1                     # build + P5 audit + PE/import check
pwsh -File platform/win95/build.ps1 -Run                # ... + run "ASCENT95.EXE /test" here, print RESULT.TXT
pwsh -File platform/win95/build.ps1 -Repro -NegativeControl   # ... + bit-identical rebuild, + audit self-test
```

`build.ps1` steps:
1. Installs the pinned toolchain if it's missing, then runs `cargo build --release` in `platform/win95`
   (target and build-std from `.cargo/config.toml`, linker flags from `build.rs`; the map file goes to
   `target/ascent95.map`).
2. Copies the result to `out/ASCENT95.EXE` and `data/TEST.TXT` to `out/`.
3. **Instruction audit**, as on DOS, with the disassembly written to `target/ascent95-release.dis`.
4. **`check-pe.ps1`** prints the PE header fields, data directories, sections and imports, and fails on:
   anything other than PE32/i386; `MajorSubsystemVersion` ≠ 4; OS version > 4; `Win32VersionValue` ≠ 0;
   SectionAlignment ≠ 0x1000; FileAlignment outside 0x200–0x1000; any TLS, Load-Config (SafeSEH, CFG or
   CET), Delay-Import, Bound-Import, Exception, Security or CLR directory; section names > 8 chars;
   no relocations with a base other than 0x400000; ordinal imports; and **any import not on
   `win95-exports.txt`** or on its deny list. Use `check-pe.ps1 -DumpExports X.DLL` to print a DLL's
   exports in allow-list format.
5. `-Run`: runs `ASCENT95.EXE /test` with a 60 s timeout, prints `RESULT.TXT`, and propagates the exit code.

`platform/win95` is a standalone workspace like `platform/dos`. Shared crates are used as
`ascent-formats = { path = "../../crates/ascent-formats", default-features = false }`. The same rules
apply: no std, and no `f64::sqrt` and the like (use x87 asm as `x87_sqrt`/`x87_sin` do, or `libm`).

## The hello-world (`src/`)

`ASCENT95.EXE` runs these checks and logs to `RESULT.TXT` next to the EXE (and to `OutputDebugStringA`).
With `/test` (or `-test`) it runs 90 frames, writes the log, exits 0 if every check passed (1 if not, 3 on
panic) and never shows a message box. Without it, it runs until Esc or close; Space toggles the blit path.

| # | Check | How |
|---|---|---|
| 1 | window | `RegisterClassA`, `AdjustWindowRect`, `CreateWindowExA`, `PeekMessageA` loop, `WM_PAINT` validation |
| 2 | DIB blit | 320×240 8-bit **bottom-up** DIB, 256-entry colour table, animated plasma; `SetDIBitsToDevice` 1:1 and `StretchDIBits` 2×. Checks the returned scanline count every frame |
| 3 | heap | `Vec` of 10,000 u32, a 1 MB `vec!`, and a 64-byte-aligned `Vec` (over-aligned path of the `HeapAlloc` allocator) |
| 4 | file | `CreateFileA` + `GetFileSize` + `ReadFile` of `TEST.TXT` (`RESULT.TXT` uses `WriteFile`) |
| 5 | timing | `QueryPerformanceFrequency/Counter` per frame (min/max frame time, FPS in the title) cross-checked with `GetTickCount` |
| 6 | x87 | `fsqrt`, `fsin` (inline asm), an f64 π series, and FPU control word = 0x027F |
| 7 | NVAPI | `LoadLibraryA("NVAPI.DLL")`, then `GetProcAddress` for `NvOpen`, `NvClose`, `NvGetHardwarePointers`, `NvConfigVersion`, `NvDeviceBaseGet` and `nvapi_QueryInterface`, printing the addresses. Nothing is called. Always passes ("tried") |
| 9 | shared crate | builds a synthetic `.256` palette, parses it with `ascent_formats::palette::Palette::parse`, and uses it as the DIB colour table |

NV1-era `NVAPI.DLL` exports (from `reference/vogons/x631/NV/nvapi.dll` via `llvm-objdump -p`, not
executed): `NvOpen NvClose NvWait NvNotifyMsg NvErrorMsg NvGetFlatDataSelector NvGetFlatCodeSelector
NvConfigVersion NvConfigGet NvConfigSet NvConfigUpdate NvGetHardwarePointers NvDeviceBaseGet
NvDeviceLimitGet NvDeviceSelectorGet NvSysOpen NvSysClose NvSysShowHideCursor` (ordinals 10–42). It
is a **flat-thunk DLL**: it imports only `ThunkConnect32`/`SMapLS_IP_EBP_8`/`SUnMapLS_IP_EBP_8` and
forwards to 16-bit `NVSYS.DLL`, so it can load only on Win9x. Its own headers say subsystem 4.0 and
OS version 1.0 (linker 2.55).

## What was verified (2026-10-24, on this Windows 11 Pro 26200 box)

- **Clean build** from empty `target/` and `out/`: `out/ASCENT95.EXE` is 49,152 bytes, SHA-256
  `e785fdd1e0a5b3c41b4d4d6d1994509a293ec58a09a062fb1cc7657756f17ecf`.
- **Reproducible:** `-Repro` rebuilds in a fresh target dir and gets the identical SHA-256 (`/Brepro`,
  no paths or timestamps embedded).
- **Audit:** 12,030 instructions, **0 non-P5 instructions**, 274 x87 instructions. **Negative control:**
  the same code with `-C target-cpu=pentiumpro` gets 313 instructions flagged (e.g. `cmove`).
- **PE header** (from `check-pe.ps1`): PE32 i386, Characteristics 0x0102, ImageBase 0x00400000,
  SectionAlignment 0x1000, FileAlignment 0x200, **OS version 4.0, subsystem version 4.0**, Subsystem 2 (GUI),
  Win32Version 0, DllCharacteristics 0, stack 1 MB/64 KB. Data directories: Import, Base Relocation, IAT
  and a 28-byte Debug directory (the `/Brepro` REPRO entry, which Win95 ignores). No TLS, Load Config,
  Exception, Bound or Delay imports. Sections `.text .rdata .data .reloc`.
- **Imports:** 21 kernel32 + 17 user32 + 6 gdi32, all ANSI, all on the allow-list (no warnings).
  **Checker negative test:** `C:\Windows\SysWOW64\winver.exe` fails on subsystem 10, the Load Config
  directory, `GetModuleHandleW` (deny list), `HeapSetInformation`, msvcrt imports, and so on.
- **Runs on Windows 11:** `ASCENT95.EXE /test` exits 0 with `RESULT: 8/8 checks passed` (window, 90/90
  blits with both GDI paths, heap, file, QPC 10 MHz vs GetTickCount agree, x87 CW 0x027F, palette via
  ascent-formats). Interactive mode runs about 3,000 fps and closes cleanly. On Win11,
  `NVAPI.DLL` resolves to the modern NVIDIA driver's `C:\WINDOWS\SYSTEM32\NVAPI.DLL` (WOW64), which
  exports only `nvapi_QueryInterface`, and the NV1 names return NULL as expected.

**Not verified:** anything on Windows 95/OSR2 (loader acceptance, the allow-list against real DLLs,
GDI speed on a P166, NVAPI.DLL loading under the real NV1 driver), and real hardware.

### Testing Win95 compatibility without a VM
There is no legitimate free way to run real Win95 code without Win95 media. Partial options:
- **Wine with Windows version set to "Windows 95"** (`winecfg`, or `WINEPREFIX` + `wine reg`) is free and
  redistributable, but it only changes what `GetVersion` reports. Wine still exports every NT API and
  uses its own loader, so it catches only gross breakage. On this box it would need WSL.
- **The static checks here** (P5 audit, PE header rules, import allow-list) are the main protection until
  the 86Box VM exists. Once it does, dump the real DLL exports with `check-pe.ps1 -DumpExports` and
  replace the curated sections of `win95-exports.txt`, then run `ASCENT95.EXE /test` in the VM and read
  `RESULT.TXT`.

## Win95 pitfalls and how they're handled

| Pitfall | Handling |
|---|---|
| Win95 refuses images with subsystem version > 4 ("requires a newer version of Windows"); modern link.exe can't write 4.0 | lld-link `/SUBSYSTEM:WINDOWS,4.0 /OSVERSION:4.0`; checked by `check-pe.ps1` |
| Unicode `W` APIs are stubs on 95 (fail with `ERROR_CALL_NOT_IMPLEMENTED`) | Only `A` APIs are declared in `win32.rs`; W APIs are absent from or denied in the allow-list |
| APIs added later (`GetTickCount64`, `InitializeCriticalSectionAndSpinCount`, `IsDebuggerPresent`, `TrackMouseEvent`, `GetFileAttributesExA`, `InterlockedCompareExchange`, `DirectDrawCreateEx`, ...) | No CRT or std pulls in imports behind our back; every import is checked; known later APIs are on a deny list with the reason |
| Thread stacks grow through **one guard page**: a frame > 4 KB that skips a page faults | LLVM calls `_alloca` for frames > 4 KB; `rt.rs` implements it (probes every page, as libgcc's `___chkstk`). Inline stack probes aren't honoured by LLVM on Windows targets (it emitted a call to a symbol named `inline-asm`) |
| x86 import-name decoration (`_CreateFileA@28`) | `raw-dylib` with `import_name_type = "undecorated"` |
| No CRT: entry, FPU, `_fltused`, `__main` | `/ENTRY:ascent_start`; `fninit` + `fldcw 0x027F` (53-bit, all exceptions masked) at entry; the MinGW triple needs no `_fltused`; the Rust main function **must not be named `main`**, or MinGW codegen inserts a call to `__main` |
| Static TLS / TLS callbacks unsupported in many 9x cases | `has-thread-local: false` in the target; checker fails on a TLS directory or `.tls` section |
| SafeSEH / CFG / CET / load config | `/SAFESEH:NO`, no CRT so no `_load_config_used`; checker fails on a Load Config directory |
| Section and file alignment | lld defaults 0x1000 / 0x200 (`/FILEALIGN:512` explicit); checked |
| Relocations / base | `/BASE:0x400000 /FIXED:NO /DYNAMICBASE:NO`: classic base, `.reloc` kept (Win95 ignores it for EXEs) |
| Long section names (DWARF `.debug_*`) in the section table | Release builds use `debug = false`; checker fails on names > 8 chars. Use `target/ascent95.map` to map crash addresses |
| DllCharacteristics bits Win95 never knew (NX, ASLR, TS-aware) | `/NXCOMPAT:NO /DYNAMICBASE:NO /TSAWARE:NO /LARGEADDRESSAWARE:NO`, giving DllCharacteristics 0 |
| IAT inside read-only `.rdata` (lld's default layout) | Believed fine: rust9x ships lld-linked binaries with default layout and tests them on Win95 RTM. **Verify in the VM first.** If the loader faults writing the IAT, try `/MERGE:.rdata=.data` |
| Win95 heap is slow and fragments; 8-byte alignment only | `HeapAlloc(GetProcessHeap())` allocator with an over-allocation path for align > 8. For the game, allocate a few big arenas up front and sub-allocate |
| Top-down DIBs (negative height) are iffy on early GDI | Bottom-up DIB (positive height), rows written in reverse |
| 8-bit DIB on an **8bpp desktop** gets mapped to the system palette (slow, wrong colours) | Fine on 15/16/24 bpp. For 8 bpp, realise a logical palette (`CreatePalette`/`SelectPalette`/`RealizePalette`) or use DirectDraw exclusive mode. Not done in the spike |
| QPC on Win95 is the 1.193182 MHz PIT; GetTickCount granularity is coarse | QPC result is checked (`BOOL` and freq > 0); the tolerance on the GetTickCount cross-check is 0.1 s + 5 % |
| `InterlockedIncrement/Decrement` return only the sign on Win95 | Not used; Rust atomics compile to `lock`-prefixed instructions (64-bit atomics use `cmpxchg8b`, which P5 has; a 486 doesn't) |
| Direct3D switches the FPU to 24-bit precision | Not observed with DX5 RGB on 95 or on Win11 (CW logged before/after `CreateDevice`); the NV1 HAL may differ. `gfx_d3d` resets 0x027F at shutdown; game code must not rely on 53-bit precision while a device exists. `DDSCL_FPUPRESERVE` is DirectX 6+ |
| Message boxes block automated runs | Panic handler logs, flushes `RESULT.TXT`, and shows `MessageBoxA` only outside `/test`; exit code 3 |
| `NVAPI.DLL` is a 16/32 flat thunk | Only loaded with `GetProcAddress` checks; on NT-family Windows a different, modern `nvapi.dll` is found |

## Import allow-list (`win95-exports.txt`): how far to trust it

- Modern Microsoft docs can't be used for this. Their "Minimum supported client" now says
  "Windows 2000 Professional" for nearly every classic API, because Win95 information was removed.
- **kernel32: high confidence.** Taken from Geoff Chappell's KERNEL32 export history: exports by name
  in 3.51 minus those marked NT-only, plus the "Windows" exports new in 4.0. Sources:
  [names351](https://www.geoffchappell.com/studies/windows/win32/kernel32/history/names351.htm) and
  [names40](https://www.geoffchappell.com/studies/windows/win32/kernel32/history/names40.htm). That is
  also the source for "`GetDiskFreeSpaceExA` begins in OSR2" and for the NT-only-in-4.0 deny entries.
  `?stub` marks (exported but not implemented on 95) are from memory of the MSDN Library: medium
  confidence.
- **user32, gdi32, winmm, advapi32, ddraw: medium confidence.** Hand-curated from the Win95-era Win32 API
  (MSDN Library "Requires Windows 95 or later"), long-standing ANSI functions only. Deny entries are
  APIs documented as Windows 98, NT4 SP3, 2000 or later. `?verify` marks the lowest-confidence entries,
  such as the OpenGL pixel-format calls.
- No entry has been checked against real Win95 OSR2 DLLs. That's the first job once the VM exists.
  `?stub` and `?verify` imports produce warnings; unknown and denied imports fail the build.

## Files

| Path | Purpose |
|---|---|
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml` | standalone workspace, pinned nightly, target + build-std |
| `i586-ascent-win95.json` | target spec: `cpu pentium`, LLVM `i586-pc-windows-gnu`, rust-lld `msvc-lld` flavour, panic abort, no TLS |
| `build.rs` | lld-link flags (subsystem/OS 4.0, entry, base, alignment, no SafeSEH/NX/ASLR/TS-aware, `/Brepro`, map) |
| `src/rt.rs` | entry, x87 init, `_alloca` stack probe, HeapAlloc global allocator, log, panic handler |
| `src/win32.rs` | raw-dylib Win32 declarations (ANSI only) |
| `src/main.rs` | the checks, window, DIB plasma, frame loop, `/test` mode; `/d3dprobe` dispatch |
| `src/dx.rs`, `src/gfx_d3d.rs`, `src/d3dprobe.rs` | DirectDraw/Direct3D DX5 COM bindings, the triangle-list backend, the probe |
| `src/config.rs`, `src/setup.rs` | `ASCENT.CFG` (parse, write, device lookup) and the `/setup` window |
| `shots/*.png` | `D3DSHOT.BMP` from each environment, converted to PNG |
| `build.ps1`, `check-pe.ps1`, `win95-exports.txt` | build + audit + PE/import checker + allow-list |
| `data/TEST.TXT`; `out/ASCENT95.EXE`, `out/TEST.TXT`, `out/RESULT.TXT`, `out/D3DSHOT.BMP` | test input; build output and the last run's log/screenshot |
