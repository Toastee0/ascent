# emu/: 86Box for Ascent (P166 + NV1)

Gitignored (`/emu/` in the repo `.gitignore`); `emu/86Box` is its own git repo.

| Path | What |
|---|---|
| `86Box/` | clone of `86Box/86Box` master @ `3bcf537f7`, branch **`ascent-nv1`**, public as github.com/Toastee0/86Box-ascent (remote `ascent`; other remotes `pcbox-nv`, `starfrost` for the NVIDIA code) |
| `build-86box.sh` / `build-86box.ps1` | MSYS2 UCRT64 build (pacman deps + CMake preset `regular` + static Qt5 + `AUTOMATION=ON`) → `bin/86Box.exe` |
| `roms/` | clone of `86Box/roms` @ `76f3459`, passed with `--rompath` |
| `make-dos-disk.sh` | builds the FreeDOS 1.4 HDD image `vm/p166/disk.img` unattended |
| `vmdisk.ps1` | ls/put/get/del/mkdir files in any VM disk image (FAT12/16/32) from Windows |
| `run-in-86box.ps1` | dev loop: inject exe → boot headless → wait → extract `*.TXT` → print |
| `vm/p166/` | **DOS test VM** (FreeDOS 1.4) |
| `vm/w95-p166/`, `vm/w95-p166-32m/` | **Win95 OSR2 VM** (16 MB target / 32 MB dev variant, same working disk `w95-p166/w95.img`) |
| `vm/win95/` | `presetup-osr2.img`, `clean-osr2.img` (golden, read-only), `clean-osr2-dx5.img` (golden + DirectX 5, read-only), install screenshots |
| `vm/voodoo/` | **Voodoo Graphics VM**: Carc's Compaq Presario 7222 class (Pentium MMX 200, 32 MB, S3 Trio64 + 3dfx Voodoo Graphics 2+2 MB, SB16, Win95 OSR2 + DX5). Checkpoints `w95-dx5-files.img` (driver files in `C:\VOODOO`, not installed) and `w95-dx5-voodoo.img` (3dfx reference driver 3.01.00 installed). See "Voodoo VM" below |
| `voodoo-w95-run.ps1` | runs a Win95 program on the Voodoo VM (`nv1-w95-run.ps1` with that VM, checkpoint and port 7195) |
| `vm/w95-prep/`, `vm/w95-test/` | FreeDOS prep VM (partitions the Win95 disk); per-run test VM (`run.img` = golden copy) |
| `win95/` | `make-win95-disk.ps1`, `install-win95.ps1`, `msbatch.inf.template` |
| `run-in-win95.ps1` | Win95 dev loop |
| `nv1-vm.ps1`, `nv1-w95-run.ps1` | NV1 Win95 VM (`vm/nv1/w95dx5`): start/drive one instance; run a program from a checkpoint and collect its files |
| `nv1/NV1STUB.INF` | do-nothing driver for the NV1's PCI function 1 (`VEN_104A&DEV_0009`); see below |
| `86box-nv1/` | `ascent-nv1.patch`: the fork's changes on top of upstream 86Box + starfrost's skeleton, and how to rebuild the fork from it. Regenerate with `git -C emu/86Box diff 02ed3f229 HEAD` after changing the fork |
| `NV1-INTEGRATION.md` | where and how the NV1 device plugs in, including Win95 driver requirements |
| `_dl/` | downloads (FreeDOS LiteUSB zip, sha256-checked) |

## Build

```powershell
pwsh -File emu\build-86box.ps1                # first time: pacman deps (~10 min incl. qt5-static) + full build (~9 min)
pwsh -File emu\build-86box.ps1 -SkipPacman    # incremental (~1 min)
pwsh -File emu\build-86box.ps1 -SkipPacman -ExtraCmake "-D NV1=ON"   # once the NV1 device exists
```
Toolchain: MSYS2 UCRT64, GCC 16.2, CMake + Ninja, `qt5-static`, following `.github/workflows/cmake_windows_msys2.yml`.
The exe is fully static and needs no DLLs. `DISCORD=OFF`; `AUTOMATION=ON` is what makes headless runs possible.

