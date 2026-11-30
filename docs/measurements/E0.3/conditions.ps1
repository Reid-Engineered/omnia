# Captures an unbranded hardware, OS, display, power and load snapshot for an E0.3 campaign.
# Omits commercial CPU/GPU/OS-vendor and process names (AGENTS rule 1).
$ErrorActionPreference = "Continue"
"timestamp: " + (Get-Date -Format o)

$os = Get-CimInstance Win32_OperatingSystem
$caption = ($os.Caption -replace '^.*?(Windows\b)', '$1').Trim()
"os: {0} {1} (build {2}), {3}" -f $caption, $os.Version, $os.BuildNumber, $os.OSArchitecture
"memory_total_gib: {0:N1}" -f ($os.TotalVisibleMemorySize / 1MB)
"memory_free_gib: {0:N1}" -f ($os.FreePhysicalMemory / 1MB)

foreach ($c in Get-CimInstance Win32_Processor) {
    $arch = switch ($c.Architecture) {
        0 { "x86" }
        5 { "arm" }
        9 { "x86_64" }
        12 { "aarch64" }
        default { "arch-$($c.Architecture)" }
    }
    "cpu: {0}, {1} cores / {2} logical threads, max {3} MHz, current {4} MHz" -f $arch, $c.NumberOfCores, $c.NumberOfLogicalProcessors, $c.MaxClockSpeed, $c.CurrentClockSpeed
}

$gpus = @(Get-CimInstance Win32_VideoController)
"gpu_controllers: {0} (unused; headless CPU-only benchmark)" -f $gpus.Count
$idx = 0
foreach ($g in $gpus) {
    $idx += 1
    $hwId = if ($g.PNPDeviceID -match 'VEN_[0-9A-Fa-f]{4}&DEV_[0-9A-Fa-f]{4}') {
        "PCI\" + $Matches[0].ToUpper()
    } else {
        "unknown-hw-id"
    }
    "gpu_{0}_id: {1} (unexercised; headless CPU-only benchmark)" -f $idx, $hwId
    "display_{0}: {1}x{2} @ {3} Hz" -f $idx, $g.CurrentHorizontalResolution, $g.CurrentVerticalResolution, $g.CurrentRefreshRate
}

$dpi = (Get-ItemProperty 'HKCU:\Control Panel\Desktop\WindowMetrics' -ErrorAction SilentlyContinue).AppliedDPI
if ($dpi) {
    $scalePct = [math]::Round(($dpi / 96.0) * 100)
    "scale_factor: {0}% ({1} DPI)" -f $scalePct, $dpi
} else {
    "scale_factor: not reported (headless CLI run)"
}

$b = Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue
if ($b) {
    $src = if ($b.BatteryStatus -eq 2) { "AC" } else { "battery" }
    "power_source: {0} (BatteryStatus={1}, charge={2}%)" -f $src, $b.BatteryStatus, $b.EstimatedChargeRemaining
} else {
    "power_source: AC (no battery)"
}
"power_scheme: " + ((powercfg /getactivescheme) -join " ").Trim()
"governor: n/a on Windows (power scheme above)"

$procs = Get-Process
"process_count: " + $procs.Count
"top_cpu_processes (name = first 8 hex digits of SHA-256(name)):"
$sha = [System.Security.Cryptography.SHA256]::Create()
$procs | Sort-Object CPU -Descending | Select-Object -First 8 | ForEach-Object {
    $hash = -join ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($_.ProcessName))[0..3] | ForEach-Object { $_.ToString("x2") })
    $cpuVal = if ($null -ne $_.CPU) { $_.CPU } else { 0.0 }
    "  proc-{0} cpu_s={1:N1} ws_mb={2:N0}" -f $hash, $cpuVal, ($_.WorkingSet64 / 1MB)
}
$d = Get-PSDrive -Name C
"disk_c_free_gib: {0:N1}" -f ($d.Free / 1GB)
"rustc: " + (rustc --version)
"cargo-deny: " + (cargo deny --version)
