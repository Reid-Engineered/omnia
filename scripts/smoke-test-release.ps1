<#
.SYNOPSIS
Clean-install smoke test of an Omnia Windows release archive (docs/release-plan.md, ROADMAP.md
stage 5; sim-plan.md SD12 / SINV11). The Windows counterpart of scripts/smoke-test-release.sh.

.DESCRIPTION
Unpacks the .zip into a fresh temporary directory with every OMNIA_NGSPICE_* / NGSPICE_LIB
variable removed, and checks:

  1. SHA256SUMS.txt verifies and lists exactly the files in the archive; the ngspice bundle's own
     MANIFEST.sha256 verifies;
  2. LICENSE, NOTICE, THIRD_PARTY.md, the LGPLv2.1 s.6 replacement notice, the ngspice licence
     texts and the unmodified ngspice source tarball are present;
  3. `omnia version|help` and `omnia-app --version|--help` run and report the archive version;
  4. the archive's own copy of build-ngspice.ps1 -Audit passes on libngspice-0.dll and
     omnia-ngspice-worker.exe, and neither omnia.exe nor omnia-app.exe imports libngspice (SINV11);
  5. every example circuit opens with zero ERC diagnostics and simulates to its reference value on
     RIS-C and on the bundled ngspice (scripts/release_smoke.py), found with no environment
     variables;
  6. LGPLv2.1 s.6 replacement: with the bundled library moved away, OMNIA_NGSPICE_LIB pointing at
     a copy outside the archive still runs ngspice;
  7. `omnia-app --frames 5` opens an example and exits, unless OMNIA_HEADLESS_CI is set (hosted
     runners have no interactive desktop; reported as skipped).

Needs Python 3.8+ (`python` or `python3`) and MSYS2 binutils (objdump) under -MsysRoot.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/smoke-test-release.ps1 -Archive dist\omnia-0.1.0-windows-x86_64.zip -MsysRoot C:\msys64
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory = $true)]
    [string]$Archive,
    [string]$MsysRoot = "C:\msys64"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

foreach ($var in @("OMNIA_NGSPICE_LIB", "OMNIA_NGSPICE_WORKER", "NGSPICE_LIB")) {
    Remove-Item -Path "Env:$var" -ErrorAction SilentlyContinue
}

