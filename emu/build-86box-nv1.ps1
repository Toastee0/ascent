<#
.SYNOPSIS
  Build our 86Box fork with the NV1 device: the Rust core (crates/nv1-capi) as a staticlib, then
  86Box with -D NV1=ON in its own build dir. Output: emu\bin-nv1\86Box.exe. The stock build
  (emu\bin\86Box.exe, build-86box.ps1) is left alone.
.EXAMPLE
  pwsh -File emu\build-86box-nv1.ps1            # incremental
  pwsh -File emu\build-86box-nv1.ps1 -Clean
#>
param(
    [string]$Msys = 'C:\msys64',
    [string]$Preset = 'regular',
    [switch]$Clean
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..").Path

Write-Host '==> cargo build nv1-capi (x86_64-pc-windows-gnu, release)' -ForegroundColor Cyan
& cargo +stable-x86_64-pc-windows-gnu build --release -p nv1-capi --target x86_64-pc-windows-gnu --manifest-path "$repo\Cargo.toml"
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$unix = { param($p) ($p -replace '\\', '/') -replace '^([A-Za-z]):', { '/' + $_.Groups[1].Value.ToLower() } }
$src = & $unix "$PSScriptRoot\86Box"
$build = "$src/build/nv1"
$repoU = & $unix $repo
$cmakeRepo = $repo -replace '\\', '/'
$cleanCmd = if ($Clean) { "rm -rf '$build' && " } else { '' }
$cmd = "$cleanCmd cd '$src' && cmake -S . -B '$build' --preset $Preset -D QT=ON -D DISCORD=OFF -D AUTOMATION=ON -D NV1=ON -D NV1_CORE_DIR='$cmakeRepo' && cmake --build '$build' && mkdir -p '$repoU/emu/bin-nv1' && cp -f '$build/src/86Box.exe' '$repoU/emu/bin-nv1/86Box.exe'"
$env:MSYSTEM = 'UCRT64'
$env:CHERE_INVOKING = '1'
Write-Host '==> cmake (NV1=ON) + ninja' -ForegroundColor Cyan
& "$Msys\usr\bin\bash.exe" --login -c $cmd
if ($LASTEXITCODE -ne 0) { throw "86Box build failed ($LASTEXITCODE)" }
Write-Host "Built: $repo\emu\bin-nv1\86Box.exe" -ForegroundColor Green
