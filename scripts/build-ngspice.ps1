<#
.SYNOPSIS
Builds checksum-pinned SD12 libngspice-0.dll on Windows using MSYS2 UCRT64, audits its DLL
imports, and (with -BundleDir) packages the SD12 release bundle (sim-plan.md SD12, SINV11, SQ9;
sim-roadmap.md S1.6 / S4.2; verified configure flags from S0.3).

.DESCRIPTION
Build mode (default; what CI calls) writes <OutDir>\libngspice-0.dll, libngspice.sha256,
audit.txt, build.stamp and the exempt MinGW runtime DLLs the library imports.

-BundleDir <dir> additionally assembles <dir>\omnia-ngspice-<ver>-windows-<arch>\ and a .zip of
it: the replaceable libngspice-0.dll (+ exempt runtime DLLs), omnia-ngspice-worker.exe
(default <repo>\target\release\omnia-ngspice-worker.exe; build it with
`cargo build --release --locked -p omnia-ngspice-worker`), the unmodified source tarball, the
Omnia patch applied to it (scripts/ngspice-patches/), this recipe, licence texts, the LGPLv2.1
s.6 replacement notice, AUDIT.txt and MANIFEST.sha256. The import audit runs on every binary in
the bundle and the script throws on any disallowed dependency.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-ngspice.ps1 -OutDir ngspice-artifact

-Audit <file>... runs only the import audit on existing binaries (the counterpart of
build-ngspice.sh --audit), for example on the files of an unpacked release archive: a
libngspice*.dll may import only Windows system / UCRT DLLs and the exempt MinGW runtime DLLs,
which must sit beside it; any other file is audited as omnia-ngspice-worker.exe.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-ngspice.ps1 -OutDir ngspice-artifact -BundleDir bundles

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-ngspice.ps1 -Audit ngspice\libngspice-0.dll ngspice\omnia-ngspice-worker.exe
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$OutDir = "ngspice-artifact",
    [string]$WorkDir = (Join-Path ([System.IO.Path]::GetTempPath()) "omnia-ngspice-build"),
    [string]$MsysRoot = "C:\msys64",
    [string]$BundleDir = "",
    [string]$WorkerExe = "",
    [string[]]$Audit = @(),
    # Further files after `-Audit <file>` (`-Audit a.dll b.exe`, as build-ngspice.sh --audit takes).
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$AuditRest = @()
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$NgspiceVer = "47"
$NgspiceUrl = "https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/$NgspiceVer/ngspice-$NgspiceVer.tar.gz"
$NgspiceSha256 = "894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f"
# Omnia's one change to the pinned source (SD12, owner 2026-12-27); the file says what and why. It
# sits beside this script both in the repository and in a release bundle's source\ directory.
$NgspicePatch = "ngspice-patches/0001-optran-minimum-time-step.patch"

# Fixed so ngspice's embedded build date (configure honours SOURCE_DATE_EPOCH) does not depend on
# when the build ran. 1735689600 = 2025-01-01T00:00:00Z.
$BuildEpoch = "1735689600"

$ConfigureFlags = @(
    "--disable-dependency-tracking",
    "--with-ngshared",
    "--disable-debug",
    "--enable-xspice",
    "--disable-cider",
    "--disable-klu",
    "--disable-osdi",
    "--disable-openmp",
    "--without-x",
    "--with-readline=no",
    "--with-editline=no",
    "--with-fftw3=no",
    "ac_cv_header_sndfile_h=no",
    "ac_cv_lib_sndfile_sf_command=no",
    "ac_cv_header_samplerate_h=no",
    "ac_cv_lib_samplerate_src_process=no"
)
$BuildSubdirs = @(
    "src/misc",
    "src/maths",
    "src/frontend",
    "src/spicelib",
    "src/xspice/mif",
    "src/xspice/cm",
    "src/xspice/enh",
    "src/xspice/evt",
    "src/xspice/idn"
)

