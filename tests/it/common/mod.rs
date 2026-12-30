//! Setup shared by the scenario tests. Each helper builds real files in a temporary folder
//! that is deleted when the returned `TempDir` is dropped, even if the test fails. `FakePhone`
//! stands in for a phone, and `FakeMtp` for one in File transfer mode.

mod fake_helper;
mod fake_mtp;
mod fake_phone;

pub use fake_helper::{Asked, Personal, serve};
pub use fake_mtp::FakeMtp;
pub use fake_phone::{FOLDER, FakePhone, ID_FILE, TIME};

use phone_backup::backup::{PHONE_ID, Pick, adb_backup};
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

/// A destination holding a backup folder renamed by hand, with the phone's saved id inside.
pub fn renamed_backup_folder() -> (TempDir, PathBuf) {
    let dest = folder();
    let old = dest.path().join("Holiday photos");
    put(
        &old,
        &[
            ("files/a.txt", "a"),
            ("report.txt", "report"),
            (PHONE_ID, "a1b2c3d4e5f60001\n"),
        ],
    );
    (dest, old)
}

/// A destination holding a backup folder whose name matches a phone with another Android id.
pub fn ambiguous_backup_folder() -> (TempDir, PathBuf) {
    let dest = folder();
    let old = dest.path().join("Pixel_0123456789ABCDEF");
    put(&old, &[("files/a.txt", "a"), ("report.txt", "report")]);
    (dest, old)
}

/// Waits without sleeping until the job on `done` really waits in a pause, or panics when it
/// ends before it waits.
pub fn wait_until_paused(cancel: &phone_backup::job::Cancel, done: &std::sync::mpsc::Receiver<()>) {
    loop {
        if cancel.waiting() > 0 {
            return;
        }
        if !matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
            panic!("the job ended before it waited in the pause");
        }
        std::thread::yield_now();
    }
}

/// Runs `job` on a thread under `cancel`, waits for it to pause, runs `intervene`, resumes it and
/// returns its result. `cancel` must already be paused when the job should pause at once;
/// `intervene` gets the completion signal to watch for a later pause or an early end.
pub fn while_paused<T: Send>(
    cancel: &phone_backup::job::Cancel,
    intervene: impl FnOnce(&std::sync::mpsc::Receiver<()>),
    job: impl FnOnce() -> T + Send,
) -> T {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let handle = s.spawn(|| {
            let done_tx = done_tx;
            let _job = cancel.enter();
            let r = job();
            let _ = done_tx.send(());
            r
        });
        wait_until_paused(cancel, &done_rx);
        intervene(&done_rx);
        cancel.pause(false);
        handle.join().expect("the paused job thread")
    })
}
