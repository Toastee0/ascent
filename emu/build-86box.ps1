<#
.SYNOPSIS
  Build 86Box from emu\86Box using MSYS2 UCRT64 (wraps build-86box.sh).
.EXAMPLE
  pwsh -File emu\build-86box.ps1                 # install packages + Release build
  pwsh -File emu\build-86box.ps1 -SkipPacman     # just rebuild (incremental)
  pwsh -File emu\build-86box.ps1 -Preset development -Clean
#>
param(
    [string]$Msys = 'C:\msys64',
    [string]$Preset = 'regular',
    [switch]$SkipPacman,
    [switch]$Clean,
    [string]$ExtraCmake = ''
)
$ErrorActionPreference = 'Stop'
$script = ($PSScriptRoot -replace '\\', '/') -replace '^([A-Za-z]):', { '/' + $_.Groups[1].Value.ToLower() }
$env:MSYSTEM = 'UCRT64'
$env:CHERE_INVOKING = '1'
$env:PRESET = $Preset
$env:SKIP_PACMAN = if ($SkipPacman) { '1' } else { '0' }
$env:CLEAN = if ($Clean) { '1' } else { '0' }
$env:EXTRA_CMAKE = $ExtraCmake
$env:MSYS2_ENV_CONV_EXCL = 'EXTRA_CMAKE'
& "$Msys\usr\bin\bash.exe" --login -c "'$script/build-86box.sh'"
if ($LASTEXITCODE -ne 0) { throw "86Box build failed ($LASTEXITCODE)" }
