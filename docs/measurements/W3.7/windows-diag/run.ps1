# Non-reference single-pass Windows diagnostic script for W3.7 (incomplete under canvas plan 2.1).
# Certifies no budget; Orion's ten-repetition interleaved campaign (`../owner-run.sh` / `../gate.py`) decides W3.7.

param(
    [Parameter(Mandatory = $true)]
    [string]$OutDir
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..\..")).Path
$diag = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
if (Test-Path -LiteralPath $diag) {
    throw "Output directory already exists (use a fresh directory to avoid mixing runs): $diag"
}
$bench = if ($env:OMNIA_BENCH) {
    $env:OMNIA_BENCH
} elseif ($env:CARGO_TARGET_DIR) {
    Join-Path $env:CARGO_TARGET_DIR "release\omnia-bench.exe"
} else {
    Join-Path $repoRoot "target\release\omnia-bench.exe"
}
if (-not (Test-Path -LiteralPath $bench)) {
    throw "omnia-bench binary not found at $bench (build with `cargo build --release -p omnia-bench --features scene-counts` or set OMNIA_BENCH)"
}
New-Item -ItemType Directory -Path $diag | Out-Null

function Get-ConditionSnapshot([string]$phase) {
    $cpu = Get-CimInstance Win32_Processor | Select-Object Name, NumberOfCores, NumberOfLogicalProcessors
    $os = Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture
    $gpu = Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate
    $bat = Get-CimInstance Win32_Battery | Select-Object BatteryStatus, EstimatedChargeRemaining
    $pwr = (powercfg /getactivescheme) -join " "
    [PSCustomObject]@{
        phase        = $phase
        utc          = (Get-Date).ToUniversalTime().ToString("o")
        cpu          = $cpu
        os           = $os
        gpu          = $gpu
        battery      = $bat
        power_scheme = $pwr
    } | ConvertTo-Json -Depth 4
}

$hadTrace = Test-Path Env:OMNIA_BENCH_TRACE
$prevTrace = $env:OMNIA_BENCH_TRACE
try {
    Remove-Item Env:OMNIA_BENCH_TRACE -ErrorAction SilentlyContinue

    Get-ConditionSnapshot "before" | Set-Content -Encoding utf8 (Join-Path $diag "conditions-before.json")

    & $bench start --sheet empty --runs 10 --size 1536x864 --json (Join-Path $diag "start-empty.json")
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    & $bench start --sheet 1k --runs 10 --size 1536x864 --json (Join-Path $diag "start-1k.json")
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    foreach ($pair in @(
        @("dense", "drag-segment"),
        @("1k", "pan"),
        @("1k", "zoom"),
        @("10k", "pan"),
        @("10k", "zoom")
    )) {
        $sheet = $pair[0]
        $script = $pair[1]
        $name = "$sheet-$script"
        Remove-Item Env:OMNIA_BENCH_TRACE -ErrorAction SilentlyContinue
        & $bench run --sheet $sheet --script $script --warmup 600 --frames 600 --size 1536x864 --json (Join-Path $diag "$name.json")
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    $env:OMNIA_BENCH_TRACE = "1"
    & $bench run --sheet dense --script drag-segment --warmup 60 --frames 60 --size 1536x864 --json (Join-Path $diag "dense-drag-segment-traced.json")
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Remove-Item Env:OMNIA_BENCH_TRACE -ErrorAction SilentlyContinue

    Get-ConditionSnapshot "after" | Set-Content -Encoding utf8 (Join-Path $diag "conditions-after.json")

    python -B (Join-Path $repoRoot "docs\measurements\T1.6\attribute.py") (Join-Path $diag "dense-drag-segment-traced.json")
    exit $LASTEXITCODE
} finally {
    if ($hadTrace) {
        $env:OMNIA_BENCH_TRACE = $prevTrace
    } else {
        Remove-Item Env:OMNIA_BENCH_TRACE -ErrorAction SilentlyContinue
    }
}
