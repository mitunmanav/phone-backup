//! Whether a drive says it is about to fail. Drives watch themselves (SMART); this asks for
//! their own verdict, never reads or guesses at the numbers behind it.

use std::path::Path;

/// True only when the drive holding `path` says it is failing or may fail soon. A drive that says
/// nothing, such as most USB sticks and network shares, is not called failing.
#[cfg(windows)]
pub fn drive_failing(path: &Path) -> bool {
    use super::{open_drive, storage_property};
    use std::mem::offset_of;
    use windows_sys::Win32::System::Ioctl::{
        STORAGE_DEVICE_MANAGEMENT_STATUS, StorageDeviceManagementStatus,
    };
    let Some(device) = open_drive(path) else {
        return false;
    };
    let at = offset_of!(STORAGE_DEVICE_MANAGEMENT_STATUS, Health);
    let health = storage_property(&device, StorageDeviceManagementStatus)
        .and_then(|said| said.get(at..at + 4)?.try_into().ok())
        .map(i32::from_ne_bytes);
    health.is_some_and(poor) || predicts_failure(&device)
}

/// True for the health Windows gives a drive that is failing or close to it.
#[cfg(windows)]
fn poor(health: i32) -> bool {
    use windows_sys::Win32::System::Ioctl::{DiskHealthUnhealthy, DiskHealthWarning};
    health == DiskHealthUnhealthy || health == DiskHealthWarning
}

/// True when the drive's own watch over itself expects it to fail. An older question than its
/// health, which some drives answer when they do not answer that one.
#[cfg(windows)]
fn predicts_failure(device: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        IOCTL_STORAGE_PREDICT_FAILURE, STORAGE_PREDICT_FAILURE,
    };
    let mut said = STORAGE_PREDICT_FAILURE::default();
    let mut returned = 0u32;
    // SAFETY: the handle is open; `said` and `returned` outlive the call, and `said`'s length is
    // given with it. The call is not overlapped.
    let ok = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            IOCTL_STORAGE_PREDICT_FAILURE,
            std::ptr::null(),
            0,
            (&raw mut said).cast(),
            std::mem::size_of::<STORAGE_PREDICT_FAILURE>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    ok != 0 && returned >= 4 && said.PredictFailure != 0
}

/// True only when a disk holding `path` says it is failing. Linux lets only an administrator ask
/// a disk itself, so this asks the desktop's disk service (UDisks2), which watches every disk. A
/// computer without that service, and a drive it says nothing of, are not called failing.
#[cfg(target_os = "linux")]
pub fn drive_failing(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(dev) = path
        .ancestors()
        .find_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.dev())
    else {
        return false;
    };
    let (major, minor) = (rustix::fs::major(dev), rustix::fs::minor(dev));
    let block = Path::new("/sys/dev/block").join(format!("{major}:{minor}"));
    let disks = disks_under(&block, 0);
    !disks.is_empty() && any_failing(&disks)
}

