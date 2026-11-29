# P1.5 fixed-schedule 10-repetition rotating campaign for PB1, PB2, PB3 on a Windows
# development machine. Non-reference run: certifies nothing (AGENTS rule 3).
#
# Usage:
#   powershell -File docs/measurements/P1.5/run.ps1 [-Label windows] [-OutDir <fresh path>]
#
# Follows canvas plan section 2.1:
# - Builds the release `parts` bench binary once before the first timed run and hashes it
#   before and after the campaign.
# - Runs 10 interleaved, rotating repetitions across all 5 cases (100 timed per-call
#   observations per case per repetition = 1,000 observations per case).
# - Retains raw per-call CSVs, order file, binary hash, before/after condition snapshots,
#   and computed summary (median of run p99s + range of run p99s).
param(
    [string]$Label = "windows",
    [string]$OutDir = ""
)
$ErrorActionPreference = "Stop"

# Schedule fixed before the first timed run.
$Reps = 10
$Cases = @(
    "pb1_builtin_init",
    "pb2_opart_opamp",
    "pb2_opart_1mib",
    "pb3_olib_500_index",
    "pb3_dir_500_index"
)

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $here "..\..\..")).Path

function New-RunDirectory([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        throw "Output directory already exists (provide a fresh -OutDir to avoid overwriting completed evidence): $Path"
    }
    [System.IO.Directory]::CreateDirectory($Path) | Out-Null
    # Atomic OS-level claim (O_CREAT|O_EXCL via CreateNew); intentionally retained after
    # completion so a concurrent or subsequent run can never reuse or overwrite this directory.
    $claim = [System.IO.File]::Open((Join-Path $Path ".claim"), [System.IO.FileMode]::CreateNew)
    $claim.Dispose()
}

function Get-NearestRank([long[]]$Sorted, [int]$Pct) {
    $n = $Sorted.Length
    $idx = [int][math]::Ceiling(($n * $Pct) / 100.0) - 1
    if ($idx -lt 0) { $idx = 0 }
    return $Sorted[$idx]
}

function Get-Median([double[]]$Values) {
    $s = @($Values | Sort-Object)
    $n = $s.Length
    if ($n % 2 -eq 1) {
        return $s[[int]($n / 2)]
    }
    return ($s[($n / 2) - 1] + $s[$n / 2]) / 2.0
}

if (-not $OutDir) {
    $OutDir = Join-Path $here ("results/runs/{0}-{1}" -f $Label, (Get-Date -Format "yyyyMMddTHHmmss"))
}
$results = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
New-RunDirectory $results
$rawDir = Join-Path $results "raw"
$critDir = Join-Path $results "criterion-tmp"
[System.IO.Directory]::CreateDirectory($rawDir) | Out-Null

