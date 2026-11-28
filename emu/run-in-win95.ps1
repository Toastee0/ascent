<#
.SYNOPSIS
  Win95 OSR2 dev loop: fresh copy of the golden image -> inject exe + StartUp entry -> boot headless
  -> wait for ASCENT-DONE on COM1 -> shut down -> extract and print results.

.DESCRIPTION
  1. Copies emu\vm\win95\clean-osr2.img (read-only golden snapshot) to emu\vm\w95-test\run.img,
     so every run starts from the same clean Windows and the golden image is never written.
     86box.cfg for vm\w95-test is generated from vm\w95-p166 (-RamMB 16 default, or 32).
  2. mtools (vmdisk.ps1) writes <Exe> (+ TEST.TXT next to it, or -Extra) to C:\ASCENT\ and
     C:\ASCENT\RUNTEST.BAT, plus a copy of it in C:\WINDOWS\Start Menu\Programs\StartUp\, so it runs at the
     first logon:
        START /W <EXE> <Args>   (Win95 COMMAND.COM waits for a Windows app with START /W)
        COPY RESULT.TXT OUT\ ; TYPE RESULT.TXT > COM1 ; ECHO ASCENT-DONE > COM1
        RUNDLL.EXE USER.EXE,ExitWindows
     Windows then stops at "You must quit this program before you quit Windows" (the batch's own DOS box is
     still running), so the host presses Enter (= OK) 5 s after ASCENT-DONE; otherwise the disk is left dirty.
  3. 86Box with the automation socket, fast-forward on: wait serial ASCENT-DONE (emulated timeout),
     then let Windows shut down (up to 60 s emulated), screenshot, quit.
  4. Prints COM1 (which already carries RESULT.TXT) and copies C:\ASCENT\OUT\* (RESULT.TXT and any *.BMP
     the program wrote, e.g. D3DSHOT.BMP) from the image to vm\w95-test\out\. Exit: 0 if all checks pass,
     1 if a check failed, 2 on timeout.
  -Golden picks another read-only base image, e.g. vm\win95\clean-osr2-dx5.img (OSR2 + DirectX 5, made by
  make-win95-dx5.ps1). -PreCmd adds batch lines that run before the program (make-win95-dx5.ps1 uses it).
  -AudioDir records every emulated audio stream (SB16 digital = main, OPL = music, ...) to WAV files there.
.EXAMPLE
  pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE
  pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE -RamMB 32 -Args_ /test
  pwsh -File emu\run-in-win95.ps1 platform\win95\out\ASCENT95.EXE -Args_ /d3dprobe -Golden emu\vm\win95\clean-osr2-dx5.img
#>
param(
    [Parameter(Mandatory, Position = 0)][string]$Exe,
    [string]$Args_ = '/test',
    [string[]]$Extra = @(),
    [ValidateSet(16, 32)][int]$RamMB = 16,
    [int]$TimeoutSec = 600,            # emulated seconds, boot + test
    [int]$Port = 7189,
    [string]$Golden = "$PSScriptRoot\vm\win95\clean-osr2.img",
    [string[]]$PreCmd = @(),           # extra RUNTEST.BAT lines run (in C:\ASCENT) before the program
    [switch]$KeepDisk,                 # reuse run.img instead of a fresh golden copy
    [string]$AudioDir = ''             # record the emulated sound card (86Box 'audio start') as WAVs here
)
$ErrorActionPreference = 'Stop'
$Emu = $PSScriptRoot
$Vm = "$Emu\vm\w95-test"; $Img = "$Vm\run.img"; $Out = "$Vm\out"
$Disk = "$Emu\vmdisk.ps1"
$sw = [Diagnostics.Stopwatch]::StartNew()
if (Get-Process 86Box -ErrorAction SilentlyContinue) { throw '86Box is already running; close it first' }
New-Item -ItemType Directory -Force $Vm, $Out, "$Vm\nvr" | Out-Null
Get-ChildItem $Out -File -ErrorAction SilentlyContinue | Remove-Item

