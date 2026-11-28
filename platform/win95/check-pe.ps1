<#
.SYNOPSIS
  Check a PE32 against Windows 95 OSR2 loader constraints and an import allow-list.

.DESCRIPTION
  Uses llvm-objdump (from the pinned toolchain's llvm-tools component) to read
  the headers, sections and import table, prints the relevant fields, and FAILS
  (exit 1) on anything Win95 OSR2 would reject or that is not on the allow-list
  (win95-exports.txt). Never executes the file.

  -DumpExports <dll> prints a DLL's export names in allow-list format instead
  (for refreshing win95-exports.txt from a real Win95 install later).

.EXAMPLE
  pwsh -File platform/win95/check-pe.ps1 -Exe platform/win95/out/ASCENT95.EXE
  pwsh -File platform/win95/check-pe.ps1 -DumpExports D:\WINDOWS\SYSTEM\KERNEL32.DLL
#>
param(
    [string]$Exe = (Join-Path $PSScriptRoot 'out\ASCENT95.EXE'),
    [string]$AllowList = (Join-Path $PSScriptRoot 'win95-exports.txt'),
    [string]$Objdump = '',
    [string]$DumpExports = ''
)
$ErrorActionPreference = 'Stop'

if (-not $Objdump) {
    Push-Location $PSScriptRoot   # picks up rust-toolchain.toml
    try {
        $sysroot = (& rustc --print sysroot).Trim()
        $hostTriple = ((& rustc -vV) | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
    } finally { Pop-Location }
    $Objdump = Join-Path $sysroot "lib\rustlib\$hostTriple\bin\llvm-objdump.exe"
}
if (-not (Test-Path $Objdump)) { throw "llvm-objdump not found at $Objdump (rustup component add llvm-tools)" }

if ($DumpExports) {
    $p = & $Objdump -p $DumpExports
    $dll = ((Split-Path $DumpExports -Leaf).ToLower())
    "[$dll]"
    $in = $false
    foreach ($l in $p) {
        if ($l -match '^Export Table:') { $in = $true; continue }
        if ($in -and $l -match '^\s+\d+\s+0x[0-9a-f]+\s+(\S+)') { $Matches[1] }
    }
    exit 0
}

$errors = New-Object System.Collections.Generic.List[string]
$warnings = New-Object System.Collections.Generic.List[string]
function Fail($m) { $errors.Add($m) }
function Warn($m) { $warnings.Add($m) }

$dump = & $Objdump -p -h $Exe
if ($LASTEXITCODE) { throw "llvm-objdump failed on $Exe" }

# ---------------------------------------------------------------- headers
function Field($name) {
    $m = $dump | Select-String "^$name\s+(\S+)" | Select-Object -First 1
    if (-not $m) { return $null }
    return $m.Matches[0].Groups[1].Value
}
function Hex($s) { [Convert]::ToUInt32($s, 16) }

$fmt = ($dump | Select-String 'file format (\S+)').Matches[0].Groups[1].Value
$chars = Hex (Field 'Characteristics')
$f = [ordered]@{
    'file format'            = $fmt
    'Characteristics'        = ('0x{0:x4}' -f $chars)
    'Magic'                  = Field 'Magic'
    'AddressOfEntryPoint'    = Field 'AddressOfEntryPoint'
    'ImageBase'              = Field 'ImageBase'
    'SectionAlignment'       = Field 'SectionAlignment'
    'FileAlignment'          = Field 'FileAlignment'
    'MajorOSystemVersion'    = Field 'MajorOSystemVersion'
    'MinorOSystemVersion'    = Field 'MinorOSystemVersion'
    'MajorSubsystemVersion'  = Field 'MajorSubsystemVersion'
    'MinorSubsystemVersion'  = Field 'MinorSubsystemVersion'
    'Win32Version'           = Field 'Win32Version'
    'SizeOfImage'            = Field 'SizeOfImage'
    'SizeOfHeaders'          = Field 'SizeOfHeaders'
    'Subsystem'              = Field 'Subsystem'
    'DllCharacteristics'     = Field 'DllCharacteristics'
    'SizeOfStackReserve'     = Field 'SizeOfStackReserve'
    'SizeOfStackCommit'      = Field 'SizeOfStackCommit'
}
Write-Host "PE header fields of $Exe"
foreach ($k in $f.Keys) { Write-Host ('  {0,-24}{1}' -f $k, $f[$k]) }

if ($fmt -ne 'coff-i386') { Fail "machine/format is $fmt, expected coff-i386 (PE32 i386)" }
if ($f.Magic -ne '010b') { Fail "Magic $($f.Magic) is not PE32 (010b)" }
if ($chars -band 0x2000) { Fail 'image is a DLL' }
if (-not ($chars -band 0x0002)) { Fail 'IMAGE_FILE_EXECUTABLE_IMAGE not set' }
if ([int]$f.MajorSubsystemVersion -ne 4) { Fail "MajorSubsystemVersion $($f.MajorSubsystemVersion) != 4 (Win95 refuses >4: 'requires a newer version of Windows')" }
if ([int]$f.MinorSubsystemVersion -ne 0) { Warn "MinorSubsystemVersion $($f.MinorSubsystemVersion) (4.0 expected)" }
if ([int]$f.MajorOSystemVersion -gt 4) { Fail "MajorOperatingSystemVersion $($f.MajorOSystemVersion) > 4" }
if ((Hex $f.Win32Version) -ne 0) { Fail 'Win32VersionValue must be 0' }
if ((Hex $f.Subsystem) -notin 2, 3) { Fail "Subsystem $($f.Subsystem) is not WINDOWS_GUI(2)/WINDOWS_CUI(3)" }
if ((Hex $f.SectionAlignment) -ne 0x1000) { Fail "SectionAlignment $($f.SectionAlignment) != 0x1000" }
$fa = Hex $f.FileAlignment
if ($fa -lt 0x200 -or $fa -gt 0x1000 -or ($fa -band ($fa - 1))) { Fail "FileAlignment $($f.FileAlignment) not a power of two in 0x200..0x1000" }
if ((Hex $f.DllCharacteristics) -ne 0) { Warn "DllCharacteristics $($f.DllCharacteristics) != 0 (ignored by Win95, but unexpected)" }

# ---------------------------------------------------------------- data directories
$dirs = @{}
foreach ($m in ($dump | Select-String '^Entry ([0-9a-f]) ([0-9a-f]{8}) ([0-9a-f]{8})\s+(.*)$')) {
    $g = $m.Matches[0].Groups
    $dirs[[Convert]::ToInt32($g[1].Value, 16)] = @{ rva = Hex $g[2].Value; size = Hex $g[3].Value; name = $g[4].Value }
}
Write-Host '  data directories in use:'
foreach ($i in ($dirs.Keys | Sort-Object)) { if ($dirs[$i].size) { Write-Host ('    [{0,2}] rva {1:x8} size {2:x8} {3}' -f $i, $dirs[$i].rva, $dirs[$i].size, $dirs[$i].name) } }
$mustBeEmpty = @{ 3 = 'Exception (.pdata)'; 4 = 'Security/certificate'; 9 = 'TLS (static TLS / TLS callbacks: broken for LoadLibrary and unsupported cases on Win9x)'; 10 = 'Load Config (SafeSEH/CFG/CET)'; 11 = 'Bound Import'; 13 = 'Delay Import (needs helper not on Win95)'; 14 = 'CLR' }
foreach ($i in $mustBeEmpty.Keys) { if ($dirs[$i].size) { Fail "data directory $i ($($mustBeEmpty[$i])) is present" } }
$hasReloc = [bool]$dirs[5].size
if (-not $hasReloc -and (Hex $f.ImageBase) -ne 0x400000) { Fail "no relocations and ImageBase $($f.ImageBase) != 0x400000" }
if (-not $hasReloc) { Warn 'no base relocations (fixed image)' }
if ((Hex $f.ImageBase) -ne 0x400000) { Warn "ImageBase $($f.ImageBase) is not 0x400000 (Win95 relocates EXEs it cannot place)" }

# ---------------------------------------------------------------- sections
$secs = @()
foreach ($m in ($dump | Select-String '^\s*(\d+)\s+(\S+)\s+([0-9a-f]{8})\s+([0-9a-f]{8})\s*(.*)$')) {
    $g = $m.Matches[0].Groups
    $secs += [pscustomobject]@{ Name = $g[2].Value; Size = $g[3].Value; VMA = $g[4].Value; Type = $g[5].Value }
}
Write-Host '  sections:'
foreach ($s in $secs) {
    Write-Host ('    {0,-10} size {1} vma {2} {3}' -f $s.Name, $s.Size, $s.VMA, $s.Type)
    if ($s.Name.Length -gt 8) { Fail "section name '$($s.Name)' longer than 8 characters (string-table names; strip debug info)" }
    if ($s.Name -eq '.tls') { Fail 'a .tls section is present (no static TLS on Win95 for DLL-loaded code; keep it out)' }
}

# ---------------------------------------------------------------- imports
$allow = @{}; $deny = @{}; $mark = @{}; $section = $null
foreach ($raw in Get-Content $AllowList) {
    $line = ($raw -replace '#.*$', '').Trim()
    if (-not $line) { continue }
    if ($line -match '^\[(.+)\]$') { $section = $Matches[1].ToLower(); $allow[$section] = @{}; continue }
    if (-not $section) { continue }
    if ($line -match '^!(\S+)\s*(.*)$') { $deny["$section!$($Matches[1])"] = $Matches[2]; continue }
    $parts = $line -split '\s+'
    $allow[$section][$parts[0]] = $true
    if ($parts.Count -gt 1) { $mark["$section!$($parts[0])"] = $parts[1] }
}

$imports = @(); $dll = $null; $inImports = $false
foreach ($l in $dump) {
    if ($l -match '^The Import Tables:') { $inImports = $true; continue }
    if (-not $inImports) { continue }
    if ($l -match '^\S' -and $l -notmatch '^\s') { if ($l -notmatch '^The Import') { $inImports = $false }; continue }
    if ($l -match 'DLL Name:\s+(\S+)') { $dll = $Matches[1].ToLower(); continue }
    if ($l -match 'Hint/Ord') { continue }
    if ($dll -and $l -match '^\s+(\d+)\s+(\S+)\s*$') { $imports += [pscustomobject]@{ Dll = $dll; Name = $Matches[2] }; continue }
    if ($dll -and $l -match '^\s+(\d+)\s*$') { $imports += [pscustomobject]@{ Dll = $dll; Name = "#$($Matches[1])" } }
}
Write-Host "  imports ($($imports.Count)):"
foreach ($grp in ($imports | Group-Object Dll)) {
    Write-Host ("    {0}: {1}" -f $grp.Name, (($grp.Group | ForEach-Object Name) -join ' '))
}
foreach ($imp in $imports) {
    $key = "$($imp.Dll)!$($imp.Name)"
    if ($imp.Name.StartsWith('#')) { Fail "$key imported by ordinal (Win95 KERNEL32 rejects ordinal imports by apps; ordinals differ between Windows builds)"; continue }
    if (-not $allow.ContainsKey($imp.Dll)) { Fail "$key : DLL $($imp.Dll) is not in the allow-list"; continue }
    if ($deny.ContainsKey($key)) { Fail "$key : NOT on Win95 OSR2 ($($deny[$key]))"; continue }
    if (-not $allow[$imp.Dll].ContainsKey($imp.Name)) { Fail "$key : not on the Win95 OSR2 allow-list (add it only with a source)"; continue }
    if ($mark.ContainsKey($key)) { Warn "$key is marked $($mark[$key]) in the allow-list" }
}

foreach ($w in $warnings) { Write-Host "  WARN: $w" -ForegroundColor Yellow }
if ($errors.Count) {
    foreach ($e in $errors) { Write-Host "  FAIL: $e" -ForegroundColor Red }
    Write-Host "PE check FAILED ($($errors.Count) problem(s))" -ForegroundColor Red
    exit 1
}
Write-Host "PE check passed: Win95 OSR2 header constraints OK, $($imports.Count) imports all on the allow-list" -ForegroundColor Green
exit 0
