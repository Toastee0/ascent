# Smoke test of the real binaries on this PC: a hub, two proxies and two `netpeer` games
# running the /nettest session through them.
#   powershell -File crates\ascent-lobby\smoke.ps1 [-Relay] [-Cli]
# Default: two configless proxies; the `ctl` example plays the games' menus (host with a
# password, list, join) from the ports the netpeers then play from, so each game lands in
# the seat its "menu" set up. -Cli: the proxies get --host/--join on the command line.
# Ports (clear of a proxy already running on 31595-31598): hub 33799, proxies LAN
# 31795/31797 and WAN 31796/31798, games 31700/31701.
# Both games should print "nettest: PASS". Logs land in target\lobby-smoke\.
# -Four: a 4-player game instead, with the `mpgame` example as the games (slotted, as
# ASCENT95 is): the host and one joiner behind the first proxy (LAN ports 31700/31702,
# routed locally), two joiners behind the second (31701/31703, direct to the others).
# All four should print "mpgame: PASS" (every other pilot heard, states and events).
param([switch]$Relay, [switch]$Cli, [switch]$Four)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\..\.."
Set-Location $root
cargo build -p ascent-lobby -p ascent-net --example netpeer --example ctl --example mpgame --bins
if ($LASTEXITCODE) { exit 1 }
$bin = "$root\target\debug"
$out = "$root\target\lobby-smoke"
New-Item -ItemType Directory -Force $out | Out-Null
$hubArg = '--hub', '127.0.0.1:33799'
$relayArg = if ($Relay) { @('--relay') } else { @() }
$ctl = "$bin\examples\ctl.exe"

function Start-Bg($exe, $argList, $name) {
    Start-Process -FilePath $exe -ArgumentList $argList -NoNewWindow -PassThru `
        -RedirectStandardError "$out\$name.log" -RedirectStandardOutput "$out\$name.out"
}

$procs = @()
try {
    $procs += Start-Bg "$bin\ascent-hub.exe" @('--bind', '127.0.0.1:33799') 'hub'
    if ($Four) {
        $procs += Start-Bg "$bin\ascent-proxy.exe" ($hubArg + @('--console', '--lan-port', '31795', '--wan-port', '31796') + $relayArg) 'proxy-a'
        $procs += Start-Bg "$bin\ascent-proxy.exe" ($hubArg + @('--console', '--lan-port', '31797', '--wan-port', '31798') + $relayArg) 'proxy-b'
        Start-Sleep -Milliseconds 500
        $mp = "$bin\examples\mpgame.exe"
        $games = @()
        $games += Start-Bg $mp @('--proxy', '127.0.0.1:31795', '--bind', '31700', '--host', 'four', '--slots', '4', '--password', 'Taco', '--name', 'host', '--secs', '14', '--expect', '3') 'mp-host'
        Start-Sleep -Milliseconds 1500
        $n = 0
        foreach ($j in @(@('31795', '31702'), @('31797', '31701'), @('31797', '31703'))) {
            $n++
            $games += Start-Bg $mp @('--proxy', "127.0.0.1:$($j[0])", '--bind', $j[1], '--join', 'four', '--password', 'taco', '--name', "pilot$n", '--secs', '12', '--expect', '3') "mp-join$n"
        }
        $games | ForEach-Object { $_.WaitForExit(60000) | Out-Null }
        $fail = 0
        foreach ($g in @('mp-host', 'mp-join1', 'mp-join2', 'mp-join3')) {
            Write-Host "---- $g"
            Get-Content "$out\$g.out"
            if (-not (Select-String -Path "$out\$g.out" -Pattern 'mpgame: PASS' -Quiet)) { $fail++ }
        }
        Get-Content "$out\hub.log", "$out\proxy-a.log", "$out\proxy-b.log"
        if ($fail) { Write-Host "four players: $fail FAILED" -ForegroundColor Red; exit 1 }
        Write-Host "four players: all PASS" -ForegroundColor Green
        exit 0
    }
    if ($Cli) {
        $procs += Start-Bg "$bin\ascent-proxy.exe" ($hubArg + @('--host', '"smoke test"', '--password', 'Taco', '--lan-port', '31795', '--wan-port', '31796') + $relayArg) 'proxy-host'
        Start-Sleep -Milliseconds 800
        & "$bin\ascent-proxy.exe" @hubArg --list
        $procs += Start-Bg "$bin\ascent-proxy.exe" ($hubArg + @('--join', '1', '--password', '" taco "', '--lan-port', '31797', '--wan-port', '31798') + $relayArg) 'proxy-join'
        Start-Sleep -Milliseconds 800
    } else {
        $procs += Start-Bg "$bin\ascent-proxy.exe" ($hubArg + @('--console', '--lan-port', '31795', '--wan-port', '31796') + $relayArg) 'proxy-host'
        $procs += Start-Bg "$bin\ascent-proxy.exe" ($hubArg + @('--console', '--lan-port', '31797', '--wan-port', '31798') + $relayArg) 'proxy-join'
        Start-Sleep -Milliseconds 500
        $hosted = & $ctl --proxy 127.0.0.1:31795 --bind 31700 host 'smoke test' --password Taco
        $hosted
        if ($LASTEXITCODE) { throw "host failed" }
        $id = ($hosted | Select-String 'game (\d+)').Matches[0].Groups[1].Value
        & $ctl --proxy 127.0.0.1:31797 --bind 31701 list
        & $ctl --proxy 127.0.0.1:31797 --bind 31701 join $id --password ' taco ' --name joiner
        if ($LASTEXITCODE) { throw "join failed" }
    }
    Push-Location $out
    $b = Start-Bg "$bin\examples\netpeer.exe" @('--peer', '127.0.0.1', '--port', '31797', '--bind', '31701', '--name', 'joiner', '--log', 'nettest-join.txt') 'game-join'
    & "$bin\examples\netpeer.exe" --peer 127.0.0.1 --port 31795 --bind 31700 --secs 8 --name host --log nettest-host.txt | Select-Object -Last 5
    $b.WaitForExit(20000) | Out-Null
    Get-Content "$out\game-join.out" -Tail 5
    Pop-Location
} finally {
    # Only the processes this script started.
    $procs | ForEach-Object { if (-not $_.HasExited) { Stop-Process -Id $_.Id -Confirm:$false } }
}
Get-Content "$out\hub.log", "$out\proxy-host.log", "$out\proxy-join.log"
