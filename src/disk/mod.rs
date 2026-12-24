//! Files and folders on this computer: free space, safe names, sizes, the Recycle Bin (the Trash
//! on Linux) and safe writes.
#![expect(
    clippy::disallowed_methods,
    reason = "src/disk is where the plain file writes live, wrapped so the rest of the app cannot leave a half file"
)]

mod bytes;
mod lock;
#[cfg(test)]
pub(crate) mod odd;
mod package;
mod path;
mod settings;
mod staging;
#[cfg(target_os = "linux")]
mod trash;
mod walk;

pub use bytes::Bytes;
pub(crate) use lock::{AtUnlock, at_unlock, computer_name};
pub use lock::{BackupLock, lock_backup};
pub use package::{check_tools_dir_again, is_packaged, state_dir, tool_dirs, tools_dir};
#[cfg(test)]
pub(crate) use path::same_on_windows;
pub use path::{BackupRel, BackupRoot, FORBIDDEN, PhonePath, fit_part, fold_case, refused};
pub use settings::{
    SettingsFile, parse_settings, read_settings, set_settings_aside, write_settings,
};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use staging::drive_flushes;
#[cfg(target_os = "linux")]
pub use staging::flush_drive;
#[cfg(test)]
pub(crate) use staging::{
    After, Killable, Step as WriteStep, at_each_step, count_walk, cut_here, cut_off, every_file,
    fail_at as fail_writes_at, files_holding, opened_under, walks,
};
pub use staging::{
    PREFIX as STAGING_PREFIX, Staged, Unfinished, append_synced, copy_whole, create_copy, delete,
    flush_all, flush_all_open, flush_staged, is_staging, remove_if_stale, remove_stale_staging,
    rename_patiently, reserve, staging_path, stale_staging_note, write_private, write_streamed,
    write_whole,
};
pub(crate) use staging::{count_open, rename_new_folder};
#[cfg(target_os = "linux")]
pub use trash::{NO_TRASH, Trashed, put as move_to_trash, with_home_trash};
pub use walk::{Found, Walk, walk};

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path};

/// Gives the file at `from` a second name `to` (a hard link), never over a file already
/// named `to`. Fails on a drive without hard links (exFAT, FAT32); callers fall back to a copy.
pub fn link(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)
}

/// Bytes the current user may still write on the drive holding `path`.
#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; null pointers skip the other outputs.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

/// Bytes the current user may still write on the drive holding `path`: the blocks free to an
/// ordinary user, not those kept back for the system.
#[cfg(target_os = "linux")]
pub fn free_space(path: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(path).ok()?;
    stat.f_bavail.checked_mul(stat.f_frsize)
}

/// Other systems are only used for tests and development: they do not say.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// The name the drive holding `path` gives its file system (`NTFS`, `FAT32`, `EXFAT`…), in
/// capitals, or None when it does not say. `path` may not exist yet: the nearest folder that
/// does answers for it.
#[cfg(windows)]
fn file_system(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    let at = path.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = at.as_os_str().encode_wide().chain([0]).collect();
    let mut volume = [0u16; 1024];
    let mut kind = [0u16; 64];
    // SAFETY: `wide` is NUL-terminated, each buffer is as long as the length given with it, and
    // the null pointers skip the outputs not wanted.
    let ok = unsafe {
        GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) != 0
            && GetVolumeInformationW(
                volume.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                kind.as_mut_ptr(),
                kind.len() as u32,
            ) != 0
    };
    if !ok {
        return None;
    }
    let end = kind.iter().position(|&c| c == 0).unwrap_or(kind.len());
    Some(String::from_utf16_lossy(&kind[..end]).to_ascii_uppercase())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn file_system(_: &Path) -> Option<String> {
    None
}

/// True when the drive holding `path` is FAT or exFAT: such a drive keeps times in 2-second
/// steps and in local time, which moves an hour when daylight saving starts or ends, and cannot
/// keep a time before 1980. `path` may not exist yet: the nearest folder that does answers for
/// it. A drive that does not say counts as FAT, so its allowances stay.
#[cfg(windows)]
pub fn is_fat(path: &Path) -> bool {
    file_system(path).is_none_or(|kind| kind.contains("FAT"))
}

/// The most a FAT32 drive can hold in one file: 4 GB less one byte.
pub const FAT32_MOST: u64 = 4_294_967_295;

/// True when a drive's file-system name is FAT32 or older FAT, which cannot hold a file of
/// more than `FAT32_MOST` bytes.
#[cfg(any(not(target_os = "linux"), test))]
fn fat_limited(kind: &str) -> bool {
    kind.starts_with("FAT")
}

/// Folders the tests treat as on a FAT32 drive: a temporary folder cannot be on a real one.
/// Only in builds with debug assertions, so the shipped app has no such switch.
#[cfg(debug_assertions)]
static FORCED_FAT32: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// While the value lives, [`is_fat32`] answers true for `folder` and everything in it. Only
/// that folder: tests running at the same time keep their drives' own answers. Dropping it,
/// also when the test panics, ends it.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn force_fat32(folder: &Path) -> ForcedFat32 {
    forced_fat32().push(folder.to_path_buf());
    ForcedFat32(folder.to_path_buf())
}

/// What [`force_fat32`] gives: the folder counts as FAT32 until this is dropped.
#[cfg(debug_assertions)]
#[doc(hidden)]
#[must_use]
pub struct ForcedFat32(std::path::PathBuf);

#[cfg(debug_assertions)]
impl Drop for ForcedFat32 {
    fn drop(&mut self) {
        let mut forced = forced_fat32();
        if let Some(at) = forced.iter().position(|f| *f == self.0) {
            forced.remove(at);
        }
    }
}

#[cfg(debug_assertions)]
fn forced_fat32() -> std::sync::MutexGuard<'static, Vec<std::path::PathBuf>> {
    FORCED_FAT32
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// True when the drive holding `path` is FAT32 or older FAT, which cannot hold a file of more
/// than `FAT32_MOST` bytes. A drive that does not say is not counted: files are left out only
/// when the drive is surely such a FAT drive.
pub fn is_fat32(path: &Path) -> bool {
    #[cfg(debug_assertions)]
    if forced_fat32().iter().any(|f| path.starts_with(f)) {
        return true;
    }
    #[cfg(target_os = "linux")]
    return drive_number(path).is_some_and(fat32_kind);
    #[cfg(not(target_os = "linux"))]
    file_system(path).is_some_and(|kind| fat_limited(&kind))
}

/// FAT12, FAT16 and FAT32 as Linux numbers them (the vfat and msdos drivers).
#[cfg(target_os = "linux")]
const MSDOS: u64 = 0x4d44;
/// The exfat driver in the kernel.
#[cfg(target_os = "linux")]
const EXFAT: u64 = 0x2011_bab0;
/// A drive run by a helper program: exfat-fuse, ntfs-3g and others.
#[cfg(target_os = "linux")]
const FUSE: u64 = 0x6573_5546;
/// NTFS by the ntfs3 driver in the kernel, which gives its own number, and by the older ntfs
/// driver, which gives the one statfs(2) lists.
#[cfg(target_os = "linux")]
const NTFS: [u64; 2] = [0x7366_746e, 0x5346_544e];

/// The number Linux gives the kind of the drive holding `path` (statfs, `f_type`), or None when
/// it cannot be asked. `path` may not exist yet: the nearest folder that does answers for it.
/// A FUSE drive gives the number of the kind it runs, where that is found ([`fuse_kind`]).
#[cfg(target_os = "linux")]
fn drive_number(path: &Path) -> Option<u64> {
    let at = path.ancestors().find(|p| p.exists())?;
    match rustix::fs::statfs(at).ok()?.f_type as u64 {
        FUSE => Some(fuse_kind(at).unwrap_or(FUSE)),
        kind => Some(kind),
    }
}

/// How long a FUSE drive's kind, once found, is taken as known: a backup asks for each file,
/// and finding it reads the system's list of drives. A drive is not swapped for another under
/// one name that fast.
#[cfg(target_os = "linux")]
const FUSE_KIND_KEPT: std::time::Duration = std::time::Duration::from_secs(10);

/// FUSE drives' kinds found lately, by device number: when each was found, and the kind.
#[cfg(target_os = "linux")]
type FuseKinds = std::collections::HashMap<u64, (std::time::Instant, Option<u64>)>;

#[cfg(target_os = "linux")]
static FUSE_KINDS: std::sync::Mutex<Option<FuseKinds>> = std::sync::Mutex::new(None);

/// The number of the kind the FUSE drive holding the folder `at` runs (NTFS, exFAT or FAT), as
/// the kernel's own driver for it gives; None when it is not found. The helper program does not
/// say: the kind comes from the drive's line in /proc/self/mountinfo ([`kind_of_fuse_mount`]).
#[cfg(target_os = "linux")]
fn fuse_kind(at: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let dev = fs::metadata(at).ok()?.dev();
    let mut kinds = FUSE_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    let kinds = kinds.get_or_insert_with(Default::default);
    if let Some((when, kind)) = kinds.get(&dev)
        && when.elapsed() < FUSE_KIND_KEPT
    {
        return *kind;
    }
    let kind = (|| {
        let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
        let real = fs::canonicalize(at).ok()?;
        let number = (rustix::fs::major(dev), rustix::fs::minor(dev));
        kind_of_fuse_mount(&mounts, number, &real, &read_start)
    })();
    kinds.insert(dev, (std::time::Instant::now(), kind));
    kind
}

