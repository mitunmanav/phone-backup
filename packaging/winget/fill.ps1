# Fills in the winget manifests of one version from its installer:
#   powershell -ExecutionPolicy Bypass -File packaging\winget\fill.ps1 -Version 2.9.0
# The result, in dist\winget, is what goes to github.com/microsoft/winget-pkgs; see README.md.

param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Msi,
    [string]$Out = 'dist\winget'
)

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = (Resolve-Path (Join-Path $here '..\..')).Path
if (-not $Msi) { $Msi = Join-Path $root "dist\PhoneBackup-$Version-windows-x64.msi" }
if (-not [IO.Path]::IsPathRooted($Out)) { $Out = Join-Path $root $Out }

# The code that ties the installers of every version together, read from the installer's source.
[xml]$wxs = Get-Content (Join-Path $root 'packaging\msi\phone-backup.wxs') -Raw
$values = @{
    '{{version}}' = $Version
    '{{sha256}}'  = (Get-FileHash $Msi -Algorithm SHA256).Hash
    '{{upgrade}}' = $wxs.Wix.Product.UpgradeCode
}
$folder = Join-Path $Out "manifests\m\MitunManav\PhoneBackup\$Version"
New-Item -ItemType Directory $folder -Force | Out-Null
foreach ($file in Get-ChildItem $here -Filter '*.yaml') {
    $text = Get-Content $file.FullName -Raw
    foreach ($key in $values.Keys) { $text = $text.Replace($key, $values[$key]) }
    if ($text.Contains('{{')) { throw "$($file.Name) has a value that nothing fills in." }
    [IO.File]::WriteAllText((Join-Path $folder $file.Name), $text)
}
Write-Host "Made $folder"
