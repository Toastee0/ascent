# NV1 / STG-2000 programming model (for Ascent)

Target: Diamond Edge 3D 2000 (STG-2000, 2 MB DRAM, STG1764 DAC), P166.
**Primary route (changed): a Win32 app on Windows 95 OSR2 using NVIDIA's resource manager (RM), fullscreen via DirectDraw (§A).**
Bare-metal register details (§0-§3) now matter only for the 86Box NV1 model and a DOS fallback.

Every claim is tagged. Things nobody has run on hardware are flagged.

## Evidence tags

| Tag | Meaning |
|---|---|
| **[SDK]** | NVIDIA NV1 SDK 1.50: headers, NVLIB source, samples, PDFs. Authoritative for the API. The PDFs describe intended behaviour, not tested silicon. |
| **[DRV]** | Static analysis of driver/RM binaries (`NVRM.LIB` disassembly, `NVRM.VXD`, `nvdd32.dll`, `NVVIDMOD.DLL`, …). It shows what NVIDIA's own code does. |
| **[NVP]** | Run by NVPlay on a real NV1. |
| **[DS]** | ST datasheet. |
| **[REF]** | Name or position from `nv1_ref.h`, a register map with no prose. |
| **[BIOS]** | `VIDBIOS.BIN` byte offset. |
| **[INF]** | My inference. |
| **[GUESS]** | Speculation. Verify before relying on it. |

## Source abbreviations

Paths are relative to `reference/`. `pdf N` is the **PDF page index**, not the printed page number. Printed = index − 8 (NVTR, TECHOVER), − 6 (NVLIBPRG, PROGGUID), − 4 (OVERVIEW, USERGUID).

| Abbrev | Path |
|---|---|
| `sdk/` | `vogons/sdk/NV/SDK/` (SDK 1.50 CD). `NVLIB/` = `sdk/SRC/NVLIB/`. |
| `NVTR` | `sdk/DOCS/NVTR.PDF`: Technical Reference Rev B, 22 Jan 1996 |
| `PROGGUID`, `NVLIBPRG`, `TECHOVER`, `OVERVIEW`, `USERGUID`, `RELEASE`, `UMAOV` | `sdk/DOCS/*.PDF` (§I) |
| `cd402/` | `vogons/cd402/`: Edge 3D v1.0 driver CD (Oct 1995) |
| `x631/` | `vogons/x631/`: Diamond Edge 3D Win95 drivers v2.30, which add a D3D HAL |
| `x190x/` | `vogons/x190_extracted/`: Diamond FCS 2.00 drivers, carved from the SFX `.exe` (solid RAR at file offset 47104). The x190 and f1332 `.exe` files are byte-identical. |
| `NVRM.LIB` | `sdk/LIB/NVRM.LIB`: the **DOS resource manager** as a Watcom OMF library with symbols. Offsets are `function+off` from my disassembly (`scratchpad/nvrm_dis.txt`, not in the repo). |
| `DS95`/`DSc`/`DS96`, `REF`, `CORE`, `GPUH`, `GIO`, `HAL`, `BIOS` | As before: ST datasheets, `ext/nvplayground/.../nv1_ref.h`, NVPlay sources, `stg2000/vidbios/VIDBIOS.BIN` |

---

## A. Win95 integration (primary route)

### A.1 Stack [SDK, DRV]

| Layer | File | Role |
|---|---|---|
| App | `NVAPI.DLL` (32-bit) | `NvOpen`, `NvClose`, config calls. Each one thunks into `NVSYS.DLL!NVSYSDISPATCH` with a function code: Open 1, Close 2, ConfigGet/Set/Update `0xC9`-`0xCB`, GetHardwarePointers `0x12C` [DRV]. |
| | `NVSYS.DLL` (16-bit) | Bridge to the VxD |
| Kernel | `NVRM.VXD` | Resource manager: channels, RAMHT, patch validation, software methods, interrupts |
| GDI | `NVDISP.DRV` | Display driver. It owns the mode, PFB/DAC and its own channel. |
| DDraw/D3D | `nvdd32.dll` | v2.x only. Gets its channel through `NvSysOpen`, not `NvOpen` [DRV]. |
| Modes | `NVVIDMOD.DLL` | `NvRequestVideoMode`: changes the **desktop** mode and the RM buffer count (§A.4) |

- **The app writes FIFO methods directly.** `NvOpen` returns a flat user-mode pointer to a 64 KB `NvChannel` = 8 subchannels × 8 KB (`sdk/INC/NV32.H:1457-1459`) [SDK].
- **Per-subchannel control block** `NvControl` (`NV32.H:211-227`) [SDK]:

  | Offset | Field |
  |---|---|
  | +0x00 | `object` (bind) |
  | +0x10 | `free` (U16 free **bytes**) |
  | +0x20-0x2F | `password` (**never write**, §F) |
  | +0x30 / +0x34 | `push` / `pop` |

- **Methods** start at +0x100 [SDK]:

  | Offset | Methods |
  |---|---|
  | `0x100` / `0x104` | `SetNotifyCtxDma` / `SetNotify` |
  | `0x200+` | Patch outputs and inputs |
  | `0x300+` | Class methods |

- **Write rules** (NVTR pdf 23, 38; PROGGUID pdf 38) [SDK]:
  - Use only aligned 32-bit writes. 8- or 16-bit writes cause `ILLEGAL_ACCESS`, which closes the channel.
  - Read only `free`.
- **The RM traps everything the chip cannot do itself** (NVTR pdf 20-21, 43; PROGGUID pdf 43, 49-50) [SDK]:
  - binds to software objects (patchcords, ROP, beta, colormap, …);
  - unknown handles;
  - methods the hardware lacks.

  It "validates a patch and assigns hardware when data are pushed". A cached hardware object load costs ~400 ns, an RM interrupt ~4 µs, a subchannel switch ~40 ns.

### A.2 DLL exports for Rust FFI [DRV export tables; signatures SDK]

All are `extern "system"` (stdcall), imported by undecorated name. The SDK import libs (`sdk/LIB/NVW32MS.LIB`, `NVVMMS.LIB`) give the `@n` sizes.

| DLL | Export (ordinal) | Signature (from `NVWIN32.H`, `NVVIDMOD.H`) |
|---|---|---|
| `NVAPI.DLL` | `NvOpen` (10) | `fn(name: *const c_char /*NULL; ignored by 2.30*/) -> *mut NvChannel` (`NVWIN32.H:30`) |
| | `NvClose` (11) | `fn(*mut NvChannel) -> i32` (`:37`) |
| | `NvWait` (12) | Stub that returns 0 in 2.30 [DRV]. Poll notifiers instead. |
| | `NvNotifyMsg` (15), `NvErrorMsg` (16) | `fn(ch, hwnd, msg)`, optional window-message notification |
| | `NvGetFlatDataSelector` (17), `NvGetFlatCodeSelector` (18) | `fn() -> u32`. Needed for DMA context objects (§A.3). |
| | `NvConfigVersion` (30) | `fn() -> u32` (0x00AASSRR) |
| | `NvConfigGet` (31) | `fn(key) -> u32` |
| | `NvConfigSet` (32) | `fn(key, val)` |
| | `NvConfigUpdate` (33) | `fn(u32)` |
| | `NvGetHardwarePointers` (34) | `fn(*mut u32 ×4)`. Meaning unknown [DRV]. |
| `NVAPI.DLL` 2.30 only | `NvDeviceBaseGet` / `LimitGet` / `SelectorGet` (35-37) | Undocumented |
| | `NvSysOpen` / `NvSysClose` / `NvSysShowHideCursor` (40-42) | Used by `nvdd32` |
| `NVVIDMOD.DLL` | `NvRequestVideoMode` (10) | `fn(hinst, buffers: i32 /*1 or 2*/, res: i32 /*1=640×400, 2=640×480, …7=1600×1200, −1 default; 2.30 adds 0=576×432*/, depth: i32 /*8, 16, 32*/) -> i32` (`NVVIDMOD.H:62`). Returns 0 when Windows must restart. |
| | `NvRestoreVideoMode` (11) | `fn()` |
| `GDI32.DLL` | `ExtEscape` | `ExtEscape(hdc, 0x6980, 0, NULL, 4, &chan)` returns the **display driver's channel pointer**. Escape `0x6979` returns the current DDraw surface descriptor (§A.4) (`NVLIB/DIRDRAW.C:19-20, 39, 90-97`) [SDK]. |

Version notes:
- The 1.0-CD and SDK `NVAPI.DLL` (v3.10) lacks ordinals 35-42.
- The `NVVIDMOD.DLL` in the SDK `REDIST`, NASCAR and the 1.0 CD is byte-identical (v3.10). The 2.30 one is 4.05.0.400.

### A.3 Objects, names, notifiers [SDK]

**Create an object** (`sdk/SAMPLES/TUTORIAL/NVDIRECT.C:62-66`; `NVLIB/NVIO.C:137-167`):
1. Write the class number to `control.object`. That binds the `NV_CLASS` pseudo-object.
2. Write the new 32-bit handle to `Create` (`0x300`); `Destroy` is `0x304`.
3. Bind the handle with `control.object = handle` and call its methods.

Handle rules:
- User handles must be > `NV_NVIDIA_NAME_LIMIT` = 0xFFF (`NV32.H:44`).
- NVLIB packs handles as `HLC<<24 | (inst+1)<<16 | chan<<12 | class` (`NVLIB/NAMES.H:9-73`).

**SDK class numbers are software numbers, not PGRAPH device IDs** (`NV32.H:243-1124`):

| Class | Number |
|---|---|
| ContextOrdinal | 6 |
| PatchcordVideo | 10 |
| VideoSink | 11 |
| VideoSwitch | 12 |
| Colormap | 13 |
| PatchcordImage | 14 |
| ImageToVideo (ITV) | 15 |
| Stencil | 16 |
| BlendAnd | 17 |
| BetaSolid | 18 |
| Pattern | 24 |
| BlackRect | 25 |
| BTM | 35 |
| QTM | 36 |
| PatchcordBeta | 49 |
| BetaMax | 50 |
| BTM_BETA | 52 |
| QTM_BETA | 53 |

**OS-bound names** (`NVWIN32.H:114, 117`; `NVDIRECT.C:141-221`):
- Before `Create`, point `SetNameCtxDma`/`SetNameStart`/`SetNameLength` at an ASCII buffer through a `CONTEXT_DMA_FROM_MEMORY`.
- `"CON:"` names the video sink.
- `"WND<hwnd>:"` names an ITV (window region). `"WND0:"` = the whole screen (`SAMPLES/NVDDCUBE/FLIPCUBE.CPP:1087-1091`).

