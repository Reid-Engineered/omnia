# A1.10: Milestone A1 agent gate benchmarks (AB1, AB2) on a Windows development machine.
# Non-reference diagnostic campaign: certifies nothing (AGENTS.md hard rule 3).
# Follows canvas-plan.md section 2.1 schedule: 10 interleaved rotating passes over the frozen
# case list (inspect_summary_10k, preview_move_100_10k) using the uninstrumented latency binary
# (standard allocator), followed by a separate `agent-mem-probe` binary run for allocator-tracked
# peak extra heap bytes against the identical workload.
# Usage: pwsh -File docs/measurements/A1.10/run.ps1 -OutputDirectory docs/measurements/A1.10/windows
param([string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
if (-not $OutputDirectory) { throw 'Specify a fresh output directory (e.g. docs/measurements/A1.10/windows).' }

# Resolve relative paths against the caller's working directory before switching to repo root.
$resolvedOutput = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
if (Test-Path -LiteralPath $resolvedOutput) { throw "Output directory already exists: $resolvedOutput" }

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$complete = $false
$statusPath = $null

$savedEnv = @{
    OMNIA_AGENT_CASE    = $env:OMNIA_AGENT_CASE
    OMNIA_AGENT_CSV     = $env:OMNIA_AGENT_CSV
    OMNIA_AGENT_MEM_CSV = $env:OMNIA_AGENT_MEM_CSV
    CRITERION_HOME      = $env:CRITERION_HOME
}

function Restore-EnvVar([string]$Name, $Value) {
    if ($null -eq $Value) {
        Remove-Item "Env:$Name" -ErrorAction SilentlyContinue
    } else {
        Set-Item "Env:$Name" -Value $Value
    }
}

function Build-BenchBinary([string[]]$ExtraArgs, [string]$Label) {
    $args = @('bench', '-p', 'omnia-bench', '--bench', 'agent', '--no-run', '--locked', '--message-format=json') + $ExtraArgs
    $buildOutput = & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "Build failed before timing ($Label)." }
    $executables = @()
    foreach ($line in $buildOutput) {
        if ($line -and $line.StartsWith('{')) {
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq 'compiler-artifact' -and $msg.target.name -eq 'agent' -and $msg.executable) {
                $executables += $msg.executable
            }
        }
    }
    if ($executables.Count -ne 1) {
        throw "Expected 1 agent executable ($Label), found $($executables.Count)"
    }
    return $executables[0]
}