Push-Location $repoRoot
try {
    $buildLines = & cargo bench -p omnia-bench --bench parts --no-run --locked --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "Build failed before timing." }
    $executables = @()
    foreach ($line in $buildLines) {
        if ($line -and $line.StartsWith("{")) {
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq "compiler-artifact" -and $msg.target.name -eq "parts" -and $msg.executable) {
                $executables += $msg.executable
            }
        }
    }
    if ($executables.Count -ne 1) {
        throw "Expected 1 parts bench executable, found $($executables.Count)"
    }
    $binary = $executables[0]
    $binHashBefore = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLower()
    $headBefore = (& git rev-parse HEAD).Trim()

    "{0}  {1}" -f $binHashBefore, (Split-Path -Leaf $binary) |
        Set-Content -Encoding UTF8 (Join-Path $results "binary-$Label.sha256")

    & (Join-Path $here "conditions.ps1") |
        Set-Content -Encoding UTF8 (Join-Path $results "conditions-before-$Label.txt")

    # Precompute the fixed rotating order before the first timed run.
    $schedule = @()
    for ($rep = 1; $rep -le $Reps; $rep++) {
        $offset = ($rep - 1) % $Cases.Count
        for ($slot = 0; $slot -lt $Cases.Count; $slot++) {
            $caseName = $Cases[($offset + $slot) % $Cases.Count]
            $schedule += [pscustomobject]@{
                Rep = $rep
                Slot = $slot + 1
                Case = $caseName
            }
        }
    }

    $orderLines = @("# rep slot case timestamp")
    $env:CRITERION_HOME = $critDir
    foreach ($item in $schedule) {
        $tag = ("rep{0:D2}-{1}" -f $item.Rep, $item.Case)
        $csvPath = Join-Path $rawDir "$tag.csv"
        $ts = Get-Date -Format o
        $orderLines += ("{0:D2} {1} {2} {3}" -f $item.Rep, $item.Slot, $item.Case, $ts)

        $env:OMNIA_PARTS_CASE = $item.Case
        $env:OMNIA_PARTS_CSV = $csvPath
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        & $binary --bench --exact $item.Case --noplot --warm-up-time 0.5 --measurement-time 1 --sample-size 10 > (Join-Path $rawDir "$tag.stdout.txt") 2>&1
        $code = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        if ($code -ne 0) {
            throw "Bench invocation failed (exit $code): $tag"
        }
    }
    Remove-Item Env:OMNIA_PARTS_CASE -ErrorAction SilentlyContinue
    Remove-Item Env:OMNIA_PARTS_CSV -ErrorAction SilentlyContinue
    Remove-Item Env:CRITERION_HOME -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $critDir -ErrorAction SilentlyContinue

    $orderLines | Set-Content -Encoding UTF8 (Join-Path $results "order-$Label.txt")

    & (Join-Path $here "conditions.ps1") |
        Set-Content -Encoding UTF8 (Join-Path $results "conditions-after-$Label.txt")

    $binHashAfter = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLower()
    if ($binHashBefore -ne $binHashAfter) { throw "Binary SHA-256 changed during campaign." }
    if ($headBefore -ne (& git rev-parse HEAD).Trim()) { throw "Git HEAD changed during campaign." }

    # Aggregate raw CSVs into per-rep and cross-rep summary (median and range of run p99s).
    $caseSummaries = [ordered]@{}
    $textLines = @(
        "P1.5 10-repetition rotating campaign ($Label; non-reference, certifies nothing)",
        "git_head: $headBefore",
        "binary_sha256: $binHashBefore",
        ""
    )
    foreach ($caseName in $Cases) {
        $runP99Ms = @()
        $runP50Ms = @()
        $allNs = New-Object System.Collections.Generic.List[long]
        $runs = @()
        for ($rep = 1; $rep -le $Reps; $rep++) {
            $tag = ("rep{0:D2}-{1}" -f $rep, $caseName)
            $csvPath = Join-Path $rawDir "$tag.csv"
            $samples = @(Import-Csv -LiteralPath $csvPath | ForEach-Object { [long]$_.ns })
            foreach ($s in $samples) { $allNs.Add($s) }
            $sorted = [long[]]@($samples | Sort-Object)
            $p50 = (Get-NearestRank $sorted 50) / 1e6
            $p99 = (Get-NearestRank $sorted 99) / 1e6
            $max = $sorted[$sorted.Length - 1] / 1e6
            $mean = (($samples | Measure-Object -Average).Average) / 1e6
            $runP50Ms += $p50
            $runP99Ms += $p99
            $runs += [ordered]@{
                rep = $rep
                n = $samples.Length
                p50_ms = [math]::Round($p50, 6)
                p99_ms = [math]::Round($p99, 6)
                max_ms = [math]::Round($max, 6)
                mean_ms = [math]::Round($mean, 6)
            }
        }
        $allSorted = [long[]]@($allNs.ToArray() | Sort-Object)
        $medianP99 = Get-Median $runP99Ms
        $minP99 = ($runP99Ms | Measure-Object -Minimum).Minimum
        $maxP99 = ($runP99Ms | Measure-Object -Maximum).Maximum
        $allP50 = (Get-NearestRank $allSorted 50) / 1e6
        $allMean = (($allSorted | Measure-Object -Average).Average) / 1e6

        $caseSummaries[$caseName] = [ordered]@{
            reps = $Reps
            samples_per_rep = $runs[0].n
            total_samples = $allSorted.Length
            median_run_p99_ms = [math]::Round($medianP99, 6)
            run_p99_min_ms = [math]::Round($minP99, 6)
            run_p99_max_ms = [math]::Round($maxP99, 6)
            all_p50_ms = [math]::Round($allP50, 6)
            all_mean_ms = [math]::Round($allMean, 6)
            runs = $runs
        }
        $textLines += ("{0,-20} median_p99={1,9:F4} ms  range=[{2,8:F4}, {3,8:F4}] ms  all_p50={4,8:F4} ms" -f `
            $caseName, $medianP99, $minP99, $maxP99, $allP50)
    }

    $summaryObj = [ordered]@{
        task = "P1.5"
        label = $Label
        reference_machine = $false
        git_head = $headBefore
        binary_sha256 = $binHashBefore
        reps = $Reps
        cases = $caseSummaries
    }
    $summaryObj | ConvertTo-Json -Depth 6 |
        Set-Content -Encoding UTF8 (Join-Path $results "summary-$Label.json")
    $textLines | Set-Content -Encoding UTF8 (Join-Path $results "summary-$Label.txt")

    # Keep `.claim` permanently so this completed directory can never be claimed again.
    Set-Content -Encoding UTF8 -LiteralPath (Join-Path $results ".claim") -Value "complete"
    Write-Host ($textLines -join "`n")
} finally {
    Pop-Location
}
