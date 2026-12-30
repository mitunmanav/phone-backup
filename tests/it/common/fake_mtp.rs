//! A phone in File transfer (MTP) mode, for the MTP scenario tests. It is the MTP library's own
//! pretend device: folders on disk that it lists and opens as a phone, speaking the whole
//! protocol, so the backup runs exactly the code it runs with a real phone.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use mtp_rs::virtual_device::{
    VirtualDeviceConfig, VirtualStorageConfig, register_virtual_device, unregister_virtual_device,
};
use phone_backup::backup::mtp_lists_only;
use tempfile::TempDir;

/// The library keeps one list of pretend phones for the whole test run, and the backup refuses
/// two phones at once, so only one `FakeMtp` exists at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A pretend phone in File transfer mode, listed until it is dropped. Each storage is a folder:
/// the first is the phone's own, the others are SD cards.
pub struct FakeMtp {
    location: u64,
    storages: Vec<PathBuf>,
    _dir: TempDir,
    _only: MutexGuard<'static, ()>,
}

impl FakeMtp {
    /// A phone whose storages carry the names in `descriptions`, as the phone tells them.
    pub fn new(descriptions: &[&str]) -> Self {
        Self::with(descriptions, "Pixel MTP", "MTPTEST0001", false)
    }

    /// A phone with its own model and serial, whose storages carry `descriptions`.
    pub fn named(descriptions: &[&str], model: &str, serial: &str) -> Self {
        Self::with(descriptions, model, serial, false)
    }

    /// A phone whose storages refuse uploads, as one that cannot hold an ID file does.
    pub fn read_only(descriptions: &[&str], model: &str, serial: &str) -> Self {
        Self::with(descriptions, model, serial, true)
    }

    fn with(descriptions: &[&str], model: &str, serial: &str, read_only: bool) -> Self {
        // A test that failed while it held the phone does not stop the others.
        let only = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().expect("create a temporary folder");
        let storages: Vec<PathBuf> = (0..descriptions.len())
            .map(|n| dir.path().join(format!("storage{n}")))
            .collect();
        for s in &storages {
            std::fs::create_dir_all(s).expect("create a storage folder");
        }
        let config = VirtualDeviceConfig {
            manufacturer: "Google".into(),
            model: model.into(),
            serial: serial.into(),
            storages: descriptions
                .iter()
                .zip(&storages)
                .map(|(description, dir)| VirtualStorageConfig {
                    description: (*description).into(),
                    capacity: 1 << 30,
                    backing_dir: dir.clone(),
                    read_only,
                })
                .collect(),
            // File times carry their zone, so they read the same on every computer. A time with
            // none is clock time where the computer is, which the app works out only on Windows;
            // elsewhere (the Linux tests) such a time counts as unknown and every file is copied
            // again on every run.
            dates_include_offset: true,
            // No watcher thread, and no wait when the phone has nothing to tell.
            watch_backing_dirs: false,
            event_poll_interval: Duration::ZERO,
            ..Default::default()
        };
        let listed = register_virtual_device(&config);
        let location = listed.location_id;
        // Backups on this thread see this phone alone, as if it were the only device plugged in:
        // the computer's own USB devices are not listed, and need not be listable at all.
        mtp_lists_only(Some(vec![listed]));
        FakeMtp {
            location,
            storages,
            _dir: dir,
            _only: only,
        }
    }

    /// The folder that holds storage `n`.
    pub fn storage(&self, n: usize) -> PathBuf {
        self.storages[n].clone()
    }

    /// Writes `files` (`(path inside storage n, contents)`) on the phone.
    pub fn put(&self, n: usize, files: &[(&str, &str)]) {
        super::put(&self.storages[n], files);
    }

    /// Writes `files` (`(path inside storage n, raw bytes)`) on the phone.
    pub fn put_bytes(&self, n: usize, files: &[(&str, &[u8])]) {
        for (path, bytes) in files {
            let at = self.storages[n].join(path);
            std::fs::create_dir_all(at.parent().expect("a file has a folder"))
                .expect("create folder");
            std::fs::write(at, bytes).expect("write file");
        }
    }
}

impl Drop for FakeMtp {
    fn drop(&mut self) {
        mtp_lists_only(None);
        unregister_virtual_device(self.location);
    }
}
