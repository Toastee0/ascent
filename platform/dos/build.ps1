<#
.SYNOPSIS
  Build ASCENT.EXE (Rust -> i586 ELF -> LE bound to DOS/32A) and audit the code.

.DESCRIPTION
  1. (optional, -FetchTools) download + SHA-256 verify DOS/32A (and DOSBox-X) into <repo>/tools
  2. cargo build --release  (pinned nightly from rust-toolchain.toml, -Z build-std via .cargo/config.toml)
  3. build the host tool elf2le and convert the ELF into out/ASCENT.EXE
  4. disassemble with llvm-objdump and FAIL if any non-P5 instruction appears
     (CMOV/FCMOV/FCOMI/MMX/SSE/long NOPs/...)
  5. (optional, -Run) run it in DOSBox-X headless and print the captured output

.EXAMPLE
  pwsh -File platform/dos/build.ps1 -FetchTools -Run
#>
param(
    [switch]$FetchTools,
    [switch]$Run,
    [switch]$Dev,   # build the dev profile instead of release
    [string]$Dos32aExe = ""
)

$ErrorActionPreference = 'Stop'
$Here = $PSScriptRoot
$Repo = (Resolve-Path (Join-Path $Here '..\..')).Path
$Tools = Join-Path $Repo 'tools'
$Out = Join-Path $Here 'out'

# --- pinned third-party tools ----------------------------------------------
$Dos32aCommit = '06d8e3a0b2397d872205d6c99a7de0d6b8628bcc'
$Dos32aUrl = "https://github.com/amindlost/dos32a/archive/$Dos32aCommit.zip"
$Dos32aZipSha = '0ee01f740988711313f9fc37c1f2177491c108eb9dca60d14f7238e24545a721'
$Dos32aExeSha = 'd189be603e72f79d3c2f68114eb34d0cab8bd9744ef0f327497d57bcd8e16817'
$Dos32aDir = Join-Path $Tools "dos32a-src\dos32a-$Dos32aCommit"

$DosboxVer = '2026.10.01'
$DosboxZip = "dosbox-x-vsbuild-win64-$DosboxVer-portable.zip"
$DosboxUrl = "https://github.com/joncampbell123/dosbox-x/releases/download/dosbox-x-v$DosboxVer/$DosboxZip"
$DosboxZipSha = '3c50915e63aefe35777d65ebb4391a06b4a2c2342e4c75cbee6bbda4c6916e33'
$DosboxExe = Join-Path $Tools 'dosbox-x\bin\x64\Release\dosbox-x.exe'

function Step($msg) { Write-Host "==> $msg" -ForegroundColor Cyan }

function Fetch-Zip($url, $sha, $destDir) {
    $dl = Join-Path $Tools '_dl'
    New-Item -ItemType Directory -Force $dl | Out-Null
    $zip = Join-Path $dl (Split-Path $url -Leaf)
    if (-not (Test-Path $zip)) {
        Step "downloading $url"
        Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
    }
    $got = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    if ($got -ne $sha) { throw "SHA-256 mismatch for $zip`n  expected $sha`n  got      $got" }
    if (Test-Path $destDir) { throw "$destDir already exists; delete it to re-extract" }
    New-Item -ItemType Directory -Force $destDir | Out-Null   # each archive in its own new dir
    Expand-Archive -Path $zip -DestinationPath $destDir
}

if ($FetchTools) {
    if (-not (Test-Path $Dos32aDir)) { Fetch-Zip $Dos32aUrl $Dos32aZipSha (Join-Path $Tools 'dos32a-src') }
    if (-not (Test-Path $DosboxExe)) { Fetch-Zip $DosboxUrl $DosboxZipSha (Join-Path $Tools 'dosbox-x') }
}

if (-not $Dos32aExe) { $Dos32aExe = Join-Path $Dos32aDir 'binw\dos32a.exe' }
if (-not (Test-Path $Dos32aExe)) { throw "DOS/32A not found at $Dos32aExe (run with -FetchTools)" }
$s = (Get-FileHash $Dos32aExe -Algorithm SHA256).Hash.ToLower()
if ($s -ne $Dos32aExeSha) { Write-Warning "dos32a.exe hash $s differs from the verified 9.12 binary" }

