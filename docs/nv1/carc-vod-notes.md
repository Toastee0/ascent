# Carc's NV1 stream: reference notes

Source: Carcenomy, "Saturday Shenanigans: …the NVIDIA NV1", Twitch VOD 2902779694, 2026-10-17,
10h33m. Archived locally (not committed) at `reference/vods/` in 360p and 1080p60. Carc is our
real-hardware tester. Timestamps are VOD time.

## Machine: "Project Wub (1995)"
| Item | Value | Seen |
|---|---|---|
| CPU | Intel Pentium 166 ("PENTIUM-S") | overlay, 02:20:57 POST |
| Board/BIOS | Award Modular BIOS v4.51PG, "PM9000 Release 03/03/1997S", ID `03/03/97-i430VX-02071997C-00` → **Intel 430VX** | 02:20:57 |
| RAM | probably 32MB (inference: "25 MB free extended memory" in a Win95 DOS box) | 03:33:26 |
| Video | Diamond **EDGE 2120**, NV1, SGS-Thomson 1764 DAC, **2048K**; PCI `104A:0008` at bus 0 device 8 | 01:23:48, 03:33:26 |
| Other video | S3 Trio64V+ before the NV1 ("for now!") | overlay |
| Sound | Creative Sound Blaster 16, plus the NV1 multimedia function (fn 1) | overlay, 02:15:07 |
| OS | Windows 95 OSR2.0 | overlay |
| Display driver | Diamond EDGE 3D Display Driver **4.02.244**, InControl Tools 95 4.02.131 | 01:23:48 |
| Driver source | vogonsdrivers fileid 631 `nv1_2.3.zip` (Diamond 2.30 CD) | 01:11:46 |
| DirectX | ran `dxwebsetup` from his NAS (directx80a/81 also present); final version unknown | 01:31:03 |

## Multimedia device settings (02:15:07)
MIDI wavetable bank: Small 1MB (22kHz) selected (options: Small 1MB, Large 6MB).
"Enable PC Compatible Joystick" **on**. "Enable concurrent Waveout and DirectSound" **off**:
Ascent should use one audio API, not both.

## Software seen
| Time | What | Notes |
|---|---|---|
| 01:31:49 | Monster Truck Madness (Direct3D) setup | test of the 2.30 D3D HAL |
| 02:04:28 | **NASCAR Racing, native NV1** | windowed (~640x480) on the desktop. Chat: "that's smooth", "shame no FS", "I don't see much warping" |
| ~02:20–02:23 | NASCAR, likely the DOS software version (reboot at 02:20:57) | fullscreen, chunky 320x200-style. Carc: "right away the textures look shit" |
| 03:30:13 | nv1Quake 0.12 (DOS + Win95 builds) on the desktop | first real-hardware run of MissImprobable's port |
| 03:33:26 | nv1Quake DOS build in a Win95 DOS box | detects STG2000 104A:0008; then **"Cannot execute within a Windows DOS session!!"**: NVIDIA's DOS NVRM needs real DOS mode |

## Takeaways for Ascent
- Our emulated machine (P166, Intel 430-series, SB16, Win95 OSR2, Diamond 2.30 stack) matches his.
  Switch the emulated board from 430HX to a 430VX/Award 4.51PG board.
- Windowed-only native NV1 games are the visible pain point. Fullscreen is the headline feature.
- Native NV1 rendering looks clean; Direct3D through the HAL is the weaker path (the 2.30 README
  admits cracks and dropped pixels).
- Not covered (VOD mapping stopped at ~04:00): later segments, VF Remix/Panzer Dragoon, nv1Quake's
  outcome.
