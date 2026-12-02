# Licence

Ascent is source-available for **non-commercial use only**. It is not "open source" in the
OSI sense, because the terms it inherits forbid commercial use.

Copyright (c) 2026 Toastee0 and the Ascent contributors.

## 1. The game (everything not listed in section 2)

Ascent re-implements the game Descent (1995) in new Rust code. Its game logic, file-format
readers, renderer and rules were written with Parallax Software's 1997 source release of
Descent as the behaviour reference, so the project treats this code as a derivative work of
that release and offers it under the same terms. The Parallax notice, verbatim:

```
THE COMPUTER CODE CONTAINED HEREIN IS THE SOLE PROPERTY OF PARALLAX
SOFTWARE CORPORATION ("PARALLAX").  PARALLAX, IN DISTRIBUTING THE CODE TO
END-USERS, AND SUBJECT TO ALL OF THE TERMS AND CONDITIONS HEREIN, GRANTS A
ROYALTY-FREE, PERPETUAL LICENSE TO SUCH END-USERS FOR USE BY SUCH END-USERS
IN USING, DISPLAYING,  AND CREATING DERIVATIVE WORKS THEREOF, SO LONG AS
SUCH USE, DISPLAY OR CREATION IS FOR NON-COMMERCIAL, ROYALTY OR REVENUE
FREE PURPOSES.  IN NO EVENT SHALL THE END-USER USE THE COMPUTER CODE
CONTAINED HEREIN FOR REVENUE-BEARING PURPOSES.  THE END-USER UNDERSTANDS
AND AGREES TO THE TERMS HEREIN AND ACCEPTS THE SAME BY USE OF THIS FILE.
COPYRIGHT 1993-1998 PARALLAX SOFTWARE CORPORATION.  ALL RIGHTS RESERVED.
```

The Ascent contributors license their own work in these parts to you on the same condition:
you may use, copy, modify and share it, in source or binary form, **only for non-commercial,
royalty-free and revenue-free purposes**. No sales, no paid tiers, no advertising revenue, no
bundling with anything sold. Keep this file with every copy.

## 2. Parts that are independent of Descent: MIT

These contain no Descent-derived logic and are licensed under the MIT licence below, so that
they can be reused elsewhere (for example, linked into the GPL-licensed 86Box emulator):

- `crates/nv1-model` and `crates/nv1-capi` (the NV1 emulation core and its C interface)
- `platform/dos/elf2le` (the ELF to LE executable converter)
- `emu/` (emulator build and test-loop scripts), except `emu/86box-nv1/ascent-nv1.patch`: that
  is a patch to 86Box's own source files and is under 86Box's licence, the GNU General Public
  License version 2 or later

```
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy of this software
and associated documentation files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## 3. No warranty

All of Ascent is provided "as is", without warranty of any kind, express or implied. It pokes
video-card registers directly on 30-year-old hardware. You run it at your own risk.

## 4. What this licence does not cover

- **Game data.** Ascent contains none of Descent's levels, textures, sounds, music or text and
  grants no rights to them. You need your own purchased copy of Descent (or the official
  shareware release) to run it.
- **Names.** "Descent" is a trademark of its owner. Ascent is not affiliated with, endorsed by
  or supported by Parallax Software, Interplay, NVIDIA, Diamond Multimedia, 3dfx, Matrox or
  Microsoft. Their names are used only to say what Ascent works with.
- **Third-party components.** See `NOTICE.md`.
