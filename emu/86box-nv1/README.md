# The NV1 device for 86Box

`ascent-nv1.patch` adds an emulated NVIDIA NV1 (SGS-Thomson STG-2000, the Diamond Edge 3D) to
[86Box](https://github.com/86Box/86Box). It is how every Ascent build is tested before it goes
to a real card.

The same thing as a ready-made tree is the public fork
[Toastee0/86Box-ascent](https://github.com/Toastee0/86Box-ascent), branch `ascent-nv1`. Clone
that and skip to "Building it" step 4 if you just want to use it; the patch is here so the
change can be read, and applied to a tree of your own.

It is not part of upstream 86Box and has not been submitted there. See "Why this is a patch"
below.

## What it is made of

Three pieces, from three places:

1. **86Box** at commit `3bcf537f7` (master, 2026-10-24).
2. **starfrost013's NV1 skeleton**, from the `nvidia` branch of
   [starfrost013/86Box](https://github.com/starfrost013/86Box) at commit `98ba78300`
   (2026-05-29): VGA, the PRM windows, two-function PCI, the EEPROM and the STG-1732/1764
   RAMDAC. Used unchanged as the starting point. It is not included here; step 2 below fetches
   it.
3. **This patch** (about 460 lines added, 130 removed), which wires the skeleton to Ascent's
   Rust NV1 core and fixes what the Edge 3D VBIOS, the DOS build and the Windows 95 drivers
   needed.

The chip itself (PMC, PFIFO, PTIMER, PGRAPH, PFB, PRAM, the USER channels and the drawing
classes) is not in the patch. It is `crates/nv1-model` in this repository, reached through the C
interface in `crates/nv1-capi` and linked into 86Box as a static library.

### What the patch changes

- A CMake option `NV1` (off by default) and an entry in the video card table, so a normal build
  of 86Box is unaffected.
- Every BAR0 access outside the skeleton's own registers is forwarded to the Rust core.
- BAR0 decodes as 32 MB on PCI function 1, and the board reports the SGS-Thomson vendor ID
  (`104A:0008` and `104A:0009`), which is what the Edge 3D VBIOS and drivers look for.
- The CRTC answers at both 3Bx and 3Dx, so the VBIOS picks colour mode.
- PTIMER counts real nanoseconds of emulated time.
- PDMA and the RAMDAC's user port, enough for the Windows 95 Diamond 2.30 drivers to load.
- An access trace for debugging: set the environment variable `NV1_TRACE` (and `NV1_TRACE_DAC`
  to keep RAMDAC accesses) and BAR0 reads and writes go to the 86Box log.

## Building it

Windows with MSYS2 UCRT64, which is the only host this has been built on. The Rust library is
built for `x86_64-pc-windows-gnu`, and the CMake glue links Windows system libraries by name.

```sh
# 1. 86Box at the commit the patch was made against
git clone https://github.com/86Box/86Box
cd 86Box
git checkout 3bcf537f7

# 2. starfrost's NV1 skeleton and RAMDAC
git remote add starfrost https://github.com/starfrost013/86Box
git fetch starfrost nvidia
git checkout 98ba78300 -- src/video/nv/nv1 \
    src/video/ramdac/vid_ramdac_stg1732.c \
    src/video/ramdac/vid_ramdac_stg1732.h \
    src/video/ramdac/vid_ramdac_stg1732_regs.h

# 3. this patch
git apply /path/to/ascent/emu/86box-nv1/ascent-nv1.patch
```

Or, in place of steps 1 to 3:
`git clone -b ascent-nv1 https://github.com/Toastee0/86Box-ascent 86Box`.

Then, from the Ascent checkout, `pwsh -File emu\build-86box-nv1.ps1` builds the Rust core and
86Box with `-D NV1=ON`, if the tree from the steps above is at `emu\86Box`. By hand:

```sh
# 4. the Rust core, then 86Box
cargo build --release -p nv1-capi --target x86_64-pc-windows-gnu     # in the Ascent checkout
cmake -S . -B build/nv1 --preset regular -D NV1=ON -D NV1_CORE_DIR=C:/path/to/ascent
cmake --build build/nv1
```

The patch does not apply to current 86Box master as it stands: `CMakeLists.txt` and
`src/video/vid_table.c` have moved on and need the two small hunks placed by hand.

## Running it

The device needs a video BIOS, which is not included and is not in 86Box's ROM set. Put a dump
of your own card's BIOS in the ROM path as `roms/video/nvidia/nv1/VIDBIOS.BIN` (the Edge 3D
2000 series BIOS, 32 KB) or
`roms/video/nvidia/nv1/Diamond_Edge_3D_3400_BIOS_M27C256.BIN`. Without one the card is not
offered. Then set `gfxcard = nv1` in the machine's `86box.cfg`.

`emu/README.md` and `emu/NV1-INTEGRATION.md` describe the test machines and the unattended
test loop built on top of this.

## What works and what does not

Works in the emulator: the VBIOS posts and detects 2 MB; VGA modes; Ascent's DOS renderer; the
Windows 95 Diamond 2.30 display drivers, including their Direct3D HAL.

Not emulated: the chip's audio engine (the model has no PAUDIO), the game port and the Sega
Saturn pad ports, and video capture.

Known to differ from the real card, from tests on a real Diamond Edge 3D: the emulator is about
twice as fast, and it does not reproduce how textures swim under the Direct3D HAL. Do not judge
speed or texture distortion by it.

## Why this is a patch and not a pull request

86Box asks that new hardware be self-contained within 86Box, be functionally complete, and come
with a ROM in its ROM repository. This device keeps the chip in a Rust library built from
another repository, has no audio, builds on one host, and sits on a skeleton that its author has
not yet merged upstream. Getting it upstream would mean agreeing a plan with starfrost and the
86Box maintainers first, and that has not happened yet.

## Licence

The patch modifies 86Box source files, so it is under 86Box's licence, the GNU General Public
License version 2 or later, and not under Ascent's own licences. The context and removed lines
in it are starfrost's and the 86Box authors' code. The Rust core it links (`crates/nv1-model`,
`crates/nv1-capi`) is MIT, which is compatible with that.

The patch was written with AI assistance (Anthropic's Claude), directed and tested by the
project's owner.