**DMA contexts** (`NVIO.C:66-93`):
- `SetDmaSpecifier` takes address = flat offset, selector = `NvGetFlatDataSelector()`, and limit = size−1. Use static memory.
- Also register an `NV_ERROR_NOTIFIER` (handle 0xFFD) buffer.

**Notifier** (`NV32.H:201-209`; NVTR pdf 33-36, 53-55):
- Layout: 16 bytes = time[8], info32, info16, statusInfo, **status at +15**.
- Protocol:
  1. Set `status` = 0xFF.
  2. Write `SetNotify(0 = WONT_SLEEP)`.
  3. Write the method of interest.
  4. Poll until `status` != 0xFF (0 = OK, 1 = ERROR1).
- The graphics engine notifies when it next goes idle.

### A.4 Fullscreen

| Route | Verdict | Evidence |
|---|---|---|
| **DirectDraw exclusive + native NV methods** | **Use this.** Officially supported with RM 2.0 / NVLIB 1.50 and a 2.x display driver (x631 2.30 or x190x FCS 2.00, **not** the 1.0 CD, which has no `nvdd32.dll`). | `SAMPLES/NVDDCUBE/FLIPCUBE.CPP`; `NVLIB/DIRDRAW.C`; USERGUID pdf 8-11 [SDK] |
| `NvRequestVideoMode` + captionless maximised window | The RM 1.x way. It changes the **desktop** mode via `ChangeDisplaySettingsA` and writes RM config keys (2.30 RVA 0x1010). Depth changes may require a reboot, so it is not exclusive. | `NVVIDMOD.H`; [DRV] `NVVIDMOD.DLL`; OVERVIEW pdf 16-17 |
| Program PFB/DAC ourselves | Not viable under Win95. `NVRM.VXD` and `NVDISP.DRV` own and reprogram that state, and user mode gets only the channel. | [INF] |

**DirectDraw rules (USERGUID pdf 8-11) [SDK]:**
- Create objects and render **only between `Lock` and `Unlock`** of the target surface.
- After each `Lock`, re-query the surface with `ExtEscape(0x6979)`. The result packs X offset (bits 11:0), buffer index (bits 15:12) and Y offset (bits 31:16). Add the offset to every coordinate and to the clip.
- The driver owns the ITVs. Buffer 0 = `0x80021F00`, buffer 1 = `0x80021F05`. ITV `SetImageInput` slots 0-23 are reserved for the driver; the app plugs into 24+ (`NVLIB/DBPIPE.C:47, 397-407`).
- Flip only through DirectDraw.
- **Not supported below 640×400.**

**Why the original NV1 games were windowed:** the RM 1.x model binds an ITV to a GDI window (`"WND%u:"`). NASCAR (`WNASCAR.EXE`) imports `NvOpen`/`NvClose`/`NvGetFlatDataSelector` and loads `nvvidmod.dll`, with no DDraw [DRV]. It was a driver-model limit, not a hardware one.

**Low resolutions:**
- `nvdisp.drv` 2.21 has GDIINFO templates for 320×200, 320×240, 512×384, 576×432 and 640×400/480+ [DRV]. The v1.21 driver has only 640×400, 640×480 and 800×600.
- USERGUID says NV-on-DDraw is unsupported below 640×400, so 320×240 + native methods is **untested** [SDK vs DRV].
- **Plan for 640×480×16 (X1R5G5B5) double-buffered.** It needs 2 MB, which fits (CEK `INSTALL.PDF` p.26). Forward-mapping cost scales with texels, not screen pixels (§B.7), so 640×480 costs little more than 320×240 [INF].

**How the D3D HAL flips** (`nvdd32` 2.30 `Flip` at 0xBAA01390) [DRV]:
- It rebinds subchannels 2-7 to the other buffer's object set (handles ending in 00 vs 05).
- It then calls `NvConfigSet(0xD2/0xD3, …)`.
- `WaitForVerticalBlank` polls `NvConfigGet(0x1F4)`.

### A.5 Integration recipe: fullscreen 640×480×16, beta-lit QTM quad, flip [SDK]

1. Create a `WS_POPUP` window and initialise on `WM_CREATE` (USERGUID pdf 27).
2. `DirectDrawCreate`, then `SetCooperativeLevel(EXCLUSIVE|FULLSCREEN)` (`FLIPCUBE.CPP:177-186`).
3. `SetDisplayMode(640, 480, 16)` (`:199`).
4. Create a primary flipping surface with 1 back buffer (`FLIP|COMPLEX|VIDEOMEMORY`), then `GetAttachedSurface` (`:226-264`). Check for `DDSCAPS_VIDEOMEMORY`.
5. `ExtEscape(GetDC(NULL), 0x6980, 0, 0, 4, &chan)`. A result ≤ 0 means failure. **Do not call `NvOpen`, and never `NvClose` this channel** (`DIRDRAW.C:39`; `NVIO.C:49-57, 114-120`).
6. On `chan.subchannel[0]`, create the error notifier plus to-memory and from-memory DMA contexts, using the flat selector (`NVIO.C:64-93`).
7. Create the global blend objects (`NVLIB/BLEND.C:48-76`):
   - `BETA_SOLID` → `PATCHCORD_BETA` A, with `SetBeta1d31` = floor (0 by default);
   - `IMAGE_PATTERN` (X8R8G8B8, mono 8×8 all ones, `Color1` = black) → `PATCHCORD_IMAGE` P.
8. Create a clip source: `IMAGE_BLACK_RECTANGLE` → `PATCHCORD_IMAGE` K (`NVLIB/CLIP.C`; NVLIBPRG pdf 178).
9. For each buffer b ∈ {0, 1}, build the patch (`NVLIB/QTMQBETA.C` header diagram and lines 92-158):
   - `QTM_BETA(b)`: `SetImageOutput` → I<sub>b</sub>, `SetBetaOutput` → B<sub>b</sub>, `SetColorFormat` = `0x01000000` (`LE_X1R5G5B5_P2`);
   - `BETA_MAXIMUM(b)`: inputs (B<sub>b</sub>, A) → B'<sub>b</sub>;
   - `IMAGE_BLEND_AND(b)`: image input 0 = I<sub>b</sub> (texture), image input 1 = P (pattern), beta input = B'<sub>b</sub> → C<sub>b</sub>;
   - `IMAGE_STENCIL(b)`: inputs (C<sub>b</sub>, K) → D<sub>b</sub>;
   - plug D<sub>b</sub> into ITV `0x80021F00` (b = 0) or `0x80021F05` (b = 1), `SetImageInput[24+i]` (`DBPIPE.C:384-410`).
10. Per frame:
    1. Lock the back buffer, then `ExtEscape(0x6979)` → buffer b and (x, y) offset.
    2. Set the clip rectangle to (offset, 640×480).
    3. Bind `QTM_BETA(b)`.
    4. Write `SubdivideIn = log2W<<4 | log2H | NV_QTM_NO_GAP_FILLING` (`NV32.H:1080`).
    5. Write 9 × `ControlPointOut` or `…12d4`, then 5 × `ControlBetaOut`.
    6. Stream W·H/2 texel dwords into `Color[]`.
    7. Unlock, then `Flip(NULL, DDFLIP_WAIT)` (`FLIPCUBE.CPP:699, 1134-1170, 1261`).
11. Shutdown: destroy only your own objects, then `RestoreDisplayMode`.

**RM 1.x fallback (windowed or "maximised"):**
1. `NvRequestVideoMode(hinst, 2, 2, 16)`, then `NvOpen(NULL)`.
2. Build your own double-buffer pipe (`DBPIPE.C:62-238`): ITV(0) and ITV(1) named `"WND<hwnd>:"` → video patchcords → `VIDEO_SWITCH` + `CONTEXT_ORDINAL` → `VIDEO_COLORMAP` → `VIDEO_SINK "CON:"`.
3. Flip (`DBPIPE.C:253-292`):
   1. Wait until the previous switch notifier ≠ 0xFF.
   2. Arm it.
   3. Write `SetOrdinal(hidden)`.

   The switch takes effect at the next vsync (NVTR pdf 80-82).
4. Every primitive object exists twice, once per ITV, and drawing waits on the switch notifier (`QTMQBETA.C:213`).
5. Exit: `NvClose`, then `NvRestoreVideoMode`.

---

## B. Texture-mapped quads (the core)

### B.1 Classes and method layout [SDK `NV32.H:856-1124`; NVTR pdf 157-172]

| SDK class | # | PGRAPH device [DRV `NVRM.LIB` `grCreateRender_`] | Control points |
|---|---|---|---|
| `NV_RENDER_TEXTURE_BILINEAR` (BTM) | 35 | `0x4D` | 4 |
| `NV_RENDER_TEXTURE_QUADRATIC` (QTM) | 36 | `0x4E` | 9 |
| `NV_RENDER_TEXTURE_BILINEAR_BETA` (BTMB) | 52 | `0x5D` | 4 + 4 β |
| `NV_RENDER_TEXTURE_QUADRATIC_BETA` (QTMB) | 53 | `0x5E` | 9 + 9 β |

- The beta classes are Rev B only; earlier revisions return `NO_SUCH_OBJECT` (NVTR pdf 215-216).
- **There are no hardware "transparent" or "alpha" TM classes.** NVLIB's `*TRAN`/`*ALPH` are patches built around these four (§B.6).

| Offset | Method | Notes |
|---|---|---|
| `0x100` / `0x104` | `SetNotifyCtxDma` / `SetNotify` | |
| `0x200` | `SetImageOutput` | Patchcord (RM software) |
| `0x204` | `SetBetaOutput` | Beta classes only |
| `0x300` | `SetColorFormat` | **Must be a packed format** (§B.3) |
| `0x304` | `SubdivideIn` | §B.2 |
| `0x310+4i` | `ControlPointOut[i]` | `y<<16 \| x`, **S16** pixels. BTM `0x310-0x31F`; QTM `0x310-0x333` |
| `0x350+4i` | `ControlPointOut12d4[i]` | `y<<16 \| x`, **signed 12.4**, Rev B (NVTR pdf 216). BTM `0x350-0x35F`; QTM `0x350-0x373`. NVTR pdf 164 misprints the QTM offset as `0x310`. |
| `0x380+4j` | `ControlBetaOut[j]` | Two S1.15 values per dword, **lower-numbered CP in bits 15:0**. BTMB `0x380-0x387` (b1:b0, b3:b2); QTMB `0x380-0x393` (…, b7:b6, `NA:b8`). |
| `0x400-0x47F` | `Color[32]` | Texel port. The 32-dword window exists so PCI can burst. **NVLIB writes every dword to `Color[0]`** (`NVLIB/QTMQ.C:168-172`). |