# Allowed imports of libngspice-0.dll: Windows system / UCRT DLLs only (SD12).
$AllowedSystemRegex = '^(advapi32|kernel32|shell32|shlwapi|user32|msvcrt|ucrtbase|ws2_32|bcrypt|ole32|api-ms-win-crt-[a-z0-9-]+)\.dll$'
# Compiler / C++ / pthread runtimes, exempt under SD12/SINV11 and shipped beside the library.
$ExemptMinGw = @("libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll")
# Allowed system imports of the exempt MinGW runtime DLLs (they additionally import each other).
$AllowedRuntimeSystemRegex = '^(advapi32|kernel32|ntdll|user32|shell32|shlwapi|msvcrt|ucrtbase|ws2_32|bcrypt|ole32|api-ms-win-[a-z0-9-]+)\.dll$'
# Allowed imports of omnia-ngspice-worker.exe (a Rust MSVC-target binary): Windows system DLLs,
# the UCRT / API sets, and the Microsoft C/C++ runtime. Anything named lib*.dll (MinGW, GPL/LGPL
# ports) is refused outright.
$AllowedWorkerRegex = '^(advapi32|kernel32|ntdll|user32|shell32|ole32|oleaut32|ws2_32|bcrypt|userenv|crypt32|secur32|ncrypt|msvcrt|ucrtbase|vcruntime140|vcruntime140_1|msvcp140|api-ms-win-[a-z0-9-]+|ext-ms-win-[a-z0-9-]+)\.dll$'
$ForbiddenWorkerRegex = '^lib.*\.dll$'

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Write-Utf8Lf([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, ($Text -replace "`r`n", "`n"), [System.Text.UTF8Encoding]::new($false))
}

