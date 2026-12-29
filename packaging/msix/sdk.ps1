# Shared Windows SDK lookup for the MSIX scripts: where it was installed, and its newest x64 tools.

# The Windows SDK's folder, as its installer recorded it; the usual place when it recorded none.
$kitsRoot = Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots', 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -ErrorAction SilentlyContinue |
    ForEach-Object { $_.KitsRoot10 } | Where-Object { $_ } | Select-Object -First 1
if (-not $kitsRoot) { $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10' }

# The newest SDK that has `name` in its x64 folder, or $null when none has it.
function Find-SdkTool([string]$name) {
    $kits = Join-Path $kitsRoot 'bin'
    Get-ChildItem $kits -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+(\.\d+){3}$' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName "x64\$name" } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
}
