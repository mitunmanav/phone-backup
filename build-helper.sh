#!/usr/bin/env bash
# Builds the phone helper (the Android app in companion/), then Phone Backup with the helper
# inside it: the Linux twin of build-helper.ps1. Without this step a local build has no helper,
# and contacts, calls, messages and calendar do not work in it (build.rs warns).
#   ./build-helper.sh
# Needs Java 17 or later (JAVA_HOME, or java on PATH) and the Android SDK (ANDROID_HOME, or the
# usual folder ~/Android/Sdk). Android Studio installs both. Gradle downloads the rest.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

if [ -z "${JAVA_HOME:-}" ] && ! command -v java >/dev/null; then
  # Where Android Studio keeps its own Java: unpacked by hand, from the Snap Store, or by
  # JetBrains Toolbox.
  for studio in "$HOME/android-studio/jbr" /opt/android-studio/jbr \
    /snap/android-studio/current/jbr "$HOME/.local/share/JetBrains/Toolbox/apps/android-studio/jbr"; do
    if [ -x "$studio/bin/java" ]; then
      export JAVA_HOME="$studio"
      break
    fi
  done
  if [ -z "${JAVA_HOME:-}" ]; then
    echo 'No Java found. Install Android Studio (it brings Java and the Android SDK), then run this again.' >&2
    exit 1
  fi
fi

if [ -z "${ANDROID_HOME:-}" ] && [ -z "${ANDROID_SDK_ROOT:-}" ]; then
  if [ ! -d "$HOME/Android/Sdk" ]; then
    echo 'No Android SDK found. Install Android Studio, open it once so it sets up the SDK, then run this again.' >&2
    exit 1
  fi
  export ANDROID_HOME="$HOME/Android/Sdk"
fi

if ! "$root/companion/gradlew" -p "$root/companion" assembleRelease; then
  echo 'The helper did not build.' >&2
  exit 1
fi

# Fails here rather than build an app without its helper.
export PB_REQUIRE_HELPER=1
# Local build only: skip whole-program optimization so a rebuild takes seconds, not minutes.
# Release packaging builds separately with Cargo.toml's full LTO.
if ! (cd "$root" && CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build --release); then
  echo 'Phone Backup did not build.' >&2
  exit 1
fi
echo
echo 'Built target/release/phone-backup with its phone helper inside.'