function Get-Sha256Hex([string]$Path) {
    return (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# Returns the DLL names a PE file imports, via MSYS2 binutils `objdump -p`.
function Get-PeImports([string]$Path) {
    $objdump = Join-Path $MsysRoot "ucrt64\bin\objdump.exe"
    if (-not (Test-Path $objdump)) {
        $objdump = Join-Path $MsysRoot "usr\bin\objdump.exe"
    }
    if (-not (Test-Path $objdump)) {
        throw "objdump.exe not found under $MsysRoot (install mingw-w64-ucrt-x86_64-binutils)."
    }
    $lines = & $objdump -p $Path
    if ($LASTEXITCODE -ne 0) {
        throw "objdump -p failed for $Path (exit code $LASTEXITCODE)"
    }
    $names = @()
    foreach ($line in $lines) {
        if ($line -match 'DLL Name:\s*(\S+)') {
            $names += $Matches[1]
        }
    }
    return $names
}

function Convert-ToMsysPath([string]$WinPath) {
    $resolved = $WinPath -replace '\\', '/'
    if ($resolved -match '^([A-Za-z]):/(.*)$') {
        return "/$($Matches[1].ToLowerInvariant())/$($Matches[2])"
    }
    return $resolved
}

# Worker audit: omnia-ngspice-worker.exe must import only Windows system DLLs and the Microsoft
# C/C++ runtime. Returns the report lines; throws on any other import.
function Get-WorkerAuditLines([string]$Path) {
    $name = [System.IO.Path]::GetFileName($Path)
    $lines = @("=== $name ($((Get-Item $Path).Length) bytes, sha256 $(Get-Sha256Hex $Path)) ===")
    $systemDir = Join-Path $env:SystemRoot "System32"
    foreach ($dll in @(Get-PeImports $Path)) {
        $lower = $dll.ToLowerInvariant()
        if ($lower -match $ForbiddenWorkerRegex) {
            throw "Forbidden non-system DLL imported by $name (SD12/SINV11): $dll"
        }
        if ($lower -match $AllowedWorkerRegex) {
            $lines += "DLL Name: $dll  [windows system / UCRT / MSVC runtime]"
        } elseif (Test-Path (Join-Path $systemDir $dll)) {
            $lines += "DLL Name: $dll  [present in System32]"
        } else {
            throw "Non-allowlisted DLL imported by $name (SD12/SINV11): $dll"
        }
    }
    $lines += "PASS: $name imports only Windows system DLLs and the MSVC runtime."
    return $lines
}

# Audit of an existing libngspice DLL whose exempt MinGW runtime DLLs sit beside it (a bundle or
# an unpacked release archive). Same allowlists as the build audit below; throws on any other
# import or on a runtime DLL that is imported but missing.
function Get-ShippedLibAuditLines([string]$Path) {
    $name = [System.IO.Path]::GetFileName($Path)
    $dir = Split-Path -Parent $Path
    $lines = @("=== $name ($((Get-Item $Path).Length) bytes, sha256 $(Get-Sha256Hex $Path)) ===")
    $pending = @(@(Get-PeImports $Path) | ForEach-Object { , @($name, $_) })
    $seen = @{}
    while ($pending.Count -gt 0) {
        $item = $pending[0]
        $pending = @($pending | Select-Object -Skip 1)
        $importer = $item[0]
        $dll = $item[1]
        $lower = $dll.ToLowerInvariant()
        if ($importer -eq $name) { $systemRegex = $AllowedSystemRegex } else { $systemRegex = $AllowedRuntimeSystemRegex }
        if ($lower -match $systemRegex) {
            $lines += "DLL Name: $dll  [windows system / UCRT; imported by $importer]"
            continue
        }
        if ($ExemptMinGw -contains $lower) {
            if ($seen.ContainsKey($lower)) {
                continue
            }
            $seen[$lower] = $true
            $beside = Join-Path $dir $dll
            if (-not (Test-Path -PathType Leaf $beside)) {
                throw "Exempt MinGW runtime DLL '$dll' imported by $importer is not beside $name"
            }
            $lines += "DLL Name: $dll  [exempt compiler/pthread runtime, beside the library; imported by $importer]"
            foreach ($sub in @(Get-PeImports $beside)) {
                $pending += , @($dll, $sub)
            }
            continue
        }
        throw "Forbidden non-system DLL imported by $importer (SD12/SINV11): $dll"
    }
    $lines += "PASS: $name and its runtime DLLs import only allowlisted system DLLs and exempt runtimes."
    return $lines
}

if (($AuditRest.Count -gt 0) -and ($Audit.Count -eq 0)) {
    throw "Unexpected arguments: $($AuditRest -join ' ') (only -Audit takes more than one file)"
}
# `-File` passes `-Audit a,b` as one string; accept commas as well as separate arguments.
$Audit = @(@($Audit) + @($AuditRest) | ForEach-Object { $_ -split ',' } | Where-Object { $_ -ne '' })
if ($Audit.Count -gt 0) {
    $AuditFailed = $false
    foreach ($file in $Audit) {
        if (-not (Test-Path -PathType Leaf $file)) {
            throw "audit target not found: $file"
        }
        $abs = (Resolve-Path $file).Path
        try {
            if ([System.IO.Path]::GetFileName($abs) -like 'libngspice*') {
                $lines = Get-ShippedLibAuditLines $abs
            } else {
                $lines = Get-WorkerAuditLines $abs
            }
            foreach ($line in $lines) {
                Write-Host $line
            }
        } catch {
            Write-Host "FAIL: $($_.Exception.Message)"
            $AuditFailed = $true
        }
    }
    if ($AuditFailed) {
        exit 1
    }
    exit 0
}

# The patch text with LF line endings, whatever the checkout used: hashed, applied and bundled.
$PatchFile = Join-Path $PSScriptRoot $NgspicePatch
if (-not (Test-Path -PathType Leaf $PatchFile)) {
    throw "ngspice patch not found: $PatchFile"
}
$PatchText = [System.IO.File]::ReadAllText($PatchFile) -replace "`r`n", "`n"
$Sha = [System.Security.Cryptography.SHA256]::Create()
$PatchSha256 = ([BitConverter]::ToString($Sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($PatchText))) -replace '-', '').ToLowerInvariant()
$StampInput = "os=windows-ucrt64`nver=$NgspiceVer`nsha256=$NgspiceSha256`npatch=$PatchSha256`ncflags=-O2`nflags=$($ConfigureFlags -join ' ')`nsubdirs=$($BuildSubdirs -join ' ')`nepoch=$BuildEpoch`n"
$BuildStamp = ([BitConverter]::ToString($Sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($StampInput))) -replace '-', '').ToLowerInvariant()
$Sha.Dispose()

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
$OutDirAbs = (Resolve-Path $OutDir).Path
$WorkDirAbs = (Resolve-Path $WorkDir).Path

$OutDll = Join-Path $OutDirAbs "libngspice-0.dll"
$OutStamp = Join-Path $OutDirAbs "build.stamp"
$OutShaFile = Join-Path $OutDirAbs "libngspice.sha256"
$Cached = (Test-Path $OutDll) -and (Test-Path $OutStamp) -and ((Get-Content -Raw $OutStamp).Trim() -eq $BuildStamp)
if ($Cached) {
    # The stamp only describes the recipe: also require the library to match its recorded SHA-256,
    # so a modified or truncated cached library is rebuilt instead of reused or bundled.
    $RecordedSha = ""
    if (Test-Path $OutShaFile) {
        $RecordedSha = ((Get-Content -Raw $OutShaFile).Trim() -split '\s+')[0].ToLowerInvariant()
    }
    if ($RecordedSha -ne (Get-Sha256Hex $OutDll)) {
        Write-Host "==> Cached $OutDll does not match $OutShaFile; rebuilding."
        $Cached = $false
    }
}
$Bundling = $BundleDir -ne ""

