#!/usr/bin/env bash
# Turns the release program into Linux packages: a .deb (Ubuntu, Linux Mint, Debian) and an
# .rpm (Fedora), both in dist/.
#   bash packaging/linux/build.sh [--allow-no-helper] [--version 2.2.0-beta.1]
# Needs dpkg-deb, rpmbuild, rsvg-convert, readelf and objdump (packages dpkg, rpm, librsvg2-bin
# and binutils on Ubuntu).
# The version comes from Cargo.toml unless --version names another. Build the program first with
# ./build-helper.sh.
set -euo pipefail
# Folders and files made here are writable by their owner alone, whatever umask the shell has:
# both formats keep each file's mode as the system gets it.
umask 022

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
program="$root/target/release/phone-backup"
out="$root/dist"
id="in.oddlybuilt.phonebackup"

# Only to try the packaging with a program built without Android tools. A release must carry
# the helper.
allow_no_helper=false
# Only to try the packaging with another version than Cargo.toml's, such as a pre-release.
version=""
while [ $# -gt 0 ]; do
  case "$1" in
    --allow-no-helper) allow_no_helper=true ;;
    --version) version="${2:?--version needs a version, like 2.2.0-beta.1}"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ ! -f "$program" ]; then
  echo "No program at $program. Build it first: ./build-helper.sh" >&2
  exit 1
fi
# The phone helper is an APK (a zip) inside the program; every APK holds classes.dex, and
# nothing else in the program names it. A program built without Android tools has an empty
# helper instead.
if ! $allow_no_helper && ! grep -q --binary-files=binary 'classes.dex' "$program"; then
  echo "$program was built without its phone helper. Run ./build-helper.sh first." >&2
  exit 1
fi
# The packages are for 64-bit Intel and AMD computers (amd64, x86_64) only.
header="$(readelf --file-header "$program")"
if ! grep -q 'Class: *ELF64' <<<"$header" || ! grep -q 'Machine: *Advanced Micro Devices X86-64' <<<"$header"; then
  echo "$program is not a 64-bit Intel or AMD (x86-64) program, which is all the packages are for." >&2
  exit 1
fi
# The newest glibc the program asks for decides the oldest system it starts on. The packages and
# the website promise glibc 2.39: Ubuntu 24.04, Linux Mint 22, Debian 13 and Fedora 40 or newer.
# A program built on a newer system can ask for more, and would then not start on those.
glibc_floor=2.39
needs="$(objdump --dynamic-syms "$program" | { grep -o 'GLIBC_[0-9][0-9.]*' || true; } | sed 's/^GLIBC_//' | sort -Vu | tail -n 1)"
if [ -z "$needs" ]; then
  echo "$program names no glibc version, so the oldest system it starts on is unknown." >&2
  exit 1
fi
if [ "$(printf '%s\n' "$needs" "$glibc_floor" | sort -V | tail -n 1)" != "$glibc_floor" ]; then
  echo "$program needs glibc $needs, newer than the $glibc_floor the packages promise. Build it on Ubuntu 24.04." >&2
  exit 1
fi

if [ -z "$version" ]; then
  version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -n 1)"
fi
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Version '$version' is not like 2.1.0 or 2.2.0-beta.1." >&2
  exit 1
fi
# Inside the packages a pre-release such as 2.2.0-beta.1 is written 2.2.0~beta.1. Neither format
# takes a dash in a version, and both put a version with ~ before the same version without it, so
# 2.2.0 later replaces it as an update. The file names keep the version as Cargo.toml writes it,
# the name the release uploads and SHA256SUMS-linux.txt lists.
package_version="$(printf '%s' "$version" | sed 's/-/~/g')"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

# The files both packages install, laid out as on the computer.
tree="$work/tree"
install -Dm755 "$program" "$tree/usr/bin/phone-backup"
install -Dm644 "$here/70-phone-backup.rules" "$tree/usr/lib/udev/rules.d/70-phone-backup.rules"
install -Dm644 "$here/$id.desktop" "$tree/usr/share/applications/$id.desktop"
install -Dm644 "$here/$id.metainfo.xml" "$tree/usr/share/metainfo/$id.metainfo.xml"
install -Dm644 "$root/assets/icon.svg" "$tree/usr/share/icons/hicolor/scalable/apps/$id.svg"
for size in 16 32 48 64 128 256; do
  dir="$tree/usr/share/icons/hicolor/${size}x${size}/apps"
  mkdir -p "$dir"
  rsvg-convert --width "$size" --height "$size" "$root/assets/icon.svg" --output "$dir/$id.png"