## Both VMs: P/I-P55T2P4 (i430HX), Pentium P54C 166, S3 Trio64 PCI, SB16

- Board: ASUS P/I-P55T2P4, Intel 430HX + PIIX3, Award PnP BIOS 0207 (`roms/machines/p55t2p4/0207_j2.bin`).
  It's a common 1996 board for an NV1 owner, the BIOS assigns PCI BARs and IRQs itself, and Win95 runs well on it.
- CPU `pentium_p54c` @ 166 (2.5 × 66), dynarec on. Video `s3_trio64_pci` is the stand-in until the NV1 exists. Sound `sb16` A220 I5 D1 H5 P330.
- COM1 uses the `automation` serial backend: whatever the guest writes to COM1 goes to the automation socket.
- 86Box rewrites `86box.cfg` on exit (it drops comments and normalises keys). That's harmless.
- First boot of a fresh VM stops at "CMOS checksum error, Press F1". `run-in-86box.ps1` presses F1, and
  86Box saves `nvr/p55t2p4.nvr` on quit, so later boots don't stop. Delete `nvr/` to reset CMOS.

### DOS VM: `vm/p166`
16 MB, IDE primary master `disk.img` 256 MB (CHS 520/16/63, one FAT16 partition at LBA 63 = byte 32256).
FreeDOS 1.4: kernel + FreeCOM + `\FREEDOS\BIN` from the official **FD14-LiteUSB** image. No installer is run:
`make-dos-disk.sh` builds the disk directly (FreeDOS boot sector via `mformat -B`). `FDCONFIG.SYS` loads
HIMEMX only (no EMM386, so DOS/32A runs raw/XMS like the real machine). `AUTOEXEC.BAT` CALLs
`C:\ASCENT\RUN.BAT` if it exists.

