<#
.SYNOPSIS
  Run a Win95 program on the emulated NV1 (Diamond 2.30 drivers) from a clean checkpoint, then
  collect its output files. Uses only our own VM (emu\vm\nv1\w95dx5) and our own 86Box PID.

  1. restore the checkpoint (driver installed, DX5) and inject <Exe> into C:\ASCENT
  2. boot (fast-forward), dismiss any boot-time dialogs (DST clock notices). The default
     checkpoint has the NV1STUB.INF stub for the NV1's function 1 and Welcome turned off, so
     the "PCI Multimedia Device" wizard no longer appears (-OldCheckpoint: the checkpoint
     without it, and the old ~90 s of wizard dismissing).
  3. Start > Run "<Exe> <Args>", wait -RunSec emulated seconds, screenshot
  4. clean shutdown, copy the -Collect files from C:\ASCENT to <Vm>\out\run\
.EXAMPLE
  pwsh -File emu\nv1-w95-run.ps1 platform\win95\out\ASCENT95.EXE -Args '/d3dprobe' -Trace
#>
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Args_ = '',
    [string]$Vm = "$PSScriptRoot\vm\nv1\w95dx5",
    [string]$Checkpoint = 'w95-dx5-nvdrv-stub.img',
    [switch]$OldCheckpoint,            # w95-dx5-nvdrv.img: no function-1 stub, wizard dismissed each boot
    [int]$Port = 7193,
    [int]$BootSec = 0,                 # 0: 60 (stub checkpoint) or 140 (-OldCheckpoint)
    [int]$RunSec = 60,
    [string[]]$Collect = @('RESULT.TXT', 'D3DSHOT.BMP'),
    [string[]]$During = @(),           # automation commands run at the 'during' point (e.g. memr)
    [string[]]$Extra = @(),            # more files to put in C:\ASCENT (e.g. DESCENT.HOG/PIG)
    [string]$RecordDir = '',           # record the run here: 86Box 'record' (a PNG every 33 ms emulated) + 'audio' WAVs
    [switch]$Trace
)
$ErrorActionPreference = 'Stop'
if ($OldCheckpoint) { $Checkpoint = 'w95-dx5-nvdrv.img' }
# Clean checkpoints (no boot wizard or Welcome): the NV1 stub one and the user's own VMs.
$stub = $Checkpoint -like '*-stub.img' -or $Checkpoint -like '*-user.img'
if (-not $BootSec) { $BootSec = if ($stub) { 60 } else { 140 } }
$vmCtl = "$PSScriptRoot\nv1-vm.ps1"
$Vm = (Resolve-Path $Vm).Path
# One run at a time per VM, across every agent and shell: hold an exclusive lock file for
# the whole run. Released at the end of the run or on any error (the trap below): callers
# often run this script several times from one PowerShell process. Waits up to 45 min.
$lockPath = Join-Path $Vm 'run.lock'
$deadline = (Get-Date).AddMinutes(45)
$script:runLock = $null
while (-not $script:runLock) {
    try { $script:runLock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None') }
    catch {
        if ((Get-Date) -gt $deadline) { throw "VM busy: another nv1-w95-run holds $lockPath" }
        Start-Sleep 15
    }
}
trap {
    if ($script:runLock) { $script:runLock.Dispose(); $script:runLock = $null }
    break
}
while (Get-Process 86Box -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$PSScriptRoot\*" }) {
    if ((Get-Date) -gt $deadline) { throw 'an 86Box from emu\ is still running' }
    Start-Sleep 15   # e.g. one started by hand for the user: wait for it to be closed
}
$img = Join-Path $Vm 'w95.img'
$out = Join-Path $Vm 'out\run'
New-Item -ItemType Directory -Force $out | Out-Null
Get-ChildItem $out -File | Remove-Item

Copy-Item (Join-Path $Vm $Checkpoint) $img -Force
& pwsh -File "$PSScriptRoot\vmdisk.ps1" put $img (Resolve-Path $Exe).Path /ASCENT/ | Out-Null
# -Extra entries: "file" goes to C:\ASCENT\; "file=>SUBDIR" goes to C:\ASCENT\SUBDIR\.
# "file=>/ABS/DIR/" (leading slash) goes to that directory, e.g. "nvd3d.ini=>/WINDOWS/".
foreach ($e in $Extra) {
    $src, $sub = $e -split '=>', 2
    $dst = if (-not $sub) { '/ASCENT/' } elseif ($sub.StartsWith('/')) { $sub } else { "/ASCENT/$sub/" }
    if ($sub -and -not $sub.StartsWith('/')) { & pwsh -File "$PSScriptRoot\vmdisk.ps1" mkdir $img "/ASCENT/$sub" 2>$null | Out-Null }
    & pwsh -File "$PSScriptRoot\vmdisk.ps1" put $img (Resolve-Path $src).Path $dst | Out-Null
}
$exeName = Split-Path $Exe -Leaf

$startArgs = @{ Vm = $Vm; Port = $Port }
if ($Trace) { $startArgs.Trace = $true }
& $vmCtl start @startArgs
function Cmd([string[]]$c) { & $vmCtl cmd -Vm $Vm @c | Out-Null }
function Keys([string]$k, [int]$ms = 4000) { & $vmCtl type -Vm $Vm $k; Cmd @("step $ms") }
# Boot: wait until the screen stops changing (the desktop is up and idle) instead of a fixed
# time; -BootSec is only the upper limit. A clean checkpoint reaches its desktop in seconds
# (the user's Voodoo VM in ~5 s), the old fixed 60-140 s wait was most of every run.
$t0 = Get-Date
$prev = $null; $same = 0
while (((Get-Date) - $t0).TotalSeconds -lt $BootSec) {
    Start-Sleep 2
    Cmd @("screenshot $out\poll.png")
    $h = (Get-FileHash "$out\poll.png" -ErrorAction SilentlyContinue).Hash
    if ($h -and $h -eq $prev) { $same++ } else { $same = 0 }
    $prev = $h
    if ($same -ge 3 -and ((Get-Date) - $t0).TotalSeconds -ge 10) { break }
}
Remove-Item "$out\poll.png" -ErrorAction SilentlyContinue
Write-Host ("boot: screen idle after {0:N0} s" -f ((Get-Date) - $t0).TotalSeconds)
# Boot-time dialogs: the function-1 "PCI Multimedia Device" wizard, then (depending on the
# emulated clock, which follows the host: around a daylight-saving changeover) a DST notice
# and the Date/Time properties, then Welcome. Escape closes each of them and does nothing on
# a bare desktop, so the same keys work whichever dialogs appear. (Enter, Tab+Enter and
# Alt+F4 did not: on a desktop with no dialog, Alt+F4 opens Shut Down and the "r" below then
# picked Restart. That broke every run from 2026-10-25 02:00.)
if ($stub) {
    # No wizard, no Welcome: only the DST notice and date/time properties may still show.
    Keys '{ESC}' 3000
    Keys '{ESC}' 3000
    Keys '{ESC}' 3000
} else {
    Keys '{ESC}' 25000             # multimedia wizard: Cancel
    Keys '{ESC}' 15000             # DST notice (if shown)
    Keys '{ESC}' 20000             # date/time properties (if shown)
    Keys '{ESC}' 3000              # Welcome
    Keys '{ESC}' 3000              # anything left
}
Cmd @("screenshot $out\boot.png")
Keys '{CTRL+ESC}' 2000
Keys 'r' 3000
if ($RecordDir) {
    New-Item -ItemType Directory -Force $RecordDir | Out-Null
    $rd = (Resolve-Path $RecordDir).Path
    Cmd @("record start 33 $rd", "audio start $rd")
}
& $vmCtl type -Vm $Vm "C:\ASCENT\$exeName $Args_{ENTER}"
Cmd @("step $([int]($RunSec * 1000 / 3))", "screenshot $out\during.png")
if ($During) { & $vmCtl cmd -Vm $Vm @During | Tee-Object -FilePath "$out\during.txt" }
Cmd @("step $([int]($RunSec * 2000 / 3))", "screenshot $out\after.png")
if ($RecordDir) { Cmd @("record stop", "audio stop") }
& $vmCtl shutdown -Vm $Vm
foreach ($f in $Collect) {
    try { & pwsh -File "$PSScriptRoot\vmdisk.ps1" get $img "/ASCENT/$f" "$out\" | Out-Null } catch { }
}
$script:runLock.Dispose(); $script:runLock = $null
Get-ChildItem $out | Select-Object Name, Length
