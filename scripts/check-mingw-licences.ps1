<#
.SYNOPSIS
Checks that every MinGW runtime DLL in a Windows SD12 ngspice bundle carries its licence texts
(docs/release-plan.md; sim-plan.md SD12 / SINV11).

.DESCRIPTION
For each DLL in -NgspiceDir other than libngspice*, licenses\MinGW-RUNTIME-NOTICE.txt must hold a
line written by build-ngspice.ps1 -BundleDir:

  <dll> : <msys2-package> <version> -> licenses/mingw-runtime-<msys2-package>/ (<n> files)

and licenses\mingw-runtime-<msys2-package>\ must contain exactly <n> non-empty files. Throws on
the first problem. scripts/package-release.ps1 runs it on every bundle it packages (built or
reused) and scripts/smoke-test-release.ps1 runs it on the unpacked archive.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-mingw-licences.ps1 -NgspiceDir dist\omnia-0.1.0-windows-x86_64\ngspice
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory = $true)]
    [string]$NgspiceDir
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$NoticePath = Join-Path $NgspiceDir "licenses\MinGW-RUNTIME-NOTICE.txt"
# -LiteralPath throughout: a directory name with wildcard characters ([, ], *, ?) must not change
# what is enumerated.
if (-not (Test-Path -LiteralPath $NgspiceDir -PathType Container)) {
    throw "ngspice directory not found: $NgspiceDir"
}
$RuntimeDlls = @(Get-ChildItem -LiteralPath $NgspiceDir -File | Where-Object { $_.Extension -eq ".dll" -and $_.Name -notlike "libngspice*" })
if ($RuntimeDlls.Count -eq 0) {
    Write-Host "PASS  no MinGW runtime DLLs beside libngspice"
    exit 0
}
if (-not (Test-Path -LiteralPath $NoticePath -PathType Leaf)) {
    throw "missing $NoticePath"
}
$Notice = @(Get-Content -LiteralPath $NoticePath)
foreach ($dll in $RuntimeDlls) {
    # Package names are MSYS2 package names: letters, digits and @ . _ + - only (no separators),
    # so the directory derived from one cannot point anywhere else.
    $pattern = "^\s+$([regex]::Escape($dll.Name)) : ([A-Za-z0-9@._+-]+) (\S+) -> licenses/(mingw-runtime-[A-Za-z0-9@._+-]+)/ \((\d+) files\)$"
    $line = @($Notice | Where-Object { $_ -match $pattern }) | Select-Object -First 1
    if (-not $line) {
        throw "MinGW-RUNTIME-NOTICE.txt has no package/version/licence line for $($dll.Name)"
    }
    $null = $line -match $pattern
    $package = $Matches[1]
    $version = $Matches[2]
    $dirName = $Matches[3]
    $expected = [int]$Matches[4]
    # The licence directory must be the one of the package named on the same line.
    if ($dirName -ne "mingw-runtime-$package") {
        throw "$($dll.Name): notice names package $package but points at licenses\$dirName"
    }
    $licDir = Join-Path (Join-Path $NgspiceDir "licenses") "mingw-runtime-$package"
    $files = @()
    if (Test-Path -LiteralPath $licDir -PathType Container) {
        $files = @(Get-ChildItem -LiteralPath $licDir -Recurse -File)
    }
    if ($files.Count -eq 0 -or $files.Count -ne $expected) {
        throw "$($dll.Name): expected $expected licence files of $package $version in licenses\$dirName, found $($files.Count)"
    }
    $empty = @($files | Where-Object { $_.Length -eq 0 })
    if ($empty.Count -gt 0) {
        throw "$($dll.Name): empty licence file(s) in licenses\${dirName}: $($empty.Name -join ', ')"
    }
    Write-Host "PASS  $($dll.Name): $package $version, $expected licence files"
}
