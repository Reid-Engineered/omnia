# A1.10: Milestone A1 agent gate benchmarks (AB1, AB2) on a Windows development machine.
# Non-reference diagnostic campaign: certifies nothing (AGENTS.md hard rule 3).
# Follows canvas-plan.md section 2.1 schedule: 10 interleaved rotating passes over the frozen
# case list (inspect_summary_10k, preview_move_100_10k), condition snapshots before and after
# each invocation, planned order written before timing, partial evidence retained on abort.
# Usage: pwsh -File docs/measurements/A1.10/run.ps1 -OutputDirectory docs/measurements/A1.10/windows
param([string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
if (-not $OutputDirectory) { throw 'Specify a fresh output directory (e.g. docs/measurements/A1.10/windows).' }
if (Test-Path -LiteralPath $OutputDirectory) { throw "Output directory already exists: $OutputDirectory" }

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$complete = $false
$statusPath = $null

Push-Location $repoRoot
try {
    if (-not $env:CARGO_TARGET_DIR) {
        $env:CARGO_TARGET_DIR = 'C:\Users\<user>\omnia\target'
    }

    $buildOutput = & cargo bench -p omnia-bench --bench agent --no-run --locked --message-format=json
    if ($LASTEXITCODE -ne 0) { throw 'Build failed before timing.' }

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
        throw "Expected 1 agent executable, found $($executables.Count)"
    }
    $binary = $executables[0]

    New-Item -ItemType Directory -Path $OutputDirectory | Out-Null
    $rawDir = Join-Path $OutputDirectory 'raw'
    $critDir = Join-Path $OutputDirectory 'criterion'
    $statusPath = Join-Path $OutputDirectory 'status.txt'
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
    $headBefore = (& git rev-parse HEAD).Trim()
    $machineInfo = [ordered]@{
        utc = (Get-Date).ToUniversalTime().ToString('o')
        rustc = (& rustc -Vv | Out-String).Trim()
        cargo = (& cargo -V | Out-String).Trim()
        binary = $binary
        binary_sha256 = $binHashBefore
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
        $stdoutPath = Join-Path $rawDir "$tag.stdout.txt"
        $stderrPath = Join-Path $rawDir "$tag.stderr.txt"
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & $binary --bench --exact $name --noplot > $stdoutPath 2> $stderrPath
        $code = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        Save-Conditions (Join-Path $rawDir "$tag.after.json")
        if ($code -ne 0) {
            throw "Invocation failed ($code): $tag"
        }
    }

    Remove-Item Env:OMNIA_AGENT_CASE -ErrorAction SilentlyContinue
    Remove-Item Env:OMNIA_AGENT_CSV -ErrorAction SilentlyContinue
    Remove-Item Env:CRITERION_HOME -ErrorAction SilentlyContinue

    $binHashAfter = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
    $headAfter = (& git rev-parse HEAD).Trim()
    [ordered]@{
        utc = (Get-Date).ToUniversalTime().ToString('o')
        binary_sha256 = $binHashAfter
        git_head = $headAfter
        git_status = @(& git status --short -- . ':!docs/measurements/A1.10/windows*')
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $rawDir 'preserved.json')
    if ($binHashBefore -ne $binHashAfter) { throw 'Binary SHA-256 changed during campaign.' }
    if ($headBefore -ne $headAfter) { throw 'Git HEAD changed during campaign.' }

    $archivePath = Join-Path $OutputDirectory 'raw.tar.gz'
    & tar -czf $archivePath -C $OutputDirectory raw
    if ($LASTEXITCODE -ne 0) { throw 'tar archive failed.' }

    $summaryPath = Join-Path $OutputDirectory 'summary.txt'
    & python (Join-Path $PSScriptRoot 'summarize.py') $archivePath | Set-Content -LiteralPath $summaryPath
    if ($LASTEXITCODE -ne 0) { throw 'summarize.py failed.' }

    'complete (non-reference Windows diagnostic; certifies nothing)' | Set-Content -LiteralPath $statusPath
    $complete = $true
    Remove-Item -Recurse -Force $rawDir, $critDir
    Get-Content -LiteralPath $summaryPath
}
finally {
    Remove-Item Env:OMNIA_AGENT_CASE -ErrorAction SilentlyContinue
    Remove-Item Env:OMNIA_AGENT_CSV -ErrorAction SilentlyContinue
    Remove-Item Env:CRITERION_HOME -ErrorAction SilentlyContinue
    if (-not $complete -and $statusPath -and (Test-Path -LiteralPath $statusPath)) {
        'INCOMPLETE' | Set-Content -LiteralPath $statusPath
        Write-Warning "Campaign incomplete; partial evidence retained in $OutputDirectory"
    }
    Pop-Location
}