/// Up to the first `most` bytes of the file at `path`; None when it cannot be read.
#[cfg(target_os = "linux")]
fn read_start(path: &Path, most: u64) -> Option<Vec<u8>> {
    let mut start = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(most)
        .read_to_end(&mut start)
        .ok()?;
    Some(start)
}

/// The kind of the FUSE drive whose device number is `number` and that holds `real` (a path
/// with every link followed), from `mounts`, the text of /proc/self/mountinfo, and `read`, which
/// reads the start of a file. In order: the mount's own type, as `fuseblk.ntfs-3g`; else, for a
/// drive on a disk (`fuseblk`), the kind the system's device manager (udev) found on that disk;
/// else the disk's first sector, or that of the file a loop drive is made from, when they can
/// be read.
#[cfg(target_os = "linux")]
fn kind_of_fuse_mount(
    mounts: &str,
    (major, minor): (u32, u32),
    real: &Path,
    read: &dyn Fn(&Path, u64) -> Option<Vec<u8>>,
) -> Option<u64> {
    let (fstype, source) = mount_of(mounts, &format!("{major}:{minor}"), real)?;
    let (base, subtype) = fstype.split_once('.').unwrap_or((&fstype, ""));
    if let Some(kind) = kind_named(subtype) {
        return Some(kind);
    }
    if base != "fuseblk" {
        return None;
    }
    let udev = read(
        Path::new(&format!("/run/udev/data/b{major}:{minor}")),
        64 * 1024,
    )
    .and_then(|text| {
        String::from_utf8_lossy(&text)
            .lines()
            .find_map(|l| l.strip_prefix("E:ID_FS_TYPE=").and_then(kind_named))
    });
    let loop_file = || {
        let named = read(
            Path::new(&format!("/sys/dev/block/{major}:{minor}/loop/backing_file")),
            4096,
        )?;
        let named = String::from_utf8(named).ok()?;
        read(Path::new(named.trim_end_matches('\n')), 512)
    };
    udev.or_else(|| {
        let sector = match source.starts_with("/dev/") {
            true => read(Path::new(&source), 512),
            false => None,
        };
        sector.or_else(loop_file).and_then(|s| kind_of_sector(&s))
    })
}

/// The type and the source of the drive in `mounts` (the text of /proc/self/mountinfo) whose
/// device number is `number` (`major:minor`) and that holds `real`: of those with that number,
/// the one mounted on the longest folder above `real`, else the last listed.
#[cfg(target_os = "linux")]
fn mount_of(mounts: &str, number: &str, real: &Path) -> Option<(String, String)> {
    let mut found: Option<(usize, String, String)> = None;
    for line in mounts.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let (Some(&dev), Some(&point)) = (fields.get(2), fields.get(4)) else {
            continue;
        };
        let after = fields.iter().position(|f| *f == "-").map(|at| at + 1);
        let (Some(fstype), Some(source)) = (
            after.and_then(|at| fields.get(at)),
            after.and_then(|at| fields.get(at + 1)),
        ) else {
            continue;
        };
        if dev != number {
            continue;
        }
        let point = unescaped(point);
        let depth = match real.starts_with(&point) {
            true => point.len(),
            false => 0,
        };
        if found.as_ref().is_none_or(|(best, ..)| depth >= *best) {
            found = Some((depth, fstype.to_string(), unescaped(source)));
        }
    }
    found.map(|(_, fstype, source)| (fstype, source))
}

/// A path as /proc/self/mountinfo writes it, with a space, tab, line end or backslash as `\`
/// and three octal digits, made plain again.
#[cfg(target_os = "linux")]
fn unescaped(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let code = bytes
            .get(i + 1..i + 4)
            .filter(|d| b == b'\\' && d.iter().all(|c| (b'0'..=b'7').contains(c)))
            .and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
        match code {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The number of the kind a FUSE helper program or the device manager names (`ntfs`,
/// `ntfs-3g`, `lowntfs-3g`, `exfat`, `vfat`…); None for any other.
#[cfg(target_os = "linux")]
fn kind_named(name: &str) -> Option<u64> {
    let name = name.trim().to_ascii_lowercase();
    if name.contains("ntfs") {
        Some(NTFS[0])
    } else if name.contains("exfat") {
        Some(EXFAT)
    } else if ["vfat", "msdos", "fat", "fat32", "fusefat"].contains(&name.as_str()) {
        Some(MSDOS)
    } else {
        None
    }
}

/// The kind of drive whose first sector is `sector`: NTFS and exFAT name themselves at byte 3,
/// FAT32 at byte 82 and older FAT at byte 54.
#[cfg(target_os = "linux")]
fn kind_of_sector(sector: &[u8]) -> Option<u64> {
    let at = |from: usize, word: &[u8]| sector.get(from..from + word.len()) == Some(word);
    if at(3, b"NTFS    ") {
        Some(NTFS[0])
    } else if at(3, b"EXFAT   ") {
        Some(EXFAT)
    } else if at(82, b"FAT32   ") || at(54, b"FAT1") {
        Some(MSDOS)
    } else {
        None
    }
}

/// True when the drive holding `path` is FAT or exFAT, as on Windows. Linux names the kind of
/// drive by a number (statfs). A drive run by a helper program (FUSE: exFAT and NTFS drives on
/// older systems) counts as the kind it runs; one whose kind is not found counts as FAT, as does
/// a drive that cannot be asked: its allowances stay.
#[cfg(target_os = "linux")]
pub fn is_fat(path: &Path) -> bool {
    drive_number(path).is_none_or(fat_kind)
}

/// True for the number Linux gives a FAT or exFAT drive, or a FUSE drive, which does not say.
#[cfg(target_os = "linux")]
fn fat_kind(kind: u64) -> bool {
    [MSDOS, EXFAT, FUSE].contains(&kind)
}

/// True when the drive holding `path` takes two names that differ only in letter case for one
/// file: every drive on Windows, as the app has always counted them. On Linux FAT and exFAT do,
/// and a FUSE drive, which does not say its kind and may be exFAT, counts as one; ext4, btrfs,
/// XFS and NTFS, which Linux keeps apart by case, do not, nor a drive that does not say.
pub fn ignores_case(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return drive_number(path).is_some_and(case_blind_kind);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        cfg!(windows)
    }
}

/// True for the number Linux gives a drive that ignores letter case in names (see
/// [`ignores_case`]).
#[cfg(target_os = "linux")]
fn case_blind_kind(kind: u64) -> bool {
    [MSDOS, EXFAT, FUSE].contains(&kind)
}

/// True for the number Linux gives a FAT32 or older FAT drive, the only kind that cannot hold a
/// file of more than `FAT32_MOST` bytes. exFAT and NTFS can, and a FUSE drive does not say
/// which kind it is, so it is not counted.
#[cfg(target_os = "linux")]
fn fat32_kind(kind: u64) -> bool {
    kind == MSDOS
}

/// Other systems are only used for tests and development: their drives keep exact times.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn is_fat(_: &Path) -> bool {
    false
}

/// How many files to flush at once ([`flush_all`]) on the drive holding `path`. A drive inside
/// the computer with no seek penalty, an NVMe or SATA SSD, flushes several at once in a
/// fraction of the time one by one takes (`cargo speed`, `psync`). Anything else gets one at a
/// time, as before: a hard drive, a USB drive or memory card, or a drive that does not say what
/// it is. Several at once were not measured on those.
pub fn flush_threads(path: &Path) -> usize {
    if internal_ssd(path) { SSD_FLUSHES } else { 1 }
}

/// How many files to read at once on the drive holding `path`, as Verify reads a backup. An
/// internal SSD reads small files faster on more threads (`cargo speed`, `floor` and `verify`);
/// anything else gets four, as before: a spinning drive slows down when many files are read
/// at once.
pub fn read_threads(path: &Path) -> usize {
    if internal_ssd(path) {
        std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, SSD_READS))
    } else {
        4
    }
}

/// The most files read at once on an internal SSD.
const SSD_READS: usize = 16;

/// Files flushed at once on an internal SSD, chosen from `psync` timings on NVMe.
const SSD_FLUSHES: usize = 16;

/// True when the drive holding `path` (or the nearest folder of it that exists) says it is inside
/// the computer, on NVMe, SATA, SAS or RAID, not removable, and has no seek penalty.
#[cfg(windows)]
fn internal_ssd(path: &Path) -> bool {
    use std::mem::offset_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeNvme, BusTypeRAID, BusTypeSas, BusTypeSata, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetVolumePathNameW,
    };
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, STORAGE_DEVICE_DESCRIPTOR, StorageDeviceProperty,
        StorageDeviceSeekPenaltyProperty,
    };
    let Some(at) = path.ancestors().find(|p| p.exists()) else {
        return false;
    };
    let wide: Vec<u16> = at.as_os_str().encode_wide().chain([0]).collect();
    let mut volume = [0u16; 1024];
    // SAFETY: `wide` is NUL-terminated and `volume` is as long as the length given with it.
    let found =
        unsafe { GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) };
    if found == 0 {
        return false;
    }
    let end = volume.iter().position(|&c| c == 0).unwrap_or(volume.len());
    let volume = String::from_utf16_lossy(volume.get(..end).unwrap_or_default());
    // Only a drive letter names its device simply, as `\\.\C:`; a folder a drive is mounted on
    // does not, and counts as a drive that does not say.
    let Some(letter) = volume
        .strip_suffix('\\')
        .filter(|v| v.len() == 2 && v.ends_with(':'))
    else {
        return false;
    };
    // Asking a drive what it is needs no access to its data, nor an administrator.
    let Ok(device) = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(format!(r"\\.\{letter}"))
    else {
        return false;
    };
    let said = || -> Option<bool> {
        let seek = storage_property(&device, StorageDeviceSeekPenaltyProperty)?;
        let penalty = *seek.get(offset_of!(
            DEVICE_SEEK_PENALTY_DESCRIPTOR,
            IncursSeekPenalty
        ))?;
        let about = storage_property(&device, StorageDeviceProperty)?;
        let removable = *about.get(offset_of!(STORAGE_DEVICE_DESCRIPTOR, RemovableMedia))?;
        let bus = offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
        let bus = i32::from_ne_bytes(about.get(bus..bus + 4)?.try_into().ok()?);
        Some(
            penalty == 0
                && removable == 0
                && [BusTypeNvme, BusTypeSata, BusTypeSas, BusTypeRAID].contains(&bus),
        )
    };
    said().unwrap_or(false)
}

