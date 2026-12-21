//! The Tools page's jobs on one backup: duplicate files, HEIC photos to JPG, merging duplicate
//! contacts, and deleting files from the phone that are safely in the backup.

mod contacts;
mod dupes;
mod free;
mod heic;

pub(crate) use contacts::folded;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use contacts::fuzz_vcards;
pub use contacts::{MERGED, merge_contacts, unmerge_contacts};
pub use dupes::{delete_copies, duplicates};
pub use free::{CHECK_STOPPED, NO_CHECKSUMS, chosen_on_phone, delete_from_phone, match_on_phone};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use heic::fuzz_heic;
pub use heic::heic_to_jpg;

use crate::job::JobError;
use crate::library;
use std::path::PathBuf;

/// Groups of identical files, each sorted by path, biggest waste first.
pub type Groups = Vec<Vec<(PathBuf, u64)>>;

/// What a search for copies found, and what it could not read in the backup, so left out.
pub type Dupes = (Groups, Option<String>);

/// A file to free: phone path, size, recorded SHA-256 and the original local backup path.
pub type OnPhone = (String, u64, String, PathBuf);

/// What a tool sends back to the window.
pub enum Done {
    /// A line saying how far it is.
    Status(String),
    Dupes(Result<Dupes, JobError>),
    /// The phone checked, the backup it was checked against, its files whose backup copy
    /// matches, and how many chosen files did not.
    Matched(String, PathBuf, Result<(Vec<OnPhone>, usize), JobError>),
    Text(Result<String, JobError>),
    /// A backup read for the Read page.
    Book(Result<crate::export::Book, JobError>),
    /// An archive unpacked into a new backup.
    Opened(Result<library::Opened, String>),
}

/// scrcpy.exe in this app's tools folders (or a `scrcpy` folder in one), then on PATH.
pub fn scrcpy_path() -> Option<PathBuf> {
    find_scrcpy(&crate::disk::tool_dirs(), std::env::var_os("PATH"))
}

/// scrcpy in each of `tools` (or its `scrcpy` folder), then in the folders of `path`. An empty
/// or relative PATH entry would mean the working folder, where anyone could put a scrcpy, so
/// only full paths count.
fn find_scrcpy(tools: &[PathBuf], path: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let on_path = path
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    tools
        .iter()
        .flat_map(|d| [d.clone(), d.join("scrcpy")])
        .chain(on_path)
        .filter(|d| d.is_absolute())
        .map(|d| {
            d.join(if cfg!(windows) {
                "scrcpy.exe"
            } else {
                "scrcpy"
            })
        })
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name() -> &'static str {
        if cfg!(windows) {
            "scrcpy.exe"
        } else {
            "scrcpy"
        }
    }

    #[test]
    fn finds_scrcpy_beside_the_app_then_on_path() {
        let app = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join(name()), "").unwrap();
        let path = std::env::join_paths([bin.path()]).unwrap();

        assert_eq!(
            find_scrcpy(&[app.path().into()], Some(path.clone())),
            Some(bin.path().join(name()))
        );
        std::fs::create_dir(app.path().join("scrcpy")).unwrap();
        std::fs::write(app.path().join("scrcpy").join(name()), "").unwrap();
        assert_eq!(
            find_scrcpy(&[app.path().into()], Some(path)),
            Some(app.path().join("scrcpy").join(name()))
        );
    }

    #[test]
    fn scrcpy_is_found_in_the_tools_folder() {
        let app = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        std::fs::create_dir(tools.path().join("scrcpy")).unwrap();
        std::fs::write(tools.path().join("scrcpy").join(name()), "").unwrap();

        let dirs = [app.path().into(), tools.path().into()];
        assert_eq!(
            find_scrcpy(&dirs, None),
            Some(tools.path().join("scrcpy").join(name()))
        );
    }

    #[test]
    fn never_finds_scrcpy_through_a_relative_path_entry() {
        // The tests run in the crate folder; a scrcpy planted in a folder of it is ignored.
        let here = tempfile::tempdir_in(".").unwrap();
        std::fs::write(here.path().join(name()), "").unwrap();
        let relative = here.path().file_name().unwrap().to_os_string();
        let mut path = relative.clone();
        path.push(if cfg!(windows) { ";;" } else { "::" });

        assert!(std::path::Path::new(&relative).join(name()).is_file());
        assert_eq!(find_scrcpy(&[], Some(path)), None);
    }
}
