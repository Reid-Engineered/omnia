# P3.1 fixed-schedule 10-repetition rotating campaign for PB1-PB5 plus AB2,
# the AB2 memory probe and headless INV7 on a Windows development machine.
# Non-reference run: certifies nothing (AGENTS rule 3). The Orion gate is
# run.sh (HP1). B1 and the GUI B9 figure need a window: pass -Gui to also run
# `bench start` and GUI `bench run` here; without it summarize.py reports
# them as NOT MEASURED.
#
# Usage:
#   powershell -File docs/measurements/P3.1/run.ps1 [-Label windows] [-OutDir <fresh path>] [-Gui]
param(
    [string]$Label = "windows",
    [string]$OutDir = "",
    [switch]$Gui
)
$ErrorActionPreference = "Stop"

$Reps = 10
$Cases = @(
    "pb1_builtin_init",
    "pb2_opart_opamp",
    "pb2_opart_1mib",
    "pb3_olib_500_index",
    "pb3_dir_500_index",
    "pb4_save_embedded_10k",
    "pb4_save_unmodelled_10k",
    "pb4_load_embedded_10k",
    "pb4_load_unmodelled_10k",
    "pb5_set_param_embedded_10k",
    "preview_move_100_10k"
)

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $here "..\..\..")).Path

function New-RunDirectory([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        throw "Output directory already exists (provide a fresh -OutDir to avoid overwriting completed evidence): $Path"
    }
    [System.IO.Directory]::CreateDirectory($Path) | Out-Null
    $claim = [System.IO.File]::Open((Join-Path $Path ".claim"), [System.IO.FileMode]::CreateNew)
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes("in-progress`n")
        $claim.Write($bytes, 0, $bytes.Length)
        $claim.Flush($true)
    } finally { $claim.Dispose() }
}

function Publish-ClaimMarker([string]$Dir, [string]$Value) {
    $claimPath = Join-Path $Dir ".claim"
    $tmpPath = Join-Path $Dir (".claim.tmp.{0}" -f [System.Guid]::NewGuid().ToString("N"))
    try {
        $stream = [System.IO.File]::Open($tmpPath, [System.IO.FileMode]::CreateNew)
        try {
            $bytes = [System.Text.Encoding]::UTF8.GetBytes($Value + "`n")
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Flush($true)
        } finally { $stream.Dispose() }
        [System.IO.File]::Replace($tmpPath, $claimPath, [NullString]::Value)
    } catch {
        Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        throw
    }
}

function Get-BenchExe([string]$Target, [string[]]$Extra) {
    $lines = & cargo bench -p omnia-bench --bench $Target @Extra --no-run --locked --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "Build failed: bench $Target $Extra" }
    $exes = @()
    foreach ($line in $lines) {
        if ($line -and $line.StartsWith("{")) {
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq "compiler-artifact" -and $msg.target.name -eq $Target -and $msg.executable) {
                $exes += $msg.executable
            }
        }
    }
    if ($exes.Count -ne 1) { throw "Expected 1 $Target executable, found $($exes.Count)" }
    return $exes[0]
}

if (-not $OutDir) {
    $OutDir = Join-Path $here ("results/runs/{0}-{1}" -f $Label, (Get-Date -Format "yyyyMMddTHHmmss"))
}
$results = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
New-RunDirectory $results
$rawDir = Join-Path $results "raw"
$critDir = Join-Path $results "criterion-tmp"
$campaignCompleted = $false
$failureMessage = $null
$pushed = $false