/// What the drive `device` answers to a standard query for its property `id`, as bytes: the
/// descriptor Windows documents for it. None when it does not answer.
#[cfg(windows)]
fn storage_property(
    device: &fs::File,
    id: windows_sys::Win32::System::Ioctl::STORAGE_PROPERTY_ID,
) -> Option<Vec<u8>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
    };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // Room for the descriptor and the text that may follow it.
    let mut out = vec![0u8; 1024];
    let mut returned = 0u32;
    // SAFETY: the handle is open; `query`, `out` and `returned` outlive the call, and each
    // buffer's length is given with it. The call is not overlapped.
    let ok = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            out.as_mut_ptr().cast(),
            out.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    out.truncate(returned as usize);
    Some(out)
}

/// True when the drive holding `path` (or the nearest folder of it that exists) is inside the
/// computer, not removable and does not spin, as the system describes it in /sys. A drive the
/// system does not describe there, such as a btrfs volume or a network share, counts as one that
/// does not say.
#[cfg(target_os = "linux")]
fn internal_ssd(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(dev) = path
        .ancestors()
        .find_map(|p| fs::metadata(p).ok())
        .map(|m| m.dev())
    else {
        return false;
    };
    let (major, minor) = (rustix::fs::major(dev), rustix::fs::minor(dev));
    block_is_internal_ssd(
        &Path::new("/sys/dev/block").join(format!("{major}:{minor}")),
        0,
    )
}

/// True when the block device whose folder in /sys is `block` (or a link to it) is an internal
/// SSD. A partition answers for its disk; a drive made of others (LVM, an encrypted drive, RAID)
/// only when every drive under it is one, at most `UNDER_MOST` levels down.
#[cfg(target_os = "linux")]
fn block_is_internal_ssd(block: &Path, depth: usize) -> bool {
    const UNDER_MOST: usize = 4;
    let Ok(real) = block.canonicalize() else {
        return false;
    };
    let disk = match real.join("partition").exists() {
        true => real.parent().unwrap_or(&real),
        false => &real,
    };
    let under: Vec<std::path::PathBuf> = fs::read_dir(disk.join("slaves"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    if !under.is_empty() {
        return depth < UNDER_MOST && under.iter().all(|u| block_is_internal_ssd(u, depth + 1));
    }
    // USB drives and memory cards sit under their bus; memory drives (zram, loop) are virtual.
    let outside = disk.components().any(|c| {
        let c = c.as_os_str().to_string_lossy();
        c == "virtual" || c == "mmc_host" || c.starts_with("usb")
    });
    let says = |name: &str| fs::read_to_string(disk.join(name)).is_ok_and(|t| t.trim() == "0");
    !outside && says("queue/rotational") && says("removable")
}

/// Other systems are only used for tests and development: one at a time, as a drive that does
/// not say.
#[cfg(not(any(windows, target_os = "linux")))]
fn internal_ssd(_: &Path) -> bool {
    false
}

/// Room a backup leaves free on the computer's drive, so Windows itself is not left with a full
/// disk.
pub const SPARE: u64 = 200_000_000;

/// True when `needed` more bytes can be written and still leave `SPARE` free. A drive that did
/// not say how much is `free` is not refused.
pub fn fits(needed: u64, free: Option<u64>) -> bool {
    free.is_none_or(|free| needed.saturating_add(SPARE) <= free)
}

/// Free room for `path`, which may not exist yet: the nearest folder that does answers for it.
pub fn free_on(path: &Path) -> Option<u64> {
    path.ancestors().find_map(free_space)
}

/// Most UTF-16 units `safe_name` gives, leaving room under Windows' 255 for " (2)" and the like.
/// On Linux it is bytes too: see [`NameCount`].
const NAME_MOST: usize = 240;

/// Most a name may grow after `safe_name` made it: the app's own endings, such as " (kept)",
/// " (2)" and `.pbenc`.
#[cfg(test)]
const NAME_GROWS: usize = 15;

/// How a drive counts the length of a name against its most, 255. Windows and its drives (NTFS,
/// FAT, exFAT) count UTF-16 units. The drives Linux keeps its own files on (ext4, btrfs, XFS)
/// count bytes, and a letter of Hindi or Chinese is three bytes, but one unit: there bytes are
/// counted, which are never fewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameCount {
    Utf16,
    Bytes,
}

impl NameCount {
    /// How this system's own drives count.
    pub const HERE: NameCount = if cfg!(target_os = "linux") {
        NameCount::Bytes
    } else {
        NameCount::Utf16
    };
}

/// How the drive holding `path` counts a name: as Windows does on Windows. On Linux a drive
/// Windows can also use (FAT, exFAT, NTFS, or a FUSE drive, which runs exFAT and NTFS on older
/// systems) counts as Windows does, so both systems cut a long name in the same place and find
/// the same copy; any other drive, or one that does not say, counts bytes.
pub fn name_count(path: &Path) -> NameCount {
    #[cfg(target_os = "linux")]
    return drive_number(path).map_or(NameCount::Bytes, count_of_kind);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        NameCount::HERE
    }
}

/// How a drive of the kind Linux numbers `kind` counts a name.
#[cfg(target_os = "linux")]
fn count_of_kind(kind: u64) -> NameCount {
    match [MSDOS, EXFAT, FUSE].contains(&kind) || NTFS.contains(&kind) {
        true => NameCount::Utf16,
        false => NameCount::Bytes,
    }
}

/// How long `name` is, as `count` counts.
fn name_len(name: &str, count: NameCount) -> usize {
    match count {
        NameCount::Bytes => name.len(),
        NameCount::Utf16 => name.encode_utf16().count(),
    }
}

/// How much one letter adds to [`name_len`].
fn letter_len(c: char, count: NameCount) -> usize {
    match count {
        NameCount::Bytes => c.len_utf8(),
        NameCount::Utf16 => c.len_utf16(),
    }
}

/// Makes a phone file name legal on Windows: no character in [`FORBIDDEN`], no trailing dot or
/// space, no device names such as CON, NUL, COM1 or CONIN$, and short enough that Windows can
/// create it, and this system's own drives too.
pub fn safe_name(name: &str) -> String {
    safe_name_on(name, NameCount::HERE)
}

/// [`safe_name`] for a drive that counts a name's length as `count` does ([`name_count`]).
pub fn safe_name_on(name: &str, count: NameCount) -> String {
    let s: String = name
        .chars()
        .map(|c| if refused(c) { '_' } else { c })
        .collect();
    let mut s = no_trailing_dot(shortened(s, count));
    if is_device_name(&s) || s.is_empty() {
        s.insert(0, '_');
        // The `_` may take a long name one past the most: cut it again.
        s = no_trailing_dot(shortened(s, count));
    }
    s
}

/// `name` with a trailing dot or space, which Windows drops, turned into `_`.
fn no_trailing_dot(name: String) -> String {
    if name.ends_with(['.', ' ']) {
        name.trim_end_matches(['.', ' ']).to_string() + "_"
    } else {
        name
    }
}

/// True for a name Windows takes for a device, such as CON, NUL, COM1 or CONIN$, with any
/// extension: "nul.txt" and "CON .txt" are devices too, as Windows drops the spaces before the
/// dot.
pub fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    // No device name is longer than 7 letters, and capitals are never fewer letters: most names
    // are told apart here, without a copy in capitals.
    if stem.chars().count() > 7 {
        return false;
    }
    let stem = stem.to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut c = n.chars();
            matches!((c.next(), c.next()), (Some(d), None) if d.is_ascii_digit() || "¹²³".contains(d))
        })
    };
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || numbered("COM")
        || numbered("LPT")
}

/// `name` cut to `NAME_MOST` as `count` counts, keeping a short extension.
fn shortened(name: String, count: NameCount) -> String {
    if name_len(&name, count) <= NAME_MOST {
        return name;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && name_len(ext, count) <= 16 => {
            (stem, format!(".{ext}"))
        }
        _ => (name.as_str(), String::new()),
    };
    let mut room = NAME_MOST - name_len(&ext, count);
    let mut out: String = stem
        .chars()
        .take_while(|c| {
            let fits = letter_len(*c, count) <= room;
            room = room.saturating_sub(letter_len(*c, count));
            fits
        })
        .collect();
    out.push_str(&ext);
    out
}

