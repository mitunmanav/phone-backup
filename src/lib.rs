//! Phone Backup's work that needs no window: backing up an Android phone, restoring it, password
//! protection, exports and the Tools page's jobs. The window program in `src/app` is built on it.
// Tests build their made-up backups and phones with plain writes; the app writes through src/disk.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod auto;
pub mod backup;
pub mod cloud;
pub mod conversations;
pub mod disk;
pub mod drill;
pub mod estimate;
pub mod export;
pub mod gallery;
pub mod home_screen;
pub mod import;
pub mod job;
pub mod library;
pub mod manage;
pub mod password;
pub mod people;
pub mod phone;
pub mod restore;
pub mod search;
pub mod sell;
pub mod setup;
pub mod store;
pub mod texts;
pub mod tools;
pub mod whatsapp;
pub mod words;
