# NV1 audio engine (PAUDIO): bare-metal recipe for one PCM voice

Goal: a Rust DOS program with no resource manager plays one 16-bit PCM voice (22050 Hz, mono
or stereo) whose samples sit in VRAM, through the NV1 audio engine to the card's line out; then
a ring buffer the software mixer (`platform/dos/src/sound.rs`, `ascent_audio`) refills.

Conventions are those of [programming-model.md](programming-model.md): BAR0 offsets, 16-byte
RAMIN "units", the same evidence tags, plus:

| Tag | Meaning here |
|---|---|
| **[DRV]** | `NVRM.LIB` 1.50 (the DOS resource manager) disassembled from the OMF library; `module:function+off`. |
| **[RMX]** | `x631/NV/RM.EXE` 2.30 (NVIDIA's DOS SoundBlaster/MIDI emulator, 16-bit, drives PAUDIO without the FIFO); offsets are load-image offsets (file offset − 0x400). |
| **[TRACE]** | `emu/vm/nv1/w95dx5/out/trace.txt`, NVRM.VXD's BAR0 writes in the emulator. |
| **[REF]** | Register and bit names from `nv1_ref.h`. |
| **[SDK]** | NVTR / NV32.H / NVLIB sources, paraphrased. |
| **[INF]** / **[UNVERIFIED]** | Inference / not established; what would settle it is stated. |

Nothing below has run on silicon. The two NVIDIA programs that drive this engine agree with
each other wherever they overlap, which is the basis for the recipe.

---

## 1. What the engine is

- **Software classes, hardware lists.** Every audio class in the SDK (38 `AUDIO_TO_MEMORY`,
  39 `AUDIO_FROM_MEMORY`, 40 `AUDIO_NOTE_FROM_MEMORY`, 41 `MIXER`, 42 `ENVELOPE`, 43 `TREMOLO`,
  44 `CONTEXT_TIME`, 45 `SINK`, 46 `SOURCE`, 47 `PATCHCORD_AUDIO`; `NV32.H:1191-1375`) is an
  RM **software object**: its methods trap to the RM, which writes **instances in RAMIN** and
  three **list-head registers**. The hardware walks three singly linked lists of instances:
  `ROOT_INPUT` (record voices), `ROOT_OUTPUT` (`AUDIO_FROM_MEMORY` voices) and `ROOT_NOTE`
  (`AUDIO_NOTE_FROM_MEMORY` voices) [DRV `ausetup.c:auInitXferOut_+0x2B0`,
  `au.c:auAddOutZombieList_+0x6B`; RMX 0x4464, 0x1119].
  **The FIFO, RAMHT and PGRAPH are not involved.** A bare-metal program writes the instance
  and the root register itself; RM.EXE does exactly that.
- **Mixer, envelope, patchcords and sinks have no hardware instance.** The RM folds them into
  two 16-bit gain fields of the voice instance (left/right) and the engine has exactly two
  outputs, left and right of the codec [DRV `aumethd.c:mthdSetInputGain_`, `auval.c:
  auValidatePatchcord_`; §4.2].
- **Output is an external WSS-class codec** (AD1848/CS4231 register set: index register with
  INIT/MCE bits, 16 or 32 indirect registers) reached through the `PAUDIO_CODEC` window; the
  NV1 pumps samples to it in PIO mode and the codec's master clock comes from the **STG1764
  RAMDAC's second PLL** (indices 0x14-0x17) [DRV `codecsta.c`, `dacstate.c`; RMX 0x6f87-0x70e4].
  Which codec part a given Edge 3D carries is [UNVERIFIED]; the RM probes two variants (§3.3).
- **Sample data** comes either through a **DMA context** (page table in RAMIN, bus-master reads of
  host memory, `PDMA_AU_*`) or **directly from VRAM** (RM.EXE's MIDI sample set lives in VRAM at
  `0x8C000`-`0xE0000` and `0xF2000`-`0x200000` and is played with no DMA context; §5).

## 2. Registers

### 2.1 PAUDIO (`0x300000`) [REF names; values DRV/RMX]

| Offset | Name | Bits / use |
|---|---|---|
| `0x3000C0` | `GREEN_0` | bit 0 CODEC, bit 4 AUDIO, bit 8 APUMP enables. RM: 0 then `0x111` [DRV `stateCodec_+0x78`]. RM.EXE: 1 during the codec probe, `0x110`, then `0x111` [RMX 0x6f76, 0x72c7]. |
| `0x300100` | `INTR_0` | bit 0 NOTIFY, bit 4 OVERFLOW; write 1 to clear. |
| `0x300104` | `INTR_1` | bit 0 SYNC, bit 4 IDLE, bit 8 NEAR_BUSY, bit 12 TOO_BUSY. |
| `0x300140` | `INTR_EN_0` | RM: `1` (NOTIFY) [DRV `stateAu_+0x1D6`]. |
| `0x300144` | `INTR_EN_1` | RM: `0x1100` normally, `0x1110` while an instance is being retired [DRV `stateAu_+0x1E5`, `auAddOutZombieList_` tail]. RM.EXE: `0x1000`. |
| `0x300200/204/208` | `BLOCK_NEW / ENGINE / PUMP` | bits 7:0 LENGTH, 13:12 RATIO (0=1x,1=2x,2=4x,3=8x). RM writes all three = `0x107F` for a 22050 Hz engine (codec at 44.1 kHz), `0xFF` for 44100 [DRV `stateAu_+0x144`, `stateCodec_+0x258/+0x27D`; TRACE 1220-1222 shows `0xFF` under Win95]. RM.EXE writes only `BLOCK_NEW` = `0x107F` or `0x7F` by a VBIOS board word [RMX 0x7289]. |
| `0x300400` | `NEAR_MARK` | bits 7:0. RM: `0x20`, adapted 0x10..0x80 by the ISR; RM.EXE: `0x40`. |
| `0x300410` | `SAMPLE_COUNT` | bits 7:0 VALUE, bit 8 BUFFER (read-only diagnostic). |
| `0x300500 + 16·i` | `CODEC(i)` | i=0 index/address register (bit 7 INIT busy, bit 6 MCE), i=1 indexed data, i=2 status, i=3 PIO data. Only the low byte is used. |
| `0x300600/610/620` | `CACHE_ANALOG/INPUT/OUTPUT` | ch0 15:0, ch1 31:16 (diagnostic). |
| `0x300800/804/808` | `ROOT_INPUT / OUTPUT / NOTE` | bits 15:0 = RAMIN unit of the first instance of each list; 0 = empty list. |
| `0x30080C` | `USAGE` | bits 15:0 engine load (diagnostic). |
| `0x300980` | `TERMINATION` | RM and RM.EXE write 0. |
| `0x300A08` | `CONTEXT` | bits 15:0 INSTANCE (current instance, diagnostic). |

`PMC_ENABLE` (`0x200`) bit 0 = PAUDIO, bit 4 = PDMA; `PMC_INTR_0` (`0x100`) bit 0 = PAUDIO
pending [REF]. Our bring-up already writes `PMC_ENABLE = 0xFFFFFFFF`.

### 2.2 PDMA audio side (`0x100600`) [REF; DRV]

| Offset | Name | Use |
|---|---|---|
| `0x100108` / `0x100148` | `AU_INTR_0` / `AU_INTR_EN_0` | bits 0 INSTANCE, 4 PRESENT, 8 PROTECTION, 12 BUS_ERROR. RM's `dmaService_` acks with `0xFFFFFFFF`; RM.EXE sets EN = 0. |
| `0x100600/604/608` | `AU_CONTROL / LIMIT / TLB_PTE` | the cached DMA context (same layout as the instance, §4.3). |
| `0x100610` | `AU_CHANNEL` | bit 0 ACCESS. RM writes 1 at audio load and 0/1 around a context change [DRV `stateAu_+0x1A9`, `dma.c:dmaAllocInstance_+0xE4`; TRACE 1227]. |
| `0x100614/618` | `AU_STATUS_0/1` | state bits (diagnostic). |
| `0x100680` | `AU_INSTANCE` | the DMA instance the engine has cached; RM clears it when that instance is rewritten. |

### 2.3 Codec indirect registers the RM touches (AD1848 numbering) [DRV `codecsta.c`]

| Index | Meaning (datasheet names) | RM value |
|---|---|---|
| 0,1 | left/right ADC input control | from the mixer panel (ignore) |
| 2,3 / 4,5 | aux1 / aux2 input gain | `0x80` = mute |
| 6,7 | left/right DAC attenuation | `0x80` mute during setup, `0` (0 dB) to play |
| 8 (as `0x48`, MCE set) | clock and data format | `0x5B` = 16.9344 MHz source ÷384 → 44.1 kHz, stereo, 16-bit linear; `0x5E` = 24.576 MHz ÷512 → 48 kHz. RM.EXE uses `0x57` = 16.9344 MHz ÷768 → 22.05 kHz, stereo 16-bit [RMX 0x7135]. |
| 9 (as `0x49`) | interface config | `0xCB` = playback+capture enable, auto-calibrate, **PIO** playback and capture |
| 0xB | test/initialisation | wait while bit 5 (ACI, autocalibration) is set |
| 0xC | mode/ID | bit 6 = MODE2 for the probe (§3.3) |
| 0xD | loopback | 0 |
| 0x16, 0x1A | CS4231-only registers | probe only |

## 3. Bring-up: what the RM writes, in order

Precondition: our existing bring-up (§G of programming-model) has done `PMC_ENABLE = 0xFFFFFFFF`
and the mode set. The traced mode set in `nv1_mode.rs::BEFORE_PALETTE` **already programs the
audio PLL** (RAMDAC `0x14..0x17` = `0x0A, 0x38, 0x01, 0x04`), which is `stateDac_`'s choice for
codec type 0 [DRV `dacstate.c:stateDac_+0x36D-0x355`]. Step 3.3 may change it.

### 3.1 Engine state (`stateAu_` load) [DRV `austate.c:stateAu_+0x130-0x1EC`; TRACE 1219-1231 identical]

```
TERMINATION 0x300980 = 0
BLOCK_NEW/ENGINE/PUMP 0x300200/204/208 = 0x107F      (engine 22050 Hz with codec at 44.1 kHz)
NEAR_MARK 0x300400 = 0x20
ROOT_INPUT/OUTPUT/NOTE 0x300800/804/808 = 0
PDMA_AU_CHANNEL 0x100610 = 1
INTR_0 0x300100 = 0xFFFFFFFF ; INTR_1 0x300104 = 0xFFFFFFFF   (ack everything)
INTR_EN_0 0x300140 = 1 ; INTR_EN_1 0x300144 = 0x1100
```

Polling design: leave `PMC_INTR_EN_0` = 0 and read `PAUDIO_INTR_0/1` directly; the enables
above only gate the PMC summary bit.

### 3.2 Codec (`stateCodec_` load) [DRV `codecsta.c:stateCodec_+0x5D-0x3D6`]

Each "idx ← v" is: wait until `CODEC(0) & 0x80 == 0` where the RM waits (marked *w*), write the
index byte to `0x300500`, delay 1 ms, write the data byte to `0x300510`, delay 1 ms (the RM
delays 1 ms after every byte).

```
GREEN_0 = 0 ; GREEN_0 = 0x111
w idx 6 ← 0x80 ; idx 7 ← 0x80 ; idx 2 ← 0x80 ; idx 3 ← 0x80 ; idx 4 ← 0x80 ; idx 5 ← 0x80 ; idx 0xD ← 0
w idx 0x48 ← 0x5B            (0x5E if the engine is to run at 48 kHz)
w idx 0x49 ← 0xCB
w idx 0x0B ; wait while CODEC(1) & 0x20     (autocalibration)
w idx 6 ← 0 ; idx 7 ← 0                     (DAC unmuted)
  [codecLoadInputs_: idx 0,1,2,3,4,5,0xD from the mixer panel; not needed for playback]
  idx 0x0C (index only, MCE clear)
```

RM.EXE's variant differs in rate (`0x57`), adds board-specific tweaks from a VBIOS table and
ends with `GREEN_0 = 0x110` then `0x111`, `TERMINATION = 0`, `PDMA_AU_INTR_0 = ~0`,
`PDMA_AU_INTR_EN_0 = 0`, and zeroes `0x100604/608/618/620/630` [RMX 0x7120-0x7337].

### 3.3 Codec-type probe and audio PLL [DRV `stateCodec_+0x4BD-0x765` (init), `stateDac_+0x26E-0x4AA`; RMX 0x6f76-0x70e4 identical]

Done once with `GREEN_0 = 1` (codec clock only):

1. `idx 0x0C`: data |= `0x40` (MODE2 on).
2. `w idx 0x1A`; read `CODEC(0)`: if bit 4 is set (the index register holds 5 bits, so a 32-register
   codec), `idx 0x16` and read the data: type = 1 if it equals `0x1F`, else 0. If bit 4 is clear,
   type = 0.
3. `idx 0x0C`: data &= `~0x40`.
4. RAMDAC PLL for the codec clock, through the index ports `0x609010` (index), `0x609014` (0),
   `0x609018` (data), 1 ms between registers:
   - type 0: `0x14 ← 0x0A`, `0x15 ← 0x38`, `0x16 ← 0x01`, `0x17 ← 0x04` (what `nv1_mode.rs` already writes);
   - type 1: `0x14 ← 0x08`, `0x15 ← 0x41`, `0x16 ← 0x01`, `0x17 ← 0x04`;
   - 48 kHz engine: the type-0 values.
   The output frequency those encode is [UNVERIFIED] (STG1764 PLL formula); the codec's own
   register 8 selects the 16.9344 MHz input, so the PLL presumably makes 16.9344 MHz.

On the emulator the probe returns type 0 (the traced mode set's values). Carc's card may be
type 1: run the probe and log it.

### 3.4 RM.EXE's additional init [RMX 0x6ee0-0x6f62]

`PMC_ENABLE |= 0x01010000` (PRM and PFB; PAUDIO is already on), `ROOT_* = 0`, `BLOCK_NEW = 0x7F`, `INTR_EN_0 = 1`, `NEAR_MARK = 0x40`,
`INTR_EN_1 = 0x1000`, `INTR_0 = 0x11`, `INTR_1 = 0x1111`, then the codec.

## 4. Instances in RAMIN

### 4.1 Where

The RM carves VRAM for RAMIN (`stateFb_+0x1BF`): with `PRAM_CONFIG_0 = 0` the fixed
structures take bytes `0..0x3000` of PRAMIN and free instance memory starts at **unit 0x300**
(`nvInfo+0xcc`); audio instances come from the upper half of that free area, at most 0x400
units [DRV `fbstate.c:stateFb_+0x1DB`, `austate.c:stateAu_+0x1EF-0x25D`]. RM.EXE, which uses no
FIFO, puts its voice at unit `0x50` and its DMA context at unit `1`, inside what would be RAMHT
[RMX 0x409f, 0x3ee1]. So any 16-byte-aligned RAMIN address works; for us: **unit 0x300
(PRAMIN + 0x3000) or above**, clear of RAMHT (we only use the first 4 KB).

Sizes: `AUDIO_FROM_MEMORY` instance 64 B (4 units), note instance 128 B (8 units), DMA
context 16 B + 4 B per page-table entry + 4 B terminator, rounded up to units
[DRV `stateAu_+0x262-0x57B`, `dma.c:dmaAllocInstance_+0x1B`].

RAMIN is in VRAM (programming-model §E.8): find its VRAM offset before placing the sample
buffer (write a signature through PRAMIN at `+0x3000`, scan PDFB for it, log the offset).

### 4.2 `AUDIO_FROM_MEMORY` ("Out") instance, 16 dwords [DRV `ausetup.c:auInitXferOut_`, `auStartXferOut_`, `auLoadGainOut_`, `auLoadSampleRateOut_`, `auLoadStartTimeOut_`, `au.c:auServicePlayLists_`; RMX 0x4096-0x4470 for the values RM.EXE uses]

| dw | +off | Owner | Contents |
|---|---|---|---|
| 0 | 0x00 | HW | Status. Bits 24/25: toggles the engine flips when it finishes buffer slot 0/1 (a slot is **pending while `dw0.bit24+N != dw7.bit24+N`**). Bits 20/22 (slot 0) and 21/23 (slot 1): completion events, pending while they differ from the same bits of dw3. Bits 16/17: another pair of event toggles the RM acknowledges in dw3 without acting [INF: "slot started"]. Written 0 by both drivers. |
| 1 | 0x04 | HW | **Current position in frames** within the DMA context (or VRAM). RM.EXE reads it for the emulated DMA counter and seeds it with the start position [RMX 0x41c6, 0x441f]. RM writes 0. |
| 2 | 0x08 | ? | RM writes 0; RM.EXE writes `0x10001000` [INF: current (ramped) gain pair, pre-set to unity to avoid a fade-in]. |
| 3 | 0x0C | SW | bits 15:0 = **RAMIN unit of the next instance in the list** (0 = end); bits 16/17 and 20-23 = software's acknowledge copies of dw0's event bits. |
| 4 | 0x10 | SW | **Master gain** `L<<16 \| R`, 4.12 linear amplitude, `0x1000` = unity, max `0xFFFF`. RM: panel master volume; RM.EXE `0x10001000`. |
| 5 | 0x14 | SW | **Sample-rate ratio**, U16.16 = source Hz / engine Hz × adjust. `0x10000` for a 22050 Hz source on a 22050 engine; 0 is rejected and becomes `0xFFFFFFFF`. |
| 6 | 0x18 | SW | **Voice gain** `L<<16 \| R`, 4.12 linear (`SetInputGain × SetOutputGain` of the mixer the left/right patchcord reaches; `0x1000` when unconnected). |
| 7 | 0x1C | SW | **Control.** bit 31: see §5 (VRAM direct, from the note analogue); bit 30 stereo (frames are L,R pairs); bits 29:28 format (0 S16LE, 1 µ-law, 2 A-law, 3 U8); bits 27/26 slot 1/0 **enabled**; bits 25/24 slot 1/0 **ready toggles** (software flips to hand a slot over); bits 19:18 / 17:16 byte offset of slot 1/0's start inside its first frame (0 for aligned buffers); bits 15:0 = start time bits 31:16 (0 = now). |
| 8 | 0x20 | SW | Start time bits 63:32 (RM: PTIMER-based ns since 1970; 0 = immediately). |
| 9 | 0x24 | SW | Slot 0: `notifyDmaInst<<16 \| bufferDmaInst` (RAMIN units of the DMA contexts). |
| 10 | 0x28 | SW | Slot 0 start, in **frames** (byte offset >> log2(bytes per frame)). |
| 11 | 0x2C | SW | Slot 0 end = (start + length) >> shift, exclusive. |
| 12-14 | 0x30-0x38 | SW | Slot 1: DMA instances, start, end. |
| 15 | 0x3C | – | Not written by either driver. |

The buffer protocol (RM `auStartXferOut_`, RM.EXE ISR 0x3f97): to hand slot N over, write
dw9-11 (or 12-14), set dw7 bit 26+N, flip dw7 bit 24+N. Completion of slot N: dw0 bit 24+N has
caught up with dw7 and `(dw0 ^ dw3)` has bit 20+N (and/or 22+N) set. Acknowledge by flipping
those bits in dw3. The RM raises `NOTIFY` (INTR_0 bit 0) for these events; RM.EXE's ISR only
runs its check when INTR_0 bit 0 was set [RMX 0xb10]. Bits 22/23 are acknowledged by both
drivers but acted on by neither [INF: "ended with no next buffer", the API's `NV_BUFFER_GAP`].

Gains are linear: the mixer method handler multiplies two U8.24 gains as 16.16 fixed point and
stores the product >> 4, so API 1.0 → `0x1000` [DRV `aumethd.c:mthdSetInputGain_+0x1B-0x6D`].
The "LinToLog" tables only shape the panel sliders.

### 4.3 DMA context instance [DRV `dma.c:dmaAllocInstance_`; RMX 0x7701-0x775d (identity map of the first 640 KB), 0x8388-0x842b (1 MB of XMS); TRACE 32997-33004 (NVRM.VXD, real PTEs)]

| dw | Contents |
|---|---|
| 0 | bits 11:0 ADJUST (byte offset of the region inside its first page), bit 16 PAGE_TABLE_PRESENT; bit 20 LIMIT32 [REF]. Both drivers write `0x00010000 \| adjust`. |
| 1 | LIMIT = adjust + size (the RM: `(limit+1) + adjust`). |
| 2.. | One PTE per 4 KB page: `physical_page_address \| 3` (bit 0 present, bit 1 read/write), then `0xFFFFFFFF`. |

**The DOS RM never fills its page table**: `os.c:osLockUserMem_` is a stub that stores the
linear address and leaves the PTE array as allocated [DRV `os.c+0x15C`, `dma.c:dmaBeginXfer_+0x92`].
So `NVRM.LIB`'s own audio DMA from host memory cannot have worked; RM.EXE builds real identity
tables. If we ever DMA from host memory under DOS/32A we need physical addresses (identity
below 1 MB; DPMI 0x800-mapped or locked pages otherwise).

### 4.4 Note instance (alternative voice), 30 dwords as RM.EXE images it [RMX 0xe72-0x10fd; DRV `ausetup.c:auInitXferNote_`, `auLoadGainNote_+0x19`, `auLoadSampleRateNote_+0x74`, `auAddNoteZombieList_+0x12`]

Only what a PCM voice would need: dw8 (+0x20) next-link in bits 15:0; dw9 (+0x24) master gain
pair; **dw10 (+0x28) control** (same bit meanings as the Out dw7: 31 VRAM-direct, 30 stereo,
29:28 format, 26 enable, 17:16 sub-frame offset); dw11 (+0x2C) `notifyInst<<16 | bufferInst`;
dw18 (+0x48) voice gain pair; dw19 (+0x4C) buffer start (frames); dw20 (+0x50) rate ratio
U16.16; dw21/22 (+0x54/+0x58) **loop start / loop end** (frames); dw23 (+0x5C) buffer end;
dw24-29 envelope/vibrato state (RM.EXE: `0xFFFFFFFF`, `0xFFFF0000`, 0 patterns at dw12-17 and
the envelope constants at dw24-29). Its loop makes a hardware ring buffer with no slot
hand-over; the price is reproducing RM.EXE's envelope words exactly. Keep as plan B.

## 5. Sample data in VRAM

- RM.EXE's MIDI notes play from VRAM (sample set at `PDFB+0x8C000..0xE0000` and
  `0xF2000..0x200000`, saved/restored through `FRAMEBUF.SWP` [RMX 0x742-0x79a]). For them it
  writes **control bit 31 = 1 and DMA instance 0**, with start/loop/end as **absolute VRAM byte
  offsets >> shift**. Only when VRAM is 1 MB does it load the samples into XMS, build the DMA
  context at unit `0xE00`, write that unit into the instance, **clear bit 31**, and make the
  offsets relative to the context [RMX 0xf62-0xff1, 0x8388-0x842b].
- So for the Out voice: **dw7 bit 31 = 1, dw9/dw12 = 0, dw10/11 = VRAM byte offset >> shift**
  [INF: transferred from the note instance; the control words share every other bit position].
  No NVIDIA code sets bit 31 on an Out instance (the RM always uses contexts).
- If the Out voice stays silent with bit 31: (a) play the same buffer as a **note** (RM.EXE's
  proven path), (b) DMA from a host buffer below 1 MB with an identity page table (RM.EXE's
  SoundBlaster path, 0x7701), which also tells whether the rest of the recipe is right.
- Keep the buffer out of the frame buffers (640×480×16 double-buffered: `0..0x96000` and
  `0x100000..0x196000`) and out of RAMIN (§4.1). `0x0A0000..0x0C0000` is free in that mode.
- Frame positions are counted from VRAM offset 0, so the buffer start need not be page-aligned;
  keep it frame-aligned so dw7 bits 17:16 stay 0.

## 6. Start, stop, pause, volume, rate, position

| Action | How the RM / RM.EXE does it |
|---|---|
| Start | Write the instance, then `ROOT_OUTPUT = unit` (RM: new voices are pushed at the head; the old head goes into dw3 bits 15:0) [DRV `auInitXferOut_+0x25B-0x2C3`; RMX 0x4464]. |
| Stop one voice | Unlink it: predecessor's dw3 bits 15:0 = its link, or `ROOT_OUTPUT` = its link if it is the head; then `INTR_1 = 0x10` and `INTR_EN_1 = 0x1110`; on IDLE (INTR_1 bit 4) the instance may be reused [DRV `auAddOutZombieList_`, `auServiceZombieLists_`]. |
| Stop everything | `ROOT_OUTPUT = 0` [RMX 0x4179]. |
| Stop "soon" (API) | `SetSampleRateAdjust = 0xFFFFFFFF` → dw5 saturates and the buffer drains at once [SDK `AUDPLAY.C:1360`]. |
| Pause / resume | dw5 = `0x00000001`-ish ("frozen") and gains 0; restore to resume [SDK `AUDPLAY.C:1273`]. RM.EXE toggles both ready bits (dw7 `^= 0x03000000`) to re-arm after a pause [RMX 0x44af]. |
| Volume | dw6 (per voice) and dw4 (master), 4.12 linear, live. The RM rewrites dw4 of every playing voice when the panel changes [DRV `stateAu_+0x20-0xCF`]. |
| Rate | dw5 U16.16 ratio to the engine rate; the engine rate is set by the codec rate and `BLOCK` ratio (codec 44.1 kHz, ratio 2x → 22050 [INF]). The RM's `SetFrequency` conversions use the same `engineHz` [DRV `au.c:auConvertSampleRate_`]. |
| Position | dw1, frames [RMX 0x41c6]. |
| Completion | dw0/dw3/dw7 bits per §4.2; `INTR_0` bit 0; ack `INTR_0 = 1`, `INTR_1 = 0x1110` [DRV `au.c:auService_`]. |
| Busy | INTR_1 NEAR_BUSY/TOO_BUSY: the RM raises `NEAR_MARK` by 0x10 on TOO_BUSY and lowers it by 1 on NEAR_BUSY, within 0x10..0x80 [DRV `auService_+0x2E-0x7B`]. |

## 7. Ring buffer for the software mixer

RM.EXE's SoundBlaster auto-init emulation is this exact design [RMX 0x41f7-0x4475, 0x3f97-0x4017]:

1. One VRAM region of 2·H bytes; slot 0 = `[start, start+H)`, slot 1 = `[start+H, start+2H)`,
   both in frames in dw10/11 and dw13/14; dw7 = `0x8C000000` (bit 31 VRAM, slots enabled) with
   bits 25:24 flipped once each to arm both; `ROOT_OUTPUT = unit`.
2. Poll `INTR_0` bit 0 (or dw0 directly) each game tick. For each slot N with
   `(dw0 ^ dw7) & (1<<(24+N)) == 0` and `(dw0 ^ dw3) & (1<<(20+N)) != 0`: the engine has
   consumed slot N. Mix H bytes into it through PDFB, flip dw3 bit 20+N (ack), flip dw7 bit 24+N
   (re-arm). Ack `INTR_0 = 1`.
3. Latency = H at 22050 Hz stereo 16-bit (88.2 KB/s): H = 4 KB ≈ 46 ms; NVTR suggests dual
   buffers of about dT/2 ≈ 15-30 ms.
4. dw1 gives the play head if the mixer wants to write right behind it instead.

The alternative without hand-over is a note instance looping over the region (§4.4).

## 8. Pitfalls

- Every audio method is an RM software method: there is nothing to push through the FIFO. Do not
  create RAMHT entries for audio handles; the engine addresses instances by RAMIN unit.
- The instance is 16-byte aligned; dw3 bits 15:0 and `ROOT_*` are **units**, not byte offsets.
- Positions are **frames** (bytes >> 1 for S16 mono, >> 2 for S16 stereo, >> 0 for U8 mono);
  lengths must be at least one frame or the RM reports `OUT_OF_RANGE`.
- A slot is busy while `dw0.bit24+N != dw7.bit24+N`: never rewrite its start/end then
  (the RM returns `BUFFER_BUSY`).
- Gain is 4.12 **linear**; `0x1000` unity, `0x10000` is not a valid gain.
- Both `GREEN_0` bits 4 and 8 (AUDIO, APUMP) must be on before `ROOT_OUTPUT`; the codec's
  register 9 must have playback enabled (`0xCB`).
- The codec index register's bit 7 (INIT) must be clear before a write; the RM inserts 1 ms
  after every codec byte. Writing index with bit 6 (MCE) enters mode change; the final plain
  `idx 0x0C` write leaves it.
- The RAMDAC PLL at `0x14..0x17` is the codec clock: a wrong set gives silence or a wrong pitch,
  not an error. The mode set already writes the type-0 set.
- `BLOCK` × codec rate decide the engine rate; a tone an octave off means the pairing (§2.1) is
  wrong, not the instance.
- Byte order: samples are little-endian S16 (format 0). U8 is offset-binary (format 3).
- The DOS RM's audio DMA from host memory is broken (empty page tables, §4.3): RM.EXE, not
  NVRM, is the reference for DMA contexts.
- The DOS RM's default master volume converts `0x4000` through its slider table to `0x204`
  (≈ −18 dB) [DRV `austate.c:stateAu_+0x6B8`, `auConvertLinToLog_`]: use `0x1000` ourselves.
- Start time 0 means "now"; non-zero start times need PTIMER, which does not run without
  NVRM's init (programming-model §E.8).
- Interrupt acks are write-1-to-clear (`INTR_0 = 1`, `INTR_1 = 0x1110`); `PDMA_AU_INTR_0` is
  acked with `0xFFFFFFFF`.
- The 86Box model has no PAUDIO: this test is **real card only** (memory `nv1-native-audio`).

## 9. `/NV1BEEP` test sequence

Reuses the bring-up and mode set (so the RAMDAC PLL is set) and then:

```
 1 log PMC_ENABLE, PMC_BOOT_0; GREEN_0, INTR_0/1, ROOT_* as found
 2 RAMIN locator: PRAMIN[0x3000] = 0x41554449 ("AUDI"), scan PDFB in 4 KB steps, log the VRAM offset
   (expect near the top of 2 MB); choose the sample buffer clear of it and of both frame buffers:
   VRAM 0x0A0000, 2 slots x 4 KB
 3 fill VRAM 0x0A0000..0x0A2000 through PDFB with a 440 Hz S16LE sine at 22050 Hz (mono: 50-frame
   period; 2048 frames per slot), a 880 Hz sine in the second slot; log a checksum read back
 4 codec probe (section 3.3): log index-register bit 4, idx 0x16, the type; if type 1 rewrite
   RAMDAC 0x14=0x08, 0x15=0x41
 5 stateAu_ writes (section 3.1); log INTR_0/1 after the ack
 6 codec load (section 3.2); log CODEC(0) after each step and the time spent waiting for INIT and ACI
   (an INIT that never clears = codec clock missing: PLL or GREEN_0)
 7 instance at unit 0x300 (PRAMIN+0x3000, after step 2's signature is overwritten):
   dw0 0, dw1 0, dw2 0x10001000, dw3 0, dw4 0x10001000, dw5 0x00010000, dw6 0x10001000,
   dw7 0x8F000000 (VRAM, S16, mono, both slots enabled and armed), dw8 0,
   dw9 0, dw10 0x0A0000>>1 = 0x50000, dw11 0x50800 (2048 frames), dw12 0, dw13 0x50800, dw14 0x51000, dw15 0
   read all 16 back and log them
 8 ROOT_OUTPUT = 0x300; log INTR_0/1, SAMPLE_COUNT, USAGE, CONTEXT, CACHE_OUTPUT every 10 ms for 1 s
 9 on each sample log dw0, dw1, dw3; when a slot completes (section 4.2) ack dw3 and re-arm dw7
   (the test keeps 440/880 alternating: the ear hears the ring working); count completions per second
   (expect ~10.8 at 22050 Hz with 2048-frame slots; ~21.5 means the engine runs at 44100: BLOCK pairing)
10 after 3 s: ROOT_OUTPUT = 0; INTR_1 = 0x10; wait for INTR_1 bit 4 (IDLE) or 100 ms; log
11 F12/F11 dumps as in native30; the log prints every register read above
```

Expected: a tone alternating 440/880 Hz about 11 times a second for 3 s, dw1 advancing from
`0x50000` through both slots, dw0 bits 24/25 and 20/21 toggling, `INTR_0` bit 0 set after each
slot, `CONTEXT` = `0x300`, `SAMPLE_COUNT` moving. Then silence and IDLE.

If silent, compare in this order: (1) dw1 moving? no → the list is not being walked: `GREEN_0`,
`ROOT_OUTPUT`, unit vs byte offset, `PMC_ENABLE` bit 0; dw1 moving → (2) completions and
`INTR_0` arriving? no → dw7 arm bits; yes → (3) the codec: INIT/ACI waits, idx 6/7 = 0,
idx 8/9 values, `GREEN_0` bits 4/8, PLL type; (4) VRAM direct: repeat with a note instance
(§4.4) or with a host buffer below 1 MB and a DMA context (§4.3); (5) wrong pitch: `BLOCK`
`0x7F` + codec `0x57` as RM.EXE, or dw5.

## 10. Open questions

| # | Question | What settles it |
|---|---|---|
| 1 | dw7 bit 31 on an Out instance = VRAM direct (proven only for notes) | step 8 of the test; fallback §5 |
| 2 | Engine rate vs `BLOCK`/codec pairing (`0x5B`+`0x107F` NVRM; `0x57`+`0x7F` or `0x107F` RM.EXE by VBIOS word) | the completion rate in step 9 |
| 3 | Which codec part the Edge 3D carries, and whether the type-1 PLL set is needed | step 4's log |
| 4 | PLL register formula for `0x14..0x17` | STG1764 datasheet, if found |
| 5 | Meaning of dw0 bits 16/17 and 22/23, dw2, dw15 | log them in step 9 |
| 6 | Whether a note instance needs the RM.EXE envelope constants exactly | only if plan B is used |
| 7 | How far the VRAM sample buffer may sit from RAMIN / whether RAMIN reads suffer during playback | step 2 and the frame-time log |
| 8 | Whether the CPU can write the next slot through PDFB while the engine reads the other (bandwidth) | frame times during step 9 |

## 11. Appendix: SDK API facts for reference [SDK]

- Classes and method offsets (`NV32.H:1225-1250`, `AUDIO_FROM_MEMORY` 39): `SetNotifyCtxDma 0x100`,
  `SetNotify 0x104`, `SetAudioOutput[56] 0x200+4i`, `SetStartCtxTime 0x300`, `SetSampleRate 0x308`
  (U16.16 Hz), `SetAudioFormat 0x30C` (0 S16LE, 1 µ-law, 2 A-law, 3 U8), `SetNumberChannels 0x310`
  (2 = L then R), `SetSampleRateAdjust 0x314` (U16.16 multiplier), `SetBufferCtxDma[2] 0x400`,
  `SetBufferNotifyCtxDma[2] 0x420`, `SetBufferStart[2] 0x440`, `SetBufferLength[2] 0x460`,
  `SetBufferNotify[2] 0x480` (the "go" for a buffer).
- Mixer (41): `SetAudioOutput 0x200`, `SetAudioInput[56] 0x204+4i`, `SetOutputGain 0x300`,
  `SetInputGain[56] 0x304+4i`, U8.24. Sink (45): `SetAudioInput[56] 0x200+4i`; well-known names
  `LIN:\LEFT`, `LIN:\RIGHT` (`NVWIN32.H:116`); the RM maps `...\RIGHT` to id 1 and `...\LEFT` to
  id 2 and routes a voice's left/right gain by which sink its patchcord reaches
  [DRV `os.c:osValidateAudioSink_`, `auval.c:auValidatePatchcord_+0x1E7-0x25B`].
- NVLIB's graph for one stream (`AUDPLAY.C:19-51`, `AUDPIPE.C:24-35`): `AUDIO_FROM_MEMORY` →
  patchcord(s) → `MIXER(0)` and `MIXER(1)` → patchcord → `SINK LEFT` / `SINK RIGHT`; a mono stream
  plugs one patchcord into both mixers. Setup order: create objects; mixer `SetAudioOutput`,
  sink `SetAudioInput`, mixer gains; voice `SetAudioOutput`, `SetBufferCtxDma`,
  `SetBufferNotifyCtxDma`, `SetStartCtxTime`; per sound: DMA specifier, `SetSampleRate`,
  `SetAudioFormat`, `SetNumberChannels`, `SetBufferStart/Length`, `SetSampleRateAdjust 0x10000`,
  gains `0x01000000`; then notifier status = 0xFF and `SetBufferNotify[i] = 0`.
- Notifier: 16 bytes, time[8], info32, info16, statusInfo, status (0xFF in progress, 0 done,
  1 error); `NV_BUFFER_GAP = 1`, `NV_BUFFER_ENDED_EARLY = 2` in info16 (info32 in RM 1.20)
  (`NV32.H:71-89, 190-209`).
- Dual buffers (NVTR pdf 40-41): once a buffer starts it cannot be stopped; the instance chains
  to the other buffer only if its `SetBufferNotify` was issued; keep buffers at ~dT/2 ≈ 15 ms.
- `AUDIO_NOTE_FROM_MEMORY` (40) adds `SetStopLoopingCtxTime 0x308`, `SetBufferLoopStart 0x410`,
  `SetBufferLoopLength 0x414`, one buffer, mono only in NVLIB, and NVLIB notes an RM bug that
  requires an `ENVELOPE` in a note's patch (`AUDPLAY.C:53-56`).

Tooling: the OMF parser and annotated disassemblies are in this session's scratchpad
(`omf.py`, `dis.py`; outputs under `out/dis/*.txt`); they are not in the repo.
