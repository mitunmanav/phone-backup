//! WhatsApp's own local chat backup: finding it on a phone and in a backup, and reading its
//! chats on this computer with the 64-digit key the user keeps. The key is never stored.

mod find;

pub use find::{App, Chats, Lock, folder_in, in_backup, newest, on_phone};
