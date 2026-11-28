<#
.SYNOPSIS
  Boot the NV1 DOS VM (emu\vm\nv1\dos) in its own 86Box instance, wait for the DOS prompt, run
  automation commands, print the replies, then quit THAT instance only (tracked by PID).
.EXAMPLE
  pwsh -File emu\nv1-probe.ps1 'memr 0xe4000000 16' 'screenshot C:\tmp\a.png'
#>
param(
    [Parameter(ValueFromRemainingArguments)][string[]]$Commands,
    [string]$Vm = "$PSScriptRoot\vm\nv1\dos",
    [string]$Emu = "$PSScriptRoot\bin-nv1\86Box.exe",
    [int]$Port = 7191,
    [int]$BootSec = 40
)
$ErrorActionPreference = 'Stop'
$Vm = (Resolve-Path $Vm).Path; $Emu = (Resolve-Path $Emu).Path
$tmp = Join-Path ([IO.Path]::GetTempPath()) "nv1-probe-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$tokenFile = Join-Path $tmp 'token'
$a = @('--vmpath', $Vm, '--rompath', "$PSScriptRoot\roms", '--global', (Join-Path $Vm '..\86box-global.cfg'), '--noconfirm',
    '--automation', "tcp:127.0.0.1:$Port", '--automation-token-file', $tokenFile, '--logfile', (Join-Path $Vm 'out\probe.log'))
$p = Start-Process $Emu -PassThru -WindowStyle Minimized -ArgumentList ($a | ForEach-Object { if ($_ -match ' ') { "`"$_`"" } else { $_ } })
try {
    $client = $null; $deadline = (Get-Date).AddSeconds(30)
    while (-not $client) {
        if ($p.HasExited) { throw '86Box exited early' }
        try { if (Test-Path $tokenFile) { $client = [Net.Sockets.TcpClient]::new('127.0.0.1', $Port) } } catch { }
        if (-not $client) { if ((Get-Date) -gt $deadline) { throw 'no automation socket' }; Start-Sleep -Milliseconds 200 }
    }
    $client.ReceiveTimeout = 300000
    $s = $client.GetStream()
    $rd = [IO.StreamReader]::new($s, [Text.Encoding]::ASCII)
    $wr = [IO.StreamWriter]::new($s, [Text.Encoding]::ASCII); $wr.NewLine = "`n"; $wr.AutoFlush = $true
    function Cmd([string]$l) { $wr.WriteLine($l); $rd.ReadLine() }
    Cmd ("auth " + (Get-Content $tokenFile -Raw).Trim()) | Out-Null
    Cmd 'ff on' | Out-Null
    for ($t = 0; $t -lt $BootSec; $t += 5) {
        $r = Cmd 'wait text 5000 C:\'
        if ($r -match '"matched":\s*true') { break }
        if ((Cmd 'wait text 1 Press F1') -match '"matched":\s*true') { Cmd 'key down 0x3b' | Out-Null; Cmd 'key up 0x3b' | Out-Null }
    }
    foreach ($c in $Commands) { Write-Host "> $c"; Write-Host (Cmd $c) }
    try { $wr.WriteLine('quit'); $null = $rd.ReadLine() } catch { }
    $client.Close()
    if (-not $p.WaitForExit(15000)) { $p.Kill() }
} finally {
    if (-not $p.HasExited) { $p.Kill() }   # only the instance this script started
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
