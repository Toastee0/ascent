<#
.SYNOPSIS
  Copy files in/out of a VM hard-disk image from Windows, without booting it (mtools, FAT12/16/32).
  The partition offset is read from the MBR, so it works for the FreeDOS FAT16 image and for a
  Win95 OSR2 FAT32 image alike. 86Box must not be running with that image.

.EXAMPLE
  pwsh -File emu\vmdisk.ps1 ls   emu\vm\p166\disk.img /ASCENT
  pwsh -File emu\vmdisk.ps1 put  emu\vm\p166\disk.img platform\dos\out\ASCENT.EXE /ASCENT/
  pwsh -File emu\vmdisk.ps1 get  emu\vm\p166\disk.img /ASCENT/OUT/RESULT.TXT .\out\
  pwsh -File emu\vmdisk.ps1 del  emu\vm\p166\disk.img /ASCENT/RUN.BAT
  pwsh -File emu\vmdisk.ps1 mkdir emu\vm\w95-p166\w95.img "/WINDOWS/Start Menu/Programs/StartUp"
  pwsh -File emu\vmdisk.ps1 info emu\vm\w95-p166\w95.img           # partition table + offset

  Raw mtools equivalent (MSYS2 UCRT64 shell; partition 1 at LBA 63 = byte 32256):
    mcopy -o -i disk.img@@32256 ASCENT.EXE ::/ASCENT/
    mcopy -i disk.img@@32256 ::/ASCENT/OUT/RESULT.TXT .
  Note: native mtools treats "C:..." as a DOS drive, so pass host files as relative paths
  (this script handles that by changing directory).
#>
param(
    [Parameter(Mandatory, Position = 0)][ValidateSet('ls', 'put', 'get', 'del', 'deltree', 'mkdir', 'info')][string]$Op,
    [Parameter(Mandatory, Position = 1)][string]$Image,
    [Parameter(Position = 2)][string]$A,
    [Parameter(Position = 3)][string]$B,
    [int]$Partition = 1,
    [string]$Msys = 'C:\msys64'
)
$ErrorActionPreference = 'Stop'
$env:MTOOLS_SKIP_CHECK = '1'
$Mt = "$Msys\ucrt64\bin"
$img = (Resolve-Path $Image).Path
$fs = [IO.File]::OpenRead($img); $mbr = [byte[]]::new(512); [void]$fs.Read($mbr, 0, 512); $fs.Close()
if ($mbr[510] -ne 0x55 -or $mbr[511] -ne 0xAA) { throw "$img has no MBR (blank image? install/partition it first)" }
$parts = foreach ($i in 0..3) {
    $o = 446 + 16 * $i
    [pscustomobject]@{ N = $i + 1; Boot = ('{0:X2}' -f $mbr[$o]); Type = ('{0:X2}' -f $mbr[$o + 4])
        Lba = [BitConverter]::ToUInt32($mbr, $o + 8); Sectors = [BitConverter]::ToUInt32($mbr, $o + 12) }
}
$p = $parts[$Partition - 1]
if ($p.Type -eq '00') { throw "partition $Partition is empty" }
if ($p.Type -in '05', '0F') { throw "partition $Partition is an extended partition; logical drives aren't supported here" }
$spec = ($img -replace '\\', '/') + "@@$([uint64]$p.Lba * 512)"
function M([string]$tool, [string[]]$a) { & "$Mt\$tool.exe" @a; if ($LASTEXITCODE) { throw "$tool failed ($LASTEXITCODE)" } }
function Dos([string]$x) { '::' + ($x -replace '\\', '/') }

switch ($Op) {
    'info' { $parts | Format-Table; "mtools image spec for partition ${Partition}: $spec"; M minfo @('-i', $spec, '::') }
    'ls' { M mdir @('-i', $spec, (Dos ($A ? $A : '/'))) }
    'mkdir' { M mmd @('-D', 's', '-i', $spec, (Dos $A)) }
    'del' { M mdel @('-i', $spec, (Dos $A)) }
    'deltree' { M mdeltree @('-i', $spec, (Dos $A)) }
    'put' {
        $src = Get-Item $A
        Push-Location (Split-Path $src.FullName -Parent)
        $dst = Dos ($B ? $B : '/')
        $tgt = if ($dst.EndsWith('/')) { $dst + $src.Name } else { $dst }
        # mcopy -o still prompts (and hangs) for read-only/system targets such as MSDOS.SYS
        if (-not $src.PSIsContainer) { & "$Mt\mattrib.exe" -r -s -h -i $spec $tgt 2>$null | Out-Null }
        try { M mcopy @('-s', '-o', '-i', $spec, $src.Name, $dst) } finally { Pop-Location }
    }
    'get' {
        $dst = $B ? $B : '.'
        New-Item -ItemType Directory -Force $dst | Out-Null
        Push-Location $dst
        try { M mcopy @('-s', '-n', '-o', '-i', $spec, (Dos $A), '.') } finally { Pop-Location }
    }
}