if ($Cached -and -not $Bundling) {
    Write-Host "==> Reusing cached $OutDll (stamp=$($BuildStamp.Substring(0, 12)))"
    exit 0
}

$MsysBash = Join-Path $MsysRoot "usr\bin\bash.exe"
if (-not (Test-Path $MsysBash)) {
    throw "MSYS2 bash not found at $MsysBash. Install MSYS2 or pass -MsysRoot."
}

if ($Bundling) {
    if ($WorkerExe -eq "") {
        $WorkerExe = Join-Path $RepoRoot "target\release\omnia-ngspice-worker.exe"
    }
    if (-not (Test-Path $WorkerExe)) {
        throw "omnia-ngspice-worker.exe not found at $WorkerExe (run: cargo build --release --locked -p omnia-ngspice-worker, or pass -WorkerExe)."
    }
    $WorkerExe = (Resolve-Path $WorkerExe).Path
}

$Tarball = Join-Path $WorkDirAbs "ngspice-$NgspiceVer.tar.gz"
if (-not (Test-Path $Tarball)) {
    Write-Host "==> Downloading ngspice-$NgspiceVer.tar.gz..."
    # SourceForge serves an HTML countdown page to browser/PowerShell User-Agents;
    # curl.exe (or a curl User-Agent) receives the direct 302 redirect to the tarball.
    $CurlCmd = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($CurlCmd) {
        & $CurlCmd.Source -fsSL --retry 3 --retry-delay 2 -o $Tarball $NgspiceUrl
        if ($LASTEXITCODE -ne 0) {
            Remove-Item -Force -ErrorAction SilentlyContinue $Tarball
            throw "curl.exe failed to download $NgspiceUrl (exit code $LASTEXITCODE)"
        }
    } else {
        $ProgressPreference = "SilentlyContinue"
        Invoke-WebRequest -Uri $NgspiceUrl -UserAgent "curl/8.0.0" -OutFile $Tarball -UseBasicParsing
    }
}

Write-Host "==> Verifying tarball SHA-256..."
$ActualSha = Get-Sha256Hex $Tarball
if ($ActualSha -ne $NgspiceSha256) {
    Remove-Item -Force -ErrorAction SilentlyContinue $Tarball
    throw "Tarball SHA-256 mismatch: got $ActualSha, expected $NgspiceSha256"
}

$WorkMsys = Convert-ToMsysPath $WorkDirAbs
Write-Utf8Lf (Join-Path $WorkDirAbs "omnia-ngspice.patch") $PatchText
$OutMsys = Convert-ToMsysPath $OutDirAbs
$env:MSYSTEM = "UCRT64"
$env:CHERE_INVOKING = "1"

