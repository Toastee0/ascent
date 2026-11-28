<#
.SYNOPSIS
  Run out/ASCENT.EXE in DOSBox-X (Pentium CPU model, 16MB, PCI) headless,
  capturing stdout to out/RESULT.TXT and printing it.
  -Interactive opens a normal DOSBox-X window at the C:\ prompt instead.
#>
param(
    [string]$DosboxExe = "",
    [switch]$Interactive,
    [string]$Conf = ""
)
$ErrorActionPreference = 'Stop'
$Here = $PSScriptRoot
$Repo = (Resolve-Path (Join-Path $Here '..\..')).Path
if (-not $DosboxExe) { $DosboxExe = Join-Path $Repo 'tools\dosbox-x\bin\x64\Release\dosbox-x.exe' }
if (-not $Conf) { $Conf = Join-Path $Here 'dosbox\ascent-test.conf' }
if (-not (Test-Path $DosboxExe)) { throw "DOSBox-X not found at $DosboxExe (build.ps1 -FetchTools)" }
$Out = Join-Path $Here 'out'
$Result = Join-Path $Out 'RESULT.TXT'
Remove-Item $Result -ErrorAction SilentlyContinue

if ($Interactive) {
    & $DosboxExe -nopromptfolder -conf $Conf -c "mount c `"$Out`"" -c 'c:'
    exit 0
}

Write-Host "==> DOSBox-X: ASCENT.EXE > RESULT.TXT" -ForegroundColor Cyan
$argline = "-silent -nolog -nopromptfolder -conf `"$Conf`" -c `"mount c '$Out'`" -c c: -c `"ASCENT.EXE > RESULT.TXT`" -c exit"
$p = Start-Process -FilePath $DosboxExe -PassThru -WindowStyle Hidden -ArgumentList $argline
if (-not $p.WaitForExit(120000)) { $p.Kill(); throw 'DOSBox-X timed out after 120 s' }
if (-not (Test-Path $Result)) { throw 'no RESULT.TXT produced' }
Get-Content $Result
if (-not (Select-String -Path $Result -Pattern 'RESULT: (\d+)/\1 checks passed' -Quiet)) {
    Write-Host 'not all checks passed' -ForegroundColor Red
    exit 1
}
exit 0