**Rules (NVTR pdf 151-152; PROGGUID pdf 40, 46):**
- All points of a quad are integer, or all are 12.4.
- Multi-word arguments are written in ascending order.
- Too few points → `INCOMPLETE_METHOD`.
- Writing the control points starts the primitive, which then consumes texels. Points are not retained, so resend everything per quad.

**12.4 coordinates [SDK]:** signed, `x` in bits 15:0 and `y` in bits 31:16, 4 fractional bits. Pixel range is about −2048..2047.
- `NVLIB/TRIWARP.C` uses `ControlPointOut12d4`.
- The 2.30 D3D HAL uses 12.4 exclusively (`0xA350-0xA370`) [DRV].

### B.2 `SubdivideIn` = texture size, plus neighbour info [SDK `NV32.H:888-1081`; NVTR pdf 152-156]

| Bits | BTM name | QTM name | Meaning |
|---|---|---|---|
| 3:0 | `HEIGHT_01_23` | `HEIGHT_02_68` | log2(**number of strips** = texel rows), 2..8 → 4..256 |
| 7:4 | `WIDTH_02_13` | `WIDTH_06_28` | log2(**texels per strip**), 2..8 → 4..256 |
| 19:16 | `EDGE_01` | `EDGE_02` ("left") | log2 subdivision of the neighbour sharing that edge, 0..8 |
| 23:20 | `EDGE_23` | `EDGE_68` ("right") | |
| 27:24 | `EDGE_02` | `EDGE_06` ("above") | |
| 31:28 | `EDGE_13` | `EDGE_28` ("below") | |

- **Textures are power-of-two, 4..256 per axis; width and height are independent.** Texel count = W·H. You may supply fewer texels than W·H.
- The edge fields tell the chip how finely the neighbour quad on that edge was divided, so shared edges are covered without cracks. If the neighbour was divided less, NV fills the gaps. `NO_GAP_FILLING` = all four set to 8 (`0x88880000`), and that is what NVLIB always uses.
- Use 1 or 2 when the neighbour is a triangle or line. Bad values → `BAD_SUBDIVIDE`.
- NVLIB builds `SubdivideIn` as `(log2W<<4) | log2H | NO_GAP` (`QTMQ.C:154`; `TRIWARP.C` "nPwrMaj + (nPwrMin<<4)").
- The 2.30 D3D HAL always uses **`0x88880022`** (4×4 texels) [DRV `nvdd32` 0xBAA1CDDD].
- Correction to the old guide: the REF names `MAJOR_0123`/`MINOR_0213` are these HEIGHT/WIDTH fields. They are not ×N multipliers.

### B.3 Texel feed: order, packing, formats [SDK]

**Order (`NV32.H` comments; NVTR pdf 157, 161):**
- Supply an upright texture in raster order, row by row; each row is one strip.
- Strip 0 runs from CP0 ("starting point") to the "end of first strip" corner. The last strip runs from the "start of last strip" corner to the "ending point".
- Texels beyond W·H are swallowed (no wrapping or tiling).

**`SetColorFormat` values** (`NV32.H:148-162`; NVTR pdf 114-115). The value is a bitfield: 1:0 = component size class, 16 = gray (Y), 20 = alpha present, 24 = packed, 28 = big-endian. Texture classes accept only these:

| Format | Value | Texels per dword |
|---|---|---|
| `LE_X1R5G5B5_P2` | `0x01000000` | 2, **first texel in bits 15:0** |
| `LE_A1R5G5B5_P2` | `0x01100000` | 2, A in bit 15 |
| `LE_Y8_P4` | `0x01010000` | 4, first in bits 7:0. Gray, also used for **8-bit indexed** data. |
| `LE_X8R8G8B8` / `LE_A8R8G8B8` | `0x00000001` / `0x00100001` | 1 |
| `LE_X2R10G10B10` / `LE_A2R10G10B10` | `0x00000002` / `0x00100002` | 1 |
| `LE_X16Y16` / `LE_A16Y16` | `0x00010001` / `0x00110001` | 1 |

- Solid primitives take the unpacked formats instead: `X17R5G5B5` = 0, `X16A1R5G5B5` = `0x00100000`, `X24Y8` = `0x00010000`, `X16A8Y8` = `0x00110000`.
- Dword count (`QTMQ.C:134-145`):
  - RGB555/ARGB1555: 2<sup>(log2W + log2H − 1)</sup>;
  - 32-bit formats: 2<sup>(log2W + log2H)</sup>.
- **Indexed color:**
  - The index travels as a gray value (R = G = B), and a `VIDEO_COLORMAP` turns it into RGB at scan-out (NVTR pdf 83, 88).
  - Blending indexed pixels gives "weird results", and blending needs a framebuffer of at least 16 bpp (PROGGUID pdf 9).
  - **Option for an 8 bpp build [INF]:** feed Descent's 8-bit texels as `Y8_P4` (4 per dword, half the bus traffic of RGB555) and do lighting with the CPU fade table. No beta in that mode.
- `nvdd32` packs two 16-bit texels per dword, low half first, which confirms the packing [DRV 0xBAA1D1DA-0xBAA1D27D].

### B.4 Control-point geometry [SDK `NV32.H:871-882, 1002-1023`; NVTR Fig. 4/5, pdf 140, 162; NVLIBPRG pdf 30-32]

```
BTM (4 points)                      QTM (9 points): index = column*3 + row
 CP0 ---- texels of strip 0 ---> CP2         CP0 --- CP3 --- CP6      (row 0 = strip 0)
  |                               |           |       |       |
  v (strips)                      |          CP1 --- CP4 --- CP7      (middle strip)
 CP1 ---- last strip -----------> CP3        CP2 --- CP5 --- CP8      (last strip)
```

| Texture corner | BTM | QTM |
|---|---|---|
| (0, 0) | CP0 | CP0 |
| (W, 0) (end of first strip) | CP2 | CP6 |
| (0, H) (start of last strip) | CP1 | CP2 |
| (W, H) | CP3 | CP8 |
| Edge midpoints | n/a | CP1 (left), CP3 (top), CP5 (bottom), CP7 (right) |
| Centre | n/a | CP4 |

- **This corrects the old guide's row-major guess.** A ring-ordered polygon TL, TR, BR, BL maps as follows:

  | Class | TL | TR | BR | BL |
  |---|---|---|---|---|
  | BTM | CP0 | CP2 | CP3 | CP1 |
  | QTM | CP0 | CP6 | CP8 | CP2 |

- **Quadratic interpolation:** the middle points lie *on* the surface at parameter 0.5. NVLIB fits each edge with a parabola through (start, mid, end) at t = 0, ½, 1 (`NVLIB/SBQTM.C`, `NVMath_CalcQcurve`). The control points interpolate the surface; they are not Bézier hull points.
  - `NVMath_SubdivideQSurf` splits one 9-point surface into four by evaluating those parabolas at t = ¼ and ¾.
  - That is how NVLIB subdivides large surfaces (NVLIBPRG pdf 141-144). Its surface-3 code has a copy-paste bug (writes `Outs[2].eq[0].a_x`).
- **Triangles** are a quad with two coincident corners. NVLIB repeats the "common point" as CP1 = CP3 (`TRIWARP.C` pNum `{a, c, b, c}`), and `nvdd32` duplicates CP3 = CP1 [DRV 0xBAA1CDEC]. The degenerate edge wastes texels.

### B.5 Perspective: how NVIDIA maps 3D textured polygons [SDK, DRV]

**Model:** NV1 is a forward mapper. The CPU streams source texels in raster order, and the chip warps the rectangle onto the 4 or 9 screen points (TECHOVER pdf 19-26, 52; NVLIBPRG pdf 28-33).
- BTM is affine-like, with no foreshortening ("Doom-like").
- QTM is a 2nd-order approximation of the perspective map, which gives foreshortening.

There are three NVLIB algorithms and one driver algorithm:

**1. EQTM, "easy QTM"** (`NVLIB/EQTMQ.C:37-113`, `EQTMQA.C`, `EQTMQBET.C`; same math inline in `QTMT.C:380-430` and `QTMCT.C`):
- Input: 4 screen corners plus a per-corner homogeneous weight w (an integer, see the limits below).
- Each edge midpoint is the **w-weighted average** of its two endpoints: `M_ab = (w_a·P_a + w_b·P_b) / (w_a + w_b)`.
- The centre CP4 is the w-weighted average of all four corners.
- **For this to be the true projection of the 3D midpoint, w must be proportional to view-space depth z (clip w), not 1/z** [INF, derivation]. The screen position of the 3D midpoint (A+B)/2 is (z_A·p_A + z_B·p_B)/(z_A + z_B).
- Limits:
  - w is used as an index into a float table `nvldiv[101][401]` = i/j (`NVLIB/QTMDIV.C`), so each w must be an integer 0..100 with sums ≤ 400.
  - `nvldiv[0][*]` = 0.5, so w = 0 means "no perspective, use the plain midpoint".
  - The samples pass small constants such as 10 and 42 (`SAMPLES/DOSDEMO/DOSDEMO.C:552-554, 740-742`).
  - Scale depths into 1..100 per quad.
- **Exact alternative for Ascent [INF]:** we know the 3D positions, so compute the 3D point at each of the 9 (u, v) parameter positions and project it. For planar faces this equals EQTM without the quantisation. QTM then interpolates quadratically between correct samples. The residual error is the 2nd-order approximation, so subdivide large or steep quads (SBQTM-style, or in 3D) until the error is under ~½ pixel.

**2. Triangle → texture-space resample ("ghost rectangle")** (`NVLIB/TRIWARP.C`, `BTMT.C`, `QTMT.C`, `BTMCT.C` `NVLIB_WarpTextureTriToRect`; NVLIBPRG pdf 33-37):
- The CPU inverse-warps the UV triangle into a fresh 2<sup>m</sup>×2<sup>n</sup> texel block, which is then forward-mapped.
- **Orientation:** the leftmost (min u) vertex is chosen as CP0. The minor (strip) direction runs toward the vertex with the closest v, so resampling runs along source rows for cache locality. The remaining vertex is the shared CP1 = CP3 (`TRIWARP.C:60-245`).
- **Resampling:** fixed-point (15 fractional bits), point-sampled (nearest), at texel centres (+½ step).
  - Strip i interpolates between the points at i/N along edges 0→1 and 2→3.
  - Texel j interpolates along that strip.
  - It is affine in UV, with no per-texel perspective.
- The default is 16×16 (`dstPwrMaj = dstPwrMin = 4`).
- The cached variant (`BTMCT`/`QTMCT`) does the warp once into a LUT texture, then draws with BTM or EQTM.
- **This is the template for Descent:** UV-mapped polygon → CPU resample to a power-of-two block → forward-mapped quad.

