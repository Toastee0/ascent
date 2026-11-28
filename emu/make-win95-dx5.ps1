<#
.SYNOPSIS
  Make vm\win95\clean-osr2-dx5.img: a copy of the OSR2 golden image with the DirectDraw + Direct3D parts of
  Microsoft's DirectX 5.0 end-user redistributable installed. clean-osr2.img itself is only read.

.DESCRIPTION
  OSR2 ships DirectX 2.0a (DDRAW.DLL / D3DIM.DLL 4.03.00.1096): IDirectDraw2 but no IDirect3D2, so the DX5
  Direct3D backend can't run on it. DXSETUP.EXE from the redistributable has no unattended switch in DX5, so this
  script does what its DirectDraw/Direct3D INF sections do, the same way the test loop injects a program:

  1. Checks DX5ENG.EXE (emu\_dl\dx5\, from archive.org, see platform\win95\README.md) against its SHA-256 and
     unpacks it with 7-Zip (it is an IExpress cabinet) into emu\_dl\dx5\x\. Nothing from it runs on the host.
  2. Copies clean-osr2.img to vm\win95\clean-osr2-dx5.tmp.img and, offline with mtools, writes the files listed in
     DIRECTX.INF's [DirectX DirectDraw Subsection] and [DirectX Direct3D Subsection] plus DDHELP.EXE and MTRR.VXD
     into C:\WINDOWS\SYSTEM (offline, so nothing is in use), and D3D.INF / DDRAW.INF / DXVER.INF into C:\ASCENT\DX5.
     DirectSound, DirectInput, DirectPlay and the redistributable's display/sound drivers are left alone.
  3. Boots it through run-in-win95.ps1 -Golden <tmp> with -PreCmd lines that apply the three INFs
     (RUNDLL SETUPX.DLL,InstallHinfSection DefaultInstall 128 ...: the D3D driver registry keys, DDraw
     compatibility keys + MTRR, and HKLM\Software\Microsoft\DirectX Version = 4.05.00.0155), then runs
     ASCENT95.EXE /d3dprobe as a smoke test, and shuts Windows down.
  4. Removes C:\ASCENT and the StartUp entry from that disk, saves it as vm\win95\clean-osr2-dx5.img (read-only),
     and deletes the tmp image.

  Like run-in-win95.ps1 it refuses to run while any 86Box is open, and it never touches vm\w95-osr2 or
  clean-osr2.img (other than reading it).
.EXAMPLE
  pwsh -File emu\make-win95-dx5.ps1
#>
param([switch]$Force)
$ErrorActionPreference = 'Stop'
$Emu = $PSScriptRoot
$Golden = "$Emu\vm\win95\clean-osr2.img"
$Dst = "$Emu\vm\win95\clean-osr2-dx5.img"
$Tmp = "$Emu\vm\win95\clean-osr2-dx5.tmp.img"
$Redist = "$Emu\_dl\dx5\DX5ENG.EXE"
$RedistSha = 'b6e119062bcd618a2135c41310f22c22184f56b44ca4df0788297779033461a1'
$X = "$Emu\_dl\dx5\x"
$Disk = "$Emu\vmdisk.ps1"
$Probe = Resolve-Path "$Emu\..\platform\win95\out\ASCENT95.EXE"

if (Get-Process 86Box -ErrorAction SilentlyContinue) { throw '86Box is already running; close it first' }
if ((Test-Path $Dst) -and -not $Force) { throw "$Dst exists (use -Force to rebuild it)" }
if (-not (Test-Path $Redist)) {
    New-Item -ItemType Directory -Force (Split-Path $Redist) | Out-Null
    Write-Host '==> downloading DX5ENG.EXE from archive.org' -ForegroundColor Cyan
    Invoke-WebRequest 'https://archive.org/download/DX5ENG/DX5ENG.EXE' -OutFile $Redist
}
$sha = (Get-FileHash $Redist -Algorithm SHA256).Hash.ToLower()
if ($sha -ne $RedistSha) { throw "DX5ENG.EXE SHA-256 mismatch: $sha" }
if (-not (Test-Path "$X\DIRECTX.INF")) {
    $7z = 'C:\Program Files\7-Zip\7z.exe'
    if (-not (Test-Path $7z)) { throw '7-Zip is needed to unpack DX5ENG.EXE' }
    & $7z x -y "-o$X" $Redist | Out-Null
    if ($LASTEXITCODE) { throw '7z failed' }
}

# file list from DIRECTX.INF (what DXSETUP would copy for DirectDraw + Direct3D)
$inf = Get-Content "$X\DIRECTX.INF"
$files = @('ddhelp.exe', 'mtrr.vxd'); $in = $false
foreach ($l in $inf) {
    if ($l -match '^\[(.+)\]') { $in = $Matches[1] -in 'DirectX DirectDraw Subsection', 'DirectX Direct3D Subsection'; continue }
    if ($in -and $l -match '^\s*\d+,\s*([^,]+),') { $files += $Matches[1].Trim() }
}
Write-Host "==> $($files.Count) DirectX 5 files: $($files -join ' ')" -ForegroundColor Cyan

Write-Host "==> copy $Golden -> $Tmp" -ForegroundColor Cyan
Copy-Item $Golden $Tmp -Force; Set-ItemProperty $Tmp IsReadOnly $false
foreach ($f in $files) {
    $src = Get-ChildItem $X -Filter $f | Select-Object -First 1
    if (-not $src) { throw "missing $f in the redistributable" }
    & $Disk put $Tmp $src.FullName /WINDOWS/SYSTEM/ | Out-Null
}
& $Disk mkdir $Tmp /ASCENT/DX5 2>$null | Out-Null
foreach ($f in 'D3D.INF', 'DDRAW.INF', 'DXVER.INF') { & $Disk put $Tmp "$X\$f" /ASCENT/DX5/ | Out-Null }

$pre = foreach ($f in 'D3D.INF', 'DDRAW.INF', 'DXVER.INF') {
    "START /W RUNDLL.EXE SETUPX.DLL,InstallHinfSection DefaultInstall 128 C:\ASCENT\DX5\$f"
}
$pre += 'ECHO ASCENT-DX5-INF-DONE > COM1'
& "$Emu\run-in-win95.ps1" $Probe -Args_ '/d3dprobe' -Golden $Tmp -PreCmd $pre
$rc = $LASTEXITCODE
if ($rc -eq 2) { throw 'VM run timed out; image not saved' }

$Run = "$Emu\vm\w95-test\run.img"
& $Disk deltree $Run /ASCENT | Out-Null
& $Disk mkdir $Run /ASCENT | Out-Null   # run-in-win95 expects C:\ASCENT to exist, as in clean-osr2.img
& $Disk del $Run '/WINDOWS/Start Menu/Programs/StartUp/RUNTEST.BAT' | Out-Null
if (Test-Path $Dst) { Set-ItemProperty $Dst IsReadOnly $false; Remove-Item $Dst }
Move-Item $Run $Dst
Set-ItemProperty $Dst IsReadOnly $true
Remove-Item $Tmp -Force
Write-Host "==> $Dst (read-only); smoke test exit code $rc" -ForegroundColor Green
