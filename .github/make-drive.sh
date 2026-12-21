#!/usr/bin/env bash
# Makes a 2 GB drive of kind $1 from a file and mounts it at $2, as Linux mounts a USB drive:
# owned by the user who runs this. Leaves an empty folder tmp/ on it. The kinds: vfat, exfat,
# ntfs (the kernel's driver where there is one), ntfs-3g (the helper program older systems use),
# btrfs, and btrfs-subvolume, whose tmp/ is a subvolume of its own, as home folders often are.
# For the "Linux drive" jobs in ci.yml; needs sudo.
set -euo pipefail
fs=$1
at=$2
image="${RUNNER_TEMP:-/tmp}/drive-$fs.img"
owner="uid=$(id -u),gid=$(id -g)"

sudo apt-get install -y -q dosfstools exfatprogs ntfs-3g btrfs-progs >/dev/null
truncate -s 2G "$image"
sudo mkdir -p "$at"
case "$fs" in
  vfat)
    mkfs.vfat -F 32 "$image" >/dev/null
    sudo mount -o "loop,$owner,utf8" "$image" "$at"
    ;;
  exfat)
    mkfs.exfat "$image" >/dev/null
    sudo mount -o "loop,$owner" "$image" "$at"
    ;;
  ntfs)
    mkfs.ntfs --quick --force "$image" >/dev/null
    # The kernel's own NTFS driver where the runner has it, as desktops use; else ntfs-3g.
    sudo mount -t ntfs3 -o "loop,$owner" "$image" "$at" 2>/dev/null ||
      sudo mount -t ntfs-3g -o "loop,$owner" "$image" "$at"
    ;;
  ntfs-3g)
    mkfs.ntfs --quick --force "$image" >/dev/null
    sudo mount -t ntfs-3g -o "loop,$owner" "$image" "$at"
    ;;
  btrfs | btrfs-subvolume)
    mkfs.btrfs -q "$image"
    sudo mount -o loop "$image" "$at"
    sudo chown "$(id -u):$(id -g)" "$at"
    ;;
  *)
    echo "::error::Unknown drive kind $fs: use vfat, exfat, ntfs, ntfs-3g, btrfs or btrfs-subvolume."
    exit 1
    ;;
esac
if [ "$fs" = btrfs-subvolume ]; then
  sudo btrfs subvolume create "$at/tmp" >/dev/null
  sudo chown "$(id -u):$(id -g)" "$at/tmp"
else
  mkdir "$at/tmp"
fi
findmnt "$at"
