#!/usr/bin/env bash
# Build a bootable FreeDOS 1.4 IDE hard-disk image for the 86Box P166 VM, unattended.
#
# No installer is run. We take the official FreeDOS 1.4 LiteUSB image (FD14LITE.img, a FAT16
# HDD image whose kernel, shell and FREEDOS\BIN are already unpacked), and:
#   1. create a raw image of CYL x 16 heads x 63 sectors (default 520 cyl = 256 MiB, < 504 MiB
#      so plain CHS BIOS access works on any 1996 BIOS),
#   2. reuse LiteUSB's MBR boot code, write one active FAT16 (type 06) partition at LBA 63,
#   3. mformat it with FreeDOS's own FAT16 boot sector (mformat -B keeps the code, rewrites BPB),
#   4. copy KERNEL.SYS, COMMAND.COM, \FREEDOS\BIN, \FREEDOS\NLS,
#   5. write FDCONFIG.SYS (HIMEMX only, no EMM386: DOS/32A runs raw/XMS like the real box)
#      and AUTOEXEC.BAT, which CALLs C:\ASCENT\RUN.BAT if it exists (the dev-loop hook).
#
# Usage (MSYS2, mtools from mingw-w64-ucrt-x86_64-mtools):
#   emu/make-dos-disk.sh [out.img] [cylinders]
# Default output: emu/vm/p166/disk.img. Overwrites it.
set -euo pipefail
EMU="$(cd "$(dirname "$(realpath "$0")")" && pwd)"
OUT="${1:-$EMU/vm/p166/disk.img}"
CYL="${2:-520}"
HEADS=16; SPT=63
DL="$EMU/_dl/fd14"
ZIP_URL="https://download.freedos.org/1.4/FD14-LiteUSB.zip"
ZIP_SHA256="857dcd2ebf9d3d094320154db5fb5b830acba6fb98f981a95a0ca7ab3350338b"
export MTOOLS_SKIP_CHECK=1 MTOOLS_NO_VFAT=0
for t in mcopy mformat mmd mdir curl unzip dd; do command -v $t >/dev/null || { echo "missing $t (run build-86box.sh to install packages)"; exit 1; }; done

# --- FreeDOS 1.4 LiteUSB (official) ---
mkdir -p "$DL"
if [ ! -f "$DL/FD14LITE.img" ]; then
    [ -f "$DL/FD14-LiteUSB.zip" ] || curl -fL -o "$DL/FD14-LiteUSB.zip" "$ZIP_URL"
    echo "$ZIP_SHA256 *$DL/FD14-LiteUSB.zip" | sha256sum -c -
    (cd "$DL" && unzip -o FD14-LiteUSB.zip FD14LITE.img)
fi
LITE="$DL/FD14LITE.img"
LITE_W="$(cygpath -m "$LITE")"   # native mtools needs a Windows path for -i
LITE_OFF=$((63*512))   # LiteUSB partition 1 starts at LBA 63

TMP="$(mktemp -d)"; trap 'cd /; rm -rf "$TMP"' EXIT
# mtools reads "C:/..." as a DOS drive letter, so host-side paths below are relative to $TMP.
cd "$TMP"
dd if="$LITE" of="$TMP/mbr.bin" bs=446 count=1 status=none
dd if="$LITE" of="$TMP/vbr.bin" bs=512 skip=63 count=1 status=none
mcopy -s -n -i "$LITE_W@@$LITE_OFF" ::/KERNEL.SYS ::/COMMAND.COM ::/FREEDOS ./

# --- raw disk + MBR ---
TOTAL=$((CYL*HEADS*SPT)); PSTART=63; PSIZE=$((TOTAL-PSTART))
mkdir -p "$(dirname "$OUT")"
rm -f "$OUT"
dd if=/dev/zero of="$OUT" bs=512 count=0 seek=$TOTAL status=none
dd if="$TMP/mbr.bin" of="$OUT" conv=notrunc status=none
byte() { printf "$(printf '\\%03o' "$1")"; }
le32() { byte $(($1&255)); byte $((($1>>8)&255)); byte $((($1>>16)&255)); byte $((($1>>24)&255)); }
EC=$((CYL-1)); EH=$((HEADS-1))
# boot flag, CHS start (h1 s1 c0), type 06 FAT16, CHS end, LBA start, LBA count
{ byte 0x80; byte 1; byte 1; byte 0; byte 6
  byte $EH; byte $(( (SPT | ((EC>>8)<<6)) & 0xff )); byte $((EC&255))
  le32 $PSTART; le32 $PSIZE; } | dd of="$OUT" bs=1 seek=446 conv=notrunc status=none
printf '\x55\xaa' | dd of="$OUT" bs=1 seek=510 conv=notrunc status=none

# --- FAT16 with FreeDOS boot sector ---
IMG="$(cygpath -m "$OUT")@@$((PSTART*512))"
mformat -i "$IMG" -T $PSIZE -h $HEADS -s $SPT -H $PSTART -B vbr.bin -v ASCENT ::
# mformat -B copies the template's drive number byte; make sure it says 0x80 (first HDD)
printf '\x80' | dd of="$OUT" bs=1 seek=$((PSTART*512+36)) conv=notrunc status=none
mcopy -i "$IMG" KERNEL.SYS COMMAND.COM ::/
mcopy -s -i "$IMG" FREEDOS ::/
mmd -i "$IMG" ::/ASCENT ::/ASCENT/OUT

crlf() { sed 's/$/\r/'; }
crlf > "$TMP/FDCONFIG.SYS" <<'EOF'
SWITCHES=/N
LASTDRIVE=Z
BUFFERS=20
FILES=40
DOS=HIGH
DEVICE=C:\FREEDOS\BIN\HIMEMX.EXE
SHELL=C:\COMMAND.COM C:\ /E:1024 /P=C:\AUTOEXEC.BAT
EOF
crlf > "$TMP/AUTOEXEC.BAT" <<'EOF'
@ECHO OFF
SET DOSDIR=C:\FREEDOS
SET PATH=C:\FREEDOS\BIN
SET TEMP=C:\ASCENT\OUT
SET COMSPEC=C:\COMMAND.COM
VER
REM Dev-loop hook: run-in-86box.ps1 writes C:\ASCENT\RUN.BAT; delete it for a plain prompt.
IF EXIST C:\ASCENT\RUN.BAT CALL C:\ASCENT\RUN.BAT
EOF
mcopy -i "$IMG" FDCONFIG.SYS AUTOEXEC.BAT ::/
mdir -i "$IMG" ::/
echo "Disk image: $OUT  (CHS $CYL/$HEADS/$SPT, FAT16 partition at byte offset $((PSTART*512)))"
echo "86box.cfg:  hdd_01_parameters = $SPT, $HEADS, $CYL, 0, ide"
