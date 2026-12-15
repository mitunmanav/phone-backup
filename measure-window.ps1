# Measures the window program from Windows' own counters: time from start to window, CPU,
# private memory, GPU engine load and GPU memory. Each case starts the app, waits, samples it,
# then stops that one process by its process ID; nothing else is touched. See TESTING.md,
# "Timing the window".
#
#   powershell -ExecutionPolicy Bypass -File measure-window.ps1
#
# Build both programs first: `cargo build --release` and `cargo build`. The busy cases need the
# debug build, as only it has the made-up backups (PB_FIXTURE).
param(
    [string]$Release = "target\release\phone-backup.exe",
    [string]$Debug = "target\debug\phone-backup.exe",
    [int]$Runs = 3,
    # Seconds after the window shows before sampling starts.
    [int]$Warm = 10,
    # Counter samples per run, about one a second.
    [int]$Samples = 30
)
$ErrorActionPreference = "Stop"

# One run of the app: started with the given graphics engine and made-up data, sampled, stopped.
function Measure-Once([string]$Exe, [string]$Backend, [string]$Fixture, [bool]$Minimize) {
    if ($Backend) { $env:WGPU_BACKEND = $Backend } else { Remove-Item Env:WGPU_BACKEND -ErrorAction SilentlyContinue }
    if ($Fixture) { $env:PB_FIXTURE = $Fixture } else { Remove-Item Env:PB_FIXTURE -ErrorAction SilentlyContinue }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $Exe -PassThru
    try {
        while ($p.MainWindowHandle -eq 0) {
            if ($p.HasExited) { throw "$Exe ended at once (code $($p.ExitCode)). Is another copy still open?" }
            if ($clock.Elapsed.TotalSeconds -gt 60) { throw "$Exe showed no window within 60 s." }
            Start-Sleep -Milliseconds 5
            $p.Refresh()
        }
        $startMs = $clock.Elapsed.TotalMilliseconds
        Start-Sleep -Seconds $Warm
        if ($Minimize) {
            [void][PbMeasure.Window]::ShowWindow($p.MainWindowHandle, 6)
            Start-Sleep -Seconds 3
        }
        $p.Refresh()
        $cpu0 = $p.TotalProcessorTime.TotalMilliseconds
        $t0 = Get-Date
        $pattern = "pid_$($p.Id)_*"
        $engines = @{}
        $shared = @(); $dedicated = @(); $committed = @()
        for ($i = 0; $i -lt $Samples; $i++) {
            $s = Get-Counter -ErrorAction SilentlyContinue -Counter "\GPU Engine(*)\Utilization Percentage", "\GPU Process Memory(*)\Shared Usage", "\GPU Process Memory(*)\Dedicated Usage", "\GPU Process Memory(*)\Total Committed"
            $tick = @{}
            $sh = 0; $de = 0; $co = 0
            foreach ($c in $s.CounterSamples) {
                if ($c.InstanceName -notlike $pattern) { continue }
                if ($c.Path -like "*utilization percentage") {
                    $type = ($c.InstanceName -split "engtype_")[1]
                    $tick[$type] = [double]$tick[$type] + $c.CookedValue
                }
                elseif ($c.Path -like "*shared usage") { $sh += $c.CookedValue }
                elseif ($c.Path -like "*dedicated usage") { $de += $c.CookedValue }
                elseif ($c.Path -like "*total committed") { $co += $c.CookedValue }
            }
            foreach ($k in $tick.Keys) { if (-not $engines[$k]) { $engines[$k] = @() }; $engines[$k] += $tick[$k] }
            $shared += $sh; $dedicated += $de; $committed += $co
        }
        $p.Refresh()
        $secs = ((Get-Date) - $t0).TotalSeconds
        # The busiest engine, by its average over the samples.
        $busiest = "none"; $load = 0.0
        foreach ($k in $engines.Keys) {
            $avg = ($engines[$k] | Measure-Object -Average).Average
            if ($avg -gt $load -or $busiest -eq "none") { $busiest = $k; $load = $avg }
        }
        [pscustomobject]@{
            StartMs      = $startMs
            CpuPercent   = ($p.TotalProcessorTime.TotalMilliseconds - $cpu0) / 1000 / $secs * 100
            PrivateMB    = $p.PrivateMemorySize64 / 1MB
            GpuEngine    = $busiest
            GpuPercent   = $load
            SharedMB     = ($shared | Measure-Object -Average).Average / 1MB
            DedicatedMB  = ($dedicated | Measure-Object -Average).Average / 1MB
            CommittedMB  = ($committed | Measure-Object -Average).Average / 1MB
        }
    }
    finally {
        Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
        $p.WaitForExit(10000) | Out-Null
        Remove-Item Env:WGPU_BACKEND, Env:PB_FIXTURE -ErrorAction SilentlyContinue
    }
}

function Get-Median([double[]]$Values) {
    $sorted = $Values | Sort-Object
    $sorted[[int][math]::Floor($sorted.Count / 2)]
}

Add-Type -Namespace PbMeasure -Name Window -MemberDefinition '[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h, int c);'

$cases = @(
    @{ Name = "release, idle, default graphics"; Exe = $Release; Backend = ""; Fixture = ""; Minimize = $false },
    @{ Name = "release, idle, OpenGL"; Exe = $Release; Backend = "gl"; Fixture = ""; Minimize = $false },
    @{ Name = "debug, backup running"; Exe = $Debug; Backend = ""; Fixture = "many busy"; Minimize = $false },
    @{ Name = "debug, backup running, minimized"; Exe = $Debug; Backend = ""; Fixture = "many busy"; Minimize = $true }
)
foreach ($case in $cases) {
    if (-not (Test-Path $case.Exe)) { throw "$($case.Exe) is missing: build it first." }
}

$summary = foreach ($case in $cases) {
    $runs = for ($r = 1; $r -le $Runs; $r++) {
        $m = Measure-Once $case.Exe $case.Backend $case.Fixture $case.Minimize
        "{0}, run {1}: start {2:N0} ms; CPU {3:N2} % of a core; private {4:N0} MB; GPU {5} {6:N2} %; GPU memory shared {7:N0} MB, dedicated {8:N0} MB, committed {9:N0} MB" -f $case.Name, $r, $m.StartMs, $m.CpuPercent, $m.PrivateMB, $m.GpuEngine, $m.GpuPercent, $m.SharedMB, $m.DedicatedMB, $m.CommittedMB | Write-Host
        $m
        # A new copy started at once finds the last one still closing, and ends.
        Start-Sleep -Seconds 3
    }
    [pscustomobject]@{
        Case          = $case.Name
        "Start ms"    = [math]::Round((Get-Median $runs.StartMs))
        "CPU %"       = [math]::Round((Get-Median $runs.CpuPercent), 2)
        "Private MB"  = [math]::Round((Get-Median $runs.PrivateMB))
        "GPU %"       = [math]::Round((Get-Median $runs.GpuPercent), 2)
        "Shared MB"   = [math]::Round((Get-Median $runs.SharedMB))
        "Dedicated MB" = [math]::Round((Get-Median $runs.DedicatedMB))
        "Committed MB" = [math]::Round((Get-Median $runs.CommittedMB))
    }
}
Write-Host ""
Write-Host "Medians of $Runs runs each:"
$summary | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
