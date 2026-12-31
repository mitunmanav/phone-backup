# Builds the phone helper (the Android app in companion\), then Phone Backup with the helper
# inside it. Without this step a local build has no helper, and contacts, calls, messages and
# calendar do not work in it (build.rs warns).
#   powershell -ExecutionPolicy Bypass -File build-helper.ps1
# Needs Java 17 or later (JAVA_HOME, or java on PATH) and the Android SDK (ANDROID_HOME, or the
# usual folder under %LOCALAPPDATA%). Android Studio installs both. Gradle downloads the rest.

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

if (-not $env:JAVA_HOME -and -not (Get-Command java -ErrorAction SilentlyContinue)) {
    $studio = @("$env:ProgramFiles\Android\Android Studio\jbr", "$env:LOCALAPPDATA\Programs\Android Studio\jbr") |
        Where-Object { Test-Path "$_\bin\java.exe" } | Select-Object -First 1
    if (-not $studio) { throw 'No Java found. Install Android Studio (it brings Java and the Android SDK), then run this again.' }
    $env:JAVA_HOME = $studio
}

if (-not $env:ANDROID_HOME -and -not $env:ANDROID_SDK_ROOT) {
    $sdk = "$env:LOCALAPPDATA\Android\Sdk"
    if (-not (Test-Path $sdk)) { throw 'No Android SDK found. Install Android Studio, open it once so it sets up the SDK, then run this again.' }
    $env:ANDROID_HOME = $sdk
}

& (Join-Path $root 'companion\gradlew.bat') -p (Join-Path $root 'companion') assembleRelease
if ($LASTEXITCODE -ne 0) { throw "The helper did not build (exit code $LASTEXITCODE)." }

# Fails here rather than build an app without its helper.
$env:PB_REQUIRE_HELPER = '1'
Push-Location $root
try {
    # Local build only: skip whole-program optimization so a rebuild takes seconds, not minutes.
    # Release packaging builds separately with Cargo.toml's full LTO.
    $env:CARGO_PROFILE_RELEASE_LTO = 'off'
    $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "Phone Backup did not build (exit code $LASTEXITCODE)." }
} finally {
    Pop-Location
}
Write-Host ''
Write-Host 'Built target\release\phone-backup.exe with its phone helper inside.'
