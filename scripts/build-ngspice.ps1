<#
.SYNOPSIS
Builds checksum-pinned SD12 libngspice-0.dll on Windows using MSYS2 UCRT64 and audits its
DLL imports (sim-plan.md SD12, SINV11, SQ9; verified configure flags from S0.3).

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-ngspice.ps1 -OutDir ngspice-artifact
#>
[CmdletBinding()]
param(
    [string]$OutDir = "ngspice-artifact",
    [string]$WorkDir = (Join-Path ([System.IO.Path]::GetTempPath()) "omnia-ngspice-build"),
    [string]$MsysRoot = "C:\msys64"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$NgspiceVer = "47"
$NgspiceUrl = "https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/$NgspiceVer/ngspice-$NgspiceVer.tar.gz"
$NgspiceSha256 = "894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f"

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

$StampInput = "os=windows-ucrt64`nver=$NgspiceVer`nsha256=$NgspiceSha256`ncflags=-O2`nflags=$($ConfigureFlags -join ' ')`nsubdirs=$($BuildSubdirs -join ' ')`n"
$Sha = [System.Security.Cryptography.SHA256]::Create()
$BuildStamp = ([BitConverter]::ToString($Sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($StampInput))) -replace '-', '').ToLowerInvariant()
$Sha.Dispose()

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
$OutDirAbs = (Resolve-Path $OutDir).Path
$WorkDirAbs = (Resolve-Path $WorkDir).Path

$OutDll = Join-Path $OutDirAbs "libngspice-0.dll"
$OutStamp = Join-Path $OutDirAbs "build.stamp"
if ((Test-Path $OutDll) -and (Test-Path $OutStamp) -and ((Get-Content -Raw $OutStamp).Trim() -eq $BuildStamp)) {
    Write-Host "==> Reusing cached $OutDll (stamp=$($BuildStamp.Substring(0, 12)))"
    exit 0
}

$MsysBash = Join-Path $MsysRoot "usr\bin\bash.exe"
if (-not (Test-Path $MsysBash)) {
    throw "MSYS2 bash not found at $MsysBash. Install MSYS2 or pass -MsysRoot."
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
$ActualSha = (Get-FileHash -Path $Tarball -Algorithm SHA256).Hash.ToLowerInvariant()
if ($ActualSha -ne $NgspiceSha256) {
    Remove-Item -Force -ErrorAction SilentlyContinue $Tarball
    throw "Tarball SHA-256 mismatch: got $ActualSha, expected $NgspiceSha256"
}

function Convert-ToMsysPath([string]$WinPath) {
    $resolved = $WinPath -replace '\\', '/'
    if ($resolved -match '^([A-Za-z]):/(.*)$') {
        return "/$($Matches[1].ToLowerInvariant())/$($Matches[2])"
    }
    return $resolved
}

$WorkMsys = Convert-ToMsysPath $WorkDirAbs
$OutMsys = Convert-ToMsysPath $OutDirAbs
$FlagsJoined = $ConfigureFlags -join ' '
$SubdirsJoined = $BuildSubdirs -join ' '

$BuildScript = @"
set -euo pipefail
unset INCLUDE LIB LIBPATH
export PATH="/ucrt64/bin:/usr/bin:`$PATH"
WORK="$WorkMsys"
OUT="$OutMsys"
SRC="`$WORK/ngspice-$NgspiceVer"
BUILD="`$WORK/build-ucrt64"
INST="`$WORK/install-ucrt64"

if [ ! -f "`$SRC/.omnia-src.stamp" ] || [ "`$(cat "`$SRC/.omnia-src.stamp")" != "$NgspiceSha256" ]; then
  rm -rf "`$SRC"
  tar -xzf "`$WORK/ngspice-$NgspiceVer.tar.gz" -C "`$WORK"
  printf '%s\n' "$NgspiceSha256" > "`$SRC/.omnia-src.stamp"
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
objdump -p "`$OUT/libngspice-0.dll" | grep -i 'DLL Name:' > "`$OUT/audit.txt"
"@

$BuildScriptPath = Join-Path $WorkDirAbs "run-build.sh"
[System.IO.File]::WriteAllText($BuildScriptPath, ($BuildScript -replace "`r`n", "`n"), [System.Text.UTF8Encoding]::new($false))
$BuildScriptMsys = Convert-ToMsysPath $BuildScriptPath

Write-Host "==> Configuring and building libngspice-0.dll via MSYS2 UCRT64 (stamp=$($BuildStamp.Substring(0, 12)))..."
$env:MSYSTEM = "UCRT64"
$env:CHERE_INVOKING = "1"
& $MsysBash -lc "bash '$BuildScriptMsys'"
if ($LASTEXITCODE -ne 0) {
    throw "MSYS2 ngspice build failed with exit code $LASTEXITCODE"
}

Write-Host "==> Auditing DLL imports (SD12/SINV11)..."
$AuditFile = Join-Path $OutDirAbs "audit.txt"
$DllLines = Get-Content $AuditFile
$ExemptMinGw = @("libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll")
$AllowedSystemRegex = '^(advapi32|kernel32|shell32|shlwapi|user32|msvcrt|ucrtbase|ws2_32|bcrypt|ole32|api-ms-win-crt-[a-z0-9-]+)\.dll$'

$ImportedDlls = @()
foreach ($line in $DllLines) {
    if ($line -match 'DLL Name:\s*(\S+)') {
        $ImportedDlls += $Matches[1]
    }
}

foreach ($dll in $ImportedDlls) {
    $lower = $dll.ToLowerInvariant()
    if ($lower -match $AllowedSystemRegex) {
        continue
    }
    if ($ExemptMinGw -contains $lower) {
        $srcRuntime = Join-Path $MsysRoot "ucrt64\bin\$dll"
        if (-not (Test-Path $srcRuntime)) {
            Remove-Item -Force -ErrorAction SilentlyContinue $OutDll
            throw "Required exempt MinGW runtime DLL '$dll' imported by libngspice-0.dll was not found at $srcRuntime"
        }
        Copy-Item -Force $srcRuntime (Join-Path $OutDirAbs $dll)
        continue
    }
    Remove-Item -Force -ErrorAction SilentlyContinue $OutDll
    throw "Forbidden non-system DLL imported by libngspice-0.dll (SD12/SINV11): $dll"
}

$DllSha = (Get-FileHash -Path $OutDll -Algorithm SHA256).Hash.ToLowerInvariant()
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

Write-Host "==> Built and audited: $OutDll ($DllSha)"
Write-Host "    Imported DLLs: $($ImportedDlls -join ', ')"