```powershell
MSYSTEM=UCRT64 bash -lc /c/projects/Descent_NV1/emu/make-dos-disk.sh   # (re)build disk.img from scratch
pwsh -File emu\run-in-86box.ps1 platform\dos\out\ASCENT.EXE            # the dev loop, about 10 s
pwsh -File emu\run-in-86box.ps1 platform\dos\out\ASCENT.EXE -Interactive   # inject, then open the GUI
pwsh -File emu\run-in-86box.ps1 -NoRun                                  # remove RUN.BAT -> boots to C:\>
```
How the loop works: mtools writes the exe (+ `TEST.TXT` next to it, or `-Extra`) to `C:\ASCENT`, empties
`C:\ASCENT\OUT` and writes `RUN.BAT` (`EXE > C:\ASCENT\OUT\RESULT.TXT`, then `TYPE` it and `ASCENT-DONE` to COM1).
86Box starts minimised with `--automation tcp:127.0.0.1:7186` (token auth, token in %TEMP%). The script
enables fast-forward and runs `wait serial … ASCENT-DONE` in 5 s emulated slices (timeout `-TimeoutSec`,
emulated). It then saves `out/screen.png` and `out/com1.log` and sends `quit`, so 86Box closes the image cleanly.
Finally it copies `C:\ASCENT\OUT\*.TXT` to `vm/p166/out/` and prints them. Exit code: 0 = all checks pass, 1 = a
check failed, 2 = timeout or no RESULT.TXT. Your program can write any extra logs as `*.TXT` into
`C:\ASCENT\OUT\` (or the `%TEMP%` dir, which is the same) and they come back automatically. `-RealTime` turns off fast-forward.

### Win95 VM: `vm/w95-p166` (16 MB) and `vm/w95-p166-32m` (32 MB, same `w95.img`)
IDE primary master `w95.img`, 2.1 GB (CHS 4092/16/63; the BIOS translates it to 1023/64/63, and it holds one 2014 MB FAT32 partition). ATAPI CD-ROM on secondary master (86Box "86CD"), 3.5" 1.44 MB floppy, PS/2 mouse,
`time_sync = local`. Verified: both configs load, and the BIOS detects 86B_HD00 and 86B_CD00.
**Use the 32 MB variant for installing and for dev iteration** (setup and boot are noticeably faster with
more RAM). Final checks belong on the 16 MB one. Never run both at once (same disk).

Install: **scripted and unattended** (`emu\win95\`), from the user's OSR2 ISO (`emu\media\win95_osr2.iso`, which has no
El Torito boot record) and the key in `emu\media\win95_key.txt`. Nothing is downloaded.
```powershell
pwsh -File emu\win95\make-win95-disk.ps1    # ~45 s: presetup-osr2.img (partitioned, bootable MS-DOS 7.1, C:\WIN95SRC)
pwsh -File emu\win95\install-win95.ps1      # setup -> first desktop -> shutdown -> clean-osr2.img (golden, read-only)
```
How it works:
1. **Partition and format inside the emulator** (FreeDOS prep VM `vm\w95-prep`: FreeDOS disk as master, w95.img as slave),
   so the MBR/BPB geometry matches the BIOS's LBA translation (1023/64/63): `FDISK 2 /PRI:MAX /ACTIVATE:1` gives one
   2014 MB FAT32 (0B) partition, then `FORMAT D: /Q /U`.
2. **Boot OSR2's own DOS, not FreeDOS.** Running setup from FreeDOS fails: setup's mini-Windows (Win 3.x standard mode)
   says "Cannot start Windows in standard mode" with HIMEMX, and MS HIMEM.SYS hangs at FreeDOS boot. So 7z (p7zip, which reads
   OSR2's multi-volume Quantum CABs) extracts WINBOOT.SYS (OSR2's IO.SYS) and COMMAND.COM from PRECOPY1.CAB, plus HIMEM.SYS and
   SYS.COM from WIN95_02.CAB. **Microsoft SYS.COM runs fine under FreeDOS** (the FreeDOS kernel reports DOS 7.10) and
   writes the MS-DOS 7.1 FAT32 boot sector + IO.SYS onto D:. mtools then adds COMMAND.COM, MSDOS.SYS, CONFIG.SYS (HIMEM) and
   AUTOEXEC.BAT (runs `SETUP MSBATCH.INF /IS /IQ /ID /IW /C` once; skipped when C:\WINDOWS\WIN.COM exists),
   C:\WIN95SRC (the CD's \WIN95, so no CD driver is needed and Windows finds its files there later) and C:\ASCENT\READY.BAT.
3. `install-win95.ps1` copies presetup to `vm\w95-p166\w95.img` and writes `C:\WIN95SRC\MSBATCH.INF` from
   `win95\msbatch.inf.template` + the key (key never printed). It boots `vm\w95-p166-32m` with automation and fast-forward,
   takes a screenshot every 10 s emulated (`vm\win95\install-shots\`), and presses Enter when the screen has been static for
   30 s. The OEM setup still stops on some wizard pages in batch mode. Screenshots are **deleted at the end** because the
   Certificate of Authenticity page shows the key prefilled; `-KeepShots` keeps them for debugging, and then they must not be shared. `/IW` skips the EULA.
   MSBATCH's RunOnce runs `C:\ASCENT\READY.BAT` at first logon (COM1 `ASCENT-WIN95-READY`, then `RUNDLL USER.EXE,ExitWindows`).
   The script then deletes MSBATCH.INF (the only copy of the key on disk) and copies the disk to `vm\win95\clean-osr2.img` (read-only).

### Win95 dev loop: `run-in-win95.ps1`
```powershell
pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE            # 16 MB, args "/test"
pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE -RamMB 32
pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE -Args_ /d3dprobe -Golden emu\vm\win95\clean-osr2-dx5.img
```
Each run copies the golden image to `vm\w95-test\run.img`, so the golden image is never written. It then injects the exe (+ TEST.TXT next
to it) into C:\ASCENT plus `RUNTEST.BAT` into `\WINDOWS\Start Menu\Programs\StartUp\`, which does
`START /W EXE /test`, copies RESULT.TXT to C:\ASCENT\OUT, `TYPE`s it and `ASCENT-DONE` to COM1, and calls
`RUNDLL USER.EXE,ExitWindows`. The host waits for `ASCENT-DONE` on COM1 (fast-forward), gives Windows 30 s emulated to shut down,
quits 86Box, and prints COM1. COM1 is the primary channel; RESULT.TXT is also pulled from the image into `vm\w95-test\out\`.
- **Shutdown**: `ExitWindows` runs inside the StartUp batch's own DOS box, so Win95 asks "You must quit this program
  before you quit Windows"; the script presses Enter (OK) 5 s after `ASCENT-DONE`, and Windows reaches "It's now safe to
  turn off". Any `*.BMP` the program writes (e.g. `D3DSHOT.BMP`) is copied to `vm\w95-test\out\` with RESULT.TXT.
- **Other base images**: `-Golden emu\vm\win95\clean-osr2-dx5.img` runs on OSR2 + DirectX 5 (stock OSR2 has DirectX 2a,
  which has no `IDirect3D2`). Build that image once with `pwsh -File emu\make-win95-dx5.ps1` (about 1.5 min: checks
  `_dl\dx5\DX5ENG.EXE`, installs its DirectDraw/Direct3D files offline + its INFs in one boot; details and hashes in
  `platform\win95\README.md`). `-PreCmd` adds batch lines before the program.
- **Screen checks**: Windows is in graphics mode, so `wait text` doesn't work. Use COM1, `screenshot`, `memr`.
- **DOS-mode runs under Win95** (e.g. real-mode `NVINIT.SYS`): edit `MSDOS.SYS` offline (`[Options] BootGUI=0`;
  `vmdisk.ps1 put` clears its read-only/system bits first) and use `AUTOEXEC.BAT` as in the FreeDOS loop.

## Copying files in/out without booting

```powershell
pwsh -File emu\vmdisk.ps1 put emu\vm\p166\disk.img some\file.exe /ASCENT/
pwsh -File emu\vmdisk.ps1 get emu\vm\p166\disk.img /ASCENT/OUT/RESULT.TXT .\here\
pwsh -File emu\vmdisk.ps1 ls  emu\vm\p166\disk.img /ASCENT
```
Raw mtools (MSYS2 UCRT64 shell): `mcopy -o -i disk.img@@32256 FILE.EXE ::/ASCENT/` (`@@` = partition byte
offset; native mtools reads `C:...` as a DOS drive letter, so pass host files with relative paths).
86Box must not be running with the image.

## Voodoo VM (2026-11-02)

`vm/voodoo/` emulates a Voodoo Graphics add-in card next to an S3 Trio64 (86Box `voodoo = 1`, section
`[3Dfx Voodoo Graphics]`: `type = voodoo`, 2 MB framebuffer, 2 MB texture memory, bilinear on). The disk started as
a copy of `vm/win95/clean-osr2-dx5.img`. The S3 is the golden's `s3_trio64_pci` rather than a Trio64V2/DX, so Windows
doesn't redetect the display card; the Voodoo is what matters here.

- Driver: 3dfx Voodoo Graphics reference kit 3.01.00 for Win9x (Direct3D, Glide 2.x and 3.x, OpenGL ICD),
  `_dl/voodoo/voodoo1-30100.zip` from https://3dfx.retropc.se/voodoo1.html, unpacked to `_dl/voodoo/drv/`.
- Installed by hand through the boot-time Update Device Driver wizard ("PCI Multimedia Video Device"): Next,
  Other Locations `C:\VOODOO`, Finish, "Copy files from" `C:\VOODOO`, restart. After that the wizard no longer
  appears at boot.
- The Voodoo is a secondary DirectDraw driver: `DirectDrawCreate(NULL)` gets the S3 (no Direct3D HAL); the game's
  `open_directdraw` picks the Voodoo's driver.

```powershell
pwsh -File emuoodoo-w95-run.ps1 platform\win95\out\ASCENT95.EXE -Args_ '/d3dprobe'
pwsh -File emuoodoo-w95-run.ps1 platform\win95\out\ASCENT95.EXE -Args_ '/play /secs:15 /screens' `
    -Extra gamedata\DESCENT.HOG, gamedata\DESCENT.PIG -Collect HARDWARE.BMP, RESULT.TXT
```
Output lands in `vm/voodoo/out/run/` (boot/during/after screenshots plus the collected files).