/// True when `path` lies inside `root` and no part of it below `root`, `path` itself included,
/// is a symbolic link, a Windows junction or a mount point: opening `path` then reads
/// a file inside `root`. `root` and the folders above it are not looked at, so a backup kept
/// in a linked folder is still read. A part that is not there counts as no link; opening it
/// then fails on its own.
pub fn no_link_below(root: &Path, path: &Path) -> bool {
    let Ok(below) = path.strip_prefix(root) else {
        return false;
    };
    below
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        && path
            .ancestors()
            .take_while(|p| *p != root)
            .all(|p| !is_link(p))
}

/// True when `path` is a link: on Windows a symbolic link, a junction or a mount point. Rust
/// counts there only reparse points whose tag is a "name surrogate", one that points at another
/// place; a file OneDrive keeps in the cloud is a reparse point too, but no link. Not there, or
/// unreadable: false.
pub fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Why a copy was not written to `path` in the backup `root`: a folder on the way, or the
/// file's own place, is a link or junction, so writing there would reach somewhere else.
/// Ok when nothing on the way is a link.
pub fn no_link_to_write(root: &Path, path: &Path) -> Result<(), String> {
    if no_link_below(root, path) {
        Ok(())
    } else {
        Err(LINK_IN_THE_WAY.into())
    }
}

/// What [`no_link_to_write`] says of a copy with a link in its way.
pub const LINK_IN_THE_WAY: &str = concat!(
    crate::a_link!(),
    " is in its way in the backup folder, so it was not copied"
);

/// Why a file below the backup folder was not opened: a link on its way.
const LINK_ON_THE_WAY: &str = concat!(crate::a_link!(), " is on its way");

/// True when `path` lies inside `root` and climbs out nowhere on the way: the part of
/// [`no_link_below`] that looks at the path's words, not at the drive.
pub fn plainly_below(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|below| {
        below
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    })
}

/// Opens `path`, a file below `root`, to read, refusing a link or junction on the way. The
/// file is opened without following a link, and the folders are looked at again once it is
/// open, so a link swapped in after the first look is refused too.
pub fn open_inside(root: &Path, path: &Path) -> io::Result<fs::File> {
    let refused = || io::Error::other(LINK_ON_THE_WAY);
    if !no_link_below(root, path) {
        return Err(refused());
    }
    let file = open_no_follow(path)?;
    if !no_link_below(root, path) {
        return Err(refused());
    }
    Ok(file)
}
/// Opens many files below one `root` to read, refusing a link or junction on the way, as
/// [`open_inside`] does, at a fraction of its cost (`cargo speed`, `verify`). Each folder on the
/// way is looked at once, not twice for every file in it. Once a file is open, the path the system
/// reached it by is compared with the one asked for, under the path it gives for `root`: a link
/// swapped in after its folder was looked at leads elsewhere, so it is refused too. A file whose
/// path does not compare, or whose folders were not all link-free, is looked at the slow way,
/// as `open_inside` looks.
pub struct Inside<'a> {
    root: &'a Path,
    /// The path the system gives for `root` itself, links followed, through [`as_compared`]; None
    /// when it gave none, and every file is then looked at the slow way.
    real_root: Option<String>,
    /// True when the drive of `root` ignores letter case ([`ignores_case`]): the system may then
    /// give a path in the case it first met it in, not the one asked for.
    fold: bool,
    /// Folders below `root` already looked at, and whether each is free of links.
    folders: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, bool>>,
}

impl<'a> Inside<'a> {
    pub fn new(root: &'a Path) -> Inside<'a> {
        let fold = ignores_case(root);
        Inside {
            root,
            real_root: open_folder(root)
                .and_then(|dir| real_path(&dir))
                .map(|p| as_compared(&p, fold)),
            fold,
            folders: Default::default(),
        }
    }

    /// The folder every file is opened below.
    pub fn root(&self) -> &'a Path {
        self.root
    }

    /// Opens `path`, a file below the root, to read: Err when a link or junction is on its way.
    pub fn open(&self, path: &Path) -> io::Result<fs::File> {
        let Ok(below) = path.strip_prefix(self.root) else {
            return open_inside(self.root, path);
        };
        let plain = below
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        if !plain || !path.parent().is_some_and(|dir| self.folder_free(dir)) {
            return open_inside(self.root, path);
        }
        let file = open_no_follow(path)?;
        let reached = self.real_root.as_ref().zip(real_path(&file));
        match reached {
            Some((root, real))
                if as_compared(&real, self.fold) == below_root(root, below, self.fold) =>
            {
                Ok(file)
            }
            // Reached elsewhere: refused even when the folders look free now, since a link
            // swapped in for the open may be gone again.
            Some(_) => Err(io::Error::other(LINK_ON_THE_WAY)),
            // Not known where: the folders are looked at again, as by open_inside.
            None if no_link_below(self.root, path) => Ok(file),
            None => Err(io::Error::other(LINK_ON_THE_WAY)),
        }
    }

    /// True when no folder from the root down to `dir` is a link, looking at each only once.
    fn folder_free(&self, dir: &Path) -> bool {
        dir.ancestors().take_while(|p| *p != self.root).all(|p| {
            let known = self
                .folders
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(p)
                .copied();
            known.unwrap_or_else(|| {
                let free = !is_link(p);
                self.folders
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(p.to_path_buf(), free);
                free
            })
        })
    }
}

/// `below` under `root`, a path [`real_path`] gave and [`as_compared`] made comparable, as
/// `real_path` would give it.
fn below_root(root: &str, below: &Path, fold: bool) -> String {
    let sep = std::path::MAIN_SEPARATOR;
    let mut out = root.trim_end_matches(sep).to_string();
    for part in below.components() {
        out.push(sep);
        out.push_str(&as_compared(&part.as_os_str().to_string_lossy(), fold));
    }
    out
}

/// The path Windows reached the open file or folder `file` by, every link on the way followed:
/// the same file through a junction gives the junction's target. None when it does not say.
#[cfg(windows)]
fn real_path(file: &fs::File) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_OPENED, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
    };
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: the handle is open while `file` is borrowed, and `buf` is as long as said.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_OPENED | VOLUME_NAME_DOS,
            )
        } as usize;
        match n {
            0 => return None,
            n if n < buf.len() => return String::from_utf16(buf.get(..n)?).ok(),
            // Too short: n is the length needed, with its ending zero.
            n => buf.resize(n, 0),
        }
    }
}

/// The folder `path` opened just to ask about it, links followed. None when it cannot be.
#[cfg(windows)]
fn open_folder(path: &Path) -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()
}

#[cfg(not(windows))]
fn open_folder(path: &Path) -> Option<fs::File> {
    fs::File::open(path).ok()
}

/// The path Linux keeps for the open file or folder `file`, every link on the way followed, as
/// /proc/self/fd shows it. None when it does not say, or the path is not valid UTF-8.
#[cfg(target_os = "linux")]
fn real_path(file: &fs::File) -> Option<String> {
    use std::os::fd::AsRawFd;
    let shown = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
    // A file deleted since it was opened is shown with " (deleted)" after its path.
    shown
        .into_os_string()
        .into_string()
        .ok()
        .filter(|p| p.starts_with('/'))
}

/// Elsewhere, where only tests run, the folders are always looked at again.
#[cfg(not(any(windows, target_os = "linux")))]
fn real_path(_: &fs::File) -> Option<String> {
    None
}

/// `path` as it is compared with another: case folded ([`fold_case`]) when `fold`, on a drive
/// that ignores case ([`ignores_case`]: every drive on Windows), as it is elsewhere, where
/// `Photos` and `photos` are two folders.
fn as_compared(path: &str, fold: bool) -> String {
    match fold {
        true => fold_case(path),
        false => path.to_string(),
    }
}

/// Opens the file at `path` to read, but not through a link: Err when `path` is one.
#[cfg(windows)]
fn open_no_follow(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(file);
    }
    if meta.file_type().is_symlink() {
        return Err(io::Error::other("the file is a link"));
    }
    // A reparse point that is no link, such as a file OneDrive keeps in the cloud: opened the
    // ordinary way, so the system fetches what it holds.
    reopen_same(&file, || fs::File::open(path))
}

/// Opens the file again with `reopen` while `first` is still held, and keeps the new handle
/// only when it is the very same file (the same volume and file number), so a link swapped in
/// between the two opens is refused.
#[cfg(windows)]
fn reopen_same(
    first: &fs::File,
    reopen: impl FnOnce() -> io::Result<fs::File>,
) -> io::Result<fs::File> {
    let second = reopen()?;
    if open_file_id(first)? != open_file_id(&second)? {
        return Err(io::Error::other("the file changed while it was opened"));
    }
    Ok(second)
}

/// The volume serial number and the file number of an open file: one pair per file on the
/// computer.
#[cfg(windows)]
fn open_file_id(file: &fs::File) -> io::Result<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: all zeros is a valid value of this plain struct of numbers.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for as long as `file` is borrowed; `info` outlives the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((info.dwVolumeSerialNumber, index))
}

/// Opens the file at `path` to read, but not through a link: Err when `path` is one, also
/// when it became one while it was being opened.
#[cfg(not(windows))]
fn open_no_follow(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::MetadataExt;
    let file = fs::File::open(path)?;
    let (opened, there) = (file.metadata()?, fs::symlink_metadata(path)?);
    if there.file_type().is_symlink() || (opened.dev(), opened.ino()) != (there.dev(), there.ino())
    {
        return Err(io::Error::other("the file is a link"));
    }
    Ok(file)
}

