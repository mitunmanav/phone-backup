# Runs Microsoft's own app checks (the Windows App Certification Kit) on a Store package, the
# same checks the Store runs on an upload, and fails when they fail. Writes wack-report.xml beside
# the package. Needs the Windows SDK and an administrator PowerShell:
#   powershell -ExecutionPolicy Bypass -File packaging\msix\wack.ps1 -Msix dist\PhoneBackup-2.1.1-x64.msix

param(
    [Parameter(Mandatory)][string]$Msix
)

$ErrorActionPreference = 'Stop'
$Msix = (Resolve-Path $Msix).Path

# Without administrator rights appcert.exe stops part way and its report proves nothing.
$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host '::error::Run this in an administrator PowerShell.'
    exit 1
}

# The Windows SDK's folder, as its installer recorded it; the usual place when it recorded none.
$kitsRoot = Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots', 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -ErrorAction SilentlyContinue |
    ForEach-Object { $_.KitsRoot10 } | Where-Object { $_ } | Select-Object -First 1
if (-not $kitsRoot) { $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10' }
$appcert = Join-Path $kitsRoot 'App Certification Kit\appcert.exe'
if (-not (Test-Path $appcert)) {
    Write-Host "::error::appcert.exe is not at $appcert. Install the Windows App Certification Kit (part of the Windows SDK)."
    exit 1
}

$report = Join-Path (Split-Path $Msix) 'wack-report.xml'
if (Test-Path $report) {
    Remove-Item $report -ErrorAction Stop
    if (Test-Path $report) {
        Write-Host "::error::Could not remove the old WACK report at $report."
        exit 1
    }
}
& $appcert test -appxpackagepath $Msix -reportoutputpath $report | Out-Host
$appcertExit = $LASTEXITCODE
if (-not (Test-Path $report)) {
    Write-Host "::error::appcert.exe wrote no report (exit code $appcertExit)."
    exit 1
}
[xml]$xml = Get-Content $report -Raw
$overall = $xml.REPORT.OVERALL_RESULT
Write-Host "Overall result: $overall"
# An optional test can fail while the overall result passes; it is shown as a warning.
$failed = $xml.SelectNodes('//TEST') | Where-Object { $_.SelectSingleNode('RESULT').InnerText -eq 'FAIL' }
foreach ($test in $failed) {
    $level = if ($test.OPTIONAL -eq 'TRUE') { 'warning' } else { 'error' }
    Write-Host "::${level}::Failed: $($test.NAME)"
    foreach ($m in $test.SelectNodes('MESSAGES/MESSAGE')) { Write-Host "  $($m.TEXT)" }
}
# The script's own exit code, not only the runner's: run by hand, a failed appcert.exe must fail too.
if ($appcertExit -ne 0) {
    Write-Host "::error::appcert.exe failed (exit code $appcertExit)."
    exit 1
}
# Only an explicit PASS passes: a run that was cancelled, aborted or wrote no result proves nothing.
if ($overall -ne 'PASS') {
    Write-Host "::error::The app checks did not pass (overall result: '$overall')."
    exit 1
}
