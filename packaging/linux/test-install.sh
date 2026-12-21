#!/usr/bin/env bash
# Installs the package in dist/ on this system, checks that every file is in place, the
# program finds every library it needs and its window opens, then removes it and checks nothing
# is left. For CI's clean containers (Ubuntu, Debian, Fedora): it changes the system it runs on.
#   bash packaging/linux/test-install.sh deb|rpm
set -euo pipefail

kind="${1:?deb or rpm}"
id="in.oddlybuilt.phonebackup"
files=(
  /usr/bin/phone-backup
  /usr/lib/udev/rules.d/70-phone-backup.rules
  "/usr/share/applications/$id.desktop"
  "/usr/share/metainfo/$id.metainfo.xml"
  "/usr/share/icons/hicolor/256x256/apps/$id.png"
  "/usr/share/icons/hicolor/scalable/apps/$id.svg"
)

case "$kind" in
  deb)
    apt-get update -q
    apt-get install -y -q ./dist/phone-backup_*_amd64.deb
    ;;
  rpm)
    dnf install -y -q ./dist/phone-backup-*.x86_64.rpm
    ;;
  *) echo "Unknown package kind: $kind" >&2; exit 2 ;;
esac

for f in "${files[@]}"; do
  test -f "$f" || { echo "Missing after install: $f" >&2; exit 1; }
done
# The licence is a document. Fedora's container images install no documents (dnf's nodocs),
# so there the package is asked whether it holds it.
case "$kind" in
  deb) test -f /usr/share/doc/phone-backup/copyright ;;
  rpm) grep -qx /usr/share/doc/phone-backup/copyright <<<"$(rpm -ql phone-backup)" ;;
esac || { echo "The package does not hold its licence." >&2; exit 1; }
# Every library the program loads at its start is there. The window's own libraries are
# loaded later, as it opens: the package's dependencies bring those.
if ldd /usr/bin/phone-backup | grep 'not found'; then
  echo "The program needs a library the package does not bring." >&2
  exit 1
fi
# The list is read whole first: grep stops at its first match, and on a system with many
# libraries ldconfig, cut off as it still writes, would fail the line under pipefail.
libs="$(ldconfig -p)"
for lib in libEGL.so.1 libxkbcommon-x11.so.0 libwayland-client.so.0; do
  grep -qF "$lib" <<<"$libs" || { echo "The package did not bring $lib." >&2; exit 1; }
done
for tool in curl xdg-open; do
  command -v "$tool" >/dev/null || { echo "The package did not bring $tool." >&2; exit 1; }
done
# What the file dialogs need, which the package recommends: without it no folder can be chosen.
command -v zenity >/dev/null || { echo "The package did not bring zenity." >&2; exit 1; }
ldconfig -p | grep -q libdbus-1.so.3 || { echo "The package did not bring libdbus-1.so.3." >&2; exit 1; }

# The program starts and its window stays open, drawn by Mesa on a screen in memory (Xvfb): a
# library the window loads as it opens, if missing, ends it at once. Still running after 20
# seconds, it is stopped, which timeout reports as 124.
case "$kind" in
  deb) apt-get install -y -q --no-install-recommends xvfb ;;
  rpm) dnf install -y -q xorg-x11-server-Xvfb ;;
esac
Xvfb :99 -screen 0 1280x800x24 -nolisten tcp &
screen=$!
for _ in $(seq 100); do
  [ -S /tmp/.X11-unix/X99 ] && break
  sleep 0.1
done
ended=0
DISPLAY=:99 timeout 20 /usr/bin/phone-backup || ended=$?
kill "$screen" 2>/dev/null || true
if [ "$ended" -ne 124 ]; then
  echo "The program ended by itself (exit code $ended) instead of keeping its window open." >&2
  exit 1
fi

case "$kind" in
  deb) apt-get remove -y -q phone-backup ;;
  rpm) dnf remove -y -q phone-backup ;;
esac
for f in "${files[@]}" /usr/share/doc/phone-backup; do
  test ! -e "$f" || { echo "Left after removal: $f" >&2; exit 1; }
done
echo "Installed, checked and removed cleanly."
