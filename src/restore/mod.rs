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
pub(crate) use files::{backup_sums, rescan, storage_of};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use items::fuzz_items;
pub(crate) use items::{contacts, missing, record_key, saved_contacts, saved_items};
pub(crate) use personal::saved_counts;
pub use personal::{PERSONAL, PICTURE_MESSAGES, has_personal};
pub(crate) use personal::{
    Previous, RoleFor, give_back_sms_role, restore_personal, take_sms_role_for,
};
pub use preview::{EXAMPLES, Part, Row};
pub(crate) use scratch::Scratch;
pub use scratch::{homes as push_copy_folders, sweep as remove_old_push_copies};
pub use takeover::{airplane_left_on, marked, marks_dir, take_over};
pub use transfer::{transfer_check, transfer_now};