Status (2026-11-02):
- `/d3dprobe` lists the Voodoo as a second DirectDraw driver ("3dfx DirectX Driver", `mm3dfx`). The probe itself
  only opens the primary display, so it picks MMX emulation.
- `/play` with the Voodoo on: **the whole VM freezes**. The desktop shows an hourglass, Ctrl+Alt+Del gets no
  response and the game's 105 s watchdog never fires. RESULT.TXT stops at "Watchdog thread", so the freeze is
  somewhere between loading the data and the end of `open_directdraw`, none of which is flushed to the log.
- The same checkpoint with `voodoo = 0` in `86box.cfg` runs normally (Ascent software renderer, HARDWARE.BMP
  written). Next: flush the log around each `open_directdraw` step to find the call that freezes, then decide
  whether it's the 3dfx driver, 86Box's Voodoo emulation, or the order in which we open the drivers.

## NV1 VM checkpoints (`vm/nv1/w95dx5`)

- `w95-dx5-nvdrv.img`: Win95 OSR2 + DirectX 5 + the Diamond 2.30 NV1 drivers. Function 1 of
  the NV1 (class 04/80) has no driver, so every boot opens the "New Hardware Found: PCI
  Multimedia Device" wizard, plus Welcome; `nv1-w95-run.ps1 -OldCheckpoint` still uses it.
