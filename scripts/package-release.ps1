<#
.SYNOPSIS
Assembles an Omnia release archive (.zip) for Windows from this checkout (docs/release-plan.md,
ROADMAP.md stage 5; sim-plan.md SD12 / SINV11; sim-roadmap.md S4.2).

.DESCRIPTION
Builds omnia-app.exe, omnia.exe and omnia-ngspice-worker.exe (cargo build --release --locked)
unless -NoBuild is given, builds the audited SD12 ngspice bundle with
scripts/build-ngspice.ps1 -BundleDir unless -NgspiceBundle names one, and writes
<OutDir>\omnia-<version>-windows-<arch>\ plus <OutDir>\omnia-<version>-windows-<arch>.zip and its
.sha256. The layout matches scripts/package-release.sh:

  omnia-app.exe, omnia.exe   the desktop application and the command-line tool
  ngspice\                   the unmodified, audited SD12 bundle (omnia-ngspice-worker.exe, the
                             replaceable libngspice-0.dll and its exempt MinGW runtime DLLs,
                             AUDIT.txt, MANIFEST.sha256, REPLACING-LIBNGSPICE.txt, licenses\, source\)
  examples\                  curated example circuits (examples/circuits/)
  README.md, QUICKSTART.md, LICENSE, NOTICE, BRAND.md, THIRD_PARTY.md, BUILD-INFO.txt
  SHA256SUMS.txt             SHA-256 of every other file in the archive

omnia-sim-ngspice finds ngspice\omnia-ngspice-worker.exe beside the executables and the library
beside the worker, so the unpacked archive runs both engines with no environment variables;
OMNIA_NGSPICE_WORKER / OMNIA_NGSPICE_LIB still override them.

