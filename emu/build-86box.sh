#!/usr/bin/env bash
# Build 86Box (Ascent NV1 branch) with MSYS2 UCRT64, following 86Box's CI recipe
# (.github/workflows/cmake_windows_msys2.yml): Ninja + CMake preset + static Qt5.
#
# Run from any MSYS2 shell (the script switches itself to UCRT64):
#   C:\msys64\msys2_shell.cmd -ucrt64 -defterm -no-start -here -c "/c/projects/Descent_NV1/emu/build-86box.sh"
# or via the PowerShell wrapper: emu\build-86box.ps1
#
# Options (env vars):
#   SKIP_PACMAN=1     don't install/update packages
#   PRESET=regular    CMake preset: regular (Release, default) | development | debug | dev_debug
#   CLEAN=1           wipe the build dir first
#   EXTRA_CMAKE="..." additional -D flags
# AUTOMATION=ON builds the control socket that run-in-86box.ps1 uses to drive the VM headlessly.
# Output: emu/86Box/build/<preset>/src/86Box.exe, copied to emu/bin/86Box.exe
set -euo pipefail

# Force the UCRT64 environment even if invoked from another MSYS2 shell.
if [ "${MSYSTEM:-}" != "UCRT64" ]; then
    export MSYSTEM=UCRT64
    exec /usr/bin/bash --login -c "cd '$(pwd)' && '$(realpath "$0")'"
fi

EMU="$(cd "$(dirname "$(realpath "$0")")" && pwd)"
SRC="$EMU/86Box"
PRESET="${PRESET:-regular}"
BUILD="$SRC/build/$PRESET"

if [ "${SKIP_PACMAN:-0}" != "1" ]; then
    P=mingw-w64-ucrt-x86_64
    # Same set as upstream CI (pacboy names expanded), plus qt5-static and vulkan-headers.
    pacman -S --needed --noconfirm \
        $P-ninja $P-cmake $P-gcc $P-pkgconf $P-freetype $P-sdl3 $P-zlib $P-libpng \
        $P-openal $P-rtmidi $P-libslirp $P-fluidsynth $P-libserialport \
        $P-qt5-static $P-vulkan-headers $P-llvm-openmp $P-zstd \
        $P-mtools git dosfstools p7zip unzip
fi

[ -d "$SRC" ] || { echo "86Box source not found at $SRC"; exit 1; }
if [ "${CLEAN:-0}" = "1" ]; then rm -rf "$BUILD"; fi

cd "$SRC"
# shellcheck disable=SC2086
cmake -S . -B "$BUILD" --preset "$PRESET" -D QT=ON -D DISCORD=OFF -D AUTOMATION=ON ${EXTRA_CMAKE:-}
cmake --build "$BUILD"

mkdir -p "$EMU/bin"
cp -f "$BUILD/src/86Box.exe" "$EMU/bin/86Box.exe"
echo "Built: $EMU/bin/86Box.exe  (git $(git -C "$SRC" rev-parse --short HEAD) on $(git -C "$SRC" branch --show-current))"
