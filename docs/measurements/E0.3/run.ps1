# E0.3 / ES1 one-command run on a Windows development machine. Certifies nothing (AGENTS rule 3).
#
#   pwsh -File docs/measurements/E0.3/run.ps1 [-Label windows] [-OutDir <new-dir>] [-CleanReleaseBuild]
#
# Fixed schedule (canvas plan section 2.1):
#   - 10 interleaved, rotating repetitions across all 7 timing cases
#   - 10 fresh-process cold-start runs (Engine::new -> verified deserialize_file -> instantiate -> 1st call)
#   - 3 fresh-process RSS probes each for 0, 1, and 5 distinct precompiled components
#
# Always requires a brand-new, non-existent output directory (refuses to overwrite any existing
# directory, even when -OutDir is provided). Always uses a private per-campaign temp work directory
# and per-campaign CSPRNG cache token, captures conditions-after and status-<label>.json even on
# mid-run failure, and preserves the failing exit code.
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
    if (Test-Path -LiteralPath $Path) {
        throw "Output directory already exists; refusing to overwrite: $Path"
    }
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        [System.IO.Directory]::CreateDirectory($parent) | Out-Null
    }
    [System.IO.Directory]::CreateDirectory($Path) | Out-Null
    $claimPath = Join-Path $Path ".claim"
    $claim = [System.IO.File]::Open($claimPath, [System.IO.FileMode]::CreateNew)
    $claim.Dispose()
    $existing = @(Get-ChildItem -Force -LiteralPath $Path | Where-Object { $_.Name -ne ".claim" })
    if ($existing.Count -gt 0) {
        Remove-Item -Force -LiteralPath $claimPath -ErrorAction SilentlyContinue
        throw "Output directory is non-empty after claim; refusing to overwrite: $Path"
    }
}

function Remove-TreeForce([string]$Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return }
    Get-ChildItem -Recurse -Force -LiteralPath $Path -ErrorAction SilentlyContinue | ForEach-Object {
        if (-not $_.PSIsContainer) {
            try { $_.IsReadOnly = $false } catch {}
        }
    }
    Remove-Item -Recurse -Force -LiteralPath $Path -ErrorAction SilentlyContinue
}

if ($OutDir -ne "") {
    $results = [System.IO.Path]::GetFullPath($OutDir)
} else {
    $results = [System.IO.Path]::GetFullPath(
        (Join-Path $here ("results/runs/{0}-{1}" -f $Label, (Get-Date -Format "yyyyMMddTHHmmss"))))
}
New-RunDirectory $results

$workDir = Join-Path ([System.IO.Path]::GetTempPath()) ("omnia-e03-work-" + [guid]::NewGuid().ToString("N"))
[System.IO.Directory]::CreateDirectory($workDir) | Out-Null
$cwasmDir = Join-Path $workDir "cwasm"

# Per-campaign 256-bit CSPRNG token authenticating cached .cwasm provenance inside $cwasmDir.
$tokenBytes = New-Object byte[] 32
[System.Security.Cryptography.RandomNumberGenerator]::Fill($tokenBytes)
$cacheToken = -join ($tokenBytes | ForEach-Object { $_.ToString("x2") })
$prevToken = $env:OMNIA_E03_CACHE_TOKEN
$env:OMNIA_E03_CACHE_TOKEN = $cacheToken

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $here "spike/target" }
$releaseDir = Join-Path $targetDir "release"

$campaignStatus = "incomplete"
$campaignReason = "aborted before completion"
$campaignExit = 1
$tookBeforeSnapshot = $false