Push-Location $repoRoot
try {
    # Build both frozen binaries from this checkout before creating any output directory.
    $binary = Build-BenchBinary @() 'uninstrumented latency'
    $memBinary = Build-BenchBinary @('--features', 'agent-mem-probe') 'agent-mem-probe'

    New-Item -ItemType Directory -Path $resolvedOutput | Out-Null
    $rawDir = Join-Path $resolvedOutput 'raw'
    $critDir = Join-Path $resolvedOutput 'criterion'
    $statusPath = Join-Path $resolvedOutput 'status.txt'
    New-Item -ItemType Directory -Path $rawDir | Out-Null
    New-Item -ItemType Directory -Path $critDir | Out-Null
    'INCOMPLETE' | Set-Content -LiteralPath $statusPath

    function Save-Conditions([string]$Path) {
        $battery = Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue
        $video = @(Get-CimInstance Win32_VideoController)
        $conditions = [ordered]@{
            utc = (Get-Date).ToUniversalTime().ToString('o')
            cpu = (Get-CimInstance Win32_Processor).Name
            ram_bytes = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory
            gpu = @($video | ForEach-Object { $_.Name })
            os = (Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber)
            panel = @($video | Select-Object Name, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate)
            dpi = (Get-ItemProperty 'HKCU:/Control Panel/Desktop/WindowMetrics').AppliedDPI
            battery_status = if ($battery) { $battery.BatteryStatus } else { $null }
            power_online = if ($battery) { $battery.BatteryStatus -ne 1 } else { $null }
            power_scheme = (powercfg /getactivescheme | Out-String).Trim()
            free_bytes = (Get-PSDrive C).Free
            governor = 'not applicable on Windows'
            processes = @(Get-Process | Sort-Object CPU -Descending | Select-Object -First 25 Name, Id, @{Name='CpuSec';Expression={if ($null -ne $_.CPU) { [math]::Round($_.CPU, 2) } else { 0 }}})
        }
        $conditions | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $Path
    }

    $binHashBefore = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
    $memBinHashBefore = (Get-FileHash -LiteralPath $memBinary -Algorithm SHA256).Hash
    $headBefore = (& git rev-parse HEAD).Trim()
    $machineInfo = [ordered]@{
        utc = (Get-Date).ToUniversalTime().ToString('o')
        rustc = (& rustc -Vv | Out-String).Trim()
        cargo = (& cargo -V | Out-String).Trim()
        latency_binary = if ($env:USERPROFILE) { $binary -replace ('(?i)^' + [regex]::Escape($env:USERPROFILE)), '<home>' } else { $binary }
        latency_binary_sha256 = $binHashBefore
        mem_probe_binary = if ($env:USERPROFILE) { $memBinary -replace ('(?i)^' + [regex]::Escape($env:USERPROFILE)), '<home>' } else { $memBinary }
        mem_probe_binary_sha256 = $memBinHashBefore
        git_head = $headBefore
        git_status = @(& git status --short -- . ':!docs/measurements/A1.10/windows*')
        source_hashes = @(
            Get-FileHash -Algorithm SHA256 `
                'crates/omnia-bench/Cargo.toml',
                'crates/omnia-bench/src/generate.rs',
                'crates/omnia-bench/benches/agent.rs',
                'docs/measurements/A1.10/run.ps1',
                'docs/measurements/A1.10/run.sh',
                'docs/measurements/A1.10/summarize.py' |
                Select-Object Path, Hash
        )
    }
    $machineInfo | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $rawDir 'machine.json')

    # Frozen case list; mirrors CASES in crates/omnia-bench/benches/agent.rs.
    $cases = @('inspect_summary_10k', 'preview_move_100_10k')
    $plannedOrder = @()
    for ($pass = 1; $pass -le 10; $pass++) {
        for ($offset = 0; $offset -lt $cases.Count; $offset++) {
            $name = $cases[($pass - 1 + $offset) % $cases.Count]
            $plannedOrder += ('{0:D2}-{1}' -f $pass, $name)
        }
    }
    $plannedOrder | Set-Content -LiteralPath (Join-Path $rawDir 'planned-order.txt')

    $orderPath = Join-Path $rawDir 'order.txt'
    $env:CRITERION_HOME = $critDir

    foreach ($tag in $plannedOrder) {
        $name = $tag.Substring(3)
        Save-Conditions (Join-Path $rawDir "$tag.before.json")
        "$(Get-Date -Format o) $tag" | Add-Content -LiteralPath $orderPath
        $env:OMNIA_AGENT_CASE = $name
        $env:OMNIA_AGENT_CSV = Join-Path $rawDir "$tag.csv"
        Remove-Item Env:OMNIA_AGENT_MEM_CSV -ErrorAction SilentlyContinue
        $stdoutPath = Join-Path $rawDir "$tag.stdout.txt"
        $stderrPath = Join-Path $rawDir "$tag.stderr.txt"
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & $binary --bench --exact $name --noplot > $stdoutPath 2> $stderrPath
        $code = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        Save-Conditions (Join-Path $rawDir "$tag.after.json")
        if ($code -ne 0) {
            throw "Latency invocation failed ($code): $tag"
        }
    }

    # Separate post-timing allocator-tracked peak heap probe on the exact same frozen cases.
    Remove-Item Env:OMNIA_AGENT_CSV -ErrorAction SilentlyContinue
    foreach ($name in $cases) {
        $env:OMNIA_AGENT_CASE = $name
        $env:OMNIA_AGENT_MEM_CSV = Join-Path $rawDir "memory-$name.csv"
        $stdoutPath = Join-Path $rawDir "memory-$name.stdout.txt"
        $stderrPath = Join-Path $rawDir "memory-$name.stderr.txt"
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & $memBinary --test > $stdoutPath 2> $stderrPath
        $code = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        if ($code -ne 0) {
            throw "Memory probe failed ($code): $name"
        }
    }

    $binHashAfter = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
    $memBinHashAfter = (Get-FileHash -LiteralPath $memBinary -Algorithm SHA256).Hash
    $headAfter = (& git rev-parse HEAD).Trim()
    [ordered]@{
        utc = (Get-Date).ToUniversalTime().ToString('o')
        latency_binary_sha256 = $binHashAfter
        mem_probe_binary_sha256 = $memBinHashAfter
        git_head = $headAfter
        git_status = @(& git status --short -- . ':!docs/measurements/A1.10/windows*')
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $rawDir 'preserved.json')
    if ($binHashBefore -ne $binHashAfter) { throw 'Latency binary SHA-256 changed during campaign.' }
    if ($memBinHashBefore -ne $memBinHashAfter) { throw 'Memory-probe binary SHA-256 changed during campaign.' }
    if ($headBefore -ne $headAfter) { throw 'Git HEAD changed during campaign.' }

    $archivePath = Join-Path $resolvedOutput 'raw.tar.gz'
    & python -c '
import gzip, os, sys, tarfile
out, base = sys.argv[1], sys.argv[2]
def _zero(ti):
    ti.uid = ti.gid = 0
    ti.uname = ti.gname = ""
    ti.mtime = 0
    return ti
with open(out, "wb") as raw_out, gzip.GzipFile(filename="", mode="wb", fileobj=raw_out, mtime=0) as gz_out:
    with tarfile.open(fileobj=gz_out, mode="w") as tf:
        full = os.path.join(base, "raw")
        for root, dirs, files in sorted(os.walk(full)):
            dirs.sort()
            files.sort()
            tf.add(root, arcname=os.path.relpath(root, base).replace(os.sep, "/"), recursive=False, filter=_zero)
            for name in files:
                p = os.path.join(root, name)
                tf.add(p, arcname=os.path.relpath(p, base).replace(os.sep, "/"), recursive=False, filter=_zero)
' $archivePath $resolvedOutput
    if ($LASTEXITCODE -ne 0) { throw 'tar archive failed.' }

    $summaryPath = Join-Path $resolvedOutput 'summary.txt'
    & python (Join-Path $PSScriptRoot 'summarize.py') $archivePath | Set-Content -LiteralPath $summaryPath
    if ($LASTEXITCODE -ne 0) { throw 'summarize.py failed.' }

    'complete (non-reference Windows diagnostic; certifies nothing)' | Set-Content -LiteralPath $statusPath
    $complete = $true
    Remove-Item -Recurse -Force $rawDir, $critDir
    Get-Content -LiteralPath $summaryPath
}
finally {
    foreach ($entry in $savedEnv.GetEnumerator()) {
        Restore-EnvVar $entry.Key $entry.Value
    }
    if (-not $complete -and $statusPath -and (Test-Path -LiteralPath $statusPath)) {
        'INCOMPLETE' | Set-Content -LiteralPath $statusPath
        Write-Warning "Campaign incomplete; partial evidence retained in $resolvedOutput"
    }
    Pop-Location
}
