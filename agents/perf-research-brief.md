# Research brief: making a Descent-style software renderer fast on a 1996 Pentium

## What we're building

Ascent is a from-scratch re-implementation of **Descent 1** (Parallax, 1995) in Rust,
targeting real 1996-era PCs running **Windows 95/98**. On machines with no 3D accelerator it
draws with its own **software renderer**, the way Descent itself did. We need it to be
playable (20+ fps) on a **Pentium 133-166 MHz**.

## The test machine (measurements below come from it)

- Compaq Presario laptop, **Intel Pentium MMX ~160 MHz** (P55C: 16 KB L1 data cache,
  two-pipe U/V superscalar, MMX), 80 MB RAM, Windows 98 SE, DirectX 9.0b runtime.
- Graphics: **NeoMagic MagicGraph128XD, 2 MB, no 3D**. DirectDraw works; the frame buffer
  is reached over the laptop's bus and CPU writes to it are slow (measured below).
- Display mode used: **320x240, 16-bit (RGB565)**, DirectDraw exclusive fullscreen with a
  flipping chain (1 back buffer). 8-bit 320x200/320x240 modes also exist.

The other target is a **non-MMX Pentium 166 (P54C)**, so anything using MMX needs a
CPUID-checked fallback.

## Toolchain constraints

- Rust nightly, `no_std` + `alloc`, custom target `i586` (`target-cpu=pentium`), x87 FPU.
- **Banned instructions:** CMOV, FCMOV, FCOMI, SSE, and MMX outside CPUID-gated paths. A
  build audit rejects any of these anywhere in the binary.
- Inline assembly (`core::arch::asm!`) is allowed. Hand-written x86 inner loops are fine.
- `opt-level=3`, LTO, codegen-units=1.
- Rust's `f32 as i32` on x87 is very slow: it switches the FPU rounding mode twice and
  checks for saturation. We use the 1.5·2^52 magic-add trick instead.

## How a frame is produced now

1. **Visibility** (portal renderer, f32): from the camera's segment (cube-like room),
   recurse through open sides, clipping each wall polygon to the current portal frustum
   (Sutherland-Hodgman in view space). Each quad is clipped as its two fixed triangles.
   Objects (robots, powerups) are run through a polygon-model interpreter and clipped too.
   Output: a **list of convex screen-space polygons, back to front** (painter's order, no
   z-buffer), each vertex with x, y, 1/z, u, v and a light level 0..1.
2. **Rasterize** (`ascent-render/src/soft.rs`) into an **8-bit palette-indexed buffer** in
   system RAM:
   - edge walking down the two edge chains of each convex polygon (one divide per edge);
   - per span, u/z, v/z and 1/z interpolated linearly, with a **perspective divide every 8
     pixels** and affine stepping in between;
   - inner loop: u and v packed into one 32-bit register as 6.10 fixed point (v high
     16 bits, u low 16), one light level per 8-pixel run;
   - per pixel: `texel = tex[((uv>>20)&0xFC0)|((uv>>10)&0x3F)]`, then
     `out = fade_row[texel]`;
   - textures are 64x64 8-bit; the fade table is 34x256 (Descent's palette shading
     table); see-through faces skip texel 255.
3. **Copy** the 8-bit buffer into the 16-bit back buffer (VRAM) through a 256-entry u16
   palette lookup, two pixels per 32-bit store.
4. **HUD** drawn in software into the locked back buffer (cheap). Then Flip.
5. **Game simulation**: fixed 60 Hz ticks, so a slow machine runs several ticks per frame.

## Measured on the real machine (level 1, ~85,000 pixels drawn per frame; overdraw ~1.1x)

| stage | ms/frame |
|---|---|
| rasterize (step 2) | 34 |
| 8->16-bit copy into VRAM (step 3) | 17 (~9 MB/s to the frame buffer) |
| visibility + clipping + models (step 1) | 15 |
| simulation (~4.7 ticks x 3.2 ms) | 15 |
| HUD + flip | 1 |
| **total** | **~94 ms (10.5 fps)** |

For comparison, Microsoft's Direct3D MMX software rasterizer managed ~5 fps textured on the
same machine. Descent 1 itself, in DOS, was playable on a P90-P100 at 320x200 in 8-bit
mode, writing straight to VGA memory.

## What to research

We want concrete, era-appropriate techniques, with sources and expected gains:

1. **Texture-mapper inner loops on P5/P55C**: U/V pipe pairing, avoiding AGI stalls,
   unrolling, Abrash-style tricks (*Zen of Graphics Programming*, Quake's `d_draw.s`,
   Descent's `tmap_per.asm`), using the FPU divide in parallel with integer work. Also:
   is MMX actually useful for a lit, paletted texture mapper on a P55C, or only for the
   copy?
2. **Getting pixels to slow video memory**: the cheapest way to get a frame to a laptop
   chip on Win9x. Options we know of:
   - an 8-bit display mode with the palette set, so no conversion and half the bytes;
   - DirectDraw Blt from a system-memory surface (the driver reports CANBLTSYSMEM);
   - dirty-rectangle or span-based copying;
   - write combining, or the lack of it, on these chipsets.

   We'd like evidence from comparable Win9x laptop chipsets of that era.
3. **Visibility cost**: cheaper portal clipping (screen-space bounding rectangles instead
   of plane clipping, as Descent itself did), fixed point versus x87 floats on a P5, and
   caching per-segment vertex transforms.
4. **Perspective correction**: the best accuracy/speed trade-off on a P5. Options include
   a larger subdivision (16 pixels), per-polygon choice of affine versus perspective by
   depth range (Descent did this), and the Quake trick of overlapping the FDIV with the
   integer inner loop.
5. **Simulation at low frame rates**: patterns for running a fixed-tick game cheaply when
   the frame rate is low, such as variable timestep or decoupled object updates.
6. Anything esoteric we haven't thought of: span buffers/S-buffers (Quake's edge lists, so
   each pixel is written once), the cache behaviour of 64x64 textures on a 16 KB L1,
   tiling or swizzling textures for cache locality, and lower resolution with pixel
   doubling.

## Deliverable we'd like back

A ranked list of techniques. For each:
- what it is;
- the expected gain for each stage above;
- its risk and complexity;
- whether it needs MMX;
- a primary source: book chapter, released source file (id Software, Parallax, Abrash),
  or a period article.

Prefer techniques proven on 1995-1998 PC games.