if (-not $Cached) {
    $FlagsJoined = $ConfigureFlags -join ' '
    $SubdirsJoined = $BuildSubdirs -join ' '

    $BuildScript = @"
set -euo pipefail
unset INCLUDE LIB LIBPATH
export PATH="/ucrt64/bin:/usr/bin:`$PATH"
export SOURCE_DATE_EPOCH="$BuildEpoch" TZ=UTC LC_ALL=C
WORK="$WorkMsys"
OUT="$OutMsys"
SRC="`$WORK/ngspice-$NgspiceVer"
BUILD="`$WORK/build-ucrt64"
INST="`$WORK/install-ucrt64"

# The stamp names the tarball and the patch, and is written last.
SRC_WANT="$NgspiceSha256 $PatchSha256"
if [ ! -f "`$SRC/.omnia-src.stamp" ] || [ "`$(cat "`$SRC/.omnia-src.stamp")" != "`$SRC_WANT" ]; then
  command -v patch >/dev/null 2>&1 || { echo "ERROR: patch not found (MSYS2 package: patch)" >&2; exit 1; }
  rm -rf "`$SRC"
  tar -xzf "`$WORK/ngspice-$NgspiceVer.tar.gz" -C "`$WORK"
  patch -p1 -F 0 -d "`$SRC" < "`$WORK/omnia-ngspice.patch"
  printf '%s\n' "`$SRC_WANT" > "`$SRC/.omnia-src.stamp"
fi

rm -rf "`$BUILD" "`$INST"
mkdir -p "`$BUILD" "`$INST"
cd "`$BUILD"

"`$SRC/configure" \
  --prefix="`$INST" \
  $FlagsJoined \
  CFLAGS="-O2" \
  LDFLAGS="-static-libgcc -static-libstdc++"

JOBS="`$(nproc)"
for sub in $SubdirsJoined; do
  make -C "`$sub" -j"`$JOBS"
done
make -C src -j"`$JOBS" libngspice.la
make -C src install-libLTLIBRARIES

DLL="`$INST/bin/libngspice-0.dll"
if [ ! -f "`$DLL" ]; then
  DLL="`$(find "`$INST" -name 'libngspice*.dll' -type f | head -n 1)"
fi
if [ -z "`$DLL" ] || [ ! -f "`$DLL" ]; then
  echo "ERROR: libngspice DLL not found under `$INST" >&2
  exit 1
fi

cp -f "`$DLL" "`$OUT/libngspice-0.dll"
"@

    $BuildScriptPath = Join-Path $WorkDirAbs "run-build.sh"
    Write-Utf8Lf $BuildScriptPath $BuildScript
    $BuildScriptMsys = Convert-ToMsysPath $BuildScriptPath

    Write-Host "==> Configuring and building libngspice-0.dll via MSYS2 UCRT64 (stamp=$($BuildStamp.Substring(0, 12)))..."
    & $MsysBash -lc "bash '$BuildScriptMsys'"
    if ($LASTEXITCODE -ne 0) {
        throw "MSYS2 ngspice build failed with exit code $LASTEXITCODE"
    }
}

# ---------------------------------------------------------------------------------------------
# Linked-library audit (SD12 / SINV11). Throws on any disallowed import.
# ---------------------------------------------------------------------------------------------
Write-Host "==> Auditing DLL imports (SD12/SINV11)..."
$ImportedDlls = @(Get-PeImports $OutDll)
$AuditLines = @("=== libngspice-0.dll ($((Get-Item $OutDll).Length) bytes, sha256 $(Get-Sha256Hex $OutDll)) ===")
$RuntimeDlls = @()
# Breadth-first over libngspice's imports and then each exempt runtime DLL's own imports (for
# example libstdc++-6.dll imports libgcc_s_seh-1.dll and libwinpthread-1.dll). Every runtime DLL
# found is copied beside the library; a missing one or any other import is fatal.
$Pending = @(@($ImportedDlls | ForEach-Object { , @("libngspice-0.dll", $_) }))
$Seen = @{}
while ($Pending.Count -gt 0) {
    $item = $Pending[0]
    $Pending = @($Pending | Select-Object -Skip 1)
    $importer = $item[0]
    $dll = $item[1]
    $lower = $dll.ToLowerInvariant()
    $isRoot = ($importer -eq "libngspice-0.dll")
    if ($isRoot) { $systemRegex = $AllowedSystemRegex } else { $systemRegex = $AllowedRuntimeSystemRegex }
    if ($lower -match $systemRegex) {
        $AuditLines += "DLL Name: $dll  [windows system / UCRT; imported by $importer]"
        continue
    }
    if ($ExemptMinGw -contains $lower) {
        if ($Seen.ContainsKey($lower)) {
            continue
        }
        $Seen[$lower] = $true
        $srcRuntime = Join-Path $MsysRoot "ucrt64\bin\$dll"
        if (-not (Test-Path $srcRuntime)) {
            Remove-Item -Force -ErrorAction SilentlyContinue $OutDll
            throw "Required exempt MinGW runtime DLL '$dll' imported by $importer was not found at $srcRuntime"
        }
        $dest = Join-Path $OutDirAbs $dll
        Copy-Item -Force $srcRuntime $dest
        $RuntimeDlls += $dll
        $AuditLines += "DLL Name: $dll  [exempt compiler/pthread runtime, shipped beside the library; imported by $importer]"
        foreach ($sub in @(Get-PeImports $dest)) {
            $Pending += , @($dll, $sub)
        }
        continue
    }
    Remove-Item -Force -ErrorAction SilentlyContinue $OutDll
    throw "Forbidden non-system DLL imported by $importer (SD12/SINV11): $dll"
}
$AuditLines += "PASS: libngspice-0.dll and its runtime DLLs import only allowlisted system DLLs and exempt runtimes."
Write-Utf8Lf (Join-Path $OutDirAbs "audit.txt") (($AuditLines -join "`n") + "`n")

$DllSha = Get-Sha256Hex $OutDll
if (-not $Cached) {
    [System.IO.File]::WriteAllText(
        (Join-Path $OutDirAbs "libngspice.sha256"),
        "$DllSha  libngspice-0.dll`n",
        [System.Text.UTF8Encoding]::new($false)
    )
    [System.IO.File]::WriteAllText(
        $OutStamp,
        "$BuildStamp`n",
        [System.Text.UTF8Encoding]::new($false)
    )
}

Write-Host "==> Built and audited: $OutDll ($DllSha)"
Write-Host "    Imported DLLs: $($ImportedDlls -join ', ')"

if (-not $Bundling) {
    exit 0
}

# ---------------------------------------------------------------------------------------------
# Release bundle (S4.2): replaceable libngspice + omnia-ngspice-worker + licence/source material.
# ---------------------------------------------------------------------------------------------
$Arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    "AMD64" { "x86_64" }
    "ARM64" { "aarch64" }
    default { throw "Unsupported architecture for the bundle name: $($env:PROCESSOR_ARCHITECTURE)" }
}
New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null
$BundleRoot = (Resolve-Path $BundleDir).Path
$BundleName = "omnia-ngspice-$NgspiceVer-windows-$Arch"
$BundleOut = Join-Path $BundleRoot $BundleName
Write-Host "==> Assembling bundle $BundleOut"

