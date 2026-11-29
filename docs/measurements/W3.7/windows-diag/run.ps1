# Non-reference single-pass Windows diagnostic script for W3.7 (incomplete under canvas plan 2.1).
# Certifies no budget; Orion's ten-repetition interleaved campaign (`../owner-run.sh` / `../gate.py`) decides W3.7.

$ErrorActionPreference = "Stop"

$diag = Join-Path $PSScriptRoot "."
$bench = if ($env:OMNIA_BENCH) { $env:OMNIA_BENCH } else { "C:\Users\<user>\omnia\target\release\omnia-bench.exe" }
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..\..")).Path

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
    & $bench run --sheet $sheet --script $script --warmup 600 --frames 600 --size 1536x864 --json (Join-Path $diag "$name.json")
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$env:OMNIA_BENCH_TRACE = "1"
try {
    & $bench run --sheet dense --script drag-segment --warmup 60 --frames 60 --size 1536x864 --json (Join-Path $diag "dense-drag-segment-traced.json")
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Remove-Item Env:OMNIA_BENCH_TRACE -ErrorAction SilentlyContinue
}

Get-ConditionSnapshot "after" | Set-Content -Encoding utf8 (Join-Path $diag "conditions-after.json")

python -B (Join-Path $repoRoot "docs\measurements\T1.6\attribute.py") (Join-Path $diag "dense-drag-segment-traced.json")
exit $LASTEXITCODE
