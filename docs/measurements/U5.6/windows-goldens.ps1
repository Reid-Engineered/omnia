<#
.SYNOPSIS
    Run or recapture all UB8 / RC3 desktop golden and scale-factor suites on Windows.

.DESCRIPTION
    Linux GPUI has no render_to_image (AGENTS.md), and hosted Windows CI runs with
    OMNIA_HEADLESS_CI=1. Run this script on the Windows development machine to verify
    (default) or recapture (-Update) the golden PNG baselines and desktop render parity
    suites for U5.6 (UB8) and RC3.

    Windows numbers and captures certify visual/scale rendering on DirectX/DirectWrite;
    they never certify Orion performance budgets (AGENTS.md Hard Rule 3).

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File docs/measurements/U5.6/windows-goldens.ps1
    powershell -NoProfile -ExecutionPolicy Bypass -File docs/measurements/U5.6/windows-goldens.ps1 -Update
#>
param(
    [switch]$Update
)

$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
Push-Location $RepoRoot

try {
    Remove-Item Env:OMNIA_HEADLESS_CI -ErrorAction SilentlyContinue
    Remove-Item Env:OMNIA_GOLDEN_UPDATE -ErrorAction SilentlyContinue

    $Stamp = Get-Date -Format 'yyyy-MM-dd-HHmmss'
    $OutDir = Join-Path $PSScriptRoot "windows-$Stamp"
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

    $MetaFile = Join-Path $OutDir 'machine.txt'
    $GitHead = (git rev-parse HEAD)
    $RustcVer = (rustc --version)
    $OsInfo = Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber
    $CpuInfo = Get-CimInstance Win32_Processor | Select-Object -First 1 Name
    $GpuInfo = Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion
    @(
        "timestamp_utc=$((Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))"
        "git_head=$GitHead"
        "rustc=$RustcVer"
        "mode=$(if ($Update) { 'update+verify' } else { 'verify' })"
        "os=$($OsInfo.Caption) ($($OsInfo.Version), build $($OsInfo.BuildNumber))"
        "cpu=$($CpuInfo.Name)"
        "gpus:"
        ($GpuInfo | ForEach-Object { "  - $($_.Name) (driver $($_.DriverVersion))" })
    ) | Set-Content -Path $MetaFile -Encoding UTF8

    # Suites that compare against committed PNG baselines.
    $BaselineSuites = @(
        @{ Package = 'omnia-golden'; Test = 'sheet'; Label = 'canvas sheet goldens (T3.2)' },
        @{ Package = 'omnia-golden'; Test = 'overlay'; Label = 'canvas overlay goldens (T4-T6)' },
        @{ Package = 'omnia-app'; Test = 'golden_shell'; Label = 'workspace shell goldens (U1.9 / UH2)' },
        @{ Package = 'omnia-app'; Test = 'home_firstboot_golden'; Label = 'Home, First boot & dialog goldens (U3.7 / UH3)' },
        @{ Package = 'omnia-app'; Test = 'small_sizes_golden'; Label = '960x600 small-size goldens (U4.3)' },
        @{ Package = 'omnia-app'; Test = 'agent_approval_golden'; Label = 'agent approval goldens (A4.2 / UK4)' },
        @{ Package = 'omnia-app'; Test = 'sim_workspace_golden'; Label = 'simulation workspace goldens (S3.6 / RC3)' },
        @{ Package = 'omnia-app'; Test = 'instruments_golden'; Label = 'instrument frame goldens (S3.6 / RC3)' },
        @{ Package = 'omnia-app'; Test = 'scope_golden'; Label = 'oscilloscope goldens (S3.6 / RC3)' }
    )

    # In-memory desktop render / live parity suites (no committed PNG baselines).
    $ParitySuites = @(
        @{ Package = 'omnia-app'; Test = 'scale'; Label = 'UB8 / UTC-scale live scale-factor parity (U4.4)' },
        @{ Package = 'omnia-app'; Test = 'theme_golden'; Label = 'UTC-theme live theme-switch parity (U3.2)' },
        @{ Package = 'omnia-app'; Test = 'home_preview_golden'; Label = 'Home card preview rendering (U4.6)' },
        @{ Package = 'omnia-app'; Test = 'fonts'; Label = 'bundled font rendering (T0.2 / UK7)' },
        @{ Package = 'omnia-app'; Test = 'icons'; Label = 'vendored SVG icon rendering (U1.2 / UD17)' }
    )

    $SummaryLines = [System.Collections.Generic.List[string]]::new()
    $SummaryLines.Add("U5.6 / UB8 Windows Golden Verification ($Stamp)")
    $SummaryLines.Add("Commit: $GitHead")
    $SummaryLines.Add("")
    $Failures = 0

    function Invoke-Suite {
        param(
            [hashtable]$Suite,
            [bool]$DoUpdate
        )
        $Phase = if ($DoUpdate) { 'update' } else { 'verify' }
        $LogPath = Join-Path $OutDir "$($Suite.Package)-$($Suite.Test)-$Phase.txt"
        Write-Host "==> [$Phase] $($Suite.Package) :: $($Suite.Test) ($($Suite.Label))"
        if ($DoUpdate) {
            $env:OMNIA_GOLDEN_UPDATE = '1'
        } else {
            Remove-Item Env:OMNIA_GOLDEN_UPDATE -ErrorAction SilentlyContinue
        }
        $PrevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & cargo test --locked -p $Suite.Package --test $Suite.Test 2>&1 | Tee-Object -FilePath $LogPath
        $ExitCode = $LASTEXITCODE
        $ErrorActionPreference = $PrevEap
        Remove-Item Env:OMNIA_GOLDEN_UPDATE -ErrorAction SilentlyContinue
        if ($ExitCode -eq 0) {
            $SummaryLines.Add("PASS  [$Phase] $($Suite.Package)/$($Suite.Test) — $($Suite.Label)")
        } else {
            $SummaryLines.Add("FAIL  [$Phase] $($Suite.Package)/$($Suite.Test) (exit $ExitCode) — $($Suite.Label)")
            $script:Failures += 1
        }
    }

    if ($Update) {
        foreach ($Suite in $BaselineSuites) {
            Invoke-Suite -Suite $Suite -DoUpdate $true
        }
    }

    foreach ($Suite in $BaselineSuites) {
        Invoke-Suite -Suite $Suite -DoUpdate $false
    }
    foreach ($Suite in $ParitySuites) {
        Invoke-Suite -Suite $Suite -DoUpdate $false
    }

    $SummaryLines.Add("")
    $SummaryLines.Add("Overall: $(if ($Failures -eq 0) { 'PASS' } else { "FAIL ($Failures suite(s) failed)" })")
    $SummaryPath = Join-Path $OutDir 'summary.txt'
    $SummaryLines | Set-Content -Path $SummaryPath -Encoding UTF8
    Write-Host ""
    $SummaryLines | ForEach-Object { Write-Host $_ }
    Write-Host "Logs written to: $OutDir"

    if ($Failures -ne 0) {
        exit 1
    }
}
finally {
    Remove-Item Env:OMNIA_GOLDEN_UPDATE -ErrorAction SilentlyContinue
    Pop-Location
}
