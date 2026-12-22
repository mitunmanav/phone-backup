# For testing only: installs the .msi build.ps1 made, checks what it put where, starts the app,
# then removes it again and checks that nothing of the app stays.
#   powershell -ExecutionPolicy Bypass -File packaging\msi\test-install.ps1

param([string]$Msi)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Msi) {
    $Msi = Get-ChildItem (Join-Path $root 'dist') -Filter 'PhoneBackup-*-windows-x64.msi' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
    if (-not $Msi) { throw 'No installer in dist. Run packaging\msi\build.ps1 first.' }
}
Write-Host "Installer: $Msi"

$folder = Join-Path $env:LOCALAPPDATA 'Programs\Phone Backup'
$exe = Join-Path $folder 'phone-backup.exe'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Phone Backup.lnk'
if (Test-Path $exe) { throw "Phone Backup is already installed in $folder. Remove it first." }

function Entry {
    Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue |
        Where-Object { $_.DisplayName -eq 'Phone Backup' }
}

function Run-Msi([string[]]$words) {
    $log = Join-Path $env:TEMP 'phone-backup-msi.log'
    $run = Start-Process msiexec.exe -ArgumentList ($words + @('/qn', '/norestart', '/l*v', "`"$log`"")) -Wait -PassThru
    if ($run.ExitCode -ne 0) {
        Get-Content $log -Tail 60 | Out-Host
        throw "msiexec $($words[0]) failed (exit code $($run.ExitCode))."
    }
}

$process = $null
try {
    Write-Host 'Installing...'
    Run-Msi @('/i', "`"$Msi`"")
    if (-not (Test-Path $exe)) { throw "No $exe after the install." }
    if (-not (Test-Path $shortcut)) { throw "No $shortcut in the Start menu." }
    $entry = Entry
    if (-not $entry) { throw 'No entry in Installed apps.' }
    Write-Host "Installed apps shows: $($entry.DisplayName) $($entry.DisplayVersion) by $($entry.Publisher)"
    if (Get-Process 'phone-backup' -ErrorAction SilentlyContinue) { throw 'A silent install must not open the app.' }

    Write-Host 'Starting the app from the Start menu...'
    Start-Process $shortcut
    $until = (Get-Date).AddSeconds(30)
    while (-not $process -and (Get-Date) -lt $until) {
        Start-Sleep -Milliseconds 500
        $process = Get-Process 'phone-backup' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $exe } | Select-Object -First 1
    }
    if (-not $process) { throw 'The app did not start from the Start menu within 30 seconds.' }
    $process | Stop-Process -Force
    $process.WaitForExit()

    Write-Host 'Removing it...'
    Run-Msi @('/x', "`"$Msi`"")
    foreach ($gone in $folder, $shortcut) {
        if (Test-Path $gone) { throw "$gone is still there after the uninstall." }
    }
    if (Entry) { throw 'Installed apps still shows Phone Backup.' }
    Write-Host 'PASSED: the app installs for one user, starts, and is removed whole.'
} finally {
    Get-Process 'phone-backup' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $exe } | Stop-Process -Force -ErrorAction SilentlyContinue
    # A step that failed half way leaves nothing installed either.
    if (Test-Path $exe) { Run-Msi @('/x', "`"$Msi`"") }
}
