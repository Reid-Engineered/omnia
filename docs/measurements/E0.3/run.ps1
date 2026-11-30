# E0.3 / ES1 one-command run on a Windows development machine. Certifies nothing (AGENTS rule 3).
#
#   pwsh -File docs/measurements/E0.3/run.ps1 [-Label windows] [-OutDir <path>]
#
# Schedule is fixed below before the first timed run (canvas plan section 2.1):
#   - 10 interleaved, rotating repetitions across all 7 timing cases
#   - 10 fresh-process cold-start runs (Engine::new -> deserialize_file -> instantiate -> 1st call)
#   - 3 fresh-process RSS probes each for 0, 1, and 5 distinct precompiled components
#
# By default writes into a fresh `results/runs/<label>-<timestamp>/` directory claimed atomically
# via an exclusive `.claim` file so committed campaign results under `results/` are never clobbered.
param(
    [string]$Label = "windows",
    [string]$OutDir = "",
    [switch]$CleanReleaseBuild
)
$ErrorActionPreference = "Stop"

# Fixed schedule parameters (do not alter mid-campaign).
$Reps = 10
$ColdStartRuns = 10
$RssRepeats = 3
$RssInstanceCounts = @(0, 1, 5)

$here = Split-Path -Parent $MyInvocation.MyCommand.Path

function New-RunDirectory([string]$Path) {
    [System.IO.Directory]::CreateDirectory($Path) | Out-Null
    $claim = [System.IO.File]::Open((Join-Path $Path ".claim"), [System.IO.FileMode]::CreateNew)
    $claim.Dispose()
}

if ($OutDir -ne "") {
    $results = [System.IO.Path]::GetFullPath($OutDir)
} else {
    $results = [System.IO.Path]::GetFullPath(
        (Join-Path $here ("results/runs/{0}-{1}" -f $Label, (Get-Date -Format "yyyyMMddTHHmmss"))))
}
New-RunDirectory $results

if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $here "spike/target"
}
$releaseDir = Join-Path $env:CARGO_TARGET_DIR "release"
if ($CleanReleaseBuild -and (Test-Path $releaseDir)) {
    Remove-Item -Recurse -Force $releaseDir
}

Push-Location (Join-Path $here "spike")
try {
    $buildSw = [System.Diagnostics.Stopwatch]::StartNew()
    cargo build --locked --release --bin spike_bench
    $buildSw.Stop()
    if ($LASTEXITCODE -ne 0) { throw "release build failed" }
} finally { Pop-Location }

$exe = Join-Path $releaseDir "spike_bench.exe"
$exeInfo = Get-Item $exe
$exeHash = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLower()
"{0}  spike_bench.exe" -f $exeHash | Set-Content (Join-Path $results "binary-$Label.sha256")
@{
    clean_release_build = [bool]$CleanReleaseBuild
    release_build_seconds = [math]::Round($buildSw.Elapsed.TotalSeconds, 3)
    binary_bytes = $exeInfo.Length
    binary_mib = [math]::Round($exeInfo.Length / 1MB, 3)
    binary_sha256 = $exeHash
} | ConvertTo-Json | Set-Content (Join-Path $results "build-$Label.json")

& (Join-Path $here "conditions.ps1") | Set-Content (Join-Path $results "conditions-before-$Label.txt")

$workDir = Join-Path $env:CARGO_TARGET_DIR "e03-work"
$cwasmDir = Join-Path $workDir "cwasm"
if (Test-Path $workDir) { Remove-Item -Recurse -Force $workDir }

& $exe prepare-cache --cwasm-dir $cwasmDir --count 5 | Set-Content (Join-Path $results "prepare-cache-$Label.json")
if ($LASTEXITCODE -ne 0) { throw "prepare-cache failed" }

& $exe bench --out $results --work $workDir --reps $Reps | Tee-Object (Join-Path $results "timings-$Label.txt")
if ($LASTEXITCODE -ne 0) { throw "bench failed" }

$coldOut = Join-Path $results "cold-start-$Label.jsonl"
$cwasm0 = Join-Path $cwasmDir "plugin-0.cwasm"
for ($i = 0; $i -lt $ColdStartRuns; $i++) {
    & $exe cold-start --cwasm $cwasm0 | Add-Content $coldOut
    if ($LASTEXITCODE -ne 0) { throw "cold-start run $i failed" }
}

$rssOut = Join-Path $results "rss-probes-$Label.jsonl"
foreach ($n in $RssInstanceCounts) {
    for ($r = 0; $r -lt $RssRepeats; $r++) {
        & $exe rss-probe --cwasm-dir $cwasmDir --instances $n | Add-Content $rssOut
        if ($LASTEXITCODE -ne 0) { throw "rss-probe instances=$n rep=$r failed" }
    }
}

& (Join-Path $here "conditions.ps1") | Set-Content (Join-Path $results "conditions-after-$Label.txt")

Write-Host "E0.3 campaign complete: $results"
