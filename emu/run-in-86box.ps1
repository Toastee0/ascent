<#
.SYNOPSIS
  Dev loop: inject a DOS exe into the 86Box P166 VM disk, boot it headlessly, wait for the run to
  finish, pull C:\ASCENT\OUT\*.TXT back out of the image and print it.

.DESCRIPTION
  1. mtools (MSYS2 UCRT64) writes <Exe> (+ -Extra files) to C:\ASCENT\ in disk.img, empties
     C:\ASCENT\OUT\ and writes C:\ASCENT\RUN.BAT, which AUTOEXEC.BAT CALLs at boot.
     RUN.BAT runs "<EXE> > C:\ASCENT\OUT\RESULT.TXT", copies RESULT.TXT to COM1 and then
     prints the sentinel ASCENT-DONE on COM1 and on screen.
  2. Starts 86Box (built with -D AUTOMATION=ON) with --automation on 127.0.0.1 (token auth).
     COM1 uses the "automation" serial backend (86box.cfg), so no host COM port is involved.
  3. Over the socket: optional fast-forward, then "wait serial ... ASCENT-DONE" (emulated-time
     timeout), a screenshot, the COM1 log, then "quit" (86Box closes the disk image cleanly).
  4. mcopy C:\ASCENT\OUT\*.TXT -> <Vm>\out\, prints them. Exit code 0 if the sentinel was seen
     and RESULT.TXT has "RESULT: n/n"; 1 if checks failed; 2 on timeout / no output.

  Win95 OSR2 variant (designed, not implemented until OSR2 is installed; see emu\README.md
  "Win95 dev loop"): same skeleton with -Os win95. Inject into the FAT32 w95.img with vmdisk.ps1,
  put ASCENTGO.BAT in \WINDOWS\Start Menu\Programs\StartUp, wait for ASCENT-DONE on COM1,
  "step 20000" so Windows can finish shutdown and flush, then quit and extract.

.EXAMPLE
  pwsh -File emu\run-in-86box.ps1 platform\dos\out\ASCENT.EXE
  pwsh -File emu\run-in-86box.ps1 platform\dos\out\ASCENT.EXE -Extra platform\dos\out\TEST.TXT -RealTime
  pwsh -File emu\run-in-86box.ps1 -NoRun     # remove RUN.BAT: next interactive boot goes to a prompt
#>
param(
    [Parameter(Position = 0)][string]$Exe,
    [string[]]$Extra = @(),            # default: TEST.TXT next to the exe, if present
    [string]$Args_ = '',               # command-line arguments for the exe
    [string]$Vm = "$PSScriptRoot\vm\p166",
    [string]$Disk = '',                # FreeDOS boot image to inject into (default <Vm>\disk.img)
    [string[]]$Commands = @(),         # DOS lines to run instead of an exe (redirect output to C:\ASCENT\OUT\*.TXT)
    [string]$Emu = "$PSScriptRoot\bin\86Box.exe",
    [string]$RomPath = "$PSScriptRoot\roms",
    [string]$Msys = 'C:\msys64',
    [int]$TimeoutSec = 180,            # emulated seconds to wait for ASCENT-DONE
    [int]$Port = 7186,
    [switch]$RealTime,                 # don't fast-forward (timing-sensitive tests)
    [string[]]$Inputs = @(),           # after the program prints ASCENT-INPUT-READY on COM1: 'MS:automation command' each,
                                       # MS emulated ms after the previous one (e.g. '500:key down 0x17', '200:mouse 40 0 1')
    [string]$AudioDir = '',            # record the emulated sound streams as WAVs here (86Box 'audio start')
    [switch]$Interactive,              # inject, then open 86Box normally (no automation, no wait)
    [switch]$NoRun                     # just remove RUN.BAT from the image and exit
)
$ErrorActionPreference = 'Stop'
$Vm = (Resolve-Path $Vm).Path            # .NET calls below don't follow PowerShell's cwd
$Emu = (Resolve-Path $Emu).Path; $RomPath = (Resolve-Path $RomPath).Path
if ($Disk) { $Disk = (Resolve-Path $Disk).Path }
$Mt = "$Msys\ucrt64\bin"
if (-not $Disk) { $Disk = Join-Path $Vm 'disk.img' }
$PartOff = 32256                       # LBA 63 * 512 (make-dos-disk.sh)
$Img = ((Resolve-Path $Disk).Path -replace '\\', '/') + "@@$PartOff"
$OutDir = Join-Path $Vm 'out'
$env:MTOOLS_SKIP_CHECK = '1'

function Mt([string]$tool, [string[]]$a) {
    # mtools reads "C:..." as a DOS drive, so host files are always passed as bare names
    # relative to the current directory (callers Push-Location first).
    $o = & "$Mt\$tool.exe" @a 2>&1
    if ($LASTEXITCODE -ne 0) { throw "$tool $($a -join ' ') failed: $o" }
    $o
}
function Put([string]$hostFile, [string]$dosPath) {
    $f = Get-Item $hostFile
    Push-Location $f.DirectoryName
    try { Mt mcopy @('-o', '-i', $Img, $f.Name, $dosPath) | Out-Null } finally { Pop-Location }
}