try {
    if ($CleanReleaseBuild -and (Test-Path -LiteralPath $releaseDir)) {
        Remove-Item -Recurse -Force -LiteralPath $releaseDir
    }

    Push-Location (Join-Path $here "spike")
    try {
        $buildSw = [System.Diagnostics.Stopwatch]::StartNew()
        cargo build --locked --release --bin spike_bench
        $buildSw.Stop()
        if ($LASTEXITCODE -ne 0) { throw "release build failed (exit $LASTEXITCODE)" }
    } finally { Pop-Location }

    # Pin the exact compiled binary path and record its SHA-256 before timing starts.
    $exe = (Resolve-Path -LiteralPath (Join-Path $releaseDir "spike_bench.exe")).Path
    $exeInfo = Get-Item -LiteralPath $exe
    $exeHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash.ToLower()
    "{0}  spike_bench.exe" -f $exeHash | Set-Content (Join-Path $results "binary-$Label.sha256")
    @{
        clean_release_build = [bool]$CleanReleaseBuild
        release_build_seconds = [math]::Round($buildSw.Elapsed.TotalSeconds, 3)
        binary_bytes = $exeInfo.Length
        binary_mib = [math]::Round($exeInfo.Length / 1MB, 3)
        binary_sha256 = $exeHash
    } | ConvertTo-Json | Set-Content (Join-Path $results "build-$Label.json")

    & (Join-Path $here "conditions.ps1") | Set-Content (Join-Path $results "conditions-before-$Label.txt")
    $tookBeforeSnapshot = $true

    & $exe prepare-cache --cwasm-dir $cwasmDir --count 5 | Set-Content (Join-Path $results "prepare-cache-$Label.json")
    if ($LASTEXITCODE -ne 0) { throw "prepare-cache failed (exit $LASTEXITCODE)" }

    & $exe bench --out $results --work $workDir --reps $Reps | Tee-Object (Join-Path $results "timings-$Label.txt")
    if ($LASTEXITCODE -ne 0) { throw "bench failed (exit $LASTEXITCODE)" }

    $coldOut = Join-Path $results "cold-start-$Label.jsonl"
    for ($i = 0; $i -lt $ColdStartRuns; $i++) {
        $line = & $exe cold-start --cwasm-dir $cwasmDir --filename "plugin-0.cwasm"
        if ($LASTEXITCODE -ne 0) { throw "cold-start run $i failed (exit $LASTEXITCODE)" }
        Add-Content -LiteralPath $coldOut -Value $line
    }

    $rssOut = Join-Path $results "rss-probes-$Label.jsonl"
    foreach ($n in $RssInstanceCounts) {
        for ($r = 0; $r -lt $RssRepeats; $r++) {
            $line = & $exe rss-probe --cwasm-dir $cwasmDir --instances $n
            if ($LASTEXITCODE -ne 0) { throw "rss-probe instances=$n rep=$r failed (exit $LASTEXITCODE)" }
            Add-Content -LiteralPath $rssOut -Value $line
        }
    }

    # Confirm the pinned binary hash did not change during the campaign.
    $afterHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash.ToLower()
    if ($afterHash -ne $exeHash) {
        throw "pinned binary SHA-256 changed during campaign ($exeHash -> $afterHash)"
    }

    $campaignStatus = "complete"
    $campaignReason = ""
    $campaignExit = 0
} catch {
    $campaignStatus = "incomplete"
    $campaignReason = $_.Exception.Message
    if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {
        $campaignExit = $LASTEXITCODE
    } else {
        $campaignExit = 1
    }
    Write-Error "E0.3 campaign failed ($campaignStatus): $campaignReason"
} finally {
    if ($tookBeforeSnapshot) {
        try {
            & (Join-Path $here "conditions.ps1") | Set-Content (Join-Path $results "conditions-after-$Label.txt")
        } catch {
            Write-Warning "Failed to capture conditions-after snapshot: $($_.Exception.Message)"
        }
    }
    try {
        @{
            status = $campaignStatus
            exit_code = $campaignExit
            reason = $campaignReason
            timestamp = (Get-Date -Format o)
        } | ConvertTo-Json | Set-Content (Join-Path $results "status-$Label.json")
    } catch {}
    Remove-TreeForce $workDir
    Remove-Item -Force -LiteralPath (Join-Path $results ".claim") -ErrorAction SilentlyContinue
    if ($null -eq $prevToken) {
        Remove-Item Env:OMNIA_E03_CACHE_TOKEN -ErrorAction SilentlyContinue
    } else {
        $env:OMNIA_E03_CACHE_TOKEN = $prevToken
    }
}

if ($campaignExit -eq 0) {
    Write-Host "E0.3 campaign complete: $results"
}
exit $campaignExit
