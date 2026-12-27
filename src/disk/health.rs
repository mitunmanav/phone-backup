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

/// Other systems are not asked: no drive is called failing.
#[cfg(not(windows))]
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
}
