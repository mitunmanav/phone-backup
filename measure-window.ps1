# Measures the window program from Windows' own counters: time from start to window, CPU,
# private memory, GPU engine load and GPU memory, and, in the debug build, how many times a
# second the window is drawn. Each case starts the app, waits, samples it, then stops that one
# process by its process ID; nothing else is touched. See TESTING.md, "Timing the window".
#
#   powershell -ExecutionPolicy Bypass -File measure-window.ps1
#
# Build both programs first: `cargo build --release` and `cargo build`. The busy cases need the
# debug build, as only it has the made-up backups (PB_FIXTURE), and only it counts redraws (the
# PB_FIXTURE word `frames`).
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
    # Where the debug build prints a line for each frame it draws.
    $said = [IO.Path]::GetTempFileName()
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $Exe -PassThru -RedirectStandardError $said
    try {
        # Not $p.MainWindowHandle: that can be a helper window the graphics library opens
        # first, never shown on screen, rather than the window the user sees.
        while (([PbMeasure.Window]::Shown($p.Id)) -eq [IntPtr]::Zero) {
            if ($p.HasExited) { throw "$Exe ended at once (code $($p.ExitCode)). Is another copy still open?" }
            if ($clock.Elapsed.TotalSeconds -gt 60) { throw "$Exe showed no window within 60 s." }
            Start-Sleep -Milliseconds 2
        }
        $window = [PbMeasure.Window]::Shown($p.Id)
        $startMs = $clock.Elapsed.TotalMilliseconds
        Start-Sleep -Seconds $Warm
        if ($Minimize) {
            [void][PbMeasure.Window]::ShowWindow($window, 6)
            Start-Sleep -Seconds 3
        }
        $p.Refresh()
        $cpu0 = $p.TotalProcessorTime.TotalMilliseconds
        $t0 = Get-Date
        $pattern = "pid_$($p.Id)_*"
        $engines = @{}
        $shared = @(); $dedicated = @(); $committed = @()
        $missingShared = 0; $missingDedicated = 0; $missingCommitted = 0
        for ($i = 0; $i -lt $Samples; $i++) {
            $s = Get-Counter -ErrorAction SilentlyContinue -Counter "\GPU Engine(*)\Utilization Percentage", "\GPU Process Memory(*)\Shared Usage", "\GPU Process Memory(*)\Dedicated Usage", "\GPU Process Memory(*)\Total Committed"
            $tick = @{}
            $sh = $null; $de = $null; $co = $null
            foreach ($c in $s.CounterSamples) {
                if ($c.Status -ne 0 -and $c.Status -ne 1) { continue }
                if ($c.InstanceName -notlike $pattern) { continue }
                if ($c.Path -like "*utilization percentage") {
                    $type = ($c.InstanceName -split "engtype_")[1]
                    $tick[$type] = [double]$tick[$type] + $c.CookedValue
                }
                elseif ($c.Path -like "*shared usage") { if ($null -eq $sh) { $sh = 0.0 }; $sh += $c.CookedValue }
                elseif ($c.Path -like "*dedicated usage") { if ($null -eq $de) { $de = 0.0 }; $de += $c.CookedValue }
                elseif ($c.Path -like "*total committed") { if ($null -eq $co) { $co = 0.0 }; $co += $c.CookedValue }
            }
            foreach ($k in $tick.Keys) { if (-not $engines.ContainsKey($k)) { $engines[$k] = @() }; $engines[$k] += $tick[$k] }
            if ($null -ne $sh) { $shared += $sh } else { $missingShared++ }
            if ($null -ne $de) { $dedicated += $de } else { $missingDedicated++ }
            if ($null -ne $co) { $committed += $co } else { $missingCommitted++ }
        }
        $p.Refresh()
        $t1 = Get-Date
        $secs = ($t1 - $t0).TotalSeconds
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
            SharedMB     = if ($shared.Count) { ($shared | Measure-Object -Average).Average / 1MB } else { $null }
            DedicatedMB  = if ($dedicated.Count) { ($dedicated | Measure-Object -Average).Average / 1MB } else { $null }
            CommittedMB  = if ($committed.Count) { ($committed | Measure-Object -Average).Average / 1MB } else { $null }
            MissingShared = $missingShared
            MissingDedicated = $missingDedicated
            MissingCommitted = $missingCommitted
            From         = ([DateTimeOffset]$t0).ToUnixTimeMilliseconds()
            To           = ([DateTimeOffset]$t1).ToUnixTimeMilliseconds()
            Secs         = $secs
        }
    }
    finally {
        Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
        $p.WaitForExit(10000) | Out-Null
        Remove-Item Env:WGPU_BACKEND, Env:PB_FIXTURE -ErrorAction SilentlyContinue
        $script:frameLines = Get-Content $said -ErrorAction SilentlyContinue
        Remove-Item $said -ErrorAction SilentlyContinue
    }
}

