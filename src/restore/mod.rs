//! Putting a backup back on a phone: files, apps, personal data and phone-to-phone transfer.

// A path inside a backup is made from a checked BackupRel, never by joining text: see
// clippy/backup-paths, which CI runs on this module.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]

mod apps;
mod files;
mod items;
mod personal;
mod preview;
mod publish;
mod scratch;
mod takeover;
mod transfer;

pub use apps::{restore_apps, saved_apps};
pub use files::{
    FLAGS, Listing, SPACE_UNKNOWN, backup_files, backup_listing, backup_root, changed_list_lines,
    flags, no_files_saved, restore_files, restore_version, saved_files,
};
pub(crate) use files::{all_saved_files, backup_sums, rescan, storage_of};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use items::fuzz_items;
pub(crate) use personal::saved_counts_inside;
pub use personal::{PERSONAL, PICTURE_MESSAGES, has_personal};
pub use preview::{EXAMPLES, Part, Row};
pub(crate) use scratch::Scratch;
pub use scratch::{homes as push_copy_folders, sweep as remove_old_push_copies};
pub use takeover::{airplane_left_on, marked, marks_dir, take_over};
pub use transfer::{
    transfer_check, transfer_check_answers, transfer_now, transfer_now_answers,
    transfer_now_taken_over,
};

/// The sizes `stat -c '%s %n'` printed for files, by path.
fn stat_sizes(stat: &str) -> std::collections::HashMap<&str, u64> {
    stat.lines()
        .filter_map(|l| {
            let (size, path) = l.trim_end_matches('\r').split_once(' ')?;
            Some((path, size.parse().ok()?))
        })
        .collect()
}

/// The identity a restore's test phone reports, which a test can swap for another phone's.
#[cfg(test)]
pub(crate) struct SwapIdentity {
    pub(crate) serial: String,
    pub(crate) id: std::sync::Mutex<String>,
    pub(crate) android_id: std::sync::Mutex<Option<String>>,
    pub(crate) tag: std::sync::Mutex<Option<String>>,
}

#[cfg(test)]
impl SwapIdentity {
    pub(crate) fn new() -> Self {
        Self {
            serial: "adb-a".into(),
            id: std::sync::Mutex::new("PHONEA".into()),
            android_id: std::sync::Mutex::new(Some("aaa111".into())),
            tag: std::sync::Mutex::new(Some("tag-a".into())),
        }
    }

    pub(crate) fn swap(&self) {
        *self.id.lock().unwrap() = "PHONEB".into();
        *self.android_id.lock().unwrap() = Some("bbb222".into());
        *self.tag.lock().unwrap() = Some("tag-b".into());
    }
}
