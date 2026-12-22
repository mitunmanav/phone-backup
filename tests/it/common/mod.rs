//! Setup shared by the scenario tests. Each helper builds real files in a temporary folder
//! that is deleted when the returned `TempDir` is dropped, even if the test fails. `FakePhone`
//! stands in for a phone, `FakeMtp` for one in File transfer mode, and `FakeCloud` for the user's
//! cloud.

mod fake_cloud;
mod fake_helper;
mod fake_home;
mod fake_iphone;
mod fake_mtp;
mod fake_phone;

pub use fake_cloud::FakeCloud;
pub use fake_helper::{Asked, Personal, serve};
pub use fake_home::FakeHome;
pub use fake_iphone::{FakeIphone, apple_backup_files, database};
pub use fake_mtp::FakeMtp;
pub use fake_phone::{FakePhone, ID_FILE, TIME};

use phone_backup::backup::{Pick, adb_backup};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A fresh, empty temporary folder.
pub fn folder() -> TempDir {
    tempfile::tempdir().expect("create a temporary folder")
}

/// Writes `files` (`(path from root, contents)`) under `root`, creating folders as needed.
pub fn put(root: &Path, files: &[(&str, &str)]) {
    for (rel, contents) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("a file has a folder")).expect("create folder");
        fs::write(path, contents).expect("write file");
    }
}

/// Only the phone's files: no apps, no contacts or messages.
pub fn files_only() -> Pick {
    Pick {
        apps: false,
        data: false,
        ..Pick::default()
    }
}

/// Files, contacts, calls, calendar and messages: everything but apps.
pub fn all_but_apps() -> Pick {
    Pick {
        apps: false,
        ..Pick::default()
    }
}

/// Only contacts, calls, calendar and messages, for a restore.
pub fn personal_only() -> Pick {
    Pick {
        files: false,
        apps: false,
        ..Pick::default()
    }
}

/// Backs up the files of `phone` into `dest` and returns the phone's backup folder.
pub fn back_up(phone: &FakePhone, dest: &Path) -> PathBuf {
    let s = adb_backup(phone, "Pixel", dest, files_only(), &|_| {}).expect("a backup");
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    s.root
}
