# E0.3 / ES1 one-command run on a Windows development machine. Certifies nothing (AGENTS rule 3).
#
#   pwsh -File docs/measurements/E0.3/run.ps1 [-Label windows] [-OutDir <new-dir>] [-CleanReleaseBuild]
#
# Fixed schedule (canvas plan section 2.1):
#   - 10 interleaved, rotating repetitions across all 7 timing cases
#   - 10 fresh-process cold-start runs (verified read + Engine::new -> deserialize -> instantiate -> 1st call)
#   - 3 fresh-process RSS probes each for 0, 1, and 5 distinct precompiled components
#
# Guarantees:
#   - Atomically creates a brand-new output directory via Win32 `CreateDirectoryW` (fails on
#     ERROR_ALREADY_EXISTS = 183; never overwrites an existing directory).
#   - Copies the compiled `spike_bench.exe` into a private per-campaign temp directory, marks it
#     read-only, hashes that private copy, and executes only that private copy.
#   - Installs try/catch/finally immediately after output-dir creation, captures conditions-after
#     and status-<label>.json on both success and failure (marking incomplete if conditions-after
#     fails), and returns the exact failing exit code without Write-Error masking.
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

if (-not ("OmniaE03Win32.NativeDir" -as [type])) {
    Add-Type -Namespace OmniaE03Win32 -Name NativeDir -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CreateDirectoryW(string lpPathName, IntPtr lpSecurityAttributes);
'@
}

function New-AtomicDirectory([string]$Path) {
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        [System.IO.Directory]::CreateDirectory($parent) | Out-Null
    }
    $ok = [OmniaE03Win32.NativeDir]::CreateDirectoryW($Path, [IntPtr]::Zero)
    if (-not $ok) {
        $err = [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()
        if ($err -eq 183) {
            throw "Output directory already exists; refusing to overwrite: $Path"
        }
        throw "CreateDirectoryW failed for $Path (Win32 error $err)"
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

# Atomically create the campaign output directory BEFORE entering the status-recording block so
# a refused collision never writes into an existing directory.
New-AtomicDirectory $results

$workDir = ""
$prevToken = $env:OMNIA_E03_CACHE_TOKEN
$campaignStatus = "incomplete"
$campaignReason = "aborted before completion"
$campaignExit = 1
$tookBeforeSnapshot = $false

try {
    $workDir = Join-Path ([System.IO.Path]::GetTempPath()) ("omnia-e03-work-" + [guid]::NewGuid().ToString("N"))
    New-AtomicDirectory $workDir
    $binDir = Join-Path $workDir "bin"
    New-AtomicDirectory $binDir
    $cwasmDir = Join-Path $workDir "cwasm"

    # Per-campaign 256-bit CSPRNG token authenticating cached .cwasm provenance inside $cwasmDir.
    $tokenBytes = New-Object byte[] 32
    [System.Security.Cryptography.RandomNumberGenerator]::Fill($tokenBytes)
    $cacheToken = -join ($tokenBytes | ForEach-Object { $_.ToString("x2") })
    $env:OMNIA_E03_CACHE_TOKEN = $cacheToken

    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $here "spike/target" }
    $releaseDir = Join-Path $targetDir "release"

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

    # Copy the compiled binary into the private per-campaign temp directory, mark read-only,
    # hash that private copy, and execute only that private copy throughout the campaign.
    $builtExe = Join-Path $releaseDir "spike_bench.exe"
    $exe = Join-Path $binDir "spike_bench.exe"
    Copy-Item -LiteralPath $builtExe -Destination $exe -Force
    (Get-Item -LiteralPath $exe).IsReadOnly = $true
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

    if ($env:OMNIA_E03_TEST_FAIL_EXIT) {
        $forced = [int]$env:OMNIA_E03_TEST_FAIL_EXIT
        $global:LASTEXITCODE = $forced
        throw "induced failure for exit-code/status self-test (exit $forced)"
    }

    & $exe prepare-cache --cwasm-dir $cwasmDir --count 5 | Set-Content (Join-Path $results "prepare-cache-$Label.json")
    if ($LASTEXITCODE -ne 0) { throw "prepare-cache failed (exit $LASTEXITCODE)" }

    & $exe bench --out $results --cwasm-dir $cwasmDir --reps $Reps | Tee-Object (Join-Path $results "timings-$Label.txt")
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

    # Confirm the private pinned binary hash did not change during the campaign.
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
        $campaignExit = [int]$LASTEXITCODE
    } else {
        $campaignExit = 1
    }
    [Console]::Error.WriteLine("E0.3 campaign failed ($campaignStatus, exit $campaignExit): $campaignReason")
} finally {
    if ($tookBeforeSnapshot) {
        try {
            & (Join-Path $here "conditions.ps1") | Set-Content (Join-Path $results "conditions-after-$Label.txt")
        } catch {
            $snapErr = "conditions-after snapshot failed: $($_.Exception.Message)"
            [Console]::Error.WriteLine($snapErr)
            if ($campaignStatus -eq "complete") {
                $campaignStatus = "incomplete"
                $campaignReason = $snapErr
                $campaignExit = 1
            }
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
