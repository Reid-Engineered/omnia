# P2.5 fixed-schedule 10-repetition rotating campaign for PB4, PB5, and INV7 on a Windows
# development machine. Non-reference run: certifies nothing (AGENTS rule 3).
#
# Usage:
#   powershell -File docs/measurements/P2.5/run.ps1 [-Label windows] [-OutDir <fresh path>]
#
# Follows canvas plan section 2.1:
# - Builds the release `parts_doc` bench binary once before the first timed run and hashes it
#   before and after the campaign.
# - Runs 10 interleaved, rotating repetitions across all 5 cases (100 timed per-call observations
#   per PB4 case per repetition = 1,000/case; 1,000 timed per-call observations per PB5 repetition
#   = 10,000 total).
# - Runs headless `bench run --sheet embedded-10k` (`pan` and `zoom`) to verify `INV7`
#   (`allocs_per_frame.ours == 0`).
# - Retains raw per-call CSVs, order file, binary hash, before/after condition snapshots,
#   INV7 JSON reports, and computed summary (median of run p99s + range of run p99s).
param(
    [string]$Label = "windows",
    [string]$OutDir = ""
)
$ErrorActionPreference = "Stop"

# Schedule fixed before the first timed run.
$Reps = 10
$Cases = @(
    "pb4_save_embedded_10k",
    "pb4_save_unmodelled_10k",
    "pb4_load_embedded_10k",
    "pb4_load_unmodelled_10k",
    "pb5_set_param_embedded_10k"
)

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $here "..\..\..")).Path

function New-RunDirectory([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        throw "Output directory already exists (provide a fresh -OutDir to avoid overwriting completed evidence): $Path"
    }
    [System.IO.Directory]::CreateDirectory($Path) | Out-Null
    # Atomic OS-level claim (O_CREAT|O_EXCL via CreateNew); intentionally retained after
    # completion as the single authoritative campaign status marker (`in-progress`,
    # `complete`, or `incomplete: <reason>`).
    $claimPath = Join-Path $Path ".claim"
    $claim = [System.IO.File]::Open($claimPath, [System.IO.FileMode]::CreateNew)
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes("in-progress`n")
        $claim.Write($bytes, 0, $bytes.Length)
        $claim.Flush($true)
    } finally {
        $claim.Dispose()
    }
}

