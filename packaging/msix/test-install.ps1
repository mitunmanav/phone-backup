# For testing only: installs the package build.ps1 made, starts it, checks it runs from the
# package, then removes it again. Run it in an administrator PowerShell:
#   powershell -ExecutionPolicy Bypass -File packaging\msix\test-install.ps1
# -Keep leaves the app installed until Enter is pressed, to try it from the Start menu first.
#
# A Store package must be signed to install. This makes a throwaway certificate on this PC, signs
# a copy of the package with it, and removes the certificate at the end. It is never saved to a
# file in the repository and never leaves this PC.

param(
    [string]$Msix,
    [switch]$Keep
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run this in an administrator PowerShell.' }

if (-not $Msix) {
    $Msix = Get-ChildItem (Join-Path $root 'dist') -Filter 'PhoneBackup-*-x64.msix' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
    if (-not $Msix) { throw 'No package in dist. Run packaging\msix\build.ps1 first.' }
}
Write-Host "Package: $Msix"

# The Windows SDK's folder, as its installer recorded it; the usual place when it recorded none.
$kitsRoot = Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots', 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -ErrorAction SilentlyContinue |
    ForEach-Object { $_.KitsRoot10 } | Where-Object { $_ } | Select-Object -First 1
if (-not $kitsRoot) { $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10' }
$kits = Join-Path $kitsRoot 'bin'
$signTool = Get-ChildItem $kits -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^\d+(\.\d+){3}$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
if (-not $signTool) { throw "SignTool.exe was not found in $kits. Install the Windows SDK." }

# The package's name and publisher, read from the manifest inside it.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($Msix)
try {
    $entry = $zip.GetEntry('AppxManifest.xml')
    if (-not $entry) { throw 'No AppxManifest.xml in the package.' }
    $reader = New-Object IO.StreamReader ($entry.Open())
    [xml]$manifest = $reader.ReadToEnd()
    $reader.Dispose()
} finally {
    $zip.Dispose()
}
$name = $manifest.Package.Identity.Name
$publisher = $manifest.Package.Identity.Publisher
Write-Host "Name: $name, publisher: $publisher"

# The same app from the Microsoft Store has the same name and publisher. This test would replace
# it, and its clean-up would remove it, so it runs only on a PC without it.
$fromStore = Get-AppxPackage -Name $name | Where-Object { $_.SignatureKind -eq 'Store' }
if ($fromStore) { throw 'Phone Backup from the Microsoft Store is installed on this PC. Test on another PC, or uninstall it first.' }

$work = Join-Path $env:TEMP ('phone-backup-test-install-' + [guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
$cert = $null
$installed = $false
$failed = $false
try {
    Write-Host 'Making a throwaway signing certificate...'
    $cert = New-SelfSignedCertificate -Type Custom -Subject $publisher -KeyUsage DigitalSignature `
        -FriendlyName 'Phone Backup test signing (throwaway)' -CertStoreLocation 'Cert:\CurrentUser\My' `
        -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')

    Write-Host 'Signing a copy of the package...'
    $signed = Join-Path $work (Split-Path $Msix -Leaf)
    Copy-Item $Msix $signed
    & $signTool sign /fd SHA256 /sha1 $cert.Thumbprint /s My $signed | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "SignTool failed (exit code $LASTEXITCODE)." }

    Write-Host 'Trusting the certificate on this PC...'
    $cer = Join-Path $work 'test.cer'
    Export-Certificate -Cert $cert -FilePath $cer | Out-Null
    Import-Certificate -FilePath $cer -CertStoreLocation 'Cert:\LocalMachine\TrustedPeople' | Out-Null

    Write-Host 'Installing...'
    Add-AppxPackage -Path $signed
    $installed = $true
    $package = Get-AppxPackage -Name $name
    if (-not $package) { throw "$name is not installed after Add-AppxPackage." }

    Write-Host 'Starting the app...'
    Start-Process 'explorer.exe' "shell:AppsFolder\$($package.PackageFamilyName)!App"
    $process = $null
    $until = (Get-Date).AddSeconds(30)
    while (-not $process -and (Get-Date) -lt $until) {
        Start-Sleep -Milliseconds 500
        $process = Get-Process 'phone-backup' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -like '*\WindowsApps\*' } | Select-Object -First 1
    }
    if (-not $process) { throw 'The app did not start from the package within 30 seconds.' }
    Write-Host "Running from $($process.Path)"

    if ($Keep) {
        Write-Host ''
        Write-Host 'Phone Backup is installed and in the Start menu. Try it now.'
        Read-Host 'Press Enter to close and remove it'
    }
    Write-Host 'PASSED: the package installs and the app runs from it.'
} catch {
    $failed = $true
    Write-Host "FAILED: $_" -ForegroundColor Red
} finally {
    # The app from the package, also when a step after its start failed: a running app cannot be
    # removed.
    Get-Process 'phone-backup' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -like '*\WindowsApps\*' } | Stop-Process -Force -ErrorAction SilentlyContinue
    # Then the certificate, before the app: a PC must not keep trusting it if a later step fails.
    # Each step runs on its own, so one that fails still lets the others run.
    Write-Host 'Removing the certificate and the app...'
    if ($cert) {
        foreach ($store in 'Cert:\CurrentUser\My', 'Cert:\LocalMachine\TrustedPeople') {
            try {
                $path = Join-Path $store $cert.Thumbprint
                if (Test-Path $path) { Remove-Item $path }
            } catch {
                $failed = $true
                Write-Host "Could not remove the test certificate from ${store}: $_" -ForegroundColor Red
            }
        }
    }
    if ($installed) {
        try {
            # Only the copy this test signed, never one from the Store.
            Get-AppxPackage -Name $name | Where-Object { $_.SignatureKind -ne 'Store' } | Remove-AppxPackage
        } catch {
            $failed = $true
            Write-Host "Could not remove the test app: $_" -ForegroundColor Red
        }
    }
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed) { exit 1 }
