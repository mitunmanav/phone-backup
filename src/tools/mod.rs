//! The Tools page's jobs on one backup: duplicate files, HEIC photos to JPG, merging duplicate
//! contacts, and deleting files from the phone that are safely in the backup.

mod contacts;
mod dupes;
mod free;
mod heic;

pub use contacts::{MERGED, merge_contacts, unmerge_contacts};
pub use dupes::{delete_copies, duplicates};
pub use free::{chosen_on_phone, delete_from_phone, match_on_phone};
pub use heic::heic_to_jpg;

use crate::library;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Set by the Tools page's Stop button.
pub static STOP: AtomicBool = AtomicBool::new(false);

/// Groups of identical files, each sorted by path, biggest waste first.
pub type Groups = Vec<Vec<(PathBuf, u64)>>;

/// A file to free: phone path, size, recorded SHA-256 and the original local backup path.
pub type OnPhone = (String, u64, String, PathBuf);

/// What a tool sends back to the window.
pub enum Done {
    /// A line saying how far it is.
    Status(String),
    Dupes(Result<Groups, String>),
    /// The phone checked, its files whose backup copy matches, and how many chosen files did not.
    Matched(String, Result<(Vec<OnPhone>, usize), String>),
    Text(Result<String, String>),
    /// A backup read for the Read page.
    Book(Result<crate::export::Book, String>),
    /// An archive unpacked into a new backup.
    Opened(Result<library::Opened, String>),
}

/// scrcpy.exe next to this app (or in a `scrcpy` folder there), then on PATH.
pub fn scrcpy_path() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf));
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    beside
        .iter()
        .flat_map(|d| [d.clone(), d.join("scrcpy")])
        .chain(on_path)
        .map(|d| {
            d.join(if cfg!(windows) {
                "scrcpy.exe"
            } else {
                "scrcpy"
            })
        })
        .find(|p| p.is_file())
}
