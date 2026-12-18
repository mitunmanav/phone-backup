#!/usr/bin/env bash
# Makes a 2 GB drive of kind $1 (vfat, exfat, ntfs or btrfs) from a file and mounts it at $2, as
# Linux mounts a USB drive: owned by the user who runs this. Leaves an empty folder tmp/ on it.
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
  btrfs)
    mkfs.btrfs -q "$image"
    sudo mount -o loop "$image" "$at"
    sudo chown "$(id -u):$(id -g)" "$at"
    ;;
  *)
    echo "::error::Unknown drive kind $fs: use vfat, exfat, ntfs or btrfs."
    exit 1
    ;;
esac
mkdir "$at/tmp"
findmnt "$at"