**3. `SBQTM` adaptive split:** recursive 4-way split of 9-point surfaces (above).

**4. 2.30 D3D HAL (`x631/NV/nvdd32.dll`) [DRV, static triage only]:**
- It subdivides each D3D triangle into small sub-quads. For each sub-quad the CPU **point-samples a 4×4 patch** of the D3D texture (wrap masks, 16-bit texels).
- It draws each sub-quad as BTM or QTM(B) with `SubdivideIn` = `0x88880022`.
- Sub-quads with area ≤ 0x1000 (12.4²) send 2 rows twice.
- QTM edge midpoints use t = w_a / (w_a + w_b) clamped to [0.25, 0.75] (0xBAA13480). Which w field it reads, and which endpoint t weights, is still to be confirmed.
- Tuning comes from `nvd3d.ini [Parameters]` (strings at file 0x271A4-0x27298, reader 0xBAA127F0):

  | Key | Default |
  |---|---|
  | "Pixels per texel * 256" | 0x100 |
  | "Merge to quad" | 0 |
  | "Minimal perspective correction area" | 0x80 |
  | "Maximal triangle area, 4x4 subdivide" | 0x40 |
  | "Maximal triangle area, single pass" | 0x80 |
  | "Maximal overlap, pixels*16" | 0x10 |
  | "Maximal perspective distortion" | 0x40 |

- The README admits D3D on NV1 shows cracks and is unavailable at 8 bpp (`x631/README.TXT:495-507`).

**Recommendation for Ascent [INF]:**
- **Walls whose UVs cover whole tiles** (most Descent walls; 64×64 textures, integer-aligned u/v):
  1. Split the face in 3D along integer u/v lines.
  2. Send each tile as an unmodified 64×64 texture (`SubdivideIn = 0x88880066`) on a QTM.
  3. Compute the 9 control points by projecting the exact 3D points.
- **Fractional, rotated or sliding UVs:** resample TRIWARP-style into the smallest power-of-two block covering the screen size (a manual mip).
- **Neighbouring quads:** keep `NO_GAP_FILLING` only when neighbours share identical edge points. Otherwise set the edge fields to the neighbour's subdivision (the anti-crack mechanism).

### B.6 Beta, lighting and transparency [SDK]

**Formats:**
- Per-CP beta is **S1.15**, signed on Rev B, range used by NVLIB 0..32767 (`0x7FFF` ≈ 1.0).
- `BETA_SOLID.SetBeta1d31` (`0x300`) is S1.31; NVLIB writes `value<<16` (`BLEND.C`, `NVLIB_SetBetaClamp`).
- Per-pixel beta is interpolated across the quad. QTM beta can overshoot 1 between points and is clamped (NVTR pdf 94, 152, 165).

**Beta is a blend factor, not a multiplier.** `IMAGE_BLEND_AND`: `out = (1−β)·I0 + β·I1`, `α_out = α0·α1`, with β clamped to [0, 1] (NVTR pdf 94; text dump lines 3168-3182).
- `BETA_MAXIMUM` takes the per-pixel max of two beta inputs. NVLIB uses it with a global `BETA_SOLID` as a floor (NVTR pdf 97; `NVLIB_SetBetaClamp`).

**Lighting = blend the texture with a solid colour:**
- NVLIB lit patch: QTMB → BetaMax(+ global floor) → BlendAnd(I0 = texture, I1 = global pattern, black by default) → Stencil → ITV (`QTMQBETA.C` header and `:92-158`; `BLEND.C:48-76`).
- **Polarity conflict:**
  - Per NVTR's formula with I0 = texture, β = 0 → full texture and β = 1 → black, so β = darkness.
  - NVLIBPRG pdf 38 says, for the Trans variant, 32767 = "only the new image visible".
  - These disagree unless NVTR's I0/I1 numbering is reversed. **Resolve on hardware:** draw two QTMB quads with β = 0 and β = 0x7FFF over a known background. Until then, the beta-polarity question stays open.
- **Cost:** blending against a pattern costs nothing extra. Blending against the framebuffer is a read-modify-write (NVTR pdf 217; OVERVIEW pdf 22).
- **Descent lighting [INF]:** per-vertex `l` → β, depending on polarity:
  - β = 0x7FFF·(1 − clamp(l));
  - or β = 0x7FFF·clamp(l).

  It needs a ≥16 bpp canvas, and Descent's coloured or bright (>1) light cannot be expressed.

**Transparency (`*ALPH` / `*TRAN`):**
- The TM classes have no chroma-key *method*; the key comes from the patch: context bit 5
  (`NV1_PGRAPH_CTX_SWITCH_CHROMA_KEY` in nv1_ref.h) with the chroma object's colour in
  `PGRAPH_CHROMA` (0x40062C, A1R10G10B10, active while alpha bit 30 is set). The 2.30 D3D HAL
  sets bit 5 on every texture object and loads the chroma colour only with its keyed patch
  (emulator-notes W19). [DRV; UNVERIFIED on silicon]
- **Alpha:** feed `A1R5G5B5` (or `A8R8G8B8`) texels. The ITV composites `(1−α)·dst + α·src`, so **A = 0 leaves the pixel untouched** (NVTR pdf 90). NVLIB's `BTMQALPH.C`/`QTMQALPH.C` are plain BTM/QTM objects with an alpha format. **For Descent's transparent indices 255/254, emit A = 0.**
- **Semi-transparent (`*TRAN`):** the blend's image input 1 is the ITV's accumulated image (`BTMQTRAN.C:124-139`, IP(100)), with per-vertex beta (NVLIBPRG pdf 66-68).
- **Colour-key object:** `NV_IMAGE_COLOR_KEY` zeroes α of image 0 wherever its RGB equals image 1 (usually `IMAGE_SOLID`) (NVTR pdf 103, 108). In hardware this is context bit 5 [DRV].

### B.7 Throughput [SDK]

| Fact | Value | Source |
|---|---|---|
| PIO into `IMAGE_FROM_CPU` | ~20 MB/s measured on a Triton board. CPU feed beats `IMAGE_FROM_MEMORY` DMA on NV1. | PROGGUID pdf 47 |
| Texel rate | ~10 M texels/s | TECHOVER pdf 47 |
| Fill | 75 Mpix/s peak | DS95 p.11 |

- **The texel stream is the bottleneck.**
  - 640×480 with ~1:1 texel:pixel and 1.5× overdraw ≈ 460 K texels/frame ≈ 0.9 MB at RGB555, which is ≈ 20 fps at 20 MB/s.
  - Choose mip levels so texels ≤ pixels.
  - `Y8_P4` (8 bpp) halves the bytes.
- **FIFO flow control:**
  - `free` counts bytes. Never wait for more than `NV_GUARANTEED_FIFO_SIZE` = 124 bytes (31 dwords); wait for about half of that and cache the count (NVTR pdf 27-28; PROGGUID pdf 44-46).
  - NVLIB's `FREE_COUNT` re-reads `free & 0x7F` only when its cached budget runs out (`NVLIB/NVIO.H:70-84`).
  - Do not spin with interrupts disabled: RM software methods need the IRQ.
  - The D3D HAL waits for 0x44 bytes before a quad [DRV].

---

## C. Object model and patchcords [SDK; hardware mapping DRV]

**Chain** (NVTR pdf 80-91, 208-211):

```
renderer --PATCHCORD_IMAGE--> [stencil | blend | ROP | colour key] --> IMAGE_TO_VIDEO (ITV, a frame-buffer region)
   --PATCHCORD_VIDEO--> [VIDEO_SWITCH(+CONTEXT_ORDINAL) | VIDEO_COLORMAP] --> VIDEO_SINK "CON:"
renderer --PATCHCORD_BETA--> BETA_MAXIMUM / BLEND beta input
```

- Patchcords have only `Validate` (`0x300`).
- ITV methods: `SetImageOutput` `0x200`, `SetVideoOutput` `0x204`, `SetImageInput[56]` `0x208+`.
- There is **no surface-address method anywhere**; the RM places ITVs.

**Software vs. hardware [DRV `NVRM.LIB`]:**

| Concept | Hardware realisation |
|---|---|
| Patchcords, ITV, video objects, ROP/beta/chroma/plane-mask/clip/pattern objects, `NV_CLASS` | **RM software.** Their methods trap to the RM (`classSoftwareMethod_`). |
| ROP, beta, chroma, plane-mask and clip objects | The RM writes the values straight into PGRAPH state registers when the patch is loaded (`grLoadPatch_` +0xD21): ROP3 `0x400624`, beta `0x400630`, chroma `0x40062C`, plane mask `0x400628`, user clip `0x400460-46C`, pattern `0x400600-618`, canvas/clip, `CANVAS_MISC`, `0x400654`, `0x40061C/20`. |
| Renderers (point, line, triangle, rect, blit, image, BTM/QTM(B)) | **Hardware objects** with a context word (§E.3). The rendering classes' methods ≥ `0x300` are executed by PGRAPH. |
| Patch topology (stencil, blend, ROP inputs, D/P/S sources) | Encoded into the renderer's context `PATCH_CONFIG` (§E.3) |
| Double buffering | ITV ↔ `COLOR_BUFFER` field plus PFB `SECOND_BUFFER`/start. The RM's `VIDEO_SWITCH` does the flip on vblank. |

---

## D. Display [SDK, DRV]

**Win95:**
- Use DDraw `SetDisplayMode` (§A.4) or `NvRequestVideoMode`.
- `NvRequestVideoMode` [DRV]:
  1. Shrinks depth, then resolution, until `buffers·w·h·Bpp + reserve` fits.
  2. Calls `ChangeDisplaySettingsA`.
  3. Writes the RM config keys: 0x34 depth, 0x50 buffer count, 0xDD reserve (default 0x3000) (2.30 RVA 0x1010).
- It also writes `NVCFG.INI`/`SYSTEM.INI` keys (`VideoDoubleBuffer`, `VideoDepth`, `VideoResolution`, `VideoRefresh`, porch and sync values) [DRV].
- **Memory:** a 1 MB board double-buffers only at 640×400×15 (OVERVIEW pdf 16). A 2 MB board does 640×480×15 double-buffered.
- **Vsync:** `VIDEO_SWITCH` flips at the next frame and signals through switch notifiers (NVTR pdf 80-82). The DDraw HAL polls `NvConfigGet(0x1F4)` [DRV].

