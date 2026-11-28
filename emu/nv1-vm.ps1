<#
.SYNOPSIS
  Drive one of OUR NV1 VMs (emu\vm\nv1\*) across several steps through 86Box's automation socket.

    nv1-vm.ps1 start  -Vm emu\vm\nv1\w95dx5 [-Port 7192] [-Trace]   # launch (minimised), remember PID
    nv1-vm.ps1 cmd    -Vm emu\vm\nv1\w95dx5 'screenshot C:\x.png' 'key down 0x1c' ...
    nv1-vm.ps1 stop   -Vm emu\vm\nv1\w95dx5                         # automation quit, then kill ONLY our PID

  The session (PID, port, token file) is kept in <Vm>\out\session.json. Only that PID is ever
  stopped, and only if its executable is emu\bin-nv1\86Box.exe. Other 86Box instances are never touched.
#>
param(
    [Parameter(Position = 0, Mandatory)][ValidateSet('start', 'cmd', 'stop', 'status', 'type', 'shutdown')][string]$Action,
    [Parameter(Position = 1, ValueFromRemainingArguments)][string[]]$Commands = @(),
    [string]$Vm = "$PSScriptRoot\vm\nv1\w95dx5",
    [string]$Emu = "$PSScriptRoot\bin-nv1\86Box.exe",
    [int]$Port = 7192,
    [switch]$Trace,
    [switch]$ForceVga,
    [string]$Restore = '',          # start: copy this checkpoint image over the VM disk first
    [string]$Disk = 'w95.img',
    [switch]$NoFF
)
$ErrorActionPreference = 'Stop'
$Vm = (Resolve-Path $Vm).Path; $Emu = (Resolve-Path $Emu).Path
$out = Join-Path $Vm 'out'; New-Item -ItemType Directory -Force $out | Out-Null
$sessFile = Join-Path $out 'session.json'

function Get-Session { if (Test-Path $sessFile) { Get-Content $sessFile -Raw | ConvertFrom-Json } else { $null } }
function Get-OurProcess($s) {
    if (-not $s) { return $null }
    $p = Get-Process -Id $s.pid -ErrorAction SilentlyContinue
    if ($p -and $p.Path -eq $Emu) { $p } else { $null }
}
function Connect($s) {
    $c = [Net.Sockets.TcpClient]::new('127.0.0.1', $s.port)
    $c.ReceiveTimeout = 600000
    $st = $c.GetStream()
    $rd = [IO.StreamReader]::new($st, [Text.Encoding]::ASCII)
    $wr = [IO.StreamWriter]::new($st, [Text.Encoding]::ASCII); $wr.NewLine = "`n"; $wr.AutoFlush = $true
    $wr.WriteLine("auth " + (Get-Content $s.token -Raw).Trim()); $null = $rd.ReadLine()
    @{ c = $c; rd = $rd; wr = $wr }
}

