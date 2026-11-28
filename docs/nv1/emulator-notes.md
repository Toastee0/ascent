# NV1 emulator: decisions and open questions

The emulator is `crates/nv1-model` (no_std + alloc core), `crates/nv1-capi` (C ABI, staticlib) and
the 86Box device in `emu/86Box/src/video/nv/nv1/` (branch `ascent-nv1`). The spec is
`programming-model.md`. Wherever it is silent or contradictory, the code makes a choice and marks it
`// UNVERIFIED:`. This file lists those choices as questions to answer from real hardware or
driver RE. **Ranked by how much they matter for Ascent.**

## How to verify

Most of these can be settled in one hardware trip with a DOS test (`platform/dos`, the same program
the emulator runs) that writes known methods and reads back PDFB, plus a few register dumps.

## Open questions

| # | Area | Model's choice | Why it matters / how to check | Code |
|---|---|---|---|---|
| 1 | **TM coverage rule** | A texel fills the pixels whose centres fall inside its mapped cell (two triangles, top-left rule). Shared cell edges are gap- and overlap-free. | Decides whether emulator screenshots match the card. Draw small quads (4x4 texture, distinct texels, odd sub-pixel offsets) on hardware, read PDFB back, diff against the model. Candidates: splat per texel centre; forward-difference strips. | `texmap.rs` `cover_cell` (the only function to change) |
| 2 | **Beta polarity: resolved (W15).** NVTR's `out = (1-β)·I0 + β·I1` holds; which input is the texture depends on the patch wiring. The 2.30 D3D HAL wires I1 = texture (config 0x1B) and sends β = 0x7FFF for unlit textures, so β = 1 shows the texture. NVLIB's QTMQBETA wires I0 = texture, I1 = black pattern (config 0x1C), so there β = 1 is black, i.e. β = darkness. | For Ascent: use the HAL's wiring (β = brightness) or NVLIB's (β = darkness) consistently. Still worth one hardware screenshot. | `texmap.rs` `Shade`, `pgraph.rs` `tm_method` |
| 3 | Patch evaluation | Exact rational evaluation of the bilinear / biquadratic (Lagrange, nodes 0, ½, 1) patch at texel-cell corners, rounded to 1/256 px. | Hardware uses forward differences with finite precision, so edges may drift by a pixel on big quads. Compare quad edges on hardware. | `texmap.rs` `eval` |
| 4 | Primitive start | The quad latches when its first texel arrives (all points must have been written; betas may come before or after the points). | nvdd32 writes points, then betas, then texels, which works either way. | `pgraph.rs` `tm_method` |
| 5 | Direct method windows | Host writes to `0x410000-0x5FFFFF` execute on a private object using the window's class and PGRAPH_CTX_SWITCH. | Guide H.2 #7. Only bare-metal code would use it. | `lib.rs` `write32` |
| 6 | PMC_BOOT_0 | `0x01010202`: SGS, NV1, NV1D32 (DRAM board), rev B02. PCI revision 1 (B). | The DOS RM requires arch 1 and rev 1-3 (initMc_ +0x2EE). The Win95 RM (`NVRM.VXD`) and `RM.EXE` ("Software version does not match chip revision") may check more. Read the real register. | `lib.rs` `BOOT0_STG2000_REV_B` |
| 7 | Free count | Idle = 124 bytes (31 free CACHE1 slots × 4), drops 4 per queued method. FREE_LIE adds headroom as `(128 << n) - 4`. | NVTR guarantees 124; real cards might report 128 when idle. | `fifo.rs` `free_bytes` |
| 8 | Channel switch | When a write arrives for another channel and CACHE1 is empty (and CACHES.REASSIGN = 1), CACHE1 switches, saving/restoring the 8 subchannel contexts in RAMFC (32 B per channel). Otherwise the write is dropped as RUNOUT. | NVRM.VXD's channel switching (and PFIFO_DEVICE) needs RE before Win95 runs several channels. | `lib.rs` `user_write`, `switch_channel` |
| 9 | RAMIN location | Separate 1 MB store behind PRAMIN; RAMHT at RAMIN 0, RAMFC (4 KB) next, then RAMRO (same size as RAMHT). | On silicon RAMIN is carved from VRAM (NVRM sizes it from leftover screen memory, stateFb_ +0x1BF). Software that reads RAMIN through PDFB would differ. | `lib.rs` `ramin_offset` |
| 10 | PDFB memory probe | With PFB_BOOT_0 claiming more memory than fitted, accesses to the missing bank are lost (reads 0): address bit 3 on a 2 MB board, bits 2-3 on 1 MB. Both probes then find 2 MB: the Diamond VBIOS (writes 0x4E563142 to PDFB+0/4/8 with 4 MB set, checks +8; it then programs PFB_BOOT_0 = 0x10001201) and NVRM's 0x11/0x22/0x44 probe. An aliasing model failed the VBIOS probe. | Real bank interleave and the read value of a missing bank. | `lib.rs` `pdfb_offset` |
| 11 | Unknown USER reads | Every USER offset except `free` reads 0. | NVTR: "read only free". | `lib.rs` `user_read` |
| 12 | PGRAPH traps | Software methods (0x200-0x2FF, and `SetColorFormat` 0x300 on the drawing classes 8-0xE, 0x1D, 0x1E) raise INTR_0 bit 0 + INTR_1 bit 0 with TRAPPED_ADDR = class<<16 \| method (no subchannel in it); **the puller stops until INTR_1 bit 0 is acked**, the trapped method already consumed. Bad data INTR_1 bit 4. | Verified on Carc's NV1 (native14/15, 2026-11-03): the QTM's 0x300 trapped, GET sat past it, the FIFO filled; TRAPPED_ADDR read `0xc0304`/`0xe0300`/`0xd0300` for classes C/E/D. Not modelled: on the real chip the first method after a channel-switch ack (the rectangle's 0x304) trapped too, and the switched method is consumed rather than re-pulled. The format comes from the context bits (W1); the test rig's stand-in RM applies a trapped 0x300 to CACHE1_CTX as `mthdSetColorFormat_` does. | `lib.rs` `exec_method`, `pgraph_wait_trap` |
| 13 | PMC_ENABLE | Gates nothing. | Real bits reset units. | `lib.rs` |
| 14 | Render surface | Pitch and depth come from PFB_CONFIG_0 (pitch class bits 6:4, depth 9:8). Rendering may reach all of VRAM (NVDISP keeps a glyph/bitmap cache below the visible lines); scan-out uses HOR/VER_DISP_WIDTH and PFB_START (bytes). Always buffer 0; CANVAS_MIN/MAX ignored. | How PGRAPH picks the second buffer; canvas limits. | `lib.rs` `surface`, `display` |
| 15 | 8 bpp canvas | Stores the gray/index value (green channel for RGB sources). | Indexed mode for an 8 bpp Ascent build. | `raster.rs` `put` |
| 16 | Alpha | A = 0 skips the pixel, any other alpha is opaque (no partial blending). | A8 formats; Ascent only needs A1. | `raster.rs` `put` |
| 17 | IFC Size vs SizeIn | Pixels stream over SizeIn and are cropped to Size (no scaling). | Check NVTR's IFC page. | `pgraph.rs` `ifc_method` |
| 18 | Colour formats | Solid classes accept packed formats too; IFC accepts unpacked ones. | Spec says they must not. | `pgraph.rs` |
| 19 | Object state | Kept per subchannel (no context save/restore on rebinding). | NVTR says some classes lose volatile state between operations. | `pgraph.rs` `ObjState` |
| 20 | **VGA vs native scan-out** (86Box) | The display shows the NV framebuffer (PFB_CONFIG_0 pitch/depth, PFB_VER_DISP_WIDTH lines, PFB_START) once PRM IGNORE_0 and IGNORE_1 (0x6C1F20/24) both hold 0x33333333, which NVRM.LIB stateRMode_ writes when it leaves VGA emulation (`_rmEnableVga` writes 0x332/0x3330333 to go back). Timing is synthesised at ~60 Hz; the PFB porch/sync registers and the DAC PLL are ignored. | What really switches the CRTC source (likely the DAC/PFB programming in `stateFb_`/`dacLoadWidthDepth_`). Matters for any bare-metal path and for Win95 mode sets. | `nv1_core.c` `nv1_recalc_timings` |
| 21 | PCI revision ID | 0x02 (B02), the same encoding as PMC_BOOT_0 (`nv1_ref.h` REVISION_ID_B02 = 2). The guide quotes DS96 p.54 as 0 = A, 1 = B, 2 = C. | Conflict between the register map and the datasheet. Read the real card's config space. | starfrost `nv1_io.c` |
| 22 | Sub-dword BAR0 writes | 8/16-bit writes are read-modify-write of the dword. NVTR: 8/16-bit writes to USER close the channel (ILLEGAL_ACCESS). | Only matters for buggy software. | `nv1_io.c` |

## Windows 95 bring-up findings (Diamond 2.30: NVRM.VXD 0.40, NVDISP.DRV 2.21)

Result: **the Win95 OSR2 desktop renders through NVIDIA's own driver stack on the emulated NV1**
(`img/emu-w95-nvdisp.png`, 640x480x8). Findings, mostly from traces plus NVRM.LIB disassembly:

| # | Finding | Model |
|---|---|---|
| W1 | **Context bits 12:9 = colour format index + 5 × buffer.** SetColorFormat is RM software (`mthdSetColorFormat_`): it stores the index into `_grColorFormatTable` = {0 (R5G5B5), 1 (R8G8B8), 2 (R10G10B10), 0x10000 (Y8), 0x10001 (Y16)} (matched with the alpha/packed bits masked) as `idx << 9`, alpha at bit 13; `grValidateRender_` then **adds** `((buf-1)*5 & 0xF) << 9`. GDI at 8 bpp: 3 (Y8, buffer 0). The D3D HAL's paired objects (handles …00/…05): 0/5 (R5G5B5, buffers 0/1) and its QTMs 1/6 (X8R8G8B8 texels). | `Pgraph::format_from_ctx` (v % 5), `color_buffer` (v / 5); a direct 0x300 write overrides the format until the context changes |
| W2 | MONO_FORMAT is context bit 14 (0 = LE, 1 = CGA6). | `sync_format` |
| W3 | Mono (class 0x12) data rows are packed contiguously, 32 pixels per dword with no row padding. A new Point (and for IFC, Point) restarts the stream: NVDISP sends only Point between same-sized glyphs. | `mono_method`, `ifc_method` |
| W4 | NVDISP draws glyphs and bitmaps into off-screen VRAM and blits from there, so the canvas must not be clipped to the visible lines. | `surface` |
| W5 | NVDISP uses IMAGE_TO_MEMORY (0x14) with SetNotify as a sync point; the NOTIFY interrupt must fire with TRAPPED_ADDR/DATA = the completing method. DMA objects: PRAMIN instance at PGRAPH_DMA (0x400680), layout per `dmaAllocInstance_` (+0 offset\|0x10000, +4 limit, +8 PTEs, 0xFFFFFFFF end). | `dma_xlate`, `mem_image`, `Pgraph::complete`; 86Box `dma_bm_read/write` when bus mastering is on |
| W6 | CACHE_ERROR: NVRM's `fifoService_` takes the faulting subchannel from PULL1 bits 2:0. | `cache_error` |
| W7 | The PDAC user port (0x609000) is the VGA DAC: RS 0 write address, 1 data (8-bit components), 2 pixel mask, 3 read address. | 86Box `vid_ramdac_stg1732.c` |
| W8 | The VBIOS probes the CRTC at 3B4h with misc = colour and picks mono mode 7 if it doesn't answer, so the CRTC decodes at both 3Bx and 3Dx. (UNVERIFIED for silicon; required by this BIOS.) | 86Box `nv1_io.c` |
| W9 | Win95 stops and releases function 1 (104A:0009) when NV1MM isn't installed: command MEM off and BAR0 written 0. NVRM, bound to function 0, then loses BAR0 and the system hangs. The model keeps BAR0 decoded while either function enables memory, and keeps the last non-zero base. **UNVERIFIED**; on real machines install NV1MM.INF too. | 86Box `nv1_core.c`, `nv1_io.c` |
| W10 | **Display policy:** NVRM sets PRM IGNORE = 0x33333333 whenever it owns the chip, including while it *emulates VGA in software* (vga.drv fallback, boot screens). Our VGA is real hardware (86Box SVGA core), so keying native scan-out on IGNORE hides a working VGA screen. Native scan-out is still keyed on IGNORE (it's what NVDISP needs), with `NV1_FORCE_VGA=1` to override for debugging. Open: the real switch. | `nv1_recalc_timings` |
| W11 | vblank is PGRAPH_INTR_0 bit 8 but reported to PMC as the PFB unit (bit 24), acked by `fbService_`. NVRM's IRQ-line probe leaves PMC_INTR_0 SOFTWARE (bit 28) set; harmless. | `pmc_intr` |
| W13 | **Second buffer at VRAM/2 (UNVERIFIED).** The D3D HAL flips with PFB_START = 0 / 0x100000 (bytes) on the 2 MB board, and its buffer-1 objects draw there. | `surface` |
| W14 | **The 2.30 Direct3D HAL works**: `ASCENT95 /d3dprobe` on the DX5 image finds "Direct3D HAL" via NVDD32.DLL 4.03.00.0116, creates it at 640x480x16 with a flipping chain, and renders textured, lit triangles (3010 in, 3913 after clipping, 301 frames, 0 errors; `img/emu-w95-d3dhal-probe.png`). Open: everything has a green cast, most likely the beta blend's "other" colour or polarity (open question 2). | |
| W15 | **D3D colours.** The HAL streams RGB555 texels (two per dword, first in the low half, as expected) and per-vertex betas (0x7FFF everywhere for DECAL; luminance-like values for Gouraud corners). Its beta objects use patch config 0x1B. `grValidateBlend_` maps blend configs by the source class of each input, 0x0F (image-to-video = destination D) or 0x18 (pattern P): **0x19 I0 = D, 0x1A I1 = D, 0x1B I0 = P, 0x1C I1 = P**, the renderer on the other input, 0x18 both the same. With NVTR's formula, 0x1B gives β = 1 → texture. The live pattern registers during D3D read 0x00008000, which is near-black if read as X2R10G10B10 (the model's assumption, UNVERIFIED), giving correctly darkened, uncoloured lighting. Before this, the model blended toward an X8R8G8B8 reading of that value (green), which was the "green cast". The probe's red tile seams are intentional (its checker has a red border texel). | `Shade::BetaBlend { other, texture_is_i1 }`; destination input reads the framebuffer pixel |
| W16 | **PGRAPH channel switch.** A method from another channel than PGRAPH_CTX_SWITCH's (bits 22:16) raises INTR_0 CONTEXT_SWITCH (bit 4) with CTX_SWITCH = new channel and TRAPPED_ADDR/DATA = the method; the puller waits until the RM clears bit 4 (`grService_` → `grLoadChannelContext_`). GDI runs on channel 0, the D3D HAL on channel 1. | `run_puller`, `pgraph_wait_ctxsw` |
| W17 | **Descent walls full-bright with `/fly`: the real HAL behaviour, not a model bug.** The NV1 HAL reports no texture-blend caps, so `/fly` uses DECAL; nvdd32 still lights DECAL textures from the vertex colours *unless* `COLORKEYENABLE` is on. With colour keying it loads a BETA object (SetBeta 0), a pattern object (both colours 0x8000) and the chroma colour, then draws every wall with the **plain QTM** object (context 0x014E80B0: patch 0x10 + colour-key flag bit 5 + user clip bit 7), sending no betas. NV1 can't colour-key and beta-blend in one patch (NVLIB: "cut-out *or* beta, never both"), so the driver drops lighting. With `/nokey` it switches to QTMB (config 0x1B) with per-vertex betas (e.g. 0x03FF..0x7FFF) and the corridor is Gouraud-dark (`img/emu-fly-robot-nokey-lit.png`). **Real hardware should show the same: full-bright walls whenever COLORKEYENABLE is set.** Ascent should enable it only around see-through faces. Uncertainty: the model's colour-key patch path has no ROP/key effect beyond A=0 texels; the beta-path brightness depends on the 10-bit pattern assumption below. | |
| W18 | Pattern colours written through a pattern object are converted from the object's colour format (context bits 12:9 + alpha bit 13) into PGRAPH's internal X2R10G10B10. The HAL's 0x8000 is A1R5G5B5 opaque black; reading it raw as 10:10:10 left a faint green (G = 32/1023) in the darkest areas. | `Pgraph::state_method` |
| W19 | **Colour keying on textures (the PLAYDOOR black frame).** `ASCENT95 /play`'s PLAYDOOR.BMP (0.4 s after the first door starts opening, ship 4.7 units from the door) was black on the NV1: the door's frame-2 clip texture has its sliding gap as transparent texels and the gap fills the whole view; the HAL drew the keyed-out texels black instead of leaving the room beyond (the same thing gave every keyed sprite a black box, e.g. the powerup in PLAYTHRU.BMP). Model bug, not HAL behaviour: the HAL's keyed QTM patch (W17) loads the chroma colour and every HAL texture object carries context bit 5 (0x014E80B0 keyed, 0x015E80BB lit) - nv1_ref.h names that bit `CTX_SWITCH_CHROMA_KEY`, not a beta-maximum input - but the model ignored `PGRAPH_CHROMA`. Now: with bit 5 set and `PGRAPH_CHROMA` alpha (bit 30) set, texels whose RGB equals the key (A1R10G10B10, compared at 5 bits) get A = 0; the chroma object's SetColor is converted from its context's colour format like the pattern colours. The host (modern D3D, 1-bit alpha) renders the same frame as the room beyond seen through the gap, so Ascent's keying is right. UNVERIFIED: the RM's register layout for the key it loads, the compare precision, whether the key also applies to the image classes. | `chroma_key`, `Pgraph::state_method`; test `chroma_keyed_texels_leave_the_framebuffer` |
| W12 | Every boot needs a known disk state. `emum
v1\w95\w95-ready.img` = driver installed + PnP finished + clean shutdown; `nv1-vm.ps1 start -Restore` copies it first. AutoScan=0 in MSDOS.SYS. | `emu/nv1-vm.ps1` |

## 86Box device notes

- The 86Box device is starfrost's NV1 skeleton (`nvidia` branch of starfrost013/86Box: VGA through
  `svga_t`, two PCI functions, PRM real-mode windows at B1E00 that the VBIOS uses during POST,
  EEPROM, STG-1764 RAMDAC) with everything else forwarded to the Rust core.