done
install -Dm644 "$root/LICENSE" "$tree/usr/share/doc/phone-backup/copyright"
install -Dm644 "$root/README.md" "$tree/usr/share/doc/phone-backup/README.md"
# The fonts built into the program, and their licenses.
install -Dm644 "$root/assets/fonts/OFL-Inter.txt" "$tree/usr/share/doc/phone-backup/OFL-Inter.txt"
install -Dm644 "$root/assets/fonts/MIT-Fluent-icons.txt" "$tree/usr/share/doc/phone-backup/MIT-Fluent-icons.txt"
strip --strip-unneeded "$tree/usr/bin/phone-backup"
mkdir -p "$out"
writable="$(find "$tree" -perm /022)"
if [ -n "$writable" ]; then
  echo "These would be installed writable by other accounts:" >&2
  echo "$writable" >&2
  exit 1
fi

# .deb: the same tree with its control file. curl downloads adb and checks for updates;
# xdg-utils opens folders; the display libraries are loaded when the window opens. The rest
# only adds to the app: the file manager's "show in folder", notifications and sounds.
deb="$work/deb"
cp -a "$tree" "$deb"
mkdir -p "$deb/DEBIAN"
size_kb="$(du -sk "$deb/usr" | cut -f1)"
cat > "$deb/DEBIAN/control" <<CONTROL
Package: phone-backup
Version: $package_version
Architecture: amd64
Maintainer: Mitun Manav <238927830+mitunmanav@users.noreply.github.com>
Installed-Size: $size_kb
Depends: libc6 (>= 2.39), curl, xdg-utils, libmtp-common, libegl1, libgl1-mesa-dri, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-egl1
Recommends: dbus-bin | dbus, libnotify-bin, pipewire-bin | pulseaudio-utils | alsa-utils, zenity, xdg-desktop-portal-gtk | xdg-desktop-portal-backend, libdbus-1-3, gnome-keyring | org.freedesktop.secrets, udisks2, fonts-noto-core | fonts-deva
Section: utils
Priority: optional
Homepage: https://phonebackup.oddlybuilt.in
Description: Back up an Android phone to this computer
 Photos, videos, files, contacts, messages, call log and apps, over USB, Wi-Fi or File
 transfer. Restore them, export them, and keep older versions. Free and open source; no
 account, and none of your data is sent online.
CONTROL
# The udev rule takes effect for the next phone plugged in, without a restart, and for a phone
# already plugged in: only devices with USB debugging get a "change" event, which gives the
# person at the computer access, so no other device's plug-in rules run again.
cat > "$deb/DEBIAN/postinst" <<'SCRIPT'
#!/bin/sh
set -e
if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules || true
  udevadm trigger --subsystem-match=usb --property-match='ID_USB_INTERFACES=*:ff4201:*' --action=change || true
fi
SCRIPT
chmod 755 "$deb/DEBIAN/postinst"
dpkg-deb --root-owner-group -Zxz --build "$deb" "$out/phone-backup_${version}_amd64.deb"

# .rpm: the same tree, described by a spec file rpmbuild reads. The package owns its own doc
# folder, so removing it removes the folder too; the other folders belong to the system.
rpmtop="$work/rpm"
mkdir -p "$rpmtop"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
files="$(cd "$tree" && find . -type f | sed 's|^\.||' | sort)"
cat > "$rpmtop/SPECS/phone-backup.spec" <<SPEC
Name: phone-backup
Version: $package_version
Release: 1
Summary: Back up an Android phone to this computer
License: GPL-3.0-or-later
URL: https://phonebackup.oddlybuilt.in
BuildArch: x86_64
AutoReqProv: no
Requires: glibc >= 2.39, curl, xdg-utils, libmtp, libglvnd-egl, mesa-dri-drivers, libxkbcommon, libxkbcommon-x11, libwayland-client, libwayland-egl
Recommends: dbus-tools, libnotify, pipewire-utils, zenity, xdg-desktop-portal-gtk, dbus-libs, (gnome-keyring or kf6-kwallet or keepassxc), udisks2, google-noto-sans-devanagari-vf-fonts

%description
Photos, videos, files, contacts, messages, call log and apps, over USB, Wi-Fi or File
transfer. Restore them, export them, and keep older versions. Free and open source; no
account, and none of your data is sent online.

%install
cp -a "$tree/." %{buildroot}/

%post
if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules || :
  udevadm trigger --subsystem-match=usb --property-match='ID_USB_INTERFACES=*:ff4201:*' --action=change || :
fi

%files
%dir /usr/share/doc/phone-backup
$files
SPEC
rpmbuild --quiet --define "_topdir $rpmtop" --define "_build_id_links none" \
  --define "__strip /bin/true" -bb "$rpmtop/SPECS/phone-backup.spec"
cp "$rpmtop/RPMS/x86_64/phone-backup-$package_version-1.x86_64.rpm" "$out/phone-backup-$version-1.x86_64.rpm"

ls -l "$out"/phone-backup*"$version"*