function Get-Sha256Hex([string]$Path) {
    return (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Test-Manifest([string]$Root, [string]$Manifest) {
    foreach ($line in (Get-Content $Manifest)) {
        if ($line -eq "") { continue }
        $parts = $line -split '  ', 2
        $file = Join-Path $Root ($parts[1] -replace '/', '\')
        if (-not (Test-Path -PathType Leaf $file)) { throw "$Manifest lists a missing file: $($parts[1])" }
        if ((Get-Sha256Hex $file) -ne $parts[0]) { throw "$Manifest checksum mismatch: $($parts[1])" }
    }
}

function Pass([string]$Message) {
    Write-Host "PASS  $Message"
}

function Get-PeImportNames([string]$Path) {
    $objdump = Join-Path $MsysRoot "ucrt64\bin\objdump.exe"
    if (-not (Test-Path $objdump)) { $objdump = Join-Path $MsysRoot "usr\bin\objdump.exe" }
    if (-not (Test-Path $objdump)) { throw "objdump.exe not found under $MsysRoot (install mingw-w64-ucrt-x86_64-binutils)" }
    $names = @()
    foreach ($line in (& $objdump -p $Path)) {
        if ($line -match 'DLL Name:\s*(\S+)') { $names += $Matches[1] }
    }
    if ($LASTEXITCODE -ne 0) { throw "objdump -p failed for $Path" }
    return $names
}

if (-not (Test-Path -PathType Leaf $Archive)) { throw "archive not found: $Archive" }
$Archive = (Resolve-Path $Archive).Path
$PackageName = [System.IO.Path]::GetFileNameWithoutExtension($Archive)
$Version = ($PackageName -replace '^omnia-', '') -replace '-.*$', ''

$Python = $null
foreach ($candidate in @("python3", "python")) {
    $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
    if ($cmd) {
        & $cmd.Source -c "import sys; sys.exit(0 if sys.version_info >= (3, 8) else 1)" 2>$null
        if ($LASTEXITCODE -eq 0) { $Python = $cmd.Source; break }
    }
}
if (-not $Python) { throw "Python 3.8+ (python3 or python) is required for the example simulation checks" }
$SmokePy = Join-Path $PSScriptRoot "release_smoke.py"

$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("omnia-release-smoke-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Work | Out-Null
try {
    Write-Host "==> Unpacking $(Split-Path -Leaf $Archive) into $Work"
    Expand-Archive -Path $Archive -DestinationPath $Work
    $Pkg = Join-Path $Work $PackageName
    if (-not (Test-Path -PathType Container $Pkg)) { throw "archive does not contain top-level directory $PackageName\" }
    Push-Location $Pkg
    try {
        # 1. Checksums.
        Test-Manifest $Pkg (Join-Path $Pkg "SHA256SUMS.txt")
        $Listed = @(Get-Content (Join-Path $Pkg "SHA256SUMS.txt") | Where-Object { $_ -ne "" } | ForEach-Object { ($_ -split '  ', 2)[1] })
        $Prefix = $Pkg.TrimEnd('\') + '\'
        $Present = @(Get-ChildItem -Path $Pkg -Recurse -File | Where-Object { $_.FullName -ne (Join-Path $Pkg "SHA256SUMS.txt") } | ForEach-Object { $_.FullName.Substring($Prefix.Length) -replace '\\', '/' })
        [System.Array]::Sort($Listed, [System.StringComparer]::Ordinal)
        [System.Array]::Sort($Present, [System.StringComparer]::Ordinal)
        if (($Listed -join "`n") -ne ($Present -join "`n")) {
            throw "SHA256SUMS.txt does not list exactly the files in the archive"
        }
        Test-Manifest (Join-Path $Pkg "ngspice") (Join-Path $Pkg "ngspice\MANIFEST.sha256")
        Pass "SHA256SUMS.txt ($($Listed.Count) files) and ngspice\MANIFEST.sha256 verify"

        # 2. Licence and source material.
        foreach ($f in @("LICENSE", "NOTICE", "BRAND.md", "THIRD_PARTY.md", "README.md", "QUICKSTART.md", "BUILD-INFO.txt",
                "ngspice\REPLACING-LIBNGSPICE.txt", "ngspice\AUDIT.txt", "ngspice\BUILD-INFO.txt",
                "ngspice\licenses\ngspice-COPYING.txt", "ngspice\licenses\ngspice-numparam-readme.txt",
                "ngspice\licenses\MinGW-RUNTIME-NOTICE.txt", "ngspice\source\build-ngspice.ps1")) {
            $p = Join-Path $Pkg $f
            if (-not ((Test-Path -PathType Leaf $p) -and ((Get-Item $p).Length -gt 0))) { throw "missing or empty: $f" }
        }
        if (@(Get-ChildItem -Path (Join-Path $Pkg "ngspice\source") -Filter "ngspice-*.tar.gz").Count -eq 0) {
            throw "missing the unmodified ngspice source tarball in ngspice\source\"
        }
        if ((Get-Content -Raw LICENSE) -notmatch "Apache License") { throw "LICENSE is not the Apache-2.0 text" }
        if ((Get-Content -Raw "ngspice\REPLACING-LIBNGSPICE.txt") -notmatch "LGPLv2\.1 section 6") { throw "REPLACING-LIBNGSPICE.txt lacks the LGPLv2.1 s.6 notice" }
        if ((Get-Content -Raw THIRD_PARTY.md) -notmatch "ngspice") { throw "THIRD_PARTY.md has no ngspice entry" }
        # Every MinGW runtime DLL beside the library has its own line in the notice, naming the
        # package and version it came from, and that package's licence files are in the archive.
        $MingwNotice = Get-Content (Join-Path $Pkg "ngspice\licenses\MinGW-RUNTIME-NOTICE.txt")
        foreach ($dll in (Get-ChildItem -Path (Join-Path $Pkg "ngspice") -Filter "*.dll" | Where-Object { $_.Name -notlike "libngspice*" })) {
            $line = @($MingwNotice | Where-Object { $_ -match "^\s+$([regex]::Escape($dll.Name)) : \S+ \S+ -> licenses/(mingw-runtime-[^/]+)/" }) | Select-Object -First 1
            if (-not $line) { throw "MinGW-RUNTIME-NOTICE.txt has no package/licence line for $($dll.Name)" }
            $null = $line -match "-> licenses/(mingw-runtime-[^/]+)/"
            $licDir = Join-Path $Pkg "ngspice\licenses\$($Matches[1])"
            if (@(Get-ChildItem -Path $licDir -Recurse -File -ErrorAction SilentlyContinue).Count -eq 0) {
                throw "no licence files for $($dll.Name) in ngspice\licenses\$($Matches[1])"
            }
        }
        if (-not (Test-Path -PathType Leaf "THIRD_PARTY-RUST.txt")) {
            Write-Host "WARN  THIRD_PARTY-RUST.txt is absent: Rust crate licence notices are an open release item (docs/release-plan.md)"
        }
        Pass "licence, notice and source material present"

        # 3. Version and help.
        $v = (& .\omnia.exe version | Out-String).Trim()
        if ($v -ne "omnia $Version") { throw "omnia version printed '$v', expected 'omnia $Version'" }
        if ((& .\omnia.exe help | Out-String) -notmatch "usage: omnia") { throw "omnia help did not print the usage" }
        $av = (& .\omnia-app.exe --version | Out-String).Trim()
        if ($av -ne "omnia-app $Version") { throw "omnia-app --version printed '$av', expected 'omnia-app $Version'" }
        if ((& .\omnia-app.exe --help | Out-String) -notmatch "usage: omnia-app") { throw "omnia-app --help did not print the usage" }
        Pass "omnia.exe and omnia-app.exe report version $Version"

        # 4. Import audit with the archive's own recipe script, plus SINV11 for the Omnia binaries.
        $PsHost = (Get-Process -Id $PID).Path
        & $PsHost -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Pkg "ngspice\source\build-ngspice.ps1") `
            -MsysRoot $MsysRoot -Audit (Join-Path $Pkg "ngspice\libngspice-0.dll") (Join-Path $Pkg "ngspice\omnia-ngspice-worker.exe")
        if ($LASTEXITCODE -ne 0) { throw "build-ngspice.ps1 -Audit failed on the packaged binaries (SD12/SINV11)" }
        Pass "build-ngspice.ps1 -Audit passes on libngspice-0.dll and omnia-ngspice-worker.exe"
        foreach ($bin in @("omnia.exe", "omnia-app.exe")) {
            $imports = @(Get-PeImportNames (Join-Path $Pkg $bin))
            if (@($imports | Where-Object { $_ -match 'ngspice' }).Count -gt 0) {
                throw "$bin imports libngspice directly (SINV11: only omnia-ngspice-worker loads it, at run time)"
            }
            Write-Host "      $bin imports: $($imports -join ' ')"
        }
        Pass "omnia.exe and omnia-app.exe do not import libngspice (SINV11)"

        # 5. Example circuits on both engines, discovered with no environment variables.
        & $Python -I $SmokePy --omnia (Join-Path $Pkg "omnia.exe") --examples (Join-Path $Pkg "examples") --engines "risc,ngspice"
        if ($LASTEXITCODE -ne 0) { throw "example circuit checks failed (scripts/release_smoke.py)" }
        Pass "example circuits validated on RIS-C and the bundled ngspice"

        # 6. LGPLv2.1 s.6: a library outside the archive, named by OMNIA_NGSPICE_LIB, replaces the
        #    bundled one. Its runtime DLLs go with it, as REPLACING-LIBNGSPICE.txt says, and every
        #    bundled DLL is moved away first so the run cannot fall back to the copies beside the
        #    worker (the worker loads the library with LOAD_WITH_ALTERED_SEARCH_PATH).
        $Replacement = Join-Path $Work "replacement"
        $Moved = Join-Path $Work "moved-bundle-dlls"
        New-Item -ItemType Directory -Force -Path $Replacement, $Moved | Out-Null
        $BundledDlls = @(Get-ChildItem -Path (Join-Path $Pkg "ngspice") -Filter "*.dll")
        foreach ($dll in $BundledDlls) {
            Copy-Item $dll.FullName (Join-Path $Replacement $dll.Name)
            Move-Item $dll.FullName (Join-Path $Moved $dll.Name)
        }
        try {
            $env:OMNIA_NGSPICE_LIB = Join-Path $Replacement "libngspice-0.dll"
            & $Python -I $SmokePy --omnia (Join-Path $Pkg "omnia.exe") --examples (Join-Path $Pkg "examples") --engines "ngspice"
            if ($LASTEXITCODE -ne 0) { throw "ngspice did not run with OMNIA_NGSPICE_LIB pointing at a replacement library" }
        } finally {
            Remove-Item -Path Env:OMNIA_NGSPICE_LIB -ErrorAction SilentlyContinue
            foreach ($dll in $BundledDlls) {
                Move-Item (Join-Path $Moved $dll.Name) $dll.FullName
            }
        }
        Pass "OMNIA_NGSPICE_LIB replacement library and its runtime DLLs used with every bundled DLL removed (LGPLv2.1 s.6)"

        # 7. Desktop application launch (bounded by --frames).
        if ($env:OMNIA_HEADLESS_CI) {
            Write-Host "SKIP  omnia-app --frames 5: OMNIA_HEADLESS_CI is set (no interactive desktop); --version/--help and the import audit ran instead"
        } else {
            $proc = Start-Process -FilePath (Join-Path $Pkg "omnia-app.exe") -ArgumentList @("--frames", "5", "examples\wien-bridge-oscillator.omnia") -Wait -PassThru -NoNewWindow
            if ($proc.ExitCode -ne 0) { throw "omnia-app --frames 5 exited with $($proc.ExitCode)" }
            Pass "omnia-app --frames 5 opened examples\wien-bridge-oscillator.omnia and exited"
        }
    } finally {
        Pop-Location
    }
    Write-Host "release smoke test passed: $(Split-Path -Leaf $Archive)"
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $Work
}
