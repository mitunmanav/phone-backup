//! iPhone backup: an iPhone plugged into this computer backed up through Apple's own service
//! (the Apple Devices app or iTunes brings it): Apple's backup of it, read into contacts,
//! messages, calls, calendar, notes and voice memos, and its photos and videos copied straight
//! from it. Nothing leaves this computer.

// A path inside a backup is made from a checked BackupRel, never by joining text: see
// clippy/backup-paths, which CI runs on this module.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]

mod backup;
mod link;
mod sink;
mod usb;

pub use backup::{IphonePick, NEEDS_IPHONE_PASSWORD, iphone_backup};
pub use link::{Details, Iphone, Photo, Progress};
pub use usb::{Found, IPHONE_LOCKED, NO_APPLE_SERVICE, NOT_TRUSTED, UsbIphone, find_iphones};
