//! WhatsApp's own local chat backup: finding it on a phone and in a backup, reading its chats
//! on this computer with the 64-digit key the user keeps, and what to do once a restore puts it
//! on a new phone. The key is never stored.

mod crypt15;
mod db;
mod export;
mod find;
mod moving;

pub use crypt15::{Key, Refused, lock_for_test, open};
pub use db::{Chat, Line, Media, make_for_test, read};
pub use export::{chats_book, save_chats};
pub use find::{App, Chats, Lock, folder_in, in_backup, newest, on_phone};
pub use moving::{after_restore, apps_among, before_restore, old_place_among};
