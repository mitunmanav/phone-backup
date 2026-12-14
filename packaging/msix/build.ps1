# Turns the release exe into an unsigned Microsoft Store package (.msix). The Store signs it.
#   powershell -ExecutionPolicy Bypass -File packaging\msix\build.ps1
# Needs the Windows SDK (for MakeAppx.exe). Values not given come from Cargo.toml and identity.json.

param(
    [string]$Exe = 'target\release\phone-backup.exe',
    [string]$Version,
    [string]$Name,
    [string]$Publisher,
    [string]$PublisherDisplay,
    [string]$Out = 'dist',
    # Only to try the packaging with an exe built without Android tools. A Store upload must carry
    # the helper.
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

# The phone helper is an APK (a zip) inside the exe; every APK holds classes.dex, and nothing
# else in the exe names it. An exe built without Android tools has an empty helper instead.
if (-not $AllowNoHelper) {
    $bytes = [IO.File]::ReadAllBytes($Exe)
    $text = [Text.Encoding]::ASCII.GetString($bytes)
    if (-not $text.Contains('classes.dex')) {
        throw "$Exe was built without its phone helper. Run build-helper.ps1 first, then cargo build --release."
    }
}

$identity = Get-Content (Join-Path $here 'identity.json') -Raw | ConvertFrom-Json
if (-not $Name) { $Name = $identity.name }
if (-not $Publisher) { $Publisher = $identity.publisher }
if (-not $PublisherDisplay) { $PublisherDisplay = $identity.publisherDisplay }

if (-not $Version) {
    $line = Get-Content (Join-Path $root 'Cargo.toml') | Where-Object { $_ -match '^version\s*=' } | Select-Object -First 1
    if ($line -notmatch '"([^"]+)"') { throw 'Could not read the version from Cargo.toml.' }
    $Version = $Matches[1]
}
if ($Version -match '[-+]') {
    throw "Version $Version is a pre-release. The Store takes only plain versions like 2.1.0."
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Version $Version is not like 2.1.0 (three numbers with dots)."
}
# The Store needs the fourth part to be 0.
$packageVersion = "$Version.0"

# MakeAppx.exe from the newest Windows SDK that has one.
# The Windows SDK's folder, as its installer recorded it; the usual place when it recorded none.
$kitsRoot = Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots', 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -ErrorAction SilentlyContinue |
    ForEach-Object { $_.KitsRoot10 } | Where-Object { $_ } | Select-Object -First 1
if (-not $kitsRoot) { $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10' }
$kits = Join-Path $kitsRoot 'bin'
$makeAppx = Get-ChildItem $kits -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^\d+(\.\d+){3}$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64\makeappx.exe' } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
if (-not $makeAppx) {
    throw "MakeAppx.exe was not found in $kits. Install the Windows SDK."
}
# MakePri.exe sits beside it; it lists the taskbar icon sizes so Windows can pick them.
$makePri = Join-Path (Split-Path $makeAppx) 'makepri.exe'
if (-not (Test-Path $makePri)) {
    throw "MakePri.exe was not found beside $makeAppx. Install the Windows SDK."
}

# The folder the package is made from: the exe, the filled manifest, the logos.
$layout = Join-Path $Out 'msix-layout'
if (Test-Path $layout) { Remove-Item $layout -Recurse -Force }
$assets = Join-Path $layout 'Assets'
New-Item -ItemType Directory $assets -Force | Out-Null
Copy-Item $Exe (Join-Path $layout 'phone-backup.exe')

$esc = { param($s) [Security.SecurityElement]::Escape($s) }
$manifest = Get-Content (Join-Path $here 'AppxManifest.xml') -Raw
$manifest = $manifest.Replace('{{NAME}}', (& $esc $Name))
$manifest = $manifest.Replace('{{PUBLISHER_DISPLAY}}', (& $esc $PublisherDisplay))
$manifest = $manifest.Replace('{{PUBLISHER}}', (& $esc $Publisher))
$manifest = $manifest.Replace('{{VERSION}}', $packageVersion)
if ($manifest -match '\{\{[A-Z_]+\}\}') { throw 'A {{...}} value in AppxManifest.xml was left unfilled.' }
[IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding $false))

# The logos are made from assets\logo.png on each build, so no image files are kept in git.
Add-Type -AssemblyName System.Drawing
$logo = [Drawing.Image]::FromFile((Join-Path $root 'assets\logo.png'))
function Save-Logo([string]$file, [int]$width, [int]$height) {
    $bmp = New-Object Drawing.Bitmap $width, $height
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.SmoothingMode = [Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.Clear([Drawing.Color]::Transparent)
    # Square, as large as the height allows, in the middle.
    $g.DrawImage($logo, [int](($width - $height) / 2), 0, $height, $height)
    $g.Dispose()
    $bmp.Save((Join-Path $assets $file), [Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}
try {
    Save-Logo 'Square44x44Logo.png' 44 44
    Save-Logo 'Square150x150Logo.png' 150 150
    Save-Logo 'Wide310x150Logo.png' 310 150
    Save-Logo 'StoreLogo.png' 50 50
    # The taskbar, Start list and Alt+Tab ask for these exact sizes. The "unplated" ones are drawn
    # with no colored square behind them, as other apps' icons are on the taskbar.
    foreach ($size in 16, 24, 32, 48, 256) {
        Save-Logo "Square44x44Logo.targetsize-$size.png" $size $size
        Save-Logo "Square44x44Logo.targetsize-${size}_altform-unplated.png" $size $size
    }
} finally {
    $logo.Dispose()
}

# Without this index Windows only sees the plain file names, not the sizes above.
$priConfig = Join-Path $Out 'priconfig.xml'
& $makePri createconfig /cf $priConfig /dq en-US /pv 10.0.0 /o | Out-Host
if ($LASTEXITCODE -ne 0) { throw "MakePri createconfig failed (exit code $LASTEXITCODE)." }
& $makePri new /pr $layout /cf $priConfig /mn (Join-Path $layout 'AppxManifest.xml') /of (Join-Path $layout 'resources.pri') /o | Out-Host
if ($LASTEXITCODE -ne 0) { throw "MakePri failed (exit code $LASTEXITCODE)." }
Remove-Item $priConfig

$msix = Join-Path $Out "PhoneBackup-$Version-x64.msix"
& $makeAppx pack /d $layout /p $msix /o | Out-Host
if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed (exit code $LASTEXITCODE)." }

Write-Host ''
Write-Host "Made $msix"
Write-Host 'It is unsigned on purpose: the Store signs it. To try it on this PC, see test-install.ps1.'