- Bug fixed in the skeleton: it called `mem_mapping_add(&svga.mapping, ...)` a second time after
  `svga_init()`. 86Box's mapping list then drops every mapping registered after `svga.mapping`, so
  BAR0 read 0xFFFFFFFF. It now swaps the handlers with `mem_mapping_set_handler`.
- PCI: function 0 = `104A:0008` VGA (no BARs, VBIOS via C0000/ROM BAR), function 1 = `104A:0009`
  multimedia with the 32 MB BAR0 and INTA, per programming-model §E.1. The P/I-P55T2P4 BIOS
  places BAR0 at 0xE4000000 and routes IRQ 11.
- PTIMER counts emulated nanoseconds from 86Box's `tsc`; vblank comes from the SVGA timer.
- Screenshots taken in fast-forward can show text rows half-updated mid-scroll; the stock S3 VM
  does the same, so it is not an NV1 problem.

## Cross-check: NV1Quake `nvsoft` (MissImprobable, Oct 2026)

`reference/ext/NV1Quake/NV1Quake/nvsoft/nvsoft.c` is a software NV1 at the **NVLIB API level**
(its entry points take NVLIB arguments, not register writes). It's GPL; we only read it. Its
`CHANGELOG.md` is the author's design record. nv1Quake 0.12 has since run on real NV1 hardware
(Carc's stream), so the renderer's *assumptions* have some hardware backing, but nvsoft's own
rasteriser is still an emulation.

| Topic | nvsoft | Our model | Verdict |
|---|---|---|---|
| CP layout | 9 points, `p0 p3 p6` top row, `p1/p7` left/right edge midpoints, `p2 p5 p8` bottom row (index = column·3 + row) | same | agree |
| Interpolation | Interpolating quadratic through t = 0, ½, 1 per edge, walked with 2nd-order forward differences in 16.16 | Same surface, evaluated exactly per cell corner at 1/256 px | agree on the surface; nvsoft's FD walk is closer to what the chip likely does (open question 3) |
| Strip order | HEIGHT (bits 3:0) = strip count, strips run down the left/right edges; WIDTH (bits 7:4) = texels per strip along the top/bottom edges | same | agree |
| Texel packing | Two 16-bit texels per dword | same, first texel in bits 15:0 | agree |
| Transparency | ARGB1555 bit 15 clear = texel not drawn ("how the chip does it") | A = 0 leaves the pixel | agree |
| **Beta polarity** | Texel × β (β = max → full texture, 0 → black); betas given at the 4 corners only (NVLIB API), interpolated bilinearly per strip/texel | `(1-β)·texel + β·pattern` per NVTR (β = 0 → full texture), all 4/9 per-point betas, patch interpolation | **disagree.** nvsoft follows NVLIBPRG's reading (32767 = "only the new image visible"). Still the top hardware question (open question 2). If nv1Quake's lighting looked right on Carc's card, NVLIBPRG's polarity is the real one: check the VOD. |
| **Coverage rule** | Every pixel the texel quad *touches* (bounding box rounded outward, then edge test), so neighbours overlap by up to a pixel and the later texel wins. The author calls this the software equivalent of gap filling. | Pixel centres strictly inside the cell (top-left rule); no gaps because all cells share one exactly evaluated corner grid | **disagree.** nvsoft's pinholes come from per-strip FD rounding; ours can't have them. Real silicon with `NO_GAP_FILLING` (0x8888 edges, what NVLIB and nvdd32 use) probably still covers its own interior, but over-coverage would show as thicker texels at edges. Hardware capture decides (open question 1). |
| "Texture swim" | Texture is linear in patch parameters, so large perspective patches swim and bow; the author treats this as authentic NV1 behaviour and subdivides (`nv1_worldsubdiv`, `nv1_zslab` 4:1 depth ratio) | Same parametrisation, so the model swims identically | agree. Relevant to Ascent's tiling plan (guide §B.5): subdivide large or steep faces. |
| Gap filling | Not modelled as an edge-field feature; outward rounding stands in for it | Edge fields (bits 31:16) are range-checked and otherwise ignored | open: implement real gap filling only if neighbouring quads with different subdivisions show cracks on hardware |

## What NVRM.LIB showed (DOSDEMO bring-up)

- **CACHE0** (`fifoResend_`): the RM executes single methods itself by writing CACHE0 PULL1 = 0x100,
  GET = 0, PUT = 4, PUSH1 = chid, CTX, DATA (0x3104), METHOD (0x3100), then PULL0 = 1, and polls
  CACHE0_STATUS bit 4 (empty). The model executes it on the subchannel slot in METHOD bits 15:13.
- **Interrupt routing** (`mcService_` / main ISR): PMC bit 4 PDMA → `dmaService_`, 0 PAUDIO, 20
  PTIMER, **24 PFB → `fbService_`, which handles vblank and acks it by writing 0x100 to
  PGRAPH_INTR_0**, 12 PGRAPH → `grService_`, 8 PFIFO → `fifoService_`, 16 PRM → `rmodeService_`.
  The vblank lives in PGRAPH_INTR_0 bit 8 but must be reported as PMC bit 24, not 12.
- **`grService_`**: it reads the class from PGRAPH_MISC bits 16:12, the object from CTX_SWITCH
  (chid 22:16, ctx 15:0, via `grContextToObject_`), and the method from TRAPPED_ADDR & 0x1FFF.
  INTR_0 bit 0 means "look at INTR_1": INTR_1 bit 0 = software method (`classSoftwareMethod_` for
  0x200/0x204/0x300/0x304 of the patch-related classes, else error notify), bit 8 = notify instance.
  INTR_0 bit 4 context switch, 16 exception/error (EXCEPTIONS 0x400650 reset), 28 NOTIFY, 12, 20, 24
  are also handled. Hardware classes per the RM switch: 1-6 state objects, 8-0xE solid/TM, 0x10 blit,
  0x11-0x14 images, 0x1D/0x1E beta TM.
- **PGRAPH_MISC** writes use per-field enables: bit 24 → FIFO (bit 0), 25 → DMA (4),
  26 → FLOWTHRU (8), 27 → CLASS (16:12).
- PTIMER must count real emulated ns: the RM's `tmrGetCurrentTime_` reads TIME_1/TIME_0 around
  every service.

## Real NVIDIA software on the emulator (M4 status, 2026-10-24)

| Software | Result in `emu/vm/nv1/dos` |
|---|---|
| Diamond Edge 3D 2000 VBIOS 0.26b | POSTs, text mode works, detects 2 MB itself (PFB_BOOT_0 = 0x10001201). The BIOS data area reports video mode 7 after POST, though the screen shows colour text: worth a look. |
| `x631/NV/NVINIT.SYS` 1.28 (CONFIG.SYS) | "NVidia Multimedia Accelerator using IRQ 11": PCI scan, IRQ and EEPROM checks pass. Left installed in the VM's FDCONFIG.SYS. |
| SDK `SAMPLES/DOSDEMO/DOSDEMO.EXE` (NVRM.LIB + NVLIB, run with DOS/32A instead of DOS4GW) | **Runs.** NVIDIA's DOS RM brings the chip up, switches to native 640x400 and NVLIB draws its rectangle and line/particle phases (`img/emu-dosdemo-lines.png`): 14 M methods, 957 K binds, 7.8 K RAMHT misses serviced by the RM, 1 PGRAPH trap in 40 s. It first stalled in `fifoResend_` on CACHE0, then looped in `grService_` (vblank reported as PGRAPH; a trapped blit never acknowledged). The fixes are below. |

### Plan for NVIDIA's Win95 stack (NVINIT.SYS, NVRM.VXD, NVDISP.DRV)

Use DOSDEMO as the fast loop first: it runs the same RM code (`NVRM.LIB`, which has symbols) in
seconds, without Windows. Then:

1. **Access log**: a core-side trace of every BAR0 access after POST (the shim currently logs only
   the first 4000, which the VBIOS uses up), with unknown-register reads flagged.
2. **PDMA and context DMA objects**: DMA instances in RAMIN, notifier writes (16 bytes, status at
   +15) through `dma_bm_write` when bus mastering is on, and the PGRAPH NOTIFY → RM handshake.
   Today NOTIFY only raises an interrupt.
3. **The RM's interrupt paths**: PFIFO CACHE_ERROR (lazy RAMHT fill, software methods), PGRAPH
   software-method traps (TRAPPED_ADDR layout), vblank via PGRAPH/PRM, PTIMER alarm. Check each
   against `fifoService_`/`grService_` in NVRM.LIB.
4. **Context switching**: several channels (the display driver's own plus the app's),
   PGRAPH_CTX_SWITCH/CTX_CONTROL loads (`grLoadChannelContext_`), RAMFC layout.
5. **The classes GDI needs**: blit (0x10), mono bitmap (0x12, text), lines, triangles, pattern and
   ROP3 via PATCH_CONFIG, plus the canvas/clip registers `grLoadPatch_` writes.
6. **Display programming**: replace the IGNORE-register heuristic with what `stateFb_` and
   `dacLoadWidthDepth_` actually program (PFB timing, STG-1764 PLL and depth). NVDISP.DRV mode sets
   depend on it.
7. **Win95 VM**: a copy of `clean-osr2.img` in `emu/vm/nv1/w95/` with `gfxcard = nv1`, the x631
   driver files injected to `C:\NVDRV`, NV1DISP.INF installed for 104A:0008. Leave NV1MM
   (function 1 audio) uninstalled.

Blockers: (2)-(4) are behaviour the RM depends on that no spec documents, so they need RE of
`NVRM.LIB`/`NVRM.VXD` before the drivers will get past initialisation.

## Real NV1 vs the emulator through the D3D HAL (Carc, tests 06/07, 2026-10-31)

- **Texture swim:** NVIDIA's 2.30 D3D HAL reports `D3DPTEXTURECAPS_PERSPECTIVE` and accepts
  `TEXTUREPERSPECTIVE=1`, but on the real chip textured triangles swim (walls, worst in long
  hallways; the `/d3dprobe` checker floor kinks). The emulator renders the same triangles
  perspective-correct, so it hid the problem. Do not trust the emulator on texture distortion
  through the HAL. Ascent's `/subdiv:PX` (fly.rs `push_split`) cures it on the real card; 2 px
  cost about a third of the frame rate there (68 -> 103 ms/frame on level 1).
- **Speed:** the real NV1 + P166 ran level 1 at 68-95 ms/frame where the emulator runs 30 ms. CPU
  work accounts for ~30 ms; the rest is the device drawing. Emulator frame rates are not a
  prediction of real ones.
- Same on both: 0 draw errors, colour-keyed holes work, 640x480 is the smallest mode the HAL takes.
