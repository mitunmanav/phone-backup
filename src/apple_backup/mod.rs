//! Apple backups: an iPhone backup in Apple's own format, as this app, the Apple Devices app or
//! iTunes saves it, opened (with its backup password when the iPhone encrypted it), and its
//! contacts, messages, calls, calendar, notes and voice memos turned into this app's own files.
//! Everything is read on this computer; decrypted files stay in memory or go straight into the
//! backup, sealed when it has a password.

// A path inside a backup is made from a checked BackupRel, never by joining text: see
// clippy/backup-paths, which CI runs on this module.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
// Everything here comes from files an iPhone wrote, which can hold anything: indexing that could
// panic is refused.
#![cfg_attr(not(test), warn(clippy::indexing_slicing))]

mod calendar;
mod calls;
mod contacts;
mod crypto;
mod import;
mod info;
mod keybag;
mod manifest;
mod media;
mod messages;
mod notes;
mod rows;
mod save;
mod time;

pub(crate) use import::{Copied, finish, kept, ready_folder};
pub use import::{IPHONE_ID, import_backup, iphone_folder_name};
pub use info::{BackupInfo, apple_folders, find_backups, read_info};
pub use manifest::{OpenError, Opened};
pub(crate) use save::keep_stream;
pub use save::{Saved, save_into};

/// The folder at the top of an iPhone's backup that holds Apple's own backup, kept exactly as
/// the iPhone writes it: never sealed, versioned or listed in the checksums (see plan 21).
pub const APPLE_FOLDER: &str = "apple";

/// Said when a password would protect an iPhone backup whose Apple copy the iPhone did not
/// encrypt: that copy cannot be sealed without breaking it, and a backup with a password never
/// keeps personal data plain.
pub const PLAIN_APPLE_COPY: &str = "This iPhone backup holds Apple's own copy in its apple folder, which the iPhone did not encrypt, so a password here would leave it readable. Turn on \"Include call history\" for this iPhone (it sets the iPhone's own backup password) and back it up again, then add the password.";

/// True when the backup folder `root` holds Apple's own backup of an iPhone unencrypted.
pub fn holds_plain_apple_copy(root: &std::path::Path) -> bool {
    use crate::disk::{BackupRel, BackupRoot};
    let apple = root.at(&BackupRel::fixed(APPLE_FOLDER));
    let Ok(inside) = std::fs::read_dir(apple) else {
        return false;
    };
    inside
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| read_info(&e.path()).ok())
        .any(|info| !info.encrypted)
}
