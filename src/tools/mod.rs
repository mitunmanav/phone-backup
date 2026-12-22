//! The Tools page's jobs on one backup: duplicate files, HEIC photos to JPG, small copies of
//! photos, merging duplicate contacts, and deleting files from the phone that are safely in the backup.

mod contacts;
mod dupes;
mod free;
mod heic;
mod small;

#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use contacts::fuzz_vcards;
pub use contacts::{MERGED, merge_contacts, unmerge_contacts};
pub(crate) use contacts::{folded, same_people};
pub use dupes::{delete_copies, duplicates};
pub use free::{CHECK_STOPPED, NO_CHECKSUMS, chosen_on_phone, delete_from_phone, match_on_phone};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use heic::fuzz_heic;
pub use heic::{heic_picture, heic_to_jpg};
pub use small::{SMALL_LONG_SIDE, can_be_small, small_copies};

use crate::job::JobError;
use crate::library;
use std::path::PathBuf;

/// What a held file was when it was held: drive, file number, size and time of the last change.
/// Windows keeps a held file from changing; Linux cannot, so there it is looked at again.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
struct Seen(u64, u64, u64, i64, i64);

#[cfg(target_os = "linux")]
impl Seen {
    /// What `held`, a file held open, is now; None when that cannot be read.
    fn of(held: &std::fs::File) -> Option<Seen> {
        held.metadata().ok().map(|m| Seen::from(&m))
    }

    fn from(m: &std::fs::Metadata) -> Seen {
        use std::os::unix::fs::MetadataExt;
        Seen(m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec())
    }

    /// True when the file at `path` is still the file seen: not another put in its place, and
    /// of the same size and time. A link at `path` is not followed.
    fn still_at(&self, path: &std::path::Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| Seen::from(&m) == *self)
    }
}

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
    /// A backup's photos and videos for the Photos page, opened on "On this day" when true.
    Photos(bool, Result<crate::gallery::Gallery, JobError>),
    /// What a search of every backup found.
    Searched(crate::search::Found),
    /// An archive unpacked into a new backup.
    Opened(Result<library::Opened, String>),
    /// Other apps' files made into a new backup.
    Imported(Result<crate::import::Imported, String>),
    /// What a phone about to be sold says about itself.
    Sell(Result<crate::sell::Facts, String>),
    /// The phone's files read for the Phone page, which shows them.
    Listed,
    /// The phone's apps, read for the Phone page.
    Apps(Result<Vec<crate::manage::AppInfo>, String>),
    /// What a change to an app did, and the phone's apps read again after it.
    AppsSaid(String, Result<Vec<crate::manage::AppInfo>, String>),
    /// The phone's contacts, read or changed for the Phone page.
    People(Result<crate::people::News, crate::people::Halt>),
    /// The phone's messages, read, sent or deleted for the Phone page.
    Texts(Result<crate::texts::News, crate::people::Halt>),
    /// A backup's saved home screen and one picture per page, for the Home screen tool; Err in
    /// words for the user.
    HomeShown(Result<HomeShown, String>),
    /// The connected phone's home screen, read to tick the guide's steps.
    HomePhone(Result<crate::home_screen::Layout, String>),
    /// What "Arrange it for me" did, or why it stopped and what it had done by then.
    HomeArranged(Result<Box<crate::home_screen::Arranged>, Box<crate::home_screen::Stopped>>),
}

/// A backup's saved home screen with its pictures, as the Home screen tool shows it.
pub struct HomeShown {
    pub layout: crate::home_screen::Layout,
    pub pictures: Vec<crate::home_screen::Picture>,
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
