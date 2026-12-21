#!/usr/bin/env bash
# Installs the package in dist/ on this system, checks that every file is in place and the
# program finds every library it needs, then removes it and checks nothing is left. For CI's
# clean containers (Ubuntu, Debian, Fedora): it changes the system it runs on.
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

for f in "${files[@]}" /usr/share/doc/phone-backup/copyright; do
  test -f "$f" || { echo "Missing after install: $f" >&2; exit 1; }
done
# Every library the program loads at its start is there. The window's own libraries are
# loaded later, as it opens: the package's dependencies bring those.
if ldd /usr/bin/phone-backup | grep 'not found'; then
  echo "The program needs a library the package does not bring." >&2
  exit 1
fi
for lib in libEGL.so.1 libxkbcommon-x11.so.0 libwayland-client.so.0; do
  ldconfig -p | grep -q "$lib" || { echo "The package did not bring $lib." >&2; exit 1; }
done
for tool in curl xdg-open; do
  command -v "$tool" >/dev/null || { echo "The package did not bring $tool." >&2; exit 1; }
done
# What the file dialogs need, which the package recommends: without it no folder can be chosen.
command -v zenity >/dev/null || { echo "The package did not bring zenity." >&2; exit 1; }
ldconfig -p | grep -q libdbus-1.so.3 || { echo "The package did not bring libdbus-1.so.3." >&2; exit 1; }

case "$kind" in
  deb) apt-get remove -y -q phone-backup ;;
  rpm) dnf remove -y -q phone-backup ;;
esac
for f in "${files[@]}" /usr/share/doc/phone-backup; do
  test ! -e "$f" || { echo "Left after removal: $f" >&2; exit 1; }
done
echo "Installed, checked and removed cleanly."
