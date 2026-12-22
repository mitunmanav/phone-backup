# Turns the release exe into a Windows installer (.msi) for one user, with no administrator.
#   powershell -ExecutionPolicy Bypass -File packaging\msi\build.ps1
# Needs the WiX Toolset 3 (GitHub's Windows runners have it). The version comes from Cargo.toml
# when it is not given.

param(
    [string]$Exe = 'target\release\phone-backup.exe',
    [string]$Version,
    [string]$Out = 'dist',
    # Only to try the packaging with an exe built without Android tools.
    [switch]$AllowNoHelper
)

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = (Resolve-Path (Join-Path $here '..\..')).Path

# Relative paths are read from the repository's folder, wherever this is run from.
function From-Root([string]$path) {
    if ([IO.Path]::IsPathRooted($path)) { $path } else { Join-Path $root $path }
}

$Exe = From-Root $Exe
$Out = From-Root $Out
if (-not (Test-Path $Exe -PathType Leaf)) {
    throw "No exe at $Exe. Build it first: cargo build --release"
}

# As in packaging\msix\build.ps1: every APK holds classes.dex, and nothing else in the exe
# names it.
if (-not $AllowNoHelper) {
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Exe))
    if (-not $text.Contains('classes.dex')) {
        throw "$Exe was built without its phone helper. Run build-helper.ps1 first, then cargo build --release."
    }
}

if (-not $Version) {
    $line = Get-Content (Join-Path $root 'Cargo.toml') | Where-Object { $_ -match '^version\s*=' } | Select-Object -First 1
    if ($line -notmatch '"([^"]+)"') { throw 'Could not read the version from Cargo.toml.' }
    $Version = $Matches[1]
}
# Windows Installer compares three plain numbers, so a pre-release would count as its release.
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Version $Version is not like 2.1.0 (three numbers with dots). A pre-release has no installer."
}

# WiX's own installer sets WIX to its folder.
$bin = if ($env:WIX) { Join-Path $env:WIX 'bin' } else { Join-Path ${env:ProgramFiles(x86)} 'WiX Toolset v3.14\bin' }
$candle = Join-Path $bin 'candle.exe'
$light = Join-Path $bin 'light.exe'
if (-not (Test-Path $candle) -or -not (Test-Path $light)) {
    throw "The WiX Toolset 3 was not found in $bin."
}

$work = Join-Path $env:TEMP ('phone-backup-msi-' + [guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
New-Item -ItemType Directory $Out -Force | Out-Null
$msi = Join-Path $Out "PhoneBackup-$Version-windows-x64.msi"
try {
    $object = Join-Path $work 'phone-backup.wixobj'
    $icon = Join-Path $root 'assets\icon.ico'
    & $candle -nologo -arch x64 "-dVersion=$Version" "-dExe=$Exe" "-dIcon=$icon" -out $object (Join-Path $here 'phone-backup.wxs')
    if ($LASTEXITCODE -ne 0) { throw "candle.exe failed (exit code $LASTEXITCODE)." }
    # ICE91 warns that files in a user's own folder are not shared with other users, which is
    # the point here.
    & $light -nologo -sice:ICE91 -spdb -out $msi $object
    if ($LASTEXITCODE -ne 0) { throw "light.exe failed (exit code $LASTEXITCODE)." }
} finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Host "Made $msi"
