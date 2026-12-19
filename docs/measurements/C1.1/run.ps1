# Paired (delta off vs delta on) command-boundary campaign for C1.1 (non-reference Windows dev run).
# Fixed schedule: 10 interleaved, rotating repetitions over the 8 public Doc::apply cases,
# alternating (delta_off, delta_on) on even reps and (delta_on, delta_off) on odd reps.

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
$OutDir = Join-Path $PSScriptRoot "results"
$RawDir = Join-Path $OutDir "raw"
$ScratchDir = Join-Path $env:TEMP "omnia-c1-1-paired"
$BaselineRef = "cb27408"

New-Item -ItemType Directory -Force -Path $OutDir, $RawDir, $ScratchDir | Out-Null

if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = "C:\Users\<user>\omnia\target"
}

function Capture-Conditions([string]$Path) {
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    $os = Get-CimInstance Win32_OperatingSystem
    $gpus = Get-CimInstance Win32_VideoController
    $bat = Get-CimInstance Win32_Battery | Select-Object -First 1
    $scheme = (powercfg /getactivescheme) -join " "
    $procs = (Get-Process).Count
    $rustc = (rustc --version) -join " "
    $arch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'X64') { "x86_64" } else { [string][System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture }
    $osCaption = if ($os.Caption -match 'Windows.*') { $Matches[0] } else { $os.Caption }
    $lines = @(
        "timestamp_utc=$((Get-Date).ToUniversalTime().ToString('o'))"
        "arch=$arch"
        "cpu_cores=$($cpu.NumberOfCores)"
        "cpu_logical=$($cpu.NumberOfLogicalProcessors)"
        "cpu_max_mhz=$($cpu.MaxClockSpeed)"
        "cpu_current_mhz=$($cpu.CurrentClockSpeed)"
        "os_caption=$osCaption"
        "os_version=$($os.Version)"
        "os_build=$($os.BuildNumber)"
        "mem_total_kb=$($os.TotalVisibleMemorySize)"
        "mem_free_kb=$($os.FreePhysicalMemory)"
        "gpu_count=$($gpus.Count)"
        ("gpu_pnp_ids=" + (($gpus | ForEach-Object { ($_.PNPDeviceID -split '\\')[0..1] -join '\' }) -join ';'))
        ("displays=" + (($gpus | ForEach-Object { "$($_.CurrentHorizontalResolution)x$($_.CurrentVerticalResolution)@$($_.CurrentRefreshRate)Hz" }) -join ';'))
        "battery_status=$($bat.BatteryStatus)"
        "battery_charge_pct=$($bat.EstimatedChargeRemaining)"
        "power_scheme=$scheme"
        "process_count=$procs"
        "rustc=$rustc"
    )
    $lines | Set-Content -Path $Path -Encoding UTF8
}

function Build-Runner([string]$Label, [string]$SourceRoot) {
    $BuildDir = Join-Path $ScratchDir "runner-$Label"
    New-Item -ItemType Directory -Force -Path $BuildDir | Out-Null
    Copy-Item -Force (Join-Path $PSScriptRoot "runner\main.rs") (Join-Path $BuildDir "main.rs")
    Copy-Item -Force (Join-Path $SourceRoot "crates\omnia-bench\src\generate.rs") (Join-Path $BuildDir "generate.rs")

    $docPath = (Join-Path $SourceRoot "crates\omnia-doc").Replace("\", "/")
    $symPath = (Join-Path $SourceRoot "crates\omnia-symbols").Replace("\", "/")
    $partsPath = (Join-Path $SourceRoot "crates\omnia-parts").Replace("\", "/")

    @"
[package]
name = "c1-1-runner-$Label"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
omnia-doc = { path = "$docPath" }
omnia-symbols = { path = "$symPath" }
omnia-parts = { path = "$partsPath" }

[[bin]]
name = "c1-1-runner-$Label"
path = "main.rs"
"@ | Set-Content -Path (Join-Path $BuildDir "Cargo.toml") -Encoding UTF8

    Push-Location $BuildDir
    try {
        & cargo build --release --offline -j 2
        if ($LASTEXITCODE -ne 0) {
            & cargo build --release -j 2
            if ($LASTEXITCODE -ne 0) { throw "cargo build failed for $Label" }
        }
    } finally {
        Pop-Location
    }
    return Join-Path $env:CARGO_TARGET_DIR "release\c1-1-runner-$Label.exe"
}

$BaselineWorktree = Join-Path $ScratchDir "baseline-tree"
if (Test-Path $BaselineWorktree) {
    & git -C $RepoRoot worktree remove --force $BaselineWorktree 2>$null
    if (Test-Path $BaselineWorktree) { Remove-Item -Recurse -Force $BaselineWorktree }
}

& git -C $RepoRoot worktree add --detach $BaselineWorktree $BaselineRef
if ($LASTEXITCODE -ne 0) { throw "git worktree add failed" }

try {
    $BinOff = Build-Runner "off" $BaselineWorktree
    $BinOn = Build-Runner "on" $RepoRoot

    $HashOff = (Get-FileHash $BinOff -Algorithm SHA256).Hash.ToLowerInvariant()
    $HashOn = (Get-FileHash $BinOn -Algorithm SHA256).Hash.ToLowerInvariant()
    @(
        "delta_off ($BaselineRef): $HashOff  c1-1-runner-off.exe"
        "delta_on  (C1.1 HEAD):    $HashOn  c1-1-runner-on.exe"
    ) | Set-Content -Path (Join-Path $OutDir "binary-windows.sha256") -Encoding UTF8

    $Cases = @(
        "doc_10k_wire_add",
        "doc_10k_wire_delete",
        "doc_10k_move_100",
        "doc_10k_move_100_connected",
        "doc_chain_20k_add",
        "doc_chain_20k_delete",
        "doc_label_bridge_add",
        "doc_label_bridge_delete"
    )

    Capture-Conditions (Join-Path $OutDir "conditions-before-windows.txt")

    $OrderLog = New-Object System.Collections.Generic.List[string]
    for ($rep = 0; $rep -lt 10; $rep++) {
        $repTag = "rep{0:D2}" -f ($rep + 1)
        $modes = if ($rep % 2 -eq 0) { @("off", "on") } else { @("on", "off") }
        for ($i = 0; $i -lt $Cases.Count; $i++) {
            $case = $Cases[($i + $rep) % $Cases.Count]
            foreach ($mode in $modes) {
                $bin = if ($mode -eq "off") { $BinOff } else { $BinOn }
                $csv = Join-Path $RawDir "${repTag}_${case}_${mode}.csv"
                $ts = (Get-Date).ToUniversalTime().ToString("o")
                $OrderLog.Add("$ts`t$repTag`t$case`t$mode")
                & $bin $case | Set-Content -Path $csv -Encoding ASCII
                if ($LASTEXITCODE -ne 0) { throw "runner failed: $repTag $case $mode" }
            }
        }
    }

    $OrderLog | Set-Content -Path (Join-Path $OutDir "order-windows.txt") -Encoding UTF8
    Capture-Conditions (Join-Path $OutDir "conditions-after-windows.txt")

    # Verify binaries unchanged after campaign
    $HashOffAfter = (Get-FileHash $BinOff -Algorithm SHA256).Hash.ToLowerInvariant()
    $HashOnAfter = (Get-FileHash $BinOn -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($HashOff -ne $HashOffAfter -or $HashOn -ne $HashOnAfter) {
        throw "binary hash changed during campaign"
    }

    # Summarise via Python
    $PyScript = @'
import csv, json, glob, os, statistics

raw_dir = os.environ["RAW_DIR"]
out_dir = os.environ["OUT_DIR"]
cases = [
    "doc_10k_wire_add",
    "doc_10k_wire_delete",
    "doc_10k_move_100",
    "doc_10k_move_100_connected",
    "doc_chain_20k_add",
    "doc_chain_20k_delete",
    "doc_label_bridge_add",
    "doc_label_bridge_delete",
]

def nearest_rank(vals, pct):
    n = len(vals)
    idx = max(0, (n * pct + 99) // 100 - 1)
    return vals[idx]

summary = {}
lines = []
lines.append("Case | off median p99 (ms) [range] | on median p99 (ms) [range] | delta p99 (ms) | off p50 (ms) | on p50 (ms) | delta p50 (ms)")
lines.append("-" * 120)

for case in cases:
    case_res = {}
    for mode in ("off", "on"):
        p99s = []
        p50s = []
        all_vals = []
        for rep in range(1, 11):
            path = os.path.join(raw_dir, f"rep{rep:02d}_{case}_{mode}.csv")
            with open(path, newline="") as f:
                vals = [int(row["apply_ns"]) for row in csv.DictReader(f)]
            vals.sort()
            p99s.append(nearest_rank(vals, 99) / 1e6)
            p50s.append(nearest_rank(vals, 50) / 1e6)
            all_vals.extend(vals)
        all_vals.sort()
        case_res[mode] = {
            "median_p99_ms": statistics.median(p99s),
            "min_p99_ms": min(p99s),
            "max_p99_ms": max(p99s),
            "run_p99s_ms": p99s,
            "all_p50_ms": nearest_rank(all_vals, 50) / 1e6,
            "all_mean_ms": statistics.mean(all_vals) / 1e6,
        }
    d_p99 = case_res["on"]["median_p99_ms"] - case_res["off"]["median_p99_ms"]
    d_p50 = case_res["on"]["all_p50_ms"] - case_res["off"]["all_p50_ms"]
    case_res["delta_median_p99_ms"] = d_p99
    case_res["delta_all_p50_ms"] = d_p50
    summary[case] = case_res
    off = case_res["off"]
    on = case_res["on"]
    lines.append(
        f"{case:28s} | {off['median_p99_ms']:.4f} [{off['min_p99_ms']:.4f}-{off['max_p99_ms']:.4f}] | "
        f"{on['median_p99_ms']:.4f} [{on['min_p99_ms']:.4f}-{on['max_p99_ms']:.4f}] | {d_p99:+.4f} | "
        f"{off['all_p50_ms']:.4f} | {on['all_p50_ms']:.4f} | {d_p50:+.4f}"
    )

with open(os.path.join(out_dir, "summary-windows.json"), "w") as f:
    json.dump(summary, f, indent=2)
with open(os.path.join(out_dir, "summary-windows.txt"), "w") as f:
    f.write("\n".join(lines) + "\n")
print("\n".join(lines))
'@
    $env:RAW_DIR = $RawDir
    $env:OUT_DIR = $OutDir
    $PyScript | python -
    if ($LASTEXITCODE -ne 0) { throw "python summary failed" }
} finally {
    & git -C $RepoRoot worktree remove --force $BaselineWorktree 2>$null
    if (Test-Path $BaselineWorktree) { Remove-Item -Recurse -Force $BaselineWorktree }
}