if (Get-Process 86Box -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Resolve-Path $Emu).Path }) {
    throw '86Box is already running (it would hold disk.img open). Close it first.'
}

# ---------- 1. inject ----------
if ($NoRun) {
    & "$Mt\mdel.exe" -i $Img ::/ASCENT/RUN.BAT 2>$null
    Write-Host 'RUN.BAT removed; the VM will boot to a C:\> prompt.'
    exit 0
}
if (-not $Exe -and -not $Commands) { throw 'usage: run-in-86box.ps1 <path-to-exe> | -Commands <dos lines>' }
$ExeItem = if ($Exe) { Get-Item $Exe } else { $null }
if ($ExeItem -and -not $PSBoundParameters.ContainsKey('Extra')) {
    $t = Join-Path $ExeItem.DirectoryName 'TEST.TXT'
    if (Test-Path $t) { $Extra = @($t) }
}
$sw = [Diagnostics.Stopwatch]::StartNew()
Write-Host "==> inject $(if ($ExeItem) { $ExeItem.Name } else { "$($Commands.Count) command(s)" }) $($Extra | ForEach-Object { Split-Path $_ -Leaf }) -> C:\ASCENT" -ForegroundColor Cyan
& "$Mt\mdeltree.exe" -i $Img ::/ASCENT/OUT 2>$null | Out-Null
Mt mmd @('-i', $Img, '::/ASCENT/OUT') | Out-Null
if ($ExeItem) { Put $ExeItem.FullName '::/ASCENT/' }
foreach ($e in $Extra) { Put $e '::/ASCENT/' }
$body = if ($ExeItem) { @("$($ExeItem.Name.ToUpper()) $Args_ > C:\ASCENT\OUT\RESULT.TXT") } else { $Commands }
$run = (@(
    '@ECHO OFF'
    'C:'
    'CD \ASCENT'
    'ECHO ASCENT-START > COM1'
) + $body + @(
    'ECHO ASCENT-EXIT %ERRORLEVEL% > COM1'
    'TYPE C:\ASCENT\OUT\RESULT.TXT > COM1'
    'ECHO ASCENT-DONE > COM1'
    'TYPE C:\ASCENT\OUT\RESULT.TXT'
    'ECHO ASCENT-DONE'
)) -join "`r`n"
$tmp = Join-Path ([IO.Path]::GetTempPath()) "ascent-run-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
[IO.File]::WriteAllText((Join-Path $tmp 'RUN.BAT'), $run + "`r`n", [Text.Encoding]::ASCII)
Put (Join-Path $tmp 'RUN.BAT') '::/ASCENT/RUN.BAT'

