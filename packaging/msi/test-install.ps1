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

# Where Windows keeps what Installed apps shows: for one user, for every user, and for 32-bit apps.
$places = 'HKCU:\Software', 'HKCU:\Software\Wow6432Node', 'HKLM:\Software', 'HKLM:\Software\Wow6432Node' |
    ForEach-Object { "$_\Microsoft\Windows\CurrentVersion\Uninstall" }

# Each entry is read by itself: one that another program wrote badly must not hide the rest.
function Entries {
    foreach ($place in $places | Where-Object { Test-Path $_ }) {
        foreach ($key in Get-ChildItem $place) {
            [pscustomobject]@{
                Place     = $key.Name
                Code      = $key.PSChildName
                Name      = $key.GetValue('DisplayName')
                Version   = $key.GetValue('DisplayVersion')
                Publisher = $key.GetValue('Publisher')
            }
        }
    }
}

# Who Windows Installer says it is for. The place of the entry does not tell: an administrator's
# install for one user is listed under HKEY_LOCAL_MACHINE too.
function For-OneUser([string]$code) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $type = $installer.GetType().InvokeMember('ProductInfo', 'GetProperty', $null, $installer, @($code, 'AssignmentType'))
    "$type" -eq '0'
}

function Entry {
    Entries | Where-Object { $_.Name -eq 'Phone Backup' } | Select-Object -First 1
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
    if (-not $entry) {
        Entries | Format-Table Place, Name -AutoSize | Out-String -Width 220 | Out-Host
        Get-Content (Join-Path $env:TEMP 'phone-backup-msi.log') | Select-String 'Uninstall|RegisterProduct|ALLUSERS|ARP' |
            Select-Object -First 60 | Out-Host
        throw 'No entry in Installed apps.'
    }
    Write-Host "Installed apps shows: $($entry.Name) $($entry.Version) by $($entry.Publisher)"
    if (-not (For-OneUser $entry.Code)) { throw 'The app is installed for every user, not for this one alone.' }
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