# Frames drawn a second while sampling, from the lines the `frames` word prints; -1 without them.
function Get-Redraws($m, [string]$Fixture) {
    if ($Fixture -notmatch "\bframes\b") { return -1 }
    $n = 0
    foreach ($line in $script:frameLines) {
        if ($line -match "^PB_FIXTURE: frame (\d+)$") {
            $at = [int64]$Matches[1]
            if ($at -ge $m.From -and $at -le $m.To) { $n++ }
        }
    }
    $n / $m.Secs
}

function Get-Median([double[]]$Values) {
    $sorted = $Values | Sort-Object
    $mid = [int][math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2 -eq 0) { ($sorted[$mid - 1] + $sorted[$mid]) / 2.0 } else { $sorted[$mid] }
}

# Shown(pid): the process's first visible top-level window that has a title, the one the user
# sees; zero while there is none.
Add-Type -Namespace PbMeasure -Name Window -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h, int c);
[DllImport("user32.dll")] static extern bool IsWindowVisible(System.IntPtr h);
[DllImport("user32.dll")] static extern int GetWindowTextLength(System.IntPtr h);
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
delegate bool EnumProc(System.IntPtr h, System.IntPtr l);
[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, System.IntPtr l);
public static System.IntPtr Shown(int pid) {
    System.IntPtr found = System.IntPtr.Zero;
    EnumWindows((h, l) => {
        uint owner;
        GetWindowThreadProcessId(h, out owner);
        if (owner == pid && IsWindowVisible(h) && GetWindowTextLength(h) > 0) { found = h; return false; }
        return true;
    }, System.IntPtr.Zero);
    return found;
}
'@

$cases = @(
    @{ Name = "release, idle, default graphics"; Exe = $Release; Backend = ""; Fixture = ""; Minimize = $false },
    @{ Name = "release, idle, OpenGL"; Exe = $Release; Backend = "gl"; Fixture = ""; Minimize = $false },
    @{ Name = "debug, idle"; Exe = $Debug; Backend = ""; Fixture = "frames"; Minimize = $false },
    @{ Name = "debug, backup running"; Exe = $Debug; Backend = ""; Fixture = "many busy frames"; Minimize = $false },
    @{ Name = "debug, backup running, OpenGL"; Exe = $Debug; Backend = "gl"; Fixture = "many busy frames"; Minimize = $false },
    @{ Name = "debug, backup running, minimized"; Exe = $Debug; Backend = ""; Fixture = "many busy frames"; Minimize = $true }
)
foreach ($case in $cases) {
    if (-not (Test-Path $case.Exe)) { throw "$($case.Exe) is missing: build it first." }
}

function Format-MB($Value) {
    if ($null -eq $Value) { "N/A" } else { "{0:N0} MB" -f $Value }
}

function Get-OptionalMedian($Values) {
    $valid = @($Values | Where-Object { $null -ne $_ })
    if (-not $valid.Count) { return "N/A" }
    [math]::Round((Get-Median $valid))
}

$summary = foreach ($case in $cases) {
    $results = for ($r = 1; $r -le $Runs; $r++) {
        $m = Measure-Once $case.Exe $case.Backend $case.Fixture $case.Minimize
        $m | Add-Member Redraws (Get-Redraws $m $case.Fixture)
        "{0}, run {1}: start {2:N0} ms; CPU {3:N2} % of a core; private {4:N0} MB; GPU {5} {6:N2} %; GPU memory shared {7}, dedicated {8}, committed {9} (missing samples shared {11}, dedicated {12}, committed {13}); redraws {10:N1} a second" -f $case.Name, $r, $m.StartMs, $m.CpuPercent, $m.PrivateMB, $m.GpuEngine, $m.GpuPercent, (Format-MB $m.SharedMB), (Format-MB $m.DedicatedMB), (Format-MB $m.CommittedMB), $m.Redraws, $m.MissingShared, $m.MissingDedicated, $m.MissingCommitted | Write-Host
        $m
        # A new copy started at once finds the last one still closing, and ends.
        Start-Sleep -Seconds 3
    }
    [pscustomobject]@{
        Case          = $case.Name
        "Start ms"    = [math]::Round((Get-Median $results.StartMs))
        "CPU %"       = [math]::Round((Get-Median $results.CpuPercent), 2)
        "Private MB"  = [math]::Round((Get-Median $results.PrivateMB))
        "GPU %"       = [math]::Round((Get-Median $results.GpuPercent), 2)
        "Shared MB"   = Get-OptionalMedian $results.SharedMB
        "Dedicated MB" = Get-OptionalMedian $results.DedicatedMB
        "Committed MB" = Get-OptionalMedian $results.CommittedMB
        "Missing shared" = ($results | Measure-Object -Property MissingShared -Sum).Sum
        "Missing dedicated" = ($results | Measure-Object -Property MissingDedicated -Sum).Sum
        "Missing committed" = ($results | Measure-Object -Property MissingCommitted -Sum).Sum
        "Redraws/s"   = [math]::Round((Get-Median $results.Redraws), 1)
    }
}
Write-Host ""
Write-Host "Medians of $Runs runs each (redraws -1: not counted, release build):"
$summary | Format-Table -AutoSize | Out-String -Width 220 | Write-Host
