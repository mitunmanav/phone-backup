//! WhatsApp's own local chat backup: finding it on a phone and in a backup, and reading its
//! chats on this computer with the 64-digit key the user keeps. The key is never stored.

mod crypt15;
mod db;
mod export;
mod find;

pub use crypt15::{Key, Refused, lock_for_test, open};
pub use db::{Chat, Line, Media, make_for_test, read};
pub use export::save_chats;
pub use find::{App, Chats, Lock, folder_in, in_backup, newest, on_phone};
