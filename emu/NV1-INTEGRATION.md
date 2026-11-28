# Adding an NV1 (STG-2000 / Diamond Edge 3D) device to 86Box

Status (2026-10-24): **the device exists and POSTs.** starfrost's NV1 skeleton (VGA, PRM windows,
PCI, EEPROM, STG-1764 RAMDAC) lives in `src/video/nv/nv1/`, and everything else (PMC, PFIFO, PTIMER,
PGRAPH, PFB, PRAM, USER, PDFB) is forwarded to the Rust core `crates/nv1-model` through
`crates/nv1-capi` (staticlib, header `crates/nv1-capi/include/nv1_core.h`). Build with
`pwsh -File emu\build-86box-nv1.ps1` (own build dir `build/nv1`, output `emu\bin-nv1\86Box.exe`; the
stock `emu\bin` build is untouched). Test VM: `emu\vm\nv1\dos` (FreeDOS copy, `gfxcard = nv1`):
`pwsh -File emu\run-in-86box.ps1 platform\dos\out\ASCENT.EXE -Args_ /NV1DRAW -Vm emu\vm\nv1\dos -Emu emu\bin-nv1\86Box.exe -Port 7190`.
`emu\nv1-probe.ps1` boots it and runs raw automation commands (e.g. `memr`). Decisions and open
questions: `docs/nv1/emulator-notes.md`. The design notes below predate the implementation.

86Box tree: `emu/86Box`, branch `ascent-nv1`, based on upstream `86Box/86Box` master `3bcf537f7`
(2026-10-24). Everything below refers to that tree.

## 0. What already exists (read these before writing anything)

| Where | What | Use |
|---|---|---|
| upstream `src/video/nv/nv_rivatimer.c`, `src/include/86box/nv/vid_nv_rivatimer.h` | starfrost's host-clock timer for NV GPUs (the only NV code upstream has) | optional PTIMER clock source |
| remote `starfrost` → `starfrost013/86Box`, branch **`nvidia`** (2026-05-29) | **an NV1 skeleton by starfrost**: `src/video/nv/nv1/{nv1.h,nv1_core.c,nv1_io.c,nv1_config.c,nv1_regs.h,systems/nv1_{pfb,pmc,prm}.c}` + `ramdac/vid_ramdac_stg1732.c`. Log says "VGA works", PRM windows, PMC intr, EEPROM | **the best starting point**: two-function PCI, VGA through `svga_t`, BAR0, RAMDAC already done |
| remote `starfrost`, branch `nv3_reintegration` (2025-12) and remote `pcbox-nv` → `PCBox/86Box-nv` master (2025-04) | the full NV3 (RIVA 128) driver: PFIFO/PGRAPH/RAMHT/classes/render | reference for FIFO/object/notifier design. Different chip, so don't base the NV1 on it |
| `reference/ext/nvplayground/src/architecture/nvidia/nv1/nv1_ref.h` | NV1 register reference (NVIDIA headers) | register map |