/// The names (such as `sda` or `nvme0n1`) of the disks under the block device whose folder in
/// /sys is `block`: the disk of a partition, or every disk below a drive made of others (LVM, an
/// encrypted drive, RAID).
#[cfg(target_os = "linux")]
fn disks_under(block: &Path, depth: usize) -> Vec<String> {
    const UNDER_MOST: usize = 4;
    let Ok(real) = block.canonicalize() else {
        return Vec::new();
    };
    let disk = match real.join("partition").exists() {
        true => real.parent().unwrap_or(&real),
        false => &real,
    };
    let under: Vec<_> = std::fs::read_dir(disk.join("slaves"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    if under.is_empty() {
        return disk
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .into_iter()
            .collect();
    }
    if depth >= UNDER_MOST {
        return Vec::new();
    }
    let mut disks: Vec<String> = under
        .iter()
        .flat_map(|u| disks_under(u, depth + 1))
        .collect();
    disks.sort();
    disks.dedup();
    disks
}

/// Asks the disk service about each disk over the system's D-Bus.
#[cfg(all(target_os = "linux", feature = "gui"))]
fn any_failing(disks: &[String]) -> bool {
    use futures_executor::block_on;
    let connect = || {
        let builder = zbus::connection::Builder::system().ok()?;
        block_on(builder.method_timeout(udisks::WAIT).build()).ok()
    };
    connect().is_some_and(|bus| disks.iter().any(|disk| udisks::failing(&bus, disk)))
}

/// Without the window there is no D-Bus client: nothing is asked.
#[cfg(all(target_os = "linux", not(feature = "gui")))]
fn any_failing(_: &[String]) -> bool {
    false
}

#[cfg(all(target_os = "linux", feature = "gui"))]
mod udisks {
    use futures_executor::block_on;
    use std::time::Duration;
    use zbus::Connection;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    const SERVICE: &str = "org.freedesktop.UDisks2";

    /// The page waits for nothing here; a service that hangs is given up on all the same.
    pub(super) const WAIT: Duration = Duration::from_secs(5);

    /// Whether the service says the disk named `disk` is failing: a SATA or USB disk by its own
    /// verdict, an NVMe one by its critical warnings.
    pub(super) fn failing(bus: &Connection, disk: &str) -> bool {
        let block = format!("/org/freedesktop/UDisks2/block_devices/{}", escaped(disk));
        let Some(drive) = property(bus, &block, "org.freedesktop.UDisks2.Block", "Drive")
            .and_then(|v| OwnedObjectPath::try_from(v).ok())
        else {
            return false;
        };
        let said =
            |of: &str, name: &str| property(bus, drive.as_str(), &format!("{SERVICE}.{of}"), name);
        let ata = said("Drive.Ata", "SmartFailing").and_then(|v| bool::try_from(v).ok());
        let nvme = said("NVMe.Controller", "SmartCriticalWarning")
            .and_then(|v| Vec::<String>::try_from(v).ok());
        ata == Some(true) || nvme.is_some_and(|warnings| warnings.iter().any(|w| serious(w)))
    }

    /// An NVMe drive warns of heat too, which passes; the rest means worn out or broken.
    pub(super) fn serious(warning: &str) -> bool {
        warning != "temperature"
    }

    /// A disk's name as it stands in the service's object paths: letters, digits and `_` as
    /// they are, any other byte as `_` and its two hex digits.
    pub(super) fn escaped(name: &str) -> String {
        name.bytes()
            .map(|b| match b.is_ascii_alphanumeric() || b == b'_' {
                true => char::from(b).to_string(),
                false => format!("_{b:02x}"),
            })
            .collect()
    }

    fn property(bus: &Connection, path: &str, interface: &str, name: &str) -> Option<OwnedValue> {
        let reply = block_on(bus.call_method(
            Some(SERVICE),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, name),
        ))
        .ok()?;
        reply.body().deserialize().ok()
    }
}

/// Other systems are not asked: no drive is called failing.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn drive_failing(_: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_working_drive_and_a_missing_one_are_not_called_failing() {
        let dir = tempfile::tempdir().unwrap();

        assert!(!drive_failing(dir.path()));
        assert!(!drive_failing(Path::new("no such drive/backups")));
    }

    #[cfg(windows)]
    #[test]
    fn only_a_drive_windows_calls_unhealthy_or_warns_about_is_failing() {
        use windows_sys::Win32::System::Ioctl::{
            DiskHealthHealthy, DiskHealthUnhealthy, DiskHealthUnknown, DiskHealthWarning,
        };

        assert!(poor(DiskHealthUnhealthy) && poor(DiskHealthWarning));
        assert!(!poor(DiskHealthHealthy) && !poor(DiskHealthUnknown));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_partition_and_a_drive_made_of_others_lead_to_their_disks() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let sys = dir.path();
        for disk in ["sda", "sdb"] {
            fs::create_dir_all(sys.join(disk).join(format!("{disk}1"))).unwrap();
            let marks_a_partition = sys.join(disk).join(format!("{disk}1/partition"));
            fs::write(marks_a_partition, "1").unwrap();
        }
        fs::create_dir_all(sys.join("dm-0/slaves")).unwrap();
        for disk in ["sda", "sdb"] {
            std::os::unix::fs::symlink(
                sys.join(disk).join(format!("{disk}1")),
                sys.join("dm-0/slaves").join(format!("{disk}1")),
            )
            .unwrap();
        }

        assert_eq!(disks_under(&sys.join("sda/sda1"), 0), ["sda"]);
        assert_eq!(disks_under(&sys.join("dm-0"), 0), ["sda", "sdb"]);
        assert!(disks_under(&sys.join("gone"), 0).is_empty());
    }

    #[cfg(all(target_os = "linux", feature = "gui"))]
    #[test]
    fn disk_names_are_spelled_as_the_disk_service_spells_them() {
        assert_eq!(udisks::escaped("nvme0n1"), "nvme0n1");
        assert_eq!(udisks::escaped("dm-0"), "dm_2d0");
    }

    #[cfg(all(target_os = "linux", feature = "gui"))]
    #[test]
    fn a_warm_drive_is_not_a_failing_one() {
        assert!(!udisks::serious("temperature"));
        assert!(udisks::serious("spare"));
        assert!(udisks::serious("degraded"));
    }
}