**Colormap** (NVTR pdf 83-86):
- `NV_VIDEO_COLORMAP` DMA-reads 256 entries from system memory.
- Format: `X8R8G8B8` = 0, `X2R10G10B10` = 1.
- Methods `0x300-0x314`: ctxdma, format, start, length, dirty start, dirty length.
- Updates apply at a later vertical retrace.
- `NVLIB_SetHWColorMap` (`NVLIB/HWCMAP.C`) has a bug: `sizeof(ColorMap)` of an array parameter is 4, so it copies and dirties only 4 bytes. Pass 1024 yourself.
- `NVLIB/CMAP.C` only does CPU 8→16/24-bit conversion through a palette.

**DOS RM** (`NVRM.LIB`; USERGUID pdf 21-23):
- Takes the chip out of VGA emulation.
- Default mode 640×400×16, double-buffered; other modes via `NvRequestVideoMode`.
- `CANVAS_MISC` = `0x101000` (8 bpp), `0x110001` (16 bpp), `0x100001` (32 bpp) (`grAddPatch_` +0x219) [DRV].

PFB registers (bare-metal) are in §E.6.

---

## E. Bare-metal details (86Box model and DOS fallback only)

### E.0 BAR0 map (32 MB) [REF unless noted]

| Range | Block | Range | Block |
|---|---|---|---|
| `0x000000` | PMC | `0x605000` | PAUTH (§F) |
| `0x001000` | PBUS (PCI mirror `0x1800`/`0x1900`) | `0x606000` | PRAMPW |
| `0x002000-0x003FFF` | PFIFO | `0x608000` | PEXTDEV straps |
| `0x100000` | PDMA | `0x609000` | PDAC (RS[3:0] × 4 bytes) |
| `0x101000` | PTIMER (`0x101400/4` ns) | `0x60A000` | PEEPROM |
| `0x300000` | PAUDIO | `0x610000` | PROM (32 KB) |
| `0x400000` | PGRAPH registers | `0x640000`/`0x648000`/`0x650000` | RAMHT / RAMFC / RAMRO windows |
| `0x410000-0x5EFFFF` | PGRAPH method windows, at `device<<16` | `0x6C0000`/`0x6D0000`/`0x6E0000` | PRM / PRMIO / PRMVGA |
| `0x600000` | PFB (memory, display timing) | `0x700000` | PRAMIN (1 MB) |
| `0x602000` | PRAM (RAMIN size, hash assist) | `0x800000-0xFFFFFF` | USER: 128 channels × 64 KB |
| `0x604000` | PRAMAU | `0x1000000-0x1FFFFFF` | PDFB, the linear framebuffer |

- **BAR0 is 32 MB because VRAM sits at BAR0 + 16 MB** [DS96 p.56; REF:3336].
- The DOS RM probes memory size through PDFB [DRV `initMc_`].
- RM.EXE uses VRAM at `0x108C000`/`0x10F0600` for audio buffers [DRV].

### E.1 PCI identity [DS, DRV]

| Item | Value | Source |
|---|---|---|
| Vendor | `0x104A` (SGS-Thomson STG-2000) or `0x10DE` (NVIDIA NV1). Both are accepted for both functions. | `x631/NV/NV1DISP.INF:40`; `NV1MM.INF:59-61` |
| Function 0 | **VGA, device `0x0008`**, class `0x030000`, no BARs ("EDGE 3D PCI VGA Compatible Device") | DS96 p.45-49; `NV1DISP.INF:135` |
| Function 1 | **Multimedia (NV engine), device `0x0009`**, class `0x048000`, BAR0 ("EDGE 3D PCI Multimedia Device") | DS96 p.51-54; `NV1MM.INF:310` |
| Not the NV1 | `0x12D2:0x0018` is the RIVA 128 | |
| BAR0 | 32 MB, prefetchable, bits 31:25 writable. BAR1-5 = 0. | DS96 p.56 |
| Default BAR0 | `0xCC000000` when unconfigured | DOS RM `initMapping_` [DRV]; `CORE:45` |

- PCI scan constants: `NVINIT.SYS` has vendor words `0x104A`/`0x10DE` at file offsets 0x1C74/0x1C88 (x631 v1.28) and 0x1257/0x126B (cd402 v1.21) [DRV].
- Revision ID: 0 = A, 1 = B, 2 = C (DS96 p.54).

**Mapping notes:**
- After writing BAR0, re-read it. NVPlay's bug maps the stale value (`CORE:60-84`).
- Map the full 32 MB with DPMI `0800h`.
- Use aligned 32-bit accesses only.

### E.2 PMC [REF; DRV]

- `PMC_BOOT_0` `0x000000`: byte 3 = manufacturer, byte 2 = architecture (1), byte 1 = implementation, byte 0 = revision.
- `PMC_ENABLE` `0x200`: the DOS RM writes `0xFFFFFFFF` (`initMc_` +0x71) [DRV].
  - It then copies a strap byte from ROM+0xDF into `PEXTDEV_BOOT_0`.
  - It runs BIOS ROM init tables (`initRegisterTable_` +0x3AE). Opcodes: `0x64` = DAC register, `0x6E` = 32-bit BAR0 write, `0x70` = PLL, `0x00`/`0xFF` = end.
- **Interrupts:** `PMC_INTR_0` `0x100`, `PMC_INTR_EN_0` `0x140` [REF]. The DOS RM installs an IRQ handler; a polling design must service PFIFO `CACHE_ERROR` itself (§E.4).

### E.3 Context word, devices, `PATCH_CONFIG` [DRV `NVRM.LIB`]

- **PGRAPH device** = `0x40 + hardware class`. The method window is at `device<<16` (`grCreateRender_`).

  | Device | Class |
  |---|---|
  | `0x48` | point |
  | `0x49` | line |
  | `0x4A` | lin |
  | `0x4B` | triangle |
  | `0x4C` | rect |
  | `0x4D` | BTM |
  | `0x4E` | QTM |
  | `0x50` | blit |
  | `0x51` | image from CPU |
  | `0x52` | mono |
  | `0x5D` | BTMB |
  | `0x5E` | QTMB |

  The old guide assumed RAMHT DEVICE values of 0x01-0x1E; they are 0x41-0x5E.
- **Context word** (`grValidateRender_` +0x613):
  - `device<<16 | 0x8000 (PATCH_ID) | PATCH_CONFIG/flags | notify(bit 8) | (((buf−1)·5) & 0xF) << 9 (COLOR_BUFFER)`;
  - bit 5 is set on the HAL's beta (lit) and keyed texture objects alike: nv1_ref.h names it
    `CHROMA_KEY` (see §B.6); the RM-era reading "`BETA_MAXIMUM` input present" is superseded.
- **`PATCH_CONFIG` bits 4:0** (`grValidateImagePatchcord_` +0x1C, `grValidateBool_` +0xD80, `grValidateBlend_` +0xBB7):

  | Value | Meaning |
  |---|---|
  | `0x17` | Plain path, renderer straight to ITV |
  | `0x01-0x07` | ROP with S-only inputs |
  | `0x09-0x0E` | ROP with a P (pattern) input; = P mask + 8 |
  | `0x10-0x15` | ROP with D (destination) present; `0x14` = D on input 2, P on input 1 |
  | `0x18-0x1C` | Blend, by which input is D or P |

  Flags:

  | Bit | Flag |
  |---|---|
  | 7 | Stencil (`USER_CLIP`) |
  | 5 | Colour key |
  | 6 | Plane switch |

### E.4 PFIFO, RAMHT, channels [DRV `NVRM.LIB`; REF]

**USER space:** `0x800000 + ch·0x10000 + sub·0x2000`. The layout is the `NvControl` block (§A.1). `NVSYSOPEN` returns `chid<<16` (`nvsys.c` +0x2A4).

**RAMHT hash** (`fifoHashEntry_` +0x4AA, `fifoAddHashEntry_` +0x54A):
- `h = (H ^ H>>8 ^ H>>16 ^ H>>24) & 0xFF ^ (chid & 0x7F)`.
- Slot = `h·depth + i`, linear probe over i. Depth = 2 / 4 / 16 for `PRAM_CONFIG` 0 / 1 / 3. Entry address = `0x640000 + 8·slot`.
- Entry: dword0 = handle; dword1 = `ctx[23:0] | chid<<24`, with bit 31 = LIE (from ctx bit 24).
- The RM fills RAMHT lazily, on hash-miss interrupts.
- **This replaces the old guide's NV4 guess.**

**RAMIN** (`fbstate.c` +0x1DF-0x29E):
- `PRAM_CONFIG` is set to 0, 1 or **3**, never 2, which matches the CONFIG = 2 erratum.
- Free instance memory starts after the fixed structures, at unit 0x300 / 0x500 / 0x1100 (16-byte units).

**PFIFO init** (`stateFifo_` +0xA4):
1. `CONFIG_0` = 0 (no free-count lie); `DELAY_0` = 0xFF only if the bus-master-bug flag is set (EEPROM byte 0x7E bit 3).
2. `CACHES` = 0; `CACHE0` and `CACHE1` `PUSH0`/`PULL0` = 0; `PUT`/`GET` = 0; `RUNOUT` `PUT`/`GET` = 0.
3. Zero RAMHT and RAMFC (32 B per channel).
4. `CACHE1` `PUSH0` = `PULL0` = 1; `CACHES` = 1; `INTR_0` = ~0; `INTR_EN_0` = `0x111`.

**Channel open** (`fifoAlloc_` +0x13A-0x2B8):
1. With `CACHES` = 0: `PUSH1` = chid; `PUT` = `GET` = 0; `CTX0..7` = 0; `PULL0` = `PUSH0` = 1.
2. Restore `CACHES`.

**No write to `PFIFO_DEVICE` (`0x2800+`) anywhere.**

**Software methods** (`fifoService_` +0x1277):
- Binds to software objects and unknown handles raise `PFIFO CACHE_ERROR`.
- The RM reads the stalled `CACHE1` slot:
  - for method 0, it looks up the handle, writes `CACHE1_CTX(sub)` (0 for software objects) and sets `PULL1 = sub | 0x110`;
  - for methods ≥ 0x100, it calls the class software handler.
- It then advances `GET`.

**`CACHE1` `PUT`/`GET` advance in a 5-bit Gray-code sequence.**
- The slot index is in bits 6:2, slot g sits at `0x3300 + 8g`, and the next `GET` = `GrayInc[g]<<2` (`fifo.c` +0x12F4, +0x13EE; tables in `_DATA`).
- **86Box must model this.**

**Free count:**
- REF puts it in bits 9:2 of `USER+0x10`.
- NVLIB masks it with `0x7F` (`NVIO.H:72`), and NVTR guarantees 124 bytes.

### E.5 PGRAPH init and direct state writes [DRV `NVRM.LIB`]