/// Opens a log file of this app's own at `path` to add to, made if it is not there. Off Windows
/// it sits in a folder other users share, so it is made readable by this user alone, and a link
/// or any other file someone else put at `path` is refused rather than written through.
#[cfg(not(windows))]
pub fn open_own_log(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let made = fs::OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(0o600)
        .open(path);
    let file = match made {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // Only a plain file is opened, so a pipe left there cannot hold the app up.
            if !is_plain_file(path) {
                return Err(io::Error::other("the log's place holds something else"));
            }
            fs::OpenOptions::new().append(true).open(path)?
        }
        other => other?,
    };
    let (opened, there) = (file.metadata()?, fs::symlink_metadata(path)?);
    let same = (opened.dev(), opened.ino()) == (there.dev(), there.ino());
    // One name only, so no other file is reached through a second name, and this user's own.
    let own = opened.nlink() == 1 && opened.mode() & 0o077 == 0;
    if there.file_type().is_symlink() || !same || !opened.is_file() || !own {
        return Err(io::Error::other("the log's place holds something else"));
    }
    Ok(file)
}

/// On Windows the temporary folder is the user's own.
#[cfg(windows)]
pub fn open_own_log(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().create(true).append(true).open(path)
}

/// True when `path` is a file itself, not a link to one.
pub fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

/// True when `path` is a folder itself, not a link or junction to one.
pub fn is_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

/// True while process `pid` runs on this computer. A process this user may not look at
/// counts as running, so its files are left alone.
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked before use and closed once; `code` outlives the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let running = GetExitCodeProcess(handle, &mut code) == 0 || code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        running
    }
}

/// True while process `pid` runs on this computer. A system without `/proc` cannot say, and
/// then every process counts as running, so nothing of another's is removed.
#[cfg(not(windows))]
pub fn process_alive(pid: u32) -> bool {
    let proc = Path::new("/proc");
    !proc.join("self").exists() || proc.join(pid.to_string()).exists()
}

/// When process `pid` was started, by this computer's clock then. None when it is not there, may
/// not be looked at or does not say.
#[cfg(windows)]
pub(crate) fn process_started(pid: u32) -> Option<std::time::SystemTime> {
    use std::time::{Duration, UNIX_EPOCH};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut started, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is checked before use and closed once; the times outlive the call.
    let ok = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let ok = GetProcessTimes(handle, &mut started, &mut ended, &mut kernel, &mut user);
        CloseHandle(handle);
        ok
    };
    // FILETIME counts 100 ns steps from 1601.
    let steps = u64::from(started.dwHighDateTime) << 32 | u64::from(started.dwLowDateTime);
    let since_1601 = Duration::from_micros(steps / 10);
    let since_1970 = since_1601.checked_sub(Duration::from_secs(11_644_473_600))?;
    (ok != 0).then(|| UNIX_EPOCH.checked_add(since_1970))?
}

/// Never known here: Linux gives it in ticks since the computer was started, which cannot be
/// set beside a file's time for certain once the clock was changed.
#[cfg(not(windows))]
pub(crate) fn process_started(_pid: u32) -> Option<std::time::SystemTime> {
    None
}

/// Total bytes of the files in a folder and the folders inside it. Stop ends the walk early,
/// with the bytes counted so far.
pub fn folder_size(path: &Path) -> u64 {
    // A list of folders still to read rather than a call per level, so a very deep folder tree
    // cannot use up the stack.
    let mut folders = vec![path.to_path_buf()];
    let mut total: u64 = 0;
    while let Some(folder) = folders.pop() {
        if crate::job::stopped() {
            break;
        }
        for e in fs::read_dir(&folder).into_iter().flatten().flatten() {
            // DirEntry metadata does not follow links, so a link cannot loop the walk.
            match e.metadata() {
                Ok(m) if m.is_dir() => folders.push(e.path()),
                Ok(m) => total = total.saturating_add(m.len()),
                Err(_) => {}
            }
        }
    }
    total
}

#[cfg(windows)]
pub fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    // A list of paths that ends with two NULs.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_WANTNUKEWARNING
            | FOF_SILENT
            | FOF_NOERRORUI) as u16,
        ..Default::default()
    };
    // SAFETY: `from` is double-NUL-terminated and outlives the call; the other pointers are null.
    let code = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted != 0 {
        Err("You chose to keep it, so the backup was not deleted.".into())
    } else if code != 0 {
        Err(format!(
            "Windows could not delete {} (code {code}). Close any window showing files from it and try again.",
            path.display()
        ))
    } else {
        Ok(())
    }
}

/// `path` as a `file://` address, as the desktop's file manager takes it: every byte but letters,
/// digits, `/` and `-_.~` written as `%XX`, so no comma or space is left in it.
#[cfg(target_os = "linux")]
pub fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    format!("file://{}", trash::encode(path.as_os_str().as_bytes()))
}

/// Moves `path` to the Trash, home or the drive's own. When it cannot go there it is left as it
/// is: never deleted for good.
#[cfg(target_os = "linux")]
pub fn recycle(path: &Path) -> Result<(), String> {
    trash::put(path).map(|_| ())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn recycle(_: &Path) -> Result<(), String> {
    Err("Deleting backups works on Windows and Linux only.".into())
}

/// Opens `path` so that, on Windows, no other program can change, move or delete it until the
/// returned file is closed; it can still be read.
pub fn hold(path: &Path) -> io::Result<fs::File> {
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only: others may read, but not write or delete.
        open.share_mode(1);
    }
    open.open(path)
}

/// What tells one file from another, whatever its names: two hard links to one file give the
/// same answer, two copies do not. A link at `path` is not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    drive: u64,
    file: u64,
}

/// The [`FileId`] of the file at `path`: device and inode number.
#[cfg(not(windows))]
pub fn file_id(path: &Path) -> io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path)?;
    Ok(FileId {
        drive: meta.dev(),
        file: meta.ino(),
    })
}