# Worker audit: it must import only Windows system DLLs and the Microsoft C/C++ runtime.
$WorkerLines = @(Get-WorkerAuditLines $WorkerExe)

if (Test-Path $BundleOut) {
    Remove-Item -Recurse -Force $BundleOut
}
New-Item -ItemType Directory -Force -Path (Join-Path $BundleOut "licenses") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $BundleOut "source") | Out-Null

Copy-Item -Force $WorkerExe (Join-Path $BundleOut "omnia-ngspice-worker.exe")
Copy-Item -Force $OutDll (Join-Path $BundleOut "libngspice-0.dll")
foreach ($dll in $RuntimeDlls) {
    Copy-Item -Force (Join-Path $OutDirAbs $dll) (Join-Path $BundleOut $dll)
}

$AuditText = "Omnia ngspice bundle linked-library audit (SD12 / SINV11)`n" +
    "ngspice $NgspiceVer  build stamp $BuildStamp`n`n" +
    (($AuditLines -join "`n")) + "`n`n" + (($WorkerLines -join "`n")) + "`n"
Write-Utf8Lf (Join-Path $BundleOut "AUDIT.txt") $AuditText
Write-Host $AuditText

# Unmodified upstream source, the Omnia patch and the recipe: together the complete source of the
# shipped library (the LGPLv2.1 s.6 source offer is satisfied by shipping them).
Copy-Item -Force $Tarball (Join-Path $BundleOut "source\ngspice-$NgspiceVer.tar.gz")
Copy-Item -Force (Join-Path $PSScriptRoot "build-ngspice.ps1") (Join-Path $BundleOut "source\build-ngspice.ps1")
$PatchOut = Join-Path $BundleOut ("source\" + ($NgspicePatch -replace '/', '\'))
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $PatchOut) | Out-Null
Write-Utf8Lf $PatchOut $PatchText

# Licence texts from the verified tarball (ngspice COPYING holds the Modified BSD text, the
# Georgia Tech (XSPICE) public-domain notice and the LGPL v2.1 text that applies to numparam).
$LicTmp = Join-Path $WorkDirAbs "licenses-extract"
if (Test-Path $LicTmp) {
    Remove-Item -Recurse -Force $LicTmp
}
New-Item -ItemType Directory -Force -Path $LicTmp | Out-Null
$TarballMsys = Convert-ToMsysPath $Tarball
$LicTmpMsys = Convert-ToMsysPath $LicTmp
& $MsysBash -lc "tar -xzf '$TarballMsys' -C '$LicTmpMsys' ngspice-$NgspiceVer/COPYING ngspice-$NgspiceVer/src/frontend/numparam/readme.txt"
if ($LASTEXITCODE -ne 0) {
    throw "Extracting licence files from the ngspice tarball failed (exit code $LASTEXITCODE)"
}
Copy-Item -Force (Join-Path $LicTmp "ngspice-$NgspiceVer\COPYING") (Join-Path $BundleOut "licenses\ngspice-COPYING.txt")
Copy-Item -Force (Join-Path $LicTmp "ngspice-$NgspiceVer\src\frontend\numparam\readme.txt") (Join-Path $BundleOut "licenses\ngspice-numparam-readme.txt")
foreach ($f in @("LICENSE", "NOTICE", "THIRD_PARTY.md")) {
    $p = Join-Path $RepoRoot $f
    if (Test-Path $p) {
        Copy-Item -Force $p (Join-Path $BundleOut "licenses\Omnia-$f")
    }
}

