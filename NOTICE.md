# Notices, credits and where the knowledge came from

## What is and is not in this repository

- **No game data.** No Descent level, texture, model, sound, music, font or text file is in
  this repository or its history, and none is bundled with builds. Tests that need game data
  look for the user's own copy and skip when it is absent.
- **No third-party source code.** Nothing here is copied from Parallax's source release, from
  DXX-Rebirth, from NVIDIA's SDK, drivers or samples, from 86Box, or from any other project.
  Those were read to learn behaviour, file formats and register layouts; the code was then
  written new, in Rust. If you find something that looks copied, please open an issue.
  The one exception is `emu/86box-nv1/ascent-nv1.patch`, the patch that adds the NV1 device to
  86Box: as a patch it quotes lines of the 86Box files it changes (86Box's and starfrost013's
  code), and it is under 86Box's licence, GPL version 2 or later.
- **No confidential or restricted documents.** Third-party material that is marked confidential
  or not for redistribution (NVIDIA's NV1 SDK, Criterion's RenderWare evaluation kit, the
  driver discs) was consulted locally and is not in this repository.
- **No pictures of other people's art.** Only pictures drawn entirely by Ascent's own test
  code are included.

## The NV1

The NV1 (SGS-Thomson STG-2000 on the Diamond Edge 3D) has no public register-level
documentation from its maker. What this project knows about it comes from:

- NVIDIA's NV1 SDK and Diamond's driver discs, as preserved by the retro-computing community;
  the SDK is on archive.org. The documents in `docs/nv1/` describe, in this project's own
  words, the interfaces those materials define, citing them by page. The SDK itself is not
  included: no SDK text, header or source file is reproduced.
- Analysing how the shipped drivers program the chip, for the sole purpose of making
  independently written software work with the hardware (interoperability).
- starfrost013's `nvplayground` (MIT) and NV1 work for 86Box, for register names and positions.
- ST's STG-2000 datasheets.
- Experiments on a real Diamond Edge 3D, run by a tester and logged; the real chip overrules
  the documents wherever they disagree.

Ascent never writes the NV1's copy-protection (PAUTH) password registers.

## Credits

- **Parallax Software** made Descent and released its source in 1997 for non-commercial use.
  Ascent exists because of both. See `LICENSE.md`.
- **DXX-Rebirth** was consulted as a second description of Descent's behaviour and formats.
- **starfrost013** and the **86Box** project: NV1 register references and the emulator that
  Ascent's NV1 core plugs into.
- **Carcenomy** had the idea for this project, and tests the builds on a real Diamond Edge 3D
  and a 3dfx Voodoo, live on his Twitch stream.
- Ascent's code was written with extensive AI assistance (Anthropic's Claude), directed,
  reviewed and tested by the project's author.

## Third-party components in builds

Source builds fetch these; binary releases must carry their notices.

| Component | Use | Licence |
|---|---|---|
| DOS/32 Advanced DOS Extender (Narech K.) | bound into `ASCENT.EXE` | DOS/32A licence. Binary releases must include its copyright notice, conditions and disclaimer, and this acknowledgment: "This product uses DOS/32 Advanced DOS Extender technology." |
| smoltcp, managed | TCP/IP stack in the DOS build | 0BSD |
| heapless, hash32, bitflags, cfg-if, stable_deref_trait, linked_list_allocator, defmt, thiserror | DOS and Win95 builds | MIT or Apache-2.0 |
| byteorder | DOS build | Unlicense or MIT |
| miniz_oxide, adler2 | host tools (PNG output) | MIT, Zlib, 0BSD or Apache-2.0 |
| windows-sys | host tools and the proxy | MIT or Apache-2.0 |

Packet drivers (for DOS networking) are not included; the Crynwr collection is GPL and is
obtained separately by the user.

## Trademarks

Descent is a trademark of its owner. NVIDIA, Diamond Edge 3D, 3dfx Voodoo, Matrox, Windows,
DirectX and Sound Blaster are trademarks of their owners. They are named only to describe
compatibility. Ascent is an independent, unaffiliated, non-commercial project.