-RustNotices <file> ships a pre-generated licence notices file for the Rust crates compiled into
the binaries as THIRD_PARTY-RUST.txt; when omitted, generated from Cargo.lock via
scripts/generate-rust-notices.py. -RequireRustNotices fails if notices cannot be included.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-release.ps1 -OutDir dist -MsysRoot C:\msys64 -SmokeTest
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$OutDir = "",
    [switch]$NoBuild,
    [string]$NgspiceBundle = "",
    [string]$NgspiceOutDir = "",
    [string]$NgspiceWorkDir = "",
    [string]$MsysRoot = "C:\msys64",
    [string]$RustNotices = "",
    [switch]$RequireRustNotices,
    [switch]$RequireMsi,
    [switch]$SkipMsi,
    [switch]$SmokeTest
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Get-Sha256Hex([string]$Path) {
    return (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Write-Utf8Lf([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, ($Text -replace "`r`n", "`n"), [System.Text.UTF8Encoding]::new($false))
}

# Verifies "<hash>  <relative/path>" lines of $Manifest against the files under $Root.
function Test-Manifest([string]$Root, [string]$Manifest) {
    foreach ($line in (Get-Content $Manifest)) {
        if ($line -eq "") { continue }
        $parts = $line -split '  ', 2
        $file = Join-Path $Root ($parts[1] -replace '/', '\')
        if (-not (Test-Path -PathType Leaf $file)) {
            throw "$Manifest lists a missing file: $($parts[1])"
        }
        if ((Get-Sha256Hex $file) -ne $parts[0]) {
            throw "$Manifest checksum mismatch: $($parts[1])"
        }
    }
}

if ($OutDir -eq "") {
    $OutDir = Join-Path $RepoRoot "target\release-package"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDirAbs = (Resolve-Path $OutDir).Path

$GenNoticesScript = Join-Path $PSScriptRoot "generate-rust-notices.py"
if ($RustNotices -eq "" -and (Test-Path -PathType Leaf $GenNoticesScript)) {
    $Python = $null
    foreach ($candidate in @("python3", "python")) {
        $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
        if ($cmd) {
            $savedPreference = $ErrorActionPreference
            $ErrorActionPreference = "SilentlyContinue"
            try {
                & $cmd.Source -c "import sys; sys.exit(0 if sys.version_info >= (3, 8) else 1)" 2>$null
            } finally {
                $ErrorActionPreference = $savedPreference
            }
            if ($LASTEXITCODE -eq 0) { $Python = $cmd.Source; break }
        }
    }
    if (-not $Python) {
        throw "Python 3.8+ (python3 or python) is required to generate THIRD_PARTY-RUST.txt (or pass -RustNotices <file>)"
    }
    $GeneratedNotices = Join-Path $OutDirAbs "THIRD_PARTY-RUST.txt"
    Write-Host "==> Generating THIRD_PARTY-RUST.txt from Cargo.lock"
    & $Python $GenNoticesScript --out $GeneratedNotices
    if ($LASTEXITCODE -ne 0) { throw "generate-rust-notices.py failed (exit code $LASTEXITCODE)" }
    $RustNotices = $GeneratedNotices
}

if ($RequireRustNotices -and $RustNotices -eq "") {
    throw "-RequireRustNotices is set but no -RustNotices file was given or generated"
}
if ($RustNotices -ne "" -and -not ((Test-Path -PathType Leaf $RustNotices) -and ((Get-Item $RustNotices).Length -gt 0))) {
    throw "-RustNotices file is missing or empty: $RustNotices"
}

$Arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    "AMD64" { "x86_64" }
    "ARM64" { "aarch64" }
    default { throw "Unsupported architecture: $($env:PROCESSOR_ARCHITECTURE)" }
}

# Workspace version from [workspace.package] in Cargo.toml (every Omnia crate inherits it).
$Version = ""
$InPackage = $false
foreach ($line in (Get-Content (Join-Path $RepoRoot "Cargo.toml"))) {
    if ($line -match '^\[workspace\.package\]') { $InPackage = $true; continue }
    if ($line -match '^\[') { $InPackage = $false }
    if ($InPackage -and $line -match '^version\s*=\s*"([^"]+)"') { $Version = $Matches[1]; break }
}
if ($Version -eq "") {
    throw "could not read [workspace.package] version from Cargo.toml"
}
$PackageName = "omnia-$Version-windows-$Arch"

$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RepoRoot "target" }
if (-not [System.IO.Path]::IsPathRooted($TargetDir)) {
    $TargetDir = Join-Path $RepoRoot $TargetDir
}
$BinDir = Join-Path $TargetDir "release"

# Commit time fixes every archive timestamp, so the archive does not depend on when it was built.
$SourceEpoch = $null
try {
    $SourceEpoch = (& git -C $RepoRoot log -1 --format=%ct 2>$null)
    if ($LASTEXITCODE -ne 0) { $SourceEpoch = $null }
} catch {
    $SourceEpoch = $null
}
if ($SourceEpoch) {
    $Commit = (& git -C $RepoRoot rev-parse HEAD).Trim()
    $Dirty = (& git -C $RepoRoot status --porcelain --untracked-files=no)
    if ($Dirty) { $Commit = "$Commit (working tree has uncommitted changes)" }
} else {
    $SourceEpoch = "1735689600"
    $Commit = "unknown (not a git checkout)"
}
$SourceTime = [DateTimeOffset]::FromUnixTimeSeconds([int64]$SourceEpoch.Trim()).UtcDateTime

if (-not $NoBuild) {
    Write-Host "==> Building release binaries (cargo build --release --locked)"
    Push-Location $RepoRoot
    try {
        & cargo build --release --locked -p omnia-app -p omnia-cli -p omnia-ngspice-worker
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit code $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}
foreach ($bin in @("omnia-app.exe", "omnia.exe", "omnia-ngspice-worker.exe")) {
    if (-not (Test-Path -PathType Leaf (Join-Path $BinDir $bin))) {
        throw "$(Join-Path $BinDir $bin) not found (build it, or drop -NoBuild)"
    }
}

if ($NgspiceBundle -eq "") {
    Write-Host "==> Building the SD12 ngspice bundle (scripts/build-ngspice.ps1 -BundleDir)"
    $BundleRoot = Join-Path $OutDirAbs "ngspice-bundle"
    # A fresh directory every run, so a bundle left by an earlier run (another ngspice version or
    # an older worker) can never be picked up instead of the one built now.
    if (Test-Path $BundleRoot) { Remove-Item -Recurse -Force $BundleRoot }
    if ($NgspiceOutDir -eq "") { $NgspiceOutDir = Join-Path $OutDirAbs "ngspice-artifact" }
    $BuildArgs = @{
        OutDir    = $NgspiceOutDir
        MsysRoot  = $MsysRoot
        BundleDir = $BundleRoot
        WorkerExe = (Join-Path $BinDir "omnia-ngspice-worker.exe")
    }
    if ($NgspiceWorkDir -ne "") { $BuildArgs.WorkDir = $NgspiceWorkDir }
    & (Join-Path $PSScriptRoot "build-ngspice.ps1") @BuildArgs
    $Found = @(Get-ChildItem -Path $BundleRoot -Directory -Filter "omnia-ngspice-*-windows-$Arch")
    if ($Found.Count -ne 1) { throw "expected exactly one bundle under $BundleRoot, found $($Found.Count)" }
    $NgspiceBundle = $Found[0].FullName
}
if (-not (Test-Path -PathType Container $NgspiceBundle)) {
    throw "ngspice bundle directory not found: $NgspiceBundle"
}
$NgspiceBundle = (Resolve-Path $NgspiceBundle).Path
foreach ($f in @("MANIFEST.sha256", "AUDIT.txt", "REPLACING-LIBNGSPICE.txt", "BUILD-INFO.txt", "omnia-ngspice-worker.exe", "libngspice-0.dll")) {
    if (-not (Test-Path -PathType Leaf (Join-Path $NgspiceBundle $f))) {
        throw "ngspice bundle is missing ${f}: $NgspiceBundle"
    }
}
Write-Host "==> Verifying the ngspice bundle manifest"
Test-Manifest $NgspiceBundle (Join-Path $NgspiceBundle "MANIFEST.sha256")
# Built or reused, the bundle must carry the licence texts of every MinGW runtime DLL it ships.
& (Join-Path $PSScriptRoot "check-mingw-licences.ps1") -NgspiceDir $NgspiceBundle
$AuditText = Get-Content -Raw (Join-Path $NgspiceBundle "AUDIT.txt")
if ($AuditText -notmatch '(?m)^PASS: libngspice') { throw "ngspice bundle AUDIT.txt has no PASS line for libngspice" }
if ($AuditText -notmatch '(?m)^PASS: omnia-ngspice-worker') { throw "ngspice bundle AUDIT.txt has no PASS line for omnia-ngspice-worker" }

$Stage = Join-Path $OutDirAbs $PackageName
Write-Host "==> Assembling $Stage"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path (Join-Path $Stage "examples") | Out-Null
Copy-Item (Join-Path $BinDir "omnia-app.exe") (Join-Path $Stage "omnia-app.exe")
Copy-Item (Join-Path $BinDir "omnia.exe") (Join-Path $Stage "omnia.exe")
Copy-Item -Recurse $NgspiceBundle (Join-Path $Stage "ngspice")
foreach ($f in @("README.md", "LICENSE", "NOTICE", "BRAND.md", "THIRD_PARTY.md")) {
    Copy-Item (Join-Path $RepoRoot $f) (Join-Path $Stage $f)
}
Copy-Item (Join-Path $RepoRoot "docs\release\QUICKSTART.md") (Join-Path $Stage "QUICKSTART.md")
foreach ($f in (Get-ChildItem -Path (Join-Path $RepoRoot "examples\circuits") -File | Where-Object { $_.Extension -eq ".omnia" -or $_.Name -eq "README.md" })) {
    Copy-Item $f.FullName (Join-Path $Stage "examples\$($f.Name)")
}
if ($RustNotices -ne "") {
    Copy-Item $RustNotices (Join-Path $Stage "THIRD_PARTY-RUST.txt")
} else {
    Write-Warning "no -RustNotices file: this archive lacks the licence notices of the Rust crates compiled into the binaries (open release item, docs/release-plan.md); it is not a final release."
}

$RustcLine = (& rustc --version 2>$null)
if (-not $RustcLine) { $RustcLine = "unknown" }
$HostLine = ((& rustc -vV 2>$null) | Where-Object { $_ -like "host: *" }) -replace '^host: ', ''
if (-not $HostLine) { $HostLine = "unknown" }
$NoticesLine = if ($RustNotices -ne "") { "THIRD_PARTY-RUST.txt" } else { "NOT INCLUDED (open release item; not a final release)" }
Write-Utf8Lf (Join-Path $Stage "BUILD-INFO.txt") @"
Omnia $Version (windows $Arch)

version          : $Version (workspace.package.version in Cargo.toml)
source commit    : $Commit
source timestamp : $($SourceEpoch.Trim()) (archive entry times)
rustc            : $RustcLine
rust host        : $HostLine
cargo profile    : release (--locked)
ngspice bundle   : ngspice\ (from $(Split-Path -Leaf $NgspiceBundle); see ngspice\BUILD-INFO.txt)
rust notices     : $NoticesLine
release platform : yes (docs/release-plan.md section 2)

Verify: see QUICKSTART.md (Get-FileHash against SHA256SUMS.txt)
Replace libngspice (LGPLv2.1 section 6): see ngspice\REPLACING-LIBNGSPICE.txt

"@

# SHA256SUMS.txt over every other file, ordinal-sorted forward-slash paths, sha256sum format.
$Prefix = $Stage.TrimEnd('\') + '\'
$Rels = @()
foreach ($f in (Get-ChildItem -Path $Stage -Recurse -File)) {
    $Rels += ($f.FullName.Substring($Prefix.Length) -replace '\\', '/')
}
[System.Array]::Sort($Rels, [System.StringComparer]::Ordinal)
$Lines = @()
foreach ($rel in $Rels) {
    $Lines += "$(Get-Sha256Hex (Join-Path $Stage ($rel -replace '/', '\')))  $rel"
}
$SumsPath = Join-Path $Stage "SHA256SUMS.txt"
Write-Utf8Lf $SumsPath (($Lines -join "`n") + "`n")
Test-Manifest $Stage $SumsPath
Write-Host "==> SHA256SUMS.txt verified ($($Rels.Count) files)"

# Zip with entries in ordinal path order and the commit time on every entry.
$Archive = Join-Path $OutDirAbs "$PackageName.zip"
if (Test-Path $Archive) { Remove-Item -Force $Archive }
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$AllRels = @($Rels) + @("SHA256SUMS.txt")
[System.Array]::Sort($AllRels, [System.StringComparer]::Ordinal)
$Zip = [System.IO.Compression.ZipFile]::Open($Archive, [System.IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($rel in $AllRels) {
        $src = Join-Path $Stage ($rel -replace '/', '\')
        [System.IO.File]::SetLastWriteTimeUtc($src, $SourceTime)
        # The entry takes the file's (just fixed) last-write time.
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
            $Zip, $src, "$PackageName/$rel", [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
    }
} finally {
    $Zip.Dispose()
}
$ArchiveSha = Get-Sha256Hex $Archive
Write-Utf8Lf "$Archive.sha256" "$ArchiveSha  $PackageName.zip`n"
Write-Host "==> Archive: $Archive ($ArchiveSha)"

$Msi = ""
if (-not $SkipMsi) {
    $WixCmd = Get-Command wix -ErrorAction SilentlyContinue
    if ($WixCmd) {
        Write-Host "==> Building Windows installer (.msi) with WiX ($($WixCmd.Source))"
        $WxsPath = Join-Path $RepoRoot "scripts\packaging\windows\Omnia.wxs"
        $IconPath = Join-Path $RepoRoot "brand\omnia.ico"
        if (-not (Test-Path -PathType Leaf $WxsPath)) { throw "WiX source not found: $WxsPath" }
        if (-not (Test-Path -PathType Leaf $IconPath)) { throw "Windows icon not found: $IconPath" }
        $WixArch = switch ($Arch) {
            "x86_64" { "x64" }
            "aarch64" { "arm64" }
            default { throw "Unsupported WiX architecture: $Arch" }
        }
        $MsiVersion = ($Version -replace '-.*$', '')
        $Msi = Join-Path $OutDirAbs "$PackageName.msi"
        if (Test-Path $Msi) { Remove-Item -Force $Msi }
        & $WixCmd.Source build -arch $WixArch `
            -d "ProductVersion=$MsiVersion" `
            -d "StageDir=$Stage" `
            -d "IconPath=$IconPath" `
            -o $Msi $WxsPath
        if ($LASTEXITCODE -ne 0) { throw "wix build failed (exit code $LASTEXITCODE)" }
        $MsiSha = Get-Sha256Hex $Msi
        Write-Utf8Lf "$Msi.sha256" "$MsiSha  $PackageName.msi`n"
        Write-Host "==> Installer: $Msi ($MsiSha)"
    } elseif ($RequireMsi) {
        throw "-RequireMsi is set but 'wix' (WiX Toolset v5) is not on PATH (install with: dotnet tool install --global wix --version 5.0.2)"
    } else {
        Write-Warning "wix not found on PATH; skipping .msi build (pass -RequireMsi to fail when missing)"
    }
}

if ($SmokeTest) {
    & (Join-Path $PSScriptRoot "smoke-test-release.ps1") -Archive $Archive -MsysRoot $MsysRoot
    if ($Msi -ne "") {
        & (Join-Path $PSScriptRoot "smoke-test-release.ps1") -Msi $Msi -MsysRoot $MsysRoot
    }
}