# Licence texts of the redistributed MinGW runtime DLLs: for each DLL, the MSYS2 package that owns
# it (pacman -Qo), that package's version, and every file it installs under share/licenses. A DLL
# whose package ships no licence file fails the bundle; nothing is guessed from directory names.
function Invoke-Pacman([string]$Arguments) {
    $out = @(& $MsysBash -lc "pacman $Arguments")
    if ($LASTEXITCODE -ne 0) {
        throw "pacman $Arguments failed (exit code $LASTEXITCODE)"
    }
    return $out
}
$MingwLines = @()
foreach ($dll in $RuntimeDlls) {
    $owner = (Invoke-Pacman "-Qoq /ucrt64/bin/$dll" | Select-Object -First 1).Trim()
    if (-not $owner) {
        throw "No MSYS2 package owns /ucrt64/bin/$dll; cannot ship its licence text"
    }
    $pkgVersion = (Invoke-Pacman "-Q $owner" | Select-Object -First 1).Trim()
    $licenceFiles = @(Invoke-Pacman "-Qlq $owner" | ForEach-Object { $_.Trim() } |
        Where-Object { $_ -match '^/ucrt64/share/licenses/.+[^/]$' } | Sort-Object)
    if ($licenceFiles.Count -eq 0) {
        throw "MSYS2 package $owner (which ships $dll) installs no licence file under /ucrt64/share/licenses; the bundle cannot ship $dll without it"
    }
    $destDir = Join-Path $BundleOut "licenses\mingw-runtime-$owner"
    foreach ($lf in $licenceFiles) {
        $rel = $lf.Substring("/ucrt64/share/licenses/".Length)
        $src = Join-Path $MsysRoot ("ucrt64\share\licenses\" + ($rel -replace '/', '\'))
        $dest = Join-Path $destDir ($rel -replace '/', '\')
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dest) | Out-Null
        Copy-Item -Force $src $dest
    }
    $MingwLines += "  $dll : $pkgVersion -> licenses/mingw-runtime-$owner/ ($($licenceFiles.Count) files)"
}
$MingwNote = if ($RuntimeDlls.Count -eq 0) {
    "This bundle redistributes no MinGW runtime DLLs."
} else {
    "Each DLL, the MSYS2 package and version it comes from, and that package's licence files:`n" + ($MingwLines -join "`n")
}
Write-Utf8Lf (Join-Path $BundleOut "licenses\MinGW-RUNTIME-NOTICE.txt") @"
MinGW runtime DLLs beside libngspice-0.dll

SD12 / SINV11 exempt system C and compiler runtimes from the zero third-party GPL/LGPL
dynamic-library rule. The DLLs shipped here, built by the MSYS2 UCRT64 GCC toolchain, are:
  $($RuntimeDlls -join "`n  ")
libstdc++-6.dll and libgcc_s_seh-1.dll are GCC runtime libraries distributed under the GNU GPL
with the GCC Runtime Library Exception; libwinpthread-1.dll is the mingw-w64 winpthreads library
under a permissive (MIT/BSD-style) licence (recorded in docs/measurements/S0.3.md).
$MingwNote
Corresponding sources: the MSYS2 source package of each version above, at
https://repo.msys2.org/mingw/sources/ (recipes at https://github.com/msys2/MINGW-packages), and
GCC at https://gcc.gnu.org/.
"@

Write-Utf8Lf (Join-Path $BundleOut "BUILD-INFO.txt") @"
Omnia ngspice bundle (sim-plan.md SD12, SINV11; sim-roadmap.md S4.2)

platform         : windows $Arch (MSYS2 UCRT64 build)
ngspice version  : $NgspiceVer (upstream release with one Omnia patch)
source tarball   : $NgspiceUrl
source sha256    : $NgspiceSha256 (unmodified upstream tarball)
patch            : source/$NgspicePatch
patch sha256     : $PatchSha256
build stamp      : $BuildStamp
SOURCE_DATE_EPOCH: $BuildEpoch
CFLAGS           : -O2
configure flags  : $($ConfigureFlags -join ' ')
build subdirs    : $($BuildSubdirs -join ' ')
                   (src/xspice/icm is skipped: it holds the GPLv2+ table.cm codemodel)

Rebuild: powershell -NoProfile -ExecutionPolicy Bypass -File source\build-ngspice.ps1 -OutDir <dir>
(build prerequisites: MSYS2 UCRT64 with gcc, binutils, make, bison, flex, diffutils, patch)
"@

Write-Utf8Lf (Join-Path $BundleOut "REPLACING-LIBNGSPICE.txt") @"
Replacing libngspice (LGPLv2.1 section 6)

This bundle ships ngspice $NgspiceVer with one Omnia patch, source/$NgspicePatch
(the file says what it changes and why). ngspice is released under the Modified BSD licence, but
its src/frontend/numparam component is licensed LGPL v2 or later (see licenses\ngspice-COPYING.txt
and licenses\ngspice-numparam-readme.txt) and is compiled into libngspice-0.dll.

Omnia does not link against libngspice. The Omnia executables contain no LGPL code: the
omnia-ngspice-worker process loads libngspice-0.dll at run time from the path it is given with
--lib (or the OMNIA_NGSPICE_LIB / NGSPICE_LIB environment variable). The Omnia simulation host
(omnia-sim-ngspice) looks for libngspice-0.dll in the directory of omnia-ngspice-worker.exe,
unless OMNIA_NGSPICE_LIB / NGSPICE_LIB names a file, and passes that path with --lib.
libngspice-0.dll is an ordinary shared library that you may replace.

To use your own build:
  1. Obtain the source: source\ngspice-$NgspiceVer.tar.gz in this bundle is the exact unmodified
     upstream tarball ($NgspiceSha256), and source\build-ngspice.ps1 applies the Omnia patch
     to it. Apply your changes, or use another release.
  2. Build a shared library with the recipe in BUILD-INFO.txt and source\build-ngspice.ps1.
  3. Replace libngspice-0.dll in this directory with your build (same file name, keeping the
     runtime DLLs your build imports beside it), or point OMNIA_NGSPICE_LIB at it. No relinking
     of any Omnia program is needed.

The replacement must export the ngspice shared-library API (sharedspice.h of ngspice $NgspiceVer).
Omnia verifies nothing about a replacement beyond loading it; a library built with other flags
is outside the audited SD12 configuration.
"@

# MANIFEST.sha256: every other file in the bundle, sorted by path (ordinal), in sha256sum format.
$Prefix = $BundleOut.TrimEnd('\') + '\'
$Rels = @()
foreach ($f in (Get-ChildItem -Path $BundleOut -Recurse -File)) {
    if ($f.Name -eq "MANIFEST.sha256" -and $f.DirectoryName -eq $BundleOut) {
        continue
    }
    $Rels += ($f.FullName.Substring($Prefix.Length) -replace '\\', '/')
}
[System.Array]::Sort($Rels, [System.StringComparer]::Ordinal)
$ManifestLines = @()
foreach ($rel in $Rels) {
    $ManifestLines += "$(Get-Sha256Hex (Join-Path $BundleOut ($rel -replace '/', '\')))  $rel"
}
Write-Utf8Lf (Join-Path $BundleOut "MANIFEST.sha256") (($ManifestLines -join "`n") + "`n")
foreach ($line in (Get-Content (Join-Path $BundleOut "MANIFEST.sha256"))) {
    $parts = $line -split '  ', 2
    $actual = Get-Sha256Hex (Join-Path $BundleOut ($parts[1] -replace '/', '\'))
    if ($actual -ne $parts[0]) {
        throw "MANIFEST.sha256 verification failed for $($parts[1])"
    }
}
Write-Host "==> Manifest verified: $(Join-Path $BundleOut 'MANIFEST.sha256') ($($Rels.Count) files)"

$Archive = Join-Path $BundleRoot "$BundleName.zip"
if (Test-Path $Archive) {
    Remove-Item -Force $Archive
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($BundleOut, $Archive, [System.IO.Compression.CompressionLevel]::Optimal, $true)
$ArchiveSha = Get-Sha256Hex $Archive
Write-Utf8Lf "$Archive.sha256" "$ArchiveSha  $BundleName.zip`n"

Write-Host "==> Bundle ready: $BundleOut"
Write-Host "==> Archive: $Archive ($ArchiveSha)"