switch ($Action) {
    'start' {
        $s = Get-Session
        if (Get-OurProcess $s) { throw "already running (PID $($s.pid))" }
        if ($Restore) {
            $src = (Resolve-Path $Restore).Path
            Copy-Item $src (Join-Path $Vm $Disk) -Force
            Write-Host "restored $Disk from $src"
        }
        $token = Join-Path $out 'automation.token'
        Remove-Item $token -ErrorAction SilentlyContinue
        $a = @('--vmpath', $Vm, '--rompath', "$PSScriptRoot\roms", '--global', (Join-Path $Vm '..\86box-global.cfg'), '--noconfirm',
            '--automation', "tcp:127.0.0.1:$Port", '--automation-token-file', $token, '--logfile', (Join-Path $out '86box.log'))
        if ($ForceVga) { $env:NV1_FORCE_VGA = '1' }
        if ($Trace) { $env:NV1_TRACE = (Join-Path $out 'trace.txt'); $env:NV1_TRACE_DAC = '1' }  # DAC accesses too: a mode set is PFB + DAC
        $p = Start-Process $Emu -PassThru -WindowStyle Minimized -ArgumentList ($a | ForEach-Object { if ($_ -match ' ') { "`"$_`"" } else { $_ } })
        Remove-Item env:NV1_TRACE -ErrorAction SilentlyContinue
        Remove-Item env:NV1_TRACE_DAC -ErrorAction SilentlyContinue
        Remove-Item env:NV1_FORCE_VGA -ErrorAction SilentlyContinue
        @{ pid = $p.Id; port = $Port; token = $token } | ConvertTo-Json | Set-Content $sessFile
        $deadline = (Get-Date).AddSeconds(30)
        while (-not (Test-Path $token)) { if ((Get-Date) -gt $deadline -or $p.HasExited) { throw 'automation did not come up' }; Start-Sleep -Milliseconds 200 }
        Start-Sleep -Milliseconds 500
        if (-not $NoFF) { $k = Connect (Get-Session); $k.wr.WriteLine('ff on'); $null = $k.rd.ReadLine(); $k.c.Close() }
        Write-Host "started PID $($p.Id) on port $Port"
    }
    'cmd' {
        $s = Get-Session
        if (-not (Get-OurProcess $s)) { throw 'not running' }
        $k = Connect $s
        foreach ($c in $Commands) { $k.wr.WriteLine($c); $r = $k.rd.ReadLine(); if ($r.Length -gt 400) { $r = $r.Substring(0, 400) + '...' }; Write-Host "> $c`n$r" }
        $k.c.Close()
    }
    'type' {
        # Commands = strings to type. {NAME} = special key, {ALT+X}/{CTRL+X}/{SHIFT+X} = chords.
        $sc = @{}
        $row = @{ '1234567890-=' = 0x02; 'qwertyuiop[]' = 0x10; "asdfghjkl;'" = 0x1E; 'zxcvbnm,./' = 0x2C }
        foreach ($k in $row.Keys) { for ($i = 0; $i -lt $k.Length; $i++) { $sc[[string]$k[$i]] = $row[$k] + $i } }
        $sc['`'] = 0x29; $sc['\'] = 0x2B; $sc[' '] = 0x39
        $shifted = @{ '!' = '1'; '@' = '2'; '#' = '3'; '$' = '4'; '%' = '5'; '^' = '6'; '&' = '7'; '*' = '8'; '(' = '9'; ')' = '0'; '_' = '-'; '+' = '='; ':' = ';'; '"' = "'"; '<' = ','; '>' = '.'; '?' = '/'; '|' = '\'; '~' = '`'; '{' = '['; '}' = ']' }
        $named = @{ ENTER = 0x1C; TAB = 0x0F; ESC = 0x01; BKSP = 0x0E; SPACE = 0x39; UP = 0xE048; DOWN = 0xE050; LEFT = 0xE04B; RIGHT = 0xE04D; HOME = 0xE047; END = 0xE04F; PGUP = 0xE049; PGDN = 0xE051; DEL = 0xE053; F1 = 0x3B; F2 = 0x3C; F3 = 0x3D; F4 = 0x3E; F5 = 0x3F; F8 = 0x42; F10 = 0x44; WIN = 0xE05B; ALT = 0x38; CTRL = 0x1D; SHIFT = 0x2A }
        $s = Get-Session; if (-not (Get-OurProcess $s)) { throw 'not running' }
        $k = Connect $s
        function Send($l) { $k.wr.WriteLine($l); $null = $k.rd.ReadLine() }
        function Press([int]$code, [int[]]$mods = @()) {
            foreach ($m in $mods) { Send ('key down 0x{0:x}' -f $m) }
            Send ('key down 0x{0:x}' -f $code); Send ('key up 0x{0:x}' -f $code)
            [array]::Reverse($mods); foreach ($m in $mods) { Send ('key up 0x{0:x}' -f $m) }
            Send 'step 80'
        }
        foreach ($str in $Commands) {
            $i = 0
            while ($i -lt $str.Length) {
                if ($str[$i] -eq '{' -and ($j = $str.IndexOf('}', $i)) -gt $i + 1) {
                    $tok = $str.Substring($i + 1, $j - $i - 1); $i = $j + 1
                    $parts = $tok.Split('+'); $mods = @(); foreach ($p in $parts[0..($parts.Count - 2)]) { if ($parts.Count -gt 1) { $mods += $named[$p.ToUpper()] } }
                    $key = $parts[-1]
                    $code = if ($named.ContainsKey($key.ToUpper())) { $named[$key.ToUpper()] } else { $sc[$key.ToLower()] }
                    Press $code $mods
                    continue
                }
                $ch = [string]$str[$i]; $i++
                if ($shifted.ContainsKey($ch)) { Press $sc[$shifted[$ch]] @(0x2A) }
                elseif ($ch -cmatch '[A-Z]') { Press $sc[$ch.ToLower()] @(0x2A) }
                else { Press $sc[$ch] }
            }
        }
        $k.c.Close()
    }
    'status' {
        $s = Get-Session
        if (Get-OurProcess $s) { "running PID $($s.pid)" } else { 'not running' }
    }
    'shutdown' {
        # Clean Win95 shutdown (Start > Shut Down > Enter), then quit our instance.
        & $PSCommandPath type -Vm $Vm '{CTRL+ESC}'
        & $PSCommandPath cmd -Vm $Vm 'step 2000' | Out-Null
        & $PSCommandPath type -Vm $Vm 'u'
        & $PSCommandPath cmd -Vm $Vm 'step 3000' | Out-Null
        & $PSCommandPath type -Vm $Vm '{ENTER}'
        & $PSCommandPath cmd -Vm $Vm 'step 25000' | Out-Null
        & $PSCommandPath stop -Vm $Vm
    }
    'stop' {
        $s = Get-Session
        $p = Get-OurProcess $s
        if (-not $p) { Write-Host 'not running'; return }
        try { $k = Connect $s; $k.wr.WriteLine('quit'); $null = $k.rd.ReadLine(); $k.c.Close() } catch { }
        if (-not $p.WaitForExit(20000)) { $p.Kill(); Write-Warning "killed our PID $($p.Id)" }
        Remove-Item $sessFile -ErrorAction SilentlyContinue
        Write-Host 'stopped'
    }
}