Upstream merged the PCBox NV history but **dropped the NV3 sources**, so upstream master only has the
rivatimer. We based on upstream master for stability (current, CI-built) and kept the NV branches as
remotes: `git -C emu/86Box fetch starfrost nvidia`, `git show starfrost/nvidia:src/video/nv/nv1/nv1_core.c`.
Recommended first step for the device engineer: `git merge starfrost/nvidia` or cherry-pick its 10 NV1
files onto `ascent-nv1` (it's about 4,400 commits behind master; expect small API fixups).

## 1. Facts about the target (verified)

- **PCI IDs.** The NV1 is a **two-function** PCI device. Device ID = `(chip << 3) | function`, with chip 1 = NV1 (`nv1_ref.h`:
  `NV1_CONFIG_PCI_*_DEVICE_ID_CHIP_NV1`, `..._FUNC_VGA=0`, `..._FUNC_NV=1`; nvplayground `core/gpu/gpu.h`).
  - function 0, **VGA**: `0x0008`, class 03 00 00
  - function 1, **NV** (graphics/audio engine): `0x0009`, class 04 80 00 (multimedia, other)
  - vendor: **`0x104A` (SGS-Thomson) for STG-2000** boards, `0x10DE` for NVIDIA-branded NV1.
  - **Our VBIOS (`reference/stg2000/vidbios/VIDBIOS.BIN`) has a PCIR with `104A:0008`**, class 030000, 32 KB,
    "Edge 3D 2000 Series Vers. 1.00 … STG 2000 2MB DRAM 64 Bit DAC VGA BIOS Version 0.26b", 10/24/95.
  - ⚠ **`12D2:0018` in the original brief is wrong for this card.** It's the SGS/NVIDIA RIVA 128 (NV3)
    (`gpu.h`: `PCI_VENDOR_SGS_NV 0x12D2`, `PCI_DEVICE_NV3 0x0018`). Use **104A:0008 / 104A:0009**. The
    Win95 INFs accept both vendors: `NV1DISP.INF` matches `PCI\VEN_10DE&DEV_0008, PCI\VEN_104A&DEV_0008`, and
    `NV1MM.INF` matches `…DEV_0009` for both.
- **BAR0 = 32 MB, not 16 MB.** `nv1_ref.h` lays out `NV1_SPACE` as 0x0000000–0x1FFFFFF: PMC 0x0, PBUS
  0x1000, PFIFO 0x2000, PDMA 0x100000, PTIMER 0x101000, PAUDIO 0x300000, PGRAPH 0x400000, PRAM 0x602000,
  PEXTDEV 0x608000, PDAC 0x609000, PEEPROM 0x60A000, PROM 0x610000, PALT 0x618000, PRAMHT 0x640000,
  PRAMFC 0x648000, PRAMRO 0x650000, PRMIO 0x6D0000, PRMVGA 0x6E0000, PRAMIN 0x700000, USER 0x800000, and
  **PDFB (dumb framebuffer) 0x1000000**. `NV1_PCI_BAR0_SIZE 0xFFFFFF` in the same file only covers the
  register half. starfrost's skeleton decodes BAR0 at 32 MB alignment (`bar0_addr >> 25`) on **function 1**.
  Function 0 (VGA) has no memory BAR. It decodes legacy VGA I/O 3B0–3DF and A0000–BFFFF, plus the
  expansion ROM.
- **VBIOS**: 32 KB at C0000 (`rom_init(&rom, path, 0xC0000, 0x8000, 0x7FFF, 0, MEM_MAPPING_EXTERNAL)`).
  86Box loads ROMs from the rompath, so copy it to `emu/roms/video/nvidia/nv1/VIDBIOS.BIN`. Our clone of
  `86Box/roms` has **no** NV1 BIOS. starfrost expects `roms/video/nvidia/nv1/Diamond_Edge_3D_3400_BIOS_M27C256.BIN`,
  which is a different board; make the BIOS a device-config `bios` selection.
- **VRAM**: 2 MB on our card (1/2/4 MB selectable, `nv1_ref.h`).

## 2. Files to create / edit

The plug-in point is already on branch `ascent-nv1` (uncommitted, default OFF, so the default build is unchanged):

| File | Change (done) |
|---|---|
| `CMakeLists.txt` | `option(NV1 "NVIDIA NV1 / SGS-Thomson STG-2000 (Ascent)" OFF)` |
| `src/video/CMakeLists.txt` | `if(NV1) target_compile_definitions(vid PRIVATE USE_NV1); target_sources(vid PRIVATE nv/nv1/nv1_device.c) endif()` |
| `src/include/86box/video.h` | `#ifdef USE_NV1 extern const device_t nv1_device; #endif` |
| `src/video/vid_table.c` | `#ifdef USE_NV1 { .device = &nv1_device, .flags = VIDEO_FLAG_TYPE_NONE }, #endif` in the PCI block of `video_cards[]` |

To create (if not adopting starfrost's files wholesale):

```
src/video/nv/nv1/nv1_device.c   device_t, init/close/reset, PCI config space (both functions), mappings
src/video/nv/nv1/nv1_vga.c      svga_t glue: I/O 3C0-3DF, recalctimings, PRMVGA/PRMIO aliases
src/video/nv/nv1/nv1_shim.c     (Rust plan) C <-> Rust FFI: MMIO thunks, timer/irq/DMA callbacks
src/video/nv/nv1/nv1.h          private header (or include/86box/nv/vid_nv1.h)
src/video/ramdac/vid_ramdac_stg1732.c  STG-1732/1764 RAMDAC (starfrost has one)
```
Then enable it with `pwsh emu\build-86box.ps1 -SkipPacman -ExtraCmake "-D NV1=ON"` and put `gfxcard = nv1` in a VM cfg.

## 3. Registering a PCI video card in 86Box (the mechanics)

```c
const device_t nv1_device = {
    .name = "SGS-Thomson STG-2000 (NV1) [Diamond Edge 3D]", .internal_name = "nv1",
    .flags = DEVICE_PCI, .local = 0,
    .init = nv1_init, .close = nv1_close, .reset = nv1_reset,
    .available = nv1_available,              /* rom_present(path) */
    .speed_changed = nv1_speed_changed,      /* -> svga_recalctimings */
    .force_redraw = nv1_force_redraw,        /* svga.fullchange = svga.monitor->mon_changeframecount */
    .config = nv1_config,                    /* vram_size 1/2/4 MB, bios selection, vendor 104A/10DE */
};
```
In `nv1_init`:
1. `rom_init(&nv1->bios_rom, path, 0xC0000, 0x8000, 0x7fff, 0, MEM_MAPPING_EXTERNAL)`. Also expose it via
   the PCI expansion-ROM BAR (0x30) on function 0, as `vid_s3.c` does with `bios_rom.mapping`.
2. `svga_init(&nv1_device, &nv1->svga, nv1, vram_bytes, nv1_recalctimings, nv1_in, nv1_out, hwcursor_draw, NULL)`.
   This gives the standard VGA core (CRTC, sequencer, GC, attribute, A0000 window, text/planar
   rendering and the scanline timer). Then `video_inform(VIDEO_FLAG_TYPE_SPECIAL, &timing_nv1)`,
   `io_sethandler(0x03c0, 0x20, nv1_in, NULL, NULL, nv1_out, NULL, NULL, nv1)`.
3. `pci_add_card(PCI_ADD_VIDEO, nv1_pci_read, nv1_pci_write, nv1, &nv1->pci_slot)`. One call registers one
   slot; the read/write callbacks get `int func`, so **answer func 0 and func 1 and return 0xFF for func ≥ 2**, and
   set header type bit 7 (multi-function) in reg 0x0E. Signature (`include/86box/pci.h`):
   `uint8_t read(int func, int addr, int len, void *priv)`, `void write(int func, int addr, int len, uint8_t val, void *priv)`.
4. BAR0 MMIO: `mem_mapping_add(&nv1->mmio, 0, 0, rb, rw, rl, wb, ww, wl, NULL, MEM_MAPPING_EXTERNAL, nv1);`
   then `mem_mapping_disable`. In the PCI write handler, when BAR0 bytes or the command register (bit 1 MEM)
   change: `mem_mapping_set_addr(&nv1->mmio, bar0 & 0xFE000000, 0x2000000)` (32 MB) or `mem_mapping_disable`.
   The BAR's low size bits must read as 0 so the BIOS sizes it as 32 MB. Use a *separate*
   `mem_mapping_t` for PDFB (bar0 + 16 MB) that points straight at `svga.vram` (`mem_mapping_set_p`, or
   pass `svga.vram` as `exec`), so linear framebuffer writes are cheap.
5. Function 0 command bit 0 (I/O) gates the VGA `io_sethandler`; bit 1 gates the A0000 mapping
   (`svga.mapping`).

Reference implementations to copy patterns from: `src/video/vid_s3.c` (`s3_init`, `s3_pci_read/write`,
linear-aperture handling), `src/video/vid_s3_virge.c` (MMIO + IRQ + render thread), and starfrost's
`nv1_core.c` / `nv1_io.c` (the actual NV1 two-function config space).

## 4. Ticks, timers, vblank, IRQ, DMA

- **Display timing comes free from `svga_t`.** `svga_poll` runs per scanline on a `pc_timer_t` and
  calls `svga->vblank_start(svga)` at the start of vblank (`vid_svga.c` ~L1664), `svga->vsync_callback` at
  vsync, and `svga->line_callback` per line. Hook **`vblank_start`** to set `PGRAPH`/`PMC` vblank pending bits
  and raise the IRQ. `recalctimings_ex` (`nv1_recalctimings`) is where the NV1's own CRTC extension regs and
  PLL (`svga->clock`, from the STG17xx RAMDAC or PRAMDAC PLL) set the dot clock, so vblank rate follows mode.
- **Device timers**: `timer_add(&nv1->ptimer, cb, nv1, 0)`, then `timer_on_auto(&nv1->ptimer, period_us)`
  or `timer_set_delay_u64(&t, n * TIMER_USEC)` (`include/86box/timer.h`). These run on emulated
  time, so they're deterministic under the automation socket's `ff`/`step`. Use these for PTIMER alarms and
  FIFO/engine "busy" latency. `rivatimer` is host-clock based; prefer `pc_timer_t` for repeatable tests.
- **IRQ**: request INTA in config reg 0x3D (`PCI_INTA`); the BIOS writes the routed IRQ into 0x3C. Raise and lower with
  `pci_set_irq(nv1->pci_slot, PCI_INTA, &nv1->irq_state)` / `pci_clear_irq(...)` (macros in `pci.h`), driven
  by `PMC_INTR_0 & PMC_INTR_EN_0`.
- **Bus-master DMA** (PDMA, used for notifiers and push buffers by NVRM): read/write guest RAM with
  `dma_bm_read(addr, buf, len, transfer_size)` / `dma_bm_write(...)` (`include/86box/dma.h`), only when
  config command bit 2 (bus master) is set on function 1.
- **Rendering threads**: if PGRAPH gets expensive, follow `vid_s3_virge.c`/`vid_voodoo*`: FIFO on the
  CPU thread, worker thread with `thread_create_event`. Start single-threaded.

## 5. Presenting the framebuffer

Two options; start with (a).
- **(a) Stay inside `svga_t`** (what every 86Box SVGA does). VGA modes render through the stock code. For NV
  modes, set `svga->bpp`, `svga->hdisp`, `svga->dispend`, `svga->rowoffset`, `svga->memaddr_latch` in
  `nv1_recalctimings` and pick a renderer, e.g. `svga->render = svga_render_16bpp_highres` (5:6:5) or
  `svga_render_15bpp_highres`, `svga_render_8bpp_highres`, `svga_render_32bpp_highres`
  (`include/86box/vid_svga_render.h`). The scanline timer then blits through `svga_doblit` →
  `video_blit_memtoscreen_monitor`. Dirty tracking is `svga->changedvram[(addr & vram_mask) >> 12] = svga->monitor->mon_changeframecount` on
  every VRAM write; Rust-side writes must set it too (export a callback).
- **(b) Custom renderer.** Set `svga->render` to your own `void (*)(svga_t *)` that writes one line of
  0x00RRGGBB pixels into `svga->monitor->target_buffer->line[svga->displine + svga->y_add][x]`. Use this
  for NV1 quirks (overlay, packed 5:5:5 + alpha, the "video scaler") without leaving the svga timing
  machinery. A fully separate output (`svga->override = 1` plus your own timer calling
  `video_blit_memtoscreen_monitor`, as Voodoo 1/2 do) is only needed if the NV1 ever drives the monitor
  independently of its VGA CRTC, and it doesn't.

## 6. Rust core + thin C shim, linked into 86Box's CMake

Plan: `nv1-core` (Rust, `crate-type = ["staticlib"]`, `extern "C"` API, no globals beyond one boxed state)
+ `nv1_shim.c` (device_t, PCI, mem_mapping thunks → `nv1_core_mmio_{read,write}{8,16,32}(core, addr, …)`, and
callbacks the core calls: `raise_irq`, `dma_read/write`, `vram_dirty`, `log`).

- **Target triple: `x86_64-pc-windows-gnu`.** That's what MSYS2 UCRT64 gcc links. **Verified on this box:** a
  std-using Rust staticlib built with rustup `stable-x86_64-pc-windows-gnu` (cargo 1.98) linked into a
  `gcc -static` UCRT64 program and ran correctly. The exe imports only api-ms-win-crt / kernel32 / ntdll /
  userenv / ws2_32 / bcryptprimitives (no msvcrt.dll). `--print native-static-libs` lists
  `-lkernel32 -lntdll -luserenv -lws2_32 -ldbghelp`. Don't use the `-msvc` target (different C++/CRT ABI).
  Install with `rustup target add x86_64-pc-windows-gnu` on whatever toolchain you pin.
- **86Box already does this.** `LIBRASHADER_STATIC` (top-level `CMakeLists.txt` ~L215,
  `src/qt/CMakeLists.txt` ~L508) pulls **Corrosion** via `FetchContent` and does
  `corrosion_import_crate(... CRATE_TYPES staticlib)` + `target_link_libraries(ui PRIVATE librashader_capi)`
  (or a prebuilt `.a` + `ntdll userenv`). Mirror it:

```cmake
# src/video/CMakeLists.txt, inside if(NV1)
option(NV1_RUST "Use the Rust NV1 core" ON)
if(NV1_RUST)
    include(FetchContent)
    FetchContent_Declare(corrosion GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git
                         GIT_TAG c4786e7ae2d5ade784aca29448df362c874ed04e)   # same pin 86Box uses
    FetchContent_MakeAvailable(corrosion)
    corrosion_import_crate(MANIFEST_PATH ${NV1_CORE_DIR}/Cargo.toml CRATE_TYPES staticlib
                           PROFILE release)   # Rust_CARGO_TARGET=x86_64-pc-windows-gnu on MSYS2
    target_sources(vid PRIVATE nv/nv1/nv1_shim.c)
    target_compile_definitions(vid PRIVATE USE_NV1_RUST)
    # vid is an OBJECT library: link the crate into the final exe
    target_link_libraries(86Box nv1_core ntdll userenv ws2_32 dbghelp)
endif()
```
  `NV1_CORE_DIR` → e.g. `C:/projects/Descent_NV1/crates/nv1-core` (keep the core in the Ascent repo so
  it's unit-testable with plain `cargo test`, and so the DOS/Win test harnesses can share register
  definitions). Without Corrosion: `cargo build --release --target x86_64-pc-windows-gnu` in a custom
  command, then `target_link_libraries(86Box ${NV1_CORE_DIR}/target/x86_64-pc-windows-gnu/release/libnv1_core.a ...)`.
- Rules for the core: `panic = "abort"` (or `catch_unwind` at every FFI entry; a panic must never unwind into
  C), keep it single-threaded (86Box calls MMIO handlers on the CPU thread), keep
  hot paths (`mmio_read32`) free of locks/allocation, and make all time come from the shim (cycles from
  `pc_timer_t`), never `std::time`, so automation runs stay deterministic.

## 7. Windows 95 driver stack: what the emulated NV1 must support

Target OS is **Win95 OSR2**. Drivers: `reference/vogons/x631/NV/` (Edge 3D driver 2.30 / RM 0.40; DirectX 3 era).
`NV1DISP.INF` installs `nvdisp.drv` (display), `nvdd32.dll` (DirectDraw HAL), `nvrm.vxd` + `nv.vxd`
(resource manager), `nvrm.exe`, `nvapi.dll`, `nvsys.dll`, and **`nvinit.sys`** (CONFIG.SYS device driver, via
`UpdateCfgSys`), and puts `device=nvrm.386` in `[386Enh]`. `NV1MM.INF` installs audio, MIDI and joystick on function 1.
Strings in the binaries show what they check:

| Requirement | Evidence | Device must… |
|---|---|---|
| PCI IDs | INFs: `VEN_104A/10DE & DEV_0008` (display), `DEV_0009` (multimedia) | expose **both functions**; Win95 PnP will otherwise show "PCI Multimedia Device" unknown or miss the display. Without NV1MM, function 1 gets the wizard on every boot; the test VM's default checkpoint binds it to `nv1/NV1STUB.INF` (no files) instead (README, "NV1 VM checkpoints") |
| PCI BIOS finds it | NVINIT: "PCI BIOS Failure; Unable to find NVidia Multimedia Accelerator" | answer INT 1Ah B102h (find device) via correct config space; the board BIOS handles this if IDs/class are right |
| **IRQ assigned** | NVINIT: "Invalid or no PCI interrupt assigned to the NVidia Multimedia Accelerator … move the card to another bus-master compatible PCI slot"; RM.EXE: "Invalid PCI IRQ detected!!" | set Interrupt Pin = 1 (INTA) on **function 1** (and 0 if the real card does), accept the BIOS write to 0x3C, and actually route `pci_set_irq` |
| VBIOS version | RM.EXE: "DOS support software requires BIOS Version 0.14 or greater" | map our `VIDBIOS.BIN` (**0.26b**, OK) at C0000 and via ROM BAR. The version is parsed from the ROM image, so don't patch it |
| Chip revision | RM.EXE: "Software version does not match chip revision!!"; `nv1_ref.h` `PMC_BOOT_0` | return a real **`PMC_BOOT_0`** (starfrost uses 0x00010102 = NV1 rev B2) and PCI revision ID (B02/B03) consistent with it |
| Bus-master DMA | NVRM.VXD: `dma.c`, `dmastate.c`, `notify.c`, `_pciConfigMasterEnable`, `_pciBusMasterBug`, `grLoadDMA_`, `mthdSetCtxDma_` | honour command bit 2, implement PDMA/context DMA objects and notifier writes via `dma_bm_write` |
| **Vblank interrupts** | NVRM.VXD: `vblank.c`, `grVBlank_`, `grWaitVBlank_`, `_grVBlankList`, `_hpicIRQ`, `_osChainInterrupt` | raise the PGRAPH/PMC vblank interrupt every frame when enabled; the IRQ handler is chained, so a shared IRQ must work; clear on PMC_INTR ack |
| PTIMER / alarms | `mthdSetAlarmNotify…` | PTIMER counting in ns from emulated time, alarm IRQ |
| DOS-box detection | RM.EXE "cannot be run from within Windows" | n/a (RM.EXE is the DOS-mode support TSR; it needs XMS / HIMEM) |
| Audio/game port (fn 1) | `nvmm.drv`, `nvmmvxd.vxd`, `nvmpu401.vxd`, `nvjoy.vxd`, `nvsga*.vxd` (Sega Saturn pads), PAUDIO, PBUS `access` bits | at minimum don't crash: PAUDIO regs readable, no IRQ storm. For the game we only need graphics, so **leave NV1MM uninstalled** and use the SB16 |

Debug approach: enable `ENABLE_*_LOG`-style logging in the device, boot Win95 with the S3 first,
then switch `gfxcard = nv1`; Win95 finds new hardware and runs NV1DISP.INF from a floppy/ISO or the injected
`C:\NVDRV`. Note that `nvinit.sys` runs from CONFIG.SYS in real mode before Windows, so it's testable in the
**FreeDOS VM** too (`DEVICE=C:\NV\NVINIT.SYS`), which is a quick first milestone ("NVidia Multimedia Accelerator
using IRQ n").