/// The [`FileId`] of the file at `path`: volume serial number and file index.
#[cfg(windows)]
pub fn file_id(path: &Path) -> io::Result<FileId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, GetFileInformationByHandle,
    };
    // Only its details are read, and others may read, write or delete it meanwhile.
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(7)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is valid (plain numbers).
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the whole call and `info` outlives it.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileId {
        drive: u64::from(info.dwVolumeSerialNumber),
        file: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

/// True when both files hold the same bytes.
pub fn same_file(a: &Path, b: &Path) -> bool {
    use std::io::BufReader;
    let (Ok(fa), Ok(fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    // Two sizes that could not be read are not known to match: the bytes decide.
    if let (Ok(x), Ok(y)) = (fa.metadata(), fb.metadata())
        && x.len() != y.len()
    {
        return false;
    }
    same_bytes(BufReader::new(fa), BufReader::new(fb))
}

/// True when `a` and `b` give the same bytes to their ends.
fn same_bytes(mut a: impl Read, mut b: impl Read) -> bool {
    let (mut ba, mut bb) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let Ok(n) = a.read(&mut ba) else {
            return false;
        };
        if n == 0 {
            return b.read(&mut bb[..1]).is_ok_and(|m| m == 0);
        }
        if b.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// A time long ago, given to a file to see whether it is saved again. For the tests: not 1970, as
/// FAT and exFAT drives keep no time before 1980.
#[cfg(test)]
pub(crate) fn long_ago() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)
}

/// Makes `link` a link to the folder `to`: a junction on Windows. For the tests.
#[cfg(test)]
pub(crate) fn link_folder(to: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    #[cfg(target_os = "linux")]
    use std::path::PathBuf;

    #[cfg(windows)]
    #[test]
    fn a_process_says_when_it_was_started() {
        let before = std::time::SystemTime::now();
        let mut other = std::process::Command::new("cmd")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (theirs, mine) = (
            process_started(other.id()),
            process_started(std::process::id()),
        );
        let _ = other.kill();
        let _ = other.wait();

        assert!(mine.unwrap() <= before);
        // Windows' clock moves in steps.
        let step = std::time::Duration::from_millis(30);
        assert!(theirs.unwrap() + step >= before);
        assert!(theirs.unwrap() <= std::time::SystemTime::now() + step);
        // The number Windows never gives a process a program can open.
        assert_eq!(process_started(0), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_swapped_in_between_two_opens_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let first = fs::File::open(&a).unwrap();
        assert!(reopen_same(&first, || fs::File::open(&b)).is_err());
        assert!(reopen_same(&first, || fs::File::open(&a)).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_log_is_made_for_this_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("a.log");
        drop(open_own_log(&log).unwrap());
        assert_eq!(
            fs::metadata(&log).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Opened again, it is added to.
        assert!(open_own_log(&log).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_planted_where_the_log_goes_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let (log, target) = (dir.path().join("a.log"), dir.path().join("other"));
        std::os::unix::fs::symlink(&target, &log).unwrap();
        assert!(open_own_log(&log).is_err());
        assert!(!target.exists(), "the link was followed");
        fs::File::create(&target).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(open_own_log(&log).is_err());
        let other = dir.path().join("b.log");
        fs::hard_link(&target, &other).unwrap();
        assert!(open_own_log(&other).is_err());
    }

    #[test]
    fn a_copy_fits_only_with_room_to_spare() {
        assert!(fits(1_000, Some(SPARE + 1_000)));
        assert!(!fits(1_001, Some(SPARE + 1_000)));
        assert!(!fits(1, Some(0)));
        // A drive that does not say how much is free is not refused.
        assert!(fits(u64::MAX, None));
    }

    #[test]
    fn makes_windows_safe_names() {
        let cases = [
            ("photo.jpg", "photo.jpg"),
            ("a:b?c*.txt", "a_b_c_.txt"),
            ("tab\there", "tab_here"),
            ("ends with dot.", "ends with dot_"),
            ("ends with space ", "ends with space_"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("COM1", "_COM1"),
            ("lpt9.log", "_lpt9.log"),
            ("COM¹", "_COM¹"),
            ("LPT³.txt", "_LPT³.txt"),
            ("CONIN$", "_CONIN$"),
            ("conout$.txt", "_conout$.txt"),
            ("CON .txt", "_CON .txt"),
            ("aux  .log", "_aux  .log"),
            ("COMMA", "COMMA"),
            ("COM10", "COM10"),
            ("CONSOLE.txt", "CONSOLE.txt"),
            ("", "_"),
        ];
        for (name, want) in cases {
            assert_eq!(safe_name(name), want, "{name}");
        }
    }

    #[test]
    fn cuts_long_names_to_what_windows_can_create_and_keeps_the_extension() {
        let long = format!("{}.jpg", "a".repeat(300));
        let safe = safe_name(&long);
        assert_eq!(safe, format!("{}.jpg", "a".repeat(236)));
        // Windows counts UTF-16 units: an emoji is two. Linux counts bytes: it is four.
        let emoji = safe_name(&format!("{}.mp4", "😀".repeat(200)));
        assert!(emoji.ends_with("😀.mp4"));
        #[cfg(not(target_os = "linux"))]
        assert_eq!(emoji.encode_utf16().count(), 240);
        #[cfg(target_os = "linux")]
        assert_eq!(emoji.len(), 240);
        // No real extension: the name is just cut.
        assert_eq!(safe_name(&"b".repeat(300)), "b".repeat(240));
        // A cut that ends in a dot or space still ends legally.
        let spaced = safe_name(&format!("{} {}", "c".repeat(239), "d".repeat(10)));
        assert_eq!(spaced, format!("{}_", "c".repeat(239)));
        // Short names are left alone.
        assert_eq!(safe_name(&"d".repeat(240)), "d".repeat(240));
        // A device name gets its `_` within the most, so " (2)" still fits after it.
        let device = safe_name(&format!("CON.{}", "e".repeat(300)));
        assert_eq!(device, format!("_CON.{}", "e".repeat(235)));
    }

    /// A name of 85 Chinese letters is 85 UTF-16 units but 255 bytes: Windows takes it, and
    /// with `.pbenc` added a Linux drive would not.
    #[cfg(target_os = "linux")]
    #[test]
    fn cuts_long_names_to_what_a_linux_drive_can_create() {
        let chinese = safe_name(&format!("{}.jpg", "名".repeat(85)));

        assert!(chinese.ends_with("名.jpg"));
        assert_eq!(chinese, format!("{}.jpg", "名".repeat(78)));
        assert!(chinese.len() + NAME_GROWS <= 255);
    }

    /// On a drive Windows also uses, a long name is cut where Windows cuts it, whatever the
    /// system: 100 Chinese letters are 100 units, so the name stays whole. A Linux drive counts
    /// their 300 bytes and keeps 80.
    #[test]
    fn a_drive_shared_with_windows_cuts_names_where_windows_does() {
        let name = format!("{}.jpg", "名".repeat(100));

        assert_eq!(safe_name_on(&name, NameCount::Utf16), name);
        let bytes = safe_name_on(&name, NameCount::Bytes);
        assert_eq!(bytes, format!("{}.jpg", "名".repeat(78)));
        #[cfg(not(target_os = "linux"))]
        assert_eq!(safe_name(&name), safe_name_on(&name, NameCount::Utf16));
        #[cfg(target_os = "linux")]
        assert_eq!(safe_name(&name), bytes);
    }

    /// Linux counts a name as Windows does on the drives Windows also uses: FAT, exFAT, NTFS
    /// by either driver, and FUSE, which runs exFAT and NTFS on older systems. ext4, btrfs, XFS
    /// and tmpfs count bytes. The drive each CI drive job runs on is checked by the scenario test
    /// `disk::the_drive_under_the_temporary_folder_is_told_apart`.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_drives_shared_with_windows_count_names_as_windows_does() {
        for shared in [0x4d44, 0x2011_bab0, 0x7366_746e, 0x5346_544e, 0x6573_5546] {
            assert_eq!(count_of_kind(shared), NameCount::Utf16, "{shared:#x}");
        }
        for own in [0xef53, 0x9123_683e, 0x5846_5342, 0x0102_1994] {
            assert_eq!(count_of_kind(own), NameCount::Bytes, "{own:#x}");
        }
    }

    /// Every name `safe_name` makes, with the most the app adds to it, can be made on every drive
    /// a backup may be kept on: 255 UTF-16 units on Windows, 255 bytes on Linux.
    fn made_names_fit_every_drive(name: &str) -> Result<(), TestCaseError> {
        let safe = safe_name(name);
        prop_assert!(safe.encode_utf16().count() + NAME_GROWS <= 255, "{safe}");
        #[cfg(target_os = "linux")]
        prop_assert!(safe.len() + NAME_GROWS <= 255, "{safe}");
        // A drive that counts as Windows does takes the name Windows would make.
        let shared = safe_name_on(name, NameCount::Utf16);
        prop_assert!(
            shared.encode_utf16().count() + NAME_GROWS <= 255,
            "{shared}"
        );
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn any_made_name_fits_every_drive(name in odd::name()) {
            made_names_fit_every_drive(&name)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn any_made_name_fits_every_drive(name in odd::name()) {
                made_names_fit_every_drive(&name)?;
            }
        }
    }

    #[test]
    fn compares_file_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let mut other = big.clone();
        other[150_000] ^= 1;
        fs::write(at("a"), &big).unwrap();
        fs::write(at("b"), &big).unwrap();
        fs::write(at("c"), &other).unwrap();
        fs::write(at("short"), &big[..10]).unwrap();
        assert!(same_file(&at("a"), &at("b")));
        assert!(!same_file(&at("a"), &at("c")));
        assert!(!same_file(&at("a"), &at("short")));
        assert!(!same_file(&at("a"), &at("missing")));
    }

    /// When neither size could be read, the bytes alone decide: a file that is the start of
    /// another is not the same file.
    #[test]
    fn bytes_of_unknown_size_differ_when_one_is_the_start_of_the_other() {
        let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        assert!(same_bytes(&big[..], &big[..]));
        assert!(!same_bytes(&big[..10], &big[..]));
        assert!(!same_bytes(&big[..], &big[..10]));
    }

    #[test]
    fn adds_up_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("x"), "123").unwrap();
        fs::write(dir.path().join("a/b/y"), "45").unwrap();
        assert_eq!(folder_size(dir.path()), 5);
        assert_eq!(folder_size(&dir.path().join("missing")), 0);
    }

    #[test]
    fn stop_ends_adding_up_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x"), "123").unwrap();
        let cancel = crate::job::Cancel::new();
        cancel.stop();
        let _job = cancel.enter();

        assert_eq!(folder_size(dir.path()), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_backup_under_a_linked_folder_still_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir_all(real.join("backup/files")).unwrap();
        fs::write(real.join("backup/files/a.jpg"), "abc").unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("linked")).unwrap();
        let root = dir.path().join("linked/backup");
        crate::backup::update_sums(&root, &[], &[root.join("files/a.jpg")], &|_| {}).unwrap();

        let said = crate::backup::verify(&root, &|_| {});

        assert!(
            said.as_deref()
                .is_ok_and(|s| s.starts_with("All 1 file match")),
            "{said:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_below_the_root_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.jpg"), "abc").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("files")).unwrap();

        let safe = no_link_below(dir.path(), &dir.path().join("files/a.jpg"));

        assert!(!safe);
    }

    /// OneDrive's cloud files are reparse points whose tag lacks the "name surrogate" bit: they
    /// are the file itself, not a link to another. A made-up tag of that kind stands in here.
    #[cfg(windows)]
    #[test]
    fn a_reparse_point_that_is_not_a_link_is_read() {
        use std::ffi::c_void;
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn DeviceIoControl(
                device: *mut c_void,
                code: u32,
                input: *const c_void,
                input_len: u32,
                output: *mut c_void,
                output_len: u32,
                returned: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
        }
        const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("files").join("a.jpg");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "abc").unwrap();
        // REPARSE_GUID_DATA_BUFFER: a tag that is neither Microsoft's nor a name surrogate, the
        // data's length, a reserved word, the tag's GUID, then the data.
        let mut buffer = Vec::new();
        buffer.extend(0x0000_0123u32.to_le_bytes());
        buffer.extend(4u16.to_le_bytes());
        buffer.extend(0u16.to_le_bytes());
        buffer.extend([7u8; 16]);
        buffer.extend([1u8; 4]);
        let open = fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&file)
            .unwrap();
        let mut returned = 0;
        // SAFETY: the handle is open for writing; `buffer` and `returned` outlive the call, and
        // the call writes no output.
        let set = unsafe {
            DeviceIoControl(
                open.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
        drop(open);

        assert!(!is_link(&file));
        assert!(no_link_below(dir.path(), &file));
    }

    #[cfg(unix)]
    #[test]
    fn open_inside_reads_a_file_but_never_through_a_link() {
        use std::os::unix::fs::symlink;
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "not the backup's").unwrap();
        let files = dir.path().join("files");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("a.txt"), "abc").unwrap();
        symlink(&secret, files.join("b.txt")).unwrap();
        symlink(outside.path(), dir.path().join("linked")).unwrap();

        let mut text = String::new();
        open_inside(dir.path(), &files.join("a.txt"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "abc");
        assert!(open_inside(dir.path(), &files.join("b.txt")).is_err());
        assert!(open_inside(dir.path(), &dir.path().join("linked/secret.txt")).is_err());
        // A file turned into a link after the folders were looked at is still refused.
        assert!(open_no_follow(&files.join("b.txt")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn inside_reads_files_but_never_through_a_junction_even_one_swapped_in_later() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let files = dir.path().join("files");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("a.txt"), "abc").unwrap();
        fs::write(outside.path().join("a.txt"), "not the backup's").unwrap();
        let inside = Inside::new(dir.path());

        let mut text = String::new();
        inside
            .open(&files.join("a.txt"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "abc");
        assert!(inside.open(&files.join("b.txt")).is_err());
        // The folder was looked at above; now it becomes a junction to elsewhere.
        fs::remove_dir_all(&files).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&files)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");

        assert!(inside.open(&files.join("a.txt")).is_err());
        assert!(Inside::new(dir.path()).open(&files.join("a.txt")).is_err());
    }

    #[test]
    fn inside_reads_a_backup_kept_through_a_link_and_names_in_another_case() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("Photo.JPG"), "abc").unwrap();
        let inside = Inside::new(dir.path());

        assert!(inside.open(&files.join("Photo.JPG")).is_ok());
        // Found the slow way where the name's case differs on a drive that ignores case.
        let other = inside.open(&dir.path().join("FILES").join("photo.jpg"));
        assert_eq!(other.is_ok(), cfg!(windows));
    }

    #[test]
    fn a_folder_swapped_for_a_link_after_it_was_looked_at_is_refused() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = dir.path().join("files").join("DCIM");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.jpg"), "photo").unwrap();
        fs::write(outside.path().join("a.jpg"), "not the backup's").unwrap();
        fs::write(outside.path().join("b.jpg"), "not the backup's").unwrap();
        let inside = Inside::new(dir.path());
        inside.open(&folder.join("a.jpg")).unwrap();

        fs::remove_dir_all(&folder).unwrap();
        link_folder(outside.path(), &folder);

        // The folder was found free of links before; the file reached through it now is not
        // the one asked for, so it is refused, and so is the next.
        assert!(inside.open(&folder.join("a.jpg")).is_err());
        assert!(inside.open(&folder.join("b.jpg")).is_err());
    }

    /// Windows takes σ and Σ for one letter; `str::to_lowercase` makes a Σ at a word's end ς,
    /// so the name Windows gives back must be folded letter by letter, as the one asked for is.
    #[cfg(windows)]
    #[test]
    fn inside_reads_a_name_ending_in_sigma_asked_for_in_small_letters() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("AΣ"), "abc").unwrap();
        let inside = Inside::new(dir.path());

        assert!(inside.open(&files.join("aσ")).is_ok());
    }

    /// A link swapped in for the open and back out before the folders are looked at again
    /// leaves no trace on the path; only the path Windows reached the file by shows it.
    #[cfg(windows)]
    #[test]
    fn a_file_windows_reached_elsewhere_is_refused_though_its_folders_look_free() {
        let (dir, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let files = dir.path().join("files");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("a.txt"), "abc").unwrap();
        let mut inside = Inside::new(dir.path());
        // As if the root had been reached through a link to elsewhere when the file was opened.
        inside.real_root = open_folder(elsewhere.path())
            .and_then(|d| real_path(&d))
            .map(|p| fold_case(&p));
        assert!(inside.real_root.is_some());

        assert!(no_link_below(dir.path(), &files.join("a.txt")));
        assert!(inside.open(&files.join("a.txt")).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_gives_the_path_a_file_was_reached_by_with_links_followed() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(outside.path().join("a.jpg"), "photo").unwrap();
        link_folder(outside.path(), &dir.path().join("linked"));
        let file = fs::File::open(dir.path().join("linked/a.jpg")).unwrap();
        let real = outside.path().canonicalize().unwrap().join("a.jpg");
        assert_eq!(real_path(&file).as_deref(), real.to_str());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_swapped_for_a_link_to_its_own_name_in_capitals_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, capitals) = (dir.path().join("dcim"), dir.path().join("DCIM"));
        for at in [&folder, &capitals] {
            fs::create_dir_all(at).unwrap();
            fs::write(at.join("a.jpg"), "photo").unwrap();
        }
        let inside = Inside::new(dir.path());
        inside.open(&folder.join("a.jpg")).unwrap();

        fs::remove_dir_all(&folder).unwrap();
        link_folder(&capitals, &folder);

        // On a drive that tells capitals apart, DCIM is another folder than dcim.
        assert!(inside.open(&folder.join("a.jpg")).is_err());
    }

    #[test]
    fn a_path_that_climbs_out_of_the_root_is_not_below_it() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("files")).unwrap();

        let below = no_link_below(dir.path(), &dir.path().join("files/../../x"));

        assert!(!below);
    }

    #[cfg(windows)]
    #[test]
    fn the_system_drive_is_not_fat() {
        let windows = std::env::var("SystemRoot").unwrap();

        assert!(!is_fat(Path::new(&windows)));
    }

    /// The folder of the app's own tests sits on the build machine's own drive: ext4, btrfs,
    /// XFS or the like, never FAT.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_build_drive_is_not_fat() {
        let dir = tempfile::tempdir().unwrap();

        assert!(!is_fat(dir.path()));
        assert!(!is_fat(&dir.path().join("not/made/yet")));
    }

    /// A small copy of the system's /sys: each drive's folder with what it says about itself,
    /// and the links /sys/dev/block keeps to them.
    #[cfg(target_os = "linux")]
    struct Sys(tempfile::TempDir);

    #[cfg(target_os = "linux")]
    impl Sys {
        fn new() -> Sys {
            Sys(tempfile::tempdir().unwrap())
        }

        /// A drive at `at` under devices/, saying whether it spins and whether it can be taken out.
        fn drive(&self, at: &str, spins: bool, removable: bool) -> PathBuf {
            let dir = self.0.path().join("devices").join(at);
            fs::create_dir_all(dir.join("queue")).unwrap();
            fs::write(
                dir.join("queue/rotational"),
                if spins { "1\n" } else { "0\n" },
            )
            .unwrap();
            fs::write(dir.join("removable"), if removable { "1\n" } else { "0\n" }).unwrap();
            dir
        }

        fn partition(&self, disk: &Path, name: &str) -> PathBuf {
            let dir = disk.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("partition"), "1\n").unwrap();
            dir
        }

        /// A drive made of `under`, as LVM and encrypted drives are.
        fn made_of(&self, name: &str, under: &[&Path]) -> PathBuf {
            let dir = self.drive(&format!("virtual/block/{name}"), false, false);
            fs::create_dir_all(dir.join("slaves")).unwrap();
            for (n, u) in under.iter().enumerate() {
                std::os::unix::fs::symlink(u, dir.join("slaves").join(n.to_string())).unwrap();
            }
            dir
        }

        /// The /sys/dev/block entry for `dir`, as the system finds a drive by its number.
        fn number(&self, dir: &Path) -> PathBuf {
            let numbers = self.0.path().join("dev/block");
            fs::create_dir_all(&numbers).unwrap();
            let link = numbers.join(dir.file_name().unwrap());
            std::os::unix::fs::symlink(dir, &link).unwrap();
            link
        }
    }

    #[cfg(target_os = "linux")]
    const NVME: &str = "pci0000:00/0000:00:1d.0/nvme/nvme0/nvme0n1";

    #[cfg(target_os = "linux")]
    #[test]
    fn an_internal_ssd_is_found_through_its_partition() {
        let sys = Sys::new();
        let disk = sys.drive(NVME, false, false);
        let part = sys.partition(&disk, "nvme0n1p2");
        assert!(block_is_internal_ssd(&sys.number(&part), 0));
        assert!(block_is_internal_ssd(&sys.number(&disk), 0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spinning_removable_usb_and_card_drives_are_one_at_a_time() {
        let sys = Sys::new();
        let spins = sys.drive("pci0000:00/0000:00:17.0/ata1/host0/block/sda", true, false);
        let removable = sys.drive("pci0000:00/0000:00:17.0/ata2/host1/block/sdb", false, true);
        let usb = sys.drive(
            "pci0000:00/0000:00:14.0/usb2/2-1/host2/block/sdc",
            false,
            false,
        );
        let card = sys.drive(
            "pci0000:00/0000:00:1a.0/mmc_host/mmc0/block/mmcblk0",
            false,
            false,
        );
        let memory = sys.drive("virtual/block/zram0", false, false);
        for drive in [spins, removable, usb, card, memory] {
            assert!(!block_is_internal_ssd(&sys.number(&drive), 0), "{drive:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_drive_made_of_others_is_as_quick_as_the_slowest() {
        let sys = Sys::new();
        let ssd = sys.drive(NVME, false, false);
        let part = sys.partition(&ssd, "nvme0n1p3");
        let spins = sys.drive("pci0000:00/0000:00:17.0/ata1/host0/block/sda", true, false);
        let encrypted = sys.made_of("dm-0", &[&part]);
        assert!(block_is_internal_ssd(&sys.number(&encrypted), 0));
        // LVM on top of the encrypted drive.
        let lvm = sys.made_of("dm-1", &[&encrypted]);
        assert!(block_is_internal_ssd(&sys.number(&lvm), 0));
        let mixed = sys.made_of("dm-2", &[&part, &spins]);
        assert!(!block_is_internal_ssd(&sys.number(&mixed), 0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_drive_the_system_does_not_describe_does_not_say() {
        let sys = Sys::new();
        assert!(!block_is_internal_ssd(
            &sys.0.path().join("dev/block/0:42"),
            0
        ));
        let silent = sys.0.path().join("devices").join(NVME);
        fs::create_dir_all(&silent).unwrap();
        assert!(!block_is_internal_ssd(&sys.number(&silent), 0));
        // A missing folder, as for a network share, is not an internal SSD either.
        assert!(!internal_ssd(Path::new("/proc/self")));
    }

    /// The numbers Linux gives FAT, exFAT and FUSE drives count as FAT; those of ext4, btrfs,
    /// XFS, tmpfs and the NTFS driver in the kernel (ntfs3) do not.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_drive_kinds_that_count_as_fat() {
        for fat in [0x4d44, 0x2011_bab0, 0x6573_5546] {
            assert!(fat_kind(fat), "{fat:#x}");
        }
        for exact in [0xef53, 0x9123_683e, 0x5846_5342, 0x0102_1994, 0x7366_746e] {
            assert!(!fat_kind(exact), "{exact:#x}");
        }
    }

    /// A small /proc/self/mountinfo: the system drive, a USB stick run by a FUSE helper that
    /// does not say its kind (in a folder with a space), a network folder, and a stick whose
    /// helper names itself.
    #[cfg(target_os = "linux")]
    const MOUNTS: &str = "22 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw
45 22 8:17 / /media/ann/My\\040Stick rw,nosuid,nodev shared:30 - fuseblk /dev/sdb1 rw,user_id=0,group_id=0,allow_other,blksize=4096
46 22 0:52 / /home/ann/remote rw shared:31 - fuse.sshfs ann@host:/ rw,user_id=1000
47 22 8:33 / /media/ann/Other rw shared:32 - fuseblk.ntfs-3g /dev/sdc1 rw
48 22 7:0 / /mnt/drive rw shared:33 - fuseblk /dev/loop0 rw
";

    /// A first sector with `word` at byte `at`.
    #[cfg(target_os = "linux")]
    fn sector(at: usize, word: &[u8]) -> Vec<u8> {
        let mut sector = vec![0u8; 512];
        sector[at..at + word.len()].copy_from_slice(word);
        sector
    }

    /// A FUSE drive counts as the kind it runs: from its own type, from what the device
    /// manager found on its disk, or from the disk's first sector, or that of the file a loop
    /// drive is made from. A FUSE drive of a kind not found stays unknown.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_fuse_drive_counts_as_the_kind_it_runs() {
        let stick = Path::new("/media/ann/My Stick/Backups");
        let kind = |number, at: &Path, files: &[(&str, Vec<u8>)]| {
            let files: Vec<(String, Vec<u8>)> = files
                .iter()
                .map(|(p, b)| (p.to_string(), b.clone()))
                .collect();
            kind_of_fuse_mount(MOUNTS, number, at, &move |path: &Path, most: u64| {
                files
                    .iter()
                    .find(|(p, _)| Path::new(p) == path)
                    .map(|(_, b)| b.iter().take(most as usize).copied().collect())
            })
        };
        let udev =
            |fs: &str| format!("S:disk/by-uuid/1\nE:ID_FS_TYPE={fs}\nE:ID_FS_USAGE=filesystem\n");
        let ntfs = Some(0x7366_746e);

        assert_eq!(
            kind(
                (8, 17),
                stick,
                &[("/run/udev/data/b8:17", udev("ntfs").into())]
            ),
            ntfs
        );
        assert_eq!(
            kind(
                (8, 17),
                stick,
                &[("/run/udev/data/b8:17", udev("exfat").into())]
            ),
            Some(0x2011_bab0)
        );
        let exfat_disk = ("/dev/sdb1", sector(3, b"EXFAT   "));
        assert_eq!(kind((8, 17), stick, &[exfat_disk]), Some(0x2011_bab0));
        let fat32_disk = ("/dev/sdb1", sector(82, b"FAT32   "));
        assert_eq!(kind((8, 17), stick, &[fat32_disk]), Some(0x4d44));
        // Named by its helper: nothing else is read.
        assert_eq!(kind((8, 33), Path::new("/media/ann/Other"), &[]), ntfs);
        // A drive made from a file, as the CI drives are.
        let image = [
            (
                "/sys/dev/block/7:0/loop/backing_file",
                b"/tmp/drive.img\n".to_vec(),
            ),
            ("/tmp/drive.img", sector(3, b"NTFS    ")),
        ];
        assert_eq!(kind((7, 0), Path::new("/mnt/drive/tmp"), &image), ntfs);
        // Not found: a disk that cannot be read, a network folder, a drive not listed.
        assert_eq!(kind((8, 17), stick, &[]), None);
        assert_eq!(kind((8, 17), stick, &[("/dev/sdb1", vec![0; 512])]), None);
        assert_eq!(kind((0, 52), Path::new("/home/ann/remote/x"), &[]), None);
        assert_eq!(kind((9, 9), stick, &[]), None);
    }

    /// The drive holding a path is the one mounted on the longest folder above it.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_mount_holding_a_path_is_the_nearest_above_it() {
        let bind = "50 22 8:17 /Backups /home/ann/Backups rw - fuseblk /dev/sdb1 rw\n51 22 8:17 / /media/x rw - fuseblk.exfat /dev/sdb1 rw\n";
        let at = |p: &str| mount_of(bind, "8:17", Path::new(p)).map(|(t, _)| t);

        assert_eq!(at("/home/ann/Backups/Pixel"), Some("fuseblk".into()));
        assert_eq!(at("/media/x/Backups"), Some("fuseblk.exfat".into()));
        let (_, source) = mount_of(MOUNTS, "8:17", Path::new("/media/ann/My Stick")).unwrap();
        assert_eq!(source, "/dev/sdb1");
        assert_eq!(unescaped(r"/media/a\040b\134c\x"), r"/media/a b\c\x");
    }

    /// FAT, exFAT and FUSE drives ignore letter case in names on Linux; ext4, btrfs, XFS,
    /// tmpfs and NTFS by either driver do not. The drive each CI drive job runs on is checked by
    /// the scenario test `disk::the_drive_under_the_temporary_folder_is_told_apart`.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_drives_that_ignore_case() {
        for blind in [0x4d44, 0x2011_bab0, 0x6573_5546] {
            assert!(case_blind_kind(blind), "{blind:#x}");
        }
        for exact in [
            0xef53,
            0x9123_683e,
            0x5846_5342,
            0x0102_1994,
            0x7366_746e,
            0x5346_544e,
        ] {
            assert!(!case_blind_kind(exact), "{exact:#x}");
        }
    }

    /// Only the number of the vfat and msdos drivers is FAT32: exFAT, FUSE, NTFS, ext4, btrfs,
    /// XFS and tmpfs can hold a file of 4 GB or more, or do not say.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_fat_drivers_number_is_fat32_on_linux() {
        assert!(fat32_kind(0x4d44));
        for big in [
            0x2011_bab0,
            0x6573_5546,
            0x7366_746e,
            0xef53,
            0x9123_683e,
            0x5846_5342,
            0x0102_1994,
        ] {
            assert!(!fat32_kind(big), "{big:#x}");
        }
    }

    /// FAT32 and older FAT cannot hold a file of 4 GB or more; exFAT, NTFS, an empty name or
    /// one that does not say is not such a drive.
    #[test]
    fn only_a_fat_or_fat32_name_cannot_hold_4_gb_files() {
        for name in ["FAT32", "FAT", "FAT16", "FAT12"] {
            assert!(fat_limited(name), "{name}");
        }
        for name in ["exFAT", "EXFAT", "NTFS", "", "ReFS", "UNKNOWN"] {
            assert!(!fat_limited(name), "{name}");
        }
    }

    /// The drive of a path that does not exist, or that no drive letter names, gets one flush
    /// at a time; any real drive gets one of the two counts.
    #[test]
    fn a_drive_that_does_not_say_gets_one_flush_at_a_time() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(flush_threads(Path::new("")), 1);
        assert!([1, SSD_FLUSHES].contains(&flush_threads(dir.path())));
        assert!([1, SSD_FLUSHES].contains(&flush_threads(&dir.path().join("not/made"))));
    }

    #[test]
    fn a_very_deep_folder_is_sized_without_running_out_of_stack() {
        let dir = tempfile::tempdir().unwrap();
        let mut at = dir.path().to_path_buf();
        // Short names keep the path within what every system allows.
        for _ in 0..300 {
            at.push("d");
        }
        fs::create_dir_all(&at).unwrap();
        fs::write(at.join("f"), "four").unwrap();
        fs::write(dir.path().join("g"), "two").unwrap();

        let size = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn({
                let root = dir.path().to_path_buf();
                move || folder_size(&root)
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(size, 7);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn reads_free_space() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).is_some_and(|f| f > 0));
        assert!(free_on(&dir.path().join("not/made/yet")).is_some_and(|f| f > 0));
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::time::Instant;

        /// The link check Verify makes twice for each file, on a file four folders down.
        #[test]
        #[ignore = "timing run"]
        fn no_link_below_per_call() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("files/DCIM/Camera/2026/IMG_0001.jpg");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
            let calls = 20_000;

            let started = Instant::now();
            for _ in 0..calls {
                assert!(no_link_below(dir.path(), &path));
            }
            let took = started.elapsed();

            println!(
                "links: no_link_below {:.1} µs per call ({calls} calls)",
                took.as_secs_f64() * 1e6 / f64::from(calls)
            );
        }
    }
}