function Publish-ClaimMarker([string]$ResultsDir, [string]$Value) {
    $claimPath = Join-Path $ResultsDir ".claim"
    $tmpPath = Join-Path $ResultsDir (".claim.tmp.{0}" -f [System.Guid]::NewGuid().ToString("N"))
    try {
        $stream = [System.IO.File]::Open($tmpPath, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
        try {
            $bytes = [System.Text.Encoding]::UTF8.GetBytes($Value + "`n")
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Flush($true)
        } finally {
            $stream.Dispose()
        }
        [System.IO.File]::Replace($tmpPath, $claimPath, [NullString]::Value)
    } catch {
        Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        throw
    }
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

function Assert-NumericField($Parent, [string]$FieldName, [string]$Context) {
    if ($null -eq $Parent) {
        throw "Missing parent object for required numeric metric '$FieldName' ($Context)"
    }
    $prop = $Parent.PSObject.Properties[$FieldName]
    if ($null -eq $prop -or $null -eq $prop.Value) {
        throw "Missing required numeric metric '$FieldName' ($Context)"
    }
    $v = $prop.Value
    if ($v -is [bool] -or -not ($v -is [byte] -or $v -is [int16] -or $v -is [int32] -or $v -is [int64] -or $v -is [single] -or $v -is [double] -or $v -is [decimal])) {
        throw "Non-numeric value for '$FieldName' ($Context): '$v' ($($v.GetType().FullName))"
    }
    $d = [double]$v
    if ([double]::IsNaN($d) -or [double]::IsInfinity($d)) {
        throw "Non-finite value for '$FieldName' ($Context): $d"
    }
    return $d
}

if (-not $OutDir) {
    $OutDir = Join-Path $here ("results/runs/{0}-{1}" -f $Label, (Get-Date -Format "yyyyMMddTHHmmss"))
}
$results = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
New-RunDirectory $results
$rawDir = Join-Path $results "raw"
$critDir = Join-Path $results "criterion-tmp"
$conditionsBeforeWritten = $false
$conditionsAfterWritten = $false
$campaignCompleted = $false
$failureMessage = $null

$pushed = $false
$savedEnv = @{}
foreach ($envName in @("OMNIA_PARTS_DOC_CASE", "OMNIA_PARTS_DOC_CSV", "CRITERION_HOME")) {
    $envItem = Get-Item -LiteralPath ("Env:" + $envName) -ErrorAction SilentlyContinue
    $savedEnv[$envName] = if ($null -ne $envItem) { $envItem.Value } else { $null }
}
try {
    Push-Location $repoRoot
    $pushed = $true
    [System.IO.Directory]::CreateDirectory($rawDir) | Out-Null

    $buildLines = & cargo bench -p omnia-bench --bench parts_doc --no-run --locked --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "Build of parts_doc bench failed before timing." }
    $executables = @()
    foreach ($line in $buildLines) {
        if ($line -and $line.StartsWith("{")) {
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq "compiler-artifact" -and $msg.target.name -eq "parts_doc" -and $msg.executable) {
                $executables += $msg.executable
            }
        }
    }
    if ($executables.Count -ne 1) {
        throw "Expected 1 parts_doc bench executable, found $($executables.Count)"
    }
    $binary = $executables[0]
    $binHashBefore = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLower()
    $headBefore = (& git rev-parse HEAD).Trim()

    "{0}  {1}" -f $binHashBefore, (Split-Path -Leaf $binary) |
        Set-Content -Encoding UTF8 (Join-Path $results "binary-$Label.sha256")

    # Build headless bench binary once before the campaign for the INV7 check.
    $benchBuildLines = & cargo build --release -p omnia-bench --features headless --locked --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "Build of headless omnia-bench failed." }
    $benchExes = @()
    foreach ($line in $benchBuildLines) {
        if ($line -and $line.StartsWith("{")) {
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq "compiler-artifact" -and $msg.target.name -eq "omnia-bench" -and $msg.executable) {
                $benchExes += $msg.executable
            }
        }
    }
    if ($benchExes.Count -ne 1) {
        throw "Expected 1 omnia-bench executable, found $($benchExes.Count)"
    }
    $benchBinary = $benchExes[0]

    & (Join-Path $here "conditions.ps1") |
        Set-Content -Encoding UTF8 (Join-Path $results "conditions-before-$Label.txt")
    $conditionsBeforeWritten = $true

    # Precompute and persist the fixed rotating schedule before the first timed run.
    $schedule = @()
    $plannedLines = @("# rep slot case")
    for ($rep = 1; $rep -le $Reps; $rep++) {
        $offset = ($rep - 1) % $Cases.Count
        for ($slot = 0; $slot -lt $Cases.Count; $slot++) {
            $caseName = $Cases[($offset + $slot) % $Cases.Count]
            $schedule += [pscustomobject]@{
                Rep = $rep
                Slot = $slot + 1
                Case = $caseName
            }
            $plannedLines += ("{0:D2} {1} {2}" -f $rep, ($slot + 1), $caseName)
        }
    }
    $plannedLines | Set-Content -Encoding UTF8 (Join-Path $results "planned-order-$Label.txt")

    $orderPath = Join-Path $results "order-$Label.txt"
    "# rep slot case timestamp" | Set-Content -Encoding UTF8 -LiteralPath $orderPath

    $env:CRITERION_HOME = $critDir
        foreach ($item in $schedule) {
            $tag = ("rep{0:D2}-{1}" -f $item.Rep, $item.Case)
            $csvPath = Join-Path $rawDir "$tag.csv"
            $ts = Get-Date -Format o
            # Persist each attempted invocation as it starts so a mid-campaign failure preserves the log.
            ("{0:D2} {1} {2} {3}" -f $item.Rep, $item.Slot, $item.Case, $ts) |
                Add-Content -Encoding UTF8 -LiteralPath $orderPath

            $env:OMNIA_PARTS_DOC_CASE = $item.Case
            $env:OMNIA_PARTS_DOC_CSV = $csvPath
            $prevEap = $ErrorActionPreference
            $ErrorActionPreference = "Continue"
            & $binary --bench --exact $item.Case --noplot --warm-up-time 0.5 --measurement-time 1 --sample-size 10 > (Join-Path $rawDir "$tag.stdout.txt") 2>&1
            $code = $LASTEXITCODE
            $ErrorActionPreference = $prevEap
            if ($code -ne 0) {
                throw "Bench invocation failed (exit $code): $tag"
            }
        }
        Remove-Item -Recurse -Force $critDir -ErrorAction SilentlyContinue

        # Run headless INV7 warm-paint allocation checks on `embedded-10k` (`pan` and `zoom`).
        $inv7Summary = [ordered]@{}
        foreach ($script in @("pan", "zoom")) {
            $jsonOut = Join-Path $results "inv7-$script-$Label.json"
            & $benchBinary run --sheet embedded-10k --script $script --frames 120 --warmup 20 --headless --json $jsonOut > $null
            if ($LASTEXITCODE -ne 0) { throw "INV7 headless run failed for script $script" }
            $repObj = Get-Content -Raw -LiteralPath $jsonOut | ConvertFrom-Json
            $ctx = "inv7-$script-$Label.json"
            if ($null -eq $repObj.metrics -or $null -eq $repObj.metrics.allocs_per_frame -or $null -eq $repObj.metrics.allocs_per_frame.ours) {
                throw "Missing required metrics.allocs_per_frame.ours object in $ctx"
            }
            $ours = $repObj.metrics.allocs_per_frame.ours
            $oursMax = Assert-NumericField $ours "max" $ctx
            $oursMean = Assert-NumericField $ours "mean" $ctx
            $partsCount = [int](Assert-NumericField $repObj.scene_details "parts" $ctx)
            $wiresCount = [int](Assert-NumericField $repObj.scene_details "wires" $ctx)
            $framesCount = [int](Assert-NumericField $repObj.config "frames" $ctx)
            $warmupCount = [int](Assert-NumericField $repObj.config "warmup" $ctx)
            $inv7Summary[$script] = [ordered]@{
                parts = $partsCount
                wires = $wiresCount
                frames = $framesCount
                warmup = $warmupCount
                allocs_ours_max = $oursMax
                allocs_ours_mean = $oursMean
                pass = ($oursMax -eq 0.0)
            }
            if ($oursMax -ne 0.0) {
                throw "INV7 failed on embedded-10k ($script): allocs_per_frame.ours.max = $oursMax"
            }
        }

        & (Join-Path $here "conditions.ps1") |
            Set-Content -Encoding UTF8 (Join-Path $results "conditions-after-$Label.txt")
        $conditionsAfterWritten = $true

        $binHashAfter = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLower()
        if ($binHashBefore -ne $binHashAfter) { throw "Binary SHA-256 changed during campaign." }
        if ($headBefore -ne (& git rev-parse HEAD).Trim()) { throw "Git HEAD changed during campaign." }

        # Aggregate raw CSVs into per-rep and cross-rep summary (median and range of run p99s).
        $caseSummaries = [ordered]@{}
        $textLines = @(
            "P2.5 10-repetition rotating campaign ($Label; non-reference, certifies nothing)",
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
            $textLines += ("{0,-28} median_p99={1,9:F4} ms  range=[{2,8:F4}, {3,8:F4}] ms  all_p50={4,8:F4} ms" -f `
                $caseName, $medianP99, $minP99, $maxP99, $allP50)
        }

        # Compute PB4 load overhead relative to matching unmodelled baseline.
        $loadEmbP99 = $caseSummaries["pb4_load_embedded_10k"].median_run_p99_ms
        $loadUnmP99 = $caseSummaries["pb4_load_unmodelled_10k"].median_run_p99_ms
        $loadDeltaP99Pct = (($loadEmbP99 - $loadUnmP99) / $loadUnmP99) * 100.0
        $loadEmbP50 = $caseSummaries["pb4_load_embedded_10k"].all_p50_ms
        $loadUnmP50 = $caseSummaries["pb4_load_unmodelled_10k"].all_p50_ms
        $loadDeltaP50Pct = (($loadEmbP50 - $loadUnmP50) / $loadUnmP50) * 100.0
        $textLines += ""
        $textLines += ("pb4_load_overhead: median_p99_delta={0:+0.00;-0.00;0.00}%  all_p50_delta={1:+0.00;-0.00;0.00}%" -f `
            $loadDeltaP99Pct, $loadDeltaP50Pct)
        $textLines += ("inv7_headless: pan_ours_max={0}  zoom_ours_max={1}" -f `
            $inv7Summary["pan"].allocs_ours_max, $inv7Summary["zoom"].allocs_ours_max)

        $summaryObj = [ordered]@{
            task = "P2.5"
            label = $Label
            reference_machine = $false
            git_head = $headBefore
            binary_sha256 = $binHashBefore
            reps = $Reps
            cases = $caseSummaries
            pb4_load_overhead = [ordered]@{
                median_run_p99_pct = [math]::Round($loadDeltaP99Pct, 3)
                all_p50_pct = [math]::Round($loadDeltaP50Pct, 3)
            }
            inv7_headless = $inv7Summary
        }
        $summaryObj | ConvertTo-Json -Depth 6 |
            Set-Content -Encoding UTF8 (Join-Path $results "summary-$Label.json")
        $textLines | Set-Content -Encoding UTF8 (Join-Path $results "summary-$Label.txt")

        # Atomically publish `.claim` as the single authoritative completion marker only after
        # both summaries are written; retained permanently so this directory is never reused.
        Publish-ClaimMarker $results "complete"
        $campaignCompleted = $true
        Write-Host ($textLines -join "`n")
} catch {
    $failureMessage = $_.Exception.Message
    throw
} finally {
    foreach ($envName in $savedEnv.Keys) {
        $prevVal = $savedEnv[$envName]
        if ($null -eq $prevVal) {
            Remove-Item -LiteralPath ("Env:" + $envName) -ErrorAction SilentlyContinue
        } else {
            Set-Item -LiteralPath ("Env:" + $envName) -Value $prevVal
        }
    }
    if (-not $campaignCompleted) {
        if ($conditionsBeforeWritten -and -not $conditionsAfterWritten) {
            try {
                & (Join-Path $here "conditions.ps1") |
                    Set-Content -Encoding UTF8 (Join-Path $results "conditions-after-$Label.txt")
            } catch {
                # Best-effort after-condition snapshot on aborted campaign.
            }
        }
        $reason = if ($failureMessage) { $failureMessage } else { "campaign aborted before completion" }
        try {
            Publish-ClaimMarker $results ("incomplete: " + $reason)
        } catch {
            # Preserve existing `.claim` (`in-progress`) if marker replacement itself fails.
        }
    }
    if ($pushed) {
        Pop-Location
    }
}