- `w95-dx5-nvdrv-stub.img` (2026-11-02, the default): the same plus `nv1/NV1STUB.INF` in
  `C:\WINDOWS\INF` (Win95 installed it silently on the next boot, as the System device "NV1
  multimedia function (no driver)", no files, no services) and Welcome turned off. Boots
  straight to a clean desktop; the run script waits 60 s instead of 140 s and skips the
  wizard dismissal. Rebuild it the same way from `w95-dx5-nvdrv.img`: put the INF into
  `/WINDOWS/INF/` with `vmdisk.ps1`, boot once, untick "Show this Welcome Screen" and Close,
  shut down, copy `w95.img`.

## DOS network VM: `vm/nv1/dos-net` (2026-11-03)

For the DOS build's multiplayer (platform/dos/README.md, "DOS network"). A copy of
`vm/nv1/dos-sys` (NV1, P166, 16 MB, SB16) plus an ISA NE2000 on SLiRP, run with its own
86Box binary copy `bin-nv1-net/86Box.exe` (so `run-in-86box.ps1`'s "already running"
check never blocks the other loops) and automation port 7291.

```ini
[Network]
net_01_card = ne2k
net_01_net_type = slirp
net_01_link = 504          ; 506 has bit 1 = NET_LINK_DOWN: no frames arrive

[NE2000 Compatible #1]
base = 0300
irq = 10
mac = 00:12:34
```

- **Packet driver:** Crynwr `NE2000.COM` 11.4.3 from the Crynwr packet driver collection
  `pktd11.zip` (http://crynwr.com/drivers/pktd11.zip, sha256
  5dbf0d465c612c0750ad41368dc1d66876edc66f8471c9981a375779622b240c, downloaded to
  `_dl/pktdrv/`). GPL v1 (COPYING.DOC, kept next to it); source in the same archive set.
  Copied to `vm/nv1/dos-net/pktdrv/` (NE2000.COM sha256 69573724...c7c4e8, PKTSTAT.COM)
  and injected with each run; loaded as `NE2000 0x60 10 0x300`. Not in git.
- **SLiRP:** the guest is 10.0.2.15 by DHCP, the host is 10.0.2.2 (host services on
  127.0.0.1 are reached there), DNS 10.0.2.3. No broadcast reaches the host (use
  `/PROXY:10.0.2.2`). A **UDP port forward crashes this 86Box build** (libslirp access
  violation, any port; TCP forwards work), so the host can't start a conversation:
  tests have the VM talk first and the host side answer whoever spoke (`netpeer --peer
  any`, `mpeer`, `ascent-proxy` all do). Ping from the host is impossible.
- The `-Commands` loop: `NE2000 0x60 10 0x300`, then `ASCENT ... > C:\ASCENT\OUT\RESULT.TXT`,
  then copy NV1LOG.TXT to OUT. Network tests need `-RealTime` (the host peer runs in
  real time).