**`stateGr_` +0x64 / `initGr_` +0x35A:**
1. `DEBUG_0`/`DEBUG_1` = 1.
2. `MISC` (`0x4006A4`) = `0x07000100`.
3. `DEBUG_0` = `0x11111110` (bit 8 depends on depth), `DEBUG_1` = `0x01110000`, `DEBUG_2` = `0x11110110`.
4. Clear PDMA `0x100810/880`.
5. `CTX_SWITCH` = 0; `CTX_CONTROL` = `0x10000000`; `INTR_0`/`INTR_1`/`INTR_EN` = `0x11111111`.

**Patch or context load** (`grLoadPatch_` +0xD21, `grLoadChannelContext_` +0x2635):
1. `MISC` = `0x01000000` (FIFO port off); wait until `STATUS` (`0x4006B0`) == 0.
2. `MISC` = `0x04000100` (flow-through on). During a context load, `CTX_SWITCH` = `0x7F0000` and `CTX_CONTROL` = `0x10010102`.
3. Host writes to PGRAPH state registers.
4. `MISC` = `(old & 1) | 0x01000000`.

**Direct host writes to PGRAPH *state* registers are proven** (the RM does them). Whether host writes to the *method windows* (`0x4D0000` …) execute is still **unknown**. The FIFO path is what NVIDIA uses.

### E.6 PFB display registers [REF; unchanged]

- `PFB_CONFIG_0` `0x600200`:

  | Bits | Field |
  |---|---|
  | 0 | Vertical blank status |
  | 6:4 | Pitch class: 576 / 640 / 800 / 1024 / 1152 / 1280 / 1600 |
  | 9:8 | Depth 4 / 8 / 16 / 32 |
  | 12 | `SECOND_BUFFER` |
  | 20 | Scanline duplicate |
  | 26:24 | PCLK:VCLK |

- `PFB_START` `0x600400`.
- Timing registers `0x600500-0x600570`.
- The DAC is programmed through `dacLoadWidthDepth_`/`dacCalcPLL_` (in `NVRM.LIB` and `NVRM.VXD`) [DRV].

### E.7 DOS route verdict [DRV, SDK]

- **There is no DOS RM TSR.** `RM.EXE` (cd402 v1.20 "NVidia NV1 DOS Emulator"; x631 v2.30 "NV DOS Support Software") is the SoundBlaster/MIDI/joystick emulator.
  - Its BAR0 constants are PAUDIO, PRM, PTIMER, PRAMIN and PDFB only, with no PGRAPH, PFIFO or PAUTH.
  - It refuses to run inside Windows (INT 2Fh 1600h, cd402 file offset 0x57B4).
- `NVINIT.SYS` (v1.21 / 1.22 / 1.28) does PCI/IRQ setup (8259 programming), reads PEEPROM/PFB_BOOT and, in v1.28, DDC. It does **no PAUTH, PGRAPH or PFIFO** work.
- DOS NV titles link the graphics RM statically:
  - `SAMPLES/DOSDEMO/MAKEFILE` links DOS4GW + `nvlibdos.lib` + `nvrm.lib`;
  - `NVLIB/NVLIBDOS.MAK` is a `wcc386 -bt=dos` build of NVLIB.
- `NvOpen` (`nvapi.c` +0x12B), on first call:
  1. runs `BringItUp_`, which refuses Windows;
  2. runs the RM init phases and `NVCONFIGVGA`;
  3. installs the IRQ;
  4. calls `NVSYSOPEN`.

  Mapping is in `osinit.c` `initMapping_`.
- USERGUID pdf 21-23 documents this "DOS Resource Manager" (Watcom + DOS4GW, conflicts with `RM.EXE`).
- **So a DOS Ascent could link `NVRM.LIB` + `NVLIBDOS.LIB` with Watcom/DOS4GW (licence permitting), or reimplement §E.3-E.5.** It cannot "require NVINIT.SYS + RM.EXE".

### E.8 NVRM traced, and what the real chip needs [TRACE, real NV1 rev 3]

**Method (2026-11-01).** Run the SDK's `DOSDEMO.EXE` (statically linked `NVRM.LIB`) on the emulated NV1 under DOS/32A, with `NV1_TRACE=<file>` (and `NV1_TRACE_DAC=1` to keep RAMDAC accesses), and read the BAR0 writes. Use a short run (`run-in-86box.ps1 -TimeoutSec 14`): the trace is an 8M-entry ring and the demo's draw loop overwrites the init. NVRM reacts to what our model answers, so paths the model never triggers (context-switch service, for one) are missing. Init and mode set don't depend on that.

**Carc's real NV1 (rev 3) against our bare-metal bring-up, native tests 02-12:**

| Symptom on the real chip | Cause | Fix |
|---|---|---|
| Freeze after the x87 test | The DOS spike's IRQ0 self-test under MS-DOS 7 | `/NV1DRAW` skips it |
| FIFO full, `PGRAPH_INTR_0 = 0x110` | `CTX_CONTROL` had CHID invalid (`0x10000000`), so the first method raised CONTEXT_SWITCH | `CTX_CONTROL = 0x10010000`; on a switch, reload the patch, then ack |
| FIFO full again after the ack | initGr_'s `MISC = 0x07000100` turns the FIFO port off | Port back on |
| Every method runs (CACHE1 drains), no pixel anywhere in VRAM | `MISC` bit 4 (`DMA`, nv1_ref.h) left off. NVRM ends every patch load with **`MISC = 0x07000111`** (FIFO, DMA and FLOWTHRU on); the VGA BIOS leaves `0x0f000111` | `MISC = 0x07000111` |
| Monitor stays on VGA text | Only `PRM_IGNORE` was written | NVRM's full mode set (below) |
| Puller stops after a RAMHT lookup fails (`PULL0 = 0x10`), native12 | The mode set (PFB config) scrambles RAMIN: native14 read RAMHT back as `0xfffffdfd…` after it | Write the objects after the mode set, as NVRM does |
| Rectangle and fill drawn (first pixels, 2026-11-03, native14), then the FIFO fills at the QTM's `SubdivideIn`: `INTR_0 = 0x101`, `INTR_1 = 1`, `TRAPPED_ADDR = 0xe0300`, `TRAPPED_DATA = 0x01000000`, GET already past the `0x300` | `SetColorFormat` (0x300) is an RM **software method** on the drawing classes: PGRAPH traps it (INTR_0 bit 0 → INTR_1 bit 0) and stops until the RM acks. The rectangle's own 0x300 was consumed by the channel switch, which is why it drew | Service the trap like `classSoftwareMethod_`: the format lives in the object's context bits 12:9 (already R5G5B5 for us), so ack `INTR_1` then `INTR_0` and put `MISC` back to `0x07000111` (native15) |
| Fill reads back `0xfc00` for red `0x7c00`, `0x8008` for `0x0008` | The chip sets bit 15 (the X of X1R5G5B5) on a solid fill; the emulator leaves it 0 | Compare colours with bit 15 masked |
| native16: the first bind's RAMHT lookup fails (`PULL0 = 0x10`) right after RAMHT was written and read back correct; then RUNOUT (`PFIFO_INTR_0 = 0x10`); the next run reads free = 0 with an empty cache | **RAMIN lives in VRAM**: the 2 MB clear through PDFB between the RAMHT write and the binds wiped it (RAMHT then read as zeros). The runout came from four cached free-count budgets, one per subchannel, for the one CACHE1 queue; the runout state outlived the run (the chip is not reset between DOS runs) | Clear only the two buffers (native17); one free budget per channel; bring-up empties RAMRO (`RUNOUT_PUT = RUNOUT_GET = 0`) and acks PFIFO before the cache goes back on. The emulator keeps RAMIN apart from VRAM and never saw any of this |

**Native15 on Carc's NV1 (2026-11-03): 20/20, rectangle, QTM checkerboard and BTM gradient all
drawn.** What its log settled:

- `TRAPPED_ADDR` = **hardware class in bits 20:16, method in bits 12:0** (`0xc0304`, `0xe0300`,
  `0xd0300` for the RECT, QTM and BTM); the subchannel is not in it. At a context switch it
  read `0xc0000` with `TRAPPED_DATA` = the new `CTX_SWITCH` value.
- The method that raises the channel switch is **consumed**: the rectangle's `0x300` never ran
  (harmless, the context already said R5G5B5). The next method after our switch ack, the
  rectangle's `SetColor` (`0x304`, data 8), **also trapped as a software method**, and after
  the ack the colour was in effect; the later `0x304` (red) did not trap. Whether that is "the
  first method after a switch traps" or something about `0x304` is open; acking works either way.
  The emulator re-pulls the switched method instead and does not trap the `0x304`.
- The chip sets bit 15 on texture output too (`0xffff`, `0x83e0` for white and green texels),
  not only on fills.
- RAMHT read back as all zeros after the mode set this time (`0xfffffdfd…` in native14): RAMIN
  is simply not readable across a PFB reconfiguration; write the objects afterwards.

The 86Box model ignores the `MISC` DMA bit and the canvas, and starts with channel 0 current, so it drew in all of these states.

**Native16 = `ASCENT.EXE /NV1FLY` (2026-11-03, emulator only so far):** Descent's level flown as
QTM quads through channel 0 at 640x480x15, double-buffered (`platform/dos/src/fly.rs`, the
sequence per quad in `platform/dos/README.md`). It rests on these claims the real chip has **not**
confirmed yet; Carc's next log (`NV1LOG.TXT`) says which hold:

| Claim | Where it shows in the log |
|---|---|
| The 640x480 timing (`nv1_mode::for_lines`) gives a stable picture on the STG1764 | the monitor; `/NV1DRAW /480` first |
| Context bits 12:9 = 5 draws into the second buffer at `0x100000`, and `PFB_START` = `0x100000` shows it (W1, W13) | a picture at all after the first flip: otherwise every other frame is black or the same buffer |
| An A1R5G5B5 object (context bit 13, `SetColorFormat 0x01100000`) leaves A = 0 pixels alone on the plain patch 0x17 (no ITV in between) | grates and door frames: see-through or black boxes |
| `SetColorFormat` on each of the four objects traps once, then no more traps per frame | `tr` stays at 4 in the frame lines (the emulator: 3 at bind, 1 on the first frame) |
| Binding a different object on another subchannel raises no context switch within channel 0 | `sw` stays at 1 (the first method's switch) |
| PTIMER runs without NVRM's init at 1 ns per count | `clock:` line: PTIMER within 25% of the 8254, else the 8254 is used |
| The vblank bit comes every frame | `vblank timeouts` 0 in the summary |
| A DPMI IRQ1 hook is safe on MS-DOS 7 (the spike's IRQ0 hook froze it) | keys move the ship; `/kbbios` is the fallback |
| The PCI write rate into VRAM/the FIFO (§H.2 #6; doc figure ~20 MB/s) | `PCI:` line; the emulator reports 108 MB/s, so its frame times are not a prediction |

**Native17 on Carc's NV1 (2026-11-03, `reference/nv1-native17-carc.txt`): flew.** 452 frames in
58 s, 1 context switch (the first method), 4 traps (one `SetColorFormat` per object), no stalls,
both buffers shown, the IRQ1 hook fine on MS-DOS 7. Settled: the 480-line timing, the second
buffer through context bits 12:9 = 5 at `0x100000`, the alpha object, PGRAPH's vblank bit every
frame, that RAMIN lives in VRAM (3e697c1), that **PTIMER does not run without NVRM's init** (the
8254 is used), PCI raw writes 21 MB/s (12 MB/s the run before). Per frame 128 ms = render 5,
patch setup 9, resample 34, texel stream 37 (87 K dwords = 346 KB: **9.4 MB/s effective into
the FIFO against 21 MB/s raw**, so the chip or the free-count polling, not the PCI write, bounds
the stream), flip 0-16.

**Native18 adds** (emulator only so far): on-screen counters through the rectangle class,
a resample cache keyed on the patch's texture mapping (standing still: no resample at all),
free-count wait accounting in the stream (`waits`/`spins`/re-reads per patch and a verdict line:
if the waits dominate the chip is the limit and the texel budget the lever), `/burst`, heap
accounting (peak 7.2 MB, 1.4 MB after the loaded bytes are dropped: 16 MB machines fit),
`/density:N`, `/320` (320x240 from the 480 set with PFB_CONFIG_0 bits 20 and 24, UNVERIFIED:
nv1_ref.h names `SCANLINE_DUPLICATE` and `PCLK_VCLK_RATIO` but not their values), `/light:N`
and `/swim:PX` split rules. What to watch in Carc's native18 log: the stream verdict line, the
cache hit rate while flying, whether `/320` gives a picture at all, and the counters' digits
(rectangles after the quads, on both buffers).

**Native19 = `ASCENT.EXE /PLAY` on the NV1 (emulator only so far):** the whole game. The
screens go to buffer 0 through PDFB (`screen.rs`), the levels through the QTM renderer
(`nvview.rs`: mine with the doors' current frames, objects as fanned QTM quads, the HUD as
32x32 A1R5G5B5 tiles through the alpha object after the scene, the counters, a flip into the
buffer not shown). New on the chip's side, none of it verified on silicon: texels through
the alpha object every frame (HUD tiles: A = 0 over the scene), screen-aligned quads whose
nine points are exactly on the pixel grid, the flip reading `PFB_START` back to pick the
buffer after a menu's PDFB copy, and 700-1400 quads a frame (the light-step rule with
robots in view) against native17's 450. Emulator (dos-sys VM): 109 ms per frame average,
743 patches and 431 texel KB, 12 object faces; HUD composes cost 3.8 ms each, 20 in 414
frames.

**Native20 = feature parity with the Win95 build (emulator only so far; multiplayer out):**
cockpit mode by default (F3), the exit sequence, the automap, and the resolution row. New on
the chip's side, none of it verified on silicon: the user clip (`ABS_UCLIP_*` written like a
patch load) with `CTX_USER_CLIP` (bit 7) in the QTM contexts, the cockpit art copied into both
buffers through PDFB and then 3D drawn over it inside the clip, PDFB writes of the frame's
corner pixels into the back buffer after each frame (91 KB), the surface scene (terrain quads,
sprites, models) and the letterbox clip, the automap's PDFB copy each frame, and the 640x400
(traced) and 320x240 (derived) modes with the 640 pitch. What to watch in Carc's log and clip:
the cockpit's lower third staying intact while flying (the clip holds), the window's corners
drawn (the PDFB struts), the exit sequence's stage lines and the surface, the automap page,
and whether 640x400 / 320x240 give a picture.

