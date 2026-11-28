<#
.SYNOPSIS
  Run a Win95 program on the emulated S3 Trio64 + 3dfx Voodoo Graphics VM (emu\vm\voodoo:
  Pentium MMX 200, 32 MB, SB16, Win95 OSR2 + DirectX 5, Voodoo reference driver 3.01.00),
  like Carc's Compaq Presario 7222. Same steps and options as nv1-w95-run.ps1, which it calls
  with this VM's directory, checkpoint and port.
.EXAMPLE
  pwsh -File emu\voodoo-w95-run.ps1 platform\win95\out\ASCENT95.EXE -Args_ '/d3dprobe'
  pwsh -File emu\voodoo-w95-run.ps1 platform\win95\out\ASCENT95.EXE -Args_ '/play /secs:15 /screens' `
      -Extra gamedata\DESCENT.HOG, gamedata\DESCENT.PIG -Collect HARDWARE.BMP, RESULT.TXT
#>
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Args_ = '',
    [int]$BootSec = 140,
    [int]$RunSec = 60,
    [string[]]$Collect = @('RESULT.TXT', 'D3DSHOT.BMP'),
    [string[]]$During = @(),
    [string[]]$Extra = @(),
    [string]$RecordDir = '',
    # The first VM (emu\vm\voodoo: DX5 + 3dfx 3.01.00) hangs in DirectDrawCreate on the 3dfx
    # driver. The default is the user's own setup (emu\vm\voodoo7: DX7 + their drivers,
    # 2026-11-02), where the game uses the Voodoo at ~58 fps.
    [switch]$OldDx5
)
$ErrorActionPreference = 'Stop'
$vmDir, $cp, $port = if ($OldDx5) { 'voodoo', 'w95-dx5-voodoo.img', 7195 } else { 'voodoo7', 'w95-dx7-user.img', 7196 }
& "$PSScriptRoot\nv1-w95-run.ps1" -Exe $Exe -Args_ $Args_ -Vm "$PSScriptRoot\vm\$vmDir" -Checkpoint $cp -Port $port `
    -BootSec $BootSec -RunSec $RunSec -Collect $Collect -During $During -Extra $Extra -RecordDir $RecordDir