$common = @('--vmpath', $Vm, '--rompath', $RomPath, '--global', (Join-Path $Vm '..\86box-global.cfg'), '--noconfirm')
if ($Interactive) {
    Write-Host '==> starting 86Box (interactive)' -ForegroundColor Cyan
    Start-Process $Emu -ArgumentList ($common | ForEach-Object { if ($_ -match ' ') { "`"$_`"" } else { $_ } })
    exit 0
}

# ---------- 2. boot ----------
$tokenFile = Join-Path $tmp 'automation.token'
$logFile = Join-Path $OutDir '86box.log'
New-Item -ItemType Directory -Force $OutDir | Out-Null
Get-ChildItem $OutDir -Filter *.TXT -ErrorAction SilentlyContinue | Remove-Item
$a = $common + @('--automation', "tcp:127.0.0.1:$Port", '--automation-token-file', $tokenFile, '--logfile', $logFile)
Write-Host "==> boot 86Box (automation tcp:$Port, $(if ($RealTime) { 'real time' } else { 'fast-forward' }))" -ForegroundColor Cyan
$p = Start-Process $Emu -PassThru -WindowStyle Minimized -ArgumentList ($a | ForEach-Object { if ($_ -match ' ') { "`"$_`"" } else { $_ } })

trap { if ($p -and -not $p.HasExited) { $p.Kill() }; break }   # never leave 86Box holding the image
$client = $null; $deadline = (Get-Date).AddSeconds(30)
while (-not $client) {
    if ($p.HasExited) { throw "86Box exited early (code $($p.ExitCode)); see $logFile" }
    try { if (Test-Path $tokenFile) { $client = [Net.Sockets.TcpClient]::new('127.0.0.1', $Port) } } catch { }
    if (-not $client) { if ((Get-Date) -gt $deadline) { $p.Kill(); throw 'automation socket never came up' }; Start-Sleep -Milliseconds 200 }
}
$client.ReceiveTimeout = ($TimeoutSec * 4 + 60) * 1000
$stream = $client.GetStream()
$rd = [IO.StreamReader]::new($stream, [Text.Encoding]::ASCII)
$wr = [IO.StreamWriter]::new($stream, [Text.Encoding]::ASCII); $wr.NewLine = "`n"; $wr.AutoFlush = $true
function Cmd([string]$line) {
    $wr.WriteLine($line)
    $r = $rd.ReadLine()
    if ($null -eq $r) { throw "automation: connection closed after '$line'" }
    $r | ConvertFrom-Json
}
$auth = Cmd ("auth " + (Get-Content $tokenFile -Raw).Trim())
if (-not $auth.ok) { throw "automation auth failed: $($auth.error)" }
if (-not $RealTime) { Cmd 'ff on' | Out-Null }

# ---------- 3. wait ----------
# Wait in 5 s slices of emulated time. Between slices, answer the BIOS "Press F1 to continue"
# prompt (CMOS checksum error on the very first boot of a fresh VM, before 86Box has saved
# nvr\*.nvr; the NVR is saved on quit, so later boots don't stop).
if ($AudioDir) { New-Item -ItemType Directory -Force $AudioDir | Out-Null; $ar = Cmd "audio start $((Resolve-Path $AudioDir).Path)"; if (-not $ar.ok) { Write-Warning "audio start: $($ar.error)" } }
if ($Inputs) {
    # Scripted input: wait for the program's marker, then each command after its delay.
    $ready = $false; $waited = 0
    while (-not $ready -and $waited -lt $TimeoutSec * 1000) { $w = Cmd 'wait serial 2000 1 0 ASCENT-INPUT-READY'; $ready = [bool]$w.matched; $waited += 2000 }
    Write-Host "    ASCENT-INPUT-READY $(if ($ready) { 'seen' } else { 'NOT seen' }): $($Inputs.Count) scripted input(s)"
    if ($ready) {
        foreach ($in in $Inputs) {
            $ms, $c = $in -split ':', 2
            if ([int]$ms -gt 0) { Cmd "wait serial $([int]$ms) 1 0 ASCENT-NEVER-PRINTED" | Out-Null }
            $r = Cmd $c; if (-not $r.ok) { Write-Warning "input '$c': $($r.error)" }
        }
    }
}
$done = $false; $elapsed = 0
while (-not $done -and $elapsed -lt $TimeoutSec * 1000) {
    $w = Cmd "wait serial 5000 1 0 ASCENT-DONE"
    $done = [bool]$w.matched; $elapsed += 5000
    if (-not $done) {
        $f1 = Cmd 'wait text 1 Press F1 to continue'
        if ($f1.matched) { Write-Host '    BIOS stopped at "Press F1" (fresh CMOS): pressing F1'; Cmd 'key down 0x3b' | Out-Null; Cmd 'key up 0x3b' | Out-Null }
    }
}
if ($AudioDir) { $as = Cmd 'audio stop'; ($as | ConvertTo-Json -Compress -Depth 6) | Set-Content -Encoding ascii (Join-Path $AudioDir 'audio.json') }
$st = Cmd 'status'
Write-Host ("    {0} after {1:N1} s emulated, {2:N1} s wall" -f ($(if ($done) { 'ASCENT-DONE' } else { 'TIMEOUT' }), ($st.ms / 1000), $sw.Elapsed.TotalSeconds))
$shot = Join-Path $OutDir 'screen.png'
try { Cmd "screenshot $shot" | Out-Null } catch { }
$ser = Cmd 'serial read 1 0'
if ($ser.ok -and $ser.data) {
    $bytes = [byte[]]::new($ser.data.Length / 2)
    for ($i = 0; $i -lt $bytes.Length; $i++) { $bytes[$i] = [Convert]::ToByte($ser.data.Substring($i * 2, 2), 16) }
    [IO.File]::WriteAllBytes((Join-Path $OutDir 'com1.log'), $bytes)
}
try { $wr.WriteLine('quit'); $null = $rd.ReadLine() } catch { }
$client.Close()
if (-not $p.WaitForExit(15000)) { $p.Kill(); Write-Warning '86Box did not exit after quit; killed' }

# ---------- 4. extract ----------
Push-Location $OutDir
try {
    $files = & "$Mt\mdir.exe" -b -i $Img ::/ASCENT/OUT 2>$null | Where-Object { $_ -match '\.TXT$' }
    foreach ($f in $files) { Mt mcopy @('-n', '-o', '-i', $Img, $f, '.') | Out-Null }
} finally { Pop-Location }
Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue

$results = Get-ChildItem $OutDir -Filter *.TXT
foreach ($r in $results) {
    Write-Host "----- $($r.Name) -----" -ForegroundColor Cyan
    Get-Content $r.FullName
}
Write-Host ("==> {0:N1} s total; outputs in {1}" -f $sw.Elapsed.TotalSeconds, $OutDir) -ForegroundColor Cyan
$res = Join-Path $OutDir 'RESULT.TXT'
if (-not $done -or -not (Test-Path $res)) { exit 2 }
$m = Select-String -Path $res -Pattern 'RESULT: (\d+)/(\d+)' | Select-Object -Last 1
if ($m -and $m.Matches[0].Groups[1].Value -ne $m.Matches[0].Groups[2].Value) { exit 1 }
exit 0