**Native21 on Carc's NV1 (2026-11-06): `CTX_USER_CLIP` as we set it up draws nothing.** With
bit 7 in the QTM contexts (`0x4e8097` and friends, patch config `0x17`) and `ABS_UCLIP_*`
written as 0..640, 0..480 with the patch state, the chip accepted every patch (no trap, no
interrupt, FIFO drained, normal stream rates) and left the frame black; the RECT objects
without the bit drew the counters over it. `/NV1FLY` (clip never rewritten) and `/PLAY`
(rewritten per mode through `set_uclip`) behaved alike. So either the registers do not mean
what the model assumes, or more state belongs to a stencilled patch than the four registers
(the HAL's own bit-7 context is `0x014E80B0`: patch config `0x10`, not the plain `0x17`).
Not yet known which; the way to find out is to log what NVRM writes when the HAL draws, in
the emulator. Native22 goes back to native17's plain contexts, clips in software, reads
`ABS_UCLIP_*` back into the log, and samples each logged frame from VRAM (`check f1:`).
`/UCLIP` keeps the old path for experiments.

**Patch load (NVRM, after channel open):**

```
MISC 0x01000000 (port off), 0x04000100 (flow-through)
CTX_SWITCH 0x007f0000, CTX_CONTROL 0x10010102, MISC 0x01000001
MISC 0x04000100
CANVAS_MIN 0, CANVAS_MAX 0x1fff1fff, CLIP_MISC 0, XY_LOGIC_MISC1 (0x400644) 0, ROP3 0xcc
MISC 0x01000000, INTR_1 / INTR_0 ack, MISC 0x07000111
```

initGr_ also zeroes `PGRAPH_DMA` (`0x400680`) and `PGRAPH_NOTIFY` (`0x400684`), and NVRM runs with interrupts enabled (`PGRAPH INTR_EN_0 = 0x11111111`). It writes `PRAM_CONFIG = 3`, but our config 0 RAMHT works on the real chip.

**Mode set (DOSDEMO's 640x400x15).** 400 writes plus a palette load, kept in order in `platform/dos/src/nv1_mode.rs`:

- STG1764 RAMDAC through the index port: index low at `0x609010`, high at `0x609014`, data at `0x609018`. PLL registers `0x10`-`0x1b`; mode registers `0x0c`-`0x0e`, `0x1c`, `0x20`, `0x50`-`0x59`; `0x04`/`0x05`.
- A grey palette ramp: index `0x609000` = 0, then R = G = B = i for i in 0..256 at `0x609004`. In 15 bpp it is the gamma table, so without it the screen stays black.
- `PRM` `0x6c0140` / `0x6c1f00` / `0x6c0200` = 0, then `IGNORE_0/1 = 0x33333333`.
- PFB: `0x6000c0`, `PFB_CONFIG_0 = 0x1210` (640, 16 bpp, second buffer), timings `0x10/0x60/0x30/0x280` horizontal and `0xc/2/0x23/0x190` vertical, then `0x6000c0 = 0x00320000` and the `0x600040`/`0x600080` sequence.
- It double-buffers by toggling `PFB_START` between 0 and `0x100000` each frame.

For 640x480 use the same pixel clock (25.175 MHz) with vertical `10/2/33/480` (`nv1_mode::for_lines`: the four PFB vertical registers swapped, everything else, RAMDAC included, as traced for 640x400). `ASCENT.EXE /NV1DRAW /480` and `/NV1FLY` use it; the 86Box model shows the full 480 lines (2026-11-03). **Not yet run on the real chip**: the STG1764 may need other register values for the 525-line frame.

---

## F. PAUTH / DRM: resolved as optional [SDK, DRV]

- **NVTR calls it "optional authentication"** (pdf 12, 69).
  - The 128-bit `password` field (USER `+0x20`) holds a 16-bit app serial plus a 64-bit app password; the other bits are zero (pdf 45).
  - **The check runs only if the application writes the password.** A wrong password enters "security breach mode": performance drops substantially and "noise increases". Only a power cycle clears it (pdf 45, 51, 69).
  - Implemented in Rev B (pdf 216).
- `NV_CHIP_ID.GetChipToken` (method `0x308`) DMAs out the 64-bit token for app serial 0 (pdf 69-70). The RM reads `PAUTH_CHIP_TOKEN` once at init (`initMc_` +0x382) [DRV].
- **No driver or SDK library writes `PASSWD` (`0x605800+`), RAMPW (`0x606000+`) or `USER_PW`.**
  - Searched: every NVRM, NVLIB, nvdd32, NVINIT and RM.EXE version, plus `DOSDEMO.EXE`.
  - No auth, password or encrypt strings. "SkipProtection" and "TimingChecksum" in `NVRM.VXD` are VGA/timing-related [DRV].
- The EEPROM read (`initMapping_` +0x9B3) checks only byte 0x7F == `0x4E` and byte 0x7E bit 3 (the PCI bus-master bug flag) [DRV].
- **Rule: never write `password`, `PASSWD`, RAMPW or `USER_PW`.** Rendering is not gated. Optionally log `PAUTH_DEBUG_0` bit 0 (`0x605080`, breach latched) in the 86Box model and in bare-metal tests.
- NVPlay's `NV1_BreachSecurity` deliberately trips this. Don't run it on the NZ card.

---

## G. Minimal bare-metal bring-up (DOS fallback / 86Box test vector)

```
 1 [NVP/DS] PCI BIOS find 0x104A or 0x10DE : 0x0009 -> BAR0 (re-read after writing; default 0xCC000000)
 2 [NVP]    DPMI 0800h map 32 MB; read PMC_BOOT_0, PFB_BOOT_0, PAUTH_DEBUG_0 (abort if bit 0 set)
 3 [DRV]    PMC_ENABLE=0xFFFFFFFF; PRAM_CONFIG_0 (0x602200)=0 (12 KB RAMIN; never 2)
 4 [DRV]    PGRAPH init per §E.5; PFIFO init per §E.4; open channel 0 (PUSH1=0, CTX0..7=0, PULL0=PUSH0=1)
 5 [DRV]    for each object: RAMHT[hash(handle,0)*2+i] = {handle, ctx | 0<<24} with ctx per §E.3
            (device 0x5E QTMB, PATCH_ID|PATCH_CONFIG 0x17|COLOR_BUFFER); load ROP/beta/canvas/clip directly
            with MISC flow-through (§E.5)
 6 [SDK]    USER sub0: object=handle; 0x300=0x01000000; 0x304=0x88880066 (64x64);
            0x350+4i=(y12.4<<16)|x12.4 for CP0..8 (column-major, §B.4); 0x380..0x390 betas;
            then 2048 dwords of RGB555 texel pairs to 0x400 (poll free&0x7F, budget ≤124 B)
 7 [DRV]    service PFIFO_INTR_0 CACHE_ERROR yourself (software methods: Gray-code GET advance, §E.4)
 8 [REF]    verify: PDFB readback, PGRAPH_INTR_0/1, TRAPPED_ADDR/DATA 0x4006A8/AC, RAMRO 0x650000
```

---

## H. Open questions and RE plan

### H.1 Resolved by this pass

| Old # | Question | Answer |
|---|---|---|
| 1 | PAUTH gating | Optional, triggered only by writing a password (§F) |
| 2 | Texel input | Packing, order, size encoding and formats resolved (§B.2-B.4) |
| 3 | Context word | `PATCH_CONFIG`, `COLOR_BUFFER` and RAMHT dword1 decoded (§E.3-E.4) |
| 7 | Beta | Blend factor; S1.15 per CP and S1.31 global formats resolved. Polarity remains open (H.2 #1). |
| 8 | Transparency | Alpha formats with A = 0; the chroma key via context bit 5 + `PGRAPH_CHROMA` (§B.6) |
| 10 | Hash, `PFIFO_DEVICE` | Hash known; `DEVICE` is unused (§E.4) |
| new | DOS route | Static `NVRM.LIB`; no TSR (§E.7) |
| new | Fullscreen | DirectDraw route (§A.4) |

### H.2 Remaining (ranked)

| # | Risk | Question | How to resolve |
|---|---|---|---|
| 1 | High | **Beta polarity:** is β = 1 the texture or the pattern? (NVTR formula vs NVLIBPRG text) | One hardware test (§B.6) |
| 2 | High | Exact hardware QTM evaluation: forward-difference order, texel → pixel coverage rule, edge ownership. Needed for the 86Box model and crack-free tiling. | Hardware readback of small quads (4×4 texture, distinct colours); `nvdd32` 0xBAA1CC10 / 0xBAA1D0A3-0xBAA1D93F; `NVRM.VXD` `grTextureFixup_` |
| 3 | High | DDraw + NV at 640×480×16 on the Edge 3D 2 MB with the 2.30 drivers on OSR2: does it actually work? Is 320×240 + NV possible? | Run the FLIPCUBE sample (`sdk/SAMPLES/NVDDCUBE/FLIPCUBE.EXE`) on the NZ box; then our own test |
| 4 | Med | `nvdd32` midpoint formula: which w (rhw or z), and which endpoint t weights | Ghidra 0xBAA13480 and its callers 0xBAA1CC10, 0xBAA19E30 |
| 5 | Med | RM config keys 0xD2/0xD3/0x1F4 (flip, vblank) and `NvGetHardwarePointers` contents | `x631/NV/NVRM.VXD` (it carries a symbol table: LE debug info at file 0x306BC): `NVCONFIGGET`/`NVCONFIGSET` equivalents, `grWaitVBlank_`, `grVideoSwitchComplete_`, `grCreateVideoSwitch_`, `_displayModeHook`; `NVSYS.DLL` `NVSYSGETHARDWAREPOINTERS` (ord 50) |
| 6 | Med | Real PIO bandwidth into `Color[]` on the target chipset with `rep movsd` | Benchmark (doc figure: ~20 MB/s) |
| 7 | Med | Do host writes to the PGRAPH method windows (`0x4D0000`…) execute? (86Box and bare-metal only) | Hardware test; `NVRM.LIB` `grLoadPatch_` shows only state-register writes |
| 8 | Low | 15/16 bpp DAC programming (bare-metal only) | `NVRM.LIB` `dacLoadWidthDepth_`, `dacCalcPLL_`, `_fbTimingTable`, `stateFb_` |
| 9 | Done | `SetColorFormat` is a software method on the drawing classes: the real chip traps it and waits for the ack (Carc's NV1, native14, 2026-11-03) | — |

### H.3 Disassembly targets (priority)

1. **`x631/NV/nvdd32.dll` (PE, base 0xBAA00000), the D3D UV → forward-quad logic:**

   | Address | What |
   |---|---|
   | 0xBAA1CC10 | QTMB emitter |
   | 0xBAA1D0A3-0xBAA1D93F | 4×4 sampler / texel loop |
   | 0xBAA13480 | Perspective midpoints |
   | 0xBAA173A0, 0xBAA19E30 | Triangle → quad merge |
   | 0xBAA14200 | BTM path |
   | 0xBAA1B5A0, 0xBAA13280, 0xBAA1B3F0 | Area and distortion tests |
   | 0xBAA04300 | ~180-object patch graph |
   | 0xBAA11FA0 | `RenderPrimitive` |
   | 0xBAA11D70 | `RenderState` |
   | 0xBAA01390 | `Flip` |

   Anchor strings: `nvd3d.ini` keys at file 0x271A4.
2. **`x631/NV/NVRM.VXD` (LE, symbols present):**
   - `grTextureFixup_`;
   - the config-key dispatch (0xD2, 0xD3, 0x1F4);
   - `grWaitVBlank_`, `grVideoSwitchComplete_`, `_displayModeHook`, `fbLoadConfig0Register_`, `set_fb_depth_`, `osWriteEeprom_`.
3. **`sdk/LIB/NVRM.LIB` (OMF, symbols present), for 86Box fidelity:**
   - `grUpdateRenderExtents_`, `grSetCanvasRect_`, `mthdSetColorFormat_`;
   - `stateFb_`, `fbCalcScreenMemSize_`, `_fbTimingTable`, `dacLoadWidthDepth_`.

---

## I. SDK and driver inventory

### I.1 SDK 1.50 (`sdk/`)

| File | Contents |
|---|---|
| `DOCS/NVTR.PDF` (224 pp) | **Authoritative spec.** Ch.1 architecture, channel, FIFO, notifiers, patchcords, authentication; Ch.2 types and colour formats; Ch.3 every class (TM at pdf 140-172); Ch.4 Rev A02 vs Rev B differences (pdf 215-217) |
| `DOCS/PROGGUID.PDF` (65 pp) | "Programming NV" v0.4 (Jun 1995): NvOpen, object creation, RM role, FIFO strategy, PIO numbers |
| `DOCS/NVLIBPRG.PDF` (223 pp) | NVLIB architecture, patch diagrams per primitive, function reference, texture model |
| `DOCS/TECHOVER.PDF` (56 pp) | Forward vs. inverse mapping, BTM vs. QTM theory, performance |
| `DOCS/OVERVIEW.PDF` (22 pp) | DOS/Win95 porting checklist, double-buffer memory, fullscreen-by-maximise |
| `DOCS/USERGUID.PDF` (32 pp) | RM 2.0 notes: DirectDraw coexistence (pdf 8-11), **DOS RM (pdf 21-23)** |
| `DOCS/RELEASE.PDF` (9 pp) | 1.50 features (per-vertex transparency, lit textures, Gouraud), RM bug list |
| `DOCS/UMAOV.PDF` (30 pp) | Short form of NVTR Ch.1; nothing unique |
| `INC/NV32.H` | Every class's method struct, colour formats, subdivide constants, `NvControl`, `NvNotification` |
| `INC/NVWIN32.H`, `NVW32EXT.H` | Win32 API (`NvOpen`/`NvClose`/…), OS name strings |
| `INC/NVVIDMOD.H` | `NvRequestVideoMode` and its codes |
| `INC/NVLIB.H`, `NVMACROS.H`, `NVUTYPES.H` | NVLIB API, `nvLib_3DV` (x, y, z, float w, u, v, beta), packing macros |
| `SRC/NVLIB/` | NVLIB source: `NVIO.C` (open, objects, DDraw switch), `DBPIPE.C`, `BLEND.C`, `CLIP.C`, `B/QTMQ*.C` (quads), `EQTM*.C` (perspective midpoints), `QTMDIV.C` (div LUT), `SBQTM.C` (surface split), `TRIWARP.C`/`B/QTMT*.C`/`B/QTMCT*.C` (triangle resample), `DIRDRAW.C`, `CMAP.C`/`HWCMAP.C`, `NVLIBDOS.MAK` |
| `LIB/NVRM.LIB` | **DOS resource manager**, 53 Watcom OMF modules with symbols (FIFO, GR, FB, DAC, MC, DMA, AU, CLASS, DOS4GW os/nvapi/nvsys) |
| `LIB/NVLIBDOS.LIB`, `NVLIB.LIB` | NVLIB for DOS / Win32 |
| `LIB/NVW32*.LIB`, `NVVM*.LIB` | Import libs for `NVAPI.DLL` / `NVVIDMOD.DLL` (MS and Watcom) |
| `SAMPLES/` | `TUTORIAL/NVDIRECT.C` (raw object creation), `NVDDCUBE` (**DDraw fullscreen + NV**), `QUADTEX`, `3DVIEW`, `SHAPES`, `NVLIBTST` (all NVLIB primitives), `DOSDEMO` (DOS4GW + NVRM.LIB), `GPDMA`, `ROTAVI`, `SEGAGP` |

### I.2 Drivers

| Set | Key files (version) | Notes |
|---|---|---|
| `cd402/DRIVERS/` (v1.0, Oct 1995) | `WIN95/NVRM.VXD` (157 KB), `NVRM.EXE` 1.20, `NVDISP.DRV` 1.21 (modes 640×400 / 640×480 / 800×600), `NVAPI.DLL` v3.10, `NVSYS.DLL`, `NVVIDMOD.DLL` v3.10, `NV.VXD`, `NVMM.DRV`; `DOS/RM.EXE` 1.20 (audio), `NVINIT.SYS` 1.21, `NVADVISE.EXE`, `MIXER.EXE` | **No DirectDraw HAL** |
| `x190x/NV/` (FCS 2.00, Mar 1996) | `NVRM.VXD` (209 KB), `NVDD32.DLL` (55 KB, DirectDraw only), `RM.EXE` 2.00 | Supports NV-on-DDraw |
| `x631/NV/` (v2.30, Sep 1996) | `NVRM.VXD` (223 KB, "RM v0.40", symbols), `nvdisp.drv` 2.21 / 4.02.244 (adds 320×200, 320×240, 512×384, 576×432), **`nvdd32.dll` (176 KB, DDraw + D3D)**, `nvapi.dll` (+ ordinals 35-42), `nvvidmod.dll` 4.05.0.400 (+576×432), `RM.EXE` 2.30 (audio), `NVINIT.SYS` 1.28 (+DDC), `NVXMS.SYS` (Hangul BIOS fix), `NV1DISP.INF`, `NV1MM.INF`; `DRIVERS/DOS/BXXX.COM` (EMS/XMS provider) | **Recommended driver set** |

`f402` turned out to be the same v1.0 CD as `cd402`; only its `DRIVERS/` folder was extracted (to `f402_extracted`). The CEK 1.22 extraction (`archiveorg/cek/x/`) had only `NVMM` and PDFs, and those describe only windowed demos.