# VM config from the w95-p166 template; reuse the install VM's CMOS so the BIOS doesn't stop at F1
$cfg = (Get-Content "$Emu\vm\w95-osr2\86box.cfg") -replace '^mem_size = .*', "mem_size = $($RamMB * 1024)" -replace '^hdd_01_fn = .*', 'hdd_01_fn = run.img'
Set-Content "$Vm\86box.cfg" $cfg
# Read-only use of the user's VM: copy its CMOS so this test VM boots the same way. Never write to w95-osr2.
foreach ($n in Get-ChildItem "$Emu\vm\w95-osr2\nvr" -ErrorAction SilentlyContinue) { Copy-Item $n.FullName "$Vm\nvr\" -Force }

if (-not $KeepDisk -or -not (Test-Path $Img)) {
    Write-Host "==> fresh disk from $Golden" -ForegroundColor Cyan
    Copy-Item $Golden $Img -Force; Set-ItemProperty $Img IsReadOnly $false
}
$ExeItem = Get-Item $Exe
if (-not $PSBoundParameters.ContainsKey('Extra')) { $t = Join-Path $ExeItem.DirectoryName 'TEST.TXT'; if (Test-Path $t) { $Extra = @($t) } }
Write-Host "==> inject $($ExeItem.Name) $($Extra | ForEach-Object { Split-Path $_ -Leaf }) + StartUp entry" -ForegroundColor Cyan
& $Disk mkdir $Img /ASCENT/OUT 2>$null | Out-Null
& $Disk put $Img $ExeItem.FullName /ASCENT/ | Out-Null
foreach ($e in $Extra) { & $Disk put $Img $e /ASCENT/ | Out-Null }
$exe = $ExeItem.Name.ToUpper()
$bat = @('@ECHO OFF', 'C:', 'CD \ASCENT', 'ECHO ASCENT-START > COM1') + $PreCmd + @("START /W $exe $Args_",
    'ECHO ASCENT-EXIT %ERRORLEVEL% > COM1', 'IF EXIST RESULT.TXT COPY RESULT.TXT OUT\RESULT.TXT > NUL', 'IF EXIST *.BMP COPY *.BMP OUT > NUL',
    'IF EXIST RESULT.TXT TYPE RESULT.TXT > COM1', 'ECHO ASCENT-DONE > COM1', 'RUNDLL.EXE USER.EXE,ExitWindows') -join "`r`n"
$tmp = Join-Path ([IO.Path]::GetTempPath()) "w95run-$PID"; New-Item -ItemType Directory -Force $tmp | Out-Null
[IO.File]::WriteAllText("$tmp\RUNTEST.BAT", $bat + "`r`n", [Text.Encoding]::ASCII)
& $Disk put $Img "$tmp\RUNTEST.BAT" /ASCENT/ | Out-Null
& $Disk put $Img "$tmp\RUNTEST.BAT" '/WINDOWS/Start Menu/Programs/StartUp/' | Out-Null
Remove-Item -Recurse -Force $tmp

Write-Host "==> boot Win95 ($RamMB MB, fast-forward)" -ForegroundColor Cyan
$tok = Join-Path ([IO.Path]::GetTempPath()) "w95run-$PID.token"
$p = Start-Process "$Emu\bin\86Box.exe" -PassThru -WindowStyle Minimized -ArgumentList @('--vmpath', $Vm, '--rompath', "$Emu\roms",
    '--global', "$Emu\vm\86box-global.cfg", '--noconfirm', '--automation', "tcp:127.0.0.1:$Port", '--automation-token-file', $tok, '--logfile', "$Out\86box.log")
trap { if ($p -and -not $p.HasExited) { $p.Kill() }; break }
$c = $null; for ($i = 0; $i -lt 150 -and -not $c; $i++) { Start-Sleep -Milliseconds 200; try { if (Test-Path $tok) { $c = [Net.Sockets.TcpClient]::new('127.0.0.1', $Port) } } catch { } }
if (-not $c) { throw 'automation socket never came up' }
$c.ReceiveTimeout = 600000
$s = $c.GetStream(); $rd = [IO.StreamReader]::new($s); $wr = [IO.StreamWriter]::new($s); $wr.AutoFlush = $true; $wr.NewLine = "`n"
function Cmd($l) { $wr.WriteLine($l); $r = $rd.ReadLine(); if ($null -eq $r) { throw "closed after $l" }; $r | ConvertFrom-Json }
Cmd ('auth ' + (Get-Content $tok -Raw).Trim()) | Out-Null
Cmd 'ff on' | Out-Null
if ($AudioDir) { New-Item -ItemType Directory -Force $AudioDir | Out-Null; Cmd "audio start $((Resolve-Path $AudioDir).Path)" | Out-Null }
$done = $false
for ($t = 0; $t -lt $TimeoutSec -and -not $done; $t += 10) {
    $done = [bool](Cmd 'wait serial 10000 1 0 ASCENT-DONE').matched
    if (-not $done) { $f1 = Cmd 'wait text 1 Press F1 to continue'; if ($f1.matched) { Cmd 'key down 0x3b' | Out-Null; Cmd 'key up 0x3b' | Out-Null } }
}
$st = @(Cmd 'status') | Where-Object { $_.PSObject.Properties.Name -contains 'ms' } | Select-Object -First 1
$emuSec = if ($st) { [double]$st.ms / 1000 } else { [double]::NaN }
Write-Host ("    {0} at {1:N1} s emulated, {2:N1} s wall" -f ($(if ($done) { 'ASCENT-DONE' } else { 'TIMEOUT' }), $emuSec, $sw.Elapsed.TotalSeconds))
if ($done) {
    # let ExitWindows run; Win95 shows "It's now safe to turn off" (no soft-off on this AT board)
    Cmd 'step 5000' | Out-Null
    Cmd 'key down 0x1c' | Out-Null; Cmd 'key up 0x1c' | Out-Null   # Enter: OK in "You must quit this program..."
    Cmd 'step 30000' | Out-Null
}
if ($AudioDir) { $wr.WriteLine('audio stop'); Write-Host "    audio: $($rd.ReadLine())" }
Cmd "screenshot $Out\screen.png" | Out-Null
$ser = Cmd 'serial read 1 0'
$com = if ($ser.data) { -join ($ser.data -split '(..)' | Where-Object { $_ } | ForEach-Object { [char][Convert]::ToByte($_, 16) }) } else { '' }
[IO.File]::WriteAllText("$Out\com1.log", $com)
try { $wr.WriteLine('quit'); $null = $rd.ReadLine() } catch { }
$c.Close(); if (-not $p.WaitForExit(20000)) { $p.Kill() }

& $Disk get $Img '/ASCENT/OUT/*' $Out 2>$null | Out-Null
Write-Host '----- COM1 -----' -ForegroundColor Cyan
$com
Write-Host ("==> {0:N1} s total; outputs in {1}" -f $sw.Elapsed.TotalSeconds, $Out) -ForegroundColor Cyan
if (-not $done) { exit 2 }
$m = [regex]::Match($com, 'RESULT: (\d+)/(\d+)')
if ($m.Success -and $m.Groups[1].Value -ne $m.Groups[2].Value) { exit 1 }
exit 0