try {
    Push-Location $repoRoot
    $pushed = $true
    [System.IO.Directory]::CreateDirectory($rawDir) | Out-Null

    $partsBin = Get-BenchExe "parts" @()
    $partsDocBin = Get-BenchExe "parts_doc" @()
    $agentBin = Get-BenchExe "agent" @()
    $agentMemBin = Get-BenchExe "agent" @("--features", "agent-mem-probe")

    $benchLines = & cargo build --release -p omnia-bench --features headless --locked --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "Build of headless omnia-bench failed." }
    $benchExes = @()
    foreach ($line in $benchLines) {
        if ($line -and $line.StartsWith("{")) {
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq "compiler-artifact" -and $msg.target.name -eq "omnia-bench" -and $msg.executable) {
                $benchExes += $msg.executable
            }
        }
    }
    if ($benchExes.Count -ne 1) { throw "Expected 1 omnia-bench executable, found $($benchExes.Count)" }
    $benchBin = $benchExes[0]

    $headBefore = (& git rev-parse HEAD).Trim()
    $binaryPaths = @($partsBin, $partsDocBin, $agentBin, $agentMemBin, $benchBin)
    function Get-CampaignHashes {
        foreach ($binaryPath in $binaryPaths) {
            "{0}  {1}" -f (Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash.ToLower(), $binaryPath
        }
    }
    $hashesBefore = @(Get-CampaignHashes)
    $hashesBefore + "head  $headBefore" | Set-Content -Encoding UTF8 (Join-Path $results "binary-$Label.sha256")

    & (Join-Path $here "conditions.ps1") | Set-Content -Encoding UTF8 (Join-Path $results "conditions-before-$Label.txt")

    $schedule = @()
    $plannedLines = @()
    for ($rep = 1; $rep -le $Reps; $rep++) {
        for ($slot = 0; $slot -lt $Cases.Count; $slot++) {
            $caseName = $Cases[($rep - 1 + $slot) % $Cases.Count]
            $tag = ("rep{0:D2}-{1}" -f $rep, $caseName)
            $schedule += [pscustomobject]@{ Tag = $tag; Case = $caseName }
            $plannedLines += $tag
        }
    }
    $plannedLines | Set-Content -Encoding UTF8 (Join-Path $results "planned-order.txt")
    $orderPath = Join-Path $results "order.txt"

    $env:CRITERION_HOME = $critDir
    foreach ($item in $schedule) {
        ("{0} {1}" -f (Get-Date -Format o), $item.Tag) | Add-Content -Encoding UTF8 -LiteralPath $orderPath
        $csvPath = Join-Path $rawDir "$($item.Tag).csv"
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        if ($item.Case -like "pb1_*" -or $item.Case -like "pb2_*" -or $item.Case -like "pb3_*") {
            $env:OMNIA_PARTS_CASE = $item.Case
            $env:OMNIA_PARTS_CSV = $csvPath
            & $partsBin --bench --exact $item.Case --noplot --warm-up-time 0.5 --measurement-time 1 --sample-size 10 > (Join-Path $rawDir "$($item.Tag).stdout.txt") 2>&1
        } elseif ($item.Case -like "pb4_*" -or $item.Case -like "pb5_*") {
            $env:OMNIA_PARTS_DOC_CASE = $item.Case
            $env:OMNIA_PARTS_DOC_CSV = $csvPath
            & $partsDocBin --bench --exact $item.Case --noplot --warm-up-time 0.5 --measurement-time 1 --sample-size 10 > (Join-Path $rawDir "$($item.Tag).stdout.txt") 2>&1
        } else {
            $env:OMNIA_AGENT_CASE = $item.Case
            $env:OMNIA_AGENT_CSV = $csvPath
            & $agentBin --bench --exact $item.Case --noplot > (Join-Path $rawDir "$($item.Tag).stdout.txt") 2>&1
        }
        $code = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        if ($code -ne 0) { throw "Bench invocation failed (exit $code): $($item.Tag)" }
    }
    Remove-Item Env:OMNIA_PARTS_CASE, Env:OMNIA_PARTS_CSV, Env:OMNIA_PARTS_DOC_CASE, Env:OMNIA_PARTS_DOC_CSV, Env:OMNIA_AGENT_CASE, Env:OMNIA_AGENT_CSV, Env:CRITERION_HOME -ErrorAction SilentlyContinue
    # Retain criterion output with the raw evidence.

    $env:OMNIA_AGENT_CASE = "preview_move_100_10k"
    $env:OMNIA_AGENT_MEM_CSV = Join-Path $rawDir "memory-preview_move_100_10k.csv"
    & $agentMemBin --test > (Join-Path $rawDir "memory-preview_move_100_10k.stdout.txt") 2>&1
    if ($LASTEXITCODE -ne 0) { throw "AB2 memory probe failed" }
    Remove-Item Env:OMNIA_AGENT_CASE, Env:OMNIA_AGENT_MEM_CSV -ErrorAction SilentlyContinue

    foreach ($script in @("pan", "zoom")) {
        $runMode = if ($Gui) { @() } else { @("--headless") }
        & $benchBin run --sheet embedded-10k --script $script --frames 120 --warmup 20 @runMode --json (Join-Path $results "inv7-$script.json") > $null
        if ($LASTEXITCODE -ne 0) { throw "INV7 headless run failed for script $script" }
    }

    if ($Gui) {
        & $benchBin start --sheet empty --runs 10 --json (Join-Path $results "b1-start.json") > $null
        if ($LASTEXITCODE -ne 0) { throw "B1 bench start failed" }
    }

    & (Join-Path $here "conditions.ps1") | Set-Content -Encoding UTF8 (Join-Path $results "conditions-after-$Label.txt")
    if ($headBefore -ne (& git rev-parse HEAD).Trim()) { throw "Git HEAD changed during campaign." }

    $hashesAfter = @(Get-CampaignHashes)
    $hashesAfter | Set-Content -Encoding UTF8 (Join-Path $results "binary-after-$Label.sha256")
    if (Compare-Object $hashesBefore $hashesAfter) { throw "Binaries changed during campaign." }

    $python = Get-Command python3 -ErrorAction SilentlyContinue
    if (-not $python) { $python = Get-Command python -ErrorAction SilentlyContinue }
    if (-not $python) { throw "python3/python not found for summarize.py" }
    & $python.Source (Join-Path $here "summarize.py") $results | Set-Content -Encoding UTF8 (Join-Path $results "summary.txt")
    if ($LASTEXITCODE -ne 0) { throw "summarize.py failed" }

    Publish-ClaimMarker $results "complete"
    $campaignCompleted = $true
    Get-Content (Join-Path $results "summary.txt")
} catch {
    $failureMessage = $_.Exception.Message
    throw
} finally {
    if (-not $campaignCompleted -and (Test-Path -LiteralPath (Join-Path $results ".claim"))) {
        $reason = if ($failureMessage) { $failureMessage } else { "campaign aborted before completion" }
        try { Publish-ClaimMarker $results ("incomplete: " + $reason) } catch { }
    }
    if ($pushed) { Pop-Location }
}