# --- toolchain ---------------------------------------------------------------
Push-Location $Here
try {
    $toolchain = (Select-String -Path (Join-Path $Here 'rust-toolchain.toml') -Pattern '^channel\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
    $have = (& rustup toolchain list) -join "`n"
    if ($have -notmatch [regex]::Escape($toolchain)) {
        Step "installing toolchain $toolchain"
        & rustup toolchain install $toolchain --profile minimal --component rust-src --component llvm-tools
        if ($LASTEXITCODE) { throw 'rustup failed' }
    }

    # --- 1. Rust -> ELF ------------------------------------------------------
    $prof = 'release'; $cargoProfile = @('--release')
    if ($Dev) { $prof = 'debug'; $cargoProfile = @() }
    Step "cargo build ($prof) for i586-ascent-dos"
    # The commit the exe was built from, printed at the top of its log (a dirty tree says so).
    $sha = (& git -C $Here rev-parse --short HEAD 2>$null)
    if ($LASTEXITCODE -eq 0 -and $sha) {
        $dirty = & git -C $Here status --porcelain --untracked-files=no 2>$null
        $env:ASCENT_BUILD = if ($dirty) { "$sha-dirty" } else { "$sha" }
    }
    & cargo build @cargoProfile
    if ($LASTEXITCODE) { throw 'cargo build failed' }
    $Elf = Join-Path $Here "target\i586-ascent-dos\$prof\ascent"
    $sysroot = (& rustc --print sysroot).Trim()
    $hostTriple = ((& rustc -vV) | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
}
finally { Pop-Location }

# --- 2. elf2le (host tool). Built from the repo root so platform/dos/.cargo
#        (custom target + build-std) does not apply to it. -------------------
Push-Location $Repo
try {
    Step 'building elf2le (host)'
    & cargo "+$toolchain" build --release --quiet --manifest-path (Join-Path $Here 'elf2le\Cargo.toml') --target-dir (Join-Path $Here 'target\host')
    if ($LASTEXITCODE) { throw 'elf2le build failed' }
}
finally { Pop-Location }
$Elf2le = Join-Path $Here 'target\host\release\elf2le.exe'

New-Item -ItemType Directory -Force $Out | Out-Null
Step 'ELF -> LE, bound to DOS/32A'
& $Elf2le $Elf -o (Join-Path $Out 'ASCENT.EXE') --stub $Dos32aExe
if ($LASTEXITCODE) { throw 'elf2le failed' }
Copy-Item (Join-Path $Here 'data\TEST.TXT') $Out -Force

# --- 3. instruction audit ----------------------------------------------------
Step 'auditing machine code for non-Pentium (P5) instructions'
$objdump = Join-Path $sysroot "lib\rustlib\$hostTriple\bin\llvm-objdump.exe"
$dis = Join-Path $Here "target\ascent-$prof.dis"
& $objdump -d --no-show-raw-insn -M intel $Elf | Set-Content -Encoding ascii $dis
if ($LASTEXITCODE) { throw 'llvm-objdump failed' }
# P6+: cmovcc, fcmovcc, fcomi/fucomi(p), sysenter/exit, ud2 is allowed (it's a trap anyway),
# long NOP (0F 1F, shown as "nop <operand>"), rdpmc; MMX/SSE/AVX: any mm/xmm/ymm/zmm register;
# misc newer: movbe, popcnt, lzcnt, tzcnt, crc32, *fence, clflush, prefetch*, fxsave/fxrstor, movnti, rdtscp
$bad = '\b(cmov[a-z]+|fcmov[a-z]+|f(u)?comip?|sysenter|sysexit|rdpmc|movbe|popcnt|lzcnt|tzcnt|crc32|[lms]fence|clflush|prefetch[a-z0-9]*|fxsave|fxrstor|movnti|rdtscp|emms|femms)\b|\b[xyz]?mm[0-9]+\b|\bnop\s+\S'
$hits = Select-String -Path $dis -Pattern $bad
$insns = (Select-String -Path $dis -Pattern '^\s*[0-9a-f]+:\s').Count
if ($hits) {
    $hits | Select-Object -First 20 | ForEach-Object { Write-Host $_.Line -ForegroundColor Red }
    throw "instruction audit FAILED: $($hits.Count) non-P5 instruction(s) (see $dis)"
}
$x87 = (Select-String -Path $dis -Pattern '^\s*[0-9a-f]+:\s+f[a-z]+').Count
Write-Host "    $insns instructions, 0 CMOV/FCMOV/FCOMI/MMX/SSE/long-NOP; $x87 x87 instructions" -ForegroundColor Green

$exe = Get-Item (Join-Path $Out 'ASCENT.EXE')
Write-Host "    built $($exe.FullName) ($($exe.Length) bytes)" -ForegroundColor Green

# --- 4. optional DOSBox-X run -----------------------------------------------
if ($Run) {
    & (Join-Path $Here 'run-dosbox.ps1') -DosboxExe $DosboxExe
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
